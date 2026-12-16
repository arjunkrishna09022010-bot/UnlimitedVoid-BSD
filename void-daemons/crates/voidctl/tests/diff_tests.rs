//! Integration tests for the voidctl diff engine and apply orchestration.
//! These run on any host: all system interaction goes through scripted
//! executors and temp-dir file paths, so nothing here touches a real system.

use std::collections::BTreeMap;
use voidctl::apply::{
    build_plan, merge_loader_conf, read_journal, run_apply, write_journal, ApplyPlan, Executor,
};
use voidctl::diff::{diff, Area, ChangeKind};
use voidctl::state::{DesiredState, ObservedDomain, ObservedState};
use voidctl::{freebsd, DEFAULT_CONFIG_PATH};
use void_config::parse;

// ---------------------------------------------------------------- helpers

fn mini_config() -> void_config::SystemConfig {
    parse(
        r#"
version = 1
[system]
hostname = "test"
[packages]
install = ["firefox"]
remove = ["telnet"]
[sysctl]
"kern.test.value" = "1"
[loader]
"zfs_load" = "YES"
[firewall]
enabled = true
rules = ["block in log", "pass out keep state"]
[zfs]
pool = "zroot"
[zfs.datasets."zroot/home"]
recordsize = "1M"
[[domains]]
name = "web"
vnet = true
bridge = "uvbr0"
"#,
    )
    .expect("mini config must parse")
}

fn converged_observed(cfg: &void_config::SystemConfig) -> ObservedState {
    let desired = DesiredState::from_config(cfg);
    ObservedState {
        // "Converged" means: exactly the install list is present, so anything
        // on the remove list is already absent (its remove goal satisfied).
        packages: desired.packages_install.clone(),
        sysctl: desired.sysctl.clone(),
        hostname: Some(desired.hostname.clone()),
        loader: desired.loader.clone(),
        zfs_datasets: desired.zfs_datasets.clone(),
        pf_rules_sha256: desired.pf_rules_sha256.clone(),
        domains: desired
            .domains
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    ObservedDomain {
                        running: true,
                        vnet: v.vnet,
                    },
                )
            })
            .collect(),
    }
}

fn area_changes(changes: &[voidctl::diff::PlannedChange], area: Area) -> Vec<&voidctl::diff::PlannedChange> {
    changes.iter().filter(|c| c.area == area).collect()
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("uvctl-test-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&d).expect("create temp dir");
    d
}

/// Scripted executor: logs every argv and file write; can fail on an argv
/// substring.
struct Recording {
    log: Vec<Vec<String>>,
    writes: Vec<(String, String)>,
    fail_on: Option<String>,
}

impl Recording {
    fn new() -> Self {
        Recording {
            log: Vec::new(),
            writes: Vec::new(),
            fail_on: None,
        }
    }
    fn failing_on(pat: &str) -> Self {
        Recording {
            log: Vec::new(),
            writes: Vec::new(),
            fail_on: Some(pat.to_string()),
        }
    }
}

impl Executor for Recording {
    fn run(&mut self, argv: &[String]) -> Result<String, String> {
        self.log.push(argv.to_vec());
        if let Some(pat) = &self.fail_on {
            if argv.iter().any(|a| a.contains(pat)) {
                return Err(format!("scripted failure on `{pat}`"));
            }
        }
        Ok(String::new())
    }

    fn write_file(&mut self, path: &str, content: &str) -> Result<(), String> {
        self.writes.push((path.to_string(), content.to_string()));
        Ok(())
    }
}

// ---------------------------------------------------------------- diff

#[test]
fn empty_observed_means_all_adds() {
    let cfg = mini_config();
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &ObservedState::default());

    assert_eq!(area_changes(&changes, Area::Packages).len(), 1); // firefox add
    assert_eq!(area_changes(&changes, Area::Sysctl).len(), 1);
    assert_eq!(area_changes(&changes, Area::Hostname).len(), 1); // unobservable -> change
    assert_eq!(area_changes(&changes, Area::Loader).len(), 1);
    assert_eq!(area_changes(&changes, Area::Zfs).len(), 1); // dataset create
    assert_eq!(area_changes(&changes, Area::Firewall).len(), 1); // unknown -> re-apply
    assert_eq!(area_changes(&changes, Area::Domains).len(), 1); // web
}

