//! Orchestration: the prepare / activate / confirm / rollback flows, driven
//! through an [`Executor`] so the same logic is unit-tested with a scripted
//! recorder here and only ever touches a real host through
//! `freebsd::RealExecutor`.
//!
//! Safety contract of this stage (blueprint M1: "break an update and recover
//! with no manual steps"):
//! 1. The machine always keeps a known-good BE (`stable_be`).
//! 2. Nothing patches the running system: patching happens inside a mounted
//!    candidate BE (or via freebsd-update -b against it).
//! 3. Booting the candidate is temporary (`bectl activate -t`); the rc
//!    healthcheck script promotes (via [`confirm`]) or falls back (via
//!    [`rollback`]) after one boot.
//!
//! Review fix (docs/REVIEW-01.md, finding H1/H2): the health-gate flag AND a
//! candidate-view state file are now written INTO the mounted candidate BE
//! before it is unmounted. Previously both were written to the running BE's
//! state dir after `bectl create`, so the candidate booted without a flag and
//! with a stale state.json, and nothing ever ran the Activated→Confirmed→Idle
//! transitions — the update cycle could only end in rollback.

use crate::catalog::{self, PatchMode};
use crate::state::{unix_now, Phase, UpdateState};
use std::path::{Path, PathBuf};

/// Abstraction over the world. Implementations:
/// - `freebsd::RealExecutor` — actually runs / writes (FreeBSD only),
/// - `freebsd::RealExecutor { dry_run: true }` — prints, runs nothing,
/// - (tests) `RecordingExecutor` — records and can script outputs/failures.
pub trait Executor {
    fn run(&mut self, argv: &[String]) -> Result<String, String>;
    fn write_file(&mut self, path: &Path, content: &str) -> Result<(), String>;
}

/// Canonical paths inside the state directory.
pub fn state_path(state_dir: &Path) -> PathBuf {
    state_dir.join("state.json")
}

/// The flag file the boot-time rc script reads: line 1 = candidate BE,
/// line 2 = previous stable BE. Its presence means "this BE is a candidate
/// under test". Content is rewritten by the rc script on confirm/fallback.
///
/// NOTE (review fix H1): this path is BE-local — the stock zfsboot layout
/// mounts /var with canmount=off, so /var/lib travels with the BE root
/// dataset (only var/audit, var/crash, var/log, var/mail and var/tmp are
/// separate datasets). prepare() therefore writes this file into the
/// candidate BE's mounted tree so the candidate sees it at boot.
pub fn flag_path(state_dir: &Path) -> PathBuf {
    state_dir.join("candidate")
}

/// Prefix of the candidate-BE paths prepare() arms, relative to the BE mount
/// point. Shared by prepare() and its tests.
pub const CANDIDATE_STATE_DIR_REL: &str = "var/lib/void-update";

/// The state file path as seen from INSIDE a mounted candidate BE.
pub fn candidate_state_path(be_mount: &Path) -> PathBuf {
    be_mount.join(CANDIDATE_STATE_DIR_REL).join("state.json")
}

/// The flag file path as seen from INSIDE a mounted candidate BE.
pub fn candidate_flag_path(be_mount: &Path) -> PathBuf {
    be_mount.join(CANDIDATE_STATE_DIR_REL).join("candidate")
}

/// BE name charset guard, shared by Rust and the rc script: a BE name coming
/// off disk or CLI must be a plain token before it reaches bectl argv.
pub fn safe_be_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !name.starts_with('.')
}

pub const FLAG_CLEARED: &str = "cleared\n";

