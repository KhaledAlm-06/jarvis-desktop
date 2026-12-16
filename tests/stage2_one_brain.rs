use jarvis_v5::ai::gemini::GeminiClient;
use jarvis_v5::ai::ollama::OllamaClient;
use jarvis_v5::ai::orchestrator::AgentOrchestrator;
use jarvis_v5::audio::playback::AudioPlayback;
use jarvis_v5::config::AppConfig;
use jarvis_v5::privacy::{build_sanitized_summary, read_recent_external_audit, ContextItem, DataClass, PrivacyGuard};
use jarvis_v5::storage::memory::MemoryStore;
use jarvis_v5::tools::safety::{ConfirmationDecision, ConfirmationInput, TurnSecurityContext};
use jarvis_v5::tools::system::TimerManager;
use jarvis_v5::tools::ToolRegistry;
use jarvis_v5::tts::kokoro::KokoroTtsEngine;
use jarvis_v5::tts::pipeline::TtsCoordinator;
use jarvis_v5::turn::{JarvisState, TriggerSource, TurnEngine};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

fn temp_test_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "jarvis_stage2a_{}_{}",
        name,
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn read_http_request_body(socket: &mut tokio::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    let mut content_len = 0usize;
    loop {
        let n = socket.read(&mut chunk).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if header_end.is_none() {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = Some(pos + 4);
                let headers = String::from_utf8_lossy(&buf[..pos + 4]).to_ascii_lowercase();
                for line in headers.lines() {
                    if let Some(rest) = line.strip_prefix("content-length:") {
                        content_len = rest.trim().parse::<usize>().unwrap_or(0);
                    }
                }
            }
        }
        if let Some(hend) = header_end {
            if buf.len() >= hend + content_len {
                return String::from_utf8_lossy(&buf[hend..hend + content_len]).to_string();
            }
        }
    }
    String::new()
}

fn silent_tts(gemini: GeminiClient) -> TtsCoordinator {
    let playback = AudioPlayback::start(String::new());
    let kokoro = KokoroTtsEngine::new();
    TtsCoordinator::new(gemini, kokoro, playback)
}