#[test]
fn converged_config_has_empty_diff() {
    let cfg = mini_config();
    let desired = DesiredState::from_config(&cfg);
    let observed = converged_observed(&cfg);
    let changes = diff(&desired, &observed);
    assert!(changes.is_empty(), "expected no changes, got:\n{changes:#?}");
}

#[test]
fn drift_is_reported_as_modify() {
    let cfg = mini_config();
    let mut observed = converged_observed(&cfg);
    observed.sysctl.insert("kern.test.value".into(), "999".into());
    observed
        .zfs_datasets
        .get_mut("zroot/home")
        .unwrap()
        .insert("recordsize".into(), "512K".into());
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &observed);

    let sys = area_changes(&changes, Area::Sysctl);
    assert_eq!(sys.len(), 1);
    assert_eq!(sys[0].kind, ChangeKind::Modify);
    assert_eq!(sys[0].current.as_deref(), Some("999"));
    assert_eq!(sys[0].desired.as_deref(), Some("1"));

    let z = area_changes(&changes, Area::Zfs);
    assert_eq!(z.len(), 1);
    assert_eq!(z[0].kind, ChangeKind::Modify);
    assert_eq!(z[0].target, "zroot/home:recordsize");
    assert_eq!(z[0].dataset.as_deref(), Some("zroot/home"));
}

#[test]
fn unmanaged_packages_are_ignored() {
    let cfg = mini_config();
    let mut observed = converged_observed(&cfg);
    observed.packages.insert("vim-tiny".into()); // not mentioned anywhere
    observed.packages.remove("telnet"); // desired-remove already satisfied
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &observed);
    assert!(
        area_changes(&changes, Area::Packages).is_empty(),
        "unmanaged/absent packages must not produce changes"
    );
}

#[test]
fn remove_list_targets_observed_packages() {
    let cfg = mini_config();
    let mut observed = converged_observed(&cfg);
    observed.packages.insert("telnet".into());
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &observed);
    let pkg = area_changes(&changes, Area::Packages);
    assert_eq!(pkg.len(), 1);
    assert_eq!(pkg[0].kind, ChangeKind::Remove);
    assert_eq!(pkg[0].target, "telnet");
}

#[test]
fn firewall_without_recorded_hash_plans_reapply() {
    let cfg = mini_config();
    let mut observed = converged_observed(&cfg);
    observed.pf_rules_sha256 = None;
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &observed);
    let fw = area_changes(&changes, Area::Firewall);
    assert_eq!(fw.len(), 1);
    assert_eq!(fw[0].kind, ChangeKind::Modify);
    assert!(fw[0].note.as_deref().unwrap().contains("re-applied"));
}

#[test]
fn firewall_hash_match_is_converged() {
    let cfg = mini_config();
    let desired = DesiredState::from_config(&cfg);
    let mut observed = converged_observed(&cfg);
    observed.pf_rules_sha256 = desired.pf_rules_sha256.clone();
    let changes = diff(&desired, &observed);
    assert!(area_changes(&changes, Area::Firewall).is_empty());
}

#[test]
fn disabled_firewall_is_never_touched() {
    let cfg_text = r#"
version = 1
[system]
hostname = "t"
[firewall]
enabled = false
rules = ["block in"]
"#;
    let cfg = parse(cfg_text).unwrap();
    let desired = DesiredState::from_config(&cfg);
    assert!(desired.pf_rules_sha256.is_none());
    let changes = diff(&desired, &ObservedState::default());
    assert!(area_changes(&changes, Area::Firewall).is_empty());
}

#[test]
fn diff_output_is_deterministically_ordered() {
    let cfg = mini_config();
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &ObservedState::default());
    let orders: Vec<u8> = changes.iter().map(|c| c.area.order()).collect();
    let mut sorted = orders.clone();
    sorted.sort_unstable();
    assert_eq!(orders, sorted, "changes must be ordered by area");
}

#[test]
fn missing_dataset_is_one_create_not_n_property_changes() {
    let cfg = mini_config();
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &ObservedState::default());
    let z = area_changes(&changes, Area::Zfs);
    assert_eq!(z.len(), 1, "dataset absent => single create change");
    assert_eq!(z[0].kind, ChangeKind::Add);
    assert_eq!(z[0].target, "zroot/home");
}

// ---------------------------------------------------------------- plan/apply

