use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use jarvis_v5::config::{dpapi_decrypt, dpapi_encrypt, AppConfig};
use jarvis_v5::storage::memory::MemoryStore;
use jarvis_v5::tools::google_oauth::{
    build_authorization_url, build_least_privilege_scopes, exchange_code_for_tokens_at,
    generate_pkce_pair, parse_google_credentials_json, refresh_access_token_at, sha256_bytes,
    GoogleAuthError,
};
use jarvis_v5::tools::safety::{
    classify_tool_action, ConfirmationDecision, ConfirmationInput, SafetyTier, TurnSecurityContext,
};
use jarvis_v5::tools::system::TimerManager;
use jarvis_v5::tools::ToolRegistry;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[test]
fn s3a_01_pkce_s256_credentials_and_least_privilege_scopes() {
    // Known SHA-256 test vector ("abc")
    let digest = sha256_bytes(b"abc");
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    let (verifier, challenge) = generate_pkce_pair();
    assert!(verifier.len() >= 43);
    assert_eq!(challenge, URL_SAFE_NO_PAD.encode(sha256_bytes(verifier.as_bytes())));

    let creds_json = r#"{
        "installed": {
            "client_id": "12345-demo.apps.googleusercontent.com",
            "client_secret": "demo-desktop-secret"
        }
    }"#;
    let (cid, csec) = parse_google_credentials_json(creds_json).unwrap();
    assert_eq!(cid, "12345-demo.apps.googleusercontent.com");
    assert_eq!(csec, "demo-desktop-secret");

    // DPAPI encryption round-trip (never plaintext)
    let enc = dpapi_encrypt(&cid).unwrap();
    assert_ne!(enc, cid);
    assert_eq!(dpapi_decrypt(&enc).as_deref(), Some(cid.as_str()));

    let mut cfg = AppConfig::default();
    cfg.google_enable_calendar = true;
    cfg.google_enable_tasks = true;
    cfg.google_enable_gmail = false;
    cfg.google_enable_contacts = false;
    cfg.google_enable_drive = false;
    let scopes_min = build_least_privilege_scopes(&cfg);
    assert!(scopes_min.iter().any(|s| s.contains("calendar.events")));
    assert!(scopes_min.iter().any(|s| s.ends_with("/tasks")));
    assert!(!scopes_min.iter().any(|s| s.contains("gmail")));
    assert!(!scopes_min.iter().any(|s| s.contains("contacts")));
    assert!(!scopes_min.iter().any(|s| s.contains("drive")));

    let url = build_authorization_url(&cid, "http://127.0.0.1:54321/oauth2callback", &scopes_min, "st123", &challenge).unwrap();
    assert!(url.contains("code_challenge_method=S256"));
    assert!(url.contains("state=st123"));
}

#[tokio::test]
async fn s3a_02_loopback_mock_exchange_invalid_grant_and_offline() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let srv = tokio::spawn(async move {
        let mut req_idx = 0usize;
        while let Ok((mut sock, _)) = listener.accept().await {
            req_idx += 1;
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req_str = String::from_utf8_lossy(&buf[..n]).to_string();
            let (status, body) = if req_idx == 1 {
                assert!(req_str.contains("code_verifier=verif_demo"));
                (
                    "200 OK",
                    json!({
                        "access_token": "mock_acc_123",
                        "refresh_token": "mock_ref_456",
                        "expires_in": 3600
                    })
                    .to_string(),
                )
            } else {
                (
                    "400 Bad Request",
                    json!({ "error": "invalid_grant", "error_description": "Token has been expired or revoked." }).to_string(),
                )
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
            if req_idx >= 2 {
                break;
            }
        }
    });

    let http = reqwest::Client::new();
    let cancel = CancellationToken::new();
    let tok_url = format!("http://{addr}/token");

    let tok = exchange_code_for_tokens_at(
        &http,
        &tok_url,
        "cid",
        "csec",
        "code_abc",
        "http://127.0.0.1:9999/oauth2callback",
        "verif_demo",
        &cancel,
    )
    .await
    .expect("mock code exchange succeeds");
    assert_eq!(tok.access_token, "mock_acc_123");

    let err = refresh_access_token_at(&http, &tok_url, "cid", "csec", "old_ref", &cancel)
        .await
        .unwrap_err();
    assert!(matches!(err, GoogleAuthError::TokenExpiredInvalidGrant(_)));
    assert!(err.to_string().contains("invalid_grant"));

    srv.abort();
    // Closed port simulates offline failure cleanly
    let off_err = refresh_access_token_at(&http, &tok_url, "cid", "csec", "old_ref", &cancel)
        .await
        .unwrap_err();
    assert!(matches!(off_err, GoogleAuthError::Offline(_)));
}

