//! Update lifecycle state machine: phases, legal transitions, JSON state.
//!
//! The state file is the coordination point between `void-update` (this
//! crate) and the boot-time `void-healthcheck` rc script, which reads the
//! flag file (candidate + stable BE names) and rewrites it on confirm or
//! fallback. Every transition is journaled with a timestamp.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Idle,
    Preflight,
    CandidateReady,
    Patching,
    Armed,
    Activated,
    Confirmed,
    RolledBack,
    Failed,
}

impl Phase {
    pub fn can_transition_to(self, next: Phase) -> bool {
        use Phase::*;
        matches!(
            (self, next),
            (Idle, Preflight)
                | (Preflight, CandidateReady)
                | (Preflight, Failed)
                | (CandidateReady, Patching)
                | (CandidateReady, Failed)
                | (Patching, Armed)
                | (Patching, Failed)
                | (Armed, Activated)
                | (Armed, RolledBack)
                | (Activated, Confirmed)
                | (Activated, RolledBack)
                | (RolledBack, Idle)
                | (Confirmed, Idle)
                | (Failed, Idle)
        )
    }

    pub fn name(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Preflight => "preflight",
            Phase::CandidateReady => "candidate_ready",
            Phase::Patching => "patching",
            Phase::Armed => "armed",
            Phase::Activated => "activated",
            Phase::Confirmed => "confirmed",
            Phase::RolledBack => "rolled_back",
            Phase::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub from: Phase,
    pub to: Phase,
    pub unix_ts: u64,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateState {
    pub phase: Phase,
    /// The BE the machine was on when the update started (the fallback).
    pub stable_be: String,
    /// The BE being updated / tested. Set between CandidateReady and Activated.
    pub candidate_be: Option<String>,
    /// "pkg" (pkg -c <BE> upgrade) or "os" (freebsd-update -b). pkg is the
    /// Stage 4 default; both are UNVERIFIED until the FreeBSD checklist runs.
    pub patch_mode: String,
    pub history: Vec<Transition>,
}

impl UpdateState {
    pub fn new(stable_be: &str, patch_mode: &str) -> UpdateState {
        UpdateState {
            phase: Phase::Idle,
            stable_be: stable_be.to_string(),
            candidate_be: None,
            patch_mode: patch_mode.to_string(),
            history: Vec::new(),
        }
    }

    /// The state file `prepare` writes INTO the candidate BE, so that when
    /// the candidate boots, `confirm` (Activated→Confirmed→Idle) is a legal
    /// transition there. Review finding H2: without this, the candidate
    /// booted with its clone of the OLD BE's stale state file and the update
    /// cycle could never complete.
    pub fn for_candidate(stable_be: &str, candidate_be: &str, patch_mode: &str) -> UpdateState {
        UpdateState {
            phase: Phase::Activated,
            stable_be: stable_be.to_string(),
            candidate_be: Some(candidate_be.to_string()),
            patch_mode: patch_mode.to_string(),
            history: Vec::new(),
        }
    }

    /// Serialize to JSON text (for writing through an Executor into a
    /// mounted candidate BE — `save` bypasses the executor and must not be
    /// used for that).
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|e| format!("serializing state: {e}"))
    }

    pub fn transition(&mut self, to: Phase, unix_ts: u64, note: &str) -> Result<(), String> {
        if !self.phase.can_transition_to(to) {
            return Err(format!(
                "illegal transition {} -> {}",
                self.phase.name(),
                to.name()
            ));
        }
        self.history.push(Transition {
            from: self.phase,
            to,
            unix_ts,
            note: note.to_string(),
        });
        self.phase = to;
        Ok(())
    }

    /// Try to move to Failed (used on errors); ignores legality so every
    /// error path can attempt to journal the failure.
    pub fn try_fail(&mut self, unix_ts: u64, note: &str) {
        let _ = self.transition(Phase::Failed, unix_ts, note);
    }

