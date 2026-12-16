//! Catalog of FreeBSD commands and live-state collection used by voidctl.
//!
//! PROJECT RULE (from the blueprint, section 5): every command and flag here
//! carries a man-page citation and an evidence tag. Anything not yet verified
//! on a FreeBSD 14.x host is marked UNVERIFIED and listed in the
//! docs/STAGE-02.md unverified-assumptions table. The catalog functions only
//! *build* argv vectors; nothing executes unless an Executor runs it, and
//! RealExecutor refuses to run on non-FreeBSD hosts.

use crate::apply::{Executor, RealExecutor};
use crate::state::{ObservedState, sha256_hex};
use std::collections::BTreeMap;
use std::process::Command;

/// Files voidctl owns. Both are our own conventions (no man page exists for
/// them); the parent directory is created by voidctl when needed.
pub const DEFAULT_LOADER_CONF: &str = "/boot/loader.conf"; // loader.conf(5)
pub const PF_RULES_FILE: &str = "/var/db/unlimitedvoid/pf.rules";
pub const JOURNAL_PATH: &str = "/var/db/unlimitedvoid/latest-apply.json";
pub const JOURNAL_DIR: &str = "/var/db/unlimitedvoid";
/// Persisted sysctl values, re-applied at boot by rc.d/sysctl (sysctl.conf(5)).
pub const SYSCTL_CONF: &str = "/etc/sysctl.conf";

/// Is this actually a FreeBSD host? Uses uname(1) rather than compile-time
/// cfg! so the same binary can be dry-run anywhere and refuses to touch a
/// Linux box by mistake.
pub fn host_is_freebsd() -> bool {
    matches!(Command::new("uname").arg("-s").output(),
        Ok(o) if o.status.success()
            && String::from_utf8_lossy(&o.stdout).trim() == "FreeBSD")
}

// ---------------------------------------------------------------------------
// Command catalog. Each function builds one argv; doc comments cite the man
// page and the verification status. Run `man 8 <cmd>` on a FreeBSD 14.x host
// to verify each UNVERIFIED item (see docs/STAGE-02.md checklist).
// ---------------------------------------------------------------------------

/// List names of all installed packages.
/// UNVERIFIED(L1): pkg-query(8) — `-a` = "all installed packages",
/// format string `%n` = package name. Verify both on FreeBSD 14.x.
pub fn pkg_query_all_names() -> Vec<String> {
    vec!["pkg".into(), "query".into(), "-a".into(), "%n".into()]
}

/// Install packages non-interactively.
/// UNVERIFIED(L1): pkg-install(8) — `-y` = yes/non-interactive. Verify.
pub fn pkg_install(names: &[String]) -> Vec<String> {
    let mut argv = vec!["pkg".into(), "install".into(), "-y".into()];
    argv.extend(names.iter().cloned());
    argv
}

/// Remove packages non-interactively WITHOUT cascading to dependents.
/// Review finding M15: pkg-delete(8) states "If the set of packages to be
/// deleted would leave installed packages with unfulfilled dependencies,
/// pkg will ADD the packages with unfulfilled dependencies to the list",
/// unless forced otherwise: "forced to proceed without deleting any other
/// packages by the -f option" (both quotes verified against pkg-delete(8),
/// 2026-12-16). `-f` removes exactly the named packages; a dry-run
/// (see pkg_remove_dryrun) is always printed first so the operator sees
/// the plan. UNVERIFIED(L1): exact -f/-n spelling on 14.x.
pub fn pkg_remove_force(names: &[String]) -> Vec<String> {
    let mut argv = vec!["pkg".into(), "remove".into(), "-f".into(), "-y".into()];
    argv.extend(names.iter().cloned());
    argv
}

/// Dry-run removal list (pkg-delete(8) `-n`: "The list of packages to delete
/// is always printed, but no packages are actually deleted"). Its stdout is
/// printed before the real removal so any surprise is visible first.
pub fn pkg_remove_dryrun(names: &[String]) -> Vec<String> {
    let mut argv = vec!["pkg".into(), "remove".into(), "-n".into(), "-y".into()];
    argv.extend(names.iter().cloned());
    argv
}

