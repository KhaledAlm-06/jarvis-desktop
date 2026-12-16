use crate::diag;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JarvisState {
    Sleeping,
    Idle,
    Listening,
    Transcribing,
    Thinking,
    ExecutingTool,
    AwaitingConfirmation,
    Speaking,
    Error,
}

impl JarvisState {
    pub fn is_working(self) -> bool {
        matches!(
            self,
            Self::Listening
                | Self::Transcribing
                | Self::Thinking
                | Self::ExecutingTool
                | Self::AwaitingConfirmation
                | Self::Speaking
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerSource {
    WakePhrase,
    Hotkey,
    StreamDeck,
    Ui,
    FollowUp,
    System,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDerivedState {
    pub label: &'static str,
    pub orb_color: &'static str,
    pub tray_tooltip: String,
    pub show_stop: bool,
    pub is_working: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateSnapshot {
    pub state: JarvisState,
    pub state_seq: u64,
    pub turn_id: u64,
    pub trigger_source: TriggerSource,
    pub detail: String,
    pub hud_visible: bool,
    pub mic_muted: bool,
}

impl StateSnapshot {
    /// Derives orb styling, status label, tray tooltip, and contextual Stop visibility strictly from `state`.
    pub fn ui_derived(&self) -> UiDerivedState {
        let (label, orb_color) = match self.state {
            JarvisState::Sleeping => ("Sleeping", "#4b5563"),
            JarvisState::Idle => ("Idle", "#38bdf8"),
            JarvisState::Listening => ("Listening", "#f59e0b"),
            JarvisState::Transcribing => ("Transcribing", "#fbbf24"),
            JarvisState::Thinking => ("Thinking", "#60a5fa"),
            JarvisState::ExecutingTool => ("Executing Tool", "#34d399"),
            JarvisState::AwaitingConfirmation => ("Awaiting Confirmation", "#f97316"),
            JarvisState::Speaking => ("Speaking", "#22c55e"),
            JarvisState::Error => ("Error", "#ef4444"),
        };
        let show_stop = self.state.is_working();
        UiDerivedState {
            label,
            orb_color,
            tray_tooltip: format!("J.A.R.V.I.S. — {label}"),
            show_stop,
            is_working: show_stop,
        }
    }
}

/// Split timeouts separating TCP/HTTP connect, cold 15 GB Ollama model load, inter-token stall, and tools.
#[derive(Debug, Clone, Copy)]
pub struct TurnTimeouts {
    pub connect: Duration,
    pub model_load: Duration,
    pub token_stall: Duration,
    pub tool: Duration,
}

impl Default for TurnTimeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(4),
            model_load: Duration::from_secs(95),
            token_stall: Duration::from_secs(15),
            tool: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimeoutPhaseError {
    Cancelled,
    ConnectTimeout,
    ModelLoadTimeout,
    TokenStallTimeout,
    Failed(String),
}

impl std::fmt::Display for TimeoutPhaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(f, "Cancelled"),
            Self::ConnectTimeout => write!(f, "Connection timed out"),
            Self::ModelLoadTimeout => write!(f, "Model load timed out"),
            Self::TokenStallTimeout => write!(f, "Stream stalled between tokens"),
            Self::Failed(s) => write!(f, "{s}"),
        }
    }
}

/// Runs a phase (connect / model load / token read) under both `cancel` and an explicit phase deadline.
pub async fn run_with_phase_timeout<F, T, E>(
    fut: F,
    timeout: Duration,
    kind: TimeoutPhaseError,
    cancel: &CancellationToken,
) -> Result<T, TimeoutPhaseError>
where
    F: Future<Output = Result<T, E>>,
    E: std::fmt::Display,
{
    tokio::select! {
        _ = cancel.cancelled() => Err(TimeoutPhaseError::Cancelled),
        res = tokio::time::timeout(timeout, fut) => match res {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(e)) => Err(TimeoutPhaseError::Failed(e.to_string())),
            Err(_) => Err(kind),
        }
    }
}

struct InnerState {
    snapshot: StateSnapshot,
    active_cancel: CancellationToken,
    last_trigger_ms: u64,
    turn_active: bool,
    aec_barge_in: bool,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone)]
