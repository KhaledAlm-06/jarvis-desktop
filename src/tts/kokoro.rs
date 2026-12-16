use crate::audio::resample::compute_rms_and_dbfs;
use crate::config::resolve_asset;
use crate::diag;
use libloading::Library;
use std::ffi::{c_char, c_void, CString};
use std::mem::zeroed;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[repr(C)]
struct SherpaOnnxOfflineTtsVitsModelConfig {
    model: *const c_char,
    lexicon: *const c_char,
    tokens: *const c_char,
    data_dir: *const c_char,
    noise_scale: f32,
    noise_scale_w: f32,
    length_scale: f32,
    dict_dir: *const c_char,
}

#[repr(C)]
struct SherpaOnnxOfflineTtsMatchaModelConfig {
    acoustic_model: *const c_char,
    vocoder: *const c_char,
    lexicon: *const c_char,
    tokens: *const c_char,
    data_dir: *const c_char,
    noise_scale: f32,
    length_scale: f32,
    dict_dir: *const c_char,
}

#[repr(C)]
struct SherpaOnnxOfflineTtsKokoroModelConfig {
    model: *const c_char,
    voices: *const c_char,
    tokens: *const c_char,
    data_dir: *const c_char,
    length_scale: f32,
    dict_dir: *const c_char,
    lexicon: *const c_char,
    lang: *const c_char,
}

#[repr(C)]
struct SherpaOnnxOfflineTtsKittenModelConfig {
    model: *const c_char,
    voices: *const c_char,
    tokens: *const c_char,
    data_dir: *const c_char,
    length_scale: f32,
    lexicon: *const c_char,
}

#[repr(C)]
struct SherpaOnnxOfflineTtsZipvoiceModelConfig {
    tokens: *const c_char,
    encoder: *const c_char,
    decoder: *const c_char,
    vocoder: *const c_char,
    data_dir: *const c_char,
    lexicon: *const c_char,
    feat_scale: f32,
    t_shift: f32,
    target_rms: f32,
    guidance_scale: f32,
}

#[repr(C)]
struct SherpaOnnxOfflineTtsPocketModelConfig {
    lm_flow: *const c_char,
    lm_main: *const c_char,
    encoder: *const c_char,
    decoder: *const c_char,
    text_conditioner: *const c_char,
    vocab_json: *const c_char,
    token_scores_json: *const c_char,
    voice_embedding_cache_capacity: i32,
}

#[repr(C)]
struct SherpaOnnxOfflineTtsSupertonicModelConfig {
    duration_predictor: *const c_char,
    text_encoder: *const c_char,
    vector_estimator: *const c_char,
    vocoder: *const c_char,
    tts_json: *const c_char,
    unicode_indexer: *const c_char,
    voice_style: *const c_char,
}

#[repr(C)]
struct SherpaOnnxOfflineTtsModelConfig {
    vits: SherpaOnnxOfflineTtsVitsModelConfig,
    num_threads: i32,
    debug: i32,
    provider: *const c_char,
    matcha: SherpaOnnxOfflineTtsMatchaModelConfig,
    kokoro: SherpaOnnxOfflineTtsKokoroModelConfig,
    kitten: SherpaOnnxOfflineTtsKittenModelConfig,
    zipvoice: SherpaOnnxOfflineTtsZipvoiceModelConfig,
    pocket: SherpaOnnxOfflineTtsPocketModelConfig,
    supertonic: SherpaOnnxOfflineTtsSupertonicModelConfig,
}

#[repr(C)]
struct SherpaOnnxOfflineTtsConfig {
    model: SherpaOnnxOfflineTtsModelConfig,
    rule_fsts: *const c_char,
    max_num_sentences: i32,
    rule_fars: *const c_char,
    silence_scale: f32,
}

#[repr(C)]
struct SherpaOnnxGenerationConfig {
    silence_scale: f32,
    speed: f32,
    sid: i32,
    reference_audio: *const f32,
    reference_audio_len: i32,
    reference_sample_rate: i32,
    reference_text: *const c_char,
    num_steps: i32,
    extra: *const c_char,
    phoneme_codepoints: *const i32,
    phoneme_codepoints_lens: *const i32,
    phoneme_codepoints_num_sentences: i32,
    tokens: *const *const c_char,
    tokens_lens: *const i32,
    tokens_num_sentences: i32,
}

