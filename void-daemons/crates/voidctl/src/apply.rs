//! Apply orchestration: build an ordered plan from the diff, run it through
//! an Executor, journal every run, and make rollback obvious.
//!
//! Safety model (blueprint promise: "updates cannot brick your machine"):
//! 1. Before anything runs, take TWO safety nets:
//!    - a boot environment clone (`bectl create uv-apply-<ts>`)
//!    - a recursive pool snapshot (`zfs snapshot -r <pool>@uv-apply-<ts>`)
//! 2. Steps run in a fixed order: soft/reversible first, reboot-relevant last.
//! 3. First failure aborts the run, journals it, and tells the user to run
//!    `voidctl rollback` (activate the pre-apply BE) and reboot.
//!
//! Everything here is orchestration logic and is unit-tested with a scripted
//! RecordingExecutor — no FreeBSD needed for those tests.

use crate::diff::{Area, ChangeKind, PlannedChange};
use crate::freebsd as fb;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use void_config::SystemConfig;

/// Fixed step order: hostname (identity, cheap, first), runtime-soft next
/// (sysctl), then packages, then ZFS properties, then firewall (validated +
/// atomic `pfctl -f`), then loader.conf (takes effect next boot), then the
/// explicit stubs.
pub const STEP_ORDER: [Area; 7] = [
    Area::Hostname,
    Area::Sysctl,
    Area::Packages,
    Area::Zfs,
    Area::Firewall,
    Area::Loader,
    Area::Domains,
];

#[derive(Debug, Clone)]
pub enum PlannedStep {
    Hostname {
        name: String,
    },
    Sysctl {
        sets: Vec<(String, String)>,
        conf_path: String,
    },
    Packages {
        install: Vec<String>,
        remove: Vec<String>,
    },
    Zfs {
        creates: Vec<String>,
        sets: Vec<(String, String, String)>, // (dataset, prop, value)
    },
    Firewall {
        rules: Vec<String>,
        pf_file: String,
    },
    Loader {
        merged: String,
        path: String,
    },
    /// Explicit, honest stub: validated + reported, not provisioned yet.
    DomainsStub {
        names: Vec<String>,
    },
    /// Explicit stub for GPU/desktop provisioning (later stage).
    GpuDesktopStub {
        notes: Vec<String>,
    },
}

impl PlannedStep {
    pub fn name(&self) -> &'static str {
        match self {
            PlannedStep::Hostname { .. } => "hostname",
            PlannedStep::Sysctl { .. } => "sysctl",
            PlannedStep::Packages { .. } => "packages",
            PlannedStep::Zfs { .. } => "zfs",
            PlannedStep::Firewall { .. } => "firewall",
            PlannedStep::Loader { .. } => "loader",
            PlannedStep::DomainsStub { .. } => "domains(stub)",
            PlannedStep::GpuDesktopStub { .. } => "gpu-desktop(stub)",
        }
    }
}

pub struct ApplyPlan {
    pub unix_ts: u64,
    pub pre_be: String,
    pub pre_snapshot: String,
    pub pool: String,
    pub steps: Vec<PlannedStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepRecord {
    pub step: String,
    pub changes: usize,
    /// "ok" | "failed" | "skipped-stub"
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApplyRecord {
    pub unix_ts: u64,
    pub pre_be: String,
    pub pre_snapshot: String,
    pub pool: String,
    pub steps: Vec<StepRecord>,
}

#[derive(Debug)]
pub struct ApplyFailure {
    pub step: String,
    pub argv: Vec<String>,
    pub err: String,
    /// Partial journal up to and including the failed step.
    pub record: ApplyRecord,
}

impl fmt::Display for ApplyFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "apply failed at step `{}` running `{}`: {}",
            self.step,
            self.argv.join(" "),
            self.err
        )
    }
}

/// Abstraction over the world. Implementations:
/// - RealExecutor: actually execs/writes, refuses non-FreeBSD hosts.
/// - DryRunExecutor: prints commands and writes, executes nothing.
/// - (tests) RecordingExecutor: logs and can simulate failures.
///
/// Review finding H6: the firewall and loader steps used to call
/// std::fs::write DIRECTLY, bypassing the executor — so `voidctl apply`
/// on a non-FreeBSD host really wrote /boot/loader.conf and pf.rules and
/// then printed "apply complete". Every side effect must go through here.
pub trait Executor {
    fn run(&mut self, argv: &[String]) -> Result<String, String>;
    /// Write a file. The ONLY sanctioned way apply steps touch the disk.
    fn write_file(&mut self, path: &str, content: &str) -> Result<(), String>;
}

