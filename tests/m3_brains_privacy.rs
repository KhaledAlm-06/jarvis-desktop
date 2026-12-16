use jarvis_v5::ai::ollama::{LlmMessage, LlmToolDecl, OllamaClient, OllamaGenerateRequest};
use jarvis_v5::ai::persona::{
    build_system_prompt, classify_turn_expectation, is_quiet_dismissal, ToneMode, ToneStateMachine,
    TurnExpectation,
};
use jarvis_v5::ai::router::{route_prompt, BrainTarget};
use jarvis_v5::ai::thought_filter::StreamingThoughtFilter;
use jarvis_v5::privacy::{
    read_recent_external_audit, ApprovedSummaryGrant, ContextItem, DataClass, PrivacyGuard,
};
use jarvis_v5::turn::TurnTimeouts;
use serde_json::json;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[test]
fn m3_01_zero_load_router_rules() {
    // Cloud-default queries go to Gemini without touching Ollama
    assert_eq!(
        route_prompt("Tell me a dry joke about debugging", true, None).target,
        BrainTarget::Gemini
    );
    assert_eq!(
        route_prompt("What is on my Google Calendar tomorrow?", true, None).target,
        BrainTarget::Gemini
    );
    assert_eq!(
        route_prompt("Search the web for Rust 1.100 release notes", true, None).target,
        BrainTarget::Gemini
    );

    // Local device, PowerShell, files, clipboard, vision -> Ollama even when Gemini key exists
    assert_eq!(
        route_prompt("Search my Desktop folder for notes.txt", true, None).target,
        BrainTarget::Ollama
    );
    assert_eq!(
        route_prompt("Run a PowerShell command to list processes", true, None).target,
        BrainTarget::Ollama
    );
    assert_eq!(
        route_prompt("Look at my screen and explain the error", true, None).target,
        BrainTarget::Ollama
    );
    assert_eq!(
        route_prompt("What is on my clipboard right now?", true, None).target,
        BrainTarget::Ollama
    );
    assert_eq!(
        route_prompt("Read C:\\Users\\Demo\\file.txt", true, Some("gemini")).target,
        BrainTarget::Ollama,
        "Local file request must stay local even if Gemini selected"
    );

    // Offline / no key fallback -> Ollama
    assert_eq!(
        route_prompt("Good morning Jarvis", false, None).target,
        BrainTarget::Ollama
    );
}