#[repr(C)]
struct SherpaOnnxGeneratedAudio {
    samples: *const f32,
    n: i32,
    sample_rate: i32,
}

type FnCreateTts = unsafe extern "C" fn(*const SherpaOnnxOfflineTtsConfig) -> *const c_void;
type FnDestroyTts = unsafe extern "C" fn(*const c_void);
type FnGenerateWithConfig = unsafe extern "C" fn(
    *const c_void,
    *const c_char,
    *const SherpaOnnxGenerationConfig,
    *const c_void,
    *mut c_void,
) -> *const SherpaOnnxGeneratedAudio;
type FnDestroyAudio = unsafe extern "C" fn(*const SherpaOnnxGeneratedAudio);

struct KokoroRuntime {
    _lib: Library,
    tts: *const c_void,
    fn_destroy_tts: FnDestroyTts,
    fn_generate: FnGenerateWithConfig,
    fn_destroy_audio: FnDestroyAudio,
}

unsafe impl Send for KokoroRuntime {}
unsafe impl Sync for KokoroRuntime {}

impl Drop for KokoroRuntime {
    fn drop(&mut self) {
        if !self.tts.is_null() {
            unsafe { (self.fn_destroy_tts)(self.tts) };
            self.tts = std::ptr::null();
        }
    }
}

pub fn voice_name_to_sid(name: &str) -> i32 {
    match name.trim() {
        "bm_daniel" => 24,
        "bm_fable" => 25,
        "bm_george" => 26,
        "bm_lewis" => 27,
        "bf_alice" => 20,
        "bf_emma" => 21,
        "bf_isabella" => 22,
        "bf_lily" => 23,
        "af_bella" => 2,
        "af_heart" => 3,
        "am_adam" => 11,
        "am_michael" => 16,
        _ => 26,
    }
}

#[derive(Clone)]
pub struct KokoroTtsEngine {
    rt: Arc<Mutex<Option<KokoroRuntime>>>,
    unload_requested: Arc<AtomicBool>,
}

fn ensure_custom_lexicon(k_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let custom_path = k_dir.join("lexicon-custom-en.txt");
    let entries = concat!(
        "jarvis ʤ ˈ ɑ ː v ɪ s\n",
        "ollama əʊ l ˈ ɑ ː m ə\n",
        "gemma ʤ ˈ ɛ m ə\n",
        "lua l ˈ u ː ə\n",
        "onnx ˈ ɒ n ɪ k s\n",
        "powershell p ˈ W ə ʃ ˈ ɛ l\n",
        "cpu s i ː p i ː j ˈ u ː\n",
        "gpu ʤ i ː p i ː j ˈ u ː\n",
        "api A p i ː ˈ I\n",
        "sdk ˈ ɛ s d i ː k ˈ A\n",
        "tts t i ː t i ː ˈ ɛ s\n",
        "stt ˈ ɛ s t i ː t i ː\n",
        "wasapi w ɑ ː s ˈ ɑ ː p i ː\n",
        "webview w ˈ ɛ b v j u ː\n",
        "discord d ˈ ɪ s k ɔ ː d\n",
        "vscode v ˈ i ː ˈ ɛ s k ˈ əʊ d\n",
        "espeak ˈ i ː s p i ː k\n",
        "vram v ˈ i ː ɹ æ m\n",
        "github ɡ ˈ ɪ t h ʌ b\n",
        "gmail ʤ ˈ i ː m A l\n",
        "sqlite ˈ ɛ s k j u ː ɛ l ˈ I t\n",
        "json ʤ ˈ A s ə n\n",
        "oauth ˈ O ɔ ː θ\n",
        "http A ʧ t i ː t i ː p ˈ i ː\n",
        "https A ʧ t i ː t i ː p i ː ˈ ɛ s\n",
        "localhost l ˈ əʊ k ə l h əʊ s t\n",
        "tauri t ˈ W ɹ i ː\n",
        "cli s i ː ɛ l ˈ I\n",
        "ffmpeg ɛ f ɛ f ɛ m p ˈ ɛ ɡ\n",
    );
    match std::fs::write(&custom_path, entries) {
        Ok(()) => Some(custom_path),
        Err(e) => {
            diag::warn("TTS", format!("Failed writing custom Kokoro lexicon: {e}"));
            custom_path.is_file().then_some(custom_path)
        }
    }
}

