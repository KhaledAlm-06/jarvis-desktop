#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use jarvis_v5::ai::gemini::{GeminiClient, TtsStyle};
use jarvis_v5::ai::ollama::OllamaClient;
use jarvis_v5::ai::orchestrator::{AgentOrchestrator, TurnRuntimeEvent};
use jarvis_v5::ai::persona::{ToneMode, TurnExpectation};
use jarvis_v5::ai::router::{is_goodbye_jarvis, BrainTarget};
use jarvis_v5::audio::aec::Aec3Processor;
use jarvis_v5::audio::capture::{LoopbackTestResult, SharedCaptureHub, UtteranceConfig};
use jarvis_v5::audio::playback::AudioPlayback;
use jarvis_v5::audio::vad::{SileroVad, SILERO_WINDOW_SAMPLES};
use jarvis_v5::audio::{list_input_devices, list_output_devices};
use jarvis_v5::config::{dpapi_encrypt, AppConfig};
use jarvis_v5::diag::{self, DiagEntry};
use jarvis_v5::privacy::read_recent_external_audit;
use jarvis_v5::storage::hygiene::{clean_storage, measure_storage, CleanStorageResult, StorageBreakdown};
use jarvis_v5::storage::memory::MemoryEntry;
use jarvis_v5::stt::whisper::WhisperServerManager;
use jarvis_v5::tools::safety::{
    read_recent_audit, restore_backup_by_id, ConfirmationDecision, ConfirmationInput,
};
use jarvis_v5::tools::ToolRegistry;
use jarvis_v5::triggers::bridge::{start_bridge_server_with_shutdown, BridgeCommand, BridgeHandler};
use jarvis_v5::triggers::hotkeys::{
    validate_hotkey_bindings, GlobalHotkeyManager, HotkeyAction, HotkeyBindings,
};
use jarvis_v5::triggers::{TriggerDecision, TriggerManager};
use jarvis_v5::tts::kokoro::KokoroTtsEngine;
use jarvis_v5::tts::pipeline::TtsCoordinator;
use jarvis_v5::turn::{JarvisState, StateSnapshot, TriggerSource, TurnEngine};
use jarvis_v5::audio::wake::{WakeWordEngine, WAKE_HOP_SAMPLES};
use jarvis_v5::win::autostart::{is_autostart_registered, sync_autostart};
use jarvis_v5::win::lifecycle::{
    active_monitor_top_center_pos, disable_dwm_corner_rounding, set_cwd_to_exe_dir,
    spawn_clean_relaunch, wait_for_parent_exit_if_relaunching,
};
use jarvis_v5::win::mutex::SingleInstanceGuard;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const HUD_WIDTH_PX: f64 = 780.0;
const HUD_HEIGHT_PX: f64 = 520.0;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ActiveTurnState {
    turn_id: u64,
    provider: String,
    user_prompt: String,
    partial_text: String,
}

struct AppRuntime {
    app: AppHandle,
    async_rt: tokio::runtime::Handle,
    config: Mutex<AppConfig>,
    turns: TurnEngine,
    triggers: TriggerManager,
    capture: SharedCaptureHub,
    playback: AudioPlayback,
    whisper: WhisperServerManager,
    kokoro: KokoroTtsEngine,
    orchestrator: AgentOrchestrator,
    hotkeys: Mutex<Option<GlobalHotkeyManager>>,
    bridge_shutdown: Mutex<Option<CancellationToken>>,
    gpu_sleep_task: Mutex<Option<JoinHandle<()>>>,
    wake_rearm_flag: AtomicBool,
    wake_test_mode: AtomicBool,
    ui_ready: AtomicBool,
    active_turn: Mutex<Option<ActiveTurnState>>,
    last_turn_reply: Mutex<Option<(u64, String, String)>>,
}

impl AppRuntime {
    fn rearm_wake(&self) {
        self.wake_rearm_flag.store(true, Ordering::Release);
    }

    fn stop_bridge(&self) {
        if let Some(tok) = self
            .bridge_shutdown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            tok.cancel();
        }
    }

    fn start_bridge(self: &Arc<Self>, port: u16) {
        self.stop_bridge();
        let tok = CancellationToken::new();
        *self
            .bridge_shutdown
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(tok.clone());
        let bh = Arc::new(AppBridgeHandler(Arc::clone(self)));
        self.async_rt.spawn(async move {
            if let Err(e) = start_bridge_server_with_shutdown(port, bh, tok).await {
                diag::error("Bridge", e);
            }
        });
    }

    fn cancel_gpu_sleep(&self) {
        if let Some(h) = self
            .gpu_sleep_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            h.abort();
        }
    }

    fn schedule_gpu_sleep(&self) {
        self.cancel_gpu_sleep();
        let (mins, model, ollama) = {
            let cfg = self.config.lock().unwrap_or_else(|e| e.into_inner());
            (
                cfg.sleep_gpu_grace_minutes,
                cfg.ollama_model.clone(),
                self.orchestrator.ollama.clone(),
            )
        };
        let handle = self.async_rt.spawn(async move {
            if mins > 0 {
                tokio::time::sleep(Duration::from_secs(mins as u64 * 60)).await;
            }
            let _ = ollama.unload_gpu(&model).await;
        });
        *self
            .gpu_sleep_task
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }
}

fn hex_to_rgb(hex: &str) -> [u8; 3] {
    let clean = hex.trim_start_matches('#');
    if clean.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&clean[0..2], 16),
            u8::from_str_radix(&clean[2..4], 16),
            u8::from_str_radix(&clean[4..6], 16),
        ) {
            return [r, g, b];
        }
    }
    [56, 189, 248]
}

fn make_tray_icon(size: u32, rgb: [u8; 3]) -> Image<'static> {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let c = (size as f32) * 0.5;
    let outer = c * 0.88;
    let inner = c * 0.48;
    let core = c * 0.25;
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 + 0.5) - c;
            let dy = (y as f32 + 0.5) - c;
            let d = (dx * dx + dy * dy).sqrt();
            let idx = ((y * size + x) * 4) as usize;
            if d <= core || (d >= inner && d <= outer) {
                rgba[idx] = rgb[0];
                rgba[idx + 1] = rgb[1];
                rgba[idx + 2] = rgb[2];
                rgba[idx + 3] = 240;
            } else if d < outer + 1.5 {
                rgba[idx] = 16;
                rgba[idx + 1] = 17;
                rgba[idx + 2] = 21;
                rgba[idx + 3] = 220;
            }
        }
    }
    Image::new_owned(rgba, size, size)
}

fn emit_state_snapshot(app: &AppHandle, snap: &StateSnapshot) {
    let derived = snap.ui_derived();
    let _ = app.emit(
        "jarvis:state",
        json!({
            "state": snap.state,
            "stateSeq": snap.state_seq,
            "turnId": snap.turn_id,
            "detail": snap.detail,
            "hudVisible": snap.hud_visible,
            "micMuted": snap.mic_muted,
            "label": derived.label,
            "orbColor": derived.orb_color,
            "showStop": derived.show_stop,
            "isWorking": derived.is_working,
        }),
    );
    if let Some(tr) = app.tray_by_id("jarvis-tray") {
        let _ = tr.set_icon(Some(make_tray_icon(32, hex_to_rgb(derived.orb_color))));
        let _ = tr.set_tooltip(Some(derived.tray_tooltip));
    }
}

fn position_top_center(win: &WebviewWindow, width_logical: f64) {
    let scale = win.scale_factor().unwrap_or(1.0);
    let win_w_px = (width_logical * scale).round() as i32;
    let offset_px = (32.0 * scale).round() as i32;
    let (x, y) = active_monitor_top_center_pos(win_w_px, offset_px);
    let _ = win.set_position(PhysicalPosition::new(x, y));
}

fn attach_close_to_sleep(win: &WebviewWindow, rt: Arc<AppRuntime>) {
    win.on_window_event(move |ev| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = ev {
            api.prevent_close();
            enter_sleep_mode(&rt, "Window closed");
        }
    });
}

