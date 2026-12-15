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
    build_plan, print_plan, read_journal, run_apply, write_journal, DryRunExecutor, Executor,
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
        /// Actually activate the pre-apply boot environment (FreeBSD only)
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
        Commands::Rollback { journal, yes } => cmd_rollback(journal, yes),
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
    );
    print_plan(&plan);
    if let Some(n) = loader_note {
        println!("{n}");
    }

    if dry_run {
        println!("dry-run complete: nothing was changed");
        return 0;
    }

    let mut ex: Box<dyn Executor> = if host_is_freebsd() {
        Box::new(freebsd::real_executor())
    } else {
        Box::new(DryRunExecutor)
    };

    match run_apply(&plan, &mut *ex) {
        Ok(record) => {
            let journal = PathBuf::from(freebsd::JOURNAL_PATH);
            match write_journal(&journal, &record) {
                Ok(()) => {
                    println!(
                        "apply complete: {} step(s); journal: {}",
                        record.steps.len(),
                        journal.display()
                    );
                    if record.steps.iter().any(|s| s.step == "loader") {
                        println!("NOTE: loader.conf changes take effect after reboot");
                    }
                    if record.steps.iter().any(|s| s.step == "sysctl") {
                        println!(
                            "NOTE: sysctl changes are runtime-only in this stage; \
                             persistence via /etc/sysctl.conf lands in a later stage"
                        );
                    }
                    0
                }
                Err(e) => {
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

fn cmd_rollback(journal: Option<PathBuf>, yes: bool) -> i32 {
    let path = journal.unwrap_or_else(|| PathBuf::from(freebsd::JOURNAL_PATH));
    let record = match read_journal(&path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("no apply journal available: {e}");
            eprintln!("(nothing has been applied by voidctl yet, or the journal was deleted)");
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
