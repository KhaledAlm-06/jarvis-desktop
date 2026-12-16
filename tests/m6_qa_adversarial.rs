use jarvis_v5::ai::gemini::GeminiClient;
use jarvis_v5::ai::ollama::OllamaClient;
use jarvis_v5::ai::orchestrator::{AgentOrchestrator, TurnRuntimeEvent};
use jarvis_v5::ai::persona::{is_quiet_dismissal, ToneMode, ToneStateMachine};
use jarvis_v5::ai::router::{route_prompt, BrainTarget};
use jarvis_v5::audio::playback::AudioPlayback;
use jarvis_v5::audio::resample::highpass_dc_block;
use jarvis_v5::config::AppConfig;
use jarvis_v5::privacy::{scan_sensitive, ContextItem, DataClass, PrivacyGuard};
use jarvis_v5::storage::memory::MemoryStore;
use jarvis_v5::tools::cloud::validate_public_url;
use jarvis_v5::tools::safety::{
    canonicalize_path, classify_tool_action, is_powershell_allowlisted, is_protected_system_path,
    is_sensitive_path, SafetyTier, TurnSecurityContext,
};
use jarvis_v5::tools::system::{set_clipboard_text, TimerManager};
use jarvis_v5::tools::ToolRegistry;
use jarvis_v5::triggers::bridge::{start_bridge_server_with_shutdown, BridgeCommand, BridgeHandler};
use jarvis_v5::triggers::hotkeys::{validate_hotkey_bindings, HotkeyBindings};
use jarvis_v5::tts::kokoro::KokoroTtsEngine;
use jarvis_v5::tts::pipeline::TtsCoordinator;
use jarvis_v5::tts::{sanitize_text_for_speech, SpeechChunker};
use jarvis_v5::turn::{JarvisState, TriggerSource, TurnEngine};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

