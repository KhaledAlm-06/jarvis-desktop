use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppConfig {
    pub llm_provider: String, // "gemini" (default in v5 per spec) | "ollama"
    pub ollama_base_url: String,
    pub ollama_model: String,
    pub ollama_num_ctx: u32,
    pub ollama_keep_alive: String,
    pub sleep_gpu_grace_minutes: u32,
    pub thinking_mode: String, // "auto" | "off" | "on"
    pub gemini_model: String,
    pub gemini_tts_model: String, // "gemini-3.8-flash-lite-tts" | "gemini-3.8-flash-tts"

    // Encrypted DPAPI secrets
    pub api_key_enc: Option<String>,
    pub google_client_id_enc: Option<String>,
    pub google_client_secret_enc: Option<String>,
    #[serde(default)]
    pub google_refresh_token_enc: Option<String>,
    #[serde(default)]
    pub google_access_token_enc: Option<String>,
    #[serde(default)]
    pub google_access_expires_at: i64,
    #[serde(default)]
    pub google_connected_email: Option<String>,
    #[serde(default)]
    pub google_token_expired: bool,
    #[serde(default = "default_true")]
    pub google_enable_calendar: bool,
    #[serde(default = "default_true")]
    pub google_enable_tasks: bool,
    #[serde(default = "default_true")]
    pub google_enable_gmail: bool,
    #[serde(default = "default_true")]
    pub google_enable_contacts: bool,
    #[serde(default)]
    pub google_enable_drive: bool,
    #[serde(default)]
    pub google_gemini_allow_gmail: bool,
    #[serde(default)]
    pub google_gemini_allow_drive: bool,
    pub github_token_enc: Option<String>,
    pub stream_deck_token_enc: Option<String>,

    // Legacy plaintext migration field (cleared cleanly after encrypting into stream_deck_token_enc)
    #[serde(rename = "streamDeckToken", skip_serializing_if = "Option::is_none")]
    pub legacy_stream_deck_token: Option<String>,

    // Audio, STT & TTS
    pub mic_device_name: String,
    pub speaker_device_name: String,
    pub prefer_non_headset_mic: bool,
    pub stt_engine: String, // "local_whisper" | "gemini"
    pub stt_vocabulary_hints: String,
    pub voice_reply_mode: String, // "gemini" | "local_kokoro" | "off"
    pub kokoro_voice: String,
    pub gemini_voice: String,
    pub tts_volume: f32,
    pub tts_speed: f32,
    pub trailing_silence_ms: u32,
    pub vad_threshold: f32,
    pub vad_silence_ms: u32,
    pub discussion_followup_sec: u32,
    pub headset_barge_in: bool,
    pub response_sync_mode: String, // "sync_voice" | "stream_immediate"
    pub theme: String,              // "light" (Alabaster/Porcelain default) | "dark"
    pub goodbye_signoff_enabled: bool,

    // Triggers & Windows lifecycle
    pub wake_word_enabled: bool,
    pub wake_sensitivity: f32,
    pub wake_chime: bool,
    pub mic_muted: bool,
    pub hotkey_enabled: bool,
    pub toggle_shortcut: String,
    pub voice_shortcut: String,
    pub kill_switch_shortcut: String,
    pub stream_deck_enabled: bool,
    pub stream_deck_port: u16,
    pub launch_at_login: bool,
    pub start_minimized: bool,
    pub release_webview_on_sleep: bool,

    // Safety & integrations
    pub indexed_roots: Vec<String>,
    pub relaxed_tier1: bool,
    pub gemini_allow_calendar_email: bool,
    pub gemini_allow_web_github: bool,
    pub gemini_allow_fallback_when_ollama_down: bool,
    pub custom_instructions: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            llm_provider: "gemini".into(),
            ollama_base_url: "http://127.0.0.1:11434".into(),
            ollama_model: "jarvis-gemma4:latest".into(),
            ollama_num_ctx: 8192,
            ollama_keep_alive: "30m".into(),
            sleep_gpu_grace_minutes: 5,
            thinking_mode: "auto".into(),
            gemini_model: "gemini-3.8-flash".into(),
            gemini_tts_model: "gemini-3.8-flash-tts".into(),
            api_key_enc: None,
            google_client_id_enc: None,
            google_client_secret_enc: None,
            google_refresh_token_enc: None,
            google_access_token_enc: None,
            google_access_expires_at: 0,
            google_connected_email: None,
            google_token_expired: false,
            google_enable_calendar: true,
            google_enable_tasks: true,
            google_enable_gmail: true,
            google_enable_contacts: true,
            google_enable_drive: false,
            google_gemini_allow_gmail: false,
            google_gemini_allow_drive: false,
            github_token_enc: None,
            stream_deck_token_enc: None,
            legacy_stream_deck_token: None,
            mic_device_name: String::new(),
            speaker_device_name: String::new(),
            prefer_non_headset_mic: true,
            stt_engine: "local_whisper".into(),
            stt_vocabulary_hints: "Jarvis, Rust, Lua, Electron, C#, C++, Ollama, Gemini, PowerShell, VRAM".into(),
            voice_reply_mode: "gemini".into(),
            kokoro_voice: "bm_george".into(),
            gemini_voice: "Algieba".into(),
            tts_volume: 1.0,
            tts_speed: 1.02,
            trailing_silence_ms: 200,
            vad_threshold: 0.45,
            vad_silence_ms: 820,
            discussion_followup_sec: 8,
            headset_barge_in: false,
            response_sync_mode: "sync_voice".into(),
            theme: "light".into(),
            goodbye_signoff_enabled: true,
            wake_word_enabled: true,
            wake_sensitivity: 0.50,
            wake_chime: true,
            mic_muted: false,
            hotkey_enabled: true,
            toggle_shortcut: "Alt+Space".into(),
            voice_shortcut: "Control+Shift+Space".into(),
            kill_switch_shortcut: "Control+Alt+K".into(),
            stream_deck_enabled: true,
            stream_deck_port: 47621,
            launch_at_login: false,
            start_minimized: true,
            release_webview_on_sleep: false,
            indexed_roots: Vec::new(),
            relaxed_tier1: true,
            gemini_allow_calendar_email: true,
            gemini_allow_web_github: true,
            gemini_allow_fallback_when_ollama_down: true,
            custom_instructions: String::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("jarvis-v5")
}

