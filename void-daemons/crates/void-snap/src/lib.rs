//! void-snap — scheduled ZFS snapshots, retention policy, zero-copy clones
//! and resumable replication for UnlimitedVoid BSD (blueprint Stage 3).
//!
//! Design rules carried over from Stage 2 (see docs/STAGE-02.md):
//! * Every FreeBSD command lives in `catalog` as a doc-cited argv vector;
//!   nothing executes unless an [`executor::Executor`] runs it.
//! * `RealExecutor` refuses non-FreeBSD hosts at runtime (`uname -s`), so the
//!   same binary can plan offline anywhere but can only mutate FreeBSD.
//! * The retention engine is pure logic over snapshot records — the unit and
//!   integration tests exercise the real engine, never a mock ZFS.
//! * Safety: only snapshots matching the configured prefix AND parseable by
//!   our naming scheme are ever candidates for deletion. Foreign snapshots,
//!   future-dated snapshots and the newest snapshot are always kept.
//! * Restore is clone-then-mount; v1 never issues `zfs rollback` (destructive
//!   against the live dataset). See `restore`.

pub mod catalog;
pub mod executor;
pub mod policy;
pub mod restore;
pub mod schedule;
pub mod send;

/// Snapshot name prefix owned by void-snap. Pruning never touches names that
/// do not start with the configured prefix (default: this constant).
pub const SNAP_PREFIX: &str = "uv-";

/// UTC timestamp format embedded in snapshot names, e.g.
/// `uv-auto-20261216T101500`.
pub const NAME_FMT: &str = "%Y%m%dT%H%M%S";

/// Current wall-clock time as Unix epoch seconds.
pub fn now_epoch() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Build a snapshot short name for `kind` (e.g. `auto`, `manual`).
pub fn make_snapshot_name(kind: &str) -> String {
    format!(
        "{}{}-{}",
        SNAP_PREFIX,
        kind,
        chrono::Utc::now().format(NAME_FMT)
    )
}

/// Parse a short snapshot name created by [`make_snapshot_name`] against a
/// prefix. Returns `(kind, epoch)` or `None` if the name does not belong to
/// us (wrong prefix, unparseable timestamp). Anything `None` here is treated
/// as foreign by the retention engine and never deleted.
pub fn parse_snapshot_name_with(short: &str, prefix: &str) -> Option<(String, i64)> {
    let rest = short.strip_prefix(prefix)?;
    let (kind, ts) = rest.split_once('-')?;
    if kind.is_empty() || !kind.chars().all(|c| c.is_ascii_lowercase()) {
        return None;
    }
    let epoch = chrono::NaiveDateTime::parse_from_str(ts, NAME_FMT)
        .ok()?
        .and_utc()
        .timestamp();
    Some((kind.to_string(), epoch))
}

/// Parse against the default [`SNAP_PREFIX`].
pub fn parse_snapshot_name(short: &str) -> Option<(String, i64)> {
    parse_snapshot_name_with(short, SNAP_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_roundtrip() {
        let name = make_snapshot_name("auto");
        assert!(name.starts_with("uv-auto-"));
        let (kind, epoch) = parse_snapshot_name(&name).expect("our own name must parse");
        assert_eq!(kind, "auto");
        let now = chrono::Utc::now().timestamp();
        assert!((epoch - now).abs() < 5, "embedded timestamp should be ~now");
    }

    #[test]
    fn foreign_names_do_not_parse() {
        assert!(parse_snapshot_name("manualsnap").is_none());
        assert!(parse_snapshot_name("other-20261216T101500").is_none());
        assert!(parse_snapshot_name("uv-auto-notatime").is_none());
        assert!(parse_snapshot_name("uv--20261216T101500").is_none());
        assert!(parse_snapshot_name("uv-AUTO-20261216T101500").is_none());
    }
}
