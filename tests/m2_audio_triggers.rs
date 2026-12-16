use jarvis_v5::audio::playback::{condition_tts_pcm, AudioPlayback};
use jarvis_v5::audio::resample::{peak_and_nan_check, PreRollRingBuffer};
use jarvis_v5::audio::wake::{WakeWordEngine, WAKE_HOP_SAMPLES};
use jarvis_v5::triggers::bridge::{start_bridge_server, BridgeCommand, BridgeHandler};
use jarvis_v5::triggers::hotkeys::{parse_hotkey_spec, validate_hotkey_bindings, HotkeyBindings};
use jarvis_v5::triggers::{TriggerDecision, TriggerManager};
use jarvis_v5::tts::{sanitize_text_for_speech, SpeechChunker};
use jarvis_v5::turn::{JarvisState, TriggerSource, TurnEngine};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[test]
fn m2_01_preroll_ring_and_10_wake_rearm_cycles() {
    let mut ring = PreRollRingBuffer::new(8000);
    let tone: Vec<f32> = (0..12000).map(|i| (i as f32 * 0.01).sin() * 0.25).collect();
    ring.push_slice(&tone);
    assert_eq!(ring.len(), 8000, "Pre-roll ring must clamp to 500ms @ 16kHz (8000 samples)");
    let snap = ring.snapshot();
    assert!((snap[0] - tone[4000]).abs() < 1e-6);

    let mut wake = WakeWordEngine::load_default().expect("load wake engine");
    let quiet = vec![0.0005f32; WAKE_HOP_SAMPLES];
    let turns = TurnEngine::new(false, false);
    let triggers = TriggerManager::new(turns.clone(), 0, false);

    // 10 consecutive trigger -> working -> finish/stop -> wake re-arm cycles
    for cycle in 1..=10u64 {
        let dec = triggers.fire_voice_trigger(
            if cycle % 2 == 0 {
                TriggerSource::Hotkey
            } else {
                TriggerSource::WakePhrase
            },
            format!("Cycle {cycle}"),
            None,
        );
        let TriggerDecision::Accepted { turn_id, .. } = dec else {
            panic!("Cycle {cycle} must be accepted cleanly after re-arm");
        };
        assert!(!turns.should_listen_for_wake(), "Wake must be disarmed mid-turn");

        // Feed wake hop cleanly & rearm after Stop or finish
        let _ = wake.process_hop(&quiet, 0.50, cycle * 100);
        if cycle % 3 == 0 {
            turns.cancel_turn(JarvisState::Idle, "Stop");
        } else {
            turns.transition_if_current(turn_id, JarvisState::Speaking, "Speak");
            turns.finish_turn(turn_id, "Done");
        }
        wake.rearm();
        assert!(turns.should_listen_for_wake(), "Wake must re-arm on cycle {cycle}");
    }
}

#[test]
fn m2_02_debounce_across_all_three_triggers_and_playback_bargein_guard() {
    let turns = TurnEngine::new(false, false);
    let playback = AudioPlayback::start(String::new());
    let triggers = TriggerManager::new(turns.clone(), 400, false);

    // Trigger 1 accepted
    let d1 = triggers.fire_voice_trigger(TriggerSource::Hotkey, "Hotkey", Some(&playback));
    assert!(matches!(d1, TriggerDecision::Accepted { .. }));

    // Rapid follow-on StreamDeck trigger within 400ms MUST debounce cleanly
    let d2 = triggers.fire_voice_trigger(TriggerSource::StreamDeck, "SD", Some(&playback));
    assert_eq!(d2, TriggerDecision::Debounced);

    // Finish turn and check wake blocked during playback when AEC is NOT proven
    turns.finish_turn(1, "Done");
    let gen = playback.current_generation();
    playback.enqueue_pcm(gen, vec![0.1f32; 12_000], 24_000, 0.2, 150);
    std::thread::sleep(Duration::from_millis(30));
    let blocked = triggers.fire_voice_trigger(TriggerSource::WakePhrase, "Echo", Some(&playback));
    assert_eq!(blocked, TriggerDecision::BlockedDuringPlayback);

    triggers.fire_stop(&playback, "Stop");
}

