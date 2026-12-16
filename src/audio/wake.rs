use crate::audio::ensure_ort_initialized;
use crate::config::resolve_asset;
use ndarray::{Array2, Array3, Array4};
use ort::session::{builder::GraphOptimizationLevel, Session};
use ort::value::Tensor;
use serde::Serialize;
use std::collections::VecDeque;
use std::path::Path;

pub const WAKE_HOP_SAMPLES: usize = 1280; // 80 ms @ 16 kHz
const WAKE_CONTEXT_OVERLAP: usize = 480;
const WAKE_COOLDOWN_MS: u64 = 1500;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeScoreSample {
    pub score: f32,
    pub threshold: f32,
    pub detected: bool,
    pub ts: u64,
}

pub struct WakeWordEngine {
    mel_sess: Session,
    emb_sess: Session,
    wake_sess: Session,
    pcm_tail: Vec<f32>,
    mel_frames: VecDeque<[f32; 32]>,
    mel_since_embed: usize,
    embeddings: VecDeque<[f32; 96]>,
    last_trigger_ms: u64,
}

impl WakeWordEngine {
    pub fn load_default() -> Result<Self, String> {
        let dir = resolve_asset(&["models", "wakeword"]);
        Self::load_from_dir(&dir)
    }

    pub fn load_from_dir(dir: &Path) -> Result<Self, String> {
        let env = ensure_ort_initialized()?;
        let mel_path = dir.join("melspectrogram.onnx");
        let emb_path = dir.join("embedding_model.onnx");
        let wake_path = dir.join("hey_jarvis_v0.1.onnx");
        for p in [&mel_path, &emb_path, &wake_path] {
            if !p.is_file() {
                return Err(format!("Missing wake model: {}", p.display()));
            }
        }

        let build_sess = |path: &Path| -> Result<Session, String> {
            Session::builder(&env)
                .map_err(|e| e.to_string())?
                .with_optimization_level(GraphOptimizationLevel::Level3)
                .map_err(|e| e.to_string())?
                .with_intra_threads(2)
                .map_err(|e| e.to_string())?
                .commit_from_file(path)
                .map_err(|e| e.to_string())
        };

        Ok(Self {
            mel_sess: build_sess(&mel_path)?,
            emb_sess: build_sess(&emb_path)?,
            wake_sess: build_sess(&wake_path)?,
            pcm_tail: Vec::with_capacity(WAKE_CONTEXT_OVERLAP),
            mel_frames: VecDeque::with_capacity(100),
            mel_since_embed: 0,
            embeddings: VecDeque::with_capacity(16),
            last_trigger_ms: 0,
        })
    }

    pub fn reset(&mut self) {
        self.pcm_tail.clear();
        self.mel_frames.clear();
        self.mel_since_embed = 0;
        self.embeddings.clear();
    }

    pub fn rearm(&mut self) {
        self.last_trigger_ms = 0;
        self.reset();
    }

