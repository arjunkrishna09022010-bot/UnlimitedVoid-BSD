//! void-snap — the UnlimitedVoid snapshot/replication CLI.
//!
//! Exit codes:
//!   0  success (or clean no-op / not-due)
//!   1  usage / policy / config error
//!   2  operation failed mid-run (snapshot exists? transfer failed? prune aborted?)
//!   3  refused by a safety gate (non-FreeBSD host, missing --yes)

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use void_snap::executor::{Executor, RealExecutor};
use void_snap::policy::{
    collect_from_list_output, decide, load_policy, PrunePlan, SnapshotRec,
};
use void_snap::restore::{default_restore_mountpoint, execute_restore, plan_restore};
use void_snap::schedule::{is_due, Due};
use void_snap::send::{execute_send, parse_target, plan_send};
use void_snap::{catalog, make_snapshot_name, now_epoch, parse_snapshot_name_with};

#[derive(Parser)]
#[command(
    name = "void-snap",
    version,
    about = "UnlimitedVoid BSD scheduled snapshots, retention, clones and replication",
    long_about = "void-snap implements blueprint Stage 3: scheduled ZFS snapshots with a \
                  retention policy, zero-copy workspace clones, safe restore \
                  (clone-then-mount, never rollback) and resumable zfs send|receive \
                  replication. Pruning only ever deletes snapshots whose names carry the \
                  configured prefix and parse as void-snap names; foreign snapshots, \
                  future-dated snapshots and the newest snapshot are always kept."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Create one snapshot of a dataset now
    Snap {
        #[arg(long)]
        dataset: String,
        /// Snapshot kind embedded in the name (auto|manual)
        #[arg(long, default_value = "auto")]
        kind: String,
    },
    /// List a dataset's snapshots, marking which are ours
    List {
        #[arg(long)]
        dataset: String,
    },
    /// Schedule tick: snapshot if due, then apply the retention policy
    Run {
        #[arg(long)]
        policy: PathBuf,
        /// Execute the deletions (without this: plan only)
        #[arg(long)]
        yes: bool,
    },
    /// Apply the retention policy (plan only without --yes)
    Prune {
        #[arg(long)]
        policy: PathBuf,
        /// Execute the deletions (without this: plan only)
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Zero-copy clone of a snapshot into a new dataset (workspaces)
    Clone {
        /// Full snapshot name DATASET@NAME
        #[arg(long)]
        snapshot: String,
        #[arg(long)]
        target: String,
        #[arg(long)]
        mountpoint: String,
    },
    /// Safe restore: clone a snapshot and mount it read/write for copy-back;
    /// the live dataset is never touched (no zfs rollback)
    Restore {
        /// Full snapshot name DATASET@NAME
        #[arg(long)]
        snapshot: String,
        #[arg(long)]
        target: String,
        #[arg(long)]
        mountpoint: Option<String>,
    },
    /// Replicate a snapshot: --to file:PATH or ssh://HOST/DATASET
    Send {
        #[arg(long)]
        snapshot: String,
        /// Send an INCREMENTAL stream from this earlier snapshot of the SAME
        /// dataset (zfs send -I) instead of a full stream
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: String,
        /// Resume an interrupted ssh:// receive instead of a fresh send
        #[arg(long)]
        resume_token: Option<String>,
    },
    /// Resume an interrupted ssh:// replication from its receive-side token
    Resume {
        #[arg(long)]
        token: String,
        #[arg(long)]
        to: String,
    },
    /// Query the receive-side resume token of a local dataset
    ResumeToken {
        #[arg(long)]
        dataset: String,
    },
}