pub struct RealExecutor;

impl Executor for RealExecutor {
    fn run(&mut self, argv: &[String]) -> Result<String, String> {
        if argv.is_empty() {
            return Err("empty argv".to_string());
        }
        if !fb::host_is_freebsd() {
            return Err(format!(
                "refusing to run `{}`: this host is not FreeBSD (use --dry-run)",
                argv[0]
            ));
        }
        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .map_err(|e| format!("failed to spawn `{}`: {e}", argv.join(" ")))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).to_string())
        } else {
            Err(format!(
                "`{}` exited with {}: {}",
                argv.join(" "),
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }

    fn write_file(&mut self, path: &str, content: &str) -> Result<(), String> {
        if let Some(parent) = Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("creating {}: {e}", parent.display()))?;
            }
        }
        std::fs::write(path, content).map_err(|e| format!("writing {path}: {e}"))
    }
}

pub struct DryRunExecutor;

impl Executor for DryRunExecutor {
    fn run(&mut self, argv: &[String]) -> Result<String, String> {
        println!("dry-run: {}", argv.join(" "));
        Ok(String::new())
    }

    fn write_file(&mut self, path: &str, content: &str) -> Result<(), String> {
        println!("dry-run: write {path} ({} bytes)", content.len());
        Ok(())
    }
}

pub fn unix_ts() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Merge desired key/values into current loader.conf(5)/sysctl.conf text.
/// Preserves comments and unknown lines; updates managed keys in place;
/// appends missing keys under a `voidctl` marker. Returns (new_text, changed).
/// Values are written via freebsd::format_loader_value (quoted when needed).
/// Pure function, unit-tested. Used for BOTH loader.conf and sysctl.conf
/// (same line format; review finding M12: sysctl values were runtime-only
/// and never persisted).
pub fn merge_loader_conf(
    current: &str,
    desired: &BTreeMap<String, String>,
) -> (String, usize) {
    let mut changed = 0usize;
    let mut remaining = desired.clone();
    let mut out_lines: Vec<String> = Vec::new();

    for line in current.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') || trimmed.is_empty() {
            out_lines.push(line.to_string());
            continue;
        }
        if let Some(eq) = line.find('=') {
            let key = line[..eq].trim().to_string();
            if let Some(v) = remaining.get(&key) {
                let new_line = format!("{key}={}", fb::format_loader_value(v));
                if new_line != line {
                    changed += 1;
                }
                out_lines.push(new_line);
                remaining.remove(&key);
                continue;
            }
        }
        out_lines.push(line.to_string());
    }

    if !remaining.is_empty() {
        out_lines.push("# --- managed by voidctl (from /etc/unlimitedvoid/system.toml) ---".to_string());
        for (k, v) in &remaining {
            out_lines.push(format!("{k}={}", fb::format_loader_value(v)));
            changed += 1;
        }
    }

    let mut text = out_lines.join("\n");
    if !text.ends_with('\n') {
        text.push('\n');
    }
    (text, changed)
}