#[test]
fn plan_step_order_is_fixed() {
    let cfg = mini_config();
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &ObservedState::default());
    let tmp = temp_dir("plan");
    let loader_path = tmp.join("loader.conf");
    let pf_path = tmp.join("pf.rules");
    let sysctl_path = tmp.join("sysctl.conf");
    let plan = build_plan(
        &cfg,
        &changes,
        "",
        loader_path.to_str().unwrap(),
        pf_path.to_str().unwrap(),
        sysctl_path.to_str().unwrap(),
    );
    let names: Vec<&'static str> = plan.steps.iter().map(|s| s.name()).collect();
    assert_eq!(
        names,
        vec![
            "hostname",
            "sysctl",
            "packages",
            "zfs",
            "firewall",
            "loader",
            "domains(stub)"
        ],
        "step order must be deterministic"
    );
}

#[test]
fn apply_happy_path_takes_safety_nets_then_steps() {
    let cfg = mini_config();
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &ObservedState::default());
    let tmp = temp_dir("apply");
    let loader_path = tmp.join("loader.conf");
    let pf_path = tmp.join("pf.rules");
    let sysctl_path = tmp.join("sysctl.conf");
    let plan = build_plan(
        &cfg,
        &changes,
        "",
        loader_path.to_str().unwrap(),
        pf_path.to_str().unwrap(),
        sysctl_path.to_str().unwrap(),
    );

    let mut ex = Recording::new();
    let record = run_apply(&plan, &mut ex).expect("apply must succeed");

    // First two commands are the safety nets, in order.
    assert_eq!(ex.log[0][0], "bectl");
    assert_eq!(ex.log[0][1], "create");
    assert_eq!(ex.log[0][2], plan.pre_be);
    assert_eq!(ex.log[1][0], "zfs");
    assert_eq!(ex.log[1][1], "snapshot");
    assert_eq!(ex.log[1][3], format!("zroot@{}", plan.pre_snapshot));

    // hostname before sysctl, sysctl before packages (review finding M12:
    // hostname is now applied and sysctl values are persisted).
    let host_idx = ex
        .log
        .iter()
        .position(|a| a[0] == "hostname")
        .expect("hostname command ran");
    let sys_idx = ex
        .log
        .iter()
        .position(|a| a[0] == "sysctl")
        .expect("sysctl command ran");
    let pkg_idx = ex
        .log
        .iter()
        .position(|a| a[0] == "pkg" && a[1] == "install")
        .expect("pkg install ran");
    assert!(host_idx < sys_idx, "hostname must run before sysctl");
    assert!(sys_idx < pkg_idx, "sysctl must run before packages");

    // zfs create -p for the absent dataset (empty observed => create, not set)
    let zfs_create_idx = ex
        .log
        .iter()
        .position(|a| a[0] == "zfs" && a[1] == "create")
        .expect("zfs create ran");
    assert_eq!(ex.log[zfs_create_idx][2], "-p");
    assert_eq!(ex.log[zfs_create_idx][3], "zroot/home");

    // Firewall: validate BEFORE load (pfctl -n on the .next file), then load.
    assert!(ex
        .log
        .iter()
        .any(|a| a[0] == "pfctl" && a[1] == "-n" && a[3].ends_with("pf.rules.next")));
    assert!(ex
        .log
        .iter()
        .any(|a| a[0] == "pfctl" && a[1] == "-f" && a[2] == pf_path.to_str().unwrap()));
    // Boot wiring present (review finding M12).
    assert!(ex.log.iter().any(|a| a[0] == "sysrc" && a[1] == "pf_enable=YES"));
    assert!(ex
        .log
        .iter()
        .any(|a| a[0] == "sysrc"
            && a[1] == format!("pf_rules={}", pf_path.to_str().unwrap())));

    // Every file write went through the executor (review finding H6): the
    // loader merge, the persisted sysctl.conf, and the pf rules (as .next).
    let written_paths: Vec<&str> = ex.writes.iter().map(|(p, _)| p.as_str()).collect();
    assert!(
        written_paths
            .iter()
            .any(|p| p.ends_with("loader.conf")),
        "loader file written via executor: {written_paths:?}"
    );
    assert!(
        written_paths.iter().any(|p| p.ends_with("sysctl.conf")),
        "sysctl persistence written via executor: {written_paths:?}"
    );
    assert!(
        written_paths.iter().any(|p| p.ends_with("pf.rules.next")),
        "pf rules staged as .next via executor: {written_paths:?}"
    );
    let written_loader = ex
        .writes
        .iter()
        .find(|(p, _)| p.ends_with("loader.conf"))
        .expect("loader write");
    assert!(written_loader.1.contains("zfs_load=YES"));

    // journal record shape
    assert_eq!(record.steps[0].step, "pre-apply-safety-net");
    assert!(record.steps.iter().all(|s| s.status == "ok"));
}

