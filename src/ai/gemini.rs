use crate::audio::resample::decode_pcm16_le_bytes;
use crate::config::app_data_dir;
use crate::diag;
use crate::privacy::{CloudSafeChatRequest, SpokenTtsPayload};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use futures_core::Stream;
use hound::WavReader;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Cursor;
use std::pin::Pin;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const DEFAULT_GEMINI_BASE: &str = "https://generativelanguage.googleapis.com";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiVoiceInfo {
    pub id: String,
    pub display_name: String,
    pub language_code: String,
    pub accent: String,
    pub gender: String,
    pub pitch: String,
    pub description: String,
    pub tone_short: String,
}

#[derive(Debug, Clone)]
pub struct GeminiToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone)]
pub struct GeminiTurnOutcome {
    pub text: String,
    pub interaction_id: Option<String>,
    pub tool_calls: Vec<GeminiToolCall>,
}

#[derive(Debug, Clone)]
pub enum TtsStyle {
    Casual,
    Focused,
    Critical,
}

impl TtsStyle {
    pub fn as_style_str(&self) -> &'static str {
        match self {
            TtsStyle::Casual => {
                "warm conversational British butler cadence, subtle dry wit, crisp clear articulation"
            }
            TtsStyle::Focused => "calm, focused, natural conversational precision",
            TtsStyle::Critical => "calm, steady, ultra-clear serious tone",
        }
    }
}

#[derive(Clone)]
pub struct GeminiClient {
    http: reqwest::Client,
    base_url: String,
}

impl GeminiClient {
    pub fn new(http: reqwest::Client) -> Self {
        Self {
            http,
            base_url: DEFAULT_GEMINI_BASE.to_string(),
        }
    }