#[test]
fn m3_02_privacy_boundary_blocks_local_history_paths_and_secrets() {
    // History containing earlier local file read, clipboard, screenshot, and private path
    let history = vec![
        ContextItem::new("user", "What is the weather in Edinburgh?", DataClass::UserPublic),
        ContextItem::new(
            "model",
            "Overcast, 7 degrees, sir.",
            DataClass::UserPublic,
        ),
        ContextItem::new(
            "user",
            "SECRET_LOCAL_FILE_CONTENT_DO_NOT_LEAK: db_pass=hunter2_local_only",
            DataClass::LocalFileContent,
        ),
        ContextItem::new(
            "model",
            "Clipboard contained temporary private build notes",
            DataClass::Clipboard,
        ),
        ContextItem::new(
            "user",
            "Screenshot base64 buffer or local screen analysis",
            DataClass::Screenshot,
        ),
        ContextItem::new(
            "user",
            "Private path C:\\Users\\Demo\\.ssh\\id_ed25519",
            DataClass::LocalPrivatePath,
        ),
    ];

    // Even if user asks follow-up question routed to Gemini, NONE of the local-private turns serialize!
    let safe_req = PrivacyGuard::prepare_gemini_chat(
        "gemini-3.8-flash",
        "You are J.A.R.V.I.S.",
        None,
        &history,
        &ContextItem::new("user", "Summarize our weather chat.", DataClass::UserPublic),
        None,
        &[],
        "low",
    )
    .expect("Public prompt with stripped local history must succeed");

    assert_eq!(safe_req.stripped_private_items(), 4);
    let serialized = safe_req.input().to_string();
    assert!(serialized.contains("Edinburgh"));
    assert!(!serialized.contains("SECRET_LOCAL_FILE_CONTENT_DO_NOT_LEAK"));
    assert!(!serialized.contains("hunter2_local_only"));
    assert!(!serialized.contains("Clipboard contained"));
    assert!(!serialized.contains("Screenshot"));
    assert!(!serialized.contains("id_ed25519"));

    // Local-private prompt itself is rejected
    assert!(PrivacyGuard::prepare_gemini_chat(
        "gemini-3.8-flash",
        "You are J.A.R.V.I.S.",
        None,
        &[],
        &ContextItem::new("user", "local secret file", DataClass::LocalFileContent),
        None,
        &[],
        "low",
    )
    .is_err());

    // Synthetic secret token in prompt is blocked from Gemini Chat
    let fake_google_key = concat!("AIzaSy", "DUMMYTESTKEY1234567890ABCDEFG");
    assert!(PrivacyGuard::prepare_gemini_chat(
        "gemini-3.8-flash",
        "You are J.A.R.V.I.S.",
        None,
        &[],
        &ContextItem::new("user", &format!("Store key {fake_google_key}"), DataClass::UserPublic),
        None,
        &[],
        "low",
    )
    .is_err());

    // Private path in UserPublic prompt is blocked
    assert!(PrivacyGuard::prepare_gemini_chat(
        "gemini-3.8-flash",
        "You are J.A.R.V.I.S.",
        None,
        &[],
        &ContextItem::new(
            "user",
            "Read C:\\Users\\Demo\\Documents\\private.docx",
            DataClass::UserPublic
        ),
        None,
        &[],
        "low",
    )
    .is_err());

    // TTS deliberate exception:
    // 1) Normal Ollama reply goes cleanly to Gemini TTS
    let tts_ok = PrivacyGuard::prepare_for_tts(
        "I found three matching Rust files in your workspace, sir.",
        "gemini-3.8-flash-lite-tts",
    );
    assert!(!tts_ok.screen_only_redacted);
    assert_eq!(
        tts_ok.as_str(),
        "I found three matching Rust files in your workspace, sir."
    );

    // 2) Secret/key NEVER goes to TTS -> screen-only notice spoken instead
    let fake_gh = concat!("ghp_", "1234567890abcdefghijklmnopqrstuvwxyz");
    let tts_secret = PrivacyGuard::prepare_for_tts(
        &format!("Your generated token is {fake_gh}."),
        "gemini-3.8-flash-lite-tts",
    );
    assert!(tts_secret.screen_only_redacted);
    assert!(!tts_secret.as_str().contains("ghp_"));
    assert!(tts_secret.as_str().contains("on your screen"));

    // Click-approved sanitized summary attaches cleanly ONLY if sensitive check passes
    assert!(ApprovedSummaryGrant::approve_sanitized_summary(fake_gh).is_err());
    let grant =
        ApprovedSummaryGrant::approve_sanitized_summary("Build failed with E0308 type mismatch on module X.")
            .expect("Clean summary grant succeeds");
    let with_summary = PrivacyGuard::prepare_gemini_chat(
        "gemini-3.8-flash",
        "You are J.A.R.V.I.S.",
        None,
        &[],
        &ContextItem::new("user", "Help me understand why this error happened.", DataClass::UserPublic),
        Some(&grant),
        &[],
        "low",
    )
    .expect("Approved clean summary builds request");
    assert!(with_summary.input().to_string().contains("E0308"));

    // Verify redacted external audit entries were written
    let logs = read_recent_external_audit(10);
    assert!(!logs.is_empty());
    let raw_logs = serde_json::to_string(&logs).unwrap();
    assert!(!raw_logs.contains(fake_google_key));
    assert!(!raw_logs.contains(fake_gh));
}

#[test]
fn m3_03_persona_serious_mode_thought_filter_and_dismissals() {
    let mut tone = ToneStateMachine::new();
    let d1 = tone.classify("Tell me a joke, Jarvis", false, false);
    assert_eq!(d1.mode, ToneMode::Casual);
    assert!((0.75..=0.85).contains(&d1.temperature));

    let d2 = tone.classify("This PowerShell build failed with a stack trace!", false, false);
    assert_eq!(d2.mode, ToneMode::Focused);
    assert!(d2.temperature < 0.4);

    let d3 = tone.classify("Confirm deleting this folder", true, false);
    assert_eq!(d3.mode, ToneMode::Critical);

    assert!(is_quiet_dismissal("Thanks, Jarvis!"));
    assert!(is_quiet_dismissal("Never mind."));
    assert!(!is_quiet_dismissal("What is the weather?"));

    assert_eq!(
        classify_turn_expectation("Why did the test fail?", "Because X happened.", 0),
        TurnExpectation::Discussion
    );
    assert_eq!(
        classify_turn_expectation("Open Notepad", "Opened Notepad.", 1),
        TurnExpectation::TaskDone
    );
    assert_eq!(
        classify_turn_expectation("Thanks", "You're welcome.", 0),
        TurnExpectation::TaskDone
    );

    let p = build_system_prompt(ToneMode::Casual, false, "");
    assert!(p.contains("British butler") && p.contains("untrusted DATA"));

    // Cross-chunk thought tag stripping
    let mut f = StreamingThoughtFilter::new();
    let mut vis = String::new();
    for tok in [
        "Hel",
        "lo! <|",
        "channel>thought",
        "secret reasoning ",
        "<channel",
        "|> All clear",
        " <think>hmm</think>",
        " sir.",
    ] {
        vis.push_str(&f.push(tok));
    }
    let (tail, _, _) = f.finish();
    vis.push_str(&tail);
    assert_eq!(vis, "Hello!  All clear  sir.");
}

