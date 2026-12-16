use crate::config::app_data_dir;
use crate::diag;
use crate::storage::hygiene::append_with_rotation;
use crate::tts::sanitize_text_for_speech;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataClass {
    UserPublic,
    WebExternal,
    CalendarOrApi,
    ApprovedSanitizedSummary,
    LocalFileContent,
    LocalPrivatePath,
    Screenshot,
    Clipboard,
    CredentialOrSecret,
    LocalLog,
    PrivateMemory,
    LocalToolOutput,
}

impl DataClass {
    pub fn is_cloud_safe(self) -> bool {
        matches!(
            self,
            Self::UserPublic
                | Self::WebExternal
                | Self::CalendarOrApi
                | Self::ApprovedSanitizedSummary
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::UserPublic => "user_public",
            Self::WebExternal => "web_external",
            Self::CalendarOrApi => "calendar_or_api",
            Self::ApprovedSanitizedSummary => "approved_sanitized_summary",
            Self::LocalFileContent => "local_file_content",
            Self::LocalPrivatePath => "local_private_path",
            Self::Screenshot => "screenshot",
            Self::Clipboard => "clipboard",
            Self::CredentialOrSecret => "credential_or_secret",
            Self::LocalLog => "local_log",
            Self::PrivateMemory => "private_memory",
            Self::LocalToolOutput => "local_tool_output",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ContextItem {
    pub role: String, // "user" | "model"
    pub text: String,
    pub source: DataClass,
}

impl ContextItem {
    pub fn new(role: impl Into<String>, text: impl Into<String>, source: DataClass) -> Self {
        Self {
            role: role.into(),
            text: text.into(),
            source,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SensitiveKind {
    SecretToken,
    PrivatePath,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensitiveHit {
    pub kind: SensitiveKind,
    pub label: &'static str,
}

/// Scans arbitrary text for API keys, bearer/OAuth tokens, PEM keys, or private Windows filesystem paths.
pub fn scan_sensitive(text: &str) -> Vec<SensitiveHit> {
    let mut hits = Vec::new();
    let bytes = text.as_bytes();

    // 1. Credentials & token prefixes (loop over ALL occurrences to prevent decoy bypasses)
    let secret_prefixes = [
        ("AIza", "google_api_key", 16usize, false),
        ("sk-", "secret_api_key", 12, true),
        ("ghp_", "github_pat", 10, false),
        ("github_pat_", "github_fine_pat", 12, false),
        ("gho_", "github_oauth", 10, false),
        ("ghs_", "github_app_token", 10, false),
        ("xoxb-", "slack_bot_token", 10, false),
        ("xoxp-", "slack_user_token", 10, false),
        ("AKIA", "aws_access_key", 12, true),
        ("hf_", "huggingface_token", 12, true),
        ("ya29.", "google_oauth_access_token", 16, true),
        ("1//", "google_oauth_refresh_token", 16, true),
        ("eyJ", "jwt_token", 20, true),
        ("-----BEGIN ", "private_key_block", 0, false),
    ];
    for (pat, label, min_len, need_word_boundary) in secret_prefixes {
        for (pos, _) in text.match_indices(pat) {
            if need_word_boundary && pos > 0 {
                let prev = bytes[pos - 1];
                if prev.is_ascii_alphanumeric() || prev == b'_' {
                    continue;
                }
            }
            if pat == "-----BEGIN " {
                hits.push(SensitiveHit {
                    kind: SensitiveKind::SecretToken,
                    label,
                });
                break;
            }
            let tail = &text[pos + pat.len()..];
            let token_len = tail
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == '.')
                .count();
            if token_len >= min_len {
                hits.push(SensitiveHit {
                    kind: SensitiveKind::SecretToken,
                    label,
                });
                break;
            }
        }
    }

    let low = text.to_ascii_lowercase();
    for (kw, label) in [
        ("bearer ", "bearer_auth"),
        ("api_key=", "api_key_kv"),
        ("apikey=", "api_key_kv"),
        ("password=", "password_kv"),
        ("client_secret=", "oauth_client_secret"),
        ("client_secret:", "oauth_client_secret"),
        ("refresh_token=", "oauth_refresh_token"),
        ("refresh_token:", "oauth_refresh_token"),
        ("client_secret", "oauth_client_secret"),
        ("refresh_token", "oauth_refresh_token"),
    ] {
        for (idx, _) in low.match_indices(kw) {
            let rest = low[idx + kw.len()..].trim_start();
            if rest.len() >= 6 && !rest.starts_with("redacted") {
                hits.push(SensitiveHit {
                    kind: SensitiveKind::SecretToken,
                    label,
                });
                break;
            }
        }
    }

    // 2. Private Windows/home paths & credential filenames (all drives A..Z, UNC, ~/)
    let mut found_drive_path = false;
    let low_bytes = low.as_bytes();
    for i in 0..low_bytes.len().saturating_sub(2) {
        if low_bytes[i].is_ascii_alphabetic()
            && low_bytes[i + 1] == b':'
            && (low_bytes[i + 2] == b'\\' || low_bytes[i + 2] == b'/')
        {
            let prev_ok = i == 0 || !low_bytes[i - 1].is_ascii_alphanumeric();
            if prev_ok {
                hits.push(SensitiveHit {
                    kind: SensitiveKind::PrivatePath,
                    label: "windows_drive_path",
                });
                found_drive_path = true;
                break;
            }
        }
    }
    if !found_drive_path && (low.contains("\\\\") || low.contains("~/") || low.contains("~\\")) {
        hits.push(SensitiveHit {
            kind: SensitiveKind::PrivatePath,
            label: "private_unc_or_home_path",
        });
    }

    for marker in [
        "%appdata%",
        "%localappdata%",
        "%userprofile%",
        "\\.ssh",
        "/.ssh",
        "\\.aws",
        "/.aws",
        "\\.gnupg",
        "google-tokens.json",
        "credentials.json",
        ".env.local",
        "/.env",
        "\\.env",
        ".pem",
        ".key",
        "appdata\\roaming\\jarvis",
        "appdata\\local\\jarvis",
    ] {
        if low.contains(marker) {
            hits.push(SensitiveHit {
                kind: SensitiveKind::PrivatePath,
                label: "sensitive_path_marker",
            });
            break;
        }
    }

    hits
}

/// Pure non-recursive secret scrubber used by `diag::log` and audit logs.
pub fn scrub_secrets_for_log(input: &str) -> String {
    let mut out = input.to_string();
    for prefix in [
        "AIza", "sk-", "ghp_", "github_pat_", "gho_", "ghs_", "xoxb-", "xoxp-", "AKIA", "hf_",
        "ya29.", "1//", "eyJ",
    ] {
        let mut search_from = 0usize;
        while let Some(rel) = out[search_from..].find(prefix) {
            let start = search_from + rel;
            let boundary_ok = start == 0 || {
                let prev = out.as_bytes()[start - 1];
                !prev.is_ascii_alphanumeric() && prev != b'_'
            };
            if !boundary_ok {
                search_from = start + prefix.len();
                continue;
            }
            let after = start + prefix.len();
            let tail_len = out[after..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == '.')
                .map(|c| c.len_utf8())
                .sum::<usize>();
            if tail_len >= 10 {
                let rep = format!("{prefix}[REDACTED]");
                out.replace_range(start..after + tail_len, &rep);
                search_from = start + rep.len();
            } else {
                search_from = after;
            }
        }
    }
    out
}

/// Token proof that the user explicitly reviewed and click-approved a sanitized summary.
#[derive(Debug, Clone)]
pub struct ApprovedSummaryGrant {
    sanitized_text: String,
}

impl ApprovedSummaryGrant {
    pub fn approve_sanitized_summary(sanitized_text: &str) -> Result<Self, String> {
        let hits = scan_sensitive(sanitized_text);
        if !hits.is_empty() {
            return Err(format!(
                "Approved summary rejected: contains sensitive pattern ({})",
                hits[0].label
            ));
        }
        Ok(Self {
            sanitized_text: sanitized_text.trim().to_string(),
        })
    }

    pub fn text(&self) -> &str {
        &self.sanitized_text
    }
}

/// Compile-time barrier for Gemini chat & tools: fields are strictly private and
/// can only be constructed through `PrivacyGuard::prepare_gemini_chat`.
#[derive(Debug, Clone)]
pub struct CloudSafeChatRequest {
    model: String,
    system_instruction: String,
    previous_interaction_id: Option<String>,
    input_turns: Value,
    tools: Vec<Value>,
    thinking_level: String,
    stripped_private_items: usize,
}

impl CloudSafeChatRequest {
    pub fn model(&self) -> &str {
        &self.model
    }
    pub fn system_instruction(&self) -> &str {
        &self.system_instruction
    }
    pub fn previous_interaction_id(&self) -> Option<&str> {
        self.previous_interaction_id.as_deref()
    }
    pub fn input(&self) -> &Value {
        &self.input_turns
    }
    pub fn tools(&self) -> &[Value] {
        &self.tools
    }
    pub fn thinking_level(&self) -> &str {
        &self.thinking_level
    }
    pub fn stripped_private_items(&self) -> usize {
        self.stripped_private_items
    }
}

/// Compile-time barrier for Gemini TTS: ONLY holds sanitized spoken output with
/// secrets/credentials blocked cleanly onto screen-only display.
#[derive(Debug, Clone)]
pub struct SpokenTtsPayload {
    text_for_tts: String,
    pub screen_only_redacted: bool,
}

impl SpokenTtsPayload {
    pub fn as_str(&self) -> &str {
        &self.text_for_tts
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalAuditEntry {
    pub ts: String,
    pub destination: String,
    pub data_class: String,
    pub decision: String, // "allow" | "block"
    pub reason: String,
}

pub fn external_audit_path() -> PathBuf {
    app_data_dir().join("external-audit.jsonl")
}

pub fn record_external_audit(destination: &str, data_class: &str, decision: &str, reason: &str) {
    let entry = ExternalAuditEntry {
        ts: Utc::now().to_rfc3339(),
        destination: destination.to_string(),
        data_class: data_class.to_string(),
        decision: decision.to_string(),
        reason: scrub_secrets_for_log(reason),
    };
    let path = external_audit_path();
    if let Ok(line) = serde_json::to_string(&entry) {
        append_with_rotation(&path, &line);
    }
    if decision == "block" {
        diag::warn("Privacy", format!("BLOCKED outbound to {destination} [{data_class}]: {reason}"));
    } else {
        diag::debug("Privacy", format!("Allowed outbound to {destination} [{data_class}]"));
    }
}

pub fn read_recent_external_audit(limit: usize) -> Vec<ExternalAuditEntry> {
    let Ok(raw) = std::fs::read_to_string(external_audit_path()) else {
        return Vec::new();
    };
    let mut entries: Vec<ExternalAuditEntry> = raw
        .lines()
        .filter_map(|l| serde_json::from_str::<ExternalAuditEntry>(l).ok())
        .collect();
    if entries.len() > limit {
        entries = entries.split_off(entries.len() - limit);
    }
    entries.reverse();
    entries
}

pub struct PrivacyGuard;

impl PrivacyGuard {
    /// Builds a `CloudSafeChatRequest` from tagged `ContextItem` history + current prompt.
    /// Unconditionally drops every local-private item from prior turns and scans all surviving
    /// text for secrets or private Windows paths before allowing serialization.
    pub fn prepare_gemini_chat(
        model: &str,
        system_instruction: &str,
        previous_interaction_id: Option<&str>,
        history: &[ContextItem],
        user_prompt: &ContextItem,
        approved_summary: Option<&ApprovedSummaryGrant>,
        tools: &[Value],
        thinking_level: &str,
    ) -> Result<CloudSafeChatRequest, String> {
        let dest = format!("gemini_chat:{model}");

        if !user_prompt.source.is_cloud_safe() {
            record_external_audit(
                &dest,
                user_prompt.source.label(),
                "block",
                "Non-cloud-safe prompt data class",
            );
            return Err(format!(
                "Privacy boundary blocked Gemini chat: source '{}' is local-only.",
                user_prompt.source.label()
            ));
        }

        let prompt_hits = scan_sensitive(&user_prompt.text);
        if !prompt_hits.is_empty() {
            let reason = format!("Detected sensitive pattern ({})", prompt_hits[0].label);
            record_external_audit(&dest, user_prompt.source.label(), "block", &reason);
            return Err(format!("Privacy boundary blocked Gemini chat: {reason}"));
        }

        let sys_hits = scan_sensitive(system_instruction);
        if !sys_hits.is_empty() {
            let reason = format!("System instruction contains sensitive pattern ({})", sys_hits[0].label);
            record_external_audit(&dest, "system_instruction", "block", &reason);
            return Err(format!("Privacy boundary blocked Gemini chat: {reason}"));
        }

        let mut stripped_private_items = 0usize;
        let mut turns: Vec<Value> = Vec::new();

        for item in history {
            if !item.source.is_cloud_safe() || !scan_sensitive(&item.text).is_empty() {
                stripped_private_items += 1;
                continue;
            }
            if item.text.trim().is_empty() {
                continue;
            }
            turns.push(json!({
                "type": if item.role == "model" { "model_output" } else { "user_input" },
                "content": [{ "type": "text", "text": item.text }]
            }));
        }

        if stripped_private_items > 0 {
            record_external_audit(
                &dest,
                "history_local_context",
                "block",
                &format!("Stripped {stripped_private_items} local/sensitive history items"),
            );
        }

        let mut current_text = user_prompt.text.clone();
        if let Some(grant) = approved_summary {
            let s_hits = scan_sensitive(grant.text());
            if !s_hits.is_empty() {
                let reason = format!("Approved summary failed scan ({})", s_hits[0].label);
                record_external_audit(&dest, "approved_sanitized_summary", "block", &reason);
                return Err(reason);
            }
            current_text = format!(
                "{}\n\n[User-Approved Summary Context]:\n{}",
                current_text,
                grant.text()
            );
            record_external_audit(
                &dest,
                "approved_sanitized_summary",
                "allow",
                "Explicit user-approved summary attached",
            );
        }

        let input_turns = if turns.is_empty() {
            json!(current_text)
        } else {
            turns.push(json!({
                "type": "user_input",
                "content": [{ "type": "text", "text": current_text }]
            }));
            json!(turns)
        };

        record_external_audit(
            &dest,
            user_prompt.source.label(),
            "allow",
            "Passed CloudSafe tag + secret/path scan",
        );

        Ok(CloudSafeChatRequest {
            model: model.to_string(),
            system_instruction: system_instruction.to_string(),
            previous_interaction_id: previous_interaction_id.map(String::from),
            input_turns,
            tools: tools.to_vec(),
            thinking_level: thinking_level.to_string(),
            stripped_private_items,
        })
    }

    /// Prepares a type-checked `function_result` continuation turn for Gemini Interactions REST (`steps[]`).
    pub fn prepare_gemini_tool_results(
        model: &str,
        system_instruction: &str,
        previous_interaction_id: &str,
        results: &[(String, String, String, DataClass)], // (call_id, name, json_text, data_class)
        tools: &[Value],
        thinking_level: &str,
    ) -> Result<CloudSafeChatRequest, String> {
        let dest = format!("gemini_tool_result:{model}");
        let mut items = Vec::with_capacity(results.len());
        for (call_id, name, text, class) in results {
            if !class.is_cloud_safe() || !scan_sensitive(text).is_empty() {
                record_external_audit(&dest, class.label(), "block", "Blocked sensitive/local tool result");
                items.push(json!({
                    "type": "function_result",
                    "name": name,
                    "call_id": call_id,
                    "result": { "content": [{ "type": "text", "text": "{\"ok\":false,\"error\":\"Redacted by local privacy guard\"}" }] }
                }));
            } else {
                items.push(json!({
                    "type": "function_result",
                    "name": name,
                    "call_id": call_id,
                    "result": { "content": [{ "type": "text", "text": text }] }
                }));
            }
        }
        record_external_audit(&dest, "calendar_or_api", "allow", "Verified function_result turn");
        Ok(CloudSafeChatRequest {
            model: model.to_string(),
            system_instruction: system_instruction.to_string(),
            previous_interaction_id: Some(previous_interaction_id.to_string()),
            input_turns: Value::Array(items),
            tools: tools.to_vec(),
            thinking_level: thinking_level.to_string(),
            stripped_private_items: 0,
        })
    }

    /// Local-only speech secret redaction (never logs an external audit entry).
    /// IMPORTANT: Scan RAW text BEFORE `sanitize_text_for_speech` replaces `_` or punctuation!
    pub fn redact_for_speech(final_spoken_text: &str) -> SpokenTtsPayload {
        let raw_hits = scan_sensitive(final_spoken_text);
        let cleaned = sanitize_text_for_speech(final_spoken_text);
        let cleaned_hits = scan_sensitive(&cleaned);
        let has_secret = raw_hits
            .iter()
            .chain(cleaned_hits.iter())
            .any(|h| h.kind == SensitiveKind::SecretToken);

        if has_secret {
            return SpokenTtsPayload {
                text_for_tts: "I've placed that credential on your screen.".into(),
                screen_only_redacted: true,
            };
        }

        SpokenTtsPayload {
            text_for_tts: cleaned,
            screen_only_redacted: false,
        }
    }

    /// Records external outbound audit ONLY when actually sending speech text to Gemini TTS.
    pub fn audit_gemini_tts(payload: &SpokenTtsPayload, tts_model: &str) {
        let dest = format!("gemini_tts:{tts_model}");
        if payload.screen_only_redacted {
            record_external_audit(
                &dest,
                "credential_or_secret",
                "block",
                "Secret detected in spoken reply; replaced with screen-only notice",
            );
        } else if !payload.text_for_tts.is_empty() {
            record_external_audit(
                &dest,
                "spoken_tts",
                "allow",
                "Sanitized spoken reply text only",
            );
        }
    }

    /// Deliberate TTS privacy rule:
    /// Final spoken sentences (from BOTH Gemini and Ollama!) may go to Gemini TTS,
    /// EXCEPT credentials/tokens/keys never go to TTS — speak a safe screen notice instead.
    /// IMPORTANT: Scan RAW text BEFORE `sanitize_text_for_speech` replaces `_` or punctuation!
    pub fn prepare_for_tts(final_spoken_text: &str, tts_model: &str) -> SpokenTtsPayload {
        let payload = Self::redact_for_speech(final_spoken_text);
        Self::audit_gemini_tts(&payload, tts_model);
        payload
    }
}

/// Privacy tier stored on every canonical memory entry and conversation turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryTier {
    CloudSafe,
    SanitizedSummary,
    LocalPrivate,
}

impl MemoryTier {
    pub fn as_str(self) -> &'static str {
        match self {
            MemoryTier::CloudSafe => "cloud_safe",
            MemoryTier::SanitizedSummary => "sanitized_summary",
            MemoryTier::LocalPrivate => "local_private",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sanitized_summary" | "sanitized" | "summary" => MemoryTier::SanitizedSummary,
            "local_private" | "local" | "private" => MemoryTier::LocalPrivate,
            _ => MemoryTier::CloudSafe,
        }
    }

    pub fn is_cloud_allowed(self) -> bool {
        matches!(self, MemoryTier::CloudSafe | MemoryTier::SanitizedSummary)
    }

    pub fn to_data_class(self) -> DataClass {
        match self {
            MemoryTier::CloudSafe => DataClass::UserPublic,
            MemoryTier::SanitizedSummary => DataClass::ApprovedSanitizedSummary,
            MemoryTier::LocalPrivate => DataClass::PrivateMemory,
        }
    }
}

fn strip_paths_and_usernames(input: &str) -> String {
    let mut s = input.to_string();
    if let Ok(user) = std::env::var("USERNAME") {
        let u = user.trim();
        if u.len() >= 3 {
            let lower_u = u.to_ascii_lowercase();
            let mut out = String::with_capacity(s.len());
            let lower = s.to_ascii_lowercase();
            let mut idx = 0usize;
            while let Some(pos) = lower[idx..].find(&lower_u) {
                let abs = idx + pos;
                out.push_str(&s[idx..abs]);
                out.push_str("[user]");
                idx = abs + u.len();
            }
            out.push_str(&s[idx..]);
            s = out;
        }
    }
    let mut tokens_out = Vec::new();
    for tok in s.split_whitespace() {
        let trimmed = tok.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | '(' | ')'));
        let lower = trimmed.to_ascii_lowercase();
        let looks_drive = trimmed.len() >= 3
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
            && (trimmed.as_bytes()[2] == b'\\' || trimmed.as_bytes()[2] == b'/');
        let looks_unc = trimmed.starts_with("\\\\");
        let looks_unix_home = lower.starts_with("/users/") || lower.starts_with("/home/");
        let looks_email = trimmed.contains('@') && trimmed.contains('.');
        let looks_url = lower.starts_with("http://") || lower.starts_with("https://");
        if looks_drive || looks_unc || looks_unix_home {
            tokens_out.push("[path]");
        } else if looks_email {
            tokens_out.push("[contact]");
        } else if looks_url {
            tokens_out.push("[url]");
        } else {
            tokens_out.push(tok);
        }
    }
    let joined = tokens_out.join(" ");
    let scrubbed = scrub_secrets_for_log(&joined);
    scrubbed.chars().take(120).collect::<String>().trim().to_string()
}

/// Deterministic code-templated summary safe to share across local <-> cloud boundaries.
/// Never LLM-free-written; strips paths, usernames, emails, URLs, and credentials, and logs an audit entry.
pub fn build_sanitized_summary(category: &str, outcome: &str) -> String {
    let clean_cat = match category.trim().to_ascii_lowercase().as_str() {
        "open_app" => "app launch",
        "media_control" => "media control",
        "volume_control" => "audio volume control",
        "brightness_control" => "display brightness control",
        "timer" => "timer management",
        "system_info" => "system status check",
        "focus_window" | "snap_window" | "manage_windows" => "window management",
        "rgb_control" => "RGB lighting control",
        "crash_diagnosis" => "local crash log diagnosis",
        "file_operation" => "local file operation",
        "power_control" => "system power request",
        _ => "local system task",
    };
    let clean_outcome = strip_paths_and_usernames(outcome);
    let safe_status = if clean_outcome.is_empty()
        || !scan_sensitive(&clean_outcome).is_empty()
        || clean_outcome.contains("[path]")
    {
        if outcome.to_ascii_lowercase().contains("fail")
            || outcome.to_ascii_lowercase().contains("error")
            || outcome.to_ascii_lowercase().contains("denied")
            || outcome.to_ascii_lowercase().contains("block")
        {
            "declined or unavailable"
        } else {
            "completed"
        }
    } else {
        clean_outcome.as_str()
    };
    let summary = format!("Sanitized local summary ({clean_cat}): {safe_status}.");
    record_external_audit(
        "gemini_handoff",
        "ApprovedSanitizedSummary",
        "allowed",
        &format!("code_template:{clean_cat}"),
    );
    summary
}
