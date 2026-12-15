//! Integration tests for void-config: parsing and validation of
//! system.toml. These run on any host (no FreeBSD required).

use void_config::{parse, ConfigError, CONFIG_VERSION};

const FIXTURE: &str = include_str!("fixtures/system.toml");

fn expect_errors(toml_text: &str) -> ConfigError {
    parse(toml_text).expect_err("config should have failed validation")
}

#[test]
fn fixture_parses_and_validates() {
    let cfg = parse(FIXTURE).expect("fixture must parse and validate");
    assert_eq!(cfg.version, CONFIG_VERSION);
    assert_eq!(cfg.system.hostname, "void-workstation");
    assert_eq!(cfg.packages.install.len(), 4);
    assert_eq!(cfg.packages.remove, vec!["telnet"]);
    assert_eq!(cfg.sysctl.len(), 2);
    assert_eq!(cfg.loader["zfs_load"], "YES");
    assert!(cfg.firewall.enabled);
    assert_eq!(cfg.firewall.rules.len(), 4);
    assert_eq!(cfg.zfs.pool, "zroot");
    assert_eq!(cfg.zfs.datasets["zroot/home"]["recordsize"], "1M");
    assert_eq!(cfg.zfs.datasets.len(), 2);
    assert_eq!(cfg.domains.len(), 2);
    assert_eq!(cfg.domains[0].name, "web");
    assert_eq!(cfg.domains[0].bridge.as_deref(), Some("uvbr0"));
    assert_eq!(cfg.gpu.profile.as_deref(), Some("desktop"));
    assert_eq!(cfg.desktop.preset.as_deref(), Some("gnome-macos"));
}

#[test]
fn rejects_unknown_version() {
    let errs = expect_errors("version = 99\n[system]\nhostname = \"x\"\n");
    assert!(errs.to_string().contains("version"), "got: {errs}");
}

#[test]
fn rejects_missing_hostname() {
    let errs = expect_errors("version = 1\n");
    assert!(!errs.errors.is_empty());
}

#[test]
fn rejects_invalid_hostname() {
    let errs = expect_errors("version = 1\n[system]\nhostname = \"-bad-\"\n");
    assert!(errs.to_string().contains("hostname"), "got: {errs}");
}

#[test]
fn rejects_install_remove_overlap() {
    let errs = expect_errors(
        "version = 1\n[system]\nhostname = \"x\"\n[packages]\ninstall = [\"a\"]\nremove = [\"a\"]\n",
    );
    assert!(errs.to_string().contains("both install and remove"), "got: {errs}");
}

#[test]
fn rejects_duplicate_package() {
    let errs = expect_errors(
        "version = 1\n[system]\nhostname = \"x\"\n[packages]\ninstall = [\"a\", \"a\"]\n",
    );
    assert!(errs.to_string().contains("duplicate"), "got: {errs}");
}

#[test]
fn rejects_unknown_zfs_prop() {
    let errs = expect_errors(
        "version = 1\n[system]\nhostname = \"x\"\n[zfs.datasets.\"zroot/home\"]\nbogusprop = \"1\"\n",
    );
    assert!(errs.to_string().contains("bogusprop"), "got: {errs}");
}

#[test]
fn rejects_snapshot_syntax_in_dataset_name() {
    let errs = expect_errors(
        "version = 1\n[system]\nhostname = \"x\"\n[zfs.datasets.\"zroot/home@snap\"]\nrecordsize = \"1M\"\n",
    );
    assert!(errs.to_string().contains("dataset"), "got: {errs}");
}

#[test]
fn rejects_duplicate_domains() {
    let errs = expect_errors(
        "version = 1\n[system]\nhostname = \"x\"\n\
         [[domains]]\nname = \"web\"\nvnet = false\n\
         [[domains]]\nname = \"web\"\nvnet = false\n",
    );
    assert!(errs.to_string().contains("duplicate domain"), "got: {errs}");
}

#[test]
fn rejects_vnet_without_bridge() {
    let errs = expect_errors(
        "version = 1\n[system]\nhostname = \"x\"\n[[domains]]\nname = \"web\"\nvnet = true\n",
    );
    assert!(errs.to_string().contains("no bridge"), "got: {errs}");
}

#[test]
fn rejects_bad_gpu_profile() {
    let errs = expect_errors(
        "version = 1\n[system]\nhostname = \"x\"\n[gpu]\nprofile = \"gpu-go-brrr\"\n",
    );
    assert!(errs.to_string().contains("gpu profile"), "got: {errs}");
}

#[test]
fn rejects_bad_desktop_preset() {
    let errs = expect_errors(
        "version = 1\n[system]\nhostname = \"x\"\n[desktop]\npreset = \"kde-win95\"\n",
    );
    assert!(errs.to_string().contains("desktop preset"), "got: {errs}");
}

#[test]
fn collects_multiple_errors_at_once() {
    let errs = expect_errors(
        "version = 1\n[system]\nhostname = \"-bad\"\n[gpu]\nprofile = \"nope\"\n",
    );
    assert!(errs.errors.len() >= 2, "expected >=2 errors, got: {errs}");
}