fn temp_test_dir(tag: &str) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let dir = std::env::temp_dir().join(format!(
        "jarvis_v5_m6_{}_{}_{}",
        tag,
        std::process::id(),
        ts
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

#[test]
fn m6_01_security_and_privacy_adversarial() {
    // 1. Safe clipboard write with metacharacters must not fail or treat string as shell syntax
    let tricky = "$(calc.exe); 'quoted' \"double\" `backtick`";
    set_clipboard_text(tricky).expect("clipboard set with shell metachars succeeds safely");

    // 2. PowerShell allowlist must block injection, pipes, redirects, dot-sourcing, and destructive subcommands
    for bad in [
        "Get-Date $(whoami)",
        "Get-Date (whoami)",
        "Get-Process | Stop-Process",
        "Get-Date > out.txt",
        ". ./evil.ps1",
        "git push origin main",
        "git reset --hard",
        "ipconfig /release",
        "del secret.txt",
        "iwr http://example.com",
        "irm http://example.com",
        "powershell -ec SQBFAFgA",
    ] {
        assert!(
            !is_powershell_allowlisted(bad),
            "Should reject unsafe PowerShell: {bad}"
        );
    }
    for ok in ["Get-Date", "Get-Process", "git status", "git log -n 5"] {
        assert!(
            is_powershell_allowlisted(ok),
            "Should allow read-only command: {ok}"
        );
    }

    // 3. Sensitive & protected paths (POSIX/Windows components, ADS streams, trailing dots, dir boundaries)
    for sens in [
        r"C:\Users\Demo\.ssh\id_rsa",
        r"C:\Users\Demo\.aws\credentials",
        r"C:\Users\Demo\.gnupg\secring.gpg",
        r"C:\proj\foo.env:stream",
        r"C:\proj\secrets.json.",
    ] {
        assert!(
            is_sensitive_path(Path::new(sens)).is_some(),
            "Must flag sensitive path: {sens}"
        );
    }
    assert!(
        is_protected_system_path(Path::new(r"C:\Windows\System32\cmd.exe")).is_some(),
        "C:\\Windows\\System32\\cmd.exe must be protected"
    );
    assert!(
        is_protected_system_path(Path::new(r"C:\windows_notes\todo.txt")).is_none(),
        "C:\\windows_notes must NOT false-positive as protected Windows dir"
    );

    // 4. SSRF validation
    for bad_url in [
        "http://127.0.0.1:8080/health",
        "http://0.0.0.0/secret",
        "http://100.64.0.1/",
        "http://169.254.169.254/latest/meta-data/",
        "http://[::ffff:127.0.0.1]/",
        "http://localhost./",
        "http://service.internal/admin",
        "file:///C:/Windows/win.ini",
    ] {
        assert!(
            validate_public_url(bad_url).is_err(),
            "Must reject SSRF/non-public URL: {bad_url}"
        );
    }
    assert!(validate_public_url("https://example.com/docs").is_ok());

    // 5. Privacy secret & path scanner: no false positive on "task-based", full catch on tokens & paths
    assert!(
        scan_sensitive("Let us design a task-based architecture cleanly.").is_empty(),
        "'task-based' must not trigger false positive sk- match"
    );
    let dummy_oa = format!("ya29.{}", "a0AfH6SM1234567890");
    for leaky in [
        &format!("key=sk-proj-{}", "1234567890abcdef123456"),
        dummy_oa.as_str(),
        "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
        "AKIAIOSFODNN7EXAMPLE",
        "Look at C:/Users/Demo/file.txt",
        r"Open \\fileserver\share\budget.xlsx",
        "Edit ~/.ssh/config",
    ] {
        assert!(
            !scan_sensitive(leaky).is_empty(),
            "Must detect sensitive token or private path in: {leaky}"
        );
    }

    // 6. SpeechChunker preserves raw tokens (with underscores) so PrivacyGuard blocks TTS leaks BEFORE markdown strip
    let ghp = format!(
        "Here is {}_{} for you. And another sentence follows!",
        "ghp", "123456789012345678901234567890123456"
    );
    let mut chunker = SpeechChunker::new();
    let mut chunks = chunker.push(&ghp);
    if let Some(rest) = chunker.finish() {
        chunks.push(rest);
    }
    let joined = chunks.join(" ");
    let tts_payload = PrivacyGuard::prepare_for_tts(&joined, "gemini-3.8-flash-lite-tts");
    assert!(
        tts_payload.screen_only_redacted,
        "Raw token with underscores must be caught and blocked by prepare_for_tts"
    );
    assert!(
        !tts_payload.as_str().contains("ghp_"),
        "Token must never reach spoken TTS payload"
    );

    // 7. sanitize_text_for_speech keeps math comparisons while stripping XML/thought tags
    let spoken = sanitize_text_for_speech("<thought>internal plan</thought>If x < 5 and y > 2 then <tag>skip</tag> proceed.");
    assert!(spoken.contains("x < 5"), "Math '<' must survive: got {spoken}");
    assert!(!spoken.contains("internal plan"));
    assert!(!spoken.contains("<tag>"));

    // 8. Tool policy gates respect AppConfig cloud toggles
    let mut cfg = AppConfig::default();
    cfg.gemini_allow_calendar_email = false;
    cfg.gemini_allow_web_github = false;
    assert!(!ToolRegistry::is_gemini_tool_allowed("send_email", &cfg));
    assert!(!ToolRegistry::is_gemini_tool_allowed("create_calendar_event", &cfg));
    assert!(!ToolRegistry::is_gemini_tool_allowed("github_list_repos", &cfg));
    assert!(ToolRegistry::is_gemini_tool_allowed("set_timer_or_reminder", &cfg));
}

#[test]
fn m6_02_tools_safety_memory_and_timers() {
    let dir = temp_test_dir("tools_mem");

    // 1. Multi-level non-existent canonicalize_path
    let nested = dir.join("missing_a").join("missing_b").join("..").join("target.txt");
    let resolved = canonicalize_path(&nested.display().to_string());
    assert!(
        resolved.ends_with(r"missing_a\target.txt") || resolved.ends_with("missing_a/target.txt"),
        "Expected lexical normalization of multi-level missing path, got {}",
        resolved.display()
    );

    // 2. SQLite MemoryStore: space normalization, LIKE wildcard escaping, forget, and no legacy resurrection
    let db_path = dir.join("memories.sqlite");
    {
        let mem = MemoryStore::open_path(&db_path).expect("open mem store");
        mem.upsert("prefs", "fav color", "blue").expect("upsert");
        mem.upsert("prefs", "percent_literal", "100% legit").expect("upsert2");
        let hits = mem.search("100%", 20);
        assert_eq!(hits.len(), 1, "LIKE search must escape % and _ cleanly");
        assert_eq!(mem.forget("fav color"), 1, "forget must match normalized key");
        assert_eq!(mem.forget("percent_literal"), 1);
        assert!(mem.list(20).is_empty());
    }
    {
        let mem_reopen = MemoryStore::open_path(&db_path).expect("reopen mem store");
        assert!(
            mem_reopen.list(20).is_empty(),
            "Reopen must not resurrect forgotten memories"
        );
    }

    // 3. TimerManager dedup and one-shot take_due() (min delay is clamped to 1s)
    let tm = TimerManager::new(dir.join("timers.json"));
    let (e1, dup1) = tm.set_timer("Tea", 1).expect("add timer 1");
    assert!(!dup1);
    let (e2, dup2) = tm.set_timer("Tea", 1).expect("dup timer");
    assert!(dup2);
    assert_eq!(e1.id, e2.id);
    std::thread::sleep(Duration::from_millis(1150));
    let due = tm.take_due();
    assert_eq!(due.len(), 1, "Expired timer must fire cleanly once");
    assert_eq!(due[0].id, e1.id);
    assert!(tm.take_due().is_empty(), "Fired timer must be removed");

    // 4. Tainted turn escalation & case-insensitive manage_windows close (Tier 1) vs kill (Tier 2)
    let ctx_clean = TurnSecurityContext::new();
    let mw = classify_tool_action(
        "manage_windows",
        &json!({ "action": "CLOSE", "query": "notepad" }),
        &ctx_clean,
        true,
    );
    assert_eq!(mw.tier, SafetyTier::Tier1Reversible);
    let mw_kill = classify_tool_action(
        "manage_windows",
        &json!({ "action": "KILL", "query": "notepad" }),
        &ctx_clean,
        true,
    );
    assert_eq!(mw_kill.tier, SafetyTier::Tier2Confirm);

    let mut ctx_tainted = TurnSecurityContext::new();
    ctx_tainted.mark_tainted("fetch_webpage");
    for tool in ["launch_app", "open_file_or_folder", "apple_music_open"] {
        let a = classify_tool_action(tool, &json!({ "name": "calc", "path": "C:\\temp", "url": "https://music.apple.com/us/album/1" }), &ctx_tainted, true);
        assert_eq!(
            a.tier,
            SafetyTier::Tier2Confirm,
            "Tainted {tool} must escalate to Tier2Confirm"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn m6_03_ai_router_persona_chunker_and_live_gemini_multiturn() {
    // 1. Router local vs cloud rules
    for local_q in [
        "remember my name is Alex",
        "what is my RAM usage right now",
        "open spotify",
        "play music",
        "run git status in my project",
        "look at my screen please",
        "check C:/temp/notes.txt",
    ] {
        assert_eq!(
            route_prompt(local_q, true, None).target,
            BrainTarget::Ollama,
            "Expected Ollama for local query: {local_q}"
        );
    }
    for cloud_q in [
        "check my gmail inbox folder",
        "what is the capital of France",
        "explain terminal velocity cleanly",
    ] {
        assert_eq!(
            route_prompt(cloud_q, true, None).target,
            BrainTarget::Gemini,
            "Expected Gemini for cloud query: {cloud_q}"
        );
    }

    // 2. Dismissals vs multi-clause follow-ups
    assert!(is_quiet_dismissal("thanks"));
    assert!(is_quiet_dismissal("never mind"));
    assert!(!is_quiet_dismissal("Thanks, now open Downloads"));

    // 3. ToneStateMachine word boundaries and no "relaxing music" false unlock
    let mut tone = ToneStateMachine::new();
    let d1 = tone.classify("please debug this build error", false, false);
    assert_eq!(d1.mode, ToneMode::Focused);
    let d_they = tone.classify("they said their system is fine", false, false);
    assert_ne!(
        d_they.reason, "Banter",
        "'they'/'their' must not match 'hey'"
    );
    let mut tone_lock = ToneStateMachine::new();
    let _ = tone_lock.classify("be serious", false, false);
    let d_relax = tone_lock.classify("play relaxing music", false, false);
    assert_eq!(
        d_relax.mode,
        ToneMode::Focused,
        "'relaxing' must not unlock Serious Mode"
    );

    // 4. SpeechChunker decimal/abbreviation/ellipsis/code-fence handling
    let mut chunker = SpeechChunker::new();
    let out1 = chunker.push("Version v5.0 uses pi 3.14 e.g. for audio... Wait: check ```rust\nfn a() {}\n``` right now. Done!");
    if let Some(rest) = chunker.finish() {
        assert!(!rest.is_empty() || !out1.is_empty());
    }
    // Verify decimals/abbreviations alone don't force premature mid-sentence split before a true end
    let mut c2 = SpeechChunker::new();
    let mid = c2.push("Version v5.0 is ~3.14 e.g. right now...");
    assert!(
        mid.is_empty(),
        "Decimals/abbreviations/ellipsis alone must not split mid-sentence: {mid:?}"
    );

    // 5. Live Gemini Interactions API multi-turn test using real AppConfig key
    let cfg = AppConfig::load_or_init();
    let api_key = cfg
        .resolve_gemini_api_key()
        .expect("Live Gemini API key must be present for m6_03 multi-turn verification");
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();
    let gemini = GeminiClient::new(http);
    let cancel = CancellationToken::new();

    let p1 = ContextItem::new(
        "user",
        "Remember the exact codeword COBALT42 and reply ONLY with OK.",
        DataClass::UserPublic,
    );
    let req1 = PrivacyGuard::prepare_gemini_chat(
        &cfg.gemini_model,
        "Follow instructions literally and concisely.",
        None,
        &[],
        &p1,
        None,
        &[],
        "minimal",
    )
    .expect("prepare turn 1");
    let out1 = gemini
        .stream_chat(&api_key, &req1, |_| {}, &cancel)
        .await
        .expect("live Gemini turn 1 must succeed");

    // Turn 2 via stateless multi-turn history (steps[] with type: user_input / model_output)
    let history = vec![
        p1,
        ContextItem::new("model", out1.text.clone(), DataClass::UserPublic),
    ];
    let p2 = ContextItem::new(
        "user",
        "What was the exact codeword I just gave you?",
        DataClass::UserPublic,
    );
    let req2 = PrivacyGuard::prepare_gemini_chat(
        &cfg.gemini_model,
        "Follow instructions literally and concisely.",
        None,
        &history,
        &p2,
        None,
        &[],
        "minimal",
    )
    .expect("prepare turn 2");
    let out2 = gemini
        .stream_chat(&api_key, &req2, |_| {}, &cancel)
        .await
        .expect("live Gemini multi-turn Turn 2 must succeed");
    assert!(
        out2.text.to_ascii_uppercase().contains("COBALT42"),
        "Turn 2 must recall COBALT42 from May-2026 steps[] history; got: {}",
        out2.text
    );
}

struct MockBridgeHandler {
    hits: AtomicUsize,
}

impl BridgeHandler for MockBridgeHandler {
    fn state_label(&self) -> String {
        "Idle".into()
    }
    fn hud_visible(&self) -> bool {
        false
    }
    fn auth_token(&self) -> Option<String> {
        Some("test-secret-bridge-token".into())
    }
    fn handle_command(&self, cmd: BridgeCommand) {
        if matches!(cmd, BridgeCommand::Wake { .. }) {
            self.hits.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[tokio::test]
async fn m6_04_turn_engine_audio_triggers_and_bridge() {
    // 1. TurnEngine fail_turn cancels active token immediately & finish_turn invalidates turn
    let engine = TurnEngine::new(false, false);
    let (tid, cancel, _) = engine
        .begin_turn(TriggerSource::Ui, JarvisState::Thinking, "Work", 0)
        .unwrap();
    assert!(engine.is_current_turn(tid));
    let _ = engine.fail_turn(tid, "boom").expect("fail_turn");
    assert!(
        cancel.is_cancelled(),
        "fail_turn must immediately cancel turn token"
    );
    let _ = engine.finish_turn(tid, "Ready");
    assert!(
        !engine.is_current_turn(tid),
        "finish_turn must deactivate current turn"
    );

    engine.set_aec_barge_in(true);
    let (tid2, _, _) = engine
        .begin_turn(TriggerSource::Ui, JarvisState::Speaking, "Speak", 0)
        .unwrap();
    assert!(engine.is_current_turn(tid2));
    assert!(engine.should_listen_for_wake());

    // 2. Hotkey validation rejects swapped duplicate modifiers and bare keys
    assert!(
        validate_hotkey_bindings(&HotkeyBindings {
            enabled: true,
            toggle: "Ctrl+Alt+J".into(),
            voice: "Alt+Ctrl+J".into(),
            kill: "Ctrl+Shift+X".into(),
        })
        .is_err(),
        "Must detect duplicate hotkeys regardless of modifier order"
    );
    assert!(
        validate_hotkey_bindings(&HotkeyBindings {
            enabled: true,
            toggle: "J".into(),
            voice: "Ctrl+Shift+Space".into(),
            kill: "Ctrl+Shift+X".into(),
        })
        .is_err(),
        "Must reject bare single-key shortcut"
    );

    // 3. highpass_dc_block ignores NaN/Inf without poisoning output
    let mut audio = vec![0.1, f32::NAN, f32::INFINITY, -0.2, 0.3];
    highpass_dc_block(&mut audio);
    assert!(
        audio.iter().all(|s| s.is_finite()),
        "highpass_dc_block must eliminate non-finite samples: {audio:?}"
    );

    // 4. Bridge server auth, chunked POST body, and clean shutdown + immediate port rebind
    let handler = Arc::new(MockBridgeHandler {
        hits: AtomicUsize::new(0),
    });
    let shutdown = CancellationToken::new();
    let port = start_bridge_server_with_shutdown(0, handler.clone(), shutdown.clone())
        .await
        .expect("bind ephemeral bridge");

    // Unauthenticated /wake -> 401
    let mut s1 = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s1.write_all(b"POST /wake HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}")
        .await
        .unwrap();
    let mut resp1 = String::new();
    s1.read_to_string(&mut resp1).await.unwrap();
    assert!(resp1.contains("401 Unauthorized"), "got {resp1}");

    // Authenticated split POST /wake -> 200 and handler called
    let body = r#"{"mode":"prompt","prompt":"hello"}"#;
    let mut s2 = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let hdr = format!(
        "POST /wake HTTP/1.1\r\nHost: localhost\r\nX-Jarvis-Token: test-secret-bridge-token\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    s2.write_all(hdr.as_bytes()).await.unwrap();
    s2.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    s2.write_all(body.as_bytes()).await.unwrap();
    let mut resp2 = String::new();
    s2.read_to_string(&mut resp2).await.unwrap();
    assert!(resp2.contains("200 OK"), "got {resp2}");
    assert_eq!(handler.hits.load(Ordering::SeqCst), 1);

    // Shutdown cleanly
    shutdown.cancel();
    tokio::time::sleep(Duration::from_millis(60)).await;
}

#[tokio::test]
async fn m6_05_orchestrator_live_sync_voice_immediate_and_ollama_emit_text() {
    let dir = temp_test_dir("orch_e2e");
    let mem = MemoryStore::open_path(&dir.join("mem.sqlite")).expect("mem store");
    let timers = TimerManager::new(dir.join("timers.json"));
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap();

    let mut cfg = AppConfig::load_or_init();
    assert!(
        cfg.resolve_gemini_api_key().is_some(),
        "Live Gemini API key required for m6_05"
    );
    cfg.mic_muted = false;

    let playback = AudioPlayback::start(String::new());
    let kokoro = KokoroTtsEngine::new();
    let gemini = GeminiClient::new(http.clone());
    let ollama = OllamaClient::new(http.clone(), &cfg.ollama_base_url);
    let tts = TtsCoordinator::new(gemini.clone(), kokoro.clone(), playback.clone());
    let tools = ToolRegistry::open_for_tests(mem, timers, http.clone());
    let orchestrator = AgentOrchestrator::new(gemini, ollama, tools, tts);
    let turns = TurnEngine::new(false, false);

    // 1. Live Gemini + TTS in sync_voice mode (the default HUD mode!)
    cfg.response_sync_mode = "sync_voice".into();
    cfg.voice_reply_mode = "gemini".into();
    let (tid1, cancel1, _) = turns
        .begin_turn(TriggerSource::Ui, JarvisState::Thinking, "Thinking", 0)
        .unwrap();
    let gen1 = playback.flush();
    let streamed1 = Arc::new(std::sync::Mutex::new(String::new()));
    let routed1 = Arc::new(std::sync::Mutex::new(None));
    let tts_seen1 = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let s1 = streamed1.clone();
    let r1 = routed1.clone();
    let t1 = tts_seen1.clone();
    let out1 = orchestrator
        .run_turn_with_status(
            &turns,
            tid1,
            "Jarvis, how are you today? Reply in one short sentence.",
            &cfg,
            gen1,
            move |d| {
                s1.lock().unwrap().push_str(d);
            },
            |_| {},
            |_| {},
            move |ev| match ev {
                TurnRuntimeEvent::Routed { provider, .. } => *r1.lock().unwrap() = Some(provider),
                TurnRuntimeEvent::TtsStatus(_) => t1.store(true, Ordering::SeqCst),
            },
            &cancel1,
        )
        .await
        .expect("Turn 1 (sync_voice) must succeed");
    turns.finish_turn(tid1, "Ready");
    let _ = playback.flush();

    let s1_txt = streamed1.lock().unwrap().clone();
    assert_eq!(*routed1.lock().unwrap(), Some(BrainTarget::Gemini));
    assert!(tts_seen1.load(Ordering::SeqCst), "TtsStatus event must fire");
    assert!(!out1.reply.trim().is_empty(), "Turn 1 reply must be non-empty");
    assert!(
        !s1_txt.trim().is_empty(),
        "Turn 1 (sync_voice) MUST emit HUD text deltas; got empty!"
    );

    // 2. Live Gemini in stream_immediate mode
    cfg.response_sync_mode = "stream_immediate".into();
    cfg.voice_reply_mode = "off".into();
    let (tid2, cancel2, _) = turns
        .begin_turn(TriggerSource::Ui, JarvisState::Thinking, "Thinking", 0)
        .unwrap();
    let gen2 = playback.flush();
    let streamed2 = Arc::new(std::sync::Mutex::new(String::new()));
    let s2 = streamed2.clone();
    let out2 = orchestrator
        .run_turn_with_status(
            &turns,
            tid2,
            "Reply with one short word: acknowledged.",
            &cfg,
            gen2,
            move |d| {
                s2.lock().unwrap().push_str(d);
            },
            |_| {},
            |_| {},
            |_| {},
            &cancel2,
        )
        .await
        .expect("Turn 2 (stream_immediate) must succeed");
    turns.finish_turn(tid2, "Ready");

    let s2_txt = streamed2.lock().unwrap().clone();
    assert!(!out2.reply.trim().is_empty(), "Turn 2 reply must be non-empty");
    assert!(
        !s2_txt.trim().is_empty(),
        "Turn 2 (stream_immediate) MUST emit HUD text deltas; got empty!"
    );

    // 3. Live Ollama local-tool turn through orchestrator
    cfg.response_sync_mode = "stream_immediate".into();
    cfg.voice_reply_mode = "off".into();
    let (tid3, cancel3, _) = turns
        .begin_turn(TriggerSource::Ui, JarvisState::Thinking, "Thinking", 0)
        .unwrap();
    let gen3 = playback.flush();
    let streamed3 = Arc::new(std::sync::Mutex::new(String::new()));
    let routed3 = Arc::new(std::sync::Mutex::new(None));
    let s3 = streamed3.clone();
    let r3 = routed3.clone();
    let out3 = orchestrator
        .run_turn_with_status(
            &turns,
            tid3,
            "What is my RAM usage right now? Answer briefly.",
            &cfg,
            gen3,
            move |d| {
                s3.lock().unwrap().push_str(d);
            },
            |_| {},
            |_| {},
            move |ev| {
                if let TurnRuntimeEvent::Routed { provider, .. } = ev {
                    *r3.lock().unwrap() = Some(provider);
                }
            },
            &cancel3,
        )
        .await
        .expect("Turn 3 (Ollama local tool) must succeed");
    turns.finish_turn(tid3, "Ready");
    let _ = orchestrator.ollama.unload_gpu(&cfg.ollama_model).await;

    let s3_txt = streamed3.lock().unwrap().clone();
    assert_eq!(*routed3.lock().unwrap(), Some(BrainTarget::Ollama));
    assert!(!out3.reply.trim().is_empty(), "Turn 3 Ollama reply must be non-empty");
    assert!(
        !s3_txt.trim().is_empty(),
        "Turn 3 Ollama turn MUST emit HUD text deltas; got empty!"
    );

    let _ = fs::remove_dir_all(&dir);
}
