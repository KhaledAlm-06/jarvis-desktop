use jarvis_v5::turn::{
    run_with_phase_timeout, JarvisState, TimeoutPhaseError, TriggerSource, TurnEngine, TurnTimeouts,
};
use std::time::{Duration, Instant};

#[test]
fn m1_01_all_nine_states_and_ui_derivation_invariants() {
    let engine = TurnEngine::new(true, false);
    assert_eq!(engine.snapshot().state, JarvisState::Sleeping);
    assert!(!engine.snapshot().ui_derived().show_stop);
    assert!(!engine.snapshot().ui_derived().is_working);

    let (tid, _cancel, snap) = engine
        .begin_turn(TriggerSource::Hotkey, JarvisState::Listening, "Listening", 0)
        .expect("begin_turn from Sleeping");
    assert_eq!(tid, 1);
    assert!(snap.hud_visible);
    assert!(snap.ui_derived().show_stop);
    assert_ne!(snap.ui_derived().label, "Idle");

    for st in [
        JarvisState::Transcribing,
        JarvisState::Thinking,
        JarvisState::ExecutingTool,
        JarvisState::AwaitingConfirmation,
        JarvisState::Speaking,
    ] {
        let s = engine
            .transition_if_current(tid, st, "working")
            .expect("transition must succeed");
        let ui = s.ui_derived();
        assert!(ui.is_working && ui.show_stop, "{st:?} must show Stop");
        assert_ne!(ui.label, "Idle", "{st:?} must NEVER display Idle");
    }

    let err = engine.fail_turn(tid, "boom").expect("fail_turn");
    assert_eq!(err.state, JarvisState::Error);
    assert_eq!(err.ui_derived().label, "Error");
    assert!(!err.ui_derived().show_stop);

    let done = engine.finish_turn(tid, "Ready").expect("finish_turn");
    assert_eq!(done.state, JarvisState::Idle);
    assert_eq!(done.ui_derived().label, "Idle");
    assert!(!done.ui_derived().show_stop);
}

#[test]
fn m1_02_stale_turn_rejection_and_wake_guard() {
    let engine = TurnEngine::new(false, false);
    let (tid1, c1, _) = engine
        .begin_turn(TriggerSource::WakePhrase, JarvisState::Thinking, "Thinking", 0)
        .expect("turn 1");

    // WakePhrase cannot barge in mid-turn
    assert!(
        engine
            .begin_turn(TriggerSource::WakePhrase, JarvisState::Listening, "dup", 0)
            .is_none(),
        "WakePhrase must not barge in while Thinking"
    );

    // Physical Hotkey CAN interrupt turn 1 immediately
    let (tid2, _c2, snap2) = engine
        .begin_turn(TriggerSource::Hotkey, JarvisState::Listening, "Interrupt", 0)
        .expect("turn 2");
    assert!(tid2 > tid1);
    assert!(c1.is_cancelled(), "Old CancellationToken must cancel immediately");
    assert_eq!(snap2.state, JarvisState::Listening);

    // Late outputs / transitions from tid1 MUST be rejected
    assert!(!engine.is_current_turn(tid1));
    assert!(engine
        .transition_if_current(tid1, JarvisState::Speaking, "stale speak")
        .is_none());
    assert!(engine.finish_turn(tid1, "stale finish").is_none());

    // FollowUp IS allowed cleanly from Speaking without WakePhrase block
    engine
        .transition_if_current(tid2, JarvisState::Speaking, "Speaking")
        .unwrap();
    let (tid3, c3, snap3) = engine
        .begin_turn(TriggerSource::FollowUp, JarvisState::Listening, "Follow-up", 0)
        .expect("FollowUp allowed");
    assert!(tid3 > tid2);
    assert_eq!(snap3.state, JarvisState::Listening);

    // Sleep abort cancels tid3 & hides HUD
    let slept = engine.enter_sleeping("HUD hidden");
    assert!(c3.is_cancelled());
    assert_eq!(slept.state, JarvisState::Sleeping);
    assert!(!slept.hud_visible);
    assert!(engine.finish_turn(tid3, "late finish").is_none());
    assert!(engine.should_listen_for_wake(), "Wake must remain armed while Sleeping");
}

#[tokio::test]
async fn m1_03_cancel_hung_stream_fast_and_split_timeouts() {
    let engine = TurnEngine::new(false, false);
    let (tid, cancel, _) = engine
        .begin_turn(TriggerSource::Ui, JarvisState::Thinking, "Streaming", 0)
        .unwrap();

    // Hung future cancelled via Stop
    let c_bg = cancel.clone();
    let task = tokio::spawn(async move {
        let hung = async {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok::<(), &str>(())
        };
        run_with_phase_timeout(hung, Duration::from_secs(60), TimeoutPhaseError::TokenStallTimeout, &c_bg)
            .await
    });

    tokio::time::sleep(Duration::from_millis(25)).await;
    let t0 = Instant::now();
    engine.cancel_turn(JarvisState::Idle, "User clicked Stop");
    let res = task.await.unwrap();
    assert_eq!(res, Err(TimeoutPhaseError::Cancelled));
    assert!(t0.elapsed() < Duration::from_millis(50), "Cancel latency too high");
    assert!(!engine.is_current_turn(tid));

    // Split timeout proof: slow 15GB model load (80ms) > token_stall (30ms) MUST succeed when using model_load timeout,
    // while a stall > token_stall MUST return TokenStallTimeout.
    let timeouts = TurnTimeouts {
        connect: Duration::from_millis(25),
        model_load: Duration::from_millis(180),
        token_stall: Duration::from_millis(30),
        tool: Duration::from_millis(50),
    };
    let fresh = tokio_util::sync::CancellationToken::new();

    let slow_load_ok = run_with_phase_timeout(
        async {
            tokio::time::sleep(Duration::from_millis(75)).await;
            Ok::<&str, &str>("first_token")
        },
        timeouts.model_load,
        TimeoutPhaseError::ModelLoadTimeout,
        &fresh,
    )
    .await;
    assert_eq!(slow_load_ok, Ok("first_token"));

    let stall_err = run_with_phase_timeout(
        async {
            tokio::time::sleep(Duration::from_millis(80)).await;
            Ok::<&str, &str>("late_token")
        },
        timeouts.token_stall,
        TimeoutPhaseError::TokenStallTimeout,
        &fresh,
    )
    .await;
    assert_eq!(stall_err, Err(TimeoutPhaseError::TokenStallTimeout));
}