impl KokoroTtsEngine {
    pub fn new() -> Self {
        Self {
            rt: Arc::new(Mutex::new(None)),
            unload_requested: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Non-blocking unload: if synthesis is currently holding the lock on a worker thread,
    /// flags `unload_requested` so the UI thread NEVER stalls or deadlocks.
    pub fn request_unload(&self) {
        self.unload_requested.store(true, Ordering::Release);
        if let Ok(mut guard) = self.rt.try_lock() {
            *guard = None;
            self.unload_requested.store(false, Ordering::Release);
        }
    }

    fn ensure_loaded_in_guard(guard: &mut Option<KokoroRuntime>) -> Result<(), String> {
        if guard.is_some() {
            return Ok(());
        }

        crate::audio::ensure_ort_initialized()?;
        let dll_path = resolve_asset(&["runtime", "sherpa", "sherpa-onnx-c-api.dll"]);
        let k_dir = resolve_asset(&["models", "kokoro"]);
        let fp32_model = k_dir.join("model.onnx");
        let int8_model = k_dir.join("model.int8.onnx");
        let (model, precision_tag) = if fp32_model.is_file() {
            (fp32_model, "FP32")
        } else {
            (int8_model, "INT8")
        };
        let voices = k_dir.join("voices.bin");
        let tokens = k_dir.join("tokens.txt");
        let lex_gb = k_dir.join("lexicon-gb-en.txt");
        let lex_us = k_dir.join("lexicon-us-en.txt");
        let lex_custom = ensure_custom_lexicon(&k_dir);
        let espeak_dir = k_dir.join("espeak-ng-data");

        for p in [&dll_path, &model, &voices, &tokens, &lex_gb, &lex_us] {
            if !p.is_file() {
                return Err(format!("Missing Kokoro asset: {}", p.display()));
            }
        }
        if !espeak_dir.is_dir() {
            return Err(format!("Missing espeak-ng-data dir: {}", espeak_dir.display()));
        }

        let lib: Library = unsafe {
            libloading::os::windows::Library::load_with_flags(&dll_path, 0x0000_0008)
        }
        .map(Library::from)
        .map_err(|e| format!("Load DLL: {e}"))?;

        let fn_create: FnCreateTts =
            *unsafe { lib.get::<FnCreateTts>(b"SherpaOnnxCreateOfflineTts\0") }
                .map_err(|e| e.to_string())?;
        let fn_destroy_tts: FnDestroyTts =
            *unsafe { lib.get::<FnDestroyTts>(b"SherpaOnnxDestroyOfflineTts\0") }
                .map_err(|e| e.to_string())?;
        let fn_generate: FnGenerateWithConfig = *unsafe {
            lib.get::<FnGenerateWithConfig>(b"SherpaOnnxOfflineTtsGenerateWithConfig\0")
        }
        .map_err(|e| e.to_string())?;
        let fn_destroy_audio: FnDestroyAudio =
            *unsafe { lib.get::<FnDestroyAudio>(b"SherpaOnnxDestroyOfflineTtsGeneratedAudio\0") }
                .map_err(|e| e.to_string())?;

        let lex_csv = if let Some(custom) = lex_custom {
            format!("{},{},{}", lex_gb.display(), lex_us.display(), custom.display())
        } else {
            format!("{},{}", lex_gb.display(), lex_us.display())
        };
        let c_model = CString::new(model.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        let c_voices = CString::new(voices.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        let c_tokens = CString::new(tokens.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        let c_data_dir = CString::new(espeak_dir.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        let c_lex = CString::new(lex_csv).map_err(|e| e.to_string())?;
        let c_provider = CString::new("cpu").map_err(|e| e.to_string())?;
        let c_lang = CString::new("en-gb").map_err(|e| e.to_string())?;
        let c_empty = CString::new("").map_err(|e| e.to_string())?;

        let mut cfg: SherpaOnnxOfflineTtsConfig = unsafe { zeroed() };
        cfg.model.num_threads = 6;
        cfg.model.debug = 0;
        cfg.model.provider = c_provider.as_ptr();
        cfg.model.kokoro.model = c_model.as_ptr();
        cfg.model.kokoro.voices = c_voices.as_ptr();
        cfg.model.kokoro.tokens = c_tokens.as_ptr();
        // Fixed in v5: pass espeak-ng-data and lang="en-gb" for full G2P fallback!
        cfg.model.kokoro.data_dir = c_data_dir.as_ptr();
        cfg.model.kokoro.dict_dir = c_empty.as_ptr();
        cfg.model.kokoro.length_scale = 1.0;
        cfg.model.kokoro.lexicon = c_lex.as_ptr();
        cfg.model.kokoro.lang = c_lang.as_ptr();
        cfg.max_num_sentences = 1;
        cfg.silence_scale = 0.2;

        let tts_ptr = unsafe { fn_create(&cfg) };
        if tts_ptr.is_null() {
            return Err("SherpaOnnxCreateOfflineTts returned null".into());
        }
        diag::info(
            "TTS",
            format!(
                "Kokoro loaded ({precision_tag}, espeak-ng-data=enabled, lang=en-gb, threads=6)"
            ),
        );

        *guard = Some(KokoroRuntime {
            _lib: lib,
            tts: tts_ptr,
            fn_destroy_tts,
            fn_generate,
            fn_destroy_audio,
        });
        Ok(())
    }

    pub fn synthesize(&self, text: &str, voice: &str, speed: f32) -> Result<(Vec<f32>, u32, u64), String> {
        let clean = text.trim();
        if clean.is_empty() {
            return Err("Empty TTS text".into());
        }
        let t0 = Instant::now();
        let c_text = CString::new(clean).map_err(|e| e.to_string())?;
        let mut gen_cfg: SherpaOnnxGenerationConfig = unsafe { zeroed() };
        gen_cfg.silence_scale = 0.2;
        gen_cfg.speed = speed.clamp(0.75, 1.4);
        gen_cfg.sid = voice_name_to_sid(voice);

        let mut guard = self.rt.lock().unwrap_or_else(|e| e.into_inner());
        self.unload_requested.store(false, Ordering::Release);
        Self::ensure_loaded_in_guard(&mut guard)?;
        let rt = guard.as_ref().ok_or("Kokoro unloaded")?;
        let audio_ptr = unsafe {
            (rt.fn_generate)(
                rt.tts,
                c_text.as_ptr(),
                &gen_cfg,
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        };
        if audio_ptr.is_null() {
            return Err("Kokoro generation returned null".into());
        }
        let result = unsafe {
            let n = (*audio_ptr).n.max(0) as usize;
            let sr = (*audio_ptr).sample_rate.max(8000) as u32;
            let samples = if n > 0 && !(*audio_ptr).samples.is_null() {
                std::slice::from_raw_parts((*audio_ptr).samples, n).to_vec()
            } else {
                Vec::new()
            };
            (rt.fn_destroy_audio)(audio_ptr);
            (samples, sr, t0.elapsed().as_millis() as u64)
        };
        if self.unload_requested.swap(false, Ordering::AcqRel) {
            *guard = None;
        }
        drop(guard);

        if result.0.is_empty() {
            return Err("Kokoro returned zero audio samples".into());
        }
        let (rms, _) = compute_rms_and_dbfs(&result.0);
        diag::debug(
            "TTS",
            format!(
                "Kokoro synth '{}' -> {} samples @ {} Hz in {}ms (rms={:.4})",
                clean,
                result.0.len(),
                result.1,
                result.2,
                rms
            ),
        );
        Ok(result)
    }
}
