//! voidctl — the UnlimitedVoid declarative configuration CLI.
//!
//! Exit codes:
//!   0  success (or clean no-op)
//!   1  usage / config error
//!   2  apply failed mid-run (journal persisted; run `voidctl rollback`)
//!   3  rollback refused or failed

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use void_config::{parse, SystemConfig};
use voidctl::apply::{
    build_plan, print_plan, read_journal, run_apply, write_journal, ApplyRecord, DryRunExecutor,
    Executor,
};
use voidctl::diff::diff;
use voidctl::freebsd::{self, host_is_freebsd};
use voidctl::state::{load_state_json, DesiredState, ObservedState};
use voidctl::DEFAULT_CONFIG_PATH;

#[derive(Parser)]
#[command(
    name = "voidctl",
    version,
    about = "UnlimitedVoid BSD declarative configuration tool",
    long_about = "voidctl converges a FreeBSD workstation toward the desired state \
                  described in /etc/unlimitedvoid/system.toml. Every apply is \
                  preceded by a boot environment clone and a recursive ZFS \
                  snapshot; every run is journaled."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Parse and validate a system.toml
    Validate {
        #[arg(long, default_value = DEFAULT_CONFIG_PATH)]
        file: PathBuf,
    },
    /// Show what would change (needs --state FILE or --live)
    Diff {
        #[arg(long, default_value = DEFAULT_CONFIG_PATH)]
        file: PathBuf,
        /// Observed-state JSON snapshot (for offline/dry inspection)
        #[arg(long)]
        state: Option<PathBuf>,
        /// Collect observed state from the live system (FreeBSD only)
        #[arg(long)]
        live: bool,
        /// Emit changes as JSON
        #[arg(long)]
        json: bool,
    },
    /// Converge the system to the config (needs --state FILE or --live)
    Apply {
        #[arg(long, default_value = DEFAULT_CONFIG_PATH)]
        file: PathBuf,
        #[arg(long)]
        state: Option<PathBuf>,
        #[arg(long)]
        live: bool,
        /// Print the plan and run nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Inspect the last apply journal, optionally roll back to the pre-apply BE
    Rollback {
        #[arg(long)]
        journal: Option<PathBuf>,
        /// List every stored per-run journal instead of the latest one
        #[arg(long)]
        list: bool,
        /// Actually activate the pre-apply boot environment (FreeBSD only)
        #[arg(long)]
        yes: bool,
    },
    /// Prune old pre-apply boot environments, pool snapshots and journals
    /// (review finding M15: uv-apply-* artifacts accumulated forever)
    Gc {
        /// How many recent uv-apply-* generations to keep
        #[arg(long, default_value = "3")]
        keep: usize,
        /// Execute the deletions (without this: plan only)
        #[arg(long)]
        yes: bool,
    },
}

fn main() {
    let cli = Cli::parse();
    let code = match cli.cmd {
        Commands::Validate { file } => cmd_validate(&file),
        Commands::Diff {
            file,
            state,
            live,
            json,
        } => cmd_diff(&file, state, live, json),
        Commands::Apply {
            file,
            state,
            live,
            dry_run,
        } => cmd_apply(&file, state, live, dry_run),
        Commands::Rollback { journal, list, yes } => {
            if list {
                cmd_journal_list()
            } else {
                cmd_rollback(journal, yes)
            }
        }
        Commands::Gc { keep, yes } => cmd_gc(keep, yes),
    };
    std::process::exit(code);
}

fn load_config(path: &PathBuf) -> Result<SystemConfig, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    parse(&text).map_err(|e| format!("invalid config {}:\n{e}", path.display()))
}