fn ensure_or_show_hud(rt: &Arc<AppRuntime>) {
    rt.cancel_gpu_sleep();
    if let Some(win) = rt.app.get_webview_window("main") {
        position_top_center(&win, HUD_WIDTH_PX);
        if let Ok(hwnd) = win.hwnd() {
            disable_dwm_corner_rounding(hwnd.0 as isize);
        }
        let _ = win.show();
        let _ = win.set_focus();
        let _ = rt.app.emit("jarvis:hud-shown", json!({}));
    } else {
        rt.ui_ready.store(false, Ordering::Release);
        if let Ok(win) =
            WebviewWindowBuilder::new(&rt.app, "main", WebviewUrl::App("index.html".into()))
                .title("J.A.R.V.I.S. v5")
                .inner_size(HUD_WIDTH_PX, HUD_HEIGHT_PX)
                .resizable(true)
                .decorations(false)
                .transparent(true)
                .shadow(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .visible(true)
                .build()
        {
            if let Ok(hwnd) = win.hwnd() {
                disable_dwm_corner_rounding(hwnd.0 as isize);
            }
            position_top_center(&win, HUD_WIDTH_PX);
            attach_close_to_sleep(&win, Arc::clone(rt));
            let _ = win.set_focus();
        }
    }
    let _ = rt.turns.set_hud_visible(true);
}

fn enter_sleep_mode(rt: &AppRuntime, reason: &str) {
    let _ = rt.turns.enter_sleeping(reason);
    rt.playback.flush();
    rt.orchestrator.tools.gate.cancel_all();
    rt.whisper.stop();
    rt.kokoro.request_unload();
    rt.wake_test_mode.store(false, Ordering::Release);
    diag::set_console_open(false);
    if let Some(hk) = rt.hotkeys.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        hk.resume();
    }
    *rt.active_turn.lock().unwrap_or_else(|e| e.into_inner()) = None;
    rt.rearm_wake();

    let release_wv = rt
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .release_webview_on_sleep;
    if let Some(win) = rt.app.get_webview_window("main") {
        if release_wv {
            rt.ui_ready.store(false, Ordering::Release);
            let _ = win.destroy();
        } else {
            let _ = win.hide();
        }
    }
    rt.schedule_gpu_sleep();
}

fn toggle_hud(rt: &Arc<AppRuntime>) {
    if rt.turns.snapshot().hud_visible {
        enter_sleep_mode(rt, "Hidden to tray");
    } else {
        ensure_or_show_hud(rt);
    }
}

struct AppBridgeHandler(Arc<AppRuntime>);

impl BridgeHandler for AppBridgeHandler {
    fn state_label(&self) -> String {
        self.0.turns.snapshot().ui_derived().label.to_string()
    }

    fn hud_visible(&self) -> bool {
        self.0.turns.snapshot().hud_visible
    }

    fn auth_token(&self) -> Option<String> {
        self.0
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .resolve_stream_deck_token()
    }

    fn diagnostics_json(&self) -> Value {
        let last_turn = self
            .0
            .last_turn_reply
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(tid, prov, rep)| {
                json!({
                    "turnId": tid,
                    "provider": prov,
                    "reply": jarvis_v5::privacy::scrub_secrets_for_log(rep),
                })
            });
        json!({
            "state": self.0.turns.snapshot(),
            "lastTurn": last_turn,
            "lastUtterance": self.0.orchestrator.tts.last_utterance_diag(),
            "outputEndpoint": self.0.playback.output_info(),
            "recentLogs": diag::snapshot().into_iter().rev().take(40).collect::<Vec<_>>(),
        })
    }

    fn handle_command(&self, cmd: BridgeCommand) {
        let rt = Arc::clone(&self.0);
        match cmd {
            BridgeCommand::Wake { mode, prompt } => {
                if mode == "prompt" {
                    if let Some(p) = prompt.filter(|s| !s.trim().is_empty()) {
                        spawn_text_turn(rt, p, TriggerSource::StreamDeck);
                        return;
                    }
                }
                if mode == "hud" {
                    let _ = rt.turns.cancel_turn(JarvisState::Idle, "HUD shown via Stream Deck");
                    ensure_or_show_hud(&rt);
                    return;
                }
                let _ = start_voice_turn(rt, TriggerSource::StreamDeck);
            }
            BridgeCommand::ToggleHud => toggle_hud(&rt),
            BridgeCommand::Stop => stop_active_turn(&rt, "Stopped via Stream Deck"),
            BridgeCommand::Sleep => enter_sleep_mode(&rt, "Sleep via Stream Deck"),
            BridgeCommand::ToggleMute => {
                let next = {
                    let mut c = rt.config.lock().unwrap_or_else(|e| e.into_inner());
                    c.mic_muted = !c.mic_muted;
                    let _ = c.save();
                    c.mic_muted
                };
                let _ = rt.turns.set_mic_muted(next);
            }
            BridgeCommand::ScreenInspect { prompt } => {
                let p = prompt
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Look at my screen and summarize what you see.".to_string());
                spawn_text_turn(rt, p, TriggerSource::StreamDeck);
            }
            BridgeCommand::SleepGpu => {
                let model = rt
                    .config
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .ollama_model
                    .clone();
                let ollama = rt.orchestrator.ollama.clone();
                rt.async_rt.spawn(async move {
                    let _ = ollama.unload_gpu(&model).await;
                });
            }
            BridgeCommand::Restart => clean_restart(&rt),
            BridgeCommand::Test => {
                diag::info("Bridge", "Authenticated Stream Deck test ping received");
            }
        }
    }
}

fn stop_active_turn(rt: &AppRuntime, detail: &str) {
    rt.orchestrator.tools.gate.cancel_all();
    *rt.active_turn.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let _ = rt.triggers.fire_stop(&rt.playback, detail);
    rt.rearm_wake();
}

fn shutdown_subsystems(rt: &AppRuntime, reason: &str) {
    let _ = rt.turns.cancel_turn(JarvisState::Sleeping, reason);
    rt.stop_bridge();
    rt.cancel_gpu_sleep();
    rt.playback.flush();
    rt.orchestrator.tools.gate.cancel_all();
    rt.whisper.stop();
    rt.kokoro.request_unload();
    rt.capture.shutdown();
    if let Some(hk) = rt.hotkeys.lock().unwrap_or_else(|e| e.into_inner()).take() {
        hk.shutdown();
    }
}

fn clean_restart(rt: &AppRuntime) {
    let hidden = !rt.turns.snapshot().hud_visible;
    diag::info("Lifecycle", "Initiating clean zero-orphan restart...");
    shutdown_subsystems(rt, "Restarting");
    if let Err(e) = spawn_clean_relaunch(hidden) {
        diag::error("Lifecycle", format!("Clean restart failed: {e}"));
        return;
    }
    rt.app.exit(0);
}

async fn wait_for_ui_ready(rt: &AppRuntime) {
    if !rt.turns.snapshot().hud_visible || rt.ui_ready.load(Ordering::Acquire) {
        return;
    }
    for _ in 0..24 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        if rt.ui_ready.load(Ordering::Acquire) {
            break;
        }
    }
}

fn spawn_text_turn(rt: Arc<AppRuntime>, prompt: String, source: TriggerSource) {
    let Some((turn_id, cancel, _snap)) =
        rt.turns
            .begin_turn(source, JarvisState::Thinking, "Thinking", 100)
    else {
        return;
    };
    ensure_or_show_hud(&rt);
    let playback_gen = rt.playback.flush();
    let initial_provider = {
        let cfg = rt.config.lock().unwrap_or_else(|e| e.into_inner());
        if cfg.llm_provider == "ollama" {
            "Ollama".to_string()
        } else {
            "Gemini".to_string()
        }
    };
    *rt.active_turn.lock().unwrap_or_else(|e| e.into_inner()) = Some(ActiveTurnState {
        turn_id,
        provider: initial_provider,
        user_prompt: prompt.clone(),
        partial_text: String::new(),
    });

    let rt_task = Arc::clone(&rt);
    rt.async_rt.spawn(async move {
        wait_for_ui_ready(&rt_task).await;
        let _ = rt_task.app.emit(
            "jarvis:user-turn",
            json!({ "turnId": turn_id, "text": prompt, "fromUi": source == TriggerSource::Ui }),
        );
        let _ = execute_turn(rt_task.clone(), turn_id, playback_gen, prompt, false, cancel).await;
        let mut at = rt_task.active_turn.lock().unwrap_or_else(|e| e.into_inner());
        if at.as_ref().is_some_and(|a| a.turn_id == turn_id) {
            *at = None;
        }
        rt_task.rearm_wake();
    });
}

