use jarvis_v5::config::AppConfig;
use jarvis_v5::storage::memory::MemoryStore;
use jarvis_v5::tools::safety::{
    classify_tool_action, ConfirmationDecision, ConfirmationInput, SafetyTier, TurnSecurityContext,
};
use jarvis_v5::tools::system::TimerManager;
use jarvis_v5::tools::windows_ctrl::apply_safe_ux_settings;
use jarvis_v5::tools::ToolRegistry;
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn temp_test_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "jarvis_stage2c_{}_{}",
        name,
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn s2b_tool_groups_and_validation() {
    let full = ToolRegistry::all_tool_decls();
    let full_toks = ToolRegistry::estimate_schema_tokens(&full);
    let (groups_chat, chat_decls, chat_toks) = ToolRegistry::tool_decls_for_prompt("Tell me a joke");
    assert_eq!(groups_chat.len(), 1);
    assert!(
        chat_toks * 2 < full_toks,
        "Expected >50% schema token savings on casual chat: chat={chat_toks}, full={full_toks} ({} vs {} tools)",
        chat_decls.len(),
        full.len()
    );

    let (groups_win, win_decls, _) =
        ToolRegistry::tool_decls_for_prompt("Set my monitor brightness to 60 and pause music");
    assert!(win_decls.iter().any(|d| d.name == "monitor_brightness"));
    assert!(win_decls.iter().any(|d| d.name == "media_and_volume"));
    assert!(groups_win.len() >= 3);

    let tmp = temp_test_dir("groups");
    let mem = MemoryStore::open_path(&tmp.join("m.sqlite")).unwrap();
    let timers = TimerManager::new(tmp.join("t.json"));
    let tools = ToolRegistry::open_for_tests(mem, timers, reqwest::Client::new());
    let cfg = AppConfig::default();
    let cancel = CancellationToken::new();
    let mut sec = TurnSecurityContext::new();

    // Missing required parameter returns structured retryable error
    let bad = tools
        .execute_with_safety(
            "launch_app",
            &json!({}),
            &cfg,
            &mut sec,
            |_, _| Box::pin(async { unreachable!() }),
            &cancel,
        )
        .await
        .expect("validation returns retryable error json");
    assert_eq!(bad.get("ok").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(bad.get("retryable").and_then(|v| v.as_bool()), Some(true));

    // Lazy load_tool_group succeeds at Tier 0
    let loaded = tools
        .execute_with_safety(
            "load_tool_group",
            &json!({ "group": "files_system" }),
            &cfg,
            &mut sec,
            |_, _| Box::pin(async { unreachable!() }),
            &cancel,
        )
        .await
        .expect("load_tool_group ok");
    assert_eq!(loaded.get("ok").and_then(|v| v.as_bool()), Some(true));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn s2c_clipboard_now_playing_and_audio_control() {
    let tmp = temp_test_dir("audio_clip");
    let mem = MemoryStore::open_path(&tmp.join("m.sqlite")).unwrap();
    let timers = TimerManager::new(tmp.join("t.json"));
    let tools = ToolRegistry::open_for_tests(mem, timers, reqwest::Client::new());
    let cfg = AppConfig::default();
    let cancel = CancellationToken::new();
    let mut sec = TurnSecurityContext::new();

    assert_eq!(
        classify_tool_action("get_clipboard", &json!({}), &sec, true).tier,
        SafetyTier::Tier0ReadOnly
    );
    let clip = tools
        .execute_with_safety(
            "get_clipboard",
            &json!({}),
            &cfg,
            &mut sec,
            |_, _| Box::pin(async { unreachable!() }),
            &cancel,
        )
        .await
        .expect("get_clipboard ok");
    assert_eq!(clip.get("ok").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(clip.get("localOnly").and_then(|v| v.as_bool()), Some(true));

    let np = tools
        .execute_with_safety(
            "get_now_playing",
            &json!({}),
            &cfg,
            &mut sec,
            |_, _| Box::pin(async { unreachable!() }),
            &cancel,
        )
        .await
        .expect("get_now_playing ok");
    assert_eq!(np.get("ok").and_then(|v| v.as_bool()), Some(true));

    let devs = tools
        .execute_with_safety(
            "audio_control",
            &json!({ "action": "list_devices" }),
            &cfg,
            &mut sec,
            |_, _| Box::pin(async { unreachable!() }),
            &cancel,
        )
        .await
        .expect("list_devices ok");
    assert_eq!(devs.get("ok").and_then(|v| v.as_bool()), Some(true));

    let master = tools
        .execute_with_safety(
            "audio_control",
            &json!({ "action": "get_master" }),
            &cfg,
            &mut sec,
            |_, _| Box::pin(async { unreachable!() }),
            &cancel,
        )
        .await
        .expect("get_master ok");
    assert_eq!(master.get("ok").and_then(|v| v.as_bool()), Some(true));
    assert!(master.get("volumePercent").is_some());

    // Best-effort switch with nonexistent device fails gracefully (zero panic)
    let sw = tools
        .execute_with_safety(
            "audio_control",
            &json!({ "action": "switch_output", "deviceName": "__nonexistent_sink_999__" }),
            &cfg,
            &mut sec,
            |_, _| Box::pin(async { unreachable!() }),
            &cancel,
        )
        .await
        .expect("best-effort returns structured failure");
    assert_eq!(sw.get("ok").and_then(|v| v.as_bool()), Some(false));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn s2c_windows_tier_gates_and_power_safety() {
    let sec = TurnSecurityContext::new();
    assert_eq!(
        classify_tool_action("manage_windows", &json!({ "action": "list" }), &sec, true).tier,
        SafetyTier::Tier0ReadOnly
    );
    assert_eq!(
        classify_tool_action(
            "manage_windows",
            &json!({ "action": "close", "query": "notepad" }),
            &sec,
            true
        )
        .tier,
        SafetyTier::Tier1Reversible,
        "Graceful window close must be Tier 1"
    );
    assert_eq!(
        classify_tool_action(
            "manage_windows",
            &json!({ "action": "snap_left", "query": "chrome" }),
            &sec,
            true
        )
        .tier,
        SafetyTier::Tier1Reversible
    );
    assert_eq!(
        classify_tool_action(
            "manage_windows",
            &json!({ "action": "kill", "query": "notepad.exe" }),
            &sec,
            true
        )
        .tier,
        SafetyTier::Tier2Confirm,
        "Hard process kill must be Tier 2"
    );
    assert_eq!(
        classify_tool_action("kill_process", &json!({ "query": "notepad.exe" }), &sec, true).tier,
        SafetyTier::Tier2Confirm
    );
    assert_eq!(
        classify_tool_action("system_power", &json!({ "action": "lock" }), &sec, true).tier,
        SafetyTier::Tier1Reversible
    );
    for act in ["sleep", "restart", "shutdown"] {
        assert_eq!(
            classify_tool_action("system_power", &json!({ "action": act }), &sec, true).tier,
            SafetyTier::Tier2Confirm
        );
    }

    let tmp = temp_test_dir("win_gate");
    let mem = MemoryStore::open_path(&tmp.join("m.sqlite")).unwrap();
    let timers = TimerManager::new(tmp.join("t.json"));
    let tools = ToolRegistry::open_for_tests(mem, timers, reqwest::Client::new());
    let cfg = AppConfig::default();
    let cancel = CancellationToken::new();
    let mut sec2 = TurnSecurityContext::new();

    // Voice approval for Tier 2 shutdown is hard-rejected
    let voice_err = tools
        .execute_with_safety(
            "system_power",
            &json!({ "action": "shutdown" }),
            &cfg,
            &mut sec2,
            |_, _| Box::pin(async {
                ConfirmationDecision {
                    approved: true,
                    note: "voice attempt".into(),
                    source: ConfirmationInput::Voice,
                }
            }),
            &cancel,
        )
        .await;
    assert!(voice_err.is_err());

    // Live safe list windows works cleanly
    let listed = tools
        .execute_with_safety(
            "manage_windows",
            &json!({ "action": "list" }),
            &cfg,
            &mut sec2,
            |_, _| Box::pin(async { unreachable!() }),
            &cancel,
        )
        .await
        .expect("list windows ok");
    assert_eq!(listed.get("ok").and_then(|v| v.as_bool()), Some(true));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn s2c_monitor_brightness_and_self_settings_lock() {
    let tmp = temp_test_dir("bright_cfg");
    let mem = MemoryStore::open_path(&tmp.join("m.sqlite")).unwrap();
    let timers = TimerManager::new(tmp.join("t.json"));
    let tools = ToolRegistry::open_for_tests(mem, timers, reqwest::Client::new());
    let cfg = AppConfig::default();
    let cancel = CancellationToken::new();
    let mut sec = TurnSecurityContext::new();

    // Live DDC/CI brightness GET (non-mutating!)
    let br = tools
        .execute_with_safety(
            "monitor_brightness",
            &json!({ "action": "get" }),
            &cfg,
            &mut sec,
            |_, _| Box::pin(async { unreachable!() }),
            &cancel,
        )
        .await
        .expect("monitor_brightness returns structured response");
    println!("LIVE_MONITOR_BRIGHTNESS={br}");
    assert!(br.get("supported").is_some());

    // Self-settings allows UX fields and strictly rejects security/privacy/autostart fields
    let mut test_cfg = AppConfig::default();
    let ok_changes = apply_safe_ux_settings(
        &mut test_cfg,
        &json!({ "theme": "dark", "tts_speed": 1.15, "wake_sensitivity": 0.48 }),
    )
    .expect("safe UX settings allowed");
    assert_eq!(test_cfg.theme, "dark");
    assert!((test_cfg.tts_speed - 1.15).abs() < 0.01);
    assert_eq!(ok_changes.len(), 3);

    for bad_payload in [
        json!({ "relaxed_tier1": true }),
        json!({ "launch_at_login": true }),
        json!({ "gemini_allow_calendar_email": true }),
        json!({ "api_key_enc": "x" }),
        json!({ "google_gemini_allow_gmail": true }),
        json!({ "autostart": true }),
    ] {
        let res = apply_safe_ux_settings(&mut test_cfg, &bad_payload);
        assert!(
            res.is_err(),
            "Security policy must block voice edit to {bad_payload}"
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
