use sonora_aec3::block::Block;
use sonora_aec3::block_processor::BlockProcessor;
use sonora_aec3::common::{BLOCK_SIZE, FRAME_SIZE};
use sonora_aec3::config::EchoCanceller3Config;
use std::collections::VecDeque;

const WEBRTC_SCALE: f32 = 32_768.0;

/// Pure-Rust WebRTC AEC3 wrapper operating on 16 kHz mono normalized `[-1.0, 1.0]` f32 audio.
/// Uses `sonora_aec3::block_processor::BlockProcessor` in 4 ms (`BLOCK_SIZE = 64`) blocks.
pub struct Aec3Processor {
    bp: BlockProcessor,
    render_pending: VecDeque<f32>,
    capture_pending: VecDeque<f32>,
    render_blocks_fed: usize,
    barge_in_streak_samples: usize,
    barge_in_required_samples: usize,
    barge_in_rms_threshold: f32,
}

impl Aec3Processor {
    pub fn new(barge_in_sustained_ms: u32, rms_threshold: f32) -> Self {
        let mut cfg = EchoCanceller3Config::default();
        cfg.delay.default_delay = 5;
        let bp = BlockProcessor::new(&cfg, 16_000, 1, 1);
        Self {
            bp,
            render_pending: VecDeque::with_capacity(FRAME_SIZE * 8),
            capture_pending: VecDeque::with_capacity(FRAME_SIZE * 8),
            render_blocks_fed: 0,
            barge_in_streak_samples: 0,
            barge_in_required_samples: ((16_000 * barge_in_sustained_ms.clamp(150, 500) as usize)
                / 1000)
                .max(BLOCK_SIZE),
            barge_in_rms_threshold: rms_threshold.max(0.01),
        }
    }

    pub fn reset(&mut self) {
        let mut cfg = EchoCanceller3Config::default();
        cfg.delay.default_delay = 5;
        self.bp = BlockProcessor::new(&cfg, 16_000, 1, 1);
        self.render_pending.clear();
        self.capture_pending.clear();
        self.render_blocks_fed = 0;
        self.barge_in_streak_samples = 0;
    }

    pub fn set_delay_hint_ms(&mut self, delay_ms: i32) {
        self.bp.set_audio_buffer_delay(delay_ms.max(0));
    }

    /// Feeds far-end 16 kHz mono playback samples into AEC3's render delay buffer.
    pub fn push_render_16k(&mut self, samples: &[f32]) {
        self.render_pending.extend(samples.iter().copied());
        while self.render_pending.len() >= BLOCK_SIZE {
            let mut blk = Block::new(1, 1);
            let dst = blk.view_mut(0, 0);
            for slot in dst.iter_mut() {
                *slot = (self.render_pending.pop_front().unwrap_or(0.0) * WEBRTC_SCALE)
                    .clamp(-32_768.0, 32_767.0);
            }
            self.bp.buffer_render(&blk);
            self.render_blocks_fed += 1;
        }
    }

    /// Processes near-end 16 kHz mono microphone samples against queued render reference.
    /// Returns the echo-cancelled 16 kHz samples ready for VAD/STT.
    pub fn process_capture_16k(&mut self, samples: &[f32]) -> Vec<f32> {
        self.capture_pending.extend(samples.iter().copied());
        let mut out = Vec::with_capacity(samples.len());
        while self.capture_pending.len() >= BLOCK_SIZE {
            // If render is temporarily empty, zero-pad 1 block so capture can still drain cleanly if needed,
            // only if render has previously started; otherwise AEC3 skips cleanly.
            let mut blk = Block::new(1, 1);
            {
                let dst = blk.view_mut(0, 0);
                for slot in dst.iter_mut() {
                    *slot = (self.capture_pending.pop_front().unwrap_or(0.0) * WEBRTC_SCALE)
                        .clamp(-32_768.0, 32_767.0);
                }
            }
            if self.render_blocks_fed > 0 {
                self.bp.process_capture(false, false, None, &mut blk);
            }
            let cleaned = blk.view(0, 0);
            for &v in cleaned {
                out.push((v / WEBRTC_SCALE).clamp(-1.0, 1.0));
            }
        }
        out
    }

    /// Feeds post-AEC capture samples + VAD speech decision and returns `true` once
    /// sustained near-end speech reaches `barge_in_sustained_ms` (200–300 ms).
    pub fn check_sustained_barge_in(&mut self, post_aec_16k: &[f32], vad_prob: f32, vad_threshold: f32) -> bool {
        if post_aec_16k.is_empty() {
            return false;
        }
        let rms = (post_aec_16k.iter().map(|s| s * s).sum::<f32>() / post_aec_16k.len() as f32).sqrt();
        if vad_prob >= vad_threshold && rms >= self.barge_in_rms_threshold {
            self.barge_in_streak_samples = self.barge_in_streak_samples.saturating_add(post_aec_16k.len());
            if self.barge_in_streak_samples >= self.barge_in_required_samples {
                self.barge_in_streak_samples = 0;
                return true;
            }
        } else {
            self.barge_in_streak_samples = self.barge_in_streak_samples.saturating_sub(post_aec_16k.len() / 2);
        }
        false
    }

    pub fn metrics_erle_db(&self) -> f64 {
        self.bp.get_metrics().echo_return_loss_enhancement
    }
}

/// Computes empirical Echo Return Loss Enhancement (dB) between raw echo input and post-AEC output.
pub fn compute_erle_db(input_echo: &[f32], output_cleaned: &[f32]) -> f32 {
    let n = input_echo.len().min(output_cleaned.len());
    if n == 0 {
        return 0.0;
    }
    let p_in = input_echo[..n].iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>() / n as f64;
    let p_out = output_cleaned[..n]
        .iter()
        .map(|x| (*x as f64) * (*x as f64))
        .sum::<f64>()
        / n as f64;
    (10.0 * ((p_in + 1e-12) / (p_out + 1e-12)).log10()) as f32
}
