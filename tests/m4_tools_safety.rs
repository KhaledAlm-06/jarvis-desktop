use jarvis_v5::ai::ollama::LlmToolCall;
use jarvis_v5::ai::orchestrator::{run_bounded_react_loop, MAX_REACT_ROUNDS};
use jarvis_v5::config::AppConfig;
use jarvis_v5::storage::memory::MemoryStore;
use jarvis_v5::tools::cloud::CloudTools;
use jarvis_v5::tools::files::search_files_parallel;
use jarvis_v5::tools::safety::{
    canonicalize_path, classify_tool_action, is_powershell_allowlisted, ConfirmationDecision,
    ConfirmationGate, ConfirmationInput, SafetyTier, TurnSecurityContext,
};
use jarvis_v5::tools::system::TimerManager;
use jarvis_v5::tools::ToolRegistry;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

fn make_temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("jarvis_v5_test_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn m4_01_bounded_react_loop_stops_at_max_rounds() {
    let (_reply, rounds, tools) = run_bounded_react_loop(MAX_REACT_ROUNDS, |r| async move {
        Ok((
            Some(format!("partial round {r}")),
            vec![LlmToolCall {
                id: format!("id_{r}"),
                name: "get_system_info".into(),
                arguments: json!({}),
            }],
        ))
    })
    .await;
    assert_eq!(rounds, MAX_REACT_ROUNDS, "ReAct loop must halt cleanly at MAX_REACT_ROUNDS");
    assert_eq!(tools, MAX_REACT_ROUNDS);
}

#[tokio::test]
async fn m4_02_tier_safety_powershell_allowlist_and_no_voice_confirm() {
    let ctx = TurnSecurityContext::new();

    // Tier 0 allow-listed read-only PS -> Tier1Reversible (no confirmation); chained/mutating PS -> Tier2Confirm
    assert!(is_powershell_allowlisted("Get-Process"));
    assert!(is_powershell_allowlisted("ollama ps"));
    assert!(!is_powershell_allowlisted("Get-Process; Remove-Item x"));
    assert!(!is_powershell_allowlisted("Remove-Item C:\\temp\\foo.txt"));
    assert!(!is_powershell_allowlisted("Stop-Process -Name notepad"));

    let a_safe_ps = classify_tool_action("run_command", &json!({ "command": "Get-Date" }), &ctx, true);
    assert_eq!(a_safe_ps.tier, SafetyTier::Tier1Reversible);

    let a_bad_ps = classify_tool_action(
        "run_command",
        &json!({ "command": "Remove-Item C:\\temp\\evil.txt" }),
        &ctx,
        true,
    );
    assert_eq!(a_bad_ps.tier, SafetyTier::Tier2Confirm);
    assert_eq!(a_bad_ps.canonical_target, "Remove-Item C:\\temp\\evil.txt");

    // Protected path / sensitive path / permanent delete -> Tier 2 with canonical path
    let a_sys = classify_tool_action(
        "write_file",
        &json!({ "filePath": "C:\\Windows\\System32\\drivers\\etc\\hosts", "content": "x" }),
        &ctx,
        true,
    );
    assert_eq!(a_sys.tier, SafetyTier::Tier2Confirm);

    let a_perm = classify_tool_action(
        "delete_file",
        &json!({ "targetPath": "C:\\temp\\a.txt", "permanent": true }),
        &ctx,
        true,
    );
    assert_eq!(a_perm.tier, SafetyTier::Tier2Confirm);

    // Tainted turn escalates even normal file edit -> Tier 2 (prompt injection defense)
    let mut tainted_ctx = TurnSecurityContext::new();
    tainted_ctx.mark_tainted("fetch_webpage");
    let a_tainted = classify_tool_action(
        "write_file",
        &json!({ "filePath": "C:\\temp\\notes.txt", "content": "ok" }),
        &tainted_ctx,
        true,
    );
    assert_eq!(a_tainted.tier, SafetyTier::Tier2Confirm);

    // ConfirmationGate: Voice MUST be rejected; Click/Keyboard succeeds
    let gate = ConfirmationGate::new();
    let rx = gate.register("req-1".into());
    assert!(
        gate.resolve(
            "req-1",
            ConfirmationDecision {
                approved: true,
                note: "voice yes".into(),
                source: ConfirmationInput::Voice,
            }
        )
        .is_err(),
        "Voice confirmation must be rejected in code!"
    );
    gate.resolve(
        "req-1",
        ConfirmationDecision {
            approved: true,
            note: "clicked Approve".into(),
            source: ConfirmationInput::Click,
        },
    )
    .expect("Click confirmation must succeed");
    assert!(rx.await.unwrap().approved);
}

