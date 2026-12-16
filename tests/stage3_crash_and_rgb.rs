use jarvis_v5::config::AppConfig;
use jarvis_v5::storage::memory::MemoryStore;
use jarvis_v5::tools::rgb::{rgb_action, validate_openrgb_loopback_host};
use jarvis_v5::tools::safety::{classify_tool_action, SafetyTier, TurnSecurityContext};
use jarvis_v5::tools::system::TimerManager;
use jarvis_v5::tools::ToolRegistry;
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

fn send_orgb_pkt(sock: &mut std::net::TcpStream, dev: u32, pkt_id: u32, payload: &[u8]) {
    let mut pkt = Vec::with_capacity(16 + payload.len());
    pkt.extend_from_slice(b"ORGB");
    pkt.extend_from_slice(&dev.to_le_bytes());
    pkt.extend_from_slice(&pkt_id.to_le_bytes());
    pkt.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    pkt.extend_from_slice(payload);
    sock.write_all(&pkt).unwrap();
}

#[test]
fn s3b_01_openrgb_loopback_mock_and_non_loopback_rejection() {
    assert!(validate_openrgb_loopback_host("127.0.0.1").is_ok());
    assert!(validate_openrgb_loopback_host("localhost").is_ok());
    assert!(validate_openrgb_loopback_host("192.168.1.50").is_err());
    assert!(validate_openrgb_loopback_host("example.com").is_err());

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let captured_rgb: Arc<Mutex<Vec<[u8; 4]>>> = Arc::new(Mutex::new(Vec::new()));
    let cap_clone = Arc::clone(&captured_rgb);

    let srv = std::thread::spawn(move || {
        for stream_res in listener.incoming().take(3) {
            let mut sock = stream_res.unwrap();
            loop {
                let mut hdr = [0u8; 16];
                if sock.read_exact(&mut hdr).is_err() {
                    break;
                }
                assert_eq!(&hdr[0..4], b"ORGB");
                let pkt_id = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
                let len = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) as usize;
                let mut payload = vec![0u8; len];
                if len > 0 {
                    sock.read_exact(&mut payload).unwrap();
                }
                match pkt_id {
                    50 => {} // SET_CLIENT_NAME
                    0 => {
                        // REQUEST_CONTROLLER_COUNT -> 1 controller
                        send_orgb_pkt(&mut sock, 0, 0, &1u32.to_le_bytes());
                    }
                    1 => {
                        // REQUEST_CONTROLLER_DATA -> compact 4-LED hint
                        send_orgb_pkt(&mut sock, 0, 1, &4u16.to_le_bytes());
                    }
                    1050 => {
                        // UPDATE_LEDS: [data_size u32][num_leds u16][r,g,b,0]*
                        if payload.len() >= 10 {
                            cap_clone
                                .lock()
                                .unwrap()
                                .push([payload[6], payload[7], payload[8], payload[9]]);
                        }
                        break;
                    }
                    _ => {}
                }
            }
        }
    });

    let c1 = rgb_action(
        "rgb_set_color",
        &json!({ "color": "#D97706", "port": port }),
        None,
    )
    .expect("rgb_set_color ok");
    assert_eq!(c1.get("ok").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(c1.get("controllers").and_then(|v| v.as_u64()), Some(1));

    let c2 = rgb_action("rgb_off", &json!({ "port": port }), None).expect("rgb_off ok");
    assert_eq!(c2.get("ok").and_then(|v| v.as_bool()), Some(true));

    let c3 = rgb_action(
        "rgb_sync_jarvis_state",
        &json!({ "enabled": true, "port": port }),
        Some("speaking"),
    )
    .expect("rgb_sync_jarvis_state ok");
    assert_eq!(c3.get("ok").and_then(|v| v.as_bool()), Some(true));

    srv.join().unwrap();
    let frames = captured_rgb.lock().unwrap();
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0], [217, 119, 6, 0]);
    assert_eq!(frames[1], [0, 0, 0, 0]);
    assert_eq!(frames[2], [21, 160, 82, 0]);

    // Unreachable loopback port fails gracefully without panicking or spawning elevated installers
    let offline = rgb_action("rgb_set_color", &json!({ "color": "blue", "port": port }), None);
    assert!(offline.is_err());
}

#[tokio::test]
async fn s3c_01_live_non_elevated_crash_diagnosis_and_privacy() {
    let sec = TurnSecurityContext::new();
    assert_eq!(
        classify_tool_action("diagnose_recent_crashes", &json!({}), &sec, true).tier,
        SafetyTier::Tier0ReadOnly
    );

    let tmp = std::env::temp_dir().join(format!("jarvis_s3c_{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&tmp).unwrap();
    let tools = ToolRegistry::open_for_tests(
        MemoryStore::open_path(&tmp.join("m.sqlite")).unwrap(),
        TimerManager::new(tmp.join("t.json")),
        reqwest::Client::new(),
    );
    let cfg = AppConfig::default();
    let cancel = CancellationToken::new();
    let mut sec2 = TurnSecurityContext::new();

    // Blocked cleanly if invoked from cloud origin
    assert!(tools
        .execute_with_origin(
            "diagnose_recent_crashes",
            &json!({ "hoursBack": 24 }),
            &cfg,
            &mut sec2,
            |_, _| Box::pin(async { unreachable!() }),
            &cancel,
            true,
        )
        .await
        .is_err());

    // Live non-elevated local crash log & WER read on this PC
    let res = tools
        .execute_with_safety(
            "diagnose_recent_crashes",
            &json!({ "hoursBack": 72 }),
            &cfg,
            &mut sec2,
            |_, _| Box::pin(async { unreachable!() }),
            &cancel,
        )
        .await
        .expect("live non-elevated crash diagnosis succeeds");
    assert_eq!(res.get("ok").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(res.get("localPrivate").and_then(|v| v.as_bool()), Some(true));
    assert!(res.get("observedEvidence").and_then(|v| v.as_array()).is_some());
    assert!(res.get("hypotheses").and_then(|v| v.as_array()).is_some());
    let summary = res.get("sanitizedSummary").and_then(|v| v.as_str()).unwrap_or("");
    assert!(summary.starts_with("Sanitized local summary (local crash log diagnosis):"));
    println!("LIVE_CRASH_DIAG_SUMMARY={summary}");

    let _ = std::fs::remove_dir_all(&tmp);
}
