//! Safe restore: clone-then-mount, never rollback.
//!
//! Blueprint Stage 3 requires "a restore test". The design decision matters:
//! `zfs rollback` rewrites the live dataset in place — one bug or one wrong
//! argument and the operator's current data is gone, which is exactly what
//! this project promises never to do ("nothing you do is permanent"). So v1
//! restore is:
//!
//!   zfs clone <ds>@<snap> <restore-ds>     # zero copy, instant
//!   zfs set mountpoint=<path> <restore-ds>
//!   zfs mount <restore-ds>
//!
//! The operator reads the old files under `<path>`, copies back whatever is
//! needed, then destroys the clone deliberately. Nothing on the live dataset
//! is ever mutated. The integration test asserts no `rollback` or `destroy`
//! argv is ever produced by this module.

use crate::catalog;
use crate::executor::Executor;

#[derive(Debug)]
pub struct RestorePlan {
    pub snapshot_full: String,
    pub target: String,
    pub mountpoint: String,
    pub argvs: Vec<Vec<String>>,
}

/// Default restore mountpoint: /uv-restore/<UTC timestamp> — unique per run,
/// never inside a home directory.
pub fn default_restore_mountpoint() -> String {
    format!(
        "/uv-restore/{}",
        chrono::Utc::now().format(crate::NAME_FMT)
    )
}

/// Mountpoints that must never be used as a restore target (review finding
/// M15: any absolute path was accepted, including /). A clone mounted over a
/// system directory would shadow live system files — exactly the class of
/// accident this module exists to prevent.
const FORBIDDEN_MOUNTPOINTS: [&str; 17] = [
    "/", "/bin", "/boot", "/dev", "/etc", "/home", "/lib", "/libexec",
    "/media", "/mnt", "/proc", "/root", "/sbin", "/sys", "/tmp", "/usr",
    "/var",
];

fn valid_restore_mountpoint(mp: &str) -> Result<(), String> {
    if !mp.starts_with('/') {
        return Err(format!("mountpoint {mp:?} must be an absolute path"));
    }
    if mp.split_whitespace().count() != 1 {
        return Err(format!("mountpoint {mp:?} must not contain whitespace"));
    }
    if FORBIDDEN_MOUNTPOINTS.contains(&mp) {
        return Err(format!(
            "mountpoint {mp:?} is a system path; restores must go under a dedicated \\
             directory (default: /uv-restore/<ts>)"
        ));
    }
    if mp.split('/').any(|c| c == "..") {
        return Err(format!("mountpoint {mp:?} must not contain '..'"));
    }
    if mp.matches('/').count() < 2 {
        return Err(format!(
            "mountpoint {mp:?} must be at least two levels deep (e.g. /uv-restore/<ts>)"
        ));
    }
    Ok(())
}

/// Validate inputs and build the argv sequence.
pub fn plan_restore(
    snapshot_full: &str,
    target: &str,
    mountpoint: &str,
) -> Result<RestorePlan, String> {
    let (origin, short) = snapshot_full
        .rsplit_once('@')
        .ok_or_else(|| format!("snapshot {snapshot_full:?} must be of the form DATASET@NAME"))?;
    if origin.is_empty() || short.is_empty() {
        return Err(format!("snapshot {snapshot_full:?} has empty halves"));
    }
    if target == origin {
        return Err(format!(
            "clone target {target:?} must differ from the origin dataset {origin:?} — \\
             cloning over the origin is how live data gets destroyed"
        ));
    }
    if target.contains(['@', '#']) {
        return Err(format!(
            "clone target {target:?} must not contain '@' or '#' (it is a filesystem name)"
        ));
    }
    valid_restore_mountpoint(mountpoint)?;
    Ok(RestorePlan {
        snapshot_full: snapshot_full.to_string(),
        target: target.to_string(),
        mountpoint: mountpoint.to_string(),
        argvs: vec![
            catalog::zfs_clone(snapshot_full, target),
            catalog::zfs_set_mountpoint(target, mountpoint),
            catalog::zfs_mount(target),
        ],
    })
}

