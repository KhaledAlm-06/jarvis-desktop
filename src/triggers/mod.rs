pub mod bridge;
pub mod hotkeys;

use crate::audio::playback::AudioPlayback;
use crate::turn::{JarvisState, StateSnapshot, TriggerSource, TurnEngine};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub enum TriggerDecision {
    Accepted {
        turn_id: u64,
        cancel: CancellationToken,
        snapshot: StateSnapshot,
    },
    Debounced,
    BlockedDuringPlayback,
    RejectedByState,
}

impl PartialEq for TriggerDecision {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Accepted { turn_id: a, snapshot: sa, .. },
                Self::Accepted { turn_id: b, snapshot: sb, .. },
            ) => a == b && sa == sb,
            (Self::Debounced, Self::Debounced) => true,
            (Self::BlockedDuringPlayback, Self::BlockedDuringPlayback) => true,
            (Self::RejectedByState, Self::RejectedByState) => true,
            _ => false,
        }
    }
}

impl Eq for TriggerDecision {}

/// Unified debounced trigger manager coordinating "Hey Jarvis", Global Hotkeys, and Stream Deck.
#[derive(Clone)]
pub struct TriggerManager {
    turns: TurnEngine,
    debounce_ms: u64,
    last_trigger_ms: Arc<Mutex<u64>>,
    last_playback_end_ms: Arc<AtomicU64>,
    was_playing: Arc<AtomicBool>,
    aec_proven: Arc<AtomicBool>,
}

impl TriggerManager {
    pub fn new(turns: TurnEngine, debounce_ms: u64, aec_proven: bool) -> Self {
        turns.set_aec_barge_in(aec_proven);
        Self {
            turns,
            debounce_ms,
            last_trigger_ms: Arc::new(Mutex::new(0)),
            last_playback_end_ms: Arc::new(AtomicU64::new(0)),
            was_playing: Arc::new(AtomicBool::new(false)),
            aec_proven: Arc::new(AtomicBool::new(aec_proven)),
        }
    }

    pub fn set_aec_proven(&self, proven: bool) {
        self.aec_proven.store(proven, Ordering::Release);
        self.turns.set_aec_barge_in(proven);
    }

    /// Updates playback edge tracking and returns whether wake/voice barge-in is safe right now.
    /// Without proven AEC, wake detection and voice barge-in stay disabled while playing + 350 ms tail.
    pub fn should_allow_voice_trigger(&self, playback: &AudioPlayback) -> bool {
        let is_playing = playback.is_playing();
        if is_playing {
            self.was_playing.store(true, Ordering::Release);
            self.last_playback_end_ms.store(now_ms(), Ordering::Release);
        } else if self.was_playing.swap(false, Ordering::AcqRel) {
            self.last_playback_end_ms.store(now_ms(), Ordering::Release);
        }

        if !self.turns.should_listen_for_wake() {
            return false;
        }
        if self.aec_proven.load(Ordering::Acquire) {
            return true;
        }
        if is_playing {
            return false;
        }
        let tail = self.last_playback_end_ms.load(Ordering::Acquire);
        if tail > 0 && now_ms().saturating_sub(tail) < 350 {
            return false;
        }
        true
    }

    /// Attempts to initiate a turn across any trigger source under one unified debouncer.
    pub fn fire_voice_trigger(
        &self,
        source: TriggerSource,
        detail: impl Into<String>,
        playback: Option<&AudioPlayback>,
    ) -> TriggerDecision {
        if self.turns.snapshot().mic_muted {
            return TriggerDecision::RejectedByState;
        }
        if source == TriggerSource::WakePhrase {
            if let Some(pb) = playback {
                if !self.should_allow_voice_trigger(pb) {
                    return TriggerDecision::BlockedDuringPlayback;
                }
            }
        }

        let now = now_ms();
        {
            let mut guard = self.last_trigger_ms.lock().unwrap_or_else(|e| e.into_inner());
            if source != TriggerSource::FollowUp
                && self.debounce_ms > 0
                && now.saturating_sub(*guard) < self.debounce_ms
            {
                return TriggerDecision::Debounced;
            }
            let detail_str = detail.into();
            if let Some((turn_id, cancel, snapshot)) =
                self.turns
                    .begin_turn(source, JarvisState::Listening, detail_str, 0)
            {
                if source != TriggerSource::FollowUp {
                    *guard = now;
                }
                return TriggerDecision::Accepted {
                    turn_id,
                    cancel,
                    snapshot,
                };
            }
        }
        TriggerDecision::RejectedByState
    }

    /// Physical Stop/Kill Switch (never debounced): flushes audio and resets turn cleanly.
    pub fn fire_stop(&self, playback: &AudioPlayback, detail: impl Into<String>) -> StateSnapshot {
        playback.flush();
        let next_state = if self.turns.snapshot().hud_visible {
            JarvisState::Idle
        } else {
            JarvisState::Sleeping
        };
        self.turns.cancel_turn(next_state, detail)
    }
}