/// Phases prepare() can normalize to Idle before starting a fresh cycle.
/// These are terminal-ish phases an interrupted cycle can leave in the OLD
/// BE's state file (e.g. after the rc script rolled the machine back, the old
/// BE still says `activated`). Refusing to prepare forever would make every
/// automatic rollback permanently brick the update flow (review finding H2).
fn normalize_stale_phase(state: &mut UpdateState, ts: u64) -> Result<(), String> {
    match state.phase {
        Phase::Idle => Ok(()),
        Phase::Confirmed => state.transition(Phase::Idle, ts, "stale confirmed cycle closed"),
        Phase::RolledBack => state.transition(Phase::Idle, ts, "stale rolled-back cycle closed"),
        Phase::Failed => state.transition(Phase::Idle, ts, "stale failed cycle closed"),
        Phase::Activated => {
            state.transition(
                Phase::RolledBack,
                ts,
                "stale activated state normalized (previous cycle ended without a decision)",
            )?;
            state.transition(Phase::Idle, ts, "stale cycle closed")
        }
        // Mid-flight phases mean something concrete is pending: refuse.
        Phase::Preflight | Phase::CandidateReady | Phase::Patching | Phase::Armed => Err(format!(
            "prepare requires phase idle; current phase is {} (a cycle is mid-flight — use `void-update rollback` to clear it)",
            state.phase.name()
        )),
    }
}

// ---------------------------------------------------------------------------
// prepare
// ---------------------------------------------------------------------------

/// Run one full prepare cycle: preflight, candidate BE creation, patching
/// inside the candidate, and arming the boot-time health gate. Returns
/// (stable_be, candidate_be). The state file is saved after every phase so a
/// crash mid-run never loses the position.
pub fn prepare(
    ex: &mut dyn Executor,
    state_dir: &Path,
    mode: PatchMode,
    ts: u64,
) -> Result<(String, String), String> {
    let state_file = state_path(state_dir);
    let mut state = match UpdateState::load(&state_file) {
        Ok(s) => s,
        Err(_) => {
            // Fresh machine state: discover the active BE as the fallback.
            let out = ex.run(&catalog::bectl_list())?;
            let stable = catalog::parse_bectl_list(&out)
                .ok_or("cannot determine the active BE from `bectl list` output (see STAGE-04 checklist item 2)")?;
            UpdateState::new(&stable, mode.name())
        }
    };
    let save = |s: &UpdateState| -> Result<(), String> { s.save(&state_file) };

    normalize_stale_phase(&mut state, ts)?;
    if state.patch_mode != mode.name() {
        // Mode is fixed at cycle start; changing mid-cycle is a bug.
        state.patch_mode = mode.name().to_string();
    }

    // Phase: Preflight. (The active BE was already discovered during state
    // initialization; a second `bectl list` here would just duplicate it.)
    state.transition(Phase::Preflight, ts, "preflight started")?;
    save(&state)?;
    // (No Result::inspect_err here: it stabilized in Rust 1.76 and this
    // workspace commits to the 1.75 MSRV — review finding L17.)
    if let Err(_e) = ex.run(&catalog::zpool_status()) {
        state.try_fail(ts, "zpool status failed");
        let _ = state.save(&state_file);
        return Err("zpool status failed".to_string());
    }
    state.transition(Phase::CandidateReady, ts, "preflight ok")?;
    save(&state)?;

    // Phase: CandidateReady → create the candidate BE.
    let candidate = format!("uv-upd-{ts}");
    state.candidate_be = Some(candidate.clone());
    ex.run(&catalog::bectl_create(&candidate)).map_err(|e| {
        state.try_fail(ts, &format!("bectl create failed: {e}"));
        let _ = state.save(&state_file);
        format!("bectl create {candidate}: {e}")
    })?;
    state.transition(Phase::Patching, ts, &format!("candidate BE {candidate} created"))?;
    save(&state)?;

    // Phase: Patching — mount the candidate, patch inside it, unmount.
    let mount_out = ex
        .run(&catalog::bectl_mount(&candidate))
        .map_err(|e| {
            state.try_fail(ts, "bectl mount failed");
            let _ = state.save(&state_file);
            format!("bectl mount {candidate}: {e}")
        })?;
    let be_mount = mount_out.trim().to_string();
    if be_mount.is_empty() || !be_mount.starts_with('/') {
        state.try_fail(ts, "bectl mount returned no absolute path");
        let _ = state.save(&state_file);
        return Err(format!(
            "bectl mount returned {mount_out:?}; expected an absolute mountpoint (STAGE-04 checklist item 3)"
        ));
    }
    let patch_argv = match mode {
        PatchMode::Pkg => catalog::chroot_pkg_upgrade(&be_mount),
        PatchMode::Os => catalog::freebsd_update_in_be(&be_mount),
    };
    ex.run(&patch_argv)
        .map_err(|e| {
            state.try_fail(ts, "patching failed inside candidate");
            let _ = state.save(&state_file);
            format!("patch step failed: {e}")
        })?;
    // Arm the health gate INSIDE the candidate while it is still mounted
    // (review findings H1+H2): the candidate must boot with (a) the flag file
    // naming it and its fallback BE, and (b) a state file whose phase is
    // already `activated` so `confirm` is a legal transition there. Writing
    // these into the RUNNING BE's state dir after the clone was the original
    // bug: the candidate never saw them.
    let flag = format!("{candidate}\n{}\n", state.stable_be);
    let cand_state = UpdateState::for_candidate(&state.stable_be, &candidate, mode.name());
    let cand_state_text = cand_state.to_json()?;
    ex.write_file(&candidate_state_path(Path::new(&be_mount)), &cand_state_text)
        .map_err(|e| {
            state.try_fail(ts, "cannot write candidate state file");
            let _ = state.save(&state_file);
            format!("writing candidate state into {be_mount}: {e}")
        })?;
    ex.write_file(&candidate_flag_path(Path::new(&be_mount)), &flag)
        .map_err(|e| {
            state.try_fail(ts, "cannot write candidate health-gate flag");
            let _ = state.save(&state_file);
            format!("writing candidate flag into {be_mount}: {e}")
        })?;

    ex.run(&catalog::bectl_umount(&be_mount))
        .map_err(|e| {
            state.try_fail(ts, "bectl umount failed");
            let _ = state.save(&state_file);
            format!("bectl umount {be_mount}: {e}")
        })?;

    // Phase: Armed — recorded in the RUNNING BE's state file. No flag is
    // written here: the running BE must boot normally.
    state.transition(Phase::Armed, ts, "candidate patched; health gate armed inside candidate")?;
    save(&state)?;

    Ok((state.stable_be.clone(), candidate))
}