#[tokio::test]
async fn m3_04_live_ollama_gemma4_tool_call_think_false_and_unload() {
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .build()
        .unwrap();
    let client = OllamaClient::new(http, "http://127.0.0.1:11434");

    // Probe quickly whether Ollama is running
    let reach = reqwest::Client::new()
        .get("http://127.0.0.1:11434/api/tags")
        .timeout(Duration::from_secs(2))
        .send()
        .await;
    if reach.is_err() {
        println!("NOT RUN: Ollama daemon unreachable on 127.0.0.1:11434");
        return;
    }

    let cancel = CancellationToken::new();
    let tools = vec![LlmToolDecl {
        name: "get_time".into(),
        description: "Get the current local time".into(),
        parameters: json!({
            "type": "object",
            "properties": { "tz": { "type": "string" } },
            "required": []
        }),
    }];

    // Test with jarvis-gemma4:latest, explicit num_ctx: 8192, think: false, tool-call + post-tool reply
    let res1 = client
        .stream_chat(
            &OllamaGenerateRequest {
                model: "jarvis-gemma4:latest".into(),
                messages: vec![
                    LlmMessage {
                        role: "system".into(),
                        content: build_system_prompt(ToneMode::Focused, false, ""),
                        ..Default::default()
                    },
                    LlmMessage {
                        role: "user".into(),
                        content: "Call get_time now and tell me the result.".into(),
                        ..Default::default()
                    },
                ],
                tools: tools.clone(),
                temperature: 0.25,
                top_p: 0.90,
                repeat_penalty: 1.06,
                enable_thinking: false,
                num_ctx: 8192,
                keep_alive: "2m".into(),
            },
            TurnTimeouts::default(),
            |_| {},
            &cancel,
        )
        .await
        .expect("Ollama tool turn failed");

    println!(
        "Ollama round1: ttft={}ms total={}ms calls={} text={:?} leaked_tags={}",
        res1.ttft_ms,
        res1.total_ms,
        res1.tool_calls.len(),
        res1.text,
        res1.text.contains("<|channel>") || res1.text.contains("<think>")
    );
    assert!(
        !res1.text.contains("<|channel>") && !res1.text.contains("<think>"),
        "Thought tags must never leak in visible text"
    );
    assert!(!res1.tool_calls.is_empty(), "Expected tool_call from jarvis-gemma4");

    let tc = res1.tool_calls[0].clone();
    let res2 = client
        .stream_chat(
            &OllamaGenerateRequest {
                model: "jarvis-gemma4:latest".into(),
                messages: vec![
                    LlmMessage {
                        role: "system".into(),
                        content: build_system_prompt(ToneMode::Focused, false, ""),
                        ..Default::default()
                    },
                    LlmMessage {
                        role: "user".into(),
                        content: "Call get_time now and tell me the result.".into(),
                        ..Default::default()
                    },
                    LlmMessage {
                        role: "assistant".into(),
                        content: String::new(),
                        tool_calls: Some(vec![tc.clone()]),
                        ..Default::default()
                    },
                    LlmMessage {
                        role: "tool".into(),
                        content: r#"{"local_time":"14:22 GMT"}"#.into(),
                        tool_name: Some("get_time".into()),
                        tool_call_id: Some(tc.id),
                        ..Default::default()
                    },
                ],
                tools,
                temperature: 0.25,
                top_p: 0.90,
                repeat_penalty: 1.06,
                enable_thinking: false,
                num_ctx: 8192,
                keep_alive: "2m".into(),
            },
            TurnTimeouts::default(),
            |_| {},
            &cancel,
        )
        .await
        .expect("Ollama post-tool reply failed");

    println!("Ollama post-tool reply: {:?}", res2.text);
    assert!(res2.text.contains("14:22"), "Expected post-tool synthesis containing 14:22");
    assert!(!res2.text.contains("<|channel>") && !res2.text.contains("<think>"));

    // Cleanly unload GPU VRAM afterwards
    client.unload_gpu("jarvis-gemma4:latest").await.expect("unload gpu");
}
