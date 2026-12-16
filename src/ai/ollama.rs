use crate::ai::thought_filter::{parse_text_wrapped_tool_call, StreamingThoughtFilter};
use crate::diag;
use crate::turn::{run_with_phase_timeout, TimeoutPhaseError, TurnTimeouts};
use futures_core::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmToolDecl {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LlmMessage {
    pub role: String, // "system" | "user" | "assistant" | "tool"
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<LlmToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images_b64: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct OllamaGenerateRequest {
    pub model: String,
    pub messages: Vec<LlmMessage>,
    pub tools: Vec<LlmToolDecl>,
    pub temperature: f32,
    pub top_p: f32,
    pub repeat_penalty: f32,
    pub enable_thinking: bool,
    pub num_ctx: u32,
    pub keep_alive: String,
}

#[derive(Debug, Clone)]
pub struct OllamaGenerateResult {
    pub text: String,
    pub thought: String,
    pub tool_calls: Vec<LlmToolCall>,
    pub ttft_ms: u64,
    pub total_ms: u64,
    pub eval_tokens: u64,
    pub tokens_per_sec: f32,
}

#[derive(Deserialize)]
struct StreamLine {
    done: Option<bool>,
    eval_count: Option<u64>,
    eval_duration: Option<u64>,
    error: Option<String>,
    message: Option<StreamMessage>,
}

#[derive(Deserialize)]
struct StreamMessage {
    content: Option<String>,
    thinking: Option<String>,
    tool_calls: Option<Vec<RawOllamaToolCall>>,
}

#[derive(Deserialize)]
struct RawOllamaToolCall {
    id: Option<String>,
    function: Option<RawOllamaFn>,
}

#[derive(Deserialize)]
struct RawOllamaFn {
    name: Option<String>,
    arguments: Option<Value>,
}

#[derive(Clone)]
pub struct OllamaClient {
    http: reqwest::Client,
    base_url: Arc<RwLock<String>>,
}

impl OllamaClient {
    pub fn new(http: reqwest::Client, base_url: impl Into<String>) -> Self {
        Self {
            http,
            base_url: Arc::new(RwLock::new(base_url.into().trim_end_matches('/').to_string())),
        }
    }

    pub fn set_base_url(&self, base_url: impl Into<String>) {
        let mut g = self.base_url.write().unwrap_or_else(|e| e.into_inner());
        *g = base_url.into().trim_end_matches('/').to_string();
    }

    pub fn base_url(&self) -> String {
        self.base_url
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub async fn is_reachable(&self) -> bool {
        let url = format!("{}/api/tags", self.base_url());
        match self
            .http
            .get(url)
            .timeout(Duration::from_secs(2))
            .send()
            .await
        {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        }
    }

    pub async fn unload_gpu(&self, model: &str) -> Result<(), String> {
        let url = format!("{}/api/chat", self.base_url());
        let body = json!({
            "model": model,
            "messages": [],
            "keep_alive": 0
        });
        let resp = self
            .http
            .post(url)
            .json(&body)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|e| format!("Ollama unload error: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Ollama unload HTTP {}", resp.status()));
        }
        diag::info("Ollama", format!("Unloaded {model} from GPU (keep_alive=0)"));
        Ok(())
    }

    pub async fn stream_chat(
        &self,
        req: &OllamaGenerateRequest,
        timeouts: TurnTimeouts,
        mut on_text_delta: impl FnMut(&str),
        cancel: &CancellationToken,
    ) -> Result<OllamaGenerateResult, String> {
        let t0 = Instant::now();
        let url = format!("{}/api/chat", self.base_url());

        let msgs_json: Vec<Value> = req
            .messages
            .iter()
            .map(|m| {
                let mut obj = json!({
                    "role": m.role,
                    "content": m.content,
                });
                if let Some(ref imgs) = m.images_b64 {
                    if !imgs.is_empty() {
                        obj["images"] = json!(imgs);
                    }
                }
                if let Some(ref tc) = m.tool_calls {
                    if !tc.is_empty() {
                        let calls: Vec<Value> = tc
                            .iter()
                            .map(|c| {
                                json!({
                                    "id": c.id,
                                    "function": { "name": c.name, "arguments": c.arguments }
                                })
                            })
                            .collect();
                        obj["tool_calls"] = json!(calls);
                    }
                }
                if let Some(ref tn) = m.tool_name {
                    obj["tool_name"] = json!(tn);
                }
                if let Some(ref tid) = m.tool_call_id {
                    obj["tool_call_id"] = json!(tid);
                }
                obj
            })
            .collect();

        let tools_json: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect();

        let mut payload = json!({
            "model": req.model,
            "messages": msgs_json,
            "stream": true,
            "think": req.enable_thinking,
            "keep_alive": req.keep_alive,
            "options": {
                "num_ctx": req.num_ctx,
                "temperature": req.temperature,
                "top_p": req.top_p,
                "repeat_penalty": req.repeat_penalty,
            }
        });
        if !tools_json.is_empty() {
            payload["tools"] = json!(tools_json);
        }

        // Phase 1: Cold model load / HTTP headers timeout (separate from token stall timeout!)
        let resp = run_with_phase_timeout(
            self.http.post(&url).json(&payload).send(),
            timeouts.model_load.max(timeouts.connect),
            TimeoutPhaseError::ModelLoadTimeout,
            cancel,
        )
        .await
        .map_err(|e| e.to_string())?;

        if !resp.status().is_success() {
            let st = resp.status();
            let err_txt = tokio::select! {
                _ = cancel.cancelled() => return Err("Cancelled".into()),
                r = tokio::time::timeout(Duration::from_secs(5), resp.text()) => r.ok().and_then(Result::ok).unwrap_or_default(),
            };
            return Err(format!("Ollama HTTP {st}: {err_txt}"));
        }

        let mut stream = std::pin::pin!(resp.bytes_stream());
        let mut raw_buf: Vec<u8> = Vec::new();
        let mut filter = StreamingThoughtFilter::new();
        let mut thought_acc = String::new();
        let mut tool_calls = Vec::new();
        let mut ttft_ms = 0u64;
        let mut eval_tokens = 0u64;
        let mut tokens_per_sec = 0.0f32;
        let mut first_chunk_seen = false;

        let mut process_ndjson_line = |line: &str,
                                       on_text_delta: &mut dyn FnMut(&str)|
         -> Result<bool, String> {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return Ok(false);
            }
            let mut got_meaningful = false;
            if let Ok(ev) = serde_json::from_str::<StreamLine>(trimmed) {
                if let Some(err) = ev.error {
                    return Err(format!("Ollama error: {err}"));
                }
                if let Some(msg) = ev.message {
                    if let Some(th) = msg.thinking {
                        if !th.is_empty() {
                            got_meaningful = true;
                            thought_acc.push_str(&th);
                        }
                    }
                    if let Some(c) = msg.content {
                        if !c.is_empty() {
                            got_meaningful = true;
                            let vis = filter.push(&c);
                            if !vis.is_empty() {
                                if ttft_ms == 0 {
                                    ttft_ms = t0.elapsed().as_millis() as u64;
                                }
                                on_text_delta(&vis);
                            }
                        }
                    }
                    if let Some(raw_calls) = msg.tool_calls {
                        if !raw_calls.is_empty() {
                            got_meaningful = true;
                        }
                        for rc in raw_calls {
                            if let Some(f) = rc.function {
                                if let Some(name) = f.name {
                                    let args = match f.arguments {
                                        Some(Value::String(s)) => {
                                            serde_json::from_str(&s).unwrap_or_else(|_| json!({}))
                                        }
                                        Some(v) => v,
                                        None => json!({}),
                                    };
                                    tool_calls.push(LlmToolCall {
                                        id: rc
                                            .id
                                            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                                        name,
                                        arguments: args,
                                    });
                                }
                            }
                        }
                    }
                }
                if ev.done.unwrap_or(false) {
                    got_meaningful = true;
                    eval_tokens = ev.eval_count.unwrap_or(0);
                    let dur_ns = ev.eval_duration.unwrap_or(0);
                    if dur_ns > 0 && eval_tokens > 0 {
                        tokens_per_sec = (eval_tokens as f64 / (dur_ns as f64 / 1e9)) as f32;
                    }
                }
            }
            Ok(got_meaningful)
        };

        loop {
            // Before any token has arrived, allow `model_load`; once tokens start flowing, enforce `token_stall`.
            let wait_dur = if !first_chunk_seen {
                timeouts.model_load.saturating_sub(t0.elapsed()).max(timeouts.token_stall)
            } else {
                timeouts.token_stall
            };
            let err_kind = if !first_chunk_seen {
                TimeoutPhaseError::ModelLoadTimeout
            } else {
                TimeoutPhaseError::TokenStallTimeout
            };

            let next = run_with_phase_timeout(
                next_stream_item(stream.as_mut()),
                wait_dur,
                err_kind,
                cancel,
            )
            .await
            .map_err(|e| e.to_string())?;

            let Some(chunk) = next else { break };
            raw_buf.extend_from_slice(&chunk);

            while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
                let line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line_bytes);
                if process_ndjson_line(&line, &mut on_text_delta)? {
                    first_chunk_seen = true;
                }
            }
        }
        if !raw_buf.is_empty() {
            let tail = String::from_utf8_lossy(&raw_buf);
            let _ = process_ndjson_line(&tail, &mut on_text_delta)?;
        }

        let (tail_vis, full_vis, extracted_thought) = filter.finish();
        if !tail_vis.is_empty() {
            if ttft_ms == 0 {
                ttft_ms = t0.elapsed().as_millis() as u64;
            }
            on_text_delta(&tail_vis);
        }
        if !extracted_thought.is_empty() {
            if !thought_acc.is_empty() {
                thought_acc.push('\n');
            }
            thought_acc.push_str(&extracted_thought);
        }

        let mut clean_text = full_vis;
        if tool_calls.is_empty() {
            if let Some((name, arguments)) = parse_text_wrapped_tool_call(&clean_text) {
                tool_calls.push(LlmToolCall {
                    id: uuid::Uuid::new_v4().to_string(),
                    name,
                    arguments,
                });
                if let Some(idx) = clean_text.find("call:") {
                    clean_text = clean_text[..idx].trim().to_string();
                }
            }
        }

        Ok(OllamaGenerateResult {
            text: clean_text,
            thought: thought_acc,
            tool_calls,
            ttft_ms,
            total_ms: t0.elapsed().as_millis() as u64,
            eval_tokens,
            tokens_per_sec,
        })
    }
}

async fn next_stream_item<S, B, E>(mut stream: Pin<&mut S>) -> Result<Option<B>, String>
where
    S: Stream<Item = Result<B, E>> + ?Sized,
    E: std::fmt::Display,
{
    match std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
        Some(Ok(b)) => Ok(Some(b)),
        Some(Err(e)) => Err(e.to_string()),
        None => Ok(None),
    }
}