fn resolve_observed(
    state: &Option<PathBuf>,
    live: bool,
    cfg: &SystemConfig,
) -> Result<ObservedState, String> {
    match (state, live) {
        (Some(p), false) => {
            let text =
                std::fs::read_to_string(p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
            load_state_json(&text)
        }
        (None, true) => {
            if !host_is_freebsd() {
                return Err(
                    "--live requires a FreeBSD host; on other systems use --state <file>".into(),
                );
            }
            let mut ex = freebsd::real_executor();
            freebsd::collect_live_state(cfg, &mut ex)
        }
        (Some(_), true) => Err("--state and --live are mutually exclusive".into()),
        (None, false) => Err(
            "need an observed state source: pass --state <file> (offline) or --live (FreeBSD)"
                .into(),
        ),
    }
}

fn cmd_validate(file: &PathBuf) -> i32 {
    match load_config(file) {
        Ok(cfg) => {
            println!(
                "OK: {} ({} packages, {} sysctl, {} loader, {} zfs datasets, {} domains)",
                file.display(),
                cfg.packages.install.len(),
                cfg.sysctl.len(),
                cfg.loader.len(),
                cfg.zfs.datasets.len(),
                cfg.domains.len()
            );
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn cmd_diff(file: &PathBuf, state: Option<PathBuf>, live: bool, json: bool) -> i32 {
    let cfg = match load_config(file) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let observed = match resolve_observed(&state, live, &cfg) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &observed);
    if json {
        match serde_json::to_string_pretty(&changes) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("serializing changes: {e}");
                return 1;
            }
        }
    } else if changes.is_empty() {
        println!("converged: no changes");
    } else {
        for c in &changes {
            println!("{c}");
        }
        println!("{} change(s) planned", changes.len());
    }
    0
}

fn cmd_apply(file: &PathBuf, state: Option<PathBuf>, live: bool, dry_run: bool) -> i32 {
    let cfg = match load_config(file) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let observed = match resolve_observed(&state, live, &cfg) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &observed);
    if changes.is_empty() {
        println!("already converged: nothing to do");
        return 0;
    }

    // Loader current text: read the real file when we can; when it does not
    // exist yet (fresh box, offline planning) treat it as empty and say so.
    let (loader_text, loader_note) = match std::fs::read_to_string(freebsd::DEFAULT_LOADER_CONF) {
        Ok(t) => (t, None),
        Err(_) => (
            String::new(),
            Some(format!(
                "note: {} not readable here; loader plan assumes an empty file",
                freebsd::DEFAULT_LOADER_CONF
            )),
        ),
    };
    let plan = build_plan(
        &cfg,
        &changes,
        &loader_text,
        freebsd::DEFAULT_LOADER_CONF,
        freebsd::PF_RULES_FILE,
        freebsd::SYSCTL_CONF,
    );
    print_plan(&plan);
    if let Some(n) = loader_note {
        println!("{n}");
    }

    if dry_run {
        println!("dry-run complete: nothing was changed");
        return 0;
    }

    // Review finding L16: real applies mutate the system and need root.
    if let Err(e) = freebsd::require_root(false) {
        eprintln!("voidctl apply: {e}");
        return 1;
    }

    // Review finding H6 honesty rule: on a non-FreeBSD host the executor
    // falls back to printing only; SAY so instead of printing "apply
    // complete" over a no-op.
    let mut ex: Box<dyn Executor> = if host_is_freebsd() {
        Box::new(freebsd::real_executor())
    } else {
        eprintln!(
            "voidctl: WARNING: this host is not FreeBSD — running in DRY-RUN \
             fallback; NOTHING will be modified"
        );
        Box::new(DryRunExecutor)
    };

    match run_apply(&plan, &mut *ex) {
        Ok(record) => {
            let journal = PathBuf::from(freebsd::JOURNAL_PATH);
            let per_run = per_run_journal_path(&record);
            let mut jerr = None;
            if let Err(e) = write_journal(&journal, &record) {
                jerr = Some(e);
            }
            if let Err(e) = write_journal(&per_run, &record) {
                jerr = Some(e);
            }
            match jerr {
                None => {
                    println!(
                        "apply complete: {} step(s); journal: {}",
                        record.steps.len(),
                        journal.display()
                    );
                    if record.steps.iter().any(|s| s.step == "loader") {
                        println!("NOTE: loader.conf changes take effect after reboot");
                    }
                    println!(
                        "NOTE: pre-apply artifacts ({}, snapshot {}@{}) are pruned by \
                         `voidctl gc`",
                        record.pre_be, record.pool, record.pre_snapshot
                    );
                    0
                }
                Some(e) => {
                    eprintln!("apply ran OK but journaling failed: {e}");
                    2
                }
            }
        }
        Err(failure) => {
            eprintln!("{failure}");
            let journal = PathBuf::from(freebsd::JOURNAL_PATH);
            if let Err(e) = write_journal(&journal, &failure.record) {
                eprintln!("(could not persist journal: {e})");
            } else {
                eprintln!("partial journal persisted: {}", journal.display());
            }
            eprintln!(
                "safety net in place: boot environment `{}` and snapshot {}@{} were taken. \
                 Run `voidctl rollback --yes` and reboot to return to the pre-apply state.",
                failure.record.pre_be, failure.record.pool, failure.record.pre_snapshot
            );
            2
        }
    }
}