/// Build the apply plan from the diff. `loader_path`/`pf_file`/
/// `sysctl_conf_path` are parameters (not constants) so tests can redirect
/// file writes to temp dirs.
pub fn build_plan(
    cfg: &SystemConfig,
    changes: &[PlannedChange],
    loader_current: &str,
    loader_path: &str,
    pf_file: &str,
    sysctl_conf_path: &str,
) -> ApplyPlan {
    let ts = unix_ts();
    let pre_be = format!("uv-apply-{ts}");
    let pre_snapshot = format!("uv-apply-{ts}");

    let mut hostname_wanted: Option<String> = None;
    let mut sysctl_sets = Vec::new();
    let mut install = Vec::new();
    let mut remove = Vec::new();
    let mut creates = Vec::new();
    let mut zsets = Vec::new();
    let mut domain_names = Vec::new();
    let mut loader_touched = false;
    let mut firewall_touched = false;

    for c in changes {
        match (c.area, c.kind) {
            (Area::Hostname, _) => hostname_wanted = Some(c.desired.clone().unwrap_or_default()),
            (Area::Sysctl, _) => {
                if let Some(v) = &c.desired {
                    sysctl_sets.push((c.target.clone(), v.clone()));
                }
            }
            (Area::Packages, ChangeKind::Add) => install.push(c.target.clone()),
            (Area::Packages, ChangeKind::Remove) => remove.push(c.target.clone()),
            (Area::Packages, ChangeKind::Modify) => {}
            (Area::Loader, _) => loader_touched = true,
            (Area::Zfs, _) => {
                let ds = c.dataset.clone().unwrap_or_default();
                if c.kind == ChangeKind::Add && c.target == ds {
                    creates.push(ds);
                } else if let Some(v) = &c.desired {
                    if let Some((_, prop)) = c.target.rsplit_once(':') {
                        zsets.push((ds, prop.to_string(), v.clone()));
                    }
                }
            }
            (Area::Firewall, _) => firewall_touched = true,
            (Area::Domains, _) => domain_names.push(c.target.clone()),
        }
    }

    let mut steps: Vec<PlannedStep> = Vec::new();

    if let Some(name) = hostname_wanted {
        steps.push(PlannedStep::Hostname { name });
    }
    if !sysctl_sets.is_empty() {
        steps.push(PlannedStep::Sysctl {
            sets: sysctl_sets,
            conf_path: sysctl_conf_path.to_string(),
        });
    }
    if !install.is_empty() || !remove.is_empty() {
        steps.push(PlannedStep::Packages { install, remove });
    }
    if !creates.is_empty() || !zsets.is_empty() {
        steps.push(PlannedStep::Zfs { creates, sets: zsets });
    }
    if firewall_touched {
        steps.push(PlannedStep::Firewall {
            rules: cfg.firewall.rules.clone(),
            pf_file: pf_file.to_string(),
        });
    }
    if loader_touched {
        let (merged, _) = merge_loader_conf(loader_current, &cfg.loader);
        steps.push(PlannedStep::Loader {
            merged,
            path: loader_path.to_string(),
        });
    }
    if !domain_names.is_empty() {
        steps.push(PlannedStep::DomainsStub {
            names: domain_names,
        });
    }
    let mut stub_notes = Vec::new();
    if let Some(p) = &cfg.gpu.profile {
        stub_notes.push(format!(
            "gpu profile `{p}` provisioning is not implemented in this stage; skipping"
        ));
    }
    if let Some(p) = &cfg.desktop.preset {
        if p != "none" {
            stub_notes.push(format!(
                "desktop preset `{p}` provisioning is not implemented in this stage; skipping"
            ));
        }
    }
    if !stub_notes.is_empty() {
        steps.push(PlannedStep::GpuDesktopStub { notes: stub_notes });
    }

    ApplyPlan {
        unix_ts: ts,
        pre_be,
        pre_snapshot,
        pool: cfg.zfs.pool.clone(),
        steps,
    }
}

/// Human-readable plan, printed before dry-run or real apply.
pub fn print_plan(plan: &ApplyPlan) {
    println!("pre-apply safety net:");
    println!("  boot environment : {}   (bectl create)", plan.pre_be);
    println!(
        "  pool snapshot    : {}@{}   (zfs snapshot -r)",
        plan.pool, plan.pre_snapshot
    );
    if plan.steps.is_empty() {
        println!("steps: (none)");
    }
    for step in &plan.steps {
        match step {
            PlannedStep::Hostname { name } => {
                println!("step hostname: set hostname to {name} (runtime + sysrc)");
            }
            PlannedStep::Sysctl { sets, conf_path } => {
                println!("step sysctl:");
                for (k, v) in sets {
                    println!("  sysctl {k}={v}");
                }
                println!("  persist to {conf_path} (re-applied at boot by rc.d/sysctl)");
            }
            PlannedStep::Packages { install, remove } => {
                println!("step packages:");
                if !install.is_empty() {
                    println!("  install: {}", install.join(" "));
                }
                if !remove.is_empty() {
                    println!("  remove : {}", remove.join(" "));
                }
            }
            PlannedStep::Zfs { creates, sets } => {
                println!("step zfs:");
                for ds in creates {
                    println!("  create: {ds}");
                }
                for (ds, p, v) in sets {
                    println!("  set: {ds} {p}={v}");
                }
            }
            PlannedStep::Firewall { pf_file, .. } => {
                println!(
                    "step firewall: validate (`pfctl -n`), atomically replace {pf_file}, \
                     then `pfctl -f {pf_file}`; rc.conf wiring via sysrc (pf_enable, pf_rules)"
                );
            }
            PlannedStep::Loader { path, .. } => {
                println!("step loader: rewrite managed keys in {path} (next boot)");
            }
            PlannedStep::DomainsStub { names } => {
                println!("step domains(stub): {} — NOT provisioned yet", names.join(", "));
            }
            PlannedStep::GpuDesktopStub { notes } => {
                println!("step gpu-desktop(stub): {} note(s)", notes.len());
            }
        }
    }
}