#[test]
fn apply_zfs_property_drift_runs_zfs_set() {
    let cfg = mini_config();
    let mut observed = converged_observed(&cfg);
    observed
        .zfs_datasets
        .get_mut("zroot/home")
        .unwrap()
        .insert("recordsize".into(), "512K".into());
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &observed);
    assert_eq!(changes.len(), 1, "only the drifted zfs property");

    let tmp = temp_dir("zfsset");
    let plan = build_plan(
        &cfg,
        &changes,
        "",
        tmp.join("loader.conf").to_str().unwrap(),
        tmp.join("pf.rules").to_str().unwrap(),
        tmp.join("sysctl.conf").to_str().unwrap(),
    );
    assert_eq!(plan.steps.len(), 1);

    let mut ex = Recording::new();
    run_apply(&plan, &mut ex).expect("apply must succeed");
    let idx = ex
        .log
        .iter()
        .position(|a| a[0] == "zfs" && a[1] == "set")
        .expect("zfs set ran");
    assert_eq!(ex.log[idx][2], "recordsize=1M");
    assert_eq!(ex.log[idx][3], "zroot/home");
}

#[test]
fn apply_failure_aborts_and_carries_partial_journal() {
    let cfg = mini_config();
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &ObservedState::default());
    let tmp = temp_dir("fail");
    let plan = build_plan(
        &cfg,
        &changes,
        "",
        tmp.join("loader.conf").to_str().unwrap(),
        tmp.join("pf.rules").to_str().unwrap(),
        tmp.join("sysctl.conf").to_str().unwrap(),
    );

    let mut ex = Recording::failing_on("install"); // kill the packages step
    let err = run_apply(&plan, &mut ex).expect_err("apply must fail");

    assert_eq!(err.step, "packages");
    assert!(err.argv.iter().any(|a| a == "install"));
    assert_eq!(err.record.steps.last().unwrap().status, "failed");

    // Safety nets ran; sysctl ran; nothing after the failed step.
    assert_eq!(ex.log[0][0], "bectl");
    assert_eq!(ex.log[1][0], "zfs");
    let failed_idx = ex.log.len() - 1;
    assert!(ex.log[failed_idx].iter().any(|a| a == "install"));
    assert!(ex
        .log
        .iter()
        .take(failed_idx)
        .any(|a| a[0] == "sysctl"), "sysctl step precedes packages");
    // Nothing past the failure: no pfctl, no loader write.
    assert!(!ex.log.iter().any(|a| a[0] == "pfctl"));
    assert!(!ex.writes.iter().any(|(p, _)| p.ends_with("loader.conf")));
}

#[test]
fn dry_plan_does_not_reference_constants_for_test_paths() {
    // build_plan must honor the passed paths (testability guarantee).
    let cfg = mini_config();
    let desired = DesiredState::from_config(&cfg);
    let changes = diff(&desired, &ObservedState::default());
    let tmp = temp_dir("paths");
    let plan = build_plan(
        &cfg,
        &changes,
        "",
        tmp.join("ld.conf").to_str().unwrap(),
        tmp.join("pf.rules").to_str().unwrap(),
        tmp.join("sysctl.conf").to_str().unwrap(),
    );
    for s in &plan.steps {
        if let voidctl::apply::PlannedStep::Firewall { pf_file, .. } = s {
            assert_eq!(pf_file, tmp.join("pf.rules").to_str().unwrap());
        }
        if let voidctl::apply::PlannedStep::Loader { path, .. } = s {
            assert_eq!(path, tmp.join("ld.conf").to_str().unwrap());
        }
    }
}

// ---------------------------------------------------------------- journal

#[test]
fn journal_roundtrips() {
    let tmp = temp_dir("journal");
    let path = tmp.join("latest-apply.json");
    let record = voidctl::apply::ApplyRecord {
        unix_ts: 1_766_000_000,
        pre_be: "uv-apply-1766000000".into(),
        pre_snapshot: "uv-apply-1766000000".into(),
        pool: "zroot".into(),
        steps: vec![voidctl::apply::StepRecord {
            step: "sysctl".into(),
            changes: 2,
            status: "ok".into(),
        }],
    };
    write_journal(&path, &record).expect("journal written");
    let back = read_journal(&path).expect("journal read");
    assert_eq!(back.pre_be, record.pre_be);
    assert_eq!(back.steps.len(), 1);
    assert_eq!(back.steps[0].step, "sysctl");
}