    pub fn load(path: &Path) -> Result<UpdateState, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("cannot parse {}: {e}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("creating {}: {e}", parent.display()))?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| format!("serializing state: {e}"))?;
        std::fs::write(path, text).map_err(|e| format!("writing {}: {e}", path.display()))
    }
}

/// FNV-1a 64-bit — a NON-cryptographic fingerprint used only for naming
/// candidate BEs readably. Integrity comes from the boot-environment
/// snapshot itself, never from this hash.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Current wall clock as Unix epoch seconds.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_known_vector() {
        // FNV-1a 64-bit of the empty string is the offset basis itself.
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        // Same input must always give the same fingerprint (stability).
        assert_eq!(fnv1a64(b"uv-upd"), fnv1a64(b"uv-upd"));
        assert_ne!(fnv1a64(b"uv-upd-1"), fnv1a64(b"uv-upd-2"));
    }

    #[test]
    fn happy_chain_transitions() {
        let mut s = UpdateState::new("default", "pkg");
        let t = 1_000u64;
        s.transition(Phase::Preflight, t, "start").unwrap();
        s.transition(Phase::CandidateReady, t, "checks ok").unwrap();
        s.transition(Phase::Patching, t, "created").unwrap();
        s.transition(Phase::Armed, t, "patched").unwrap();
        s.transition(Phase::Activated, t, "bectl -t").unwrap();
        s.transition(Phase::Confirmed, t, "healthcheck passed").unwrap();
        s.transition(Phase::Idle, t, "cycle complete").unwrap();
        assert_eq!(s.history.len(), 7);
    }

    #[test]
    fn illegal_transitions_rejected() {
        let mut s = UpdateState::new("default", "pkg");
        assert!(s.transition(Phase::Activated, 1, "skip everything").is_err());
        assert!(s.transition(Phase::Confirmed, 1, "way out of order").is_err());
        // Fallback path from Armed is legal even though Confirmed is not.
        s.transition(Phase::Preflight, 1, "start").unwrap();
        s.transition(Phase::CandidateReady, 1, "ok").unwrap();
        s.transition(Phase::Patching, 1, "created").unwrap();
        s.transition(Phase::Armed, 1, "armed").unwrap();
        assert!(s.transition(Phase::Confirmed, 1, "cannot confirm before activation").is_err());
        s.transition(Phase::RolledBack, 1, "fallback").unwrap();
        s.transition(Phase::Idle, 1, "done").unwrap();
    }

    #[test]
    fn try_fail_journals_from_patching_but_silently_noops_from_idle() {
        let mut s = UpdateState::new("default", "pkg");
        s.try_fail(1, "idle cannot fail — nothing was done");
        assert_eq!(s.phase, Phase::Idle);
        s.transition(Phase::Preflight, 1, "start").unwrap();
        s.try_fail(2, "bectl exploded");
        assert_eq!(s.phase, Phase::Failed);
        assert_eq!(s.history.last().expect("journaled").note, "bectl exploded");
    }

    #[test]
    fn json_roundtrip_preserves_phase_and_history() {
        let mut s = UpdateState::new("default", "os");
        s.transition(Phase::Preflight, 42, "start").unwrap();
        let text = serde_json::to_string(&s).unwrap();
        let back: UpdateState = serde_json::from_str(&text).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn candidate_view_is_activated_and_serializable() {
        let s = UpdateState::for_candidate("default", "uv-upd-7", "pkg");
        assert_eq!(s.phase, Phase::Activated);
        assert_eq!(s.stable_be, "default");
        assert_eq!(s.candidate_be.as_deref(), Some("uv-upd-7"));
        // confirm() must be legal from this view.
        assert!(s.phase.can_transition_to(Phase::Confirmed));
        let back: UpdateState = serde_json::from_str(&s.to_json().unwrap()).unwrap();
        assert_eq!(back, s);
    }
}
