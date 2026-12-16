use hound::{SampleFormat, WavSpec, WavWriter};
use std::collections::VecDeque;
use std::f32::consts::PI;
use std::fs;
use std::io::Cursor;
use std::path::Path;

pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Rolling fixed-capacity ring buffer preserving recent 16 kHz mono audio (~500 ms pre-roll).
pub struct PreRollRingBuffer {
    buf: VecDeque<f32>,
    capacity: usize,
}

impl PreRollRingBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(capacity.max(1)),
            capacity: capacity.max(1),
        }
    }

    pub fn push_slice(&mut self, samples: &[f32]) {
        for &s in samples {
            if self.buf.len() == self.capacity {
                self.buf.pop_front();
            }
            self.buf.push_back(s);
        }
    }

    pub fn snapshot(&self) -> Vec<f32> {
        self.buf.iter().copied().collect()
    }

    pub fn clear(&mut self) {
        self.buf.clear();
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
}

/// First-order high-pass DC-block & sub-70Hz rumble filter for speech conditioning.
pub fn highpass_dc_block(samples: &mut [f32]) {
    let alpha = 0.975f32; // ~65 Hz @ 16 kHz
    let mut prev_x = 0.0f32;
    let mut prev_y = 0.0f32;
    for s in samples.iter_mut() {
        let x = if s.is_finite() { *s } else { 0.0 };
        let mut y = alpha * (prev_y + x - prev_x);
        if !y.is_finite() {
            y = 0.0;
        }
        prev_x = x;
        prev_y = y;
        *s = y.clamp(-1.0, 1.0);
    }
}

/// Normalizes quiet speech recordings safely before Whisper inference (max +14 dB gain, soft peak ceiling).
pub fn normalize_speech_for_stt(input: &[f32]) -> Vec<f32> {
    if input.is_empty() {
        return Vec::new();
    }
    let mut out = input.to_vec();
    highpass_dc_block(&mut out);

    let (rms, _) = compute_rms_and_dbfs(&out);
    let peak = out.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    if rms > 1e-4 && peak > 1e-4 {
        let target_rms = 0.12f32; // ~ -18.4 dBFS
        let max_gain_no_clip = 0.90f32 / peak;
        let gain = (target_rms / rms).clamp(1.0, 5.0).min(max_gain_no_clip);
        if (gain - 1.0).abs() > 0.05 {
            for s in &mut out {
                *s = (*s * gain).clamp(-0.98, 0.98);
            }
        }
    }
    out
}

pub fn compute_rms_and_dbfs(samples: &[f32]) -> (f32, f32) {
    if samples.is_empty() {
        return (0.0, -60.0);
    }
    let mut sum_sq = 0.0f64;
    for &s in samples {
        let v = s as f64;
        sum_sq += v * v;
    }
    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    let dbfs = if rms <= 1e-6 {
        -60.0
    } else {
        (20.0 * rms.log10()).clamp(-60.0, 0.0)
    };
    (rms, dbfs)
}

pub fn peak_and_nan_check(samples: &[f32]) -> (f32, usize) {
    let mut peak = 0.0f32;
    let mut nans = 0usize;
    for &s in samples {
        if !s.is_finite() {
            nans += 1;
        } else {
            peak = peak.max(s.abs());
        }
    }
    (peak, nans)
}

/// Mixes interleaved multi-channel WASAPI PCM down to mono f32 safely without phase cancellation.
pub fn downmix_interleaved_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    let frames = interleaved.len() / channels;
    if frames == 0 {
        return Vec::new();
    }
    if channels == 2 {
        let mut sq0 = 0.0f64;
        let mut sq1 = 0.0f64;
        let mut sq_sum = 0.0f64;
        for frame in interleaved.chunks_exact(2) {
            let a = frame[0] as f64;
            let b = frame[1] as f64;
            sq0 += a * a;
            sq1 += b * b;
            let s = 0.5 * (a + b);
            sq_sum += s * s;
        }
        let dominant_ratio = sq0.max(sq1) / (sq0.min(sq1) + 1e-12);
        let cancelled = sq_sum < 0.25 * sq0.max(sq1) && sq0.max(sq1) > 1e-10;
        if (dominant_ratio > 25.0 && sq0.max(sq1) > 1e-10) || cancelled {
            let pick = if sq0 >= sq1 { 0 } else { 1 };
            return interleaved.chunks_exact(2).map(|f| f[pick]).collect();
        }
    }
    let mut mono = Vec::with_capacity(frames);
    let inv = 1.0 / channels as f32;
    for frame in interleaved.chunks_exact(channels) {
        let sum: f32 = frame.iter().copied().sum();
        mono.push(sum * inv);
    }
    mono
}

