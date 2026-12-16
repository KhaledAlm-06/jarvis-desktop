use crate::ai::gemini::{GeminiClient, TtsStyle};
use crate::audio::capture::SharedCaptureHub;
use crate::audio::playback::AudioPlayback;
use crate::audio::resample::{compute_rms_and_dbfs, write_wav_pcm16_file};
use crate::config::app_data_dir;
use crate::diag;
use crate::privacy::PrivacyGuard;
use crate::tts::kokoro::KokoroTtsEngine;
use crate::turn::TurnEngine;
use hound::WavReader;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UtteranceDiag {
    pub engine: String, // "gemini" | "local_fallback"
    pub model: String,
    pub fallback_reason: Option<String>,
    pub source_sample_rate: u32,
    pub output_device: String,
    pub output_sample_rate: u32,
    pub output_channels: u16,
    pub output_format: String,
    pub output_is_bluetooth: bool,
    pub mic_device: String,
    pub mic_stream_state: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsEngineStatus {
    pub engine: &'static str, // "gemini" | "local_fallback"
    pub model: String,
    pub reason: Option<String>,
    pub utterance: Option<UtteranceDiag>,
}

/// Normalizes offline Kokoro PCM loudness to match Gemini (~0.145 RMS) while soft-limiting peaks <= 0.92.
pub fn normalize_kokoro_loudness(pcm: &mut [f32], target_rms: f32) {
    if pcm.is_empty() {
        return;
    }
    let (rms, _) = compute_rms_and_dbfs(pcm);
    if rms < 1e-4 {
        return;
    }
    let gain = (target_rms / rms).clamp(0.5, 2.8);
    for s in pcm.iter_mut() {
        let mut x = *s * gain;
        if x.abs() > 0.85 {
            x = x.signum() * (0.85 + 0.07 * ((x.abs() - 0.85) / 0.35).tanh());
        }
        *s = x.clamp(-0.94, 0.94);
    }
}

#[derive(Clone)]
pub struct TtsCoordinator {
    gemini: GeminiClient,
    kokoro: KokoroTtsEngine,
    playback: AudioPlayback,
    capture: Arc<Mutex<Option<SharedCaptureHub>>>,
    rate_limit_until: Arc<Mutex<HashMap<String, Instant>>>,
    preview_last_at: Arc<Mutex<HashMap<String, Instant>>>,
    last_utterance: Arc<Mutex<Option<UtteranceDiag>>>,
}

impl TtsCoordinator {
    pub fn new(gemini: GeminiClient, kokoro: KokoroTtsEngine, playback: AudioPlayback) -> Self {
        Self {
            gemini,
            kokoro,
            playback,
            capture: Arc::new(Mutex::new(None)),
            rate_limit_until: Arc::new(Mutex::new(HashMap::new())),
            preview_last_at: Arc::new(Mutex::new(HashMap::new())),
            last_utterance: Arc::new(Mutex::new(None)),
        }
    }

    pub fn attach_capture(&self, capture: SharedCaptureHub) {
        *self.capture.lock().unwrap_or_else(|e| e.into_inner()) = Some(capture);
    }

    pub fn playback_flush(&self) {
        let _ = self.playback.flush();
    }

    pub fn last_utterance_diag(&self) -> Option<UtteranceDiag> {
        self.last_utterance
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn is_model_rate_limited(&self, model: &str) -> Option<u64> {
        let mut guard = self
            .rate_limit_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(until) = guard.get(model).copied() {
            let now = Instant::now();
            if let Some(rem) = until.checked_duration_since(now) {
                if !rem.is_zero() {
                    return Some(rem.as_secs().max(1));
                }
            }
            guard.remove(model);
        }
        None
    }

    pub fn is_rate_limited(&self) -> Option<u64> {
        let guard = self
            .rate_limit_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        guard
            .values()
            .filter_map(|u| u.checked_duration_since(now))
            .map(|d| d.as_secs().max(1))
            .min()
    }

    fn note_rate_limit(&self, model: &str, secs: u64) {
        self.rate_limit_until
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(model.to_string(), Instant::now() + Duration::from_secs(secs));
    }

    fn tts_model_candidates(&self, primary: &str) -> Vec<String> {
        let mut list = vec![primary.trim().to_string()];
        for fallback in [
            "gemini-3.8-flash-tts",
            "gemini-3.8-flash-lite-tts",
            "gemini-2.5-flash-preview-tts",
        ] {
            if !list.iter().any(|m| m == fallback) {
                list.push(fallback.to_string());
            }
        }
        list
    }

    fn record_utterance_diag(
        &self,
        engine: &str,
        model: &str,
        fallback_reason: Option<&str>,
        source_sr: u32,
    ) -> UtteranceDiag {
        let out = self.playback.output_info();
        let (mic_dev, mic_state) = match self
            .capture
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|c| c.status())
        {
            Some(st) => {
                let dev = st.active_device.unwrap_or_else(|| "None".into());
                let state = if st.native_sample_rate > 0 {
                    format!(
                        "active ({} Hz, {} ch{})",
                        st.native_sample_rate,
                        st.native_channels,
                        if st.bluetooth_warning.is_some() { ", BT-warn" } else { "" }
                    )
                } else {
                    "inactive".into()
                };
                (dev, state)
            }
            None => ("Unattached".into(), "unattached".into()),
        };
        let u = UtteranceDiag {
            engine: engine.to_string(),
            model: model.to_string(),
            fallback_reason: fallback_reason.map(|s| s.to_string()),
            source_sample_rate: source_sr,
            output_device: out.device_name,
            output_sample_rate: out.sample_rate,
            output_channels: out.channels,
            output_format: out.sample_format,
            output_is_bluetooth: out.is_bluetooth,
            mic_device: mic_dev,
            mic_stream_state: mic_state,
        };
        *self.last_utterance.lock().unwrap_or_else(|e| e.into_inner()) = Some(u.clone());
        diag::info(
            "TTS-Utterance",
            format!(
                "engine={} model={} fallback={:?} src_sr={} out='{}' ({} Hz {}ch {}, bt={}) mic='{}' [{}]",
                u.engine,
                u.model,
                u.fallback_reason,
                u.source_sample_rate,
                u.output_device,
                u.output_sample_rate,
                u.output_channels,
                u.output_format,
                u.output_is_bluetooth,
                u.mic_device,
                u.mic_stream_state
            ),
        );
        u
    }

    /// Synthesizes & queues one clean chunk onto the serialized WASAPI playback worker.
    /// Gemini speaks EVERY reply (including Ollama's) unless offline, explicitly forced local,
    /// or all Gemini TTS models are rate-limited/failing (with clean Kokoro fallback).
    pub async fn speak_chunk(
        &self,
        turns: &TurnEngine,
        turn_id: u64,
        playback_gen: u64,
        api_key: Option<&str>,
        gemini_tts_model: &str,
        gemini_voice: &str,
        kokoro_voice: &str,
        style: TtsStyle,
        raw_text: &str,
        volume: f32,
        speed: f32,
        trailing_silence_ms: u32,
        force_local: bool,
        cancel: &CancellationToken,
    ) -> Result<TtsEngineStatus, String> {
        if !turns.is_current_turn(turn_id) || cancel.is_cancelled() {
            return Err("Cancelled".into());
        }
        // Scan and strip locally FIRST — never write gemini_tts audit unless Gemini is actually called!
        let spoken_payload = PrivacyGuard::redact_for_speech(raw_text);
        let text = spoken_payload.as_str().to_string();
        if text.is_empty() {
            return Ok(TtsEngineStatus {
                engine: if force_local { "local_fallback" } else { "gemini" },
                model: if force_local { format!("kokoro ({kokoro_voice})") } else { gemini_tts_model.to_string() },
                reason: None,
                utterance: None,
            });
        }

        if force_local {
            return self
                .speak_local_fallback(
                    turns,
                    turn_id,
                    playback_gen,
                    &text,
                    kokoro_voice,
                    volume,
                    speed,
                    trailing_silence_ms,
                    "Local Kokoro mode enabled".into(),
                )
                .await;
        }

        let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) else {
            return self
                .speak_local_fallback(
                    turns,
                    turn_id,
                    playback_gen,
                    &text,
                    kokoro_voice,
                    volume,
                    speed,
                    trailing_silence_ms,
                    "Offline / Gemini API key not set".into(),
                )
                .await;
        };

        let candidates = self.tts_model_candidates(gemini_tts_model);
        let mut last_err = String::from("All Gemini TTS models rate-limited");

        for model in candidates {
            if let Some(rem) = self.is_model_rate_limited(&model) {
                last_err = format!("{model} rate-limited ({rem}s cooldown)");
                continue;
            }
            if cancel.is_cancelled() || !turns.is_current_turn(turn_id) {
                return Err("Cancelled".into());
            }

            // Record external audit only right before an actual Gemini TTS request.
            PrivacyGuard::audit_gemini_tts(&spoken_payload, &model);

            let (tx, mut rx) = mpsc::channel::<(Vec<f32>, u32)>(64);
            let pb = self.playback.clone();
            let turns_c = turns.clone();
            let pad = trailing_silence_ms.clamp(150, 250);
            let recv_task = tokio::spawn(async move {
                let mut chunks = 0usize;
                let mut buffered: Option<(Vec<f32>, u32)> = None;
                while let Some((pcm, sr)) = rx.recv().await {
                    if !turns_c.is_current_turn(turn_id) {
                        return chunks;
                    }
                    chunks += 1;
                    if chunks == 1 {
                        pb.enqueue_pcm_with_options(playback_gen, pcm, sr, volume, 0, false);
                    } else {
                        if let Some((prev_pcm, prev_sr)) = buffered.take() {
                            pb.enqueue_pcm_with_options(playback_gen, prev_pcm, prev_sr, volume, 0, false);
                        }
                        buffered = Some((pcm, sr));
                    }
                }
                if let Some((last_pcm, last_sr)) = buffered.take() {
                    if turns_c.is_current_turn(turn_id) {
                        pb.enqueue_pcm_with_options(playback_gen, last_pcm, last_sr, volume, pad, false);
                    }
                } else if chunks == 1 && turns_c.is_current_turn(turn_id) {
                    pb.enqueue_pcm(
                        playback_gen,
                        vec![0.0; (24_000 * pad as usize) / 1000],
                        24_000,
                        volume,
                        0,
                    );
                }
                chunks
            });

            match self
                .gemini
                .stream_tts_chunks(
                    key,
                    &model,
                    &spoken_payload,
                    gemini_voice,
                    style.clone(),
                    tx,
                    cancel,
                )
                .await
            {
                Ok(()) => {
                    let _ = recv_task.await;
                    let u = self.record_utterance_diag("gemini", &model, None, 24_000);
                    return Ok(TtsEngineStatus {
                        engine: "gemini",
                        model,
                        reason: None,
                        utterance: Some(u),
                    });
                }
                Err(e) => {
                    let chunks_enqueued = recv_task.await.unwrap_or(0);
                    if cancel.is_cancelled() || !turns.is_current_turn(turn_id) {
                        return Err("Cancelled".into());
                    }
                    if e.contains("429") || e.to_ascii_lowercase().contains("rate limit") {
                        self.note_rate_limit(&model, 60);
                    }
                    if chunks_enqueued > 0 {
                        diag::warn(
                            "TTS",
                            format!("Gemini TTS ({model}) interrupted after {chunks_enqueued} chunks: {e}"),
                        );
                        let r = format!("Partial Gemini stream ended early: {e}");
                        let u = self.record_utterance_diag("gemini", &model, Some(&r), 24_000);
                        return Ok(TtsEngineStatus {
                            engine: "gemini",
                            model,
                            reason: Some(r),
                            utterance: Some(u),
                        });
                    }
                    diag::warn("TTS", format!("Gemini TTS {model} failed -> trying next fallback: {e}"));
                    last_err = e;
                }
            }
        }

        diag::warn("TTS", format!("All Gemini TTS models unavailable -> Kokoro fallback: {last_err}"));
        self.speak_local_fallback(
            turns,
            turn_id,
            playback_gen,
            &text,
            kokoro_voice,
            volume,
            speed,
            trailing_silence_ms,
            format!("Gemini TTS fallback: {last_err}"),
        )
        .await
    }

    async fn speak_local_fallback(
        &self,
        turns: &TurnEngine,
        turn_id: u64,
        playback_gen: u64,
        text: &str,
        kokoro_voice: &str,
        volume: f32,
        speed: f32,
        trailing_silence_ms: u32,
        reason: String,
    ) -> Result<TtsEngineStatus, String> {
        let kokoro = self.kokoro.clone();
        let txt = text.to_string();
        let voice = kokoro_voice.to_string();
        let voice_c = voice.clone();
        let (mut pcm, sr, _) =
            tokio::task::spawn_blocking(move || kokoro.synthesize(&txt, &voice_c, speed))
                .await
                .map_err(|e| e.to_string())??;

        normalize_kokoro_loudness(&mut pcm, 0.145);

        if !turns.is_current_turn(turn_id) {
            return Err("Cancelled".into());
        }
        self.playback.enqueue_pcm(
            playback_gen,
            pcm,
            sr,
            volume,
            trailing_silence_ms.clamp(150, 250),
        );
        let model_label = format!("kokoro ({voice})");
        let u = self.record_utterance_diag("local_fallback", &model_label, Some(&reason), sr);
        Ok(TtsEngineStatus {
            engine: "local_fallback",
            model: model_label,
            reason: Some(reason),
            utterance: Some(u),
        })
    }

    /// Plays a fixed, non-private preview sentence for a Gemini or Kokoro voice,
    /// cached on disk under `%APPDATA%\jarvis-v5\cache\voice-previews\` with a per-voice rate-limit guard.
    pub async fn preview_voice(
        &self,
        engine: &str,
        voice_id: &str,
        api_key: Option<&str>,
        tts_model: &str,
        volume: f32,
        speed: f32,
    ) -> Result<String, String> {
        let safe_voice: String = voice_id
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if safe_voice.is_empty() {
            return Err("Voice id is required for preview".into());
        }
        let cache_dir = app_data_dir().join("cache").join("voice-previews");
        let _ = std::fs::create_dir_all(&cache_dir);
        let cache_key = format!("{}_{}", engine, safe_voice);
        let cache_file: PathBuf = cache_dir.join(format!("{cache_key}.wav"));

        if cache_file.is_file() {
            if let Ok(reader) = WavReader::open(&cache_file) {
                let sr = reader.spec().sample_rate;
                let samples: Vec<f32> = reader
                    .into_samples::<i16>()
                    .filter_map(Result::ok)
                    .map(|s| s as f32 / 32_768.0)
                    .collect();
                if !samples.is_empty() {
                    let gen = self.playback.flush();
                    self.playback.enqueue_pcm(gen, samples, sr, volume, 180);
                    return Ok(format!("Playing cached preview for {safe_voice}"));
                }
            }
        }

        // Per-voice uncached preview cooldown (4s) to avoid hammering Gemini TTS quotas.
        {
            let mut prev = self
                .preview_last_at
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(t) = prev.get(&cache_key) {
                if t.elapsed() < Duration::from_secs(4) {
                    return Err("Please wait a moment before requesting another uncached voice preview.".into());
                }
            }
            prev.insert(cache_key.clone(), Instant::now());
        }

        const PREVIEW_SENTENCE: &str = "Good afternoon. All systems are nominal and ready at your command.";
        let cancel = CancellationToken::new();

        let (pcm, sr, source_label) = if engine == "kokoro" {
            let kokoro = self.kokoro.clone();
            let v = safe_voice.clone();
            let (mut p, sr, _) =
                tokio::task::spawn_blocking(move || kokoro.synthesize(PREVIEW_SENTENCE, &v, speed))
                    .await
                    .map_err(|e| e.to_string())??;
            normalize_kokoro_loudness(&mut p, 0.145);
            (p, sr, format!("kokoro ({safe_voice})"))
        } else {
            let key = api_key
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .ok_or_else(|| "Gemini API key required to preview uncached Gemini voices.".to_string())?;
            let payload = PrivacyGuard::prepare_for_tts(PREVIEW_SENTENCE, tts_model);
            let mut chosen = None;
            let mut last_err = String::from("Preview failed");
            for model in self.tts_model_candidates(tts_model) {
                if self.is_model_rate_limited(&model).is_some() {
                    continue;
                }
                match self
                    .gemini
                    .synthesize_tts_unary(key, &model, &payload, &safe_voice, TtsStyle::Casual, &cancel)
                    .await
                {
                    Ok((p, sr)) => {
                        chosen = Some((p, sr, model));
                        break;
                    }
                    Err(e) => {
                        if e.contains("429") || e.to_ascii_lowercase().contains("rate limit") {
                            self.note_rate_limit(&model, 60);
                        }
                        last_err = e;
                    }
                }
            }
            chosen.ok_or(last_err)?
        };

        let _ = write_wav_pcm16_file(&cache_file, &pcm, sr);
        let gen = self.playback.flush();
        self.playback.enqueue_pcm(gen, pcm, sr, volume, 180);
        Ok(format!("Synthesized & cached preview ({source_label})"))
    }
}
