use crate::config::app_data_dir;
use crate::privacy::scan_sensitive;
use crate::storage::hygiene::append_with_rotation;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafetyTier {
    Tier0ReadOnly,
    Tier1Reversible,
    Tier2Confirm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmationInput {
    Click,
    Keyboard,
    Voice, // Always rejected for Tier-2 confirmation per safety rules!
}

#[derive(Debug, Clone)]
pub struct ConfirmationDecision {
    pub approved: bool,
    pub note: String,
    pub source: ConfirmationInput,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SafetyAssessment {
    pub tier: SafetyTier,
    pub canonical_target: String,
    pub summary: String,
    pub risks: Vec<String>,
    pub reversible: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub id: String,
    pub ts: String,
    pub tool: String,
    pub target: String,
    pub tier: SafetyTier,
    pub status: String, // "ok" | "rejected" | "error"
    pub summary: String,
    pub backup_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRecord {
    pub backup_id: String,
    pub original_path: String,
    pub backup_path: String,
    pub action: String, // "write" | "edit" | "move" | "create"
    pub created_at: String,
}

pub struct TurnSecurityContext {
    pub tainted_by_external_data: bool,
    pub taint_reasons: Vec<String>,
    pub mutation_count: usize,
}

impl TurnSecurityContext {
    pub fn new() -> Self {
        Self {
            tainted_by_external_data: false,
            taint_reasons: Vec::new(),
            mutation_count: 0,
        }
    }

    pub fn mark_tainted(&mut self, reason: impl Into<String>) {
        self.tainted_by_external_data = true;
        self.taint_reasons.push(reason.into());
    }
}

/// Resolves symlinks/junctions cleanly even when multiple trailing path segments do not yet exist.
pub fn canonicalize_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim().trim_matches('"');
    let p = if trimmed == "~" {
        PathBuf::from(std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\Users".into()))
    } else if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        PathBuf::from(std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\Users".into())).join(rest)
    } else {
        PathBuf::from(trimmed)
    };

    if p.exists() {
        if let Ok(can) = fs::canonicalize(&p) {
            return strip_unc_prefix(can);
        }
    }

    // Walk ancestors upward to find deepest existing directory/file, canonicalize it,
    // then lexically apply remaining segments safely (so `../../Windows/newdir/x` cannot bypass).
    let mut missing_rev: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = p.as_path();
    let mut base_canon: Option<PathBuf> = None;
    while let Some(parent) = cur.parent() {
        if let Some(last) = cur.components().next_back() {
            match last {
                std::path::Component::ParentDir => missing_rev.push(std::ffi::OsString::from("..")),
                std::path::Component::CurDir => {}
                std::path::Component::Normal(name) => missing_rev.push(name.to_os_string()),
                _ => {}
            }
        }
        if parent.exists() {
            if let Ok(can_parent) = fs::canonicalize(parent) {
                base_canon = Some(strip_unc_prefix(can_parent));
                break;
            }
        }
        cur = parent;
    }

    if let Some(mut resolved) = base_canon {
        let root_depth = resolved
            .components()
            .filter(|c| matches!(c, std::path::Component::Prefix(_) | std::path::Component::RootDir))
            .count();
        for seg in missing_rev.into_iter().rev() {
            let s = seg.to_string_lossy();
            if s == "." || s.is_empty() {
                continue;
            } else if s == ".." {
                let cur_depth = resolved.components().count();
                if cur_depth > root_depth {
                    resolved.pop();
                }
            } else {
                resolved.push(seg);
            }
        }
        return resolved;
    }

    p
}

fn strip_unc_prefix(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(unc_rest) = s.strip_prefix(r"\\?\UNC\").or_else(|| s.strip_prefix(r"\\?\unc\")) {
        PathBuf::from(format!(r"\\{unc_rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p
    }
}

fn clean_ntfs_component(name: &str) -> String {
    let before_ads = name.split(':').next().unwrap_or(name);
    before_ads
        .trim_end_matches(|c: char| c == '.' || c == ' ')
        .to_ascii_lowercase()
}

pub fn is_sensitive_path(path: &Path) -> Option<&'static str> {
    let low = path.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
    // Component-level check catches the folder itself (e.g. `C:\Users\me\.ssh`) as well as contents inside it.
    for comp in path.components() {
        if let std::path::Component::Normal(os) = comp {
            let cl = clean_ntfs_component(&os.to_string_lossy());
            match cl.as_str() {
                ".ssh" => return Some("SSH keys"),
                ".aws" => return Some("AWS credentials"),
                ".gnupg" => return Some("GPG keyring"),
                ".kube" => return Some("Kubernetes config"),
                ".docker" => return Some("Docker config"),
                _ => {}
            }
        }
    }
    for (pat, label) in [
        ("google-tokens.json", "Google OAuth tokens"),
        ("credentials.json", "Credentials file"),
        ("\\jarvis-v5\\config.json", "JARVIS config & encrypted keys"),
        ("\\jarvis-native\\config.json", "JARVIS config & encrypted keys"),
        ("\\jarvis-desktop\\config.json", "JARVIS config & encrypted keys"),
        ("\\.git\\config", "Git repository config"),
        ("\\.git\\hooks", "Git hooks"),
    ] {
        if low.contains(pat) {
            return Some(label);
        }
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let nl = clean_ntfs_component(name);
        if nl == ".env"
            || nl.starts_with(".env.")
            || nl.ends_with(".env")
            || nl.ends_with(".pem")
            || nl.ends_with(".key")
            || nl.ends_with(".p12")
            || nl.ends_with(".pfx")
            || nl.ends_with(".kdbx")
            || nl.starts_with("id_rsa")
            || nl.starts_with("id_ed25519")
            || (nl.starts_with("secrets.") || nl.starts_with("credentials."))
        {
            return Some("Private key or secrets file");
        }
    }
    None
}

fn dir_boundary_matches(path_low: &str, prefix_low: &str) -> bool {
    let p = prefix_low.trim_end_matches('\\');
    !p.is_empty() && (path_low == p || path_low.starts_with(&format!("{p}\\")))
}

pub fn is_protected_system_path(path: &Path) -> Option<&'static str> {
    let low = path.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
    let low = low.trim_end_matches('\\');

    let mut sys_dirs = vec![
        ("c:\\windows".to_string(), "Windows OS directory"),
        ("c:\\program files".to_string(), "Program Files"),
        ("c:\\program files (x86)".to_string(), "Program Files"),
        ("c:\\programdata".to_string(), "ProgramData"),
    ];
    for (env_var, label) in [
        ("SystemRoot", "Windows OS directory"),
        ("ProgramFiles", "Program Files"),
        ("ProgramFiles(x86)", "Program Files"),
        ("ProgramData", "ProgramData"),
    ] {
        if let Some(val) = std::env::var_os(env_var) {
            let vlow = val.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
            sys_dirs.push((vlow, label));
        }
    }
    for (pat, label) in sys_dirs {
        if dir_boundary_matches(low, &pat) {
            return Some(label);
        }
    }
    if low.contains("\\microsoft\\windows\\start menu\\programs\\startup") {
        return Some("Windows Startup folder");
    }
    None
}

/// Strict allow-list of read-only Tier 0/1 PowerShell commands.
/// Any command chaining, redirection, grouping/sub-expression, dot-sourcing, mutating flags, or non-allowlisted cmdlet is Tier 2!
pub fn is_powershell_allowlisted(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Reject chaining, piping, redirection, grouping/subexpressions, script blocks, quotes containing $, newlines, nul
    for forbidden in [
        ";", "|", "&&", "||", ">", "<", "`", "$(", "@(", "(", ")", "{", "}", "&", "\n", "\r",
        "\0",
    ] {
        if trimmed.contains(forbidden) {
            return false;
        }
    }
    // Reject PowerShell dot-sourcing syntax (e.g. `. C:\evil.ps1`)
    if trimmed.starts_with(". ") || trimmed.starts_with(".\t") {
        return false;
    }

    let tokens: Vec<String> = trimmed
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .collect();
    if tokens.is_empty() {
        return false;
    }

    // Token-level and substring checks (blocks tab/paren bypasses, PS aliases, & LOLBins)
    let forbidden_exact_tokens = [
        "iex", "invoke-expression", "remove-item", "del", "erase", "rm", "rmdir",
        "reg", "netsh", "sc", "sc.exe", "schtasks", "start-process", "curl", "wget",
        "invoke-webrequest", "invoke-restmethod", "iwr", "irm", "icm", "invoke-command",
        "saps", "spps", "stop-process", "ri", "ni", "mi", "cpi", "rni", "ac", "si", "sp",
        "powershell", "powershell.exe", "pwsh", "pwsh.exe", "cmd", "cmd.exe",
        "python", "python.exe", "node", "node.exe", "mshta", "certutil", "bitsadmin",
        "wmic", "rundll32", "net", "shutdown", "format", "-encodedcommand", "-enc", "-ec", "-e",
    ];
    let forbidden_prefixes = [
        "set-", "new-", "stop-", "restart-", "format-", "clear-", "move-", "copy-", "rename-",
        "out-", "add-", "remove-", "-enc",
    ];
    for tok in &tokens {
        let stripped = tok.trim_matches(|c| c == '\'' || c == '"');
        if forbidden_exact_tokens.contains(&stripped) {
            return false;
        }
        if forbidden_prefixes.iter().any(|p| stripped.starts_with(p)) {
            return false;
        }
    }

    let first = tokens[0].as_str();
    let two = if tokens.len() >= 2 {
        Some((tokens[0].as_str(), tokens[1].as_str()))
    } else {
        None
    };

    match (first, two) {
        (_, Some(("git", "status"))) => true,
        (_, Some(("git", "log"))) | (_, Some(("git", "diff"))) => !tokens.iter().skip(2).any(|t| {
            t == "-o" || t.starts_with("--output") || t.starts_with("-o=")
        }),
        (_, Some(("git", "branch"))) => !tokens.iter().skip(2).any(|t| {
            matches!(
                t.as_str(),
                "-d" | "-m" | "-f" | "-c" | "--delete" | "--move" | "--force" | "--copy" | "--set-upstream-to" | "-u"
            ) || t.starts_with("-d")
        }) && !trimmed.contains(" -D") && !trimmed.contains(" -M") && !trimmed.contains(" -C"),
        (_, Some(("ollama", "ps"))) | (_, Some(("ollama", "list"))) => tokens.len() == 2,
        (_, Some(("cargo", "--version")))
        | (_, Some(("rustc", "--version")))
        | (_, Some(("node", "--version")))
        | (_, Some(("python", "--version"))) => tokens.len() == 2,
        ("ipconfig", _) => !tokens.iter().skip(1).any(|t| {
            matches!(
                t.as_str(),
                "/release" | "/renew" | "/release6" | "/renew6" | "/flushdns" | "/registerdns" | "/setclassid" | "/setclassid6"
            )
        }),
        ("get-date", _)
        | ("get-location", _)
        | ("pwd", _)
        | ("get-childitem", _)
        | ("ls", _)
        | ("dir", _)
        | ("get-process", _)
        | ("get-service", _)
        | ("get-computerinfo", _)
        | ("get-volume", _)
        | ("get-netipaddress", _)
        | ("whoami", _)
        | ("hostname", _)
        | ("systeminfo", _) => true,
        _ => false,
    }
}

/// Strict allow-list of local Tier 0/1 task categories Gemini (untrusted origin) may request without click confirmation.
pub fn is_allowlisted_cloud_local_task(task_type: &str) -> bool {
    matches!(
        task_type.trim().to_ascii_lowercase().as_str(),
        "open_app"
            | "media_control"
            | "volume_control"
            | "brightness_control"
            | "timer"
            | "system_info"
            | "focus_window"
            | "snap_window"
            | "rgb_control"
    )
}

pub fn classify_tool_action(
    tool: &str,
    args: &Value,
    ctx: &TurnSecurityContext,
    relaxed_tier1: bool,
) -> SafetyAssessment {
    let path_str = args
        .get("filePath")
        .or_else(|| args.get("targetPath"))
        .or_else(|| args.get("sourcePath"))
        .or_else(|| args.get("dirPath"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let canonical = if !path_str.is_empty() {
        canonicalize_path(path_str).display().to_string()
    } else {
        String::new()
    };

    // Strict Tier 0 read-only tools
    if matches!(
        tool,
        "search_files"
            | "list_directory"
            | "search_in_files"
            | "get_system_info"
            | "list_timers"
            | "recall_memories"
            | "web_search"
            | "fetch_webpage"
            | "list_calendar_events"
            | "search_emails"
            | "read_email"
            | "github_list_repos"
            | "github_list_issues_and_prs"
            | "github_get_notifications"
            | "github_list_commits"
            | "apple_music_search"
            | "get_now_playing"
            | "get_clipboard"
            | "diagnose_recent_crashes"
            | "list_tasks"
            | "search_contacts"
            | "search_drive_files"
            | "read_drive_file"
            | "handoff_to_gemini"
            | "load_tool_group"
    ) {
        if !path_str.is_empty() {
            let cp = canonicalize_path(path_str);
            if let Some(sens) = is_sensitive_path(&cp) {
                return SafetyAssessment {
                    tier: SafetyTier::Tier2Confirm,
                    canonical_target: canonical,
                    summary: format!("{tool} on sensitive location ({sens})"),
                    risks: vec![format!("Sensitive path: {sens}")],
                    reversible: true,
                };
            }
        }
        return SafetyAssessment {
            tier: SafetyTier::Tier0ReadOnly,
            canonical_target: canonical,
            summary: format!("Read-only {tool}"),
            risks: Vec::new(),
            reversible: true,
        };
    }

    if tool == "read_file" {
        let cp = canonicalize_path(path_str);
        if let Some(sens) = is_sensitive_path(&cp) {
            return SafetyAssessment {
                tier: SafetyTier::Tier2Confirm,
                canonical_target: cp.display().to_string(),
                summary: format!("Read sensitive file ({sens})"),
                risks: vec![format!("Sensitive file: {sens}")],
                reversible: true,
            };
        }
        return SafetyAssessment {
            tier: SafetyTier::Tier0ReadOnly,
            canonical_target: cp.display().to_string(),
            summary: format!("Read {}", cp.display()),
            risks: Vec::new(),
            reversible: true,
        };
    }

    if tool == "run_command" {
        let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("").trim();
        if is_powershell_allowlisted(cmd) && !ctx.tainted_by_external_data {
            return SafetyAssessment {
                tier: SafetyTier::Tier1Reversible,
                canonical_target: cmd.to_string(),
                summary: format!("Run allow-listed read-only command: {cmd}"),
                risks: Vec::new(),
                reversible: true,
            };
        }
        return SafetyAssessment {
            tier: SafetyTier::Tier2Confirm,
            canonical_target: cmd.to_string(),
            summary: format!("Execute PowerShell command: {cmd}"),
            risks: vec![
                "Arbitrary/non-allowlisted PowerShell command".into(),
                if ctx.tainted_by_external_data {
                    "Triggered after untrusted external content in turn".into()
                } else {
                    "Not on strict read-only allow-list".into()
                },
            ],
            reversible: false,
        };
    }

    // Permanent deletion / bulk / privileged / external side-effects are always Tier 2
    if matches!(
        tool,
        "send_email"
            | "create_email_draft"
            | "github_create_issue"
            | "github_comment_issue_or_pr"
            | "create_calendar_event"
            | "delete_calendar_event"
            | "delete_task"
    ) {
        let tgt = args
            .get("to")
            .or_else(|| args.get("summary"))
            .or_else(|| args.get("eventId"))
            .or_else(|| args.get("taskId"))
            .or_else(|| args.get("repo"))
            .and_then(|v| v.as_str())
            .unwrap_or("external")
            .to_string();
        return SafetyAssessment {
            tier: SafetyTier::Tier2Confirm,
            canonical_target: tgt.clone(),
            summary: format!("{tool} -> {tgt}"),
            risks: vec!["External account action".into()],
            reversible: matches!(tool, "create_email_draft" | "create_calendar_event"),
        };
    }

    if tool == "delete_file" && args.get("permanent").and_then(|v| v.as_bool()).unwrap_or(false) {
        return SafetyAssessment {
            tier: SafetyTier::Tier2Confirm,
            canonical_target: canonical.clone(),
            summary: format!("Permanently delete {canonical}"),
            risks: vec!["Permanent deletion bypasses Recycle Bin".into()],
            reversible: false,
        };
    }

    if tool == "manage_windows" {
        let act = args
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("list")
            .trim()
            .to_ascii_lowercase();
        let target = args
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("window")
            .to_string();
        return match act.as_str() {
            "list" => SafetyAssessment {
                tier: SafetyTier::Tier0ReadOnly,
                canonical_target: "windows".into(),
                summary: "List open application windows".into(),
                risks: Vec::new(),
                reversible: true,
            },
            "kill" => SafetyAssessment {
                tier: SafetyTier::Tier2Confirm,
                canonical_target: target.clone(),
                summary: format!("Force-kill process '{target}'"),
                risks: vec!["Unsaved work will be lost immediately".into()],
                reversible: false,
            },
            _ => SafetyAssessment {
                tier: SafetyTier::Tier1Reversible,
                canonical_target: target.clone(),
                summary: format!("Manage window ({act}) for '{target}'"),
                risks: Vec::new(),
                reversible: true,
            },
        };
    }

    if tool == "kill_process" {
        let target = args
            .get("query")
            .or_else(|| args.get("processName"))
            .and_then(|v| v.as_str())
            .unwrap_or("process")
            .to_string();
        return SafetyAssessment {
            tier: SafetyTier::Tier2Confirm,
            canonical_target: target.clone(),
            summary: format!("Force-kill process '{target}'"),
            risks: vec!["Immediate process termination loses unsaved state".into()],
            reversible: false,
        };
    }

    if tool == "system_power" {
        let act = args
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if act == "lock" {
            return SafetyAssessment {
                tier: SafetyTier::Tier1Reversible,
                canonical_target: "workstation".into(),
                summary: "Lock Windows session".into(),
                risks: Vec::new(),
                reversible: true,
            };
        }
        return SafetyAssessment {
            tier: SafetyTier::Tier2Confirm,
            canonical_target: format!("system_power:{act}"),
            summary: format!("Execute system power action '{act}'"),
            risks: vec!["Interrupts all active apps and system sessions".into()],
            reversible: false,
        };
    }

    if tool == "audio_control" {
        let act = args
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("get_master")
            .trim()
            .to_ascii_lowercase();
        let tier = if matches!(act.as_str(), "get_master" | "list_devices") {
            SafetyTier::Tier0ReadOnly
        } else {
            SafetyTier::Tier1Reversible
        };
        return SafetyAssessment {
            tier,
            canonical_target: format!("audio:{act}"),
            summary: format!("Audio control ({act})"),
            risks: Vec::new(),
            reversible: true,
        };
    }

    if tool == "monitor_brightness" {
        let act = args
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("get")
            .trim()
            .to_ascii_lowercase();
        let tier = if act == "get" {
            SafetyTier::Tier0ReadOnly
        } else {
            SafetyTier::Tier1Reversible
        };
        return SafetyAssessment {
            tier,
            canonical_target: format!("display_brightness:{act}"),
            summary: format!("Monitor DDC/CI brightness ({act})"),
            risks: Vec::new(),
            reversible: true,
        };
    }

    // File mutations (`write_file`, `edit_file`, `move_or_rename_file`, Recycle-Bin `delete_file`)
    if matches!(tool, "write_file" | "edit_file" | "move_or_rename_file" | "delete_file") {
        let cp = canonicalize_path(path_str);
        let mut risks = Vec::new();
        if let Some(sens) = is_sensitive_path(&cp) {
            risks.push(format!("Sensitive path: {sens}"));
        }
        if let Some(prot) = is_protected_system_path(&cp) {
            risks.push(format!("Protected system path: {prot}"));
        }
        if cp.is_dir() && tool == "delete_file" {
            risks.push("Deleting a directory".into());
        }
        if ctx.mutation_count >= 1 {
            risks.push("Bulk file modification (>1 mutation in turn)".into());
        }
        if ctx.tainted_by_external_data {
            risks.push("Turn read untrusted external content (prompt-injection guard)".into());
        }
        if !relaxed_tier1 {
            risks.push("Confirm all local writes enabled".into());
        }
        if let Some(dst) = args.get("destinationPath").and_then(|v| v.as_str()) {
            let dp = canonicalize_path(dst);
            if let Some(sens) = is_sensitive_path(&dp) {
                risks.push(format!("Sensitive destination: {sens}"));
            }
            if let Some(prot) = is_protected_system_path(&dp) {
                risks.push(format!("Protected destination: {prot}"));
            }
        }
        let tier = if risks.is_empty() {
            SafetyTier::Tier1Reversible
        } else {
            SafetyTier::Tier2Confirm
        };
        return SafetyAssessment {
            tier,
            canonical_target: cp.display().to_string(),
            summary: format!("{tool} -> {}", cp.display()),
            risks,
            reversible: true,
        };
    }

    // Escalate potentially dangerous or externally controllable actions when tainted or strict mode
    if matches!(
        tool,
        "open_url" | "launch_app" | "open_file_or_folder" | "undo_last_file_action" | "apple_music_open"
    ) && ctx.tainted_by_external_data
    {
        return SafetyAssessment {
            tier: SafetyTier::Tier2Confirm,
            canonical_target: canonical.clone(),
            summary: format!("{tool} triggered on tainted turn ({canonical})"),
            risks: vec!["Action triggered after untrusted external content".into()],
            reversible: true,
        };
    }

    if tool == "request_local_action" {
        let task_type = args
            .get("taskType")
            .or_else(|| args.get("task_type"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let tgt = args
            .get("target")
            .and_then(|v| v.as_str())
            .unwrap_or(task_type);
        if is_allowlisted_cloud_local_task(task_type) {
            return SafetyAssessment {
                tier: SafetyTier::Tier1Reversible,
                canonical_target: format!("{task_type}:{tgt}"),
                summary: format!("Allow-listed local handoff ({task_type})"),
                risks: Vec::new(),
                reversible: true,
            };
        }
        return SafetyAssessment {
            tier: SafetyTier::Tier2Confirm,
            canonical_target: format!("{task_type}:{tgt}"),
            summary: format!("Cloud handoff to local action '{task_type}' on '{tgt}'"),
            risks: vec![
                "Requested from cloud/untrusted context and not in Tier-0/1 allow-list".into(),
            ],
            reversible: false,
        };
    }

    if tool == "undo_last_file_action" && !relaxed_tier1 {
        return SafetyAssessment {
            tier: SafetyTier::Tier2Confirm,
            canonical_target: canonical.clone(),
            summary: format!("Restore file from backup {canonical}"),
            risks: vec!["Confirm all local writes enabled".into()],
            reversible: true,
        };
    }

    SafetyAssessment {
        tier: SafetyTier::Tier1Reversible,
        canonical_target: canonical,
        summary: format!("Run {tool}"),
        risks: Vec::new(),
        reversible: true,
    }
}

#[derive(Clone)]
pub struct ConfirmationGate {
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<ConfirmationDecision>>>>,
}

impl ConfirmationGate {
    pub fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn register(&self, request_id: String) -> oneshot::Receiver<ConfirmationDecision> {
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request_id, tx);
        rx
    }

    /// Resolves a Tier-2 confirmation request.
    /// Explicitly rejects `ConfirmationInput::Voice` in code so destructive actions
    /// can NEVER be approved by voice!
    pub fn resolve(
        &self,
        request_id: &str,
        decision: ConfirmationDecision,
    ) -> Result<(), String> {
        if decision.source == ConfirmationInput::Voice {
            return Err("Security policy: Tier-2 confirmations require Click or Keyboard, never voice.".into());
        }
        let sender = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(request_id)
            .ok_or_else(|| "No pending confirmation request with that ID".to_string())?;
        let _ = sender.send(decision);
        Ok(())
    }

    pub fn cancel_all(&self) {
        let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        for (_k, tx) in guard.drain() {
            let _ = tx.send(ConfirmationDecision {
                approved: false,
                note: "Turn cancelled".into(),
                source: ConfirmationInput::Click,
            });
        }
    }
}

pub fn create_timestamped_backup(target: &Path, action: &str) -> Option<BackupRecord> {
    if !target.is_file() {
        return None;
    }
    let backup_id = uuid::Uuid::new_v4().to_string();
    let ts = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let fname = target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file.bak".into());
    let bdir = app_data_dir().join("backups");
    let _ = fs::create_dir_all(&bdir);
    let bpath = bdir.join(format!("{ts}_{}_{fname}.bak", &backup_id[..8]));
    fs::copy(target, &bpath).ok()?;

    let rec = BackupRecord {
        backup_id: backup_id.clone(),
        original_path: target.display().to_string(),
        backup_path: bpath.display().to_string(),
        action: action.to_string(),
        created_at: Utc::now().to_rfc3339(),
    };
    if let Ok(line) = serde_json::to_string(&rec) {
        append_with_rotation(&app_data_dir().join("backups-index.jsonl"), &line);
    }
    Some(rec)
}

pub fn restore_backup_by_id(backup_id: &str) -> Result<String, String> {
    let base = app_data_dir().join("backups-index.jsonl");
    let mut rec: Option<BackupRecord> = None;
    for suffix in ["", ".1", ".2", ".3"] {
        let idx_path = if suffix.is_empty() {
            base.clone()
        } else {
            PathBuf::from(format!("{}{}", base.display(), suffix))
        };
        if let Ok(raw) = fs::read_to_string(&idx_path) {
            if let Some(found) = raw
                .lines()
                .filter_map(|l| serde_json::from_str::<BackupRecord>(l).ok())
                .rfind(|r| r.backup_id == backup_id)
            {
                rec = Some(found);
                break;
            }
        }
    }
    let rec = rec.ok_or_else(|| format!("Backup '{backup_id}' not found"))?;
    let bpath = PathBuf::from(&rec.backup_path);
    if !bpath.is_file() {
        return Err("Backup file missing on disk".into());
    }
    let orig = PathBuf::from(&rec.original_path);
    if let Some(p) = orig.parent() {
        let _ = fs::create_dir_all(p);
    }
    fs::copy(&bpath, &orig).map_err(|e| format!("Restore failed: {e}"))?;
    Ok(format!("Restored {} from backup {}", orig.display(), backup_id))
}

pub fn record_tool_audit(
    tool: &str,
    target: &str,
    tier: SafetyTier,
    status: &str,
    summary: &str,
    backup_id: Option<String>,
) {
    let red_target = if !scan_sensitive(target).is_empty() {
        "[REDACTED SENSITIVE TARGET]".to_string()
    } else {
        target.to_string()
    };
    let red_summary = if !scan_sensitive(summary).is_empty() {
        "[REDACTED SENSITIVE SUMMARY]".to_string()
    } else {
        summary.to_string()
    };
    let entry = AuditEntry {
        id: uuid::Uuid::new_v4().to_string(),
        ts: Utc::now().to_rfc3339(),
        tool: tool.to_string(),
        target: red_target,
        tier,
        status: status.to_string(),
        summary: red_summary,
        backup_id,
    };
    if let Ok(line) = serde_json::to_string(&entry) {
        append_with_rotation(&app_data_dir().join("audit.jsonl"), &line);
    }
}

pub fn read_recent_audit(limit: usize) -> Vec<AuditEntry> {
    let Ok(raw) = fs::read_to_string(app_data_dir().join("audit.jsonl")) else {
        return Vec::new();
    };
    let mut entries: Vec<AuditEntry> = raw
        .lines()
        .filter_map(|l| serde_json::from_str::<AuditEntry>(l).ok())
        .collect();
    if entries.len() > limit {
        entries = entries.split_off(entries.len() - limit);
    }
    entries.reverse();
    entries
}