fn start_voice_turn(rt: Arc<AppRuntime>, source: TriggerSource) -> bool {
    let decision = rt
        .triggers
        .fire_voice_trigger(source, "Listening", Some(&rt.playback));
    let TriggerDecision::Accepted {
        turn_id, cancel, ..
    } = decision
    else {
        return false;
    };

    ensure_or_show_hud(&rt);
    let playback_gen = rt.playback.flush();
    let cfg = rt.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let chime_played = cfg.wake_chime && source != TriggerSource::FollowUp;
    if chime_played {
        rt.playback.play_wake_chime();
    }

    let rt_task = Arc::clone(&rt);
    rt.async_rt.spawn(async move {
        wait_for_ui_ready(&rt_task).await;
        let ucfg = UtteranceConfig {
            vad_threshold: cfg.vad_threshold,
            vad_silence_ms: cfg.vad_silence_ms,
            initial_wait_ms: if source == TriggerSource::FollowUp {
                cfg.discussion_followup_sec.max(3) * 1000
            } else {
                6000
            },
            max_speech_ms: 28_000,
            echo_guard_ms: if chime_played { 220 } else { 0 },
            seed_preroll: source == TriggerSource::WakePhrase,
            vocab_hints: cfg.stt_vocabulary_hints.clone(),
        };

        let app_p = rt_task.app.clone();
        let turns_p = rt_task.turns.clone();
        let turns_t = rt_task.turns.clone();
        let res = rt_task
            .capture
            .capture_and_transcribe_utterance(
                ucfg,
                &rt_task.whisper,
                move |partial| {
                    if turns_p.is_current_turn(turn_id) {
                        let _ = app_p.emit(
                            "jarvis:partial-stt",
                            json!({ "turnId": turn_id, "partial": partial }),
                        );
                    }
                },
                move || {
                    let _ = turns_t.transition_if_current(
                        turn_id,
                        JarvisState::Transcribing,
                        "Transcribing",
                    );
                },
                &cancel,
            )
            .await;

        match res {
            Ok(utt) if !utt.timed_out_silent && !utt.final_transcript.trim().is_empty() => {
                if rt_task.turns.is_current_turn(turn_id) {
                    let initial_provider = if cfg.llm_provider == "ollama" {
                        "Ollama".to_string()
                    } else {
                        "Gemini".to_string()
                    };
                    *rt_task
                        .active_turn
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(ActiveTurnState {
                        turn_id,
                        provider: initial_provider,
                        user_prompt: utt.final_transcript.clone(),
                        partial_text: String::new(),
                    });
                    let _ = rt_task.app.emit(
                        "jarvis:user-turn",
                        json!({ "turnId": turn_id, "text": utt.final_transcript, "fromUi": false }),
                    );
                    let _ = execute_turn(
                        rt_task.clone(),
                        turn_id,
                        playback_gen,
                        utt.final_transcript,
                        true,
                        cancel,
                    )
                    .await;
                    let mut at = rt_task.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                    if at.as_ref().is_some_and(|a| a.turn_id == turn_id) {
                        *at = None;
                    }
                }
            }
            Ok(_) => {
                let _ = rt_task.turns.finish_turn(turn_id, "Ready");
            }
            Err(e) => {
                if !cancel.is_cancelled() {
                    let _ = rt_task.turns.fail_turn(turn_id, &e);
                }
            }
        }
        rt_task.rearm_wake();
    });
    true
}

