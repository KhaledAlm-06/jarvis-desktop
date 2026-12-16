use crate::audio::resample::SincResampler;
use crate::audio::{device_display_name, is_bluetooth_handsfree_name, is_bluetooth_output_name};
use crate::diag;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const FAR_END_MAX_SAMPLES: usize = 16_000 * 10;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputEndpointInfo {
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: String,
    pub is_bluetooth: bool,
    pub is_bluetooth_handsfree: bool,
    pub stream_active: bool,
}

const RING_SECONDS: usize = 30;

/// Smoothly conditions TTS audio chunks: DC offset removal, soft peak limiting,
/// clean edge fades, and optional trailing silence padding (150-250 ms).
pub fn condition_tts_pcm(
    samples: &[f32],
    sample_rate: u32,
    volume: f32,
    trailing_silence_ms: u32,
    apply_fades: bool,
) -> Vec<f32> {
    if samples.is_empty() {
        return Vec::new();
    }
    let mut finite_sum = 0.0f64;
    let mut finite_count = 0usize;
    for &s in samples {
        if s.is_finite() {
            finite_sum += s as f64;
            finite_count += 1;
        }
    }
    let dc = if apply_fades && finite_count > 0 {
        let mean = (finite_sum / finite_count as f64) as f32;
        if mean.abs() > 1e-3 { mean } else { 0.0 }
    } else {
        0.0
    };
    let vol = volume.clamp(0.05, 1.5);
    let mut out = Vec::with_capacity(
        samples.len() + ((sample_rate as usize * trailing_silence_ms as usize) / 1000),
    );
    for &s in samples {
        let clean_s = if s.is_finite() { s } else { 0.0 };
        let mut x = (clean_s - dc) * vol;
        if !x.is_finite() {
            x = 0.0;
        }
        if x.abs() > 0.90 {
            x = x.signum() * (0.90 + 0.08 * ((x.abs() - 0.90) / 0.30).tanh());
        }
        out.push(x.clamp(-0.98, 0.98));
    }
    if apply_fades {
        // 3 ms click-free edge fades at chunk start/end
        let fade = ((sample_rate as f32 * 0.003) as usize).min(out.len() / 4);
        for i in 0..fade {
            let t = (i as f32 + 1.0) / (fade as f32 + 1.0);
            out[i] *= t;
            let tail = out.len() - 1 - i;
            out[tail] *= t;
        }
    }
    if trailing_silence_ms > 0 {
        let pad = (sample_rate as usize * trailing_silence_ms as usize) / 1000;
        out.resize(out.len() + pad, 0.0);
    }
    out
}

enum PlaybackCmd {
    Enqueue {
        generation: u64,
        samples: Vec<f32>,
        sample_rate: u32,
        volume: f32,
        trailing_silence_ms: u32,
        apply_fades: bool,
    },
    SetDevice {
        name: String,
    },
    WaitDrain {
        generation: u64,
        done: mpsc::Sender<()>,
    },
}

/// Lock-free serialized WASAPI playback worker.
/// The real-time audio callback ONLY reads from a lock-free `ringbuf::HeapCons<f32>`.
#[derive(Clone)]
pub struct AudioPlayback {
    cmd_tx: mpsc::Sender<PlaybackCmd>,
    flush_gen: Arc<AtomicU64>,
    playing: Arc<AtomicBool>,
    enqueuing: Arc<AtomicUsize>,
    queued_samples_est: Arc<AtomicU32>,
    output_rate: Arc<AtomicU32>,
    output_info: Arc<Mutex<OutputEndpointInfo>>,
    far_end_16k: Arc<Mutex<VecDeque<f32>>>,
}

impl AudioPlayback {
    pub fn start(initial_device: String) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PlaybackCmd>();
        let flush_gen = Arc::new(AtomicU64::new(1));
        let playing = Arc::new(AtomicBool::new(false));
        let enqueuing = Arc::new(AtomicUsize::new(0));
        let queued_samples_est = Arc::new(AtomicU32::new(0));
        let output_rate = Arc::new(AtomicU32::new(48_000));
        let output_info = Arc::new(Mutex::new(OutputEndpointInfo {
            device_name: if initial_device.trim().is_empty() {
                "Default Output".into()
            } else {
                initial_device.clone()
            },
            sample_rate: 48_000,
            channels: 2,
            sample_format: "F32".into(),
            is_bluetooth: false,
            is_bluetooth_handsfree: false,
            stream_active: false,
        }));
        let far_end_16k = Arc::new(Mutex::new(VecDeque::with_capacity(16_000 * 4)));

