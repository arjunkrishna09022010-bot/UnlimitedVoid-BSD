//! void-update — the safe-update CLI (blueprint Stage 4).
//!
//! Exit codes:
//!   0  success
//!   1  usage or state error
//!   2  a real command failed mid-flow (state file says where)
//!
//! Typical cycle:
//!   void-update prepare --mode pkg        # preflight, candidate, patch, arm
//!   void-update activate --reboot         # bectl activate -t candidate; reboot
//!   # ... machine reboots into the candidate; void-healthcheck runs the
//!   #     health checks and calls `void-update confirm` (all good) or
//!   #     `void-update rollback` (broken) — see
//!   #     release/overlay/usr-local/etc/rc.d/void-healthcheck
//!   void-update status                    # confirm the outcome
//!   void-update rollback                  # manual escape hatch, any time

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use void_update::catalog::{self, PatchMode};
use void_update::freebsd::{require_root, RealExecutor};
use void_update::orchestrate::{self, Executor};
use void_update::state::{unix_now, UpdateState};

const DEFAULT_STATE_DIR: &str = "/var/lib/void-update";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("void-update: {msg}");
            ExitCode::from(1)
        }
    }
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    let cmd = args
        .first()
        .ok_or("usage: void-update <prepare|activate|confirm|rollback|status> [options]")?
        .as_str();

    let mut state_dir = PathBuf::from(DEFAULT_STATE_DIR);
    let mut dry_run = false;
    let mut mode = PatchMode::Pkg;
    let mut reboot = false;
    let mut to: Option<String> = None;

    let mut it = args[1..].iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--state-dir" => {
                state_dir = PathBuf::from(it.next().ok_or("--state-dir needs a value")?)
            }
            "--dry-run" => dry_run = true,
            "--mode" => {
                let v = it.next().ok_or("--mode needs pkg|os")?;
                mode = PatchMode::parse(v)?;
            }
            "--reboot" => reboot = true,
            "--to" => to = Some(it.next().ok_or("--to needs a BE name")?.to_string()),
            other => return Err(format!("unknown option {other:?} for {cmd}")),
        }
    }

    let mut ex = RealExecutor { dry_run };
    // Review finding L16: privileged subcommands need root on the real host;
    // --dry-run stays available to unprivileged users (it prints only).
    if matches!(cmd, "prepare" | "activate" | "confirm" | "rollback") {
        require_root(dry_run)?;
    }
    match cmd {
        "prepare" => {
            let (stable, candidate) =
                orchestrate::prepare(&mut ex, &state_dir, mode, unix_now())?;
            println!("stable BE:    {stable}");
            println!("candidate BE: {candidate}");
            println!("next: void-update activate (--reboot to reboot now)");
            Ok(ExitCode::SUCCESS)
        }
        "activate" => {
            let candidate = orchestrate::activate(&mut ex, &state_dir)?;
            if reboot {
                ex.run(&catalog::shutdown_reboot())?;
            }
            println!(
                "activated temporarily: {candidate}{}",
                if reboot { "; rebooting" } else { "; reboot when ready" }
            );
            Ok(ExitCode::SUCCESS)
        }
        "confirm" => {
            // Normally invoked by void-healthcheck after the boot-time health
            // checks passed inside the candidate; safe to run manually too.
            let candidate = orchestrate::confirm(&mut ex, &state_dir)?;
            println!("confirmed: {candidate} is now the permanent default");
            Ok(ExitCode::SUCCESS)
        }
        "rollback" => {
            let target = orchestrate::rollback(&mut ex, &state_dir, to.as_deref())?;
            println!("rolled back to: {target} (reboot to enter it)");
            Ok(ExitCode::SUCCESS)
        }
        "status" => {
            status(&state_dir);
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!(
            "unknown command {other:?} (prepare|activate|confirm|rollback|status)"
        )),
    }
}

fn status(state_dir: &Path) {
    let state_file = orchestrate::state_path(state_dir);
    let flag_file = orchestrate::flag_path(state_dir);
    match UpdateState::load(&state_file) {
        Ok(s) => {
            println!("phase:         {}", s.phase.name());
            println!("stable BE:     {}", s.stable_be);
            println!(
                "candidate BE:  {}",
                s.candidate_be.as_deref().unwrap_or("-")
            );
            println!("patch mode:    {}", s.patch_mode);
            println!("transitions:   {}", s.history.len());
        }
        Err(e) => println!("no update state: {e}"),
    }
    match std::fs::read_to_string(&flag_file) {
        Ok(text) => {
            let mut lines = text.lines();
            let cand = lines.next().unwrap_or("");
            let stable = lines.next().unwrap_or("");
            if cand == "cleared" || cand.is_empty() {
                println!("health gate:   cleared");
            } else {
                println!("health gate:   ARMED (candidate={cand}, fallback={stable})");
            }
        }
        Err(_) => println!("health gate:   not armed"),
    }
}