/// Set one rc.conf variable via sysrc(8). UNVERIFIED(L2): sysrc(8) edits
/// /etc/rc.conf idempotently; verify flag/behavior on 14.x. Used for the
/// hostname, pf_enable and pf_rules boot wiring (review findings M12/M14:
/// sysctl was runtime-only, hostname was never applied, managed pf rules
/// were never loaded at boot).
pub fn sysrc_set(key: &str, value: &str) -> Vec<String> {
    vec!["sysrc".into(), format!("{key}={value}")]
}

/// Read the current hostname. hostname(1) core form (low risk).
pub fn hostname_read() -> Vec<String> {
    vec!["hostname".into()]
}

/// Set the running hostname. hostname(1) core form (low risk).
pub fn hostname_set(name: &str) -> Vec<String> {
    vec!["hostname".into(), name.into()]
}

/// Read runtime sysctl values for the given OIDs.
/// UNVERIFIED(L1): sysctl(8) — `-n` = "show only values, not names". The
/// assumption that values are printed one per OID in argument order must be
/// verified; if not, this becomes one invocation per key.
pub fn sysctl_get(keys: &[String]) -> Vec<String> {
    let mut argv = vec!["sysctl".into(), "-n".into()];
    argv.extend(keys.iter().cloned());
    argv
}

/// Set a runtime sysctl. `sysctl name=value` syntax is the documented core of
/// sysctl(8) (low risk), cited here for completeness.
pub fn sysctl_set(key: &str, value: &str) -> Vec<String> {
    vec!["sysctl".into(), format!("{key}={value}")]
}

/// Read properties of one dataset in scriptable form.
/// UNVERIFIED(L1): zfs(8) — `-H` = scriptable (no headers, tab-separated),
/// `-o property,value` = column selection; assumption: lines are
/// "<property>\t<value>". Verify column order on FreeBSD 14.x.
pub fn zfs_get_props(dataset: &str, props: &[String]) -> Vec<String> {
    vec![
        "zfs".into(),
        "get".into(),
        "-H".into(),
        "-o".into(),
        "property,value".into(),
        props.join(","),
        dataset.into(),
    ]
}

/// Set one dataset property. `zfs set <prop>=<value> <dataset>` is the core
/// documented form of zfs(8) (low risk).
pub fn zfs_set(dataset: &str, prop: &str, value: &str) -> Vec<String> {
    vec![
        "zfs".into(),
        "set".into(),
        format!("{prop}={value}"),
        dataset.into(),
    ]
}

/// Create a dataset and any missing parents.
/// UNVERIFIED(L1): zfs(8) — `-p` = "creates all non-existing parent
/// datasets". Verify before relying on it.
pub fn zfs_create(dataset: &str) -> Vec<String> {
    vec!["zfs".into(), "create".into(), "-p".into(), dataset.into()]
}

/// Recursive snapshot of the whole pool — the pre-apply safety net that also
/// covers datasets outside the boot-environment ROOT tree.
/// UNVERIFIED(L1): zfs(8) — `snapshot -r` recurses over descendant datasets.
pub fn zfs_snapshot_recursive(pool: &str, snap_name: &str) -> Vec<String> {
    vec![
        "zfs".into(),
        "snapshot".into(),
        "-r".into(),
        format!("{pool}@{snap_name}"),
    ]
}

/// Create a boot environment (BE) from the currently-active one.
/// UNVERIFIED(L1): bectl(8) — `create <name>` clones the active BE. Verify
/// (this is the same primitive Stage 1's VM test exercises).
pub fn bectl_create(name: &str) -> Vec<String> {
    vec!["bectl".into(), "create".into(), name.into()]
}

/// Activate a boot environment for the next boot.
/// UNVERIFIED(L1): bectl(8) — `activate <name>`.
pub fn bectl_activate(name: &str) -> Vec<String> {
    vec!["bectl".into(), "activate".into(), name.into()]
}

/// Atomically load a pf ruleset from file.
/// UNVERIFIED(L1): pfctl(8) — `-f <file>` = "load the rules contained in the
/// named file". Preceded by pfctl_check (below) so a broken ruleset can
/// never replace a working one.
pub fn pfctl_load(path: &str) -> Vec<String> {
    vec!["pfctl".into(), "-f".into(), path.into()]
}

/// Syntax-check a pf ruleset file WITHOUT loading it.
/// Review finding M14: applied rules were never validated. UNVERIFIED(L1):
/// pfctl(8) `-n` = "don't do anything for rules that reference tables or
/// ..."? — verify exact semantics: commonly cited as "only check the syntax
/// of the rules, don't load them". Confirm on 14.x before trusting.
pub fn pfctl_check(path: &str) -> Vec<String> {
    vec!["pfctl".into(), "-n".into(), "-f".into(), path.into()]
}