        let fg = Arc::clone(&flush_gen);
        let pl = Arc::clone(&playing);
        let enq = Arc::clone(&enqueuing);
        let qs = Arc::clone(&queued_samples_est);
        let orate = Arc::clone(&output_rate);
        let oinfo = Arc::clone(&output_info);
        let fe = Arc::clone(&far_end_16k);

        std::thread::Builder::new()
            .name("jarvis-audio-playback".into())
            .spawn(move || playback_worker(cmd_rx, initial_device, fg, pl, enq, qs, orate, oinfo, fe))
            .expect("spawn playback thread");

        Self {
            cmd_tx,
            flush_gen,
            playing,
            enqueuing,
            queued_samples_est,
            output_rate,
            output_info,
            far_end_16k,
        }
    }

    /// Drains queued far-end 16 kHz reference samples for acoustic echo cancellation (AEC3).
    pub fn drain_far_end_16k(&self) -> Vec<f32> {
        let Ok(mut g) = self.far_end_16k.try_lock() else {
            return Vec::new();
        };
        g.drain(..).collect()
    }

    pub fn output_info(&self) -> OutputEndpointInfo {
        self.output_info
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed) || self.queued_samples_est.load(Ordering::Relaxed) > 0
    }

    pub fn queued_samples(&self) -> u32 {
        self.queued_samples_est.load(Ordering::Relaxed)
    }

    pub fn output_rate(&self) -> u32 {
        self.output_rate.load(Ordering::Relaxed)
    }

    pub fn current_generation(&self) -> u64 {
        self.flush_gen.load(Ordering::Acquire)
    }

    pub fn set_device(&self, name: String) {
        let _ = self.cmd_tx.send(PlaybackCmd::SetDevice { name });
    }

    pub fn enqueue_pcm(
        &self,
        generation: u64,
        samples: Vec<f32>,
        sample_rate: u32,
        volume: f32,
        trailing_silence_ms: u32,
    ) {
        self.enqueue_pcm_with_options(
            generation,
            samples,
            sample_rate,
            volume,
            trailing_silence_ms,
            true,
        );
    }

    pub fn enqueue_pcm_with_options(
        &self,
        generation: u64,
        samples: Vec<f32>,
        sample_rate: u32,
        volume: f32,
        trailing_silence_ms: u32,
        apply_fades: bool,
    ) {
        if samples.is_empty() || generation < self.flush_gen.load(Ordering::Acquire) {
            return;
        }
        self.enqueuing.fetch_add(1, Ordering::AcqRel);
        self.playing.store(true, Ordering::Release);
        if self
            .cmd_tx
            .send(PlaybackCmd::Enqueue {
                generation,
                samples,
                sample_rate,
                volume,
                trailing_silence_ms,
                apply_fades,
            })
            .is_err()
        {
            self.enqueuing.fetch_sub(1, Ordering::AcqRel);
            self.playing.store(false, Ordering::Release);
        }
    }

    /// Immediately invalidates older chunks and tells the render callback to discard buffered audio.
    pub fn flush(&self) -> u64 {
        let next = self.flush_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.playing.store(false, Ordering::Release);
        self.queued_samples_est.store(0, Ordering::Release);
        if let Ok(mut g) = self.far_end_16k.try_lock() {
            g.clear();
        }
        next
    }

    /// Waits for all already-enqueued chunks up to `generation` to drain from the hardware ringbuf.
    pub fn wait_until_drained(&self, generation: u64, timeout: Duration) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(PlaybackCmd::WaitDrain {
                generation,
                done: tx,
            })
            .is_ok()
        {
            let _ = rx.recv_timeout(timeout);
        }
    }

    pub fn play_wake_chime(&self) {
        let gen = self.current_generation();
        let sr = 24_000u32;
        let dur_samples = (sr as f32 * 0.14) as usize;
        let mut samples = Vec::with_capacity(dur_samples);
        for i in 0..dur_samples {
            let t = i as f32 / sr as f32;
            let env = (1.0 - t / 0.14).powf(1.6) * (t / 0.01).min(1.0);
            let f = if t < 0.06 { 660.0 } else { 990.0 };
            samples.push((2.0 * std::f32::consts::PI * f * t).sin() * env * 0.18);
        }
        self.enqueue_pcm(gen, samples, sr, 0.85, 60);
    }
}