pub struct TurnEngine {
    inner: Arc<Mutex<InnerState>>,
    tx: broadcast::Sender<StateSnapshot>,
}

impl TurnEngine {
    pub fn new(start_sleeping: bool, mic_muted: bool) -> Self {
        let initial_state = if start_sleeping {
            JarvisState::Sleeping
        } else {
            JarvisState::Idle
        };
        let (tx, _) = broadcast::channel(128);
        Self {
            inner: Arc::new(Mutex::new(InnerState {
                snapshot: StateSnapshot {
                    state: initial_state,
                    state_seq: 1,
                    turn_id: 0,
                    trigger_source: TriggerSource::System,
                    detail: if start_sleeping {
                        "Sleeping in tray".into()
                    } else {
                        "Ready".into()
                    },
                    hud_visible: !start_sleeping,
                    mic_muted,
                },
                active_cancel: CancellationToken::new(),
                last_trigger_ms: 0,
                turn_active: false,
                aec_barge_in: false,
            })),
            tx,
        }
    }

    pub fn set_aec_barge_in(&self, enabled: bool) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .aec_barge_in = enabled;
    }

    pub fn subscribe(&self) -> broadcast::Receiver<StateSnapshot> {
        self.tx.subscribe()
    }

    pub fn snapshot(&self) -> StateSnapshot {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).snapshot.clone()
    }

    pub fn current_turn_id(&self) -> u64 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).snapshot.turn_id
    }

    pub fn is_current_turn(&self, turn_id: u64) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.turn_active
            && guard.snapshot.turn_id == turn_id
            && !guard.active_cancel.is_cancelled()
    }

    pub fn should_listen_for_wake(&self) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.snapshot.mic_muted {
            return false;
        }
        matches!(
            guard.snapshot.state,
            JarvisState::Idle | JarvisState::Sleeping | JarvisState::Error
        ) || (guard.aec_barge_in && guard.snapshot.state == JarvisState::Speaking)
    }

    pub fn set_mic_muted(&self, muted: bool) -> StateSnapshot {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.snapshot.mic_muted = muted;
        guard.snapshot.state_seq += 1;
        let snap = guard.snapshot.clone();
        drop(guard);
        let _ = self.tx.send(snap.clone());
        snap
    }

    pub fn set_hud_visible(&self, visible: bool) -> StateSnapshot {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.snapshot.hud_visible = visible;
        if visible && guard.snapshot.state == JarvisState::Sleeping {
            guard.snapshot.state = JarvisState::Idle;
            guard.snapshot.detail = "Ready".into();
        }
        guard.snapshot.state_seq += 1;
        let snap = guard.snapshot.clone();
        drop(guard);
        let _ = self.tx.send(snap.clone());
        snap
    }

    /// Starts a new turn atomically, cancelling any prior in-flight turn immediately.
    pub fn begin_turn(
        &self,
        source: TriggerSource,
        initial_state: JarvisState,
        detail: impl Into<String>,
        debounce_ms: u64,
    ) -> Option<(u64, CancellationToken, StateSnapshot)> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let t = now_ms();

        // Physical/UI triggers can interrupt active turns; WakePhrase only starts when idle/sleeping/error
        // (or during Speaking ONLY when verified AEC barge-in is enabled).
        let wake_allowed = matches!(
            guard.snapshot.state,
            JarvisState::Idle | JarvisState::Sleeping | JarvisState::Error
        ) || (guard.aec_barge_in && guard.snapshot.state == JarvisState::Speaking);
        if source == TriggerSource::WakePhrase && !wake_allowed {
            return None;
        }
        if source != TriggerSource::FollowUp
            && debounce_ms > 0
            && t.saturating_sub(guard.last_trigger_ms) < debounce_ms
        {
            return None;
        }

        guard.last_trigger_ms = t;
        guard.active_cancel.cancel();
        let next_cancel = CancellationToken::new();
        guard.active_cancel = next_cancel.clone();
        guard.turn_active = true;

        guard.snapshot.turn_id += 1;
        guard.snapshot.state = initial_state;
        guard.snapshot.state_seq += 1;
        guard.snapshot.trigger_source = source;
        guard.snapshot.detail = detail.into();
        if initial_state != JarvisState::Sleeping {
            guard.snapshot.hud_visible = true;
        }

        let snap = guard.snapshot.clone();
        let turn_id = snap.turn_id;
        drop(guard);
        diag::info(
            "Turn",
            format!("begin_turn #{turn_id} [{:?}] -> {:?} ({})", snap.trigger_source, snap.state, snap.detail),
        );
        let _ = self.tx.send(snap.clone());
        Some((turn_id, next_cancel, snap))
    }

    pub fn transition_if_current(
        &self,
        expected_turn_id: u64,
        next_state: JarvisState,
        detail: impl Into<String>,
    ) -> Option<StateSnapshot> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.turn_active
            || guard.snapshot.turn_id != expected_turn_id
            || guard.active_cancel.is_cancelled()
        {
            return None;
        }
        guard.snapshot.state = next_state;
        guard.snapshot.state_seq += 1;
        guard.snapshot.detail = detail.into();
        let snap = guard.snapshot.clone();
        drop(guard);
        diag::debug(
            "Turn",
            format!("turn #{} -> {:?} ({})", snap.turn_id, snap.state, snap.detail),
        );
        let _ = self.tx.send(snap.clone());
        Some(snap)
    }

    /// Cancels all in-flight work, bumps `turn_id` to discard stale late outputs, and transitions cleanly.
    pub fn cancel_turn(
        &self,
        target_state: JarvisState,
        detail: impl Into<String>,
    ) -> StateSnapshot {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.active_cancel.cancel();
        guard.active_cancel = CancellationToken::new();
        guard.turn_active = false;
        guard.snapshot.turn_id += 1;
        guard.snapshot.state = target_state;
        guard.snapshot.state_seq += 1;
        guard.snapshot.detail = detail.into();
        if target_state == JarvisState::Sleeping {
            guard.snapshot.hud_visible = false;
        }
        let snap = guard.snapshot.clone();
        drop(guard);
        diag::info(
            "Turn",
            format!("cancel_turn -> {:?} (new turn_id={}, {})", snap.state, snap.turn_id, snap.detail),
        );
        let _ = self.tx.send(snap.clone());
        snap
    }

    pub fn enter_sleeping(&self, detail: impl Into<String>) -> StateSnapshot {
        self.cancel_turn(JarvisState::Sleeping, detail)
    }

    pub fn finish_turn(
        &self,
        expected_turn_id: u64,
        detail: impl Into<String>,
    ) -> Option<StateSnapshot> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.turn_active
            || guard.snapshot.turn_id != expected_turn_id
            || (guard.active_cancel.is_cancelled() && guard.snapshot.state != JarvisState::Error)
        {
            return None;
        }
        let next = if guard.snapshot.hud_visible {
            JarvisState::Idle
        } else {
            JarvisState::Sleeping
        };
        guard.active_cancel.cancel();
        guard.turn_active = false;
        guard.snapshot.state = next;
        guard.snapshot.state_seq += 1;
        guard.snapshot.detail = detail.into();
        let snap = guard.snapshot.clone();
        drop(guard);
        diag::debug("Turn", format!("finish_turn #{} -> {:?}", snap.turn_id, snap.state));
        let _ = self.tx.send(snap.clone());
        Some(snap)
    }

    pub fn fail_turn(
        &self,
        expected_turn_id: u64,
        error_detail: impl Into<String>,
    ) -> Option<StateSnapshot> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.turn_active || guard.snapshot.turn_id != expected_turn_id {
            return None;
        }
        guard.active_cancel.cancel();
        guard.snapshot.state = JarvisState::Error;
        guard.snapshot.state_seq += 1;
        guard.snapshot.detail = error_detail.into();
        let snap = guard.snapshot.clone();
        drop(guard);
        diag::warn("Turn", format!("fail_turn #{} -> {:?}", snap.turn_id, snap.detail));
        let _ = self.tx.send(snap.clone());
        Some(snap)
    }
}
