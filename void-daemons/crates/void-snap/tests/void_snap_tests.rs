//! Integration tests for void-snap orchestration, run entirely on the
//! ScriptedExecutor — they prove WHICH argvs the tool would issue, in what
//! order, and how it aborts. They do not prove ZFS accepts those argvs (that
//! is the FreeBSD-host checklist in docs/STAGE-03.md).
//!
//! Blueprint-mandated tests live here:
//! * the retention-policy test: `prune_orchestration_*`
//! * the restore test: `restore_*`

use void_snap::executor::{Executor, ScriptedExecutor};
use void_snap::policy::{
    collect_from_list_output, decide, KeepCounts, Policy, SnapshotRec,
};

fn policy_for(dataset: &str, hourly: u32) -> Policy {
    Policy {
        dataset: dataset.to_string(),
        schedule_minutes: 60,
        keep: KeepCounts {
            hourly,
            daily: 0,
            weekly: 0,
            monthly: 0,
        },
        prefix: void_snap::SNAP_PREFIX.to_string(),
    }
}

/// Fixture listing: three of our snapshots + two foreign ones, epochs taken
/// from the names themselves (as live collection would produce with -Hp).
fn listing() -> String {
    let e = |name: &str| {
        let (_, epoch) = void_snap::parse_snapshot_name(name).expect("fixture names parse");
        format!("zroot/home@{name}\t{epoch}\n")
    };
    format!(
        "{}{}{}",
        e("uv-auto-20260101T010000"),
        e("uv-auto-20260101T020000"),
        e("uv-auto-20260101T030000")
    ) + "zroot/home@manualsnap\t1767225600\nzroot/home@other-20260101T000000\t1\n"
}

/// THE retention-policy test (blueprint Stage 3): full orchestration — list,
/// decide, and delete exactly the policy-selected snapshots, aborting on the
/// first failed destroy and never touching foreign snapshots.
#[test]
fn prune_orchestration_deletes_only_policy_picks_and_aborts_on_failure() {
    let policy = policy_for("zroot/home", 1); // hourly=1: keep only the newest bucket
    let listing = listing();

    let mut ex = ScriptedExecutor::new();
    let list_argv = void_snap::catalog::zfs_list_snapshots_parseable("zroot/home");
    let list_key = ScriptedExecutor::argv_key(&list_argv);
    ex.outputs.push((list_key.clone(), listing.clone()));
    // The second destroy executed (010000) is scripted to fail.
    ex.fail_on
        .push("zfs destroy zroot/home@uv-auto-20260101T010000".to_string());

    // Collect exactly the way the CLI does: list through the executor, then
    // parse its stdout, then decide.
    let out = ex.run(&list_argv).and_then(|o| o.require("zfs list")).expect("list ok");
    let (recs, warnings) =
        collect_from_list_output(&out.stdout, &policy.prefix).expect("listing parses");
    assert!(warnings.is_empty(), "{warnings:?}");
    let plan = decide(recs, &policy, i64::MAX).expect("decides");
    assert_eq!(plan.delete.len(), 2, "delete={:?}", plan.delete);
    assert_eq!(plan.foreign.len(), 2);

    // Execute: first delete succeeds, second fails, nothing runs after.
    let mut result: Result<(), String> = Ok(());
    for rec in &plan.delete {
        let argv = void_snap::catalog::zfs_destroy_snapshot(&rec.full);
        result = ex.run(&argv).and_then(|o| o.require("zfs destroy").map(|_| ()));
        if result.is_err() {
            break;
        }
    }
    assert!(result.is_err(), "the scripted failure must abort the loop");

    let calls = ex.calls_snapshot();
    // Exactly: list, destroy(020000), destroy(010000) — then stop. Under
    // hourly=1 the newest bucket (030000) is KEPT, so deletes are 020000 and
    // 010000, newest first.
    assert_eq!(calls.len(), 3, "calls={calls:?}");
    assert_eq!(calls[0], list_argv);
    assert_eq!(
        calls[1],
        vec!["zfs", "destroy", "zroot/home@uv-auto-20260101T020000"]
    );
    assert_eq!(
        calls[2],
        vec!["zfs", "destroy", "zroot/home@uv-auto-20260101T010000"]
    );
    // Foreign snapshots never appear in any argv.
    for argv in &calls {
        let joined = argv.join(" ");
        assert!(!joined.contains("manualsnap"), "{joined}");
        assert!(!joined.contains("other-"), "{joined}");
    }
}

#[test]
fn prune_happy_path_runs_every_delete() {
    let policy = policy_for("zroot/home", 1);
    let mut ex = ScriptedExecutor::new();
    let list_argv = void_snap::catalog::zfs_list_snapshots_parseable("zroot/home");
    let list_key = ScriptedExecutor::argv_key(&list_argv);
    ex.outputs.push((list_key.clone(), listing()));
    let out = ex
        .run(&list_argv)
        .and_then(|o| o.require("zfs list"))
        .expect("list ok");
    let (recs, _) = collect_from_list_output(&out.stdout, &policy.prefix).expect("parses");
    let plan = decide(recs, &policy, i64::MAX).expect("decides");
    for rec in &plan.delete {
        ex.run(&void_snap::catalog::zfs_destroy_snapshot(&rec.full))
            .and_then(|o| o.require("zfs destroy"))
            .expect("delete succeeds");
    }
    assert_eq!(ex.calls_snapshot().len(), 1 + plan.delete.len());
}

/// Cross-check: a record built from a foreign full name has an empty-ish
/// epoch until collection sets it, and stays foreign forever.
#[test]
fn foreign_records_cannot_be_promoted() {
    let mut rec = SnapshotRec::from_full("zroot/home@manualsnap").expect("@");
    rec.epoch = 12345;
    let policy = policy_for("zroot/home", 24);
    let plan = decide(vec![rec], &policy, i64::MAX).expect("decides");
    assert_eq!(plan.foreign.len(), 1);
    assert!(plan.delete.is_empty());
}

/// Minimal end-to-end shape check of the policy file format against the
/// committed example policy, so docs and code cannot drift silently.
#[test]
fn example_policy_file_parses() {
    let path = std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../etc/void-snap-policy.example.toml"
    ));
    let loaded = void_snap::policy::load_policy(path).expect("example policy must parse");
    assert_eq!(loaded.dataset, "zroot/home");
    assert_eq!(loaded.schedule_minutes, 60);
    assert_eq!(loaded.keep.hourly, 24);
}