// ---------------------------------------------------------------------------
// activate
// ---------------------------------------------------------------------------

/// Temporarily activate the candidate BE (`bectl activate -t`). The actual
/// reboot is left to the caller (`void-update activate --reboot`).
pub fn activate(ex: &mut dyn Executor, state_dir: &Path) -> Result<String, String> {
    let mut state = UpdateState::load(&state_path(state_dir))?;
    let candidate = state
        .candidate_be
        .clone()
        .ok_or("no candidate BE in state (nothing to activate)")?;
    if !safe_be_name(&candidate) {
        return Err(format!("candidate BE name {candidate:?} failed the charset guard"));
    }
    if state.phase != Phase::Armed {
        return Err(format!(
            "activate requires phase armed; current phase is {}",
            state.phase.name()
        ));
    }
    ex.run(&catalog::bectl_activate(&candidate, true))
        .map_err(|e| format!("bectl activate -t {candidate}: {e}"))?;
    state.transition(Phase::Activated, unix_now(), "temporary activation done")?;
    state.save(&state_path(state_dir))?;
    Ok(candidate)
}

// ---------------------------------------------------------------------------
// confirm
// ---------------------------------------------------------------------------

/// Promote the booted candidate to the permanent default. Called by the
/// boot-time rc script after the health checks passed, from INSIDE the
/// candidate (its own state file says phase=activated, written there by
/// prepare()). Runs Activated→Confirmed→Idle and clears the candidate's
/// flag file, so the next `prepare` can start a fresh cycle (review finding
/// H2: previously nothing ever ran these transitions and prepare was stuck).
pub fn confirm(ex: &mut dyn Executor, state_dir: &Path) -> Result<String, String> {
    let mut state = UpdateState::load(&state_path(state_dir))?;
    let candidate = state
        .candidate_be
        .clone()
        .ok_or("no candidate BE in state (nothing to confirm)?")?;
    if !safe_be_name(&candidate) {
        return Err(format!("candidate BE name {candidate:?} failed the charset guard"));
    }
    if state.phase != Phase::Activated {
        return Err(format!(
            "confirm requires phase activated; current phase is {}",
            state.phase.name()
        ));
    }
    let ts = unix_now();
    // Permanent activation of the BE we are booted in.
    ex.run(&catalog::bectl_activate(&candidate, false))
        .map_err(|e| format!("bectl activate {candidate}: {e}"))?;
    state.transition(Phase::Confirmed, ts, "health checks passed; candidate promoted")?;
    state.transition(Phase::Idle, ts, "update cycle complete")?;
    ex.write_file(&flag_path(state_dir), FLAG_CLEARED)
        .map_err(|e| format!("clearing the health-gate flag: {e}"))?;
    state.save(&state_path(state_dir))?;
    Ok(candidate)
}