fn open_lockfree_output_stream(
    preferred_name: &str,
    flush_gen: &Arc<AtomicU64>,
    playing: &Arc<AtomicBool>,
    enqueuing: &Arc<AtomicUsize>,
    queued_samples_est: &Arc<AtomicU32>,
) -> Result<
    (
        Stream,
        u32,
        HeapProd<f32>,
        Arc<AtomicU64>,
        Arc<AtomicBool>,
        Option<String>,
        OutputEndpointInfo,
    ),
    String,
> {
    let host = cpal::default_host();
    let initial_default = host
        .default_output_device()
        .and_then(|d| device_display_name(&d));
    let device = if !preferred_name.trim().is_empty() {
        host.output_devices()
            .ok()
            .and_then(|mut it| {
                it.find(|d| {
                    device_display_name(d)
                        .map(|n| n.eq_ignore_ascii_case(preferred_name.trim()))
                        .unwrap_or(false)
                })
            })
            .or_else(|| host.default_output_device())
    } else {
        host.default_output_device()
    }
    .ok_or_else(|| "No WASAPI output device available".to_string())?;

    let dev_name = device_display_name(&device).unwrap_or_else(|| "Unknown Output".into());
    let def_cfg = device
        .default_output_config()
        .map_err(|e| format!("Output config error: {e}"))?;
    let sample_rate = def_cfg.sample_rate();
    let channels = def_cfg.channels().max(1) as usize;
    let fmt_str = format!("{:?}", def_cfg.sample_format());
    let stream_cfg: StreamConfig = def_cfg.config();
    let endpoint_info = OutputEndpointInfo {
        device_name: dev_name.clone(),
        sample_rate,
        channels: channels as u16,
        sample_format: fmt_str.clone(),
        is_bluetooth: is_bluetooth_output_name(&dev_name),
        is_bluetooth_handsfree: is_bluetooth_handsfree_name(&dev_name),
        stream_active: true,
    };
    diag::info(
        "Audio",
        format!(
            "WASAPI output stream opened: '{}' @ {} Hz, {} ch, fmt={}, bt={}, bt_hfp={}",
            endpoint_info.device_name,
            endpoint_info.sample_rate,
            endpoint_info.channels,
            endpoint_info.sample_format,
            endpoint_info.is_bluetooth,
            endpoint_info.is_bluetooth_handsfree
        ),
    );

    // Mono SPSC ring buffer holding up to 30 seconds at output rate
    let rb = HeapRb::<f32>::new(sample_rate as usize * RING_SECONDS);
    let (prod, cons) = rb.split();
    let active_gen = Arc::new(AtomicU64::new(flush_gen.load(Ordering::Acquire)));
    let stream_err = Arc::new(AtomicBool::new(false));

    let stream = match def_cfg.sample_format() {
        SampleFormat::F32 => build_lockfree_stream::<f32>(
            &device,
            stream_cfg,
            channels,
            cons,
            flush_gen,
            &active_gen,
            playing,
            enqueuing,
            queued_samples_est,
            &stream_err,
            |s| s,
        ),
        SampleFormat::I16 => build_lockfree_stream::<i16>(
            &device,
            stream_cfg,
            channels,
            cons,
            flush_gen,
            &active_gen,
            playing,
            enqueuing,
            queued_samples_est,
            &stream_err,
            |s| {
                let c = s.clamp(-1.0, 1.0);
                if c < 0.0 {
                    (c * 32768.0) as i16
                } else {
                    (c * 32767.0) as i16
                }
            },
        ),
        SampleFormat::U16 => build_lockfree_stream::<u16>(
            &device,
            stream_cfg,
            channels,
            cons,
            flush_gen,
            &active_gen,
            playing,
            enqueuing,
            queued_samples_est,
            &stream_err,
            |s| ((s.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0) as u16,
        ),
        SampleFormat::I32 => build_lockfree_stream::<i32>(
            &device,
            stream_cfg,
            channels,
            cons,
            flush_gen,
            &active_gen,
            playing,
            enqueuing,
            queued_samples_est,
            &stream_err,
            |s| (s.clamp(-1.0, 1.0) as f64 * 2147483647.0) as i32,
        ),
        other => return Err(format!("Unsupported output sample format: {other:?}")),
    }?;

    stream.play().map_err(|e| format!("Stream play error: {e}"))?;
    Ok((
        stream,
        sample_rate,
        prod,
        active_gen,
        stream_err,
        initial_default,
        endpoint_info,
    ))
}

fn build_lockfree_stream<T>(
    device: &cpal::Device,
    cfg: StreamConfig,
    channels: usize,
    mut cons: HeapCons<f32>,
    global_flush_gen: &Arc<AtomicU64>,
    callback_seen_gen: &Arc<AtomicU64>,
    playing: &Arc<AtomicBool>,
    enqueuing: &Arc<AtomicUsize>,
    queued_samples_est: &Arc<AtomicU32>,
    stream_err: &Arc<AtomicBool>,
    convert: fn(f32) -> T,
) -> Result<Stream, String>
where
    T: cpal::Sample + cpal::SizedSample + Send + 'static,
{
    let g_gen = Arc::clone(global_flush_gen);
    let c_gen = Arc::clone(callback_seen_gen);
    let pl = Arc::clone(playing);
    let enq = Arc::clone(enqueuing);
    let qs = Arc::clone(queued_samples_est);
    let se = Arc::clone(stream_err);

    device
        .build_output_stream(
            cfg,
            move |data: &mut [T], _| {
                let target = g_gen.load(Ordering::Acquire);
                let seen = c_gen.load(Ordering::Relaxed);
                if target != seen {
                    // Lock-free instant drain inside real-time callback
                    let _ = cons.skip(cons.occupied_len());
                    c_gen.store(target, Ordering::Release);
                }

                let mut any_nonempty = false;
                for frame in data.chunks_mut(channels) {
                    let s = match cons.try_pop() {
                        Some(v) => {
                            any_nonempty = true;
                            v
                        }
                        None => 0.0,
                    };
                    let converted = convert(s);
                    for ch in frame.iter_mut() {
                        *ch = converted;
                    }
                }
                let rem = cons.occupied_len() as u32;
                qs.store(rem, Ordering::Relaxed);
                if rem == 0 && !any_nonempty && enq.load(Ordering::Acquire) == 0 {
                    pl.store(false, Ordering::Release);
                }
            },
            move |err| {
                diag::warn("Audio", format!("WASAPI output stream error: {err}"));
                se.store(true, Ordering::Release);
            },
            None,
        )
        .map_err(|e| format!("Failed building output stream: {e}"))
}

fn playback_worker(
    rx: mpsc::Receiver<PlaybackCmd>,
    mut device_name: String,
    flush_gen: Arc<AtomicU64>,
    playing: Arc<AtomicBool>,
    enqueuing: Arc<AtomicUsize>,
    queued_samples_est: Arc<AtomicU32>,
    output_rate: Arc<AtomicU32>,
    output_info: Arc<Mutex<OutputEndpointInfo>>,
    far_end_16k: Arc<Mutex<VecDeque<f32>>>,
) {
    let mut active: Option<(
        Stream,
        u32,
        HeapProd<f32>,
        Arc<AtomicU64>,
        Arc<AtomicBool>,
        Option<String>,
        OutputEndpointInfo,
    )> = None;
    let mut resampler = SincResampler::new(24_000, 48_000);
    let mut aec_ref_resampler = SincResampler::new(24_000, 16_000);
    let mut last_utterance_gen = 0u64;

    loop {
        let Ok(cmd) = rx.recv() else {
            break;
        };
        match cmd {
            PlaybackCmd::SetDevice { name } => {
                device_name = name;
                active = None;
                output_info.lock().unwrap_or_else(|e| e.into_inner()).stream_active = false;
            }
            PlaybackCmd::WaitDrain { generation, done } => {
                let max_wait = Duration::from_secs(120);
                let deadline = Instant::now() + max_wait;
                while Instant::now() < deadline {
                    if flush_gen.load(Ordering::Acquire) > generation {
                        break;
                    }
                    if let Some((_, _, ref prod, _, ref err_flag, _, _)) = active {
                        if err_flag.load(Ordering::Acquire) || prod.occupied_len() == 0 {
                            break;
                        }
                    } else {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                // Give WASAPI shared-mode hardware endpoint buffer ~120ms to finish rendering final tail
                if flush_gen.load(Ordering::Acquire) <= generation {
                    std::thread::sleep(Duration::from_millis(120));
                }
                playing.store(false, Ordering::Release);
                let _ = done.send(());
            }
            PlaybackCmd::Enqueue {
                generation,
                samples,
                sample_rate,
                volume,
                trailing_silence_ms,
                apply_fades,
            } => {
                if generation < flush_gen.load(Ordering::Acquire) {
                    enqueuing.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                // Detect stream error or default output device switch when device_name is empty
                if let Some((_, _, _, _, ref err_flag, ref init_def, _)) = active {
                    if err_flag.load(Ordering::Acquire) {
                        diag::info("Audio", "Reopening WASAPI output stream after error/unplug");
                        active = None;
                    } else if device_name.trim().is_empty() {
                        let cur_def = cpal::default_host()
                            .default_output_device()
                            .and_then(|d| device_display_name(&d));
                        if cur_def != *init_def {
                            diag::info("Audio", "Default output device changed; reopening playback stream");
                            active = None;
                        }
                    }
                }

                if active.is_none() {
                    match open_lockfree_output_stream(
                        &device_name,
                        &flush_gen,
                        &playing,
                        &enqueuing,
                        &queued_samples_est,
                    ) {
                        Ok(s) => {
                            output_rate.store(s.1, Ordering::Release);
                            *output_info.lock().unwrap_or_else(|e| e.into_inner()) = s.6.clone();
                            active = Some(s);
                        }
                        Err(e) => {
                            diag::error("Audio", e);
                            playing.store(false, Ordering::Release);
                            output_info.lock().unwrap_or_else(|e| e.into_inner()).stream_active = false;
                            enqueuing.fetch_sub(1, Ordering::AcqRel);
                            continue;
                        }
                    }
                }
                let Some((_, out_sr, ref mut prod, ref callback_gen, ref err_flag, _, _)) = active else {
                    enqueuing.fetch_sub(1, Ordering::AcqRel);
                    continue;
                };

                // Wait briefly (up to 150ms for high-latency BT buffers) if callback hasn't caught up to flush
                let wait_deadline = Instant::now() + Duration::from_millis(150);
                while callback_gen.load(Ordering::Acquire) < generation
                    && Instant::now() < wait_deadline
                {
                    if flush_gen.load(Ordering::Acquire) > generation || err_flag.load(Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(4));
                }

                let conditioned = condition_tts_pcm(
                    &samples,
                    sample_rate,
                    volume,
                    trailing_silence_ms,
                    apply_fades,
                );
                if last_utterance_gen != generation {
                    resampler.reset();
                    aec_ref_resampler.reset();
                    last_utterance_gen = generation;
                }
                resampler.set_rates(sample_rate, out_sr);
                let out_samples = if apply_fades {
                    resampler.process_oneshot(&conditioned)
                } else {
                    resampler.process(&conditioned)
                };

                if generation < flush_gen.load(Ordering::Acquire) {
                    enqueuing.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                playing.store(true, Ordering::Release);
                let mut offset = 0usize;
                let mut last_progress = Instant::now();
                while offset < out_samples.len() {
                    if generation < flush_gen.load(Ordering::Acquire) {
                        break;
                    }
                    if err_flag.load(Ordering::Acquire) {
                        active = None;
                        break;
                    }
                    let pushed = prod.push_slice(&out_samples[offset..]);
                    if pushed > 0 {
                        offset += pushed;
                        last_progress = Instant::now();
                    } else if last_progress.elapsed() > Duration::from_secs(5) {
                        diag::warn("Audio", "WASAPI output ringbuf stalled (>5s); resetting stream");
                        active = None;
                        playing.store(false, Ordering::Release);
                        break;
                    } else {
                        std::thread::sleep(Duration::from_millis(8));
                    }
                }
                if let Some((_, _, ref p, _, _, _, _)) = active {
                    queued_samples_est.store(p.occupied_len() as u32, Ordering::Relaxed);
                } else {
                    queued_samples_est.store(0, Ordering::Release);
                }
                enqueuing.fetch_sub(1, Ordering::AcqRel);

                aec_ref_resampler.set_rates(sample_rate, 16_000);
                let ref_16k = if apply_fades {
                    aec_ref_resampler.process_oneshot(&conditioned)
                } else {
                    aec_ref_resampler.process(&conditioned)
                };
                if !ref_16k.is_empty() {
                    if let Ok(mut g) = far_end_16k.lock() {
                        g.extend(ref_16k);
                        while g.len() > FAR_END_MAX_SAMPLES {
                            g.pop_front();
                        }
                    }
                }
            }
        }
    }
}
