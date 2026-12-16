use crate::audio::ensure_ort_initialized;
use crate::config::resolve_asset;
use ndarray::{Array1, Array2, Array3};
use ort::session::{builder::GraphOptimizationLevel, Session};
use ort::value::Tensor;
use std::path::Path;

pub const SILERO_WINDOW_SAMPLES: usize = 512;
const CONTEXT_SAMPLES: usize = 64;

pub struct SileroVad {
    session: Session,
    state: Array3<f32>,
    context: [f32; CONTEXT_SAMPLES],
}

impl SileroVad {
    pub fn load_default() -> Result<Self, String> {
        let model_path = resolve_asset(&["models", "vad", "silero_vad.onnx"]);
        Self::load_from_file(&model_path)
    }

    pub fn load_from_file(model_path: &Path) -> Result<Self, String> {
        let env = ensure_ort_initialized()?;
        if !model_path.is_file() {
            return Err(format!("Silero VAD model missing: {}", model_path.display()));
        }
        let session = Session::builder(&env)
            .map_err(|e| e.to_string())?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| e.to_string())?
            .with_intra_threads(1)
            .map_err(|e| e.to_string())?
            .commit_from_file(model_path)
            .map_err(|e| e.to_string())?;

        Ok(Self {
            session,
            state: Array3::<f32>::zeros((2, 1, 128)),
            context: [0.0; CONTEXT_SAMPLES],
        })
    }

    pub fn reset(&mut self) {
        self.state.fill(0.0);
        self.context.fill(0.0);
    }

    pub fn process_frame(&mut self, frame_512: &[f32]) -> Result<f32, String> {
        if frame_512.len() != SILERO_WINDOW_SAMPLES {
            return Err(format!(
                "Expected {} samples for Silero VAD, got {}",
                SILERO_WINDOW_SAMPLES,
                frame_512.len()
            ));
        }

        let mut buf = Vec::with_capacity(CONTEXT_SAMPLES + SILERO_WINDOW_SAMPLES);
        buf.extend_from_slice(&self.context);
        buf.extend_from_slice(frame_512);
        self.context
            .copy_from_slice(&frame_512[(SILERO_WINDOW_SAMPLES - CONTEXT_SAMPLES)..]);

        let input_arr = Array2::from_shape_vec((1, CONTEXT_SAMPLES + SILERO_WINDOW_SAMPLES), buf)
            .map_err(|e| e.to_string())?;
        let sr_arr = Array1::from_vec(vec![16_000i64]);

        let input_t = Tensor::from_array(input_arr).map_err(|e| e.to_string())?;
        let state_t = Tensor::from_array(self.state.clone()).map_err(|e| e.to_string())?;
        let sr_t = Tensor::from_array(sr_arr).map_err(|e| e.to_string())?;

        let outputs = self
            .session
            .run(ort::inputs![
                "input" => input_t,
                "state" => state_t,
                "sr" => sr_t,
            ])
            .map_err(|e| e.to_string())?;

        let prob = {
            let out_view = outputs["output"]
                .try_extract_array::<f32>()
                .map_err(|e| e.to_string())?;
            out_view.iter().next().copied().unwrap_or(0.0)
        };

        let next_state_view = outputs["stateN"]
            .try_extract_array::<f32>()
            .map_err(|e| e.to_string())?;
        if let Some(src_slice) = next_state_view.as_slice() {
            if let Some(dst_slice) = self.state.as_slice_mut() {
                if src_slice.len() == dst_slice.len() {
                    dst_slice.copy_from_slice(src_slice);
                }
            }
        }

        Ok(prob.clamp(0.0, 1.0))
    }
}