// ---------------------------------------------------------------------------
// rollback
// ---------------------------------------------------------------------------

/// Roll back to a known-good BE (default: the cycle's stable BE). Clears the
/// health-gate flag so the rc script stays inert. Legal from Armed
/// (before reboot), Activated (after reboot, including when called by the rc
/// script inside a failed candidate), and as the manual escape hatch for the
/// stale phases prepare() refuses to auto-normalize.
pub fn rollback(
    ex: &mut dyn Executor,
    state_dir: &Path,
    to: Option<&str>,
) -> Result<String, String> {
    let mut state = UpdateState::load(&state_path(state_dir))?;
    let target = match to {
        Some(name) => {
            if !safe_be_name(name) {
                return Err(format!("BE name {name:?} failed the charset guard"));
            }
            name.to_string()
        }
        None => state.stable_be.clone(),
    };
    ex.run(&catalog::bectl_activate(&target, false))
        .map_err(|e| format!("bectl activate {target}: {e}"))?;

    let ts = unix_now();
    if state.phase.can_transition_to(Phase::RolledBack) {
        state.transition(Phase::RolledBack, ts, &format!("rolled back to {target}"))?;
    }
    if state.phase.can_transition_to(Phase::Idle) {
        state.transition(Phase::Idle, ts, "cycle closed")?;
    }
    ex.write_file(&flag_path(state_dir), FLAG_CLEARED)
        .map_err(|e| format!("clearing the health-gate flag: {e}"))?;
    state.save(&state_path(state_dir))?;
    Ok(target)
}