/// Destroy a boot environment. DESTRUCTIVE — only called by `voidctl gc`
/// on names it parsed from `bectl list` with the uv-apply- prefix, beyond
/// the retention count, with --yes on a FreeBSD host. UNVERIFIED(L1):
/// bectl(8) `destroy <name>` (refuses mounted/active BEs — failures are
/// reported, never forced).
pub fn bectl_destroy(name: &str) -> Vec<String> {
    vec!["bectl".into(), "destroy".into(), name.into()]
}

/// List every snapshot on the pool (scriptable form). UNVERIFIED(L1):
/// zfs(8) `-H -o name -t snapshot` (same flags as void-snap's listing).
pub fn zfs_list_all_snapshots() -> Vec<String> {
    vec![
        "zfs".into(),
        "list".into(),
        "-H".into(),
        "-o".into(),
        "name".into(),
        "-t".into(),
        "snapshot".into(),
    ]
}

/// Destroy a pre-apply snapshot GENERATION: `zfs destroy -r pool@name`
/// deletes the snapshot on the pool AND all descendant datasets it was
/// recursively created on. DESTRUCTIVE — same gating as bectl_destroy.
/// UNVERIFIED(L1): zfs(8) `-r` on a snapshot: "Recursively destroy all
/// snapshots with this name in the dataset's descendants". Verify on 14.x.
pub fn zfs_destroy_snapshot_recursive(pool: &str, snap_name: &str) -> Vec<String> {
    vec![
        "zfs".into(),
        "destroy".into(),
        "-r".into(),
        format!("{pool}@{snap_name}"),
    ]
}

/// True when the process runs as uid 0 (via `id -u`; no libc dependency).
pub fn is_root() -> bool {
    matches!(Command::new("id").arg("-u").output(),
        Ok(o) if o.status.success()
            && String::from_utf8_lossy(&o.stdout).trim() == "0")
}

/// Review finding L16: apply/rollback/gc mutate the system and must run as
/// root. Dry runs only print, so they stay available to everyone.
pub fn require_root(dry_run: bool) -> Result<(), String> {
    if dry_run {
        return Ok(());
    }
    if is_root() {
        Ok(())
    } else {
        Err("this subcommand mutates the system and must run as root".to_string())
    }
}

// ---------------------------------------------------------------------------
// Helpers for parsing well-known file formats (pure functions, testable).
// ---------------------------------------------------------------------------

/// Canonical text a rules vector is written as: lines joined with '\n' plus
/// ONE trailing newline (the POSIX text-file convention we write).
pub fn canonical_rules_file_text(rules: &[String]) -> String {
    let mut text = rules.join("\n");
    if !rules.is_empty() {
        text.push('\n');
    }
    text
}

/// Normalize any rules file text to the form that is hashed, so the desired
/// hash and the observed hash agree regardless of trailing-newline style.
/// Review finding H7: the desired hash covered `rules.join("\n")` while the
/// file was written with a trailing '\n', so the hashes could never match,
/// diff never converged and every apply took another BE + snapshot.
pub fn canonicalize_rules_text(text: &str) -> String {
    text.trim_end_matches(['\r', '\n']).to_string()
}

/// Parse loader.conf(5) text into key/value pairs. Lines starting with '#'
/// and blank lines are skipped; only the first '=' separates key from value.
/// Surrounding double quotes are stripped (values with spaces are written
/// quoted — see format_loader_value) and \" / \\ escapes are decoded.
/// Known limitation: duplicate keys are last-wins here, matching how
/// loader(8) processes assignments; UNVERIFIED(L1) — verify duplicate-key
/// and quote semantics in loader.conf(5)/loader(8) on FreeBSD before
/// relying on it (STAGE-02 checklist).
pub fn parse_loader_conf(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            map.insert(k.trim().to_string(), unquote_loader_value(v.trim()));
        }
    }
    map
}

/// Decode one loader.conf value: strip ONE pair of surrounding double quotes
/// and the escapes we emit in format_loader_value.
pub fn unquote_loader_value(v: &str) -> String {
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        let inner = &v[1..v.len() - 1];
        inner.replace("\\\"", "\"").replace("\\\\", "\\")
    } else {
        v.to_string()
    }
}