fn per_run_journal_path(record: &ApplyRecord) -> PathBuf {
    PathBuf::from(freebsd::JOURNAL_DIR).join(format!("apply-{}.json", record.unix_ts))
}

/// `voidctl rollback --list`: every per-run journal on disk, newest first.
fn cmd_journal_list() -> i32 {
    let dir = PathBuf::from(freebsd::JOURNAL_DIR);
    let mut found = false;
    let mut entries: Vec<PathBuf> = match std::fs::read_dir(&dir) {
        Ok(rd) => rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().starts_with("apply-"))
                    .unwrap_or(false)
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    entries.sort();
    entries.reverse();
    for p in entries {
        match read_journal(&p) {
            Ok(r) => {
                found = true;
                println!(
                    "{}  ts={}  pre_be={}  steps={}",
                    p.display(),
                    r.unix_ts,
                    r.pre_be,
                    r.steps.len()
                );
            }
            Err(e) => eprintln!("{}: unreadable ({e})", p.display()),
        }
    }
    if !found {
        println!("no per-run journals under {}", dir.display());
    }
    0
}

/// `voidctl gc`: prune old pre-apply safety nets. Review finding M15: the
/// uv-apply-* boot environments, pool snapshots and journals accumulated
/// forever — void-snap correctly treats the names as foreign and keeps them,
/// so their OWNER prunes them. Default is plan-only; --yes on a FreeBSD host
/// with root actually deletes. UNVERIFIED(L1): bectl destroy, `zfs destroy
/// -r pool@name` (verify both on 14.x).
fn cmd_gc(keep: usize, yes: bool) -> i32 {
    if keep == 0 {
        eprintln!("voidctl gc: --keep must be >= 1");
        return 1;
    }
    if yes {
        if !host_is_freebsd() {
            eprintln!("refusing: --yes requires a FreeBSD host");
            return 3;
        }
        if let Err(e) = freebsd::require_root(false) {
            eprintln!("voidctl gc: {e}");
            return 3;
        }
    }

    // 1. Old pre-apply boot environments.
    let mut ex = freebsd::real_executor();
    let be_out = match ex.run(&["bectl".to_string(), "list".to_string()]) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("voidctl gc: cannot list boot environments: {e}");
            return 1;
        }
    };
    let mut be_names: Vec<String> = be_out
        .lines()
        .skip(1) // header
        .filter_map(|l| l.split_whitespace().next().map(str::to_string))
        .filter(|n| {
            n.starts_with("uv-apply-")
                && n.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
        .collect();
    // Names carry a fixed-width unix timestamp: lexicographic == numeric.
    be_names.sort();
    be_names.reverse();
    let be_kill: Vec<String> = be_names.iter().skip(keep).cloned().collect();

    // 2. Old pre-apply pool snapshot generations.
    let pool = match load_config(&PathBuf::from(DEFAULT_CONFIG_PATH)) {
        Ok(c) => c.zfs.pool,
        Err(_) => "zroot".to_string(),
    };
    let mut snap_names: Vec<String> = Vec::new();
    if let Ok(out) = ex.run(&freebsd::zfs_list_all_snapshots()) {
        for line in out.lines() {
            let full = line.trim();
            if let Some((ds, short)) = full.rsplit_once('@') {
                if ds == pool && short.starts_with("uv-apply-") {
                    snap_names.push(short.to_string());
                }
            }
        }
    }
    snap_names.sort();
    snap_names.dedup();
    snap_names.reverse();
    let snap_kill: Vec<String> = snap_names.iter().skip(keep).cloned().collect();

    // 3. Old per-run journals.
    let mut journal_kill: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(freebsd::JOURNAL_DIR) {
        let mut files: Vec<PathBuf> = rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().starts_with("apply-"))
                    .unwrap_or(false)
            })
            .collect();
        files.sort();
        files.reverse();
        journal_kill = files.into_iter().skip(keep).collect();
    }

    println!(
        "gc plan: keep newest {keep}; BEs to destroy: {}; snapshot generations: {}; journals: {}",
        be_kill.len(),
        snap_kill.len(),
        journal_kill.len()
    );
    for n in &be_kill {
        println!("  destroy BE   {n}");
    }
    for n in &snap_kill {
        println!("  destroy snap {pool}@{n} (-r)");
    }
    for p in &journal_kill {
        println!("  delete journal {}", p.display());
    }
    if !yes {
        println!("plan only; re-run with --yes to delete (FreeBSD + root)");
        return 0;
    }

    let mut failures = 0;
    for n in &be_kill {
        let argv = freebsd::bectl_destroy(n);
        if let Err(e) = ex.run(&argv) {
            eprintln!("bectl destroy {n} failed: {e}");
            failures += 1;
        } else {
            println!("destroyed BE {n}");
        }
    }
    for n in &snap_kill {
        let argv = freebsd::zfs_destroy_snapshot_recursive(&pool, n);
        if let Err(e) = ex.run(&argv) {
            eprintln!("zfs destroy -r {pool}@{n} failed: {e}");
            failures += 1;
        } else {
            println!("destroyed snapshot generation {pool}@{n}");
        }
    }
    for p in &journal_kill {
        if let Err(e) = std::fs::remove_file(p) {
            eprintln!("cannot remove {}: {e}", p.display());
            failures += 1;
        }
    }
    if failures == 0 {
        0
    } else {
        2
    }
}