// ---------------------------------------------------------------- loader merge

#[test]
fn merge_loader_preserves_updates_appends() {
    let current = "# boot config\nzfs_load=\"NO\"\nautoboot_delay=\"3\"\n";
    let mut desired = BTreeMap::new();
    desired.insert("zfs_load".to_string(), "YES".to_string());
    desired.insert("kern.geom.label.gptid.enable".to_string(), "0".to_string());

    let (merged, changed) = merge_loader_conf(current, &desired);
    assert!(merged.contains("# boot config"), "comments preserved");
    assert!(merged.contains("autoboot_delay=\"3\""), "unmanaged keys preserved");
    assert!(merged.contains("zfs_load=YES"), "managed key updated in place");
    assert!(merged.contains("kern.geom.label.gptid.enable=0"), "new key appended");
    assert_eq!(changed, 2);
}

#[test]
fn merge_loader_is_idempotent() {
    let mut desired = BTreeMap::new();
    desired.insert("zfs_load".to_string(), "YES".to_string());
    let (first, c1) = merge_loader_conf("", &desired);
    assert_eq!(c1, 1);
    let (second, c2) = merge_loader_conf(&first, &desired);
    assert_eq!(first, second, "second merge must not change the text");
    assert_eq!(c2, 0);
}

/// Review finding H7: the applied rules file must converge — the desired
/// hash (rules joined with '\n', no trailing newline, as DesiredState
/// computes it) and the observed hash (managed file text canonicalized the
/// way collect_live_state does it) must be equal for the file we write AND
/// for a hand-written file without a trailing newline.
#[test]
fn firewall_hash_converges_after_apply() {
    let rules = vec!["block in log".to_string(), "pass out keep state".to_string()];
    let desired_sha =
        voidctl::state::sha256_hex(rules.join("\n").as_bytes());
    for text in [
        freebsd::canonical_rules_file_text(&rules), // as apply writes it
        rules.join("\n"),                           // hand-made, no trailing \n
    ] {
        let observed_sha =
            voidctl::state::sha256_hex(freebsd::canonicalize_rules_text(&text).as_bytes());
        assert_eq!(desired_sha, observed_sha, "hash must converge for {text:?");
    }
}

/// Review finding M13: quoted values parse the same as bare ones, and
/// values with spaces round-trip through quoting.
#[test]
fn loader_quoting_roundtrips() {
    let m = freebsd::parse_loader_conf("a=YES\nb=\"YES\"\nc=\"two words\"\n");
    assert_eq!(m.get("a").map(String::as_str), Some("YES"));
    assert_eq!(m.get("b").map(String::as_str), Some("YES"), "quotes stripped");
    assert_eq!(m.get("c").map(String::as_str), Some("two words"));
    assert_eq!(freebsd::format_loader_value("YES"), "YES");
    assert_eq!(freebsd::format_loader_value("two words"), "\"two words\"");
    // Round-trip: format then parse must give the original value back.
    let formatted = freebsd::format_loader_value("a \"quoted\" value");
    assert_eq!(
        freebsd::unquote_loader_value(&formatted),
        "a \"quoted\" value"
    );
}

// ---------------------------------------------------------------- live parse helpers

#[test]
fn loader_parser_skips_comments_and_blanks() {
    let m = freebsd::parse_loader_conf("# comment\n\nzfs_load=YES\n  vfs.zfs.module_specific=1\n");
    assert_eq!(m.get("zfs_load").map(String::as_str), Some("YES"));
    assert_eq!(
        m.get("vfs.zfs.module_specific").map(String::as_str),
        Some("1")
    );
    assert_eq!(m.len(), 2);
}

#[test]
fn default_config_path_is_absolute() {
    assert!(DEFAULT_CONFIG_PATH.starts_with('/'));
    assert!(DEFAULT_CONFIG_PATH.ends_with("system.toml"));
}

#[test]
fn plan_type_is_public_for_tests() {
    // Ensures ApplyPlan stays part of the public test surface.
    let _size = std::mem::size_of::<ApplyPlan>();
}