// ---------------------------------------------------------------------------
// Tests: scripted-executor proofs of the safety contract.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Test double: records calls, scripts outputs and failures.
    pub struct RecordingExecutor {
        pub fail_on: Vec<String>,
        pub outputs: Vec<(String, String)>,
        pub calls: RefCell<Vec<Vec<String>>>,
        pub writes: RefCell<Vec<(String, String)>>,
    }

    impl RecordingExecutor {
        pub fn new() -> RecordingExecutor {
            RecordingExecutor {
                fail_on: Vec::new(),
                outputs: Vec::new(),
                calls: RefCell::new(Vec::new()),
                writes: RefCell::new(Vec::new()),
            }
        }

        pub fn key(argv: &[String]) -> String {
            argv.join(" ")
        }
    }

    impl Executor for RecordingExecutor {
        fn run(&mut self, argv: &[String]) -> Result<String, String> {
            self.calls.borrow_mut().push(argv.to_vec());
            let key = Self::key(argv);
            if self.fail_on.contains(&key) {
                return Err(format!("scripted failure: {key}"));
            }
            Ok(self
                .outputs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.clone())
                .unwrap_or_default())
        }

        fn write_file(&mut self, path: &Path, content: &str) -> Result<(), String> {
            self.writes
                .borrow_mut()
                .push((path.display().to_string(), content.to_string()));
            Ok(())
        }
    }

    fn strs(v: &[String]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }

    const BECTL_LIST: &str = "Name         Active  Mountpoint  Space\n\
                              default      NR      /           98.2G\n";

    fn script_bectl_list(ex: &mut RecordingExecutor, list_argv: &[String]) {
        ex.outputs
            .push((RecordingExecutor::key(list_argv), BECTL_LIST.to_string()));
    }

    /// Script everything a successful prepare needs: bectl list + mount
    /// output for the candidate name derived from the fixed timestamp.
    fn script_full_prepare(ex: &mut RecordingExecutor, ts: u64) {
        script_bectl_list(ex, &catalog::bectl_list());
        let cand = format!("uv-upd-{ts}");
        ex.outputs.push((
            RecordingExecutor::key(&catalog::bectl_mount(&cand)),
            format!("/tmp/.be-{cand}\n"),
        ));
    }

    fn tmp_state_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "void-update-test-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("create temp state dir");
        d
    }

    #[test]
    fn prepare_pkg_mode_runs_the_exact_safety_sequence() {
        let mut ex = RecordingExecutor::new();
        script_full_prepare(&mut ex, 1_000);
        let dir = tmp_state_dir("pkg");

        let (stable, candidate) =
            prepare(&mut ex, &dir, PatchMode::Pkg, 1_000).expect("prepare succeeds");

        assert_eq!(stable, "default");
        assert_eq!(candidate, "uv-upd-1000");

        let calls = ex.calls.borrow();
        assert_eq!(strs(&calls[0]), vec!["bectl", "list"], "bectl list always first");
        assert_eq!(strs(&calls[1]), vec!["zpool", "status"]);
        assert_eq!(strs(&calls[2]), vec!["bectl", "create", "uv-upd-1000"]);
        assert_eq!(strs(&calls[3]), vec!["bectl", "mount", "uv-upd-1000"]);
        assert_eq!(
            strs(&calls[4]),
            vec!["pkg", "-c", "/tmp/.be-uv-upd-1000", "upgrade", "-y"]
        );
        assert_eq!(strs(&calls[5]), vec!["bectl", "umount", "/tmp/.be-uv-upd-1000"]);
        assert_eq!(calls.len(), 6, "no stray commands: {calls:?}");

        // Both gate files are armed INSIDE the candidate mount, BEFORE the
        // umount (review findings H1/H2) — never in the running BE's dir.
        let writes = ex.writes.borrow();
        assert_eq!(writes.len(), 2);
        assert!(writes[0]
            .0
            .ends_with("/tmp/.be-uv-upd-1000/var/lib/void-update/state.json"));
        assert!(writes[1]
            .0
            .ends_with("/tmp/.be-uv-upd-1000/var/lib/void-update/candidate"));
        assert_eq!(writes[1].1, "uv-upd-1000\ndefault\n");
        // The candidate's state view must say `activated` so confirm() is
        // legal when the candidate boots.
        let cand: UpdateState = serde_json::from_str(&writes[0].1).expect("candidate state json");
        assert_eq!(cand.phase, Phase::Activated);
        assert_eq!(cand.stable_be, "default");
        assert_eq!(cand.candidate_be.as_deref(), Some("uv-upd-1000"));

        // State persisted in the running BE: armed with the right BEs.
        let st = UpdateState::load(&state_path(&dir)).expect("state saved");
        assert_eq!(st.phase, Phase::Armed);
        assert_eq!(st.stable_be, "default");
        assert_eq!(st.candidate_be.as_deref(), Some("uv-upd-1000"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_os_mode_uses_freebsd_update() {
        let mut ex = RecordingExecutor::new();
        script_full_prepare(&mut ex, 2_000);
        let dir = tmp_state_dir("os");
        prepare(&mut ex, &dir, PatchMode::Os, 2_000).expect("prepare succeeds");
        let calls = ex.calls.borrow();
        let has_os_patch = calls
            .iter()
            .any(|a| {
                strs(a) == vec!["freebsd-update", "-b", "/tmp/.be-uv-upd-2000", "fetch", "install"]
            });
        assert!(has_os_patch, "os-mode patch step missing: {calls:?}");
        assert!(!calls.iter().any(|a| {
            strs(a) == vec!["pkg", "-c", "/tmp/.be-uv-upd-2000", "upgrade", "-y"]
        }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_failure_marks_failed_and_leaves_running_system_alone() {
        let mut ex = RecordingExecutor::new();
        script_full_prepare(&mut ex, 3_000);
        ex.fail_on
            .push("pkg -c /tmp/.be-uv-upd-3000 upgrade -y".to_string());
        let dir = tmp_state_dir("fail");

        let err = prepare(&mut ex, &dir, PatchMode::Pkg, 3_000).expect_err("must fail");
        assert!(err.contains("patch step failed"), "{err}");
        // No activation and no flag file were ever produced.
        let calls = ex.calls.borrow();
        assert!(!calls.iter().any(|a| a.first().map(String::as_str) == Some("bectl")
            && a.get(1).map(String::as_str) == Some("activate")));
        let writes = ex.writes.borrow();
        assert!(writes.is_empty(), "nothing should be written: {writes:?}");
        let st = UpdateState::load(&state_path(&dir)).expect("state saved");
        assert_eq!(st.phase, Phase::Failed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_refuses_to_rerun_while_armed() {
        let mut ex = RecordingExecutor::new();
        script_full_prepare(&mut ex, 4_000);
        let dir = tmp_state_dir("rerun");
        prepare(&mut ex, &dir, PatchMode::Pkg, 4_000).expect("first prepare");
        let calls_before = ex.calls.borrow().len();
        let err = prepare(&mut ex, &dir, PatchMode::Pkg, 4_100)
            .expect_err("second prepare must refuse");
        assert!(err.contains("requires phase idle"), "{err}");
        assert_eq!(ex.calls.borrow().len(), calls_before, "no commands ran");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review finding H2: after a successful update + confirm, prepare used
    /// to refuse forever (nothing ran Activated→Confirmed→Idle). The full
    /// cycle must now close cleanly and allow a fresh prepare.
    #[test]
    fn full_cycle_prepare_activate_confirm_and_prepare_again() {
        let mut ex = RecordingExecutor::new();
        script_full_prepare(&mut ex, 7_000);
        let dir = tmp_state_dir("cycle");
        let (_stable, _cand) = prepare(&mut ex, &dir, PatchMode::Pkg, 7_000).expect("prepare");
        activate(&mut ex, &dir).expect("activate");

        // --- simulate the reboot into the candidate: materialize the files
        // prepare() wrote into the candidate mount into a fresh state dir.
        let cand_dir = tmp_state_dir("cycle-cand");
        {
            let writes = ex.writes.borrow();
            for (path, content) in writes.iter() {
                let name = Path::new(path)
                    .file_name()
                    .expect("path has file name")
                    .to_str()
                    .expect("utf8");
                std::fs::write(cand_dir.join(name), content).expect("materialize candidate file");
            }
        }
        // The candidate view must be armed and `activated`.
        let flag = std::fs::read_to_string(cand_dir.join("candidate")).expect("flag");
        assert_eq!(flag, "uv-upd-7000\ndefault\n");
        let cand_state = UpdateState::load(&state_path(&cand_dir)).expect("candidate state");
        assert_eq!(cand_state.phase, Phase::Activated);

        // The rc script runs `void-update confirm` inside the candidate.
        let mut ex2 = RecordingExecutor::new();
        let confirmed = confirm(&mut ex2, &cand_dir).expect("confirm");
        assert_eq!(confirmed, "uv-upd-7000");
        {
            let calls = ex2.calls.borrow();
            assert_eq!(
                calls.last().map(|v| strs(v)),
                Some(vec!["bectl", "activate", "uv-upd-7000"]),
                "confirm promotes permanently (no -t)"
            );
        }
        let writes = ex2.writes.borrow();
        assert_eq!(writes.last().expect("flag cleared").1, FLAG_CLEARED);
        let st = UpdateState::load(&state_path(&cand_dir)).expect("state");
        assert_eq!(st.phase, Phase::Idle, "cycle closed on the candidate side");

        // The OLD BE carries phase=activated (activate() ran there); prepare
        // must normalize that stale phase instead of refusing forever.
        let st_old = UpdateState::load(&state_path(&dir)).expect("old state");
        assert_eq!(st_old.phase, Phase::Activated);
        let mut ex3 = RecordingExecutor::new();
        script_full_prepare(&mut ex3, 8_000);
        prepare(&mut ex3, &dir, PatchMode::Pkg, 8_000).expect("prepare after stale activated");
        let st2 = UpdateState::load(&state_path(&dir)).expect("state");
        assert_eq!(st2.phase, Phase::Armed);
        let notes: Vec<&str> = st2.history.iter().map(|t| t.note.as_str()).collect();
        assert!(
            notes
                .iter()
                .any(|n| n.contains("stale activated state normalized")),
            "normalization must be journaled honestly: {notes:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cand_dir);
    }

    /// Review finding H2 (rollback half): the rc-script rollback inside a
    /// failed candidate lands the candidate state on idle AND the manual
    /// rollback in the old BE clears a stale activated phase.
    #[test]
    fn rollback_closes_the_cycle_from_activated() {
        let mut ex = RecordingExecutor::new();
        script_full_prepare(&mut ex, 9_000);
        let dir = tmp_state_dir("rb");
        prepare(&mut ex, &dir, PatchMode::Pkg, 9_000).expect("prepare");
        activate(&mut ex, &dir).expect("activate");
        let target = rollback(&mut ex, &dir, None).expect("rollback");
        assert_eq!(target, "default");
        let st = UpdateState::load(&state_path(&dir)).expect("state");
        assert_eq!(st.phase, Phase::Idle);
        // And prepare works again without inventing a fresh state file.
        let mut ex2 = RecordingExecutor::new();
        script_full_prepare(&mut ex2, 10_000);
        prepare(&mut ex2, &dir, PatchMode::Pkg, 10_000).expect("prepare after rollback");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn confirm_rejects_wrong_phase_and_hostile_names() {
        let dir = tmp_state_dir("confirm-guard");
        let mut ex = RecordingExecutor::new();
        // No state at all.
        assert!(confirm(&mut ex, &dir).is_err());
        // A state that never reached activated (candidate present, phase idle).
        let mut s = UpdateState::new("default", "pkg");
        s.candidate_be = Some("uv-upd-1".to_string());
        s.save(&state_path(&dir)).expect("save");
        let err = confirm(&mut ex, &dir).expect_err("must refuse");
        assert!(err.contains("requires phase activated"), "{err}");
        // No candidate at all also refuses.
        let s2 = UpdateState::new("default", "pkg");
        s2.save(&state_path(&dir)).expect("save");
        let err = confirm(&mut ex, &dir).expect_err("must refuse");
        assert!(err.contains("no candidate BE"), "{err}");
        // Activated but hostile candidate name.
        let s3 = UpdateState::for_candidate("default", "../../evil", "pkg");
        s3.save(&state_path(&dir)).expect("save");
        let err = confirm(&mut ex, &dir).expect_err("must refuse");
        assert!(err.contains("charset guard"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn activate_is_temporary_and_rollback_is_permanent() {
        let mut ex = RecordingExecutor::new();
        script_full_prepare(&mut ex, 5_000);
        let dir = tmp_state_dir("activate");
        prepare(&mut ex, &dir, PatchMode::Pkg, 5_000).expect("prepare");

        let cand = activate(&mut ex, &dir).expect("activate");
        assert_eq!(cand, "uv-upd-5000");
        {
            let calls = ex.calls.borrow();
            assert_eq!(
                calls.last().map(|v| strs(v)),
                Some(vec!["bectl", "activate", "-t", "uv-upd-5000"])
            );
        }
        let st = UpdateState::load(&state_path(&dir)).expect("state");
        assert_eq!(st.phase, Phase::Activated);

        let target = rollback(&mut ex, &dir, None).expect("rollback");
        assert_eq!(target, "default");
        {
            let calls = ex.calls.borrow();
            assert_eq!(
                calls.last().map(|v| strs(v)),
                Some(vec!["bectl", "activate", "default"])
            );
        }
        let writes = ex.writes.borrow();
        let last_flag = writes.last().expect("flag write").1.clone();
        assert_eq!(last_flag, FLAG_CLEARED);
        let st = UpdateState::load(&state_path(&dir)).expect("state");
        assert_eq!(st.phase, Phase::Idle);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rollback_rejects_hostile_be_names() {
        let mut ex = RecordingExecutor::new();
        script_full_prepare(&mut ex, 6_000);
        let dir = tmp_state_dir("guard");
        prepare(&mut ex, &dir, PatchMode::Pkg, 6_000).expect("prepare");
        let err = rollback(&mut ex, &dir, Some("../../evil")).expect_err("must refuse");
        assert!(err.contains("charset guard"), "{err}");
        assert!(safe_be_name("uv-upd-1.2_3"));
        assert!(!safe_be_name(""));
        assert!(!safe_be_name(".hidden"));
        assert!(!safe_be_name("a b"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