/// Run one planned step through the executor. Returns number of changes
/// applied. On command failure returns (error, argv-that-failed).
/// EVERY disk write goes through ex.write_file (review finding H6: pf and
/// loader used to write files directly, bypassing dry-run).
fn run_step(step: &PlannedStep, ex: &mut dyn Executor) -> Result<usize, (String, Vec<String>)> {
    match step {
        PlannedStep::Hostname { name } => {
            let argv = fb::hostname_set(name);
            ex.run(&argv).map_err(|e| (e, argv.clone()))?;
            // Persist for future boots. UNVERIFIED(L2): sysrc(8).
            let argv = fb::sysrc_set("hostname", name);
            ex.run(&argv).map_err(|e| (e, argv.clone()))?;
            Ok(1)
        }
        PlannedStep::Sysctl { sets, conf_path } => {
            for (k, v) in sets {
                let argv = fb::sysctl_set(k, v);
                ex.run(&argv).map_err(|e| (e, argv.clone()))?;
            }
            // Persist so rc.d/sysctl re-applies them at boot (sysctl.conf(5)).
            // Review finding M12: these were runtime-only before.
            let current = std::fs::read_to_string(conf_path).unwrap_or_default();
            let mut desired = BTreeMap::new();
            for (k, v) in sets {
                desired.insert(k.clone(), v.clone());
            }
            let (merged, _) = merge_loader_conf(&current, &desired);
            ex.write_file(conf_path, &merged)
                .map_err(|e| (e, vec!["(fs: write sysctl.conf)".into()]))?;
            Ok(sets.len())
        }
        PlannedStep::Packages { install, remove } => {
            if !install.is_empty() {
                let argv = fb::pkg_install(install);
                ex.run(&argv).map_err(|e| (e, argv.clone()))?;
            }
            if !remove.is_empty() {
                // Dry-run list first so the operator sees exactly what pkg
                // plans to remove; then the -f form that never cascades to
                // dependents (review finding M15, pkg-delete(8) verified).
                let dry = fb::pkg_remove_dryrun(remove);
                if let Ok(out) = ex.run(&dry) {
                    for line in out.lines() {
                        println!("  pkg remove plan: {line}");
                    }
                }
                let argv = fb::pkg_remove_force(remove);
                ex.run(&argv).map_err(|e| (e, argv.clone()))?;
            }
            Ok(install.len() + remove.len())
        }
        PlannedStep::Zfs { creates, sets } => {
            for ds in creates {
                let argv = fb::zfs_create(ds);
                ex.run(&argv).map_err(|e| (e, argv.clone()))?;
            }
            for (ds, p, v) in sets {
                let argv = fb::zfs_set(ds, p, v);
                ex.run(&argv).map_err(|e| (e, argv.clone()))?;
            }
            Ok(creates.len() + sets.len())
        }
        PlannedStep::Firewall { rules, pf_file } => {
            apply_pf_rules(pf_file, rules, ex)?;
            Ok(1)
        }
        PlannedStep::Loader { merged, path } => {
            ex.write_file(path, merged)
                .map_err(|e| (e, vec!["(fs: write loader.conf)".into()]))?;
            Ok(1)
        }
        PlannedStep::DomainsStub { names } => {
            eprintln!(
                "voidctl: WARNING: domain provisioning is not implemented in this stage; skipping domains: {}",
                names.join(", ")
            );
            Ok(0)
        }
        PlannedStep::GpuDesktopStub { notes } => {
            for n in notes {
                eprintln!("voidctl: WARNING: {n}");
            }
            Ok(0)
        }
    }
}