fn main() {
    let cli = Cli::parse();
    let code = match cli.cmd {
        Commands::Snap { dataset, kind } => cmd_snap(&RealExecutor, &dataset, &kind),
        Commands::List { dataset } => cmd_list(&RealExecutor, &dataset),
        Commands::Run { policy, yes } => cmd_run(&RealExecutor, &policy, yes),
        Commands::Prune {
            policy,
            yes,
            json,
        } => cmd_prune(&RealExecutor, &policy, yes, json),
        Commands::Clone {
            snapshot,
            target,
            mountpoint,
        } => cmd_restore(&RealExecutor, &snapshot, &target, Some(&mountpoint), "clone"),
        Commands::Restore {
            snapshot,
            target,
            mountpoint,
        } => cmd_restore(
            &RealExecutor,
            &snapshot,
            &target,
            mountpoint.as_deref(),
            "restore",
        ),
        Commands::Send {
            snapshot,
            from,
            to,
            resume_token,
        } => cmd_send(&RealExecutor, Some(snapshot.as_str()), &to, resume_token, from),
        Commands::Resume { token, to } => {
            cmd_send(&RealExecutor, None, &to, Some(token), None)
        }
        Commands::ResumeToken { dataset } => cmd_resume_token(&RealExecutor, &dataset),
    };
    std::process::exit(code);
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Print an error and map it to an exit code by its nature.
fn bail(msg: &str, code: i32) -> i32 {
    eprintln!("ERROR: {msg}");
    code
}

fn collect_live(exec: &dyn Executor, dataset: &str) -> Result<Vec<SnapshotRec>, i32> {
    let out = exec
        .run(&catalog::zfs_list_snapshots_parseable(dataset))
        .and_then(|o| o.require("zfs list"))
        .map_err(|e| bail(&e, 2))?;
    let (recs, warnings) = collect_from_list_output(&out.stdout, void_snap::SNAP_PREFIX)
        .map_err(|e| bail(&e, 2))?;
    for w in warnings {
        eprintln!("WARNING: {w}");
    }
    Ok(recs)
}

fn print_prune_plan(dataset: &str, plan: &PrunePlan) {
    println!(
        "{dataset}: keep {} / delete {} / foreign {} / future {}",
        plan.keep.len(),
        plan.delete.len(),
        plan.foreign.len(),
        plan.future.len()
    );
    if !plan.future.is_empty() {
        for r in &plan.future {
            println!("future (kept, clock skew): {}", r.full);
        }
    }
    for r in &plan.delete {
        println!("DELETE {}", r.full);
    }
}

/// Execute the delete list with abort-on-first-failure, plus an independent
/// re-check of every name right before spawning (defense in depth: the
/// engine is safe, the executor is still guarded).
fn execute_deletes(exec: &dyn Executor, plan: &PrunePlan) -> Result<(), i32> {
    for rec in &plan.delete {
        if parse_snapshot_name_with(&rec.short, void_snap::SNAP_PREFIX).is_none() {
            return Err(bail(
                &format!(
                    "internal safety check failed: {} is not a void-snap name; \\
                     refusing to delete",
                    rec.full
                ),
                3,
            ));
        }
        let argv = catalog::zfs_destroy_snapshot(&rec.full);
        exec.run(&argv)
            .and_then(|o| o.require(&format!("zfs destroy {}", rec.full)))
            .map_err(|e| bail(&e, 2))?;
        println!("deleted {}", rec.full);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Command handlers
// ---------------------------------------------------------------------------

fn cmd_snap(exec: &dyn Executor, dataset: &str, kind: &str) -> i32 {
    if !matches!(kind, "auto" | "manual") {
        return bail("--kind must be 'auto' or 'manual'", 1);
    }
    if let Err(e) = RealExecutor::gate("snapshot a dataset") {
        return bail(&e, 3);
    }
    let name = make_snapshot_name(kind);
    let argv = catalog::zfs_snapshot_one(dataset, &name);
    match exec.run(&argv).and_then(|o| o.require("zfs snapshot")) {
        Ok(_) => {
            println!("{dataset}@{name}");
            0
        }
        Err(e) => bail(
            &format!("{e} (a snapshot with this second-resolution name may already exist; \
                      re-run in a second)"),
            2,
        ),
    }
}

fn cmd_list(exec: &dyn Executor, dataset: &str) -> i32 {
    if let Err(e) = RealExecutor::gate("list snapshots") {
        return bail(&e, 3);
    }
    match collect_live(exec, dataset) {
        Ok(recs) => {
            for r in &recs {
                let tag = if parse_snapshot_name_with(&r.short, void_snap::SNAP_PREFIX).is_some()
                {
                    "ours "
                } else {
                    "foreign"
                };
                println!("{}\t{}\t{}", tag, r.full, r.epoch);
            }
            0
        }
        Err(code) => code,
    }
}

fn cmd_run(exec: &dyn Executor, policy_path: &std::path::Path, yes: bool) -> i32 {
    let policy = match load_policy(policy_path) {
        Ok(p) => p,
        Err(e) => return bail(&e, 1),
    };
    if let Err(e) = RealExecutor::gate("run the snapshot schedule") {
        return bail(&e, 3);
    }
    let recs = match collect_live(exec, &policy.dataset) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let now = now_epoch();

    // 1. Snapshot if due.
    let last_auto = recs
        .iter()
        .filter(|r| {
            matches!(
                parse_snapshot_name_with(&r.short, &policy.prefix),
                Some((ref k, _)) if k == "auto"
            )
        })
        .map(|r| r.epoch)
        .max();
    match is_due(last_auto, now, policy.schedule_minutes) {
        Ok(Due::Yes) => {
            let name = make_snapshot_name("auto");
            let argv = catalog::zfs_snapshot_one(&policy.dataset, &name);
            if let Err(e) =
                exec.run(&argv).and_then(|o| o.require("zfs snapshot")).map(|_| ())
            {
                return bail(&e, 2);
            }
            println!("snapshot created: {}@{}", policy.dataset, name);
        }
        Ok(Due::No {
            next_due_epoch,
        }) => {
            let wait = next_due_epoch - now;
            println!("not due; next auto snapshot in ~{wait}s");
        }
        Err(e) => return bail(&e, 1),
    }

    // 2. Prune per policy (re-decide including any snapshot just taken).
    let recs = match collect_live(exec, &policy.dataset) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let plan = match decide(recs, &policy, now) {
        Ok(p) => p,
        Err(e) => return bail(&e, 1),
    };
    print_prune_plan(&policy.dataset, &plan);
    if plan.delete.is_empty() {
        return 0;
    }
    if !yes {
        println!("plan only; re-run with --yes to delete");
        return 0;
    }
    match execute_deletes(exec, &plan) {
        Ok(()) => 0,
        Err(code) => code,
    }
}

fn cmd_prune(exec: &dyn Executor, policy_path: &std::path::Path, yes: bool, json: bool) -> i32 {
    let policy = match load_policy(policy_path) {
        Ok(p) => p,
        Err(e) => return bail(&e, 1),
    };
    if let Err(e) = RealExecutor::gate("prune snapshots") {
        return bail(&e, 3);
    }
    let recs = match collect_live(exec, &policy.dataset) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let plan = match decide(recs, &policy, now_epoch()) {
        Ok(p) => p,
        Err(e) => return bail(&e, 1),
    };
    if json {
        let out = serde_json::json!({
            "dataset": policy.dataset,
            "keep": plan.keep.iter().map(|r| r.full.clone()).collect::<Vec<_>>(),
            "delete": plan.delete.iter().map(|r| r.full.clone()).collect::<Vec<_>>(),
            "foreign_count": plan.foreign.len(),
            "future": plan.future.iter().map(|r| r.full.clone()).collect::<Vec<_>>(),
        });
        println!("{out}");
    } else {
        print_prune_plan(&policy.dataset, &plan);
    }
    if plan.delete.is_empty() {
        return 0;
    }
    if !yes {
        println!("plan only; re-run with --yes to delete");
        return 0;
    }
    match execute_deletes(exec, &plan) {
        Ok(()) => 0,
        Err(code) => code,
    }
}

fn cmd_restore(
    exec: &dyn Executor,
    snapshot: &str,
    target: &str,
    mountpoint: Option<&str>,
    label: &str,
) -> i32 {
    if let Err(e) = RealExecutor::gate(label) {
        return bail(&e, 3);
    }
    let mp = mountpoint
        .map(|s| s.to_string())
        .unwrap_or_else(default_restore_mountpoint);
    let plan = match plan_restore(snapshot, target, &mp) {
        Ok(p) => p,
        Err(e) => return bail(&e, 1),
    };
    match execute_restore(&plan, exec) {
        Ok(()) => 0,
        Err(e) => bail(&e, 2),
    }
}

fn cmd_send(
    exec: &dyn Executor,
    snapshot: Option<&str>,
    to: &str,
    resume_token: Option<String>,
    incremental_from: Option<String>,
) -> i32 {
    if let Err(e) = RealExecutor::gate("replicate a snapshot") {
        return bail(&e, 3);
    }
    let target = match parse_target(to) {
        Ok(t) => t,
        Err(e) => return bail(&e, 1),
    };
    let plan = match plan_send(
        snapshot,
        &target,
        resume_token.as_deref(),
        incremental_from.as_deref(),
    ) {
        Ok(p) => p,
        Err(e) => return bail(&e, 1),
    };
    match execute_send(&plan, exec) {
        Ok(()) => {
            println!("UV-SNAP-SEND-DONE");
            0
        }
        Err(e) => bail(&e, 2),
    }
}

fn cmd_resume_token(exec: &dyn Executor, dataset: &str) -> i32 {
    if let Err(e) = RealExecutor::gate("query the resume token") {
        return bail(&e, 3);
    }
    match void_snap::send::query_resume_token(exec, dataset) {
        Ok(Some(tok)) => {
            println!("{tok}");
            0
        }
        Ok(None) => {
            println!("no interrupted receive for {dataset} (or the idle-value guess is \
                      wrong — verify the receive_resume_token property per docs/STAGE-03.md)");
            0
        }
        Err(e) => bail(&e, 2),
    }
}
