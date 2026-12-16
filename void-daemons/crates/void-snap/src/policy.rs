//! Retention policy: the pure, testable heart of void-snap (blueprint Stage 3
//! requires "a retention-policy test").
//!
//! The engine implements grandfather-father-son (GFS) retention over snapshot
//! records. A snapshot is KEPT if any class keeps it; only snapshots kept by
//! no class are deleted. Safety invariants, enforced here and asserted by
//! tests:
//!
//! 1. Only snapshots whose short name starts with the policy prefix AND
//!    parses as one of our names are ever candidates for deletion.
//! 2. Foreign snapshots (any other name, including hand-made `zfs snapshot`
//!    calls by the operator) are reported but never deletable.
//! 3. Snapshots whose embedded timestamp lies in the future are never
//!    deletable (clock-skew guard) and are reported.
//! 4. The newest deletable snapshot is always kept, even under a sparse
//!    policy.
//! 5. A policy that would delete everything (all keep counts zero) is
//!    rejected at load time.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

/// How many snapshots to keep per GFS class.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct KeepCounts {
    #[serde(default = "default_hourly")]
    pub hourly: u32,
    #[serde(default = "default_daily")]
    pub daily: u32,
    #[serde(default = "default_weekly")]
    pub weekly: u32,
    #[serde(default = "default_monthly")]
    pub monthly: u32,
}

fn default_hourly() -> u32 {
    24
}
fn default_daily() -> u32 {
    7
}
fn default_weekly() -> u32 {
    4
}
fn default_monthly() -> u32 {
    6
}

impl Default for KeepCounts {
    fn default() -> Self {
        KeepCounts {
            hourly: default_hourly(),
            daily: default_daily(),
            weekly: default_weekly(),
            monthly: default_monthly(),
        }
    }
}

/// The void-snap policy file (TOML).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    /// The single dataset this policy manages (v1 scope).
    pub dataset: String,
    /// Minimum minutes between automatic snapshots in `void-snap run`.
    #[serde(default = "default_schedule")]
    pub schedule_minutes: u32,
    #[serde(default)]
    pub keep: KeepCounts,
    /// Snapshot-name prefix this policy owns. Never delete anything outside
    /// this namespace. Default: `uv-` (see lib.rs SNAP_PREFIX).
    #[serde(default = "default_prefix")]
    pub prefix: String,
}

fn default_schedule() -> u32 {
    60
}

fn default_prefix() -> String {
    crate::SNAP_PREFIX.to_string()
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            dataset: String::new(),
            schedule_minutes: default_schedule(),
            keep: KeepCounts::default(),
            prefix: crate::SNAP_PREFIX.to_string(),
        }
    }
}