fn cmd_rollback(journal: Option<PathBuf>, yes: bool) -> i32 {
    let path = journal.unwrap_or_else(|| PathBuf::from(freebsd::JOURNAL_PATH));
    let record = match read_journal(&path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("no apply journal available: {e}");
            eprintln!(
                "(nothing has been applied by voidctl yet, or the journal was deleted; \
                 `voidctl rollback --list` shows stored journals)"
            );
            return 1;
        }
    };
    println!("last apply (unix ts {}):", record.unix_ts);
    println!("  pre-apply BE       : {}", record.pre_be);
    println!("  pre-apply snapshot : {}@{}", record.pool, record.pre_snapshot);
    for s in &record.steps {
        println!("  {:<24} {:>4} change(s)  {}", s.step, s.changes, s.status);
    }
    if !yes {
        println!(
            "inspection only. On the FreeBSD host run `voidctl rollback --yes` \
             to activate `{}` and then reboot.",
            record.pre_be
        );
        return 0;
    }
    if !host_is_freebsd() {
        eprintln!("refusing: --yes requires a FreeBSD host");
        return 3;
    }
    // Review finding L16: mutating rollback needs root.
    if let Err(e) = freebsd::require_root(false) {
        eprintln!("voidctl rollback: {e}");
        return 3;
    }
    let mut ex = freebsd::real_executor();
    let argv = freebsd::bectl_activate(&record.pre_be);
    match ex.run(&argv) {
        Ok(_) => {
            println!(
                "boot environment `{}` activated. Reboot now to return to the \
                 pre-apply state.",
                record.pre_be
            );
            0
        }
        Err(e) => {
            eprintln!("bectl activate failed: {e}");
            3
        }
    }
}
