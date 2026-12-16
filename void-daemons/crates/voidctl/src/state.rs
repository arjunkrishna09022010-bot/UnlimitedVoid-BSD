//! State model: what voidctl *wants* the machine to look like (derived from
//! system.toml) vs what the machine *actually* looks like (observed state,
//! collected live on FreeBSD or loaded from a JSON snapshot elsewhere).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use void_config::SystemConfig;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ObservedState {
    #[serde(default)]
    pub packages: BTreeSet<String>,
    #[serde(default)]
    pub sysctl: BTreeMap<String, String>,
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub loader: BTreeMap<String, String>,
    /// dataset -> property -> value (only the properties voidctl manages)
    #[serde(default)]
    pub zfs_datasets: BTreeMap<String, BTreeMap<String, String>>,
    /// SHA-256 of voidctl's *own* managed pf rules file
    /// (see freebsd::collect_live_state for why this is not the live pfctl
    /// ruleset — documented limitation of this stage).
    #[serde(default)]
    pub pf_rules_sha256: Option<String>,
    #[serde(default)]
    pub domains: BTreeMap<String, ObservedDomain>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ObservedDomain {
    pub running: bool,
    pub vnet: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DesiredDomain {
    pub vnet: bool,
    pub autostart: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DesiredState {
    pub packages_install: BTreeSet<String>,
    pub packages_remove: BTreeSet<String>,
    pub sysctl: BTreeMap<String, String>,
    /// The declared hostname (applied at runtime and persisted via sysrc —
    /// review finding M12: previously validated but never applied).
    pub hostname: String,
    pub loader: BTreeMap<String, String>,
    pub zfs_datasets: BTreeMap<String, BTreeMap<String, String>>,
    /// SHA-256 of the desired ruleset text (rules joined with '\n', no
    /// trailing newline). collect_live_state canonicalizes the managed file
    /// to the same form before hashing, so an applied ruleset converges
    /// (review finding H7).
    /// None = firewall unmanaged, voidctl must not touch pf at all.
    pub pf_rules_sha256: Option<String>,
    pub domains: BTreeMap<String, DesiredDomain>,
}

impl DesiredState {
    pub fn from_config(cfg: &SystemConfig) -> Self {
        let pf_rules_sha256 = if cfg.firewall.enabled {
            Some(sha256_hex(cfg.firewall.rules.join("\n").as_bytes()))
        } else {
            None
        };
        let mut domains = BTreeMap::new();
        for d in &cfg.domains {
            domains.insert(
                d.name.clone(),
                DesiredDomain {
                    vnet: d.vnet,
                    autostart: d.autostart,
                },
            );
        }
        DesiredState {
            packages_install: cfg.packages.install.iter().cloned().collect(),
            packages_remove: cfg.packages.remove.iter().cloned().collect(),
            sysctl: cfg.sysctl.clone(),
            hostname: cfg.system.hostname.clone(),
            loader: cfg.loader.clone(),
            zfs_datasets: cfg.zfs.datasets.clone(),
            pf_rules_sha256,
            domains,
        }
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn load_state_json(text: &str) -> Result<ObservedState, String> {
    serde_json::from_str(text).map_err(|e| format!("invalid state JSON: {e}"))
}