/// Encode one loader.conf value for writing. Plain token values are written
/// bare (loader.conf convention: `foo=YES`); anything containing whitespace
/// or special characters is written double-quoted with \" and \\ escaped.
/// Review finding M13: the old parser kept quotes ("YES" stayed "\"YES\"")
/// while the writer emitted the same value unquoted — a guaranteed false
/// diff on the first run and broken loader.conf for values with spaces.
/// UNVERIFIED(L2): verify loader(8) accepts quoted values with spaces on
/// 14.x (STAGE-02 checklist) before managing such values for real.
pub fn format_loader_value(v: &str) -> String {
    if !v.is_empty()
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '_' | '.' | ':' | '/'))
    {
        v.to_string()
    } else {
        format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// Collect the observed state by asking the live FreeBSD system.
/// UNVERIFIED(L2): every command used here comes from the catalog above and
/// inherits its UNVERIFIED tag. This function must only run on a real
/// FreeBSD host (RealExecutor enforces that) and its output should be
/// hand-checked against `pkg info`, `sysctl`, `zfs get` on first run.
///
/// Known, deliberate limitation: pf drift is detected via the hash of OUR
/// managed rules file, not via parsing the live pfctl ruleset — normalizing
/// `pfctl -s rules` output is deferred to a later stage and is listed in
/// docs/STAGE-02.md.
pub fn collect_live_state(
    cfg: &void_config::SystemConfig,
    ex: &mut dyn Executor,
) -> Result<ObservedState, String> {
    let mut observed = ObservedState::default();

    // Packages (installed names)
    let out = ex
        .run(&pkg_query_all_names())
        .map_err(|e| format!("collecting packages: {e}"))?;
    observed.packages = out
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();

    // Sysctl: only keys the config manages. A key that fails to read stays
    // absent from observed state; diff will then report it as Add, and apply
    // will surface the real error when it tries to set it.
    for key in cfg.sysctl.keys() {
        let argv = sysctl_get(std::slice::from_ref(key));
        if let Ok(v) = ex.run(&argv) {
            observed.sysctl.insert(key.clone(), v.trim().to_string());
        }
    }

    // Hostname (hostname(1)); a read failure keeps it unobserved, and diff
    // then reports the drift instead of silently ignoring it.
    if let Ok(v) = ex.run(&hostname_read()) {
        observed.hostname = Some(v.trim().to_string());
    }

    // Loader tunables from the managed file
    let text = std::fs::read_to_string(DEFAULT_LOADER_CONF).unwrap_or_default();
    observed.loader = parse_loader_conf(&text);

    // ZFS: only datasets the config manages. An unreadable dataset is treated
    // as absent (diff plans a create; apply will then surface the true error).
    for (ds, props) in &cfg.zfs.datasets {
        let names: Vec<String> = props.keys().cloned().collect();
        let argv = zfs_get_props(ds, &names);
        if let Ok(out) = ex.run(&argv) {
            let mut m = BTreeMap::new();
            for line in out.lines() {
                // UNVERIFIED: zfs(8) -H output is tab-separated
                let mut it = line.splitn(2, '\t');
                if let (Some(p), Some(v)) = (it.next(), it.next()) {
                    m.insert(p.trim().to_string(), v.trim().to_string());
                }
            }
            observed.zfs_datasets.insert(ds.clone(), m);
        }
    }

    // Firewall: hash of our managed rules file (see limitation note above),
    // canonicalized to the same text form the desired hash uses so an
    // applied ruleset actually converges (review finding H7).
    if let Ok(text) = std::fs::read_to_string(PF_RULES_FILE) {
        observed.pf_rules_sha256 = Some(sha256_hex(
            canonicalize_rules_text(&text).as_bytes(),
        ));
    }

    // Domains: deliberately NOT collected in this stage — jls(8) output
    // parsing is UNVERIFIED and jail provisioning is a later stage anyway.
    // Leaving the map empty means diff reports configured domains as Add and
    // apply stubs them with an explicit warning. Honest gap, not a guess.
    Ok(observed)
}

/// The single place RealExecutor is handed out. Keeps "no execution unless
/// FreeBSD" in one obvious spot.
pub fn real_executor() -> RealExecutor {
    RealExecutor
}