    pub fn process_hop(
        &mut self,
        hop_f32: &[f32],
        threshold: f32,
        now_ms: u64,
    ) -> Result<Option<WakeScoreSample>, String> {
        if hop_f32.len() < WAKE_HOP_SAMPLES {
            return Ok(None);
        }

        let total_len = self.pcm_tail.len() + hop_f32.len();
        let mut mel_in = Vec::with_capacity(total_len);
        mel_in.extend_from_slice(&self.pcm_tail);
        for &s in hop_f32 {
            mel_in.push((s.clamp(-1.0, 1.0) * 32767.0).round());
        }

        let keep = total_len.min(WAKE_CONTEXT_OVERLAP);
        self.pcm_tail.clear();
        self.pcm_tail
            .extend_from_slice(&mel_in[(total_len - keep)..]);

        let mel_arr = Array2::from_shape_vec((1, mel_in.len()), mel_in).map_err(|e| e.to_string())?;
        let mel_tensor = Tensor::from_array(mel_arr).map_err(|e| e.to_string())?;
        let mel_outputs = self
            .mel_sess
            .run(ort::inputs![mel_tensor])
            .map_err(|e| e.to_string())?;

        let mel_view = mel_outputs[0]
            .try_extract_array::<f32>()
            .map_err(|e| e.to_string())?;
        let shape = mel_view.shape();
        if shape.len() < 2 {
            return Ok(None);
        }
        let num_frames = shape[shape.len() - 2];
        let num_bins = shape[shape.len() - 1].min(32);
        let flat = mel_view.as_slice().ok_or("Non-contiguous mel output")?;

        let take_frames = num_frames.min(8);
        let start_frame = num_frames.saturating_sub(take_frames);
        for f in start_frame..num_frames {
            let mut bin_arr = [0.0f32; 32];
            let base = f * shape[shape.len() - 1];
            for b in 0..num_bins {
                bin_arr[b] = flat[base + b] / 10.0 + 2.0;
            }
            if self.mel_frames.len() >= 97 {
                self.mel_frames.pop_front();
            }
            self.mel_frames.push_back(bin_arr);
            if self.mel_frames.len() == 76 {
                // First complete 76-frame window ready: trigger exactly ONE embedding immediately.
                self.mel_since_embed = 8;
            } else if self.mel_frames.len() > 76 {
                self.mel_since_embed += 1;
            } else {
                self.mel_since_embed = 0;
            }
        }
        drop(mel_outputs);

        let mut latest_sample: Option<WakeScoreSample> = None;

        while self.mel_since_embed >= 8 && self.mel_frames.len() >= 76 {
            self.mel_since_embed -= 8;
            let mut emb_flat = Vec::with_capacity(76 * 32);
            let win_start = self.mel_frames.len() - 76;
            for t in 0..76 {
                emb_flat.extend_from_slice(&self.mel_frames[win_start + t]);
            }
            let emb_arr = Array4::from_shape_vec((1, 76, 32, 1), emb_flat)
                .map_err(|e| e.to_string())?;
            let emb_tensor = Tensor::from_array(emb_arr).map_err(|e| e.to_string())?;
            let emb_outputs = self
                .emb_sess
                .run(ort::inputs![emb_tensor])
                .map_err(|e| e.to_string())?;
            let emb_view = emb_outputs[0]
                .try_extract_array::<f32>()
                .map_err(|e| e.to_string())?;
            let emb_slice = emb_view.as_slice().ok_or("Non-contiguous embedding output")?;
            let mut vec96 = [0.0f32; 96];
            let copy_len = emb_slice.len().min(96);
            vec96[..copy_len].copy_from_slice(&emb_slice[..copy_len]);
            drop(emb_outputs);

            if self.embeddings.len() >= 16 {
                self.embeddings.pop_front();
            }
            self.embeddings.push_back(vec96);

            if self.embeddings.len() == 16 {
                let mut wake_flat = Vec::with_capacity(16 * 96);
                for e in &self.embeddings {
                    wake_flat.extend_from_slice(e);
                }
                let wake_arr = Array3::from_shape_vec((1, 16, 96), wake_flat)
                    .map_err(|e| e.to_string())?;
                let wake_tensor = Tensor::from_array(wake_arr).map_err(|e| e.to_string())?;
                let wake_outputs = self
                    .wake_sess
                    .run(ort::inputs![wake_tensor])
                    .map_err(|e| e.to_string())?;
                let score = wake_outputs[0]
                    .try_extract_array::<f32>()
                    .map_err(|e| e.to_string())?
                    .iter()
                    .next()
                    .copied()
                    .unwrap_or(0.0);
                drop(wake_outputs);

                let detected = score >= threshold
                    && now_ms.saturating_sub(self.last_trigger_ms) >= WAKE_COOLDOWN_MS;
                latest_sample = Some(WakeScoreSample {
                    score,
                    threshold,
                    detected,
                    ts: now_ms,
                });
                if detected {
                    self.last_trigger_ms = now_ms;
                    self.reset();
                    return Ok(latest_sample);
                }
            }
        }

        Ok(latest_sample)
    }
}