#[tokio::test]
async fn m4_03_backups_undo_recycle_bin_and_parallel_walker_in_temp() {
    let dir = make_temp_dir("files");
    let fpath = dir.join("sample_note.txt");
    fs::write(&fpath, "version 1 original").unwrap();

    // Create node_modules & .git inside temp to ensure parallel walker skips them!
    let nm = dir.join("node_modules");
    fs::create_dir_all(&nm).unwrap();
    fs::write(nm.join("ignored_sample_note.txt"), "skip me").unwrap();
    let gitd = dir.join(".git");
    fs::create_dir_all(&gitd).unwrap();
    fs::write(gitd.join("ignored_sample_note2.txt"), "skip me too").unwrap();

    // Parallel native walker finds sample_note.txt while skipping node_modules and .git
    let hits = search_files_parallel("sample_note", &[dir.clone()], 10);
    assert_eq!(hits.len(), 1, "Expected 1 hit (skipping node_modules & .git), got {hits:?}");
    assert!(hits[0]["path"].as_str().unwrap().ends_with("sample_note.txt"));

    // Setup isolated ToolRegistry
    let mem = MemoryStore::open_path(&dir.join("mem.sqlite")).unwrap();
    let timers = TimerManager::new(dir.join("timers.json"));
    let registry = ToolRegistry::open_for_tests(mem, timers, reqwest::Client::new());
    let cfg = AppConfig::default();
    let mut sec = TurnSecurityContext::new();
    let cancel = CancellationToken::new();

    // Edit file (Tier 1 reversible -> runs immediately + creates timestamped backup)
    let res = registry
        .execute_with_safety(
            "edit_file",
            &json!({
                "filePath": fpath.display().to_string(),
                "oldText": "original",
                "newText": "edited_v2"
            }),
            &cfg,
            &mut sec,
            |_id, _| Box::pin(async { unreachable!("Tier 1 should not prompt") }),
            &cancel,
        )
        .await
        .expect("Tier 1 edit_file succeeds");

    let backup_id = res["backupId"].as_str().unwrap().to_string();
    assert_eq!(fs::read_to_string(&fpath).unwrap(), "version 1 edited_v2");

    // Undo restores exact original content from timestamped backup
    registry
        .execute_with_safety(
            "undo_last_file_action",
            &json!({ "backupId": backup_id }),
            &cfg,
            &mut sec,
            |_id, _| Box::pin(async { unreachable!() }),
            &cancel,
        )
        .await
        .expect("undo restores original");
    assert_eq!(fs::read_to_string(&fpath).unwrap(), "version 1 original");

    // Delete to Windows Recycle Bin via SHFileOperationW (single Tier 1 -> needs Sec reset or Tier 2 click)
    let del_target = dir.join("recycle_me.txt");
    fs::write(&del_target, "trash test").unwrap();
    let mut fresh_sec = TurnSecurityContext::new();
    let del_res = registry
        .execute_with_safety(
            "delete_file",
            &json!({ "targetPath": del_target.display().to_string() }),
            &cfg,
            &mut fresh_sec,
            |_id, _| Box::pin(async { unreachable!() }),
            &cancel,
        )
        .await
        .expect("Recycle Bin delete succeeds");
    assert_eq!(del_res["method"], "recycle_bin");
    assert!(!del_target.exists(), "File should have been moved to Recycle Bin");

    // Clean up our temp test folder
    let _ = fs::remove_dir_all(&dir);
    let _ = canonicalize_path(".");
}

#[tokio::test]
async fn m4_04_timers_calendar_offline_and_sqlite_memory() {
    let dir = make_temp_dir("cal_mem");
    let timers = TimerManager::new(dir.join("timers.json"));

    // Idempotent timer creation: retry with same label & delay returns deduplicated=true
    let (t1, dup1) = timers.set_timer("Standup check", 300).unwrap();
    let (t2, dup2) = timers.set_timer("  standup check  ", 300).unwrap();
    assert!(!dup1);
    assert!(dup2);
    assert_eq!(t1.id, t2.id);
    assert_eq!(timers.list_timers().len(), 1);
    assert!(timers.cancel_timer(&t1.id));
    assert!(timers.list_timers().is_empty());

    // Offline / disconnected Calendar reports clear explicit error instead of spawning silent 30-min timers
    let cloud = CloudTools::new(reqwest::Client::new());
    let cfg = AppConfig::default();
    let cal_res = cloud
        .create_calendar_event(
            &cfg,
            "JARVIS TEST EVENT",
            "2026-12-20T10:00:00Z",
            "2026-12-20T10:30:00Z",
            None,
            None,
            &CancellationToken::new(),
        )
        .await;
    assert!(cal_res.is_err());

    // SQLite persistent memory CRUD
    let mem = MemoryStore::open_path(&dir.join("mem.sqlite")).unwrap();
    mem.upsert("preference", "editor", "Neovim and VS Code").unwrap();
    let hits = mem.search("Neovim", 5);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].key, "editor");
    assert_eq!(mem.forget("editor"), 1);
    assert!(mem.list(5).is_empty());

    let _ = fs::remove_dir_all(&dir);
}