    pub fn with_base_url(http: reqwest::Client, base_url: impl Into<String>) -> Self {
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_string(),
        }
    }

    fn interactions_url(&self) -> String {
        format!("{}/v1beta/interactions", self.base_url)
    }

    fn voices_url(&self) -> String {
        format!("{}/v1beta/voices", self.base_url)
    }

    /// Streams chat/tool deltas from the Interactions API (`steps[]` post-May-2026 schema).
    /// Compile-time privacy boundary: accepts ONLY `CloudSafeChatRequest` minted by `PrivacyGuard`.
    pub async fn stream_chat(
        &self,
        api_key: &str,
        req: &CloudSafeChatRequest,
        mut on_text_delta: impl FnMut(&str),
        cancel: &CancellationToken,
    ) -> Result<GeminiTurnOutcome, String> {
        if api_key.trim().is_empty() {
            return Err("Gemini API key is required".into());
        }

        let mut models = vec![req.model().to_string()];
        if req.model() == "gemini-3.8-flash" {
            models.push("gemini-3.6-flash".to_string());
            models.push("gemini-3.5-flash-lite".to_string());
        } else if req.model() == "gemini-3.5-flash-lite" {
            models.push("gemini-3.6-flash".to_string());
            models.push("gemini-3.8-flash".to_string());
        }

        let mut last_err = String::new();
        for (idx, model) in models.iter().enumerate() {
            let level = if model.contains("flash-lite") && req.thinking_level() == "low" {
                "minimal"
            } else {
                req.thinking_level()
            };
            let max_attempts = if idx == 0 { 2 } else { 1 };
            for attempt in 0..max_attempts {
                let mut emitted_any_delta = false;
                let res = self
                    .stream_chat_once(
                        api_key,
                        model,
                        req.system_instruction(),
                        req.previous_interaction_id(),
                        req.input(),
                        req.tools(),
                        level,
                        &mut |d| {
                            emitted_any_delta = true;
                            on_text_delta(d);
                        },
                        cancel,
                    )
                    .await;
                match res {
                    Ok(out) => {
                        if idx > 0 || attempt > 0 {
                            diag::warn(
                                "Gemini",
                                format!("Recovered on {model} (fallback #{idx}, attempt #{attempt})"),
                            );
                        }
                        return Ok(out);
                    }
                    Err(e) => {
                        if cancel.is_cancelled() || emitted_any_delta {
                            return Err(e);
                        }
                        let elow = e.to_ascii_lowercase();
                        let transient = elow.contains("http 500")
                            || elow.contains("http 502")
                            || elow.contains("http 503")
                            || elow.contains("http 504")
                            || elow.contains("http 429")
                            || elow.contains("high demand")
                            || elow.contains("temporar")
                            || elow.contains("unavailable")
                            || elow.contains("overloaded")
                            || elow.contains("resource_exhausted")
                            || elow.contains("sse stream")
                            || elow.contains("gemini request failed")
                            || elow.contains("timed out");
                        last_err = e;
                        if !transient {
                            return Err(last_err);
                        }
                        tokio::select! {
                            _ = cancel.cancelled() => return Err("Cancelled".into()),
                            _ = tokio::time::sleep(Duration::from_millis(350 * (attempt as u64 + 1))) => {}
                        }
                    }
                }
            }
        }
        Err(last_err)
    }

    async fn stream_chat_once(
        &self,
        api_key: &str,
        model: &str,
        system_instruction: &str,
        previous_interaction_id: Option<&str>,
        input: &Value,
        tools: &[Value],
        thinking_level: &str,
        on_text_delta: &mut impl FnMut(&str),
        cancel: &CancellationToken,
    ) -> Result<GeminiTurnOutcome, String> {
        let mut payload = json!({
            "model": model,
            "input": input,
            "system_instruction": system_instruction,
            "stream": true,
            "store": true,
            "generation_config": { "thinking_level": thinking_level }
        });
        if let Some(prev) = previous_interaction_id {
            if !prev.trim().is_empty() {
                payload["previous_interaction_id"] = json!(prev);
            }
        }
        if !tools.is_empty() {
            payload["tools"] = json!(tools);
        }

        let fut = self
            .http
            .post(self.interactions_url())
            .header("x-goog-api-key", api_key)
            .json(&payload)
            .send();

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("Cancelled".into()),
            r = tokio::time::timeout(Duration::from_secs(20), fut) => match r {
                Ok(Ok(resp)) => resp,
                Ok(Err(e)) => return Err(format!("Gemini request failed: {e}")),
                Err(_) => return Err("Gemini request timed out awaiting headers".into()),
            },
        };

        if !resp.status().is_success() {
            let st = resp.status();
            let txt = tokio::select! {
                _ = cancel.cancelled() => return Err("Cancelled".into()),
                t = tokio::time::timeout(Duration::from_secs(5), resp.text()) => t.ok().and_then(Result::ok).unwrap_or_default(),
            };
            return Err(format!("Gemini HTTP {st}: {txt}"));
        }

        let mut interaction_id: Option<String> = None;
        let mut full_text = String::new();
        // (index, id, name, raw_args, complete_from_start)
        let mut pending_calls: Vec<(usize, String, String, String, bool)> = Vec::new();
        let mut stream_err: Option<String> = None;

        let mut stream = std::pin::pin!(resp.bytes_stream());
        parse_sse_events(stream.as_mut(), cancel, |ev| {
            let et = ev.get("event_type").and_then(|v| v.as_str()).unwrap_or("");
            match et {
                "error" => {
                    let msg = ev
                        .pointer("/error/message")
                        .or_else(|| ev.get("message"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("Gemini SSE error event");
                    stream_err = Some(msg.to_string());
                }
                "interaction.status_update" => {
                    if let Some(st) = ev.get("status").and_then(|v| v.as_str()) {
                        if matches!(st, "failed" | "cancelled") {
                            stream_err = Some(format!("Gemini interaction status: {st}"));
                        }
                    }
                }
                "interaction.created" | "interaction.completed" => {
                    if let Some(inter) = ev.get("interaction") {
                        if let Some(id) = inter.get("id").and_then(|v| v.as_str()) {
                            interaction_id = Some(id.to_string());
                        }
                        if let Some(st) = inter.get("status").and_then(|v| v.as_str()) {
                            if matches!(st, "failed" | "cancelled") {
                                stream_err = Some(format!("Gemini interaction status: {st}"));
                            }
                        }
                        if full_text.is_empty() {
                            if let Some(steps) = inter.get("steps").and_then(|s| s.as_array()) {
                                for st in steps {
                                    if st.get("type").and_then(|t| t.as_str()) == Some("model_output") {
                                        if let Some(contents) = st.get("content").and_then(|c| c.as_array()) {
                                            for c in contents {
                                                if c.get("type").and_then(|t| t.as_str()) == Some("text") {
                                                    if let Some(t) = c.get("text").and_then(|x| x.as_str()) {
                                                        if !t.is_empty() {
                                                            full_text.push_str(t);
                                                            on_text_delta(t);
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                "step.start" => {
                    let idx = ev.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    if let Some(step) = ev.get("step") {
                        let stype = step.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        if stype == "function_call" {
                            let id = step
                                .get("id")
                                .and_then(|v| v.as_str())
                                .map(String::from)
                                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                            let name = step
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let initial_args = step
                                .get("arguments")
                                .and_then(|a| {
                                    if a.is_object() && !a.as_object().map(|m| m.is_empty()).unwrap_or(true) {
                                        Some(a.to_string())
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or_default();
                            let complete = !initial_args.is_empty();
                            pending_calls.push((idx, id, name, initial_args, complete));
                        } else if stype == "model_output" {
                            if let Some(contents) = step.get("content").and_then(|c| c.as_array()) {
                                for c in contents {
                                    if c.get("type").and_then(|t| t.as_str()) == Some("text") {
                                        if let Some(t) = c.get("text").and_then(|x| x.as_str()) {
                                            if !t.is_empty() {
                                                full_text.push_str(t);
                                                on_text_delta(t);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                "step.delta" => {
                    let idx = ev.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    if let Some(delta) = ev.get("delta") {
                        match delta.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                            "text" => {
                                if let Some(t) = delta.get("text").and_then(|v| v.as_str()) {
                                    if !t.is_empty() {
                                        full_text.push_str(t);
                                        on_text_delta(t);
                                    }
                                }
                            }
                            "arguments_delta" => {
                                if let Some(chunk) = delta.get("arguments").and_then(|v| v.as_str()) {
                                    if let Some(slot) = pending_calls.iter_mut().find(|c| c.0 == idx) {
                                        if !slot.4 {
                                            slot.3.push_str(chunk);
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        })
        .await?;

        if let Some(err) = stream_err {
            return Err(err);
        }

        let mut tool_calls = Vec::new();
        for (_, id, name, raw_args, _) in pending_calls {
            if name.trim().is_empty() {
                continue;
            }
            let arguments = if raw_args.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str::<Value>(&raw_args).map_err(|e| {
                    format!("Malformed tool arguments for '{name}': {e}")
                })?
            };
            tool_calls.push(GeminiToolCall {
                id,
                name,
                arguments,
            });
        }

        Ok(GeminiTurnOutcome {
            text: full_text.trim().to_string(),
            interaction_id,
            tool_calls,
        })
    }

    /// Streams raw 24 kHz PCM16 mono chunks from `gemini-3.8-flash-lite-tts` (or `gemini-3.8-flash-tts`)
    /// Accepts ONLY `SpokenTtsPayload` minted by `PrivacyGuard::prepare_for_tts`.
    pub async fn stream_tts_chunks(
        &self,
        api_key: &str,
        model: &str,
        payload: &SpokenTtsPayload,
        voice: &str,
        style: TtsStyle,
        chunk_tx: mpsc::Sender<(Vec<f32>, u32)>,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let text = payload.as_str();
        if text.trim().is_empty() {
            return Ok(());
        }
        if api_key.trim().is_empty() {
            return Err("Gemini API key missing".into());
        }
        let body = json!({
            "model": model,
            "store": false,
            "stream": true,
            "input": [{
                "type": "user_input",
                "content": [{
                    "type": "text",
                    "text": text,
                    "annotations": [{ "type": "speech_metadata", "style": style.as_style_str() }]
                }]
            }],
            "response_format": { "type": "audio" },
            "generation_config": { "speech_config": [{ "voice": voice }] }
        });

        let fut = self
            .http
            .post(self.interactions_url())
            .header("x-goog-api-key", api_key)
            .json(&body)
            .send();

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("Cancelled".into()),
            r = tokio::time::timeout(Duration::from_secs(20), fut) => match r {
                Ok(Ok(resp)) => resp,
                Ok(Err(e)) => return Err(format!("Gemini TTS request error: {e}")),
                Err(_) => return Err("Gemini TTS timed out awaiting headers".into()),
            },
        };
        if !resp.status().is_success() {
            let st = resp.status();
            let txt = tokio::select! {
                _ = cancel.cancelled() => return Err("Cancelled".into()),
                t = tokio::time::timeout(Duration::from_secs(5), resp.text()) => t.ok().and_then(Result::ok).unwrap_or_default(),
            };
            return Err(format!("Gemini TTS HTTP {st}: {txt}"));
        }

        let mut leftover_byte: Option<u8> = None;
        let mut got_audio = false;

        let mut stream = std::pin::pin!(resp.bytes_stream());
        let mut raw_buf: Vec<u8> = Vec::new();
        let mut current_data = String::new();

        let handle_tts_event = |ev: Value,
                                got_audio: &mut bool,
                                leftover_byte: &mut Option<u8>|
         -> Result<Option<(Vec<f32>, u32)>, String> {
            let et = ev.get("event_type").and_then(|v| v.as_str()).unwrap_or("");
            if et == "error" {
                let msg = ev
                    .pointer("/error/message")
                    .or_else(|| ev.get("message"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Gemini TTS SSE error");
                return Err(msg.to_string());
            }
            if et == "step.delta" {
                if let Some(delta) = ev.get("delta") {
                    if delta.get("type").and_then(|v| v.as_str()) == Some("audio") {
                        if let Some(b64) = delta.get("data").and_then(|v| v.as_str()) {
                            if let Ok(mut raw) = B64.decode(b64.trim()) {
                                if let Some(prev) = leftover_byte.take() {
                                    raw.insert(0, prev);
                                }
                                if raw.len() % 2 == 1 {
                                    *leftover_byte = raw.pop();
                                }
                                if !raw.is_empty() {
                                    *got_audio = true;
                                    return Ok(Some((decode_pcm16_le_bytes(&raw), 24_000)));
                                }
                            }
                        }
                    }
                }
            }
            Ok(None)
        };

        'sse: loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => return Err("Cancelled".into()),
                chunk = tokio::time::timeout(Duration::from_secs(20), futures_next(stream.as_mut())) => match chunk {
                    Ok(item) => item,
                    Err(_) => return Err("TTS SSE stream timed out between chunks".into()),
                },
            };
            let Some(res) = next else { break };
            let bytes = res.map_err(|e| format!("TTS SSE read error: {e}"))?;
            raw_buf.extend_from_slice(bytes.as_ref());

            while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
                let line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
                let line_str = String::from_utf8_lossy(&line_bytes);
                let line = line_str.trim_end_matches(['\r', '\n']);

                if line.is_empty() {
                    if !current_data.is_empty() {
                        let payload = current_data.trim();
                        if payload == "[DONE]" {
                            break 'sse;
                        }
                        if let Ok(val) = serde_json::from_str::<Value>(payload) {
                            if let Some(item) = handle_tts_event(val, &mut got_audio, &mut leftover_byte)? {
                                tokio::select! {
                                    _ = cancel.cancelled() => return Err("Cancelled".into()),
                                    s = chunk_tx.send(item) => {
                                        if s.is_err() {
                                            return Err("TTS playback receiver dropped".into());
                                        }
                                    }
                                }
                            }
                        }
                        current_data.clear();
                    }
                } else if let Some(rest) = line.strip_prefix("data:") {
                    if !current_data.is_empty() {
                        current_data.push('\n');
                    }
                    current_data.push_str(rest.trim_start());
                }
            }
        }
        if !current_data.trim().is_empty() && current_data.trim() != "[DONE]" {
            if let Ok(val) = serde_json::from_str::<Value>(current_data.trim()) {
                if let Some(item) = handle_tts_event(val, &mut got_audio, &mut leftover_byte)? {
                    let _ = chunk_tx.send(item).await;
                }
            }
        }

        if !got_audio {
            return Err("Gemini streaming TTS returned zero audio chunks".into());
        }
        Ok(())
    }

    /// Unary TTS synthesis returning complete decoded PCM (`steps[].content[].data` WAV RIFF or raw PCM16).
    pub async fn synthesize_tts_unary(
        &self,
        api_key: &str,
        model: &str,
        payload: &SpokenTtsPayload,
        voice: &str,
        style: TtsStyle,
        cancel: &CancellationToken,
    ) -> Result<(Vec<f32>, u32), String> {
        let text = payload.as_str();
        if api_key.trim().is_empty() {
            return Err("Gemini API key missing".into());
        }
        let body = json!({
            "model": model,
            "store": false,
            "input": [{
                "type": "user_input",
                "content": [{
                    "type": "text",
                    "text": text,
                    "annotations": [{ "type": "speech_metadata", "style": style.as_style_str() }]
                }]
            }],
            "response_format": { "type": "audio" },
            "generation_config": { "speech_config": [{ "voice": voice }] }
        });

        let fut = self
            .http
            .post(self.interactions_url())
            .header("x-goog-api-key", api_key)
            .json(&body)
            .timeout(Duration::from_secs(25))
            .send();

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("Cancelled".into()),
            r = fut => r.map_err(|e| format!("Gemini unary TTS error: {e}"))?,
        };
        if !resp.status().is_success() {
            let st = resp.status();
            let txt = tokio::select! {
                _ = cancel.cancelled() => return Err("Cancelled".into()),
                t = tokio::time::timeout(Duration::from_secs(5), resp.text()) => t.ok().and_then(Result::ok).unwrap_or_default(),
            };
            return Err(format!("Gemini TTS HTTP {st}: {txt}"));
        }

        let val: Value = tokio::select! {
            _ = cancel.cancelled() => return Err("Cancelled".into()),
            j = resp.json() => j.map_err(|e| e.to_string())?,
        };

        let mut audio_b64: Option<String> = val
            .get("steps")
            .and_then(|s| s.as_array())
            .and_then(|steps| {
                steps.iter().rev().find_map(|st| {
                    if st.get("type").and_then(|t| t.as_str()) != Some("model_output") {
                        return None;
                    }
                    st.get("content")
                        .and_then(|c| c.as_array())
                        .and_then(|arr| {
                            arr.iter().rev().find_map(|item| {
                                if item.get("type").and_then(|t| t.as_str()) == Some("audio") {
                                    item.get("data").and_then(|d| d.as_str()).map(String::from)
                                } else {
                                    None
                                }
                            })
                        })
                })
            });

        if audio_b64.is_none() {
            audio_b64 = val
                .get("output_audio")
                .and_then(|o| o.get("data"))
                .and_then(|d| d.as_str())
                .map(String::from);
        }

        let b64 = audio_b64.ok_or_else(|| "Gemini unary TTS returned no audio step".to_string())?;
        let raw_bytes = B64.decode(b64.trim()).map_err(|e| e.to_string())?;

        if raw_bytes.len() >= 44 && &raw_bytes[0..4] == b"RIFF" {
            let reader = WavReader::new(Cursor::new(raw_bytes)).map_err(|e| e.to_string())?;
            let sr = reader.spec().sample_rate;
            let ch = reader.spec().channels.max(1) as usize;
            let samples: Vec<f32> = reader
                .into_samples::<i16>()
                .filter_map(Result::ok)
                .enumerate()
                .filter(|(idx, _)| idx % ch == 0)
                .map(|(_, s)| if s < 0 { s as f32 / 32768.0 } else { s as f32 / 32767.0 })
                .collect();
            return Ok((samples, sr));
        }

        Ok((decode_pcm16_le_bytes(&raw_bytes), 24_000))
    }

    /// Fetches `/v1beta/voices` with a 24-hour disk cache and curated fallback list if offline.
    pub async fn list_voices(&self, api_key: Option<&str>, force_refresh: bool) -> Vec<GeminiVoiceInfo> {
        let cache_dir = app_data_dir().join("cache");
        let cache_path = cache_dir.join("voices.json");
        let now_s = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        if !force_refresh && self.base_url == DEFAULT_GEMINI_BASE {
            if let Ok(meta) = std::fs::metadata(&cache_path) {
                if let Ok(mod_t) = meta.modified() {
                    let age = mod_t
                        .duration_since(UNIX_EPOCH)
                        .map(|d| now_s.saturating_sub(d.as_secs()))
                        .unwrap_or(u64::MAX);
                    if age < 86_400 {
                        if let Ok(raw) = std::fs::read_to_string(&cache_path) {
                            if let Ok(cached) = serde_json::from_str::<Vec<GeminiVoiceInfo>>(&raw) {
                                if !cached.is_empty() {
                                    return cached;
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
            let url = format!(
                "{}?language_code=en-US&language_code=en-GB&page_size=200",
                self.voices_url()
            );
            if let Ok(resp) = self
                .http
                .get(&url)
                .header("x-goog-api-key", key)
                .timeout(Duration::from_secs(8))
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(val) = resp.json::<Value>().await {
                        if let Some(arr) = val.get("voices").and_then(|v| v.as_array()) {
                            let parsed = parse_voices_array(arr);
                            if !parsed.is_empty() {
                                if self.base_url == DEFAULT_GEMINI_BASE {
                                    let _ = std::fs::create_dir_all(&cache_dir);
                                    if let Ok(j) = serde_json::to_string_pretty(&parsed) {
                                        let _ = std::fs::write(&cache_path, j);
                                    }
                                }
                                return parsed;
                            }
                        }
                    }
                }
            }
        }

        // Fall back to stale cache if offline before hardcoded curated defaults
        if let Ok(raw) = std::fs::read_to_string(&cache_path) {
            if let Ok(cached) = serde_json::from_str::<Vec<GeminiVoiceInfo>>(&raw) {
                if !cached.is_empty() {
                    return cached;
                }
            }
        }
        curated_fallback_voices()
    }
}

fn parse_voices_array(arr: &[Value]) -> Vec<GeminiVoiceInfo> {
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(display_name) = item.get("display_name").and_then(|v| v.as_str()) else {
            continue;
        };
        let id = item
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or(display_name)
            .to_string();
        let language_code = item
            .get("language_code")
            .and_then(|v| v.as_str())
            .unwrap_or("en-US")
            .to_string();
        let accent = item
            .get("accent")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let gender = item
            .get("gender")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let pitch = item
            .get("pitch")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let description = item
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let tone_short = summarize_voice_tone(&accent, &gender, &pitch, &description);
        out.push(GeminiVoiceInfo {
            id,
            display_name: display_name.to_string(),
            language_code,
            accent,
            gender,
            pitch,
            description,
            tone_short,
        });
    }
    out.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    out
}

fn summarize_voice_tone(accent: &str, gender: &str, pitch: &str, desc: &str) -> String {
    let first_words: String = desc
        .split(['.', ','])
        .next()
        .unwrap_or("")
        .split_whitespace()
        .take(5)
        .collect::<Vec<_>>()
        .join(" ");
    let mut parts = Vec::new();
    if !gender.is_empty() {
        parts.push(gender.to_string());
    }
    if !pitch.is_empty() {
        parts.push(format!("{pitch} pitch"));
    }
    if !accent.is_empty() && accent != "General American" {
        parts.push(accent.to_string());
    }
    if !first_words.is_empty() {
        parts.push(first_words);
    }
    parts.join(" · ")
}

pub fn curated_fallback_voices() -> Vec<GeminiVoiceInfo> {
    [
        ("Algieba", "en-US", "Smooth, warm, understated poise"),
        ("Charon", "en-US", "Informative, composed, crisp"),
        ("Orus", "en-US", "Firm, authoritative clarity"),
        ("Puck", "en-US", "Upbeat, quick-witted energy"),
        ("Kore", "en-US", "Firm, direct, articulate"),
        ("Zephyr", "en-US", "Bright, approachable, lively"),
        ("Sulafat", "en-US", "Warm conversational tone"),
        ("Iapetus", "en-US", "Clear, balanced studio tone"),
        ("Umbriel", "en-US", "Easy-going, relaxed pacing"),
        ("Fenrir", "en-US", "Excitable, expressive warmth"),
        ("Algenib", "en-US", "Gravelly, grounded depth"),
        ("Schedar", "en-US", "Even, steady, unhurried"),
    ]
    .into_iter()
    .map(|(name, lang, tone)| GeminiVoiceInfo {
        id: name.to_string(),
        display_name: name.to_string(),
        language_code: lang.to_string(),
        accent: "Studio".to_string(),
        gender: String::new(),
        pitch: String::new(),
        description: tone.to_string(),
        tone_short: tone.to_string(),
    })
    .collect()
}

async fn parse_sse_events<S, B, E>(
    mut stream: Pin<&mut S>,
    cancel: &CancellationToken,
    mut on_event: impl FnMut(Value),
) -> Result<(), String>
where
    S: Stream<Item = Result<B, E>> + ?Sized,
    B: AsRef<[u8]>,
    E: std::fmt::Display,
{
    let mut raw_buf: Vec<u8> = Vec::new();
    let mut current_data = String::new();

    loop {
        let next = tokio::select! {
            _ = cancel.cancelled() => return Err("Cancelled".into()),
            chunk = tokio::time::timeout(Duration::from_secs(20), futures_next(stream.as_mut())) => match chunk {
                Ok(item) => item,
                Err(_) => return Err("SSE stream timed out between chunks".into()),
            },
        };
        let Some(res) = next else { break };
        let bytes = res.map_err(|e| format!("SSE stream read error: {e}"))?;
        raw_buf.extend_from_slice(bytes.as_ref());

        while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
            let line_str = String::from_utf8_lossy(&line_bytes);
            let line = line_str.trim_end_matches(['\r', '\n']);

            if line.is_empty() {
                if !current_data.is_empty() {
                    let payload = current_data.trim();
                    if payload == "[DONE]" {
                        return Ok(());
                    }
                    if let Ok(val) = serde_json::from_str::<Value>(payload) {
                        on_event(val);
                    }
                    current_data.clear();
                }
            } else if let Some(rest) = line.strip_prefix("data:") {
                if !current_data.is_empty() {
                    current_data.push('\n');
                }
                current_data.push_str(rest.trim_start());
            }
        }
    }
    if !raw_buf.is_empty() {
        let rem = String::from_utf8_lossy(&raw_buf);
        if let Some(rest) = rem.trim_end_matches(['\r', '\n']).strip_prefix("data:") {
            if !current_data.is_empty() {
                current_data.push('\n');
            }
            current_data.push_str(rest.trim_start());
        }
    }
    if !current_data.trim().is_empty() && current_data.trim() != "[DONE]" {
        if let Ok(val) = serde_json::from_str::<Value>(current_data.trim()) {
            on_event(val);
        }
    }
    Ok(())
}

async fn futures_next<S, T>(mut stream: Pin<&mut S>) -> Option<T>
where
    S: Stream<Item = T> + ?Sized,
{
    std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)).await
}