impl Policy {
    pub fn validate(&self) -> Result<(), String> {
        if self.dataset.is_empty() {
            return Err("dataset must not be empty".to_string());
        }
        if self.dataset.starts_with('/') {
            return Err("dataset must be a ZFS filesystem name, not a path".to_string());
        }
        if self.dataset.contains(['@', '#']) {
            return Err("dataset must not contain '@' (snapshot) or '#' (bookmark)".to_string());
        }
        if self.dataset.split_whitespace().count() != 1 {
            return Err("dataset must not contain whitespace".to_string());
        }
        if self.schedule_minutes == 0 {
            return Err("schedule_minutes must be >= 1".to_string());
        }
        if self.prefix.is_empty() || self.prefix.contains(['@', '#']) {
            return Err("prefix must be non-empty and must not contain '@' or '#'".to_string());
        }
        if self.keep.hourly == 0
            && self.keep.daily == 0
            && self.keep.weekly == 0
            && self.keep.monthly == 0
        {
            return Err(
                "keep policy keeps nothing: at least one class must be > 0 (refusing a policy \
                 that would delete everything)"
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// Load and validate a policy file.
pub fn load_policy(path: &Path) -> Result<Policy, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read policy file {path:?}: {e}"))?;
    let policy: Policy =
        toml::from_str(&text).map_err(|e| format!("invalid TOML in {path:?}: {e}"))?;
    policy
        .validate()
        .map_err(|e| format!("invalid policy in {path:?}: {e}"))?;
    Ok(policy)
}

/// One snapshot as observed on the system. `full` is `dataset@short`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SnapshotRec {
    pub full: String,
    pub short: String,
    /// Authoritative timestamp. For snapshots whose name we can parse, this
    /// is the UTC time embedded in the NAME (not the dataset `creation`
    /// property — see collect_from_list_output).
    pub epoch: i64,
}

impl SnapshotRec {
    pub fn from_full(full: &str) -> Result<SnapshotRec, String> {
        let short = full
            .rsplit_once('@')
            .map(|(_, s)| s)
            .ok_or_else(|| format!("snapshot {full:?} does not contain '@'"))?
            .to_string();
        Ok(SnapshotRec {
            full: full.to_string(),
            short,
            epoch: 0,
        })
    }
}

/// Outcome of the retention decision. `delete` is the only destructive list;
/// everything else exists so the operator sees exactly why nothing else was
/// touched.
#[derive(Debug, Default, PartialEq)]
pub struct PrunePlan {
    pub keep: Vec<SnapshotRec>,
    pub delete: Vec<SnapshotRec>,
    /// Names not owned by this policy (wrong prefix, unparseable, hand-made).
    pub foreign: Vec<SnapshotRec>,
    /// Our snapshots with a timestamp in the future (clock skew). Kept.
    pub future: Vec<SnapshotRec>,
}

/// GFS bucketing: which "slot" an epoch occupies per class.
fn bucket_for(class: &str, epoch: i64) -> String {
    match class {
        "hourly" => (epoch.div_euclid(3600)).to_string(),
        "daily" => (epoch.div_euclid(86_400)).to_string(),
        "weekly" => (epoch.div_euclid(604_800)).to_string(),
        "monthly" => {
            use chrono::{Datelike, TimeZone, Utc};
            match Utc.timestamp_opt(epoch, 0).single() {
                Some(dt) => format!("{:04}-{:02}", dt.year(), dt.month()),
                None => format!("out-of-range-{epoch}"),
            }
        }
        _ => unreachable!("class list is fixed below"),
    }
}

/// Decide what to keep and delete. `now` is passed in so the engine is fully
/// deterministic under test.
pub fn decide(recs: Vec<SnapshotRec>, policy: &Policy, now: i64) -> Result<PrunePlan, String> {
    policy
        .validate()
        .map_err(|e| format!("invalid policy: {e}"))?;

    let mut plan = PrunePlan::default();
    let mut deletable: Vec<SnapshotRec> = Vec::new();

    for rec in recs {
        let ours = rec.short.starts_with(&policy.prefix)
            && crate::parse_snapshot_name_with(&rec.short, &policy.prefix).is_some();
        if !ours {
            plan.foreign.push(rec);
        } else if rec.epoch > now {
            plan.future.push(rec);
        } else {
            deletable.push(rec);
        }
    }

    // Newest first; ties broken by name for full determinism.
    deletable.sort_by(|a, b| b.epoch.cmp(&a.epoch).then_with(|| a.short.cmp(&b.short)));

    let mut keep_set: HashSet<String> = HashSet::new();
    let classes: [(&str, u32); 4] = [
        ("hourly", policy.keep.hourly),
        ("daily", policy.keep.daily),
        ("weekly", policy.keep.weekly),
        ("monthly", policy.keep.monthly),
    ];
    for (class, limit) in classes {
        if limit == 0 {
            continue;
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut kept: u32 = 0;
        for rec in &deletable {
            if kept >= limit {
                break;
            }
            let bucket = bucket_for(class, rec.epoch);
            if seen.insert(bucket) {
                keep_set.insert(rec.short.clone());
                kept += 1;
            }
        }
    }

    // Invariant 4: never delete the newest snapshot, whatever the policy says.
    if let Some(newest) = deletable.first() {
        keep_set.insert(newest.short.clone());
    }

    for rec in deletable {
        if keep_set.contains(&rec.short) {
            plan.keep.push(rec);
        } else {
            plan.delete.push(rec);
        }
    }
    Ok(plan)
}

/// Parse the stdout of the scriptable snapshot listing produced by
/// [`crate::catalog::zfs_list_snapshots_parseable`] into records.
///
/// Timestamp policy (documented in docs/STAGE-03.md): for snapshots we can
/// parse by NAME, the name-embedded UTC timestamp is authoritative and the
/// `creation` property is only a cross-check. Creation comes back as a
/// string; if it parses as an epoch integer and disagrees with the name by
/// more than 300 s, a warning is returned. If it does not parse (e.g. the
/// `-p` flag behaved differently than expected — that is exactly assumption
/// #2 in the stage report), we fall back to the name timestamp, or 0 for
/// foreign names. Foreign records with a bogus timestamp are harmless: they
/// are never deletion candidates.
pub fn collect_from_list_output(
    stdout: &str,
    prefix: &str,
) -> Result<(Vec<SnapshotRec>, Vec<String>), String> {
    let mut recs = Vec::new();
    let mut warnings = Vec::new();
    for line in stdout.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut fields = line.splitn(2, '\t');
        let (full, creation) = match (fields.next(), fields.next()) {
            (Some(f), Some(c)) => (f.trim(), c.trim()),
            _ => return Err(format!("malformed snapshot list line: {line:?}")),
        };
        if full.is_empty() {
            return Err(format!("empty snapshot name in line: {line:?}"));
        }
        let mut rec = SnapshotRec::from_full(full)?;
        let name_epoch = crate::parse_snapshot_name_with(&rec.short, prefix).map(|(_, e)| e);
        let creation_epoch = creation.parse::<i64>().ok();
        match (name_epoch, creation_epoch) {
            (Some(n), Some(c)) => {
                if (n - c).abs() > 300 {
                    warnings.push(format!(
                        "snapshot {full}: name timestamp and creation property disagree by \
                         {} s (name wins; check clock/timezone)",
                        (n - c).abs()
                    ));
                }
                rec.epoch = n;
            }
            (Some(n), None) => {
                warnings.push(format!(
                    "snapshot {full}: creation value {creation:?} is not an epoch integer \
                     (verify the -Hp listing assumption); using name timestamp"
                ));
                rec.epoch = n;
            }
            (None, Some(c)) => rec.epoch = c,
            (None, None) => rec.epoch = 0,
        }
        recs.push(rec);
    }
    Ok((recs, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_epoch() -> i64 {
        chrono::NaiveDateTime::parse_from_str("2026-01-01T00:00:00", "%Y-%m-%dT%H:%M:%S")
            .expect("fixed test date parses")
            .and_utc()
            .timestamp()
    }

    /// Build a record from a REAL parseable snapshot name; the epoch comes
    /// from the name itself, exactly like live collection would.
    fn our_rec(short: &str) -> SnapshotRec {
        let (_, epoch) =
            crate::parse_snapshot_name(short).expect("test snapshot name must parse");
        let mut r = SnapshotRec::from_full(&format!("zroot/home@{short}")).expect("contains @");
        r.epoch = epoch;
        r
    }

    fn short_policy(hourly: u32, daily: u32, weekly: u32, monthly: u32) -> Policy {
        Policy {
            dataset: "zroot/home".to_string(),
            schedule_minutes: 60,
            keep: KeepCounts {
                hourly,
                daily,
                weekly,
                monthly,
            },
            prefix: crate::SNAP_PREFIX.to_string(),
        }
    }

    #[test]
    fn all_zero_policy_rejected() {
        let p = short_policy(0, 0, 0, 0);
        assert!(p.validate().is_err());
        let p = short_policy(0, 0, 0, 1);
        assert!(p.validate().is_ok());
    }

    #[test]
    fn policy_dataset_rules() {
        let mut p = short_policy(1, 1, 1, 1);
        p.dataset = "/abs/path".to_string();
        assert!(p.validate().is_err());
        p.dataset = "zroot/home@snap".to_string();
        assert!(p.validate().is_err());
        p.dataset = "zroot/home".to_string();
        assert!(p.validate().is_ok());
    }

    /// THE retention-policy test (blueprint Stage 3). Hand-computed GFS
    /// scenario. Snapshots at t0+{1h, 1.5h, 2h, 3h, 25h, 26h, 192h}, policy
    /// hourly=2 daily=2 weekly=1 monthly=1. Documented quirk: GFS keeps a
    /// snapshot if ANY class keeps it, and walks classes newest-first, so the
    /// two hourly slots land on the two globally newest snapshots. What the
    /// safety properties need — the newest snapshots survive, exactly one per
    /// daily bucket survives, nothing unparseable is deleted — holds.
    #[test]
    fn gfs_retention_exact_sets() {
        // t0 = 2026-01-01T00:00:00Z. Snapshots at +1h, +1.5h, +2h, +3h,
        // +25h, +26h, +192h; policy hourly=2 daily=2 weekly=1 monthly=1.
        // Hand-computed: hourly buckets (epoch/3600) put +1h and +1.5h in the
        // same slot; the two hourly slots go to the two globally newest
        // snapshots (+192h, +26h); daily keeps one per day bucket (+192h,
        // +26h); weekly keeps +192h; monthly keeps +192h. KEEP = {+192h,
        // +26h}; DELETE = the other five.
        let recs = vec![
            our_rec("uv-auto-20260101T010000"),
            our_rec("uv-auto-20260101T013000"),
            our_rec("uv-auto-20260101T020000"),
            our_rec("uv-manual-20260101T030000"),
            our_rec("uv-auto-20260102T010000"),
            our_rec("uv-auto-20260102T020000"),
            our_rec("uv-auto-20260109T000000"),
        ];
        let policy = short_policy(2, 2, 1, 1);
        let now = base_epoch() + 300 * 86_400; // long after the newest
        let plan = decide(recs, &policy, now).expect("decides");

        let keep: Vec<&str> = plan.keep.iter().map(|r| r.short.as_str()).collect();
        let delete: Vec<&str> = plan.delete.iter().map(|r| r.short.as_str()).collect();
        assert!(keep.contains(&"uv-auto-20260109T000000"), "keep={keep:?}");
        assert!(keep.contains(&"uv-auto-20260102T020000"), "keep={keep:?}");
        assert_eq!(delete.len(), 5, "delete={delete:?}");
        assert!(delete.contains(&"uv-auto-20260101T013000"));
        assert!(delete.contains(&"uv-auto-20260101T010000"));
        assert!(delete.contains(&"uv-auto-20260101T020000"));
        assert!(delete.contains(&"uv-auto-20260102T010000"));
        assert!(delete.contains(&"uv-manual-20260101T030000"));
    }

    #[test]
    fn foreign_and_malformed_never_deleted() {
        let t0 = base_epoch();
        let recs = vec![
            our_rec("uv-auto-20260101T010000"),
            SnapshotRec::from_full("zroot/home@manualsnap").expect("@"),
            SnapshotRec::from_full("zroot/home@uv-auto-garbage").expect("@"),
            SnapshotRec::from_full("zroot/home@other-20260101T010000").expect("@"),
        ];
        let policy = short_policy(1, 1, 1, 1);
        let plan = decide(recs, &policy, t0 + 7200).expect("decides");
        assert!(plan.delete.is_empty(), "nothing deletable here");
        assert_eq!(plan.foreign.len(), 3, "foreign={:?}", plan.foreign);
        assert_eq!(plan.keep.len(), 1);
    }

    #[test]
    fn future_snapshots_kept_and_flagged() {
        let recs = vec![
            our_rec("uv-auto-20251231T120000"), // old, deletable
            our_rec("uv-auto-20260101T003000"), // newest deletable
            our_rec("uv-auto-20260101T030000"), // ahead of the operator clock
        ];
        let policy = short_policy(1, 1, 1, 1);
        // Operator clock sits at 00:30 — the 03:00 snapshot is 2.5 h ahead.
        let now = base_epoch() + 1800;
        let plan = decide(recs, &policy, now).expect("decides");
        assert_eq!(plan.delete.len(), 1, "delete={:?}", plan.delete);
        assert_eq!(plan.delete[0].short, "uv-auto-20251231T120000");
        assert_eq!(plan.future.len(), 1, "future={:?}", plan.future);
        assert_eq!(plan.future[0].short, "uv-auto-20260101T030000");
    }

    #[test]
    fn sparse_policy_still_keeps_newest() {
        let recs = vec![
            our_rec("uv-auto-20260101T010000"),
            our_rec("uv-auto-20260101T020000"),
        ];
        let policy = short_policy(0, 0, 0, 1); // monthly=1 only
        let now = base_epoch() + 3 * 3600;
        let plan = decide(recs, &policy, now).expect("decides");
        let keep: Vec<&str> = plan.keep.iter().map(|r| r.short.as_str()).collect();
        assert_eq!(keep, vec!["uv-auto-20260101T020000"]);
        assert_eq!(plan.delete.len(), 1);
    }

    #[test]
    fn collect_parses_and_warns_on_skew() {
        let t0 = base_epoch();
        let good = "zroot/home@uv-auto-20260101T010000";
        let out = format!("{good}\t{}\nzroot/home@manualsnap\t12345\n", t0 + 3600);
        let (recs, warnings) = collect_from_list_output(&out, crate::SNAP_PREFIX).expect("parses");
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].epoch, t0 + 3600);
        assert_eq!(recs[1].epoch, 12_345);
        assert!(warnings.is_empty(), "warnings={warnings:?}");

        // Name says 01:00, creation says 03:00 -> warning, name wins.
        let out = format!("{good}\t{}", t0 + 3 * 3600);
        let (recs, warnings) = collect_from_list_output(&out, crate::SNAP_PREFIX).expect("parses");
        assert_eq!(recs[0].epoch, t0 + 3600);
        assert_eq!(warnings.len(), 1);
    }
}