#[test]
fn m2_03_speech_chunker_sanitizer_and_audio_conditioning() {
    let dirty = "<|channel>thought internal plan<channel|><think>hidden</think>Hello *sir*!<br/> Here is code: ```rust\nfn x(){}\n``` All <custom> systems clear.";
    let clean = sanitize_text_for_speech(dirty);
    assert!(!clean.contains("thought") && !clean.contains("hidden") && !clean.contains('<') && !clean.contains('*'));
    assert!(clean.contains("Hello sir!"));
    assert!(clean.contains("code snippet"));

    // First sentence emitted immediately; subsequent sentences batched into larger chunk (~180..340 chars)
    let mut chunker = SpeechChunker::new();
    let first = chunker.push("First sentence ready now! ");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0], "First sentence ready now!");

    let small_next = chunker.push("Second short sentence. ");
    assert!(small_next.is_empty(), "Second short sentence should batch instead of hammering API");

    let batched = chunker.push(
        "Here is a sufficiently detailed third sentence with additional diagnostic telemetry phrasing extending our multi-sentence synthesis batch cleanly past one hundred and eighty characters for rate-limit efficiency. ",
    );
    assert_eq!(batched.len(), 1);
    assert!(batched[0].len() >= 180);
    assert!(chunker.finish().is_none());

    // Conditioning: zero NaNs, no clipping, preserves trailing silence pad
    let mut loud = vec![1.4f32; 4800];
    for (i, s) in loud.iter_mut().enumerate() {
        if i % 2 == 0 {
            *s = -1.4;
        }
    }
    let out = condition_tts_pcm(&loud, 24_000, 1.0, 200, true);
    let (peak, nans) = peak_and_nan_check(&out);
    assert_eq!(nans, 0);
    assert!(peak < 0.99);
    // Last 200ms = 4800 zero samples
    assert!(out[out.len() - 4000..].iter().all(|&x| x == 0.0));
}

#[test]
fn m2_04_hotkey_validation_rejects_bare_keys_and_duplicates() {
    assert!(parse_hotkey_spec("Space").is_err(), "Bare key must fail");
    assert!(parse_hotkey_spec("K").is_err(), "Bare letter must fail");
    assert!(parse_hotkey_spec("Ctrl+Alt+Delete").is_err(), "OS reserved must fail");
    assert!(parse_hotkey_spec("Ctrl+Shift+Space").is_ok());

    let dup = HotkeyBindings {
        enabled: true,
        toggle: "Alt+Space".into(),
        voice: "Alt + Space".into(),
        kill: "Control+Alt+K".into(),
    };
    assert!(validate_hotkey_bindings(&dup).is_err(), "Duplicate bindings must fail");

    let ok = HotkeyBindings {
        enabled: true,
        toggle: "Alt+Space".into(),
        voice: "Control+Shift+Space".into(),
        kill: "".into(), // Clear slot allowed
    };
    assert!(validate_hotkey_bindings(&ok).is_ok());
}

struct MockBridge {
    commands: Mutex<Vec<String>>,
}
impl BridgeHandler for MockBridge {
    fn state_label(&self) -> String {
        "Idle".into()
    }
    fn hud_visible(&self) -> bool {
        true
    }
    fn auth_token(&self) -> Option<String> {
        Some("secret-test-token-42".into())
    }
    fn handle_command(&self, cmd: BridgeCommand) {
        self.commands.lock().unwrap().push(format!("{cmd:?}"));
    }
}

async fn raw_http(port: u16, req: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf).await;
    String::from_utf8_lossy(&buf).to_string()
}

#[tokio::test]
async fn m2_05_stream_deck_token_auth_and_routes() {
    let mock = Arc::new(MockBridge {
        commands: Mutex::new(Vec::new()),
    });
    let port = start_bridge_server(0, mock.clone()).await.expect("bind ephemeral port");

    // 1. /health works without token and returns minimal fields
    let h = raw_http(port, "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").await;
    assert!(h.starts_with("HTTP/1.1 200 OK"));
    assert!(!h.contains("Access-Control-Allow-Origin: *"));

    // 2. Unauthenticated /wake MUST return 401
    let unauth = raw_http(port, "POST /wake HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n").await;
    assert!(unauth.starts_with("HTTP/1.1 401 Unauthorized"));

    // 3. Wrong token MUST return 401
    let bad = raw_http(
        port,
        "POST /stop HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Jarvis-Token: wrong\r\nContent-Length: 0\r\n\r\n",
    )
    .await;
    assert!(bad.starts_with("HTTP/1.1 401 Unauthorized"));

    // 4. Valid Bearer / X-Jarvis-Token executes cleanly
    let body = json!({ "mode": "voice" }).to_string();
    let ok_wake = raw_http(
        port,
        &format!(
            "POST /wake HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret-test-token-42\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        ),
    )
    .await;
    assert!(ok_wake.starts_with("HTTP/1.1 200 OK"));

    let ok_stop = raw_http(
        port,
        "POST /stop HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Jarvis-Token: secret-test-token-42\r\nContent-Length: 0\r\n\r\n",
    )
    .await;
    assert!(ok_stop.starts_with("HTTP/1.1 200 OK"));
    assert_eq!(mock.commands.lock().unwrap().len(), 2);
}