async fn execute_turn(
    rt: Arc<AppRuntime>,
    turn_id: u64,
    playback_gen: u64,
    prompt: String,
    allow_followup: bool,
    cancel: CancellationToken,
) -> Result<(), String> {
    let cfg = rt.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let voice_enabled = cfg.voice_reply_mode != "off";

    if is_goodbye_jarvis(&prompt) {
        diag::info("Router", "Goodbye Jarvis phrase detected -> entering sleep mode");
        let signoff = "Until next time.";
        let _ = rt.app.emit(
            "jarvis:turn-final",
            json!({ "turnId": turn_id, "provider": "System", "text": signoff }),
        );
        if cfg.goodbye_signoff_enabled && voice_enabled && !cfg.mic_muted {
            let _ = rt
                .turns
                .transition_if_current(turn_id, JarvisState::Speaking, "Signing off");
            let api_key = cfg.resolve_gemini_api_key();
            let _ = rt
                .orchestrator
                .tts
                .speak_chunk(
                    &rt.turns,
                    turn_id,
                    playback_gen,
                    api_key.as_deref(),
                    &cfg.gemini_tts_model,
                    &cfg.gemini_voice,
                    &cfg.kokoro_voice,
                    TtsStyle::Casual,
                    signoff,
                    cfg.tts_volume,
                    cfg.tts_speed,
                    cfg.trailing_silence_ms,
                    cfg.voice_reply_mode == "local_kokoro",
                    &cancel,
                )
                .await;
            let playback_w = rt.playback.clone();
            let _ = tokio::task::spawn_blocking(move || {
                playback_w.wait_until_drained(playback_gen, Duration::from_secs(10));
            })
            .await;
        }
        enter_sleep_mode(&rt, "Goodbye phrase");
        return Ok(());
    }

    let _ = rt
        .turns
        .transition_if_current(turn_id, JarvisState::Thinking, "Thinking");
    let rt_d = Arc::clone(&rt);
    let rt_c = Arc::clone(&rt);
    let rt_conf = Arc::clone(&rt);
    let rt_stat = Arc::clone(&rt);
    let mut marked_speaking = false;

    let res = rt
        .orchestrator
        .run_turn_with_status(
            &rt.turns,
            turn_id,
            &prompt,
            &cfg,
            playback_gen,
            move |delta| {
                if !rt_d.turns.is_current_turn(turn_id) {
                    return;
                }
                if !marked_speaking && voice_enabled {
                    marked_speaking = true;
                    let _ = rt_d.turns.transition_if_current(
                        turn_id,
                        JarvisState::Speaking,
                        "Speaking",
                    );
                }
                if let Some(at) = rt_d
                    .active_turn
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                {
                    if at.turn_id == turn_id {
                        at.partial_text.push_str(delta);
                    }
                }
                let _ = rt_d.app.emit(
                    "jarvis:text-delta",
                    json!({ "turnId": turn_id, "delta": delta }),
                );
            },
            move |chip| {
                if rt_c.turns.is_current_turn(turn_id) {
                    let _ = rt_c.app.emit("jarvis:tool-chip", chip);
                }
            },
            move |req| {
                if rt_conf.turns.is_current_turn(turn_id) {
                    let _ = rt_conf.app.emit("jarvis:confirm-request", req);
                }
            },
            move |ev| match ev {
                TurnRuntimeEvent::Routed {
                    turn_id: tid,
                    provider,
                    tone,
                } => {
                    let prov_str = match provider {
                        BrainTarget::Gemini => "Gemini",
                        BrainTarget::Ollama => "Ollama",
                    };
                    if let Some(at) = rt_stat
                        .active_turn
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_mut()
                    {
                        if at.turn_id == tid {
                            at.provider = prov_str.to_string();
                        }
                    }
                    let _ = rt_stat.app.emit(
                        "jarvis:turn-start",
                        json!({ "turnId": tid, "provider": prov_str }),
                    );
                    let mode = if matches!(tone, ToneMode::Focused | ToneMode::Critical) {
                        "serious"
                    } else {
                        "normal"
                    };
                    let _ = rt_stat.app.emit("jarvis:tone-mode", json!({ "mode": mode }));
                }
                TurnRuntimeEvent::TtsStatus(st) => {
                    let _ = rt_stat.app.emit("jarvis:tts-status", st);
                }
            },
            &cancel,
        )
        .await;

    match res {
        Ok(outcome) => {
            if outcome.quiet_exit {
                return Ok(());
            }
            let prov_str = match outcome.provider {
                BrainTarget::Gemini => "Gemini",
                BrainTarget::Ollama => "Ollama",
            };
            if !outcome.reply.trim().is_empty() && rt.turns.is_current_turn(turn_id) {
                *rt.last_turn_reply.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((turn_id, prov_str.to_string(), outcome.reply.clone()));
                if let Some(at) = rt
                    .active_turn
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                {
                    if at.turn_id == turn_id {
                        at.partial_text = outcome.reply.clone();
                    }
                }
                let _ = rt.app.emit(
                    "jarvis:turn-final",
                    json!({ "turnId": turn_id, "provider": prov_str, "text": outcome.reply }),
                );
            }
            if voice_enabled {
                let playback_w = rt.playback.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    playback_w.wait_until_drained(playback_gen, Duration::from_secs(120));
                })
                .await;
            }
            if allow_followup
                && cfg.discussion_followup_sec > 0
                && outcome.expectation == TurnExpectation::Discussion
                && rt.turns.is_current_turn(turn_id)
                && rt.turns.snapshot().hud_visible
            {
                tokio::time::sleep(Duration::from_millis(350)).await;
                if rt.turns.is_current_turn(turn_id)
                    && start_voice_turn(Arc::clone(&rt), TriggerSource::FollowUp)
                {
                    return Ok(());
                }
            }
            let _ = rt.turns.finish_turn(turn_id, "Ready");
            Ok(())
        }
        Err(e) => {
            if !cancel.is_cancelled() {
                let _ = rt.turns.fail_turn(turn_id, &e);
            }
            Err(e)
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigPatch {
    launch_at_login: Option<bool>,
    start_minimized: Option<bool>,
    theme: Option<String>,
    goodbye_signoff_enabled: Option<bool>,
    response_sync_mode: Option<String>,
    custom_instructions: Option<String>,
    llm_provider: Option<String>,
    gemini_model: Option<String>,
    api_key_plain: Option<String>,
    ollama_base_url: Option<String>,
    ollama_model: Option<String>,
    ollama_num_ctx: Option<u32>,
    ollama_keep_alive: Option<String>,
    sleep_gpu_grace_minutes: Option<u32>,
    thinking_mode: Option<String>,
    mic_device_name: Option<String>,
    prefer_non_headset_mic: Option<bool>,
    speaker_device_name: Option<String>,
    voice_reply_mode: Option<String>,
    gemini_tts_model: Option<String>,
    gemini_voice: Option<String>,
    kokoro_voice: Option<String>,
    tts_volume: Option<f32>,
    tts_speed: Option<f32>,
    trailing_silence_ms: Option<u32>,
    discussion_followup_sec: Option<u32>,
    stt_vocabulary_hints: Option<String>,
    wake_word_enabled: Option<bool>,
    mic_muted: Option<bool>,
    wake_chime: Option<bool>,
    wake_sensitivity: Option<f32>,
    headset_barge_in: Option<bool>,
    gemini_allow_calendar_email: Option<bool>,
    gemini_allow_web_github: Option<bool>,
    hotkey_enabled: Option<bool>,
    toggle_shortcut: Option<String>,
    voice_shortcut: Option<String>,
    kill_switch_shortcut: Option<String>,
    stream_deck_enabled: Option<bool>,
    stream_deck_port: Option<u16>,
    relaxed_tier1: Option<bool>,
    google_client_id_plain: Option<String>,
    google_client_secret_plain: Option<String>,
    google_enable_calendar: Option<bool>,
    google_enable_tasks: Option<bool>,
    google_enable_gmail: Option<bool>,
    google_enable_contacts: Option<bool>,
    google_enable_drive: Option<bool>,
    google_gemini_allow_gmail: Option<bool>,
    google_gemini_allow_drive: Option<bool>,
    github_token_plain: Option<String>,
    release_webview_on_sleep: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SafeConfigView {
    #[serde(flatten)]
    cfg: AppConfig,
    has_google_credentials: bool,
    google_connected: bool,
}

impl SafeConfigView {
    fn from_config(mut cfg: AppConfig) -> Self {
        let has_creds = cfg.google_client_id_enc.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
        let connected = cfg.google_refresh_token_enc.as_deref().map(|s| !s.is_empty()).unwrap_or(false)
            || cfg.google_access_token_enc.as_deref().map(|s| !s.is_empty()).unwrap_or(false)
            || cfg.google_connected_email.is_some();
        cfg.api_key_enc = None;
        cfg.google_client_id_enc = None;
        cfg.google_client_secret_enc = None;
        cfg.google_refresh_token_enc = None;
        cfg.google_access_token_enc = None;
        cfg.github_token_enc = None;
        cfg.stream_deck_token_enc = None;
        cfg.legacy_stream_deck_token = None;
        Self {
            cfg,
            has_google_credentials: has_creds,
            google_connected: connected,
        }
    }
}

#[tauri::command]
fn get_bootstrap(st: tauri::State<'_, Arc<AppRuntime>>) -> Value {
    let mut cfg = st.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    cfg.launch_at_login = is_autostart_registered();
    let snap = st.turns.snapshot();
    let derived = snap.ui_derived();
    let cap_status = st.capture.status();
    let active_turn = {
        let guard = st.active_turn.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|a| a.turn_id == snap.turn_id && derived.is_working)
            .cloned()
    };
    json!({
        "config": SafeConfigView::from_config(cfg),
        "state": {
            "state": snap.state,
            "stateSeq": snap.state_seq,
            "turnId": snap.turn_id,
            "detail": snap.detail,
            "hudVisible": snap.hud_visible,
            "micMuted": snap.mic_muted,
            "label": derived.label,
            "orbColor": derived.orb_color,
            "showStop": derived.show_stop,
            "isWorking": derived.is_working,
        },
        "activeTurn": active_turn,
        "btWarning": cap_status.bluetooth_warning,
        "activeMic": cap_status.active_device,
    })
}

#[tauri::command]
fn ask_prompt(prompt: String, st: tauri::State<'_, Arc<AppRuntime>>) {
    spawn_text_turn(Arc::clone(st.inner()), prompt, TriggerSource::Ui);
}

#[tauri::command]
fn stop_turn(st: tauri::State<'_, Arc<AppRuntime>>) {
    stop_active_turn(st.inner(), "Stopped by user");
}

#[tauri::command]
fn toggle_mic_mute(st: tauri::State<'_, Arc<AppRuntime>>) {
    let next = {
        let mut cfg = st.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.mic_muted = !cfg.mic_muted;
        let _ = cfg.save();
        cfg.mic_muted
    };
    let _ = st.turns.set_mic_muted(next);
}

#[tauri::command]
fn clear_chat_history(st: tauri::State<'_, Arc<AppRuntime>>) {
    st.orchestrator.clear_history();
    *st.active_turn.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[tauri::command]
fn start_voice_command(st: tauri::State<'_, Arc<AppRuntime>>) -> bool {
    start_voice_turn(Arc::clone(st.inner()), TriggerSource::Ui)
}

#[tauri::command]
fn mark_ui_ready(st: tauri::State<'_, Arc<AppRuntime>>) {
    st.ui_ready.store(true, Ordering::Release);
}

#[tauri::command]
fn hide_to_sleep(st: tauri::State<'_, Arc<AppRuntime>>) {
    enter_sleep_mode(st.inner(), "Hidden to tray");
}

#[tauri::command]
fn resolve_confirmation(
    request_id: String,
    approved: bool,
    source: String,
    st: tauri::State<'_, Arc<AppRuntime>>,
) -> Result<(), String> {
    let input = match source.trim().to_ascii_lowercase().as_str() {
        "click" => ConfirmationInput::Click,
        "keyboard" => ConfirmationInput::Keyboard,
        _ => ConfirmationInput::Voice,
    };
    st.orchestrator.tools.gate.resolve(
        &request_id,
        ConfirmationDecision {
            approved,
            note: if approved { "Approved in HUD".into() } else { "Rejected in HUD".into() },
            source: input,
        },
    )
}

#[tauri::command]
fn save_config(patch: ConfigPatch, st: tauri::State<'_, Arc<AppRuntime>>) -> Result<SafeConfigView, String> {
    let mut cfg = st.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let prev_launch = cfg.launch_at_login;
    let prev_min = cfg.start_minimized;
    let prev_sd_enabled = cfg.stream_deck_enabled;
    let prev_sd_port = cfg.stream_deck_port;

    if let Some(v) = patch.launch_at_login {
        cfg.launch_at_login = v;
    }
    if let Some(v) = patch.start_minimized {
        cfg.start_minimized = v;
    }
    if cfg.launch_at_login != prev_launch
        || (cfg.launch_at_login && cfg.start_minimized != prev_min)
        || patch.launch_at_login.is_some()
    {
        sync_autostart(cfg.launch_at_login, cfg.start_minimized)?;
    }

    if let Some(v) = patch.theme {
        cfg.theme = if v == "dark" { "dark".into() } else { "light".into() };
    }
    if let Some(v) = patch.goodbye_signoff_enabled {
        cfg.goodbye_signoff_enabled = v;
    }
    if let Some(v) = patch.response_sync_mode { cfg.response_sync_mode = v; }
    if let Some(v) = patch.custom_instructions { cfg.custom_instructions = v; }
    if let Some(v) = patch.llm_provider { cfg.llm_provider = v; }
    if let Some(v) = patch.gemini_model { cfg.gemini_model = v; }
    if let Some(k) = patch.api_key_plain.filter(|s| !s.trim().is_empty()) {
        cfg.api_key_enc = Some(dpapi_encrypt(k.trim())?);
    }
    if let Some(v) = patch.ollama_base_url {
        st.orchestrator.ollama.set_base_url(v.clone());
        cfg.ollama_base_url = v;
    }
    if let Some(v) = patch.ollama_model { cfg.ollama_model = v; }
    if let Some(v) = patch.ollama_num_ctx { cfg.ollama_num_ctx = v.clamp(2048, 32768); }
    if let Some(v) = patch.ollama_keep_alive { cfg.ollama_keep_alive = v; }
    if let Some(v) = patch.sleep_gpu_grace_minutes { cfg.sleep_gpu_grace_minutes = v; }
    if let Some(v) = patch.thinking_mode { cfg.thinking_mode = v; }

    let mut cap_changed = false;
    if let Some(v) = patch.mic_device_name {
        if v != cfg.mic_device_name { cap_changed = true; }
        cfg.mic_device_name = v;
    }
    if let Some(v) = patch.prefer_non_headset_mic {
        if v != cfg.prefer_non_headset_mic { cap_changed = true; }
        cfg.prefer_non_headset_mic = v;
    }
    if let Some(v) = patch.speaker_device_name {
        if v != cfg.speaker_device_name {
            st.playback.set_device(v.clone());
        }
        cfg.speaker_device_name = v;
    }
    if let Some(v) = patch.voice_reply_mode { cfg.voice_reply_mode = v; }
    if let Some(v) = patch.gemini_tts_model { cfg.gemini_tts_model = v; }
    if let Some(v) = patch.gemini_voice { cfg.gemini_voice = v; }
    if let Some(v) = patch.kokoro_voice { cfg.kokoro_voice = v; }
    if let Some(v) = patch.tts_volume { cfg.tts_volume = v.clamp(0.1, 1.5); }
    if let Some(v) = patch.tts_speed { cfg.tts_speed = v.clamp(0.75, 1.4); }
    if let Some(v) = patch.trailing_silence_ms { cfg.trailing_silence_ms = v.clamp(150, 250); }
    if let Some(v) = patch.discussion_followup_sec { cfg.discussion_followup_sec = v; }
    if let Some(v) = patch.stt_vocabulary_hints { cfg.stt_vocabulary_hints = v; }
    if let Some(v) = patch.wake_word_enabled { cfg.wake_word_enabled = v; }
    if let Some(v) = patch.mic_muted {
        cfg.mic_muted = v;
        let _ = st.turns.set_mic_muted(v);
    }
    if let Some(v) = patch.wake_chime { cfg.wake_chime = v; }
    if let Some(v) = patch.wake_sensitivity { cfg.wake_sensitivity = v.clamp(0.15, 0.90); }
    if let Some(v) = patch.headset_barge_in {
        cfg.headset_barge_in = v;
        st.triggers.set_aec_proven(v);
    }
    if let Some(v) = patch.gemini_allow_calendar_email {
        cfg.gemini_allow_calendar_email = v;
    }
    if let Some(v) = patch.gemini_allow_web_github {
        cfg.gemini_allow_web_github = v;
    }

    let next_hk = HotkeyBindings {
        enabled: patch.hotkey_enabled.unwrap_or(cfg.hotkey_enabled),
        toggle: patch.toggle_shortcut.clone().unwrap_or_else(|| cfg.toggle_shortcut.clone()),
        voice: patch.voice_shortcut.clone().unwrap_or_else(|| cfg.voice_shortcut.clone()),
        kill: patch.kill_switch_shortcut.clone().unwrap_or_else(|| cfg.kill_switch_shortcut.clone()),
    };
    validate_hotkey_bindings(&next_hk)?;
    cfg.hotkey_enabled = next_hk.enabled;
    cfg.toggle_shortcut = next_hk.toggle.clone();
    cfg.voice_shortcut = next_hk.voice.clone();
    cfg.kill_switch_shortcut = next_hk.kill.clone();
    if let Some(hk) = st.hotkeys.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        hk.update_bindings(next_hk)?;
    }

    if let Some(v) = patch.stream_deck_enabled { cfg.stream_deck_enabled = v; }
    if let Some(v) = patch.stream_deck_port { cfg.stream_deck_port = v.max(1024); }
    if let Some(v) = patch.relaxed_tier1 { cfg.relaxed_tier1 = v; }
    if let Some(v) = patch.google_client_id_plain.filter(|s| !s.trim().is_empty()) {
        cfg.google_client_id_enc = Some(dpapi_encrypt(v.trim())?);
    }
    if let Some(v) = patch.google_client_secret_plain.filter(|s| !s.trim().is_empty()) {
        cfg.google_client_secret_enc = Some(dpapi_encrypt(v.trim())?);
    }
    if let Some(v) = patch.google_enable_calendar { cfg.google_enable_calendar = v; }
    if let Some(v) = patch.google_enable_tasks { cfg.google_enable_tasks = v; }
    if let Some(v) = patch.google_enable_gmail { cfg.google_enable_gmail = v; }
    if let Some(v) = patch.google_enable_contacts { cfg.google_enable_contacts = v; }
    if let Some(v) = patch.google_enable_drive { cfg.google_enable_drive = v; }
    if let Some(v) = patch.google_gemini_allow_gmail { cfg.google_gemini_allow_gmail = v; }
    if let Some(v) = patch.google_gemini_allow_drive { cfg.google_gemini_allow_drive = v; }
    if let Some(v) = patch.github_token_plain.filter(|s| !s.trim().is_empty()) {
        cfg.github_token_enc = Some(dpapi_encrypt(v.trim())?);
    }
    if let Some(v) = patch.release_webview_on_sleep { cfg.release_webview_on_sleep = v; }

    cfg.save()?;
    if cap_changed {
        st.capture
            .set_device_preferences(cfg.mic_device_name.clone(), cfg.prefer_non_headset_mic);
    }
    if cfg.stream_deck_enabled != prev_sd_enabled || cfg.stream_deck_port != prev_sd_port {
        if cfg.stream_deck_enabled {
            st.inner().start_bridge(cfg.stream_deck_port);
        } else {
            st.inner().stop_bridge();
        }
    }
    let view = SafeConfigView::from_config(cfg.clone());
    *st.config.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
    diag::info("Config", "Saved & reloaded settings live");
    Ok(view)
}

#[tauri::command]
fn google_import_credentials(
    json_text: String,
    st: tauri::State<'_, Arc<AppRuntime>>,
) -> Result<SafeConfigView, String> {
    let (cid, csec) = jarvis_v5::tools::google_oauth::parse_google_credentials_json(&json_text)?;
    let mut cfg = st.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    cfg.google_client_id_enc = Some(dpapi_encrypt(&cid)?);
    if !csec.is_empty() {
        cfg.google_client_secret_enc = Some(dpapi_encrypt(&csec)?);
    }
    cfg.save()?;
    let view = SafeConfigView::from_config(cfg.clone());
    *st.config.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
    diag::info("GoogleOAuth", "Imported Google Desktop credentials JSON (DPAPI encrypted)");
    Ok(view)
}

#[tauri::command]
async fn google_connect(st: tauri::State<'_, Arc<AppRuntime>>) -> Result<SafeConfigView, String> {
    let mut cfg = st.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let http = reqwest::Client::new();
    let cancel = CancellationToken::new();
    let email = jarvis_v5::tools::google_oauth::run_loopback_oauth_flow(&http, &mut cfg, &cancel).await?;
    let view = SafeConfigView::from_config(cfg.clone());
    *st.config.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
    diag::info("GoogleOAuth", format!("Connected Google Account: {email}"));
    Ok(view)
}

#[tauri::command]
fn google_disconnect(st: tauri::State<'_, Arc<AppRuntime>>) -> Result<SafeConfigView, String> {
    let mut cfg = st.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    jarvis_v5::tools::google_oauth::disconnect_google(&mut cfg)?;
    let view = SafeConfigView::from_config(cfg.clone());
    *st.config.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
    diag::info("GoogleOAuth", "Disconnected Google Account & purged DPAPI tokens");
    Ok(view)
}

#[tauri::command]
async fn list_tts_voices(
    force_refresh: Option<bool>,
    st: tauri::State<'_, Arc<AppRuntime>>,
) -> Result<Value, String> {
    let api_key = {
        let cfg = st.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.resolve_gemini_api_key()
    };
    let gemini_voices = st
        .orchestrator
        .gemini
        .list_voices(api_key.as_deref(), force_refresh.unwrap_or(false))
        .await;
    let kokoro_voices = json!([
        { "id": "bm_george", "displayName": "George (British)", "toneShort": "British male · dry, measured poise" },
        { "id": "bm_daniel", "displayName": "Daniel (British)", "toneShort": "British male · smooth, composed" },
        { "id": "bm_lewis", "displayName": "Lewis (British)", "toneShort": "British male · crisp, articulate" },
        { "id": "bf_emma", "displayName": "Emma (British)", "toneShort": "British female · warm, poised" },
        { "id": "bf_isabella", "displayName": "Isabella (British)", "toneShort": "British female · clear, brisk" },
        { "id": "am_adam", "displayName": "Adam (American)", "toneShort": "US male · deep, calm" },
        { "id": "af_heart", "displayName": "Heart (American)", "toneShort": "US female · warm, natural" }
    ]);
    Ok(json!({
        "gemini": gemini_voices,
        "kokoro": kokoro_voices,
    }))
}

#[tauri::command]
async fn preview_tts_voice(
    engine: String,
    voice_id: String,
    st: tauri::State<'_, Arc<AppRuntime>>,
) -> Result<String, String> {
    let (api_key, tts_model, vol, spd) = {
        let cfg = st.config.lock().unwrap_or_else(|e| e.into_inner());
        (
            cfg.resolve_gemini_api_key(),
            cfg.gemini_tts_model.clone(),
            cfg.tts_volume,
            cfg.tts_speed,
        )
    };
    st.orchestrator
        .tts
        .preview_voice(
            &engine,
            &voice_id,
            api_key.as_deref(),
            &tts_model,
            vol,
            spd,
        )
        .await
}

#[tauri::command]
fn list_audio_devices() -> Value {
    json!({
        "inputs": list_input_devices(),
        "outputs": list_output_devices(),
    })
}

#[tauri::command]
async fn run_mic_loopback_3s(st: tauri::State<'_, Arc<AppRuntime>>) -> Result<LoopbackTestResult, String> {
    let cap = st.capture.clone();
    tokio::task::spawn_blocking(move || cap.record_loopback_3s(&CancellationToken::new()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn set_wake_test_mode(enabled: bool, st: tauri::State<'_, Arc<AppRuntime>>) {
    st.wake_test_mode.store(enabled, Ordering::Release);
}

#[tauri::command]
fn suspend_hotkeys(suspend: bool, st: tauri::State<'_, Arc<AppRuntime>>) {
    if let Some(hk) = st.hotkeys.lock().expect("hk lock").as_ref() {
        if suspend {
            hk.suspend();
        } else {
            hk.resume();
        }
    }
}

#[tauri::command]
fn get_stream_deck_token(st: tauri::State<'_, Arc<AppRuntime>>) -> Option<String> {
    st.config.lock().expect("cfg").resolve_stream_deck_token()
}

#[tauri::command]
async fn test_stream_deck_bridge(st: tauri::State<'_, Arc<AppRuntime>>) -> Result<String, String> {
    let port = st.config.lock().expect("cfg").stream_deck_port;
    let tok = st
        .config
        .lock()
        .expect("cfg")
        .resolve_stream_deck_token()
        .unwrap_or_default();
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/test"))
        .header("X-Jarvis-Token", tok)
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .map_err(|e| format!("Bridge unreachable: {e}"))?;
    Ok(format!("Bridge HTTP {} on 127.0.0.1:{port}", resp.status()))
}

#[tauri::command]
async fn sleep_gpu_now(st: tauri::State<'_, Arc<AppRuntime>>) -> Result<(), String> {
    let model = st.config.lock().expect("cfg").ollama_model.clone();
    st.orchestrator.ollama.unload_gpu(&model).await
}

#[tauri::command]
fn get_memories(st: tauri::State<'_, Arc<AppRuntime>>) -> Vec<MemoryEntry> {
    st.orchestrator.tools.memory.list(100)
}

#[tauri::command]
fn list_memories_filtered(
    query: String,
    tier: Option<String>,
    st: tauri::State<'_, Arc<AppRuntime>>,
) -> Vec<MemoryEntry> {
    st.orchestrator
        .tools
        .memory
        .list_filtered(&query, tier.as_deref(), 150)
}

#[tauri::command]
fn update_memory(
    id: String,
    category: String,
    content: String,
    tier: String,
    st: tauri::State<'_, Arc<AppRuntime>>,
) -> Result<MemoryEntry, String> {
    st.orchestrator
        .tools
        .memory
        .update_memory(&id, &category, &content, &tier)
}

#[tauri::command]
fn export_memories_json(st: tauri::State<'_, Arc<AppRuntime>>) -> Result<String, String> {
    st.orchestrator.tools.memory.export_json()
}

#[tauri::command]
fn forget_memory(key_or_id: String, st: tauri::State<'_, Arc<AppRuntime>>) -> usize {
    st.orchestrator.tools.memory.forget(&key_or_id)
}

#[tauri::command]
fn get_audit_logs() -> Value {
    json!({
        "external": read_recent_external_audit(40),
        "tools": read_recent_audit(40),
    })
}

#[tauri::command]
fn restore_backup(backup_id: String) -> Result<String, String> {
    restore_backup_by_id(&backup_id)
}

#[tauri::command]
fn get_storage_usage() -> StorageBreakdown {
    measure_storage()
}

#[tauri::command]
fn clean_storage_now() -> CleanStorageResult {
    clean_storage()
}

#[tauri::command]
fn export_config_safe(st: tauri::State<'_, Arc<AppRuntime>>) -> Result<String, String> {
    let mut cfg = st.config.lock().expect("cfg").clone();
    cfg.api_key_enc = None;
    cfg.google_client_id_enc = None;
    cfg.google_client_secret_enc = None;
    cfg.github_token_enc = None;
    cfg.stream_deck_token_enc = None;
    serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_diagnostics_open(open: bool) {
    diag::set_console_open(open);
}

#[tauri::command]
fn get_diagnostics_snapshot() -> Vec<DiagEntry> {
    diag::snapshot()
}

#[tauri::command]
fn clear_diagnostics() {
    diag::clear();
}

#[tauri::command]
fn restart_app(st: tauri::State<'_, Arc<AppRuntime>>) {
    clean_restart(st.inner());
}

#[tauri::command]
fn quit_app(st: tauri::State<'_, Arc<AppRuntime>>) {
    shutdown_subsystems(st.inner(), "Quitting");
    st.app.exit(0);
}

fn spawn_wake_and_meter_watcher(rt: Arc<AppRuntime>) {
    let rx = rt.capture.subscribe();
    std::thread::Builder::new()
        .name("jarvis-wake-meter".into())
        .spawn(move || {
            let mut engine = match WakeWordEngine::load_default() {
                Ok(e) => Some(e),
                Err(err) => {
                    diag::warn("Wake", format!("WakeWordEngine unavailable: {err}"));
                    None
                }
            };
            let mut aec_vad = SileroVad::load_default().ok();
            let mut aec = Aec3Processor::new(240, 0.015);
            let mut aec_vad_buf = Vec::<f32>::with_capacity(SILERO_WINDOW_SAMPLES * 2);
            let mut acc = Vec::<f32>::with_capacity(WAKE_HOP_SAMPLES * 2);
            let mut last_meter = Instant::now();
            let mut was_blocked = false;
            let mut was_speaking = false;
            while let Ok(frame) = rx.recv() {
                if rt.wake_rearm_flag.swap(false, Ordering::AcqRel) {
                    if let Some(eng) = engine.as_mut() {
                        eng.rearm();
                    }
                    acc.clear();
                }
                let snap = rt.turns.snapshot();
                let test_mode = rt.wake_test_mode.load(Ordering::Acquire);
                let ui_active = snap.hud_visible || test_mode;
                if ui_active && last_meter.elapsed() >= Duration::from_millis(65) {
                    last_meter = Instant::now();
                    let _ = rt.app.emit("jarvis:mic-level", json!({ "dbfs": frame.dbfs }));
                }

                let (wake_enabled, wake_sens, barge_in_enabled, vad_thresh) = {
                    let cfg = rt.config.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        cfg.wake_word_enabled,
                        cfg.wake_sensitivity,
                        cfg.headset_barge_in,
                        cfg.vad_threshold,
                    )
                };

                // Acoustic Echo Cancellation (AEC3) barge-in path during Speaking (opt-in until verified)
                let is_speaking = snap.state == JarvisState::Speaking && rt.playback.is_playing();
                if barge_in_enabled && is_speaking && !test_mode {
                    if !was_speaking {
                        aec.reset();
                        aec_vad_buf.clear();
                        if let Some(v) = aec_vad.as_mut() {
                            v.reset();
                        }
                        was_speaking = true;
                    }
                    let far_end = rt.playback.drain_far_end_16k();
                    if !far_end.is_empty() {
                        aec.push_render_16k(&far_end);
                    }
                    let cleaned = aec.process_capture_16k(&frame.samples_16k);
                    aec_vad_buf.extend_from_slice(&cleaned);
                    while aec_vad_buf.len() >= SILERO_WINDOW_SAMPLES {
                        let win: Vec<f32> = aec_vad_buf.drain(..SILERO_WINDOW_SAMPLES).collect();
                        if let Some(v) = aec_vad.as_mut() {
                            if let Ok(prob) = v.process_frame(&win) {
                                if aec.check_sustained_barge_in(&win, prob, vad_thresh) {
                                    diag::info(
                                        "AEC-BargeIn",
                                        format!("Sustained speech detected during playback (prob={prob:.2}, erle={:.1}dB)", aec.metrics_erle_db()),
                                    );
                                    let _ = start_voice_turn(
                                        Arc::clone(&rt),
                                        TriggerSource::WakePhrase,
                                    );
                                    break;
                                }
                            }
                        }
                    }
                } else if was_speaking {
                    was_speaking = false;
                    let _ = rt.playback.drain_far_end_16k();
                    aec.reset();
                    aec_vad_buf.clear();
                }

                let allowed = test_mode
                    || (wake_enabled && rt.triggers.should_allow_voice_trigger(&rt.playback));

                if !allowed {
                    if !was_blocked {
                        was_blocked = true;
                        acc.clear();
                        if let Some(eng) = engine.as_mut() {
                            eng.rearm();
                        }
                    }
                    continue;
                }
                was_blocked = false;

                acc.extend_from_slice(&frame.samples_16k);
                while acc.len() >= WAKE_HOP_SAMPLES {
                    let hop: Vec<f32> = acc.drain(..WAKE_HOP_SAMPLES).collect();
                    if let Some(eng) = engine.as_mut() {
                        let now_ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis() as u64)
                            .unwrap_or(0);
                        match eng.process_hop(&hop, wake_sens, now_ms) {
                            Ok(Some(sample)) => {
                                if ui_active {
                                    let _ = rt
                                        .app
                                        .emit("jarvis:wake-score", json!({ "score": sample.score }));
                                }
                                if sample.detected && !test_mode {
                                    let _ = start_voice_turn(
                                        Arc::clone(&rt),
                                        TriggerSource::WakePhrase,
                                    );
                                }
                            }
                            Ok(None) => {}
                            Err(err) => {
                                diag::warn("Wake", format!("Wake inference error: {err}"));
                            }
                        }
                    }
                }
            }
        })
        .ok();
}

fn send_bridge_trigger_cli(cmd: &str) -> bool {
    use std::io::{Read, Write};
    let cfg = AppConfig::load_or_init();
    let Some(tok) = cfg.resolve_stream_deck_token() else {
        return false;
    };
    let path = match cmd.trim().to_ascii_lowercase().as_str() {
        "wake" => "/wake",
        "stop" => "/stop",
        "sleep" => "/sleep",
        "sleep-gpu" => "/sleep-gpu",
        "toggle" => "/toggle",
        "mute" => "/mute",
        "screen" => "/screen",
        "restart" => "/restart",
        _ => return false,
    };
    let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", cfg.stream_deck_port)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Jarvis-Token: {tok}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
        cfg.stream_deck_port
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 256];
    let n = stream.read(&mut buf).unwrap_or(0);
    let head = String::from_utf8_lossy(&buf[..n]);
    head.contains("200 OK")
}

fn main() {
    set_cwd_to_exe_dir();
    wait_for_parent_exit_if_relaunching();

    let args: Vec<String> = std::env::args().collect();
    if let Some(trig_cmd) = args
        .iter()
        .position(|a| a == "--trigger")
        .and_then(|i| args.get(i + 1))
    {
        if send_bridge_trigger_cli(trig_cmd) {
            return;
        }
        // If Jarvis isn't running yet and trigger is wake/toggle, continue launching; otherwise exit cleanly.
        let low = trig_cmd.trim().to_ascii_lowercase();
        if low != "wake" && low != "toggle" {
            return;
        }
    }
    let smoke_exit_ms = args
        .iter()
        .position(|a| a == "--smoke-exit-ms")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<u64>().ok());
    let start_minimized = args.iter().any(|a| a == "--minimized");
    let boot_retry = args.iter().any(|a| a == "--boot-retry");

    let mutex_name = if smoke_exit_ms.is_some() {
        format!("Local\\JarvisV5Smoke_{}", std::process::id())
    } else {
        "Local\\JarvisV5SingleInstanceMutex".to_string()
    };

    let mut _single_guard = SingleInstanceGuard::try_acquire(&mutex_name)
        .ok()
        .flatten();
    if _single_guard.is_none() && boot_retry {
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(250));
            _single_guard = SingleInstanceGuard::try_acquire(&mutex_name)
                .ok()
                .flatten();
            if _single_guard.is_some() {
                break;
            }
        }
    }
    if _single_guard.is_none() {
        let _ = send_bridge_trigger_cli("toggle");
        return;
    }

    let tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    let cfg = AppConfig::load_or_init();
    let initial_hidden = smoke_exit_ms.is_none() && (start_minimized || cfg.start_minimized);
    let turns = TurnEngine::new(initial_hidden, cfg.mic_muted);
    let triggers = TriggerManager::new(turns.clone(), 250, cfg.headset_barge_in);
    let capture = SharedCaptureHub::start(cfg.mic_device_name.clone(), cfg.prefer_non_headset_mic);
    let playback = AudioPlayback::start(cfg.speaker_device_name.clone());
    let http = reqwest::Client::builder()
        .pool_max_idle_per_host(4)
        .connect_timeout(Duration::from_secs(4))
        .build()
        .expect("http client");
    let gemini = GeminiClient::new(http.clone());
    let ollama = OllamaClient::new(http.clone(), &cfg.ollama_base_url);
    let kokoro = KokoroTtsEngine::new();
    let tts = TtsCoordinator::new(gemini.clone(), kokoro.clone(), playback.clone());
    tts.attach_capture(capture.clone());
    let rt_slot: Arc<Mutex<Option<Arc<AppRuntime>>>> = Arc::new(Mutex::new(None));
    let mut tools = ToolRegistry::open_default(http).expect("ToolRegistry init");
    let rt_slot_gpu = Arc::clone(&rt_slot);
    tools.on_release_gpu = Some(Arc::new(move || {
        if let Some(rt) = rt_slot_gpu.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            let model = rt
                .config
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .ollama_model
                .clone();
            let ollama = rt.orchestrator.ollama.clone();
            rt.async_rt.spawn(async move {
                let _ = ollama.unload_gpu(&model).await;
            });
        }
    }));
    let rt_slot_restart = Arc::clone(&rt_slot);
    tools.on_restart_jarvis = Some(Arc::new(move || {
        if let Some(rt) = rt_slot_restart
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(120));
                clean_restart(&rt);
            });
        }
    }));
    let rt_slot_settings = Arc::clone(&rt_slot);
    tools.on_update_settings = Some(Arc::new(move |args: &Value| {
        let Some(rt) = rt_slot_settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return Err("AppRuntime not initialized".into());
        };
        let mut cfg = rt.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let changed = jarvis_v5::tools::windows_ctrl::apply_safe_ux_settings(&mut cfg, args)?;
        cfg.save()?;
        let view = SafeConfigView::from_config(cfg.clone());
        *rt.config.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
        let _ = rt.app.emit("jarvis:config-updated", &view);
        diag::info("Config", format!("Voice-updated settings: {:?}", changed));
        Ok(json!({ "ok": true, "updated": changed, "persisted": true }))
    }));
    let orchestrator = AgentOrchestrator::new(gemini, ollama, tools, tts);
    let rt_slot_setup = Arc::clone(&rt_slot);
    let tokio_handle = tokio_rt.handle().clone();

    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            ask_prompt,
            stop_turn,
            toggle_mic_mute,
            clear_chat_history,
            start_voice_command,
            mark_ui_ready,
            hide_to_sleep,
            resolve_confirmation,
            save_config,
            list_tts_voices,
            preview_tts_voice,
            list_audio_devices,
            run_mic_loopback_3s,
            set_wake_test_mode,
            suspend_hotkeys,
            get_stream_deck_token,
            test_stream_deck_bridge,
            sleep_gpu_now,
            get_memories,
            list_memories_filtered,
            update_memory,
            export_memories_json,
            forget_memory,
            google_import_credentials,
            google_connect,
            google_disconnect,
            get_audit_logs,
            restore_backup,
            get_storage_usage,
            clean_storage_now,
            export_config_safe,
            set_diagnostics_open,
            get_diagnostics_snapshot,
            clear_diagnostics,
            restart_app,
            quit_app,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let runtime = Arc::new(AppRuntime {
                app: handle.clone(),
                async_rt: tokio_handle.clone(),
                config: Mutex::new(cfg.clone()),
                turns,
                triggers,
                capture,
                playback,
                whisper: WhisperServerManager::new(),
                kokoro,
                orchestrator,
                hotkeys: Mutex::new(None),
                bridge_shutdown: Mutex::new(None),
                gpu_sleep_task: Mutex::new(None),
                wake_rearm_flag: AtomicBool::new(false),
                wake_test_mode: AtomicBool::new(false),
                ui_ready: AtomicBool::new(false),
                active_turn: Mutex::new(None),
                last_turn_reply: Mutex::new(None),
            });
            *rt_slot_setup.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&runtime));
            app.manage(Arc::clone(&runtime));

            let app_diag = handle.clone();
            diag::set_sink(move |entry| {
                let _ = app_diag.emit("jarvis:diag", entry);
            });
            diag::info("System", format!("J.A.R.V.I.S. v5 ready (PID {})", std::process::id()));

            // Central monotonic state broadcaster (derives HUD + tray on every TurnEngine change)
            let mut state_rx = runtime.turns.subscribe();
            let rt_state = Arc::clone(&runtime);
            runtime.async_rt.spawn(async move {
                loop {
                    match state_rx.recv().await {
                        Ok(snap) => emit_state_snapshot(&rt_state.app, &snap),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let snap = rt_state.turns.snapshot();
                            emit_state_snapshot(&rt_state.app, &snap);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            // 1 s due-timer ticker
            let rt_timers = Arc::clone(&runtime);
            runtime.async_rt.spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(1));
                loop {
                    interval.tick().await;
                    let due = rt_timers.orchestrator.tools.timers.take_due();
                    for t in due {
                        diag::info("Timer", format!("Timer fired: {} ({})", t.label, t.id));
                        let _ = rt_timers.app.emit(
                            "jarvis:timer-fired",
                            json!({ "id": t.id, "label": t.label }),
                        );
                        let snap = rt_timers.turns.snapshot();
                        if snap.hud_visible && snap.state == JarvisState::Idle {
                            rt_timers.playback.play_wake_chime();
                        }
                    }
                }
            });

            // Pre-warm hidden WebView window unless release_webview_on_sleep & starting hidden
            if !(initial_hidden && cfg.release_webview_on_sleep) {
                if let Ok(win) = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                    .title("J.A.R.V.I.S. v5")
                    .inner_size(HUD_WIDTH_PX, HUD_HEIGHT_PX)
                    .resizable(true)
                    .decorations(false)
                    .transparent(true)
                    .shadow(false)
                    .always_on_top(true)
                    .skip_taskbar(true)
                    .visible(!initial_hidden)
                    .build()
                {
                    if let Ok(hwnd) = win.hwnd() {
                        disable_dwm_corner_rounding(hwnd.0 as isize);
                    }
                    position_top_center(&win, HUD_WIDTH_PX);
                    attach_close_to_sleep(&win, Arc::clone(&runtime));
                }
            }

            if smoke_exit_ms.is_none() {
                let i_wake = MenuItem::with_id(app, "wake", "Show / Toggle HUD", true, None::<&str>)?;
                let i_voice = MenuItem::with_id(app, "voice", "Voice Command", true, None::<&str>)?;
                let i_stop = MenuItem::with_id(app, "stop", "Stop", true, None::<&str>)?;
                let i_sleep = MenuItem::with_id(app, "sleep", "Sleep Mode (Hide HUD)", true, None::<&str>)?;
                let i_gpu = MenuItem::with_id(app, "sleep_gpu", "Unload GPU VRAM", true, None::<&str>)?;
                let i_mute = MenuItem::with_id(app, "mute", "Mute / Unmute Mic", true, None::<&str>)?;
                let i_restart = MenuItem::with_id(app, "restart", "Restart J.A.R.V.I.S.", true, None::<&str>)?;
                let i_quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
                let menu = Menu::with_items(app, &[&i_wake, &i_voice, &i_stop, &i_sleep, &i_gpu, &i_mute, &i_restart, &i_quit])?;

                let snap_init = runtime.turns.snapshot();
                let der = snap_init.ui_derived();
                let rt_tray = Arc::clone(&runtime);
                let rt_click = Arc::clone(&runtime);
                let _tray = TrayIconBuilder::with_id("jarvis-tray")
                    .icon(make_tray_icon(32, hex_to_rgb(der.orb_color)))
                    .tooltip(der.tray_tooltip)
                    .menu(&menu)
                    .on_menu_event(move |_app, ev| match ev.id.as_ref() {
                        "wake" => toggle_hud(&rt_tray),
                        "voice" => {
                            let _ = start_voice_turn(Arc::clone(&rt_tray), TriggerSource::Ui);
                        }
                        "stop" => stop_active_turn(&rt_tray, "Tray Stop"),
                        "sleep" => enter_sleep_mode(&rt_tray, "Tray Sleep"),
                        "sleep_gpu" => {
                            let model = rt_tray
                                .config
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .ollama_model
                                .clone();
                            let ollama = rt_tray.orchestrator.ollama.clone();
                            rt_tray.async_rt.spawn(async move {
                                let _ = ollama.unload_gpu(&model).await;
                            });
                        }
                        "mute" => {
                            let muted = {
                                let mut c = rt_tray.config.lock().unwrap_or_else(|e| e.into_inner());
                                c.mic_muted = !c.mic_muted;
                                let _ = c.save();
                                c.mic_muted
                            };
                            let _ = rt_tray.turns.set_mic_muted(muted);
                        }
                        "restart" => clean_restart(&rt_tray),
                        "quit" => {
                            shutdown_subsystems(&rt_tray, "Tray Quit");
                            rt_tray.app.exit(0);
                        }
                        _ => {}
                    })
                    .on_tray_icon_event(move |_tray, ev| {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = ev
                        {
                            toggle_hud(&rt_click);
                        }
                    })
                    .build(app)?;

                spawn_wake_and_meter_watcher(Arc::clone(&runtime));

                let rt_hk = Arc::clone(&runtime);
                let hk_mgr = GlobalHotkeyManager::start(
                    HotkeyBindings {
                        enabled: cfg.hotkey_enabled,
                        toggle: cfg.toggle_shortcut.clone(),
                        voice: cfg.voice_shortcut.clone(),
                        kill: cfg.kill_switch_shortcut.clone(),
                    },
                    move |act| match act {
                        HotkeyAction::ToggleHud => toggle_hud(&rt_hk),
                        HotkeyAction::VoiceCommand => {
                            let _ = start_voice_turn(Arc::clone(&rt_hk), TriggerSource::Hotkey);
                        }
                        HotkeyAction::KillSwitch => stop_active_turn(&rt_hk, "Kill Switch"),
                    },
                );
                *runtime.hotkeys.lock().unwrap_or_else(|e| e.into_inner()) = Some(hk_mgr);

                if cfg.stream_deck_enabled {
                    runtime.start_bridge(cfg.stream_deck_port);
                }
            }

            if let Some(ms) = smoke_exit_ms {
                let st_exit = Arc::clone(&runtime);
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(ms));
                    shutdown_subsystems(&st_exit, "Smoke exit");
                    st_exit.app.exit(0);
                });
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("tauri build failed")
        .run(|_app, event| {
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                if code.is_none() {
                    api.prevent_exit();
                }
            }
        });
}