pub fn legacy_v4_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("jarvis-native")
}

pub fn legacy_electron_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("jarvis-desktop")
}

pub fn resolve_asset(rel: &[&str]) -> PathBuf {
    let mut p = app_data_dir();
    for seg in rel {
        p.push(seg);
    }
    if p.exists() {
        return p;
    }
    let mut fallback = legacy_v4_data_dir();
    for seg in rel {
        fallback.push(seg);
    }
    fallback
}

pub fn dpapi_encrypt(plain: &str) -> Result<String, String> {
    let bytes = plain.as_bytes();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err("CryptProtectData failed".into());
    }
    let slice = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let encoded = B64.encode(slice);
    unsafe {
        LocalFree(out_blob.pbData as _);
    }
    Ok(encoded)
}

pub fn dpapi_decrypt(encoded: &str) -> Option<String> {
    let raw = B64.decode(encoded.trim()).ok()?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: raw.len() as u32,
        pbData: raw.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return None;
    }
    let slice = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let text = String::from_utf8(slice.to_vec()).ok();
    unsafe {
        LocalFree(out_blob.pbData as _);
    }
    text
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        app_data_dir().join("config.json")
    }

    pub fn load_or_init() -> Self {
        let dir = app_data_dir();
        let _ = fs::create_dir_all(&dir);
        let path = Self::config_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(&raw) {
                let mut changed = false;
                if let Some(plain) = cfg.legacy_stream_deck_token.take() {
                    if !plain.trim().is_empty() && cfg.stream_deck_token_enc.is_none() {
                        if let Ok(enc) = dpapi_encrypt(plain.trim()) {
                            cfg.stream_deck_token_enc = Some(enc);
                        }
                    }
                    changed = true;
                }
                if cfg.stream_deck_token_enc.is_none() {
                    let tok = uuid::Uuid::new_v4().to_string();
                    if let Ok(enc) = dpapi_encrypt(&tok) {
                        cfg.stream_deck_token_enc = Some(enc);
                        changed = true;
                    }
                }
                if changed {
                    let _ = cfg.save();
                }
                return cfg;
            }
        }
        let mut cfg = AppConfig::default();
        let tok = uuid::Uuid::new_v4().to_string();
        if let Ok(enc) = dpapi_encrypt(&tok) {
            cfg.stream_deck_token_enc = Some(enc);
        }
        let _ = cfg.save();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = app_data_dir();
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = dir.join("config.json.tmp");
        fs::write(&tmp, json).map_err(|e| e.to_string())?;
        fs::rename(&tmp, Self::config_path()).map_err(|e| e.to_string())
    }

    pub fn resolve_gemini_api_key(&self) -> Option<String> {
        if let Some(enc) = &self.api_key_enc {
            if let Some(plain) = dpapi_decrypt(enc) {
                if !plain.trim().is_empty() {
                    return Some(plain);
                }
            }
        }
        if let Ok(raw) = fs::read_to_string(legacy_v4_data_dir().join("config.json")) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(enc) = v.get("apiKeyEnc").and_then(|x| x.as_str()) {
                    if let Some(plain) = dpapi_decrypt(enc) {
                        if !plain.trim().is_empty() {
                            return Some(plain);
                        }
                    }
                }
            }
        }
        std::env::var("GEMINI_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
    }

    pub fn resolve_stream_deck_token(&self) -> Option<String> {
        if let Some(enc) = &self.stream_deck_token_enc {
            if let Some(plain) = dpapi_decrypt(enc) {
                if !plain.trim().is_empty() {
                    return Some(plain);
                }
            }
        }
        None
    }
}