/// Execute the plan sequentially; abort on the first failure. If the clone
/// succeeded but a later step failed, the message names the dataset to clean
/// up (we never auto-destroy anything).
pub fn execute_restore(plan: &RestorePlan, exec: &dyn Executor) -> Result<(), String> {
    println!(
        "restore plan: clone {} -> {} at {}",
        plan.snapshot_full, plan.target, plan.mountpoint
    );
    let labels = [
        format!("zfs clone {}", plan.snapshot_full),
        format!("zfs set mountpoint={} {}", plan.mountpoint, plan.target),
        format!("zfs mount {}", plan.target),
    ];
    for (argv, label) in plan.argvs.iter().zip(labels.iter()) {
        exec.run(argv)?.require(label)?;
    }
    println!(
        "restore mounted. Old files are under {}. The LIVE dataset was never touched. \\
         When finished, remove the clone yourself:\n  zfs unmount {mp} && zfs destroy {t}",
        plan.mountpoint,
        mp = plan.mountpoint,
        t = plan.target
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::ScriptedExecutor;

    #[test]
    fn plan_validates_inputs() {
        assert!(plan_restore("zroot/home", "zroot/restore", "/mp").is_err());
        assert!(plan_restore("zroot/home@s1", "zroot/home", "/mp").is_err());
        assert!(plan_restore("zroot/home@s1", "zroot/restore@s", "/mp").is_err());
        assert!(plan_restore("zroot/home@s1", "zroot/restore", "relative").is_err());
        assert!(plan_restore("zroot/home@s1", "zroot/restore", "/mp with space").is_err());
        assert!(plan_restore("zroot/home@s1", "zroot/restore", "/uv-restore/x").is_ok());
    }

    /// Review finding M15: system paths must be refused as restore
    /// mountpoints.
    #[test]
    fn system_mountpoints_are_refused() {
        for mp in ["/", "/etc", "/usr", "/var", "/tmp", "/home", "/root", "/boot"] {
            assert!(
                plan_restore("zroot/home@s1", "zroot/restore", mp).is_err(),
                "{mp} must be refused"
            );
        }
        assert!(plan_restore("zroot/home@s1", "zroot/restore", "/etc/../somewhere").is_err());
        assert!(plan_restore("zroot/home@s1", "zroot/restore", "/single").is_err());
        assert!(plan_restore("zroot/home@s1", "zroot/restore", "/srv/restore/x").is_ok());
    }

    #[test]
    fn default_mountpoint_format() {
        let mp = default_restore_mountpoint();
        assert!(mp.starts_with("/uv-restore/"));
        let rest = mp.trim_start_matches("/uv-restore/");
        assert_eq!(rest.len(), 15, "YYYYMMDDTHHMMSS = 15 chars: {rest}");
        assert!(rest.chars().all(|c| c.is_ascii_digit() || c == 'T'));
    }

    /// THE restore test (blueprint Stage 3): exact argv sequence, and proof
    /// that no destructive command is ever produced.
    #[test]
    fn restore_clones_and_mounts_never_rolls_back() {
        let plan = plan_restore(
            "zroot/home@uv-auto-20260101T010000",
            "zroot/restore-test",
            "/uv-restore/test",
        )
        .expect("plan ok");
        let ex = ScriptedExecutor::new();
        execute_restore(&plan, &ex).expect("executes");

        let calls = ex.calls_snapshot();
        assert_eq!(
            calls,
            vec![
                vec![
                    "zfs".to_string(),
                    "clone".to_string(),
                    "zroot/home@uv-auto-20260101T010000".to_string(),
                    "zroot/restore-test".to_string(),
                ],
                vec![
                    "zfs".to_string(),
                    "set".to_string(),
                    "mountpoint=/uv-restore/test".to_string(),
                    "zroot/restore-test".to_string(),
                ],
                vec![
                    "zfs".to_string(),
                    "mount".to_string(),
                    "zroot/restore-test".to_string(),
                ],
            ]
        );
        // The whole point: nothing destructive, nothing that rewrites the
        // live dataset.
        for argv in &calls {
            for word in argv {
                assert!(word != "rollback" && word != "destroy", "argv={argv:?}");
            }
        }
    }

    #[test]
    fn clone_failure_stops_everything() {
        let plan = plan_restore(
            "zroot/home@uv-auto-20260101T010000",
            "zroot/restore-test",
            "/uv-restore/test",
        )
        .expect("plan ok");
        let mut ex = ScriptedExecutor::new();
        ex.fail_on
            .push("zfs clone zroot/home@uv-auto-20260101T010000 zroot/restore-test".to_string());
        let err = execute_restore(&plan, &ex).expect_err("must abort");
        assert!(err.contains("zfs clone"), "{err}");
        assert_eq!(ex.calls_snapshot().len(), 1, "set/mount must not run");
    }
}
