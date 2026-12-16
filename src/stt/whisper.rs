use crate::audio::resample::{encode_wav_pcm16, normalize_speech_for_stt};
use crate::config::resolve_asset;
use crate::diag;
use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

const WHISPER_PORT: u16 = 47629;

#[derive(Deserialize)]
struct WhisperJsonResponse {
    text: Option<String>,
}

struct ServerProc {
    child: Child,
    job_handle: isize,
}

impl Drop for ServerProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if self.job_handle != 0 {
            unsafe {
                CloseHandle(self.job_handle as HANDLE);
            }
        }
    }
}

fn attach_kill_on_close_job(child: &Child) -> isize {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return 0;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok != 0 {
            let _ = AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE);
        }
        job as isize
    }
}

#[derive(Clone)]
pub struct WhisperServerManager {
    proc_holder: Arc<Mutex<Option<ServerProc>>>,
    spawn_mutex: Arc<tokio::sync::Mutex<()>>,
    client: reqwest::Client,
}

impl WhisperServerManager {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .pool_max_idle_per_host(2)
            .connect_timeout(Duration::from_secs(3))
            .build()
            .expect("reqwest client");
        Self {
            proc_holder: Arc::new(Mutex::new(None)),
            spawn_mutex: Arc::new(tokio::sync::Mutex::new(())),
            client,
        }
    }

    pub fn is_running(&self) -> bool {
        let mut guard = self.proc_holder.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sp) = guard.as_mut() {
            if sp.child.try_wait().ok().flatten().is_none() {
                return true;
            }
            *guard = None;
        }
        false
    }

    pub fn stop(&self) {
        let taken = self.proc_holder.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(taken);
    }

    pub async fn ensure_running(&self, cancel: Option<&CancellationToken>) -> Result<(), String> {
        if self.is_running() {
            return Ok(());
        }
        let _spawn_lock = self.spawn_mutex.lock().await;
        if self.is_running() {
            return Ok(());
        }

        let rt_dir = resolve_asset(&["runtime", "whisper"]);
        let exe = rt_dir.join("whisper-server.exe");
        let model = resolve_asset(&["models", "whisper", "ggml-small.en-q5_1.bin"]);
        if !exe.is_file() {
            return Err(format!("Missing whisper-server.exe at {}", exe.display()));
        }
        if !model.is_file() {
            return Err(format!("Missing whisper model at {}", model.display()));
        }

        // Fast Ryzen 5 9600X profile: -t 8 -ac 512 (covers 10.24s in ~540-720ms) -bo 1 -bs 1
        // Crucially: NO `--carry-initial-prompt` (which caused v4 "and C++" hallucinations).
        let mut cmd = Command::new(&exe);
        cmd.current_dir(&rt_dir)
            .arg("-m")
            .arg(&model)
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(WHISPER_PORT.to_string())
            .arg("-t")
            .arg("8")
            .arg("-ac")
            .arg("512")
            .arg("-bo")
            .arg("1")
            .arg("-bs")
            .arg("1")
            .arg("-l")
            .arg("en")
            .arg("-nt")
            .arg("--suppress-nst")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000);

        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start whisper-server: {e}"))?;
        let job_handle = attach_kill_on_close_job(&child);
        {
            let mut guard = self.proc_holder.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(ServerProc { child, job_handle });
        }

        let deadline = Instant::now() + Duration::from_secs(12);
        let probe_url = format!("http://127.0.0.1:{WHISPER_PORT}/");
        while Instant::now() < deadline {
            if let Some(c) = cancel {
                if c.is_cancelled() {
                    self.stop();
                    return Err("Cancelled".into());
                }
            }
            let fut = self.client.get(&probe_url).timeout(Duration::from_millis(500)).send();
            if let Ok(resp) = fut.await {
                if resp.status().is_success() {
                    diag::info("STT", "whisper-server.exe ready (-t 8 -ac 512)");
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
        self.stop();
        Err("whisper-server failed to become ready within 12s".into())
    }

    /// Formats technical biasing terms cleanly so Whisper treats them as domain vocabulary, not comma lists to parrot.
    fn format_prompt_bias(hints: &str) -> String {
        let trimmed = hints.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        format!("Vocabulary: {trimmed}.")
    }

    pub async fn transcribe_samples(
        &self,
        samples_16k: &[f32],
        vocab_hints: &str,
        is_partial: bool,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        if samples_16k.len() < 1600 {
            return Ok(String::new());
        }
        // `-ac 512` covers up to 10.24s per pass cleanly; for >9.5s utterances segment cleanly into
        // overlapping windows so long speech up to 28s is never silently truncated.
        let win_samples = 152_000usize; // 9.5s @ 16kHz
        if samples_16k.len() <= win_samples || is_partial {
            let start = if is_partial {
                samples_16k.len().saturating_sub(win_samples)
            } else {
                0
            };
            let conditioned = normalize_speech_for_stt(&samples_16k[start..]);
            let wav_bytes = encode_wav_pcm16(&conditioned, 16_000)?;
            return self
                .transcribe_wav(wav_bytes, vocab_hints, is_partial, cancel)
                .await;
        }

        let step = 144_000usize; // 9.0s step (0.5s overlap)
        let mut combined = Vec::new();
        let mut offset = 0usize;
        while offset < samples_16k.len() {
            let end = (offset + win_samples).min(samples_16k.len());
            let slice = &samples_16k[offset..end];
            if slice.len() >= 1600 {
                let conditioned = normalize_speech_for_stt(slice);
                let wav_bytes = encode_wav_pcm16(&conditioned, 16_000)?;
                let seg = self
                    .transcribe_wav(wav_bytes, vocab_hints, false, cancel)
                    .await?;
                if !seg.trim().is_empty() {
                    combined.push(seg.trim().to_string());
                }
            }
            if end >= samples_16k.len() {
                break;
            }
            offset += step;
        }
        Ok(combined.join(" "))
    }

    pub async fn transcribe_wav(
        &self,
        wav_bytes: Vec<u8>,
        vocab_hints: &str,
        is_partial: bool,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        self.ensure_running(Some(cancel)).await?;
        if cancel.is_cancelled() {
            return Err("Cancelled".into());
        }

        let wav_len = wav_bytes.len();
        let t0 = Instant::now();
        let file_part = Part::bytes(wav_bytes)
            .file_name("command.wav")
            .mime_str("audio/wav")
            .map_err(|e| e.to_string())?;
        let mut form = Form::new()
            .part("file", file_part)
            .text("response_format", "json")
            .text("temperature", "0.0");

        let bias = Self::format_prompt_bias(vocab_hints);
        if !bias.is_empty() {
            form = form.text("prompt", bias);
        }

        let url = format!("http://127.0.0.1:{WHISPER_PORT}/inference");
        let req_fut = self
            .client
            .post(&url)
            .multipart(form)
            .timeout(Duration::from_secs(if is_partial { 5 } else { 20 }))
            .send();

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("Cancelled".into()),
            r = req_fut => r.map_err(|e| format!("whisper-server request failed: {e}"))?,
        };

        if !resp.status().is_success() {
            let status = resp.status();
            let body = tokio::select! {
                _ = cancel.cancelled() => return Err("Cancelled".into()),
                b = resp.text() => b.unwrap_or_default(),
            };
            return Err(format!("whisper-server HTTP {status}: {body}"));
        }

        let parsed: WhisperJsonResponse = tokio::select! {
            _ = cancel.cancelled() => return Err("Cancelled".into()),
            j = resp.json() => j.map_err(|e| e.to_string())?,
        };

        let cleaned = clean_whisper_hallucinations(parsed.text.unwrap_or_default().trim());
        diag::debug(
            "STT",
            format!(
                "whisper {} ({}B, {}ms) -> {:?}",
                if is_partial { "partial" } else { "final" },
                wav_len,
                t0.elapsed().as_millis(),
                cleaned
            ),
        );
        Ok(cleaned)
    }
}

pub fn clean_whisper_hallucinations(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if (trimmed.starts_with('[') && trimmed.ends_with(']'))
        || (trimmed.starts_with('(') && trimmed.ends_with(')'))
        || lower == "you"
        || lower == "thank you."
        || lower == "thanks for watching."
        || lower.starts_with("vocabulary:")
    {
        return String::new();
    }
    trimmed.to_string()
}