/// Stateful 16-tap anti-aliased Lanczos-8 windowed sinc resampler.
pub struct SincResampler {
    from_rate: u32,
    to_rate: u32,
    history: Vec<f32>,
    phase: f64,
}

impl SincResampler {
    const TAPS_HALF: usize = 8;

    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        Self {
            from_rate: from_rate.max(1),
            to_rate: to_rate.max(1),
            history: vec![0.0; Self::TAPS_HALF * 2],
            phase: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.phase = 0.0;
    }

    pub fn set_rates(&mut self, from_rate: u32, to_rate: u32) {
        let f = from_rate.max(1);
        let t = to_rate.max(1);
        if self.from_rate != f || self.to_rate != t {
            self.from_rate = f;
            self.to_rate = t;
            self.history.fill(0.0);
            self.phase = 0.0;
        }
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
        if self.from_rate == self.to_rate {
            return input.to_vec();
        }

        let hist_len = self.history.len();
        let mut work = Vec::with_capacity(hist_len + input.len());
        work.extend_from_slice(&self.history);
        work.extend_from_slice(input);

        let ratio = self.from_rate as f64 / self.to_rate as f64;
        let cutoff = if self.from_rate > self.to_rate {
            (self.to_rate as f32 / self.from_rate as f32) * 0.90
        } else {
            1.0
        };

        let mut pos = Self::TAPS_HALF as f64 + self.phase;
        let max_pos = (work.len() - Self::TAPS_HALF) as f64;
        let estimated = ((input.len() as f64 / ratio).ceil() as usize).saturating_add(4);
        let mut out = Vec::with_capacity(estimated);

        while pos < max_pos {
            let center = pos.floor() as isize;
            let frac = (pos - center as f64) as f32;
            let mut acc = 0.0f32;
            let mut weight_sum = 0.0f32;
            let n = Self::TAPS_HALF as isize;
            for k in (-n + 1)..=n {
                let idx = (center + k) as usize;
                let x = (k as f32) - frac;
                let a = n as f32;
                let w = if x.abs() < 1e-6 {
                    cutoff
                } else if x.abs() >= a {
                    0.0
                } else {
                    let px = PI * x * cutoff;
                    let lanczos = (PI * x / a).sin() / (PI * x / a);
                    (px.sin() / (PI * x)) * lanczos
                };
                acc += work[idx] * w;
                weight_sum += w;
            }
            if weight_sum.abs() > 1e-6 {
                out.push((acc / weight_sum).clamp(-1.0, 1.0));
            } else {
                out.push(0.0);
            }
            pos += ratio;
        }

        self.phase = pos - max_pos;
        let keep_start = work.len() - hist_len;
        self.history.copy_from_slice(&work[keep_start..]);
        out
    }

    pub fn process_oneshot(&mut self, input: &[f32]) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
        if self.from_rate == self.to_rate {
            return input.to_vec();
        }
        self.history.fill(input[0]);
        self.phase = Self::TAPS_HALF as f64;
        let last = *input.last().unwrap_or(&0.0);
        let mut padded = Vec::with_capacity(input.len() + Self::TAPS_HALF);
        padded.extend_from_slice(input);
        padded.resize(padded.len() + Self::TAPS_HALF, last);
        let out = self.process(&padded);
        self.history.fill(0.0);
        self.phase = 0.0;
        out
    }
}

pub fn decode_pcm16_le_bytes(raw: &[u8]) -> Vec<f32> {
    let mut out = Vec::with_capacity(raw.len() / 2);
    for ch in raw.chunks_exact(2) {
        let s = i16::from_le_bytes([ch[0], ch[1]]);
        out.push(if s < 0 {
            s as f32 / 32768.0
        } else {
            s as f32 / 32767.0
        });
    }
    out
}

pub fn encode_wav_pcm16(samples: &[f32], sample_rate: u32) -> Result<Vec<u8>, String> {
    let mut cursor = Cursor::new(Vec::with_capacity(44 + samples.len() * 2));
    let spec = WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    {
        let mut writer = WavWriter::new(&mut cursor, spec).map_err(|e| e.to_string())?;
        for &s in samples {
            let clamped = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
            let i = if clamped < 0.0 {
                (clamped * 32768.0).round() as i16
            } else {
                (clamped * 32767.0).round() as i16
            };
            writer.write_sample(i).map_err(|e| e.to_string())?;
        }
        writer.finalize().map_err(|e| e.to_string())?;
    }
    Ok(cursor.into_inner())
}

pub fn write_wav_pcm16_file(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let wav = encode_wav_pcm16(samples, sample_rate)?;
    fs::write(path, wav).map_err(|e| e.to_string())
}