#[tokio::test]
async fn s2a_01_gemini_and_ollama_share_canonical_memory_and_context() {
    let tmp = temp_test_dir("one_brain");
    let mem = MemoryStore::open_path(&tmp.join("mem.sqlite")).unwrap();
    let timers = TimerManager::new(tmp.join("timers.json"));
    let http = reqwest::Client::new();

    // 1. Mock Gemini Interactions server: Turn 1 emits remember_fact(earl_grey); later turns echo what they saw.
    let gemini_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gemini_addr = gemini_listener.local_addr().unwrap();
    let gemini_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let gb = Arc::clone(&gemini_bodies);
    let gemini_handle = tokio::spawn(async move {
        let mut call_num = 0usize;
        while let Ok((mut sock, _)) = gemini_listener.accept().await {
            call_num += 1;
            let body = read_http_request_body(&mut sock).await;
            gb.lock().unwrap().push(body.clone());
            let sse = if call_num == 1 {
                format!(
                    "event: step.start\ndata: {}\n\nevent: interaction.completed\ndata: {}\n\n",
                    json!({
                        "event_type": "step.start",
                        "index": 0,
                        "step": {
                            "type": "function_call",
                            "id": "call_mem_1",
                            "name": "remember_fact",
                            "arguments": {
                                "category": "preference",
                                "key": "favorite_tea",
                                "content": "User loves Earl Grey tea",
                                "tier": "cloud_safe"
                            }
                        }
                    }),
                    json!({
                        "event_type": "interaction.completed",
                        "interaction": { "id": "int-s2a-1", "status": "completed", "steps": [] }
                    })
                )
            } else {
                let text = if call_num == 2 {
                    "Noted, sir. Earl Grey it is."
                } else {
                    "I see your shared preference cleanly."
                };
                format!(
                    "event: interaction.completed\ndata: {}\n\n",
                    json!({
                        "event_type": "interaction.completed",
                        "interaction": {
                            "id": format!("int-s2a-{call_num}"),
                            "status": "completed",
                            "steps": [{
                                "type": "model_output",
                                "content": [{ "type": "text", "text": text }]
                            }]
                        }
                    })
                )
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
            if call_num >= 3 {
                break;
            }
        }
    });

    // 2. Mock Ollama server: captures POST bodies so we verify Ollama sees Gemini's fact & turns!
    let ollama_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ollama_addr = ollama_listener.local_addr().unwrap();
    let ollama_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let ob = Arc::clone(&ollama_bodies);
    let ollama_handle = tokio::spawn(async move {
        let mut call_num = 0usize;
        while let Ok((mut sock, _)) = ollama_listener.accept().await {
            call_num += 1;
            let body = read_http_request_body(&mut sock).await;
            ob.lock().unwrap().push(body);
            let ndjson = if call_num == 1 {
                format!(
                    "{}\n{}\n",
                    json!({"message": {"role": "assistant", "content": "You like Earl Grey tea, and I will remember OLLAMA_SHARED_77."}}),
                    json!({"done": true, "eval_count": 12})
                )
            } else {
                format!(
                    "{}\n{}\n",
                    json!({"message": {"role": "assistant", "content": "Here is local context."}}),
                    json!({"done": true, "eval_count": 8})
                )
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                ndjson.len(),
                ndjson
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
            if call_num >= 2 {
                break;
            }
        }
    });

    let gemini = GeminiClient::with_base_url(http.clone(), format!("http://{gemini_addr}/v1beta"));
    let ollama = OllamaClient::new(http.clone(), format!("http://{ollama_addr}"));
    let tools = ToolRegistry::open_for_tests(mem.clone(), timers, http.clone());
    let tts = silent_tts(gemini.clone());
    let orch = AgentOrchestrator::new(gemini, ollama, tools, tts);
    let turns = TurnEngine::new(false, false);

    let mut cfg_gemini = AppConfig::default();
    cfg_gemini.api_key_enc = Some(jarvis_v5::config::dpapi_encrypt("dummy-test-key").unwrap());
    cfg_gemini.llm_provider = "gemini".into();
    cfg_gemini.voice_reply_mode = "off".into();

    // Turn 1: Gemini stores Earl Grey in canonical SQLite memory
    let (tid1, c1, _) = turns
        .begin_turn(TriggerSource::Ui, JarvisState::Thinking, "Thinking", 0)
        .unwrap();
    let r1 = orch
        .run_turn_with_status(
            &turns,
            tid1,
            "Remember I love Earl Grey tea",
            &cfg_gemini,
            0,
            |_| {},
            |_| {},
            |_| {},
            |_| {},
            &c1,
        )
        .await
        .expect("Turn 1 Gemini ok");
    assert_eq!(r1.tools_executed, 1);

    // Turn 2: Switch mid-conversation to Ollama — Ollama must see BOTH Earl Grey memory and Turn 1 chat!
    let mut cfg_ollama = cfg_gemini.clone();
    cfg_ollama.llm_provider = "ollama".into();
    let (tid2, c2, _) = turns
        .begin_turn(TriggerSource::Ui, JarvisState::Thinking, "Thinking", 0)
        .unwrap();
    let _r2 = orch
        .run_turn_with_status(
            &turns,
            tid2,
            "What tea do I like?",
            &cfg_ollama,
            0,
            |_| {},
            |_| {},
            |_| {},
            |_| {},
            &c2,
        )
        .await
        .expect("Turn 2 Ollama ok");

    // Store a cloud-safe memory directly from local tool / Ollama perspective and switch back to Gemini
    mem.upsert_with_meta("project", "fav_editor", "Zed_Shared_Editor", "cloud_safe", "user_direct")
        .unwrap();
    let (tid3, c3, _) = turns
        .begin_turn(TriggerSource::Ui, JarvisState::Thinking, "Thinking", 0)
        .unwrap();
    let _r3 = orch
        .run_turn_with_status(
            &turns,
            tid3,
            "What editor and tea do we have in context?",
            &cfg_gemini,
            0,
            |_| {},
            |_| {},
            |_| {},
            |_| {},
            &c3,
        )
        .await
        .expect("Turn 3 Gemini ok");

    let ob_list = ollama_bodies.lock().unwrap();
    assert!(!ob_list.is_empty());
    assert!(
        ob_list[0].contains("Earl Grey"),
        "Ollama turn must see fact stored by Gemini: {}",
        ob_list[0]
    );
    assert!(
        ob_list[0].contains("Noted, sir. Earl Grey it is."),
        "Ollama turn must see canonical Turn 1 conversation history: {}",
        ob_list[0]
    );

    let gb_list = gemini_bodies.lock().unwrap();
    let last_gem = gb_list.last().unwrap();
    assert!(
        last_gem.contains("Zed_Shared_Editor"),
        "Gemini turn must see cloud_safe memory stored locally: {last_gem}"
    );
    assert!(
        last_gem.contains("OLLAMA_SHARED_77"),
        "Gemini turn must see cloud_safe turn produced by Ollama: {last_gem}"
    );

    gemini_handle.abort();
    ollama_handle.abort();
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn s2a_02_local_private_never_reaches_gemini_or_outbound_audit() {
    let tmp = temp_test_dir("private_iso");
    let mem = MemoryStore::open_path(&tmp.join("mem.sqlite")).unwrap();

    mem.upsert_with_meta(
        "fact",
        "public_city",
        "Edinburgh_Public_Fact",
        "cloud_safe",
        "user_direct",
    )
    .unwrap();
    mem.upsert_with_meta(
        "secret",
        "private_file_note",
        "LOCAL_PRIVATE_TOKEN_XYZ_987",
        "local_private",
        "file",
    )
    .unwrap();
    // Auto-promotion when secret detected even if caller requests cloud_safe
    let dummy_ai_key = format!("{}SyDummyKeyNeverLeakToCloud999999", "AIza");
    let auto_priv = mem
        .upsert_with_meta(
            "secret",
            "api_leak",
            &dummy_ai_key,
            "cloud_safe",
            "user_direct",
        )
        .unwrap();
    assert_eq!(auto_priv.tier, "local_private");

    mem.append_turn(
        "sess-1",
        "user",
        "Read LOCAL_PRIVATE_TURN_BANANA_42",
        "ollama",
        "local_private",
        "file",
        "",
    )
    .unwrap();
    mem.append_turn(
        "sess-1",
        "assistant",
        "PUBLIC_TURN_APPLE_11",
        "gemini",
        "cloud_safe",
        "gemini",
        "",
    )
    .unwrap();

    let cloud_mems = mem.search_for_engine("", true, 50);
    assert!(cloud_mems.iter().any(|m| m.content.contains("Edinburgh_Public_Fact")));
    assert!(
        !cloud_mems
            .iter()
            .any(|m| m.content.contains("LOCAL_PRIVATE_TOKEN_XYZ_987") || m.content.contains("AIzaSy")),
        "local_private memories leaked into cloud projection!"
    );

    let cloud_turns = mem.recent_turns_for_engine(Some("sess-1"), true, 20);
    assert!(cloud_turns.iter().any(|t| t.content.contains("PUBLIC_TURN_APPLE_11")));
    assert!(
        !cloud_turns.iter().any(|t| t.content.contains("LOCAL_PRIVATE_TURN_BANANA_42")),
        "local_private turns leaked into Gemini projection!"
    );

    // Update, filter, export CRUD check
    let first_id = cloud_mems[0].id.clone();
    let updated = mem
        .update_memory(&first_id, "fact", "Edinburgh_Updated", "cloud_safe")
        .unwrap();
    assert_eq!(updated.content, "Edinburgh_Updated");
    assert_eq!(mem.list_filtered("", Some("local_private"), 20).len(), 2);
    let exported = mem.export_json().unwrap();
    assert!(exported.contains("Edinburgh_Updated"));

    // PrivacyGuard defense-in-depth check
    let hist = vec![
        ContextItem::new("user", "PUBLIC_CHAT_77", DataClass::UserPublic),
        ContextItem::new("user", "LOCAL_PRIVATE_TOKEN_XYZ_987", DataClass::PrivateMemory),
    ];
    let safe_req = PrivacyGuard::prepare_gemini_chat(
        "gemini-3.8-flash",
        "System",
        None,
        &hist,
        &ContextItem::new("user", "Hello", DataClass::UserPublic),
        None,
        &[],
        "low",
    )
    .unwrap();
    let wire = safe_req.input().to_string();
    assert!(wire.contains("PUBLIC_CHAT_77"));
    assert!(!wire.contains("LOCAL_PRIVATE_TOKEN_XYZ_987"));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn s2a_03_gemini_to_local_handoff_allowlist_and_sanitized_summary() {
    let tmp = temp_test_dir("handoff");
    let mem = MemoryStore::open_path(&tmp.join("mem.sqlite")).unwrap();
    let timers = TimerManager::new(tmp.join("timers.json"));
    let http = reqwest::Client::new();
    let tools = ToolRegistry::open_for_tests(mem.clone(), timers, http);
    let cfg = AppConfig::default();
    let cancel = CancellationToken::new();
    let mut sec = TurnSecurityContext::new();

    // 1. Allow-listed Tier 0/1 handoff succeeds without Tier-2 confirmation and returns ONLY sanitized summary
    let ok_res = tools
        .execute_with_origin(
            "request_local_action",
            &json!({ "taskType": "timer", "target": "Tea steep", "params": { "label": "Tea", "delaySeconds": 90 } }),
            &cfg,
            &mut sec,
            |_, _| Box::pin(async {
                ConfirmationDecision {
                    approved: false,
                    note: "should not be called".into(),
                    source: ConfirmationInput::Click,
                }
            }),
            &cancel,
            true,
        )
        .await
        .expect("allowlisted handoff ok");
    assert_eq!(ok_res.get("ok").and_then(|v| v.as_bool()), Some(true));
    let sum = ok_res
        .get("sanitizedSummary")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(sum.starts_with("Sanitized local summary (timer management):"));

    // 2. Non-allowlisted / Tier-2 action requested by Gemini MUST require explicit click approval
    let blocked_res = tools
        .execute_with_origin(
            "request_local_action",
            &json!({ "taskType": "delete_everything", "target": "C:\\Windows" }),
            &cfg,
            &mut sec,
            |_, _| Box::pin(async {
                ConfirmationDecision {
                    approved: false,
                    note: "User denied untrusted cloud request".into(),
                    source: ConfirmationInput::Click,
                }
            }),
            &cancel,
            true,
        )
        .await
        .expect("returns rejection payload");
    assert_eq!(blocked_res.get("ok").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(
        blocked_res.get("rejectedByUser").and_then(|v| v.as_bool()),
        Some(true)
    );

    // 3. Code-template sanitized summary strips drive paths, usernames, emails, and writes audit
    let sample_msg = format!(
        "Edited C:\\Users\\DemoUser\\secret.txt for alice@example.com with {}_{}",
        "ghp", "1234567890abcdef1234"
    );
    let scrubbed = build_sanitized_summary("file_operation", &sample_msg);
    assert!(!scrubbed.contains("DemoUser"));
    assert!(!scrubbed.contains("secret.txt"));
    assert!(!scrubbed.contains("alice@example.com"));
    assert!(!scrubbed.contains("ghp_"));
    let audits = read_recent_external_audit(10);
    assert!(audits.iter().any(|a| a.destination == "gemini_handoff"));

    let _ = std::fs::remove_dir_all(&tmp);
}