#[tokio::test]
async fn s3a_03_gmail_drive_privacy_defaults_and_tier2_gates() {
    let mut cfg = AppConfig::default();
    assert!(!cfg.google_gemini_allow_gmail);
    assert!(!cfg.google_gemini_allow_drive);

    // Defaults: Calendar/Tasks/Contacts & metadata allowed, raw email/Drive bodies BLOCKED from Gemini
    assert!(ToolRegistry::is_gemini_tool_allowed("list_calendar_events", &cfg));
    assert!(ToolRegistry::is_gemini_tool_allowed("create_task", &cfg));
    assert!(ToolRegistry::is_gemini_tool_allowed("search_contacts", &cfg));
    assert!(!ToolRegistry::is_gemini_tool_allowed("read_email", &cfg));
    assert!(!ToolRegistry::is_gemini_tool_allowed("read_drive_file", &cfg));

    cfg.google_gemini_allow_gmail = true;
    cfg.google_gemini_allow_drive = true;
    assert!(ToolRegistry::is_gemini_tool_allowed("read_email", &cfg));
    assert!(ToolRegistry::is_gemini_tool_allowed("read_drive_file", &cfg));

    // Execution defense-in-depth rejects read_email & read_drive_file when from_cloud=true and flags OFF
    let tmp = std::env::temp_dir().join(format!("jarvis_s3a_{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&tmp).unwrap();
    let tools = ToolRegistry::open_for_tests(
        MemoryStore::open_path(&tmp.join("m.sqlite")).unwrap(),
        TimerManager::new(tmp.join("t.json")),
        reqwest::Client::new(),
    );
    let def_cfg = AppConfig::default();
    let cancel = CancellationToken::new();
    let mut sec = TurnSecurityContext::new();

    assert!(tools
        .execute_with_origin(
            "read_email",
            &json!({ "messageId": "abc123" }),
            &def_cfg,
            &mut sec,
            |_, _| Box::pin(async { unreachable!() }),
            &cancel,
            true,
        )
        .await
        .is_err());
    assert!(tools
        .execute_with_origin(
            "read_drive_file",
            &json!({ "fileId": "drv123" }),
            &def_cfg,
            &mut sec,
            |_, _| Box::pin(async { unreachable!() }),
            &cancel,
            true,
        )
        .await
        .is_err());

    // Delete calendar event & delete task are strictly Tier 2 click-only
    assert_eq!(
        classify_tool_action("delete_calendar_event", &json!({ "eventId": "e1" }), &sec, true).tier,
        SafetyTier::Tier2Confirm
    );
    assert_eq!(
        classify_tool_action("delete_task", &json!({ "taskId": "t1" }), &sec, true).tier,
        SafetyTier::Tier2Confirm
    );
    let voice_blocked = tools
        .execute_with_safety(
            "delete_task",
            &json!({ "taskId": "t1" }),
            &def_cfg,
            &mut sec,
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
    assert!(voice_blocked.is_err());
    let _ = std::fs::remove_dir_all(&tmp);
}
