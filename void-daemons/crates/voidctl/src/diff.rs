//! The diff engine: desired state vs observed state -> ordered list of
//! planned changes. Pure logic, fully unit-tested; no system calls.

use crate::state::{DesiredState, ObservedState};
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Area {
    Packages,
    Sysctl,
    Hostname,
    Loader,
    Zfs,
    Firewall,
    Domains,
}

impl Area {
    pub fn order(self) -> u8 {
        match self {
            Area::Packages => 0,
            Area::Sysctl => 1,
            Area::Hostname => 2,
            Area::Loader => 3,
            Area::Zfs => 4,
            Area::Firewall => 5,
            Area::Domains => 6,
        }
    }
}

impl fmt::Display for Area {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Area::Packages => "packages",
            Area::Sysctl => "sysctl",
            Area::Hostname => "hostname",
            Area::Loader => "loader",
            Area::Zfs => "zfs",
            Area::Firewall => "firewall",
            Area::Domains => "domains",
        };
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChangeKind {
    Add,
    Remove,
    Modify,
}

impl fmt::Display for ChangeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            ChangeKind::Add => "add",
            ChangeKind::Remove => "remove",
            ChangeKind::Modify => "modify",
        };
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlannedChange {
    pub area: Area,
    pub kind: ChangeKind,
    /// packages: pkg name; sysctl/loader: key; domains: domain name;
    /// zfs dataset creation: dataset name; zfs property: "<dataset>:<prop>";
    /// firewall: "ruleset".
    pub target: String,
    /// For zfs changes only: the owning dataset, so apply never has to parse
    /// the ":" out of target (dataset names themselves may legally contain ':').
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desired: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Compare desired vs observed. Output is deterministically ordered:
/// by area (Packages, Sysctl, Hostname, Loader, Zfs, Firewall, Domains),
/// then target.
pub fn diff(desired: &DesiredState, observed: &ObservedState) -> Vec<PlannedChange> {
    let mut out: Vec<PlannedChange> = Vec::new();

    // Hostname (review finding M12: it was validated but never applied or
    // compared). One Modify change covers runtime + sysrc persistence.
    {
        let want = &desired.hostname;
        match &observed.hostname {
            None => out.push(PlannedChange {
                area: Area::Hostname,
                kind: ChangeKind::Modify,
                target: "hostname".to_string(),
                dataset: None,
                current: None,
                desired: Some(want.clone()),
                note: Some("current hostname not observable".to_string()),
            }),
            Some(cur) if cur != want => out.push(PlannedChange {
                area: Area::Hostname,
                kind: ChangeKind::Modify,
                target: "hostname".to_string(),
                dataset: None,
                current: Some(cur.clone()),
                desired: Some(want.clone()),
                note: None,
            }),
            _ => {}
        }
    }

    // Packages: only the two declared lists are managed. Anything else on the
    // machine is unmanaged and is never reported as drift.
    for name in &desired.packages_install {
        if !observed.packages.contains(name) {
            out.push(PlannedChange {
                area: Area::Packages,
                kind: ChangeKind::Add,
                target: name.clone(),
                dataset: None,
                current: None,
                desired: Some(name.clone()),
                note: None,
            });
        }
    }
    for name in &desired.packages_remove {
        if observed.packages.contains(name) {
            out.push(PlannedChange {
                area: Area::Packages,
                kind: ChangeKind::Remove,
                target: name.clone(),
                dataset: None,
                current: Some(name.clone()),
                desired: None,
                note: None,
            });
        }
    }

    // Sysctl: managed keys only; unmentioned keys are never touched.
    for (k, v) in &desired.sysctl {
        match observed.sysctl.get(k) {
            None => out.push(PlannedChange {
                area: Area::Sysctl,
                kind: ChangeKind::Add,
                target: k.clone(),
                dataset: None,
                current: None,
                desired: Some(v.clone()),
                note: Some("key not currently set (or not observable)".to_string()),
            }),
            Some(cur) if cur != v => out.push(PlannedChange {
                area: Area::Sysctl,
                kind: ChangeKind::Modify,
                target: k.clone(),
                dataset: None,
                current: Some(cur.clone()),
                desired: Some(v.clone()),
                note: None,
            }),
            _ => {}
        }
    }

    // Loader tunables (loader.conf(5)): same managed-keys-only policy.
    for (k, v) in &desired.loader {
        match observed.loader.get(k) {
            None => out.push(PlannedChange {
                area: Area::Loader,
                kind: ChangeKind::Add,
                target: k.clone(),
                dataset: None,
                current: None,
                desired: Some(v.clone()),
                note: Some("key missing from loader.conf".to_string()),
            }),
            Some(cur) if cur != v => out.push(PlannedChange {
                area: Area::Loader,
                kind: ChangeKind::Modify,
                target: k.clone(),
                dataset: None,
                current: Some(cur.clone()),
                desired: Some(v.clone()),
                note: None,
            }),
            _ => {}
        }
    }

    // ZFS: a missing dataset is one Add (create); existing datasets get one
    // change per diverging property.
    for (ds, props) in &desired.zfs_datasets {
        match observed.zfs_datasets.get(ds) {
            None => out.push(PlannedChange {
                area: Area::Zfs,
                kind: ChangeKind::Add,
                target: ds.clone(),
                dataset: Some(ds.clone()),
                current: None,
                desired: Some(format!("create with {} properties", props.len())),
                note: Some("dataset does not exist".to_string()),
            }),
            Some(obs) => {
                for (prop, val) in props {
                    match obs.get(prop) {
                        None => out.push(PlannedChange {
                            area: Area::Zfs,
                            kind: ChangeKind::Add,
                            target: format!("{ds}:{prop}"),
                            dataset: Some(ds.clone()),
                            current: None,
                            desired: Some(val.clone()),
                            note: None,
                        }),
                        Some(cur) if cur != val => out.push(PlannedChange {
                            area: Area::Zfs,
                            kind: ChangeKind::Modify,
                            target: format!("{ds}:{prop}"),
                            dataset: Some(ds.clone()),
                            current: Some(cur.clone()),
                            desired: Some(val.clone()),
                            note: None,
                        }),
                        _ => {}
                    }
                }
            }
        }
    }

    // Firewall: compare the hash of the desired ruleset with the hash of the
    // last-applied managed rules file. If we have no recorded hash, we cannot
    // prove convergence, so we plan a re-apply (idempotent, atomic).
    if let Some(want_sha) = &desired.pf_rules_sha256 {
        match &observed.pf_rules_sha256 {
            None => out.push(PlannedChange {
                area: Area::Firewall,
                kind: ChangeKind::Modify,
                target: "ruleset".to_string(),
                dataset: None,
                current: None,
                desired: Some(short_sha(want_sha)),
                note: Some("no recorded applied ruleset hash; ruleset will be re-applied".to_string()),
            }),
            Some(cur) if cur != want_sha => out.push(PlannedChange {
                area: Area::Firewall,
                kind: ChangeKind::Modify,
                target: "ruleset".to_string(),
                dataset: None,
                current: Some(short_sha(cur)),
                desired: Some(short_sha(want_sha)),
                note: None,
            }),
            _ => {}
        }
    }

    // Domains: Stage 2 validates and reports; provisioning is a later stage.
    for (name, want) in &desired.domains {
        match observed.domains.get(name) {
            None => out.push(PlannedChange {
                area: Area::Domains,
                kind: ChangeKind::Add,
                target: name.clone(),
                dataset: None,
                current: None,
                desired: Some(format!("vnet={}", want.vnet)),
                note: Some("domain creation is a stub in this stage".to_string()),
            }),
            Some(o) if o.vnet != want.vnet => out.push(PlannedChange {
                area: Area::Domains,
                kind: ChangeKind::Modify,
                target: name.clone(),
                dataset: None,
                current: Some(format!("vnet={}", o.vnet)),
                desired: Some(format!("vnet={}", want.vnet)),
                note: Some("domain mutation is a stub in this stage".to_string()),
            }),
            _ => {}
        }
    }

    out.sort_by(|a, b| {
        (a.area.order(), a.target.as_str()).cmp(&(b.area.order(), b.target.as_str()))
    });
    out
}

fn short_sha(s: &str) -> String {
    s.chars().take(8).collect()
}

impl fmt::Display for PlannedChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {} {}", self.area, self.kind, self.target)?;
        match (&self.current, &self.desired) {
            (Some(c), Some(d)) => write!(f, ": {c} -> {d}")?,
            (None, Some(d)) => write!(f, ": {d}")?,
            (Some(c), None) => write!(f, ": {c}")?,
            (None, None) => {}
        }
        if let Some(n) = &self.note {
            write!(f, "  ({n})")?;
        }
        Ok(())
    }
}
