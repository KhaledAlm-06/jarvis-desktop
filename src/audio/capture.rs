use crate::audio::resample::{
    compute_rms_and_dbfs, downmix_interleaved_to_mono, peak_and_nan_check, PreRollRingBuffer,
    SincResampler, TARGET_SAMPLE_RATE,
};
use crate::audio::vad::{SileroVad, SILERO_WINDOW_SAMPLES};
use crate::audio::{device_display_name, pick_capture_device};
use crate::diag;
use crate::stt::whisper::WhisperServerManager;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use ringbuf::traits::{Consumer, Producer, Split};
use ringbuf::HeapRb;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopbackTestResult {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub duration_ms: u32,
    pub peak: f32,
    pub rms_dbfs: f32,
    pub clipping_percent: f32,
    pub device_name: String,
    pub bluetooth_warning: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UtteranceConfig {
    pub vad_threshold: f32,
    pub vad_silence_ms: u32,
    pub initial_wait_ms: u32,
    pub max_speech_ms: u32,
    pub echo_guard_ms: u32,
    pub seed_preroll: bool,
    pub vocab_hints: String,
}

impl Default for UtteranceConfig {
    fn default() -> Self {
        Self {
            vad_threshold: 0.45,
            vad_silence_ms: 820,
            initial_wait_ms: 6000,
            max_speech_ms: 28_000,
            echo_guard_ms: 220,
            seed_preroll: true,
            vocab_hints: "Jarvis, Rust, Lua, Electron, C#, C++, Ollama, Gemini, PowerShell, VRAM".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct UtteranceResult {
    pub samples_16k: Vec<f32>,
    pub final_transcript: String,
    pub timed_out_silent: bool,
}

#[derive(Debug, Clone)]
pub struct CaptureFrame {
    pub samples_16k: Vec<f32>,
    pub dbfs: f32,
    pub rms: f32,
}

#[derive(Debug, Clone)]
pub struct CaptureStatus {
    pub active_device: Option<String>,
    pub bluetooth_warning: Option<String>,
    pub native_sample_rate: u32,
    pub native_channels: u16,
}

/// Shared WASAPI capture hub:
/// Single shared-mode stream -> anti-aliased 16 kHz mono resampler -> fanned out to
/// subscribers + 500 ms pre-roll ring buffer. Recovers automatically from hotplug/unplug.
#[derive(Clone)]
pub struct SharedCaptureHub {
    stop_flag: Arc<AtomicBool>,
    reopen_flag: Arc<AtomicBool>,
    explicit_device: Arc<Mutex<String>>,
    prefer_non_headset: Arc<AtomicBool>,
    status: Arc<Mutex<CaptureStatus>>,
    preroll: Arc<Mutex<PreRollRingBuffer>>,
    subscribers: Arc<Mutex<Vec<mpsc::Sender<CaptureFrame>>>>,
    cached_vad: Arc<Mutex<Option<SileroVad>>>,
}

impl SharedCaptureHub {
    pub fn start(explicit_device: String, prefer_non_headset: bool) -> Self {
        let hub = Self {
            stop_flag: Arc::new(AtomicBool::new(false)),
            reopen_flag: Arc::new(AtomicBool::new(false)),
            explicit_device: Arc::new(Mutex::new(explicit_device)),
            prefer_non_headset: Arc::new(AtomicBool::new(prefer_non_headset)),
            status: Arc::new(Mutex::new(CaptureStatus {
                active_device: None,
                bluetooth_warning: None,
                native_sample_rate: 48_000,
                native_channels: 1,
            })),
            // 500 ms @ 16 kHz = 8000 samples
            preroll: Arc::new(Mutex::new(PreRollRingBuffer::new(8_000))),
            subscribers: Arc::new(Mutex::new(Vec::new())),
            cached_vad: Arc::new(Mutex::new(None)),
        };
        let clone = hub.clone();
        std::thread::Builder::new()
            .name("jarvis-wasapi-capture".into())
            .spawn(move || clone.capture_loop())
            .expect("spawn capture thread");
        hub
    }

    pub fn subscribe(&self) -> mpsc::Receiver<CaptureFrame> {
        let (tx, rx) = mpsc::channel();
        self.subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(tx);
        rx
    }

    pub fn subscribe_with_preroll(&self, want_preroll: bool) -> (mpsc::Receiver<CaptureFrame>, Vec<f32>) {
        // Hold preroll lock briefly around snapshot + subscriber push so no gap or duplicate frames occur.
        let pr_guard = self.preroll.lock().unwrap_or_else(|e| e.into_inner());
        let snap = if want_preroll {
            pr_guard.snapshot()
        } else {
            Vec::new()
        };
        let (tx, rx) = mpsc::channel();
        self.subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(tx);
        drop(pr_guard);
        (rx, snap)
    }

    pub fn preroll_snapshot(&self) -> Vec<f32> {
        self.preroll
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot()
    }

    pub fn status(&self) -> CaptureStatus {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_device_preferences(&self, device_name: String, prefer_non_headset: bool) {
        let mut dev_guard = self.explicit_device.lock().unwrap_or_else(|e| e.into_inner());
        let prev_pref = self.prefer_non_headset.load(Ordering::Relaxed);
        if *dev_guard == device_name && prev_pref == prefer_non_headset {
            return;
        }
        *dev_guard = device_name;
        self.prefer_non_headset
            .store(prefer_non_headset, Ordering::Relaxed);
        self.reopen_flag.store(true, Ordering::Release);
    }

    pub fn shutdown(&self) {
        self.stop_flag.store(true, Ordering::Release);
    }

    /// Captures a clean raw 3.0-second microphone sample for the Settings audio loopback test.
    pub fn record_loopback_3s(&self, cancel: &CancellationToken) -> Result<LoopbackTestResult, String> {
        let rx = self.subscribe();
        let target_samples = TARGET_SAMPLE_RATE as usize * 3;
        let mut recorded = Vec::with_capacity(target_samples + 1024);
        let deadline = Instant::now() + Duration::from_secs(5);
        while recorded.len() < target_samples && Instant::now() < deadline {
            if cancel.is_cancelled() {
                return Err("Cancelled".into());
            }
            match rx.recv_timeout(Duration::from_millis(80)) {
                Ok(frame) => recorded.extend_from_slice(&frame.samples_16k),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            }
        }
        if recorded.is_empty() {
            return Err("No audio captured from active microphone".into());
        }
        recorded.truncate(target_samples);
        let (_, rms_dbfs) = compute_rms_and_dbfs(&recorded);
        let (peak, _) = peak_and_nan_check(&recorded);
        let clipped = recorded.iter().filter(|&&s| s.abs() >= 0.99).count();
        let clipping_percent = (clipped as f32 / recorded.len() as f32) * 100.0;
        let st = self.status();
        Ok(LoopbackTestResult {
            duration_ms: ((recorded.len() as u64 * 1000) / TARGET_SAMPLE_RATE as u64) as u32,
            samples: recorded,
            sample_rate: TARGET_SAMPLE_RATE,
            peak,
            rms_dbfs,
            clipping_percent,
            device_name: st.active_device.unwrap_or_else(|| "Unknown".into()),
            bluetooth_warning: st.bluetooth_warning,
        })
    }

    /// Records a single spoken utterance with ONE 500 ms pre-roll, chime echo guard,
    /// Silero VAD end-of-speech, live sliding-window partial Whisper transcripts, and final transcription.
    pub async fn capture_and_transcribe_utterance(
        &self,
        cfg: UtteranceConfig,
        whisper: &WhisperServerManager,
        mut on_partial: impl FnMut(&str),
        mut on_transcribing_start: impl FnMut(),
        cancel: &CancellationToken,
    ) -> Result<UtteranceResult, String> {
        let mut vad = {
            let mut guard = self.cached_vad.lock().unwrap_or_else(|e| e.into_inner());
            match guard.take() {
                Some(mut v) => {
                    v.reset();
                    v
                }
                None => SileroVad::load_default()?,
            }
        };

        // Single clean atomic subscribe + pre-roll snapshot (NO double pre-roll!).
        let (rx, preroll_init) = self.subscribe_with_preroll(cfg.seed_preroll && cfg.echo_guard_ms == 0);
        // Keep only a 500 ms rolling ring BEFORE speech onset so initial_wait silence never eats Whisper's -ac 512 budget!
        let mut pre_speech_ring = PreRollRingBuffer::new(8_000);
        if !preroll_init.is_empty() {
            pre_speech_ring.push_slice(&preroll_init);
        }
        let mut captured = Vec::<f32>::with_capacity(16_000 * 6);

        let start_at = Instant::now();
        let guard_until = start_at + Duration::from_millis(cfg.echo_guard_ms as u64);
        let wait_deadline = start_at + Duration::from_millis(cfg.initial_wait_ms.max(1000) as u64);
        let hard_cap = start_at + Duration::from_millis(cfg.max_speech_ms.max(5000) as u64);

        let mut vad_pending = Vec::<f32>::with_capacity(SILERO_WINDOW_SAMPLES * 2);
        let mut heard_speech = false;
        let mut speech_streak = 0u32;
        let mut last_speech_at = Instant::now();
        let mut last_partial_len = 0usize;
        let mut last_partial_at = Instant::now();
        let mut partial_task: Option<tokio::task::JoinHandle<Result<String, String>>> = None;
        let mut partial_cancel: Option<CancellationToken> = None;

        loop {
            if cancel.is_cancelled() {
                if let Some(c) = partial_cancel.take() {
                    c.cancel();
                }
                if let Some(h) = partial_task.take() {
                    h.abort();
                }
                *self.cached_vad.lock().unwrap_or_else(|e| e.into_inner()) = Some(vad);
                return Err("Cancelled".into());
            }

            if let Some(h) = &partial_task {
                if h.is_finished() {
                    if let Some(finished) = partial_task.take() {
                        partial_cancel = None;
                        if let Ok(Ok(txt)) = finished.await {
                            if !txt.trim().is_empty() {
                                on_partial(&txt);
                            }
                        }
                    }
                }
            }

            if !heard_speech && Instant::now() >= wait_deadline {
                *self.cached_vad.lock().unwrap_or_else(|e| e.into_inner()) = Some(vad);
                return Ok(UtteranceResult {
                    samples_16k: Vec::new(),
                    final_transcript: String::new(),
                    timed_out_silent: true,
                });
            }
            if Instant::now() >= hard_cap {
                break;
            }
            if heard_speech
                && last_speech_at.elapsed() >= Duration::from_millis(cfg.vad_silence_ms as u64)
            {
                break;
            }

            match rx.try_recv() {
                Ok(frame) => {
                    let now = Instant::now();
                    if now < guard_until {
                        continue;
                    }

                    if heard_speech {
                        captured.extend_from_slice(&frame.samples_16k);
                    } else {
                        pre_speech_ring.push_slice(&frame.samples_16k);
                    }
                    vad_pending.extend_from_slice(&frame.samples_16k);

                    while vad_pending.len() >= SILERO_WINDOW_SAMPLES {
                        let win: Vec<f32> = vad_pending.drain(..SILERO_WINDOW_SAMPLES).collect();
                        let prob = vad.process_frame(&win).unwrap_or(0.0);
                        if prob >= cfg.vad_threshold {
                            speech_streak += 1;
                            if speech_streak >= 2 {
                                if !heard_speech {
                                    heard_speech = true;
                                    captured.extend_from_slice(&pre_speech_ring.snapshot());
                                    pre_speech_ring.clear();
                                    last_partial_len = 0;
                                    last_partial_at = now;
                                }
                                last_speech_at = now;
                            }
                        } else {
                            speech_streak = 0;
                        }
                    }

                    // Live partial STT every ~650ms once speech has started (sliding tail window <= 9.5s)
                    if heard_speech
                        && partial_task.is_none()
                        && captured.len().saturating_sub(last_partial_len) >= 8_000
                        && last_partial_at.elapsed() >= Duration::from_millis(650)
                    {
                        last_partial_len = captured.len();
                        last_partial_at = now;
                        let win_start = captured.len().saturating_sub(152_000);
                        let snap = captured[win_start..].to_vec();
                        let wm = whisper.clone();
                        let hints = cfg.vocab_hints.clone();
                        let c_sub = cancel.child_token();
                        let c_clone = c_sub.clone();
                        partial_cancel = Some(c_sub);
                        partial_task = Some(tokio::spawn(async move {
                            wm.transcribe_samples(&snap, &hints, true, &c_clone).await
                        }));
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    tokio::time::sleep(Duration::from_millis(16)).await;
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        }

        if let Some(c) = partial_cancel.take() {
            c.cancel();
        }
        if let Some(h) = partial_task.take() {
            let _ = tokio::time::timeout(Duration::from_millis(350), h).await;
        }
        *self.cached_vad.lock().unwrap_or_else(|e| e.into_inner()) = Some(vad);

        if !heard_speech || captured.len() < 3200 {
            return Ok(UtteranceResult {
                samples_16k: Vec::new(),
                final_transcript: String::new(),
                timed_out_silent: true,
            });
        }

        on_transcribing_start();
        let final_transcript = whisper
            .transcribe_samples(&captured, &cfg.vocab_hints, false, cancel)
            .await?;

        Ok(UtteranceResult {
            samples_16k: captured,
            final_transcript,
            timed_out_silent: false,
        })
    }

    fn capture_loop(&self) {
        while !self.stop_flag.load(Ordering::Acquire) {
            self.reopen_flag.store(false, Ordering::Release);
            let pref_name = self.explicit_device.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let prefer_non_hs = self.prefer_non_headset.load(Ordering::Relaxed);
            let (chosen_name, bt_warn) = pick_capture_device(&pref_name, prefer_non_hs);
            if let Some(ref w) = bt_warn {
                diag::warn("Audio", w.clone());
            }

            let stream_err = Arc::new(AtomicBool::new(false));
            match self.open_device_stream(chosen_name.as_deref(), bt_warn, &stream_err) {
                Ok((stream, initial_default, active_name, dsp_stop)) => {
                    let mut ticks = 0u32;
                    while !self.stop_flag.load(Ordering::Acquire)
                        && !self.reopen_flag.load(Ordering::Acquire)
                        && !stream_err.load(Ordering::Acquire)
                    {
                        std::thread::sleep(Duration::from_millis(350));
                        ticks += 1;
                        let exp = self.explicit_device.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        let exp_trimmed = exp.trim();
                        if exp_trimmed.is_empty() {
                            let current_def = cpal::default_host()
                                .default_input_device()
                                .and_then(|d| device_display_name(&d));
                            if current_def != initial_default {
                                diag::info("Audio", "Default input device changed; recovering WASAPI capture");
                                break;
                            }
                        } else if !active_name.eq_ignore_ascii_case(exp_trimmed) && ticks % 4 == 0 {
                            // Explicit pinned device was temporarily missing — recover as soon as replugged
                            if crate::audio::list_input_devices()
                                .iter()
                                .any(|d| d.name.eq_ignore_ascii_case(exp_trimmed))
                            {
                                diag::info("Audio", format!("Pinned mic '{}' reconnected; switching back", exp_trimmed));
                                break;
                            }
                        }
                    }
                    dsp_stop.store(true, Ordering::Release);
                    drop(stream);
                }
                Err(e) => {
                    diag::warn("Audio", format!("WASAPI capture open retry in 1.5s: {e}"));
                    std::thread::sleep(Duration::from_millis(1500));
                }
            }
        }
    }

    fn open_device_stream(
        &self,
        chosen_name: Option<&str>,
        bt_warn: Option<String>,
        stream_err: &Arc<AtomicBool>,
    ) -> Result<(Stream, Option<String>, String, Arc<AtomicBool>), String> {
        let host = cpal::default_host();
        let default_name = host
            .default_input_device()
            .and_then(|d| device_display_name(&d));
        let device = if let Some(target) = chosen_name {
            host.input_devices()
                .ok()
                .and_then(|mut it| {
                    it.find(|d| device_display_name(d).map(|n| n == target).unwrap_or(false))
                })
                .or_else(|| host.default_input_device())
        } else {
            host.default_input_device()
        }
        .ok_or_else(|| "No WASAPI capture device available".to_string())?;

        let actual_name = device_display_name(&device).unwrap_or_else(|| "Microphone".into());
        let def_cfg = device
            .default_input_config()
            .map_err(|e| format!("Capture config error: {e}"))?;
        let sr = def_cfg.sample_rate();
        let ch = def_cfg.channels().max(1) as usize;
        let cfg: StreamConfig = def_cfg.config();

        {
            let mut st = self.status.lock().unwrap_or_else(|e| e.into_inner());
            st.active_device = Some(actual_name.clone());
            st.bluetooth_warning = bt_warn;
            st.native_sample_rate = sr;
            st.native_channels = ch as u16;
        }
        diag::info("Audio", format!("WASAPI capture active: '{}' ({sr} Hz, {ch} ch)", actual_name));

        let dsp_stop = Arc::new(AtomicBool::new(false));
        let err_flag = Arc::clone(stream_err);
        // Lock-free SPSC ring buffer (~1.5s @ native rate*ch) so CPAL real-time callback never allocates or locks Mutex.
        let cap_samples = ((sr as usize) * ch * 2).max(32_768);
        let rb = HeapRb::<f32>::new(cap_samples);
        let (mut prod, mut cons) = rb.split();

        let resampler = SincResampler::new(sr, TARGET_SAMPLE_RATE);
        let preroll = Arc::clone(&self.preroll);
        let subs = Arc::clone(&self.subscribers);
        let dsp_stop_w = Arc::clone(&dsp_stop);
        let app_stop_w = Arc::clone(&self.stop_flag);
        std::thread::Builder::new()
            .name("jarvis-capture-dsp".into())
            .spawn(move || {
                let mut resampler = resampler;
                let mut batch = vec![0.0f32; (sr as usize * ch / 50).max(1024)];
                while !dsp_stop_w.load(Ordering::Acquire) && !app_stop_w.load(Ordering::Acquire) {
                    let n = cons.pop_slice(&mut batch);
                    if n == 0 {
                        std::thread::sleep(Duration::from_millis(6));
                        continue;
                    }
                    dispatch_capture_worker(&batch[..n], ch, &mut resampler, &preroll, &subs);
                }
            })
            .map_err(|e| format!("Failed spawning capture DSP worker: {e}"))?;

        let stream = match def_cfg.sample_format() {
            SampleFormat::F32 => {
                let ef = Arc::clone(&err_flag);
                device
                    .build_input_stream(
                        cfg,
                        move |data: &[f32], _| {
                            let _ = prod.push_slice(data);
                        },
                        move |e| {
                            diag::warn("Audio", format!("WASAPI capture disconnected: {e}"));
                            ef.store(true, Ordering::Release);
                        },
                        None,
                    )
                    .map_err(|e| {
                        dsp_stop.store(true, Ordering::Release);
                        e.to_string()
                    })?
            }
            SampleFormat::I16 => {
                let ef = Arc::clone(&err_flag);
                device
                    .build_input_stream(
                        cfg,
                        move |data: &[i16], _| {
                            for &s in data {
                                let v = if s < 0 { s as f32 / 32768.0 } else { s as f32 / 32767.0 };
                                let _ = prod.try_push(v);
                            }
                        },
                        move |e| {
                            diag::warn("Audio", format!("WASAPI capture disconnected: {e}"));
                            ef.store(true, Ordering::Release);
                        },
                        None,
                    )
                    .map_err(|e| {
                        dsp_stop.store(true, Ordering::Release);
                        e.to_string()
                    })?
            }
            SampleFormat::I32 => {
                let ef = Arc::clone(&err_flag);
                device
                    .build_input_stream(
                        cfg,
                        move |data: &[i32], _| {
                            for &s in data {
                                let _ = prod.try_push((s as f64 / 2147483648.0) as f32);
                            }
                        },
                        move |e| {
                            diag::warn("Audio", format!("WASAPI capture disconnected: {e}"));
                            ef.store(true, Ordering::Release);
                        },
                        None,
                    )
                    .map_err(|e| {
                        dsp_stop.store(true, Ordering::Release);
                        e.to_string()
                    })?
            }
            SampleFormat::U16 => {
                let ef = Arc::clone(&err_flag);
                device
                    .build_input_stream(
                        cfg,
                        move |data: &[u16], _| {
                            for &s in data {
                                let _ = prod.try_push((s as f32 / 32767.5) - 1.0);
                            }
                        },
                        move |e| {
                            diag::warn("Audio", format!("WASAPI capture disconnected: {e}"));
                            ef.store(true, Ordering::Release);
                        },
                        None,
                    )
                    .map_err(|e| {
                        dsp_stop.store(true, Ordering::Release);
                        e.to_string()
                    })?
            }
            other => {
                dsp_stop.store(true, Ordering::Release);
                return Err(format!("Unsupported capture format: {other:?}"));
            }
        };

        stream.play().map_err(|e| {
            dsp_stop.store(true, Ordering::Release);
            e.to_string()
        })?;
        Ok((stream, default_name, actual_name, dsp_stop))
    }
}

fn dispatch_capture_worker(
    interleaved: &[f32],
    channels: usize,
    resampler: &mut SincResampler,
    preroll: &Arc<Mutex<PreRollRingBuffer>>,
    subs: &Arc<Mutex<Vec<mpsc::Sender<CaptureFrame>>>>,
) {
    let mono = downmix_interleaved_to_mono(interleaved, channels);
    let samples_16k = resampler.process(&mono);
    if samples_16k.is_empty() {
        return;
    }
    if let Ok(mut pr) = preroll.lock() {
        pr.push_slice(&samples_16k);
    }
    let (rms, dbfs) = compute_rms_and_dbfs(&samples_16k);
    let frame = CaptureFrame {
        samples_16k,
        dbfs,
        rms,
    };
    if let Ok(mut guard) = subs.lock() {
        guard.retain(|tx| tx.send(frame.clone()).is_ok());
    }
}