/// Firewall apply, in fail-safe order (review findings M14 + H6 + M12):
///   1. write the new rules to a .next file (through the executor);
///   2. syntax-check the .next file with `pfctl -n -f`;
///   3. only then: back up the current file, atomically `mv` .next into
///      place, load with `pfctl -f`;
///   4. wire boot loading via sysrc (pf_enable=YES, pf_rules=<file>) so the
///      managed rules are actually in force after a reboot.
fn apply_pf_rules(pf_file: &str, rules: &[String], ex: &mut dyn Executor) -> Result<(), (String, Vec<String>)> {
    let next_file = format!("{pf_file}.next");
    let bak_file = format!("{pf_file}.bak");
    let text = fb::canonical_rules_file_text(rules);

    ex.write_file(&next_file, &text)
        .map_err(|e| (e, vec![format!("(fs: write {next_file})")]))?;

    let argv = fb::pfctl_check(&next_file);
    if let Err(e) = ex.run(&argv) {
        // Best-effort cleanup of the rejected candidate; the live rules file
        // was never touched.
        let rm = vec!["rm".into(), "-f".into(), next_file.clone()];
        let _ = ex.run(&rm);
        return Err((
            format!("pfctl rejected the new ruleset: {e} — live rules unchanged"),
            argv.clone(),
        ));
    }

    // Back up the currently-applied rules if we own a copy.
    if Path::new(pf_file).exists() {
        let argv = vec![
            "cp".to_string(),
            "-f".to_string(),
            pf_file.to_string(),
            bak_file.clone(),
        ];
        ex.run(&argv)
            .map_err(|e| (e, argv.clone()))?;
    }

    let argv = vec![
        "mv".to_string(),
        "-f".to_string(),
        next_file,
        pf_file.to_string(),
    ];
    ex.run(&argv).map_err(|e| (e, argv.clone()))?;

    let argv = fb::pfctl_load(pf_file);
    ex.run(&argv).map_err(|e| (e, argv.clone()))?;

    // Boot wiring (review finding M12: rules were never loaded at boot).
    // UNVERIFIED(L2): sysrc(8); rc.conf knobs pf_enable/pf_rules per pf(4)/rc.conf(5).
    for (k, v) in [("pf_enable", "YES"), ("pf_rules", pf_file)] {
        let argv = fb::sysrc_set(k, v);
        ex.run(&argv).map_err(|e| (e, argv.clone()))?;
    }
    Ok(())
}

/// Execute the plan. Takes the two safety nets FIRST; any later failure
/// returns ApplyFailure carrying a partial journal so the caller can persist
/// it and point the user at `voidctl rollback`.
// clippy::result_large_err is intentionally allowed: ApplyFailure deliberately
// embeds the partial journal (several Strings + a Vec) because callers must be
// able to persist it verbatim; boxing it would move the journal to the heap for
// no functional gain in this low-frequency code path.
#[allow(clippy::result_large_err)]
pub fn run_apply(plan: &ApplyPlan, ex: &mut dyn Executor) -> Result<ApplyRecord, ApplyFailure> {
    let mut record = ApplyRecord {
        unix_ts: plan.unix_ts,
        pre_be: plan.pre_be.clone(),
        pre_snapshot: plan.pre_snapshot.clone(),
        pool: plan.pool.clone(),
        steps: Vec::new(),
    };

    // Safety net 1: clone the current boot environment.
    let argv = fb::bectl_create(&plan.pre_be);
    if let Err(e) = ex.run(&argv) {
        return Err(ApplyFailure {
            step: "pre-apply-boot-environment".into(),
            argv,
            err: e,
            record,
        });
    }
    // Safety net 2: recursive pool snapshot.
    let argv = fb::zfs_snapshot_recursive(&plan.pool, &plan.pre_snapshot);
    if let Err(e) = ex.run(&argv) {
        return Err(ApplyFailure {
            step: "pre-apply-pool-snapshot".into(),
            argv,
            err: e,
            record,
        });
    }
    record.steps.push(StepRecord {
        step: "pre-apply-safety-net".into(),
        changes: 0,
        status: "ok".into(),
    });

    for step in &plan.steps {
        match run_step(step, ex) {
            Ok(n) => record.steps.push(StepRecord {
                step: step.name().into(),
                changes: n,
                status: "ok".into(),
            }),
            Err((err, argv)) => {
                record.steps.push(StepRecord {
                    step: step.name().into(),
                    changes: 0,
                    status: "failed".into(),
                });
                return Err(ApplyFailure {
                    step: step.name().into(),
                    argv,
                    err,
                    record,
                });
            }
        }
    }

    Ok(record)
}

// ---------------------------------------------------------------------------
// Journal: /var/db/unlimitedvoid/latest-apply.json (path is our convention).
// ---------------------------------------------------------------------------

pub fn write_journal(path: &Path, record: &ApplyRecord) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("creating {}: {e}", parent.display()))?;
        }
    }
    let text = serde_json::to_string_pretty(record)
        .map_err(|e| format!("serializing journal: {e}"))?;
    std::fs::write(path, text).map_err(|e| format!("writing {}: {e}", path.display()))
}

pub fn read_journal(path: &Path) -> Result<ApplyRecord, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("reading {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("parsing {}: {e}", path.display()))
}
