//! void-config — schema, parsing and validation for `/etc/unlimitedvoid/system.toml`.
//!
//! Stage 2 of UnlimitedVoid BSD ("Declarative configuration"). This crate is
//! pure logic: it never touches the filesystem and never spawns processes.
//! Everything FreeBSD-specific lives in the `voidctl` crate so that the schema
//! and validation rules can be unit-tested on any host.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Only schema version 1 exists. voidctl refuses older/newer `version` values
/// so a future incompatible schema can never be silently half-applied.
pub const CONFIG_VERSION: u64 = 1;

/// Values accepted for `[gpu] profile`:
/// - `desktop`     : the single GPU is owned by the host for Wayland/GNOME
/// - `compute`     : the GPU is reserved for local AI compute (llama.cpp)
/// - `passthrough` : the GPU is bound for bhyve PCIe passthrough (Linux CUDA guest)
///
/// These are policy *names* defined by this project; the FreeBSD plumbing behind
/// each profile lands in later stages (Stage 12+).
pub const GPU_PROFILES: [&str; 3] = ["desktop", "compute", "passthrough"];

/// Values accepted for `[desktop] preset`.
pub const DESKTOP_PRESETS: [&str; 2] = ["none", "gnome-macos"];

/// ZFS dataset properties voidctl is allowed to manage. All are real OpenZFS
/// properties documented in zfsprops(7); the allowlist exists so a typo in
/// system.toml cannot silently invent a property. The list grows one property
/// at a time, each one verified against zfsprops(7) on FreeBSD 14.x before it
/// is accepted here.
pub const ALLOWED_ZFS_PROPS: [&str; 12] = [
    "compression",
    "recordsize",
    "mountpoint",
    "atime",
    "exec",
    "setuid",
    "dedup",
    "sync",
    "quota",
    "reservation",
    "primarycache",
    "logbias",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemConfig {
    pub version: u64,
    pub system: SystemSection,
    #[serde(default)]
    pub packages: PackagesSection,
    #[serde(default)]
    pub sysctl: BTreeMap<String, String>,
    #[serde(default)]
    pub loader: BTreeMap<String, String>,
    #[serde(default)]
    pub firewall: FirewallSection,
    #[serde(default)]
    pub zfs: ZfsSection,
    #[serde(default)]
    pub domains: Vec<Domain>,
    #[serde(default)]
    pub gpu: GpuSection,
    #[serde(default)]
    pub desktop: DesktopSection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemSection {
    pub hostname: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PackagesSection {
    #[serde(default)]
    pub install: Vec<String>,
    #[serde(default)]
    pub remove: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FirewallSection {
    /// When false, the firewall is unmanaged: voidctl leaves pf entirely alone.
    #[serde(default)]
    pub enabled: bool,
    /// pf rules, one line each (pf.conf(5) syntax). Applied atomically via
    /// `pfctl -f` after being written to voidctl's managed rules file.
    #[serde(default)]
    pub rules: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZfsSection {
    /// Pool voidctl takes its pre-apply recursive safety snapshot on.
    #[serde(default = "default_pool")]
    pub pool: String,
    /// Dataset name -> property -> value. Property names must be in
    /// ALLOWED_ZFS_PROPS.
    #[serde(default)]
    pub datasets: BTreeMap<String, BTreeMap<String, String>>,
}

impl Default for ZfsSection {
    fn default() -> Self {
        ZfsSection {
            pool: default_pool(),
            datasets: BTreeMap::new(),
        }
    }
}

fn default_pool() -> String {
    "zroot".to_string()
}

fn default_true() -> bool {
    true
}

/// One sandboxed domain (VNET jail). Runtime provisioning is NOT part of this
/// stage — voidctl parses, validates and reports domains; actual jail creation
/// lands in a later stage. Fields are kept minimal on purpose.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Domain {
    pub name: String,
    #[serde(default)]
    pub autostart: bool,
    /// vnet = the domain gets its own network stack (VNET jail)
    #[serde(default = "default_true")]
    pub vnet: bool,
    /// Required when vnet = true: the bridge this domain attaches to.
    #[serde(default)]
    pub bridge: Option<String>,
    #[serde(default)]
    pub memory_mb: Option<u64>,
    #[serde(default)]
    pub cpus: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GpuSection {
    #[serde(default)]
    pub profile: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DesktopSection {
    #[serde(default)]
    pub preset: Option<String>,
}

/// All validation problems at once, so a user fixes their file in one pass.
#[derive(Debug)]
pub struct ConfigError {
    pub errors: Vec<String>,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for e in &self.errors {
            writeln!(f, "- {e}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigError {}

/// Parse + validate in one call. Syntax errors and validation errors both come
/// back as ConfigError.
pub fn parse(input: &str) -> Result<SystemConfig, ConfigError> {
    let cfg: SystemConfig = toml::from_str(input).map_err(|e| ConfigError {
        errors: vec![format!("TOML syntax error: {e}")],
    })?;
    let errors = validate(&cfg);
    if errors.is_empty() {
        Ok(cfg)
    } else {
        Err(ConfigError { errors })
    }
}

/// Semantic validation. Returns every problem found (empty vec = valid).
pub fn validate(cfg: &SystemConfig) -> Vec<String> {
    let mut errors = Vec::new();

    if cfg.version != CONFIG_VERSION {
        errors.push(format!(
            "unsupported `version` = {} (this build understands only {CONFIG_VERSION})",
            cfg.version
        ));
    }

    if !valid_hostname(&cfg.system.hostname) {
        errors.push(format!(
            "invalid hostname `{}` (allowed: alphanumerics, '-', '.', must not start/end with '-' or '.')",
            cfg.system.hostname
        ));
    }

    for (list, names) in [("install", &cfg.packages.install), ("remove", &cfg.packages.remove)] {
        let mut seen = std::collections::BTreeSet::new();
        for p in names {
            if !valid_pkg_name(p) {
                errors.push(format!("invalid package name `{p}` in [packages].{list}"));
            }
            if !seen.insert(p) {
                errors.push(format!("duplicate package `{p}` in [packages].{list}"));
            }
        }
    }
    for p in &cfg.packages.install {
        if cfg.packages.remove.contains(p) {
            errors.push(format!("package `{p}` is in both install and remove"));
        }
    }

    for (section, map) in [("sysctl", &cfg.sysctl), ("loader", &cfg.loader)] {
        for (k, v) in map {
            if k.is_empty() || k.split_whitespace().count() != 1 {
                errors.push(format!("invalid key `{k}` in [{section}]"));
            }
            if v.is_empty() {
                errors.push(format!("empty value for key `{k}` in [{section}]"));
            }
        }
    }

    if !valid_pool_name(&cfg.zfs.pool) {
        errors.push(format!("invalid zfs pool name `{}`", cfg.zfs.pool));
    }
    for (ds, props) in &cfg.zfs.datasets {
        if !valid_dataset_name(ds) {
            errors.push(format!(
                "invalid zfs dataset name `{ds}` (must contain '/', no '@' or '#', no empty path components)"
            ));
        }
        for (prop, value) in props {
            if !ALLOWED_ZFS_PROPS.contains(&prop.as_str()) {
                errors.push(format!(
                    "zfs property `{prop}` on `{ds}` is not in the managed allowlist (see ALLOWED_ZFS_PROPS; verify against zfsprops(7) before adding)"
                ));
            }
            if value.is_empty() || value.split_whitespace().count() != 1 {
                errors.push(format!("invalid value `{value}` for zfs property `{prop}` on `{ds}`"));
            }
        }
    }

    let mut seen_domains = std::collections::BTreeSet::new();
    for d in &cfg.domains {
        if !valid_domain_name(&d.name) {
            errors.push(format!(
                "invalid domain name `{}` (allowed: alphanumerics, '-', '_', max 63 chars, must start alphanumeric)",
                d.name
            ));
        }
        if !seen_domains.insert(&d.name) {
            errors.push(format!("duplicate domain `{}`", d.name));
        }
        if d.vnet && d.bridge.as_deref().map(str::is_empty).unwrap_or(true) {
            errors.push(format!("domain `{}` has vnet=true but no bridge", d.name));
        }
        if d.memory_mb == Some(0) {
            errors.push(format!("domain `{}` has memory_mb = 0", d.name));
        }
        if d.cpus == Some(0) {
            errors.push(format!("domain `{}` has cpus = 0", d.name));
        }
    }

    if let Some(p) = &cfg.gpu.profile {
        if !GPU_PROFILES.contains(&p.as_str()) {
            errors.push(format!(
                "invalid gpu profile `{p}` (allowed: {})",
                GPU_PROFILES.join(", ")
            ));
        }
    }
    if let Some(p) = &cfg.desktop.preset {
        if !DESKTOP_PRESETS.contains(&p.as_str()) {
            errors.push(format!(
                "invalid desktop preset `{p}` (allowed: {})",
                DESKTOP_PRESETS.join(", ")
            ));
        }
    }

    errors
}

fn valid_hostname(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 255
        && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        && !h.starts_with('-')
        && !h.starts_with('.')
        && !h.ends_with('-')
        && !h.ends_with('.')
}

fn valid_pkg_name(p: &str) -> bool {
    !p.is_empty()
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
}

fn valid_pool_name(p: &str) -> bool {
    !p.is_empty()
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

/// Dataset names: must look like `pool/path`. '@' (snapshot) and '#' (bookmark)
/// are dataset-object syntax, not filesystem names, so they are rejected here.
/// Charset per zfs(8) / zfsconcepts(7): alphanumerics plus '-', '_', '.', ':'.
fn valid_dataset_name(ds: &str) -> bool {
    if !ds.contains('/') || ds.contains('@') || ds.contains('#') {
        return false;
    }
    if ds.starts_with('/') || ds.ends_with('/') || ds.contains("//") {
        return false;
    }
    ds.split('/').all(|c| {
        !c.is_empty()
            && c.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | ':'))
    })
}

fn valid_domain_name(n: &str) -> bool {
    let mut chars = n.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && n.len() <= 63
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostname_rules() {
        assert!(valid_hostname("void-workstation"));
        assert!(valid_hostname("a.b.c"));
        assert!(!valid_hostname("-lead"));
        assert!(!valid_hostname("trail."));
        assert!(!valid_hostname(""));
        assert!(!valid_hostname("space name"));
    }

    #[test]
    fn dataset_name_rules() {
        assert!(valid_dataset_name("zroot/home"));
        assert!(valid_dataset_name("zroot/usr/ports"));
        assert!(valid_dataset_name("tank/weird:name"));
        assert!(!valid_dataset_name("zroot@snap"));
        assert!(!valid_dataset_name("nopool"));
        assert!(!valid_dataset_name("zroot//double"));
        assert!(!valid_dataset_name("/zroot"));
    }

    #[test]
    fn domain_name_rules() {
        assert!(valid_domain_name("web"));
        assert!(valid_domain_name("ai-infra"));
        assert!(!valid_domain_name("-web"));
        assert!(!valid_domain_name(""));
    }
}
