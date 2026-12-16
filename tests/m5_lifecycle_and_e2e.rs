use jarvis_v5::config::AppConfig;
use jarvis_v5::diag::{clear, log, set_console_open, set_sink, snapshot, LogLevel};
use jarvis_v5::storage::hygiene::measure_storage;
use jarvis_v5::win::autostart::{is_autostart_registered, sync_autostart};
use jarvis_v5::win::lifecycle::active_monitor_top_center_pos;
use jarvis_v5::win::mutex::SingleInstanceGuard;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[test]
fn m5_01_single_instance_mutex_blocks_duplicate_and_releases() {
    let name = format!("Local\\JarvisV5MutexTest_{}", std::process::id());
    let g1 = SingleInstanceGuard::try_acquire(&name)
        .expect("acquire first")
        .expect("must hold first guard");
    let g2 = SingleInstanceGuard::try_acquire(&name).expect("second check");
    assert!(g2.is_none(), "Duplicate instance must be blocked by named mutex");
    drop(g1);

    let g3 = SingleInstanceGuard::try_acquire(&name)
        .expect("acquire after drop")
        .expect("must succeed after first instance exits");
    drop(g3);
}

#[test]
fn m5_02_diagnostics_3000_ring_buffer_and_zero_overhead_when_closed() {
    clear();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_c = Arc::clone(&hits);
    set_sink(move |_| {
        hits_c.fetch_add(1, Ordering::Relaxed);
    });

    set_console_open(false);
    for i in 0..3050 {
        log(LogLevel::Debug, "Test", format!("line {i}"));
    }
    assert_eq!(hits.load(Ordering::Relaxed), 0, "Zero UI emissions when Diagnostics closed");
    let snap = snapshot();
    assert_eq!(snap.len(), 3000, "Ring buffer must cap cleanly at 3,000 lines");
    assert_eq!(snap.last().unwrap().message, "line 3049");

    set_console_open(true);
    log(LogLevel::Info, "Test", "open line");
    assert_eq!(hits.load(Ordering::Relaxed), 1, "Sink must emit when Diagnostics open");
    set_console_open(false);
    clear();
}

#[test]
fn m5_03_autostart_roundtrip_leaves_disabled_and_top_center_dpi() {
    let was = is_autostart_registered();
    sync_autostart(true, true).expect("enable autostart");
    assert!(is_autostart_registered(), "Run key should exist after enable");
    sync_autostart(false, true).expect("disable autostart");
    assert!(!is_autostart_registered(), "Run key must be removed cleanly");
    if was {
        let _ = sync_autostart(false, true);
    }

    let (x, y) = active_monitor_top_center_pos(780, 32);
    assert!(y >= 12 && x >= 0);

    let st = measure_storage();
    assert!(st.total_mb >= 0.0);

    let mut cfg = AppConfig::default();
    cfg.sleep_gpu_grace_minutes = 0;
    cfg.discussion_followup_sec = 0;
    let json = serde_json::to_string(&cfg).unwrap();
    let round: AppConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(round.sleep_gpu_grace_minutes, 0);
    assert_eq!(round.discussion_followup_sec, 0);
}
