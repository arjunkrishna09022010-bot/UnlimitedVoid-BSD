//! Catalog of FreeBSD commands used by void-update, in the repo-wide
//! discipline (docs/STAGE-02.md §1): every argv carries a man-page citation
//! and an UNVERIFIED tag until it has run on a FreeBSD 14.x host. Nothing in
//! this module executes anything — argv vectors are only ever handed to an
//! [`crate::orchestrate::Executor`].
//!
//! The Stage 4 risk register (docs/STAGE-04.md §4) is dominated by bectl(8)
//! flag semantics: especially whether `activate -t` (temporary, one boot)
//! exists and what `bectl list` Active-column flags mean.

/// Which patching mechanism runs inside the candidate BE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchMode {
    /// `pkg -c <mount> upgrade -y` — package-base only. Default.
    Pkg,
    /// `freebsd-update -b <mount> fetch install` — full OS patch sets.
    Os,
}

impl PatchMode {
    pub fn parse(s: &str) -> Result<PatchMode, String> {
        match s {
            "pkg" => Ok(PatchMode::Pkg),
            "os" => Ok(PatchMode::Os),
            other => Err(format!("unknown patch mode {other:?} (use pkg|os)")),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            PatchMode::Pkg => "pkg",
            PatchMode::Os => "os",
        }
    }
}

/// List boot environments. UNVERIFIED(L1): bectl(8) — output columns
/// "Name Active Mountpoint Space"; the Active column carries flag letters
/// ('N' next-boot, 'R' mounted, 'T' temporary — exact semantics to verify).
/// Our parser keys on 'N'; if the real flag is different, this must be fixed
/// and the STAGE-04 checklist updated BEFORE any real prepare run.
pub fn bectl_list() -> Vec<String> {
    vec!["bectl".into(), "list".into()]
}

/// Create a boot environment from the active one. UNVERIFIED(L1): bectl(8)
/// `create <name>` (same primitive Stage 1's installer and Stage 2's
/// pre-apply safety net rely on).
pub fn bectl_create(name: &str) -> Vec<String> {
    vec!["bectl".into(), "create".into(), name.into()]
}

/// Mount a boot environment under /tmp and print the mountpoint.
/// UNVERIFIED(L1): bectl(8) `mount <name>` — "returns the mountpoint on
/// standard output". Verify output format (bare path vs. decorated text).
pub fn bectl_mount(name: &str) -> Vec<String> {
    vec!["bectl".into(), "mount".into(), name.into()]
}

/// Unmount a mounted boot environment. UNVERIFIED(L1): bectl(8) `umount`
/// accepts the BE name or the mountpoint; we pass the mountpoint returned by
/// `mount` to avoid name/mountpoint ambiguity.
pub fn bectl_umount(mountpoint: &str) -> Vec<String> {
    vec!["bectl".into(), "umount".into(), mountpoint.into()]
}

/// Activate a BE for the next boot; with `temporary`, for ONE boot only.
/// UNVERIFIED(L1/L0): the `-t` (temporary) flag is the core of the blueprint's
/// "temporary activation" design. bectl(8) must be checked on 14.x: if `-t`
/// does not exist, the fallback design (one-shot activation + healthcheck
/// rollback) needs a documented redesign — that is the single most important
/// item on the STAGE-04 checklist.
pub fn bectl_activate(name: &str, temporary: bool) -> Vec<String> {
    if temporary {
        vec!["bectl".into(), "activate".into(), "-t".into(), name.into()]
    } else {
        vec!["bectl".into(), "activate".into(), name.into()]
    }
}

/// Package-only patchset inside the candidate BE.
/// Review finding M15: plain `chroot <dir> pkg …` leaves the candidate
/// without a mounted devfs, which breaks package scripts that touch device
/// nodes. `pkg -c <dir>` makes pkg(8) set up the chroot environment itself
/// (pkg(8) GLOBAL OPTIONS: `-c, --chroot <directory>`), which is the safer
/// documented path. UNVERIFIED(L2): verify `pkg -c` behavior on 14.x in the
/// STAGE-04 checklist (item 5) before trusting `--mode pkg` for real.
pub fn chroot_pkg_upgrade(be_mount: &str) -> Vec<String> {
    vec![
        "pkg".into(),
        "-c".into(),
        be_mount.into(),
        "upgrade".into(),
        "-y".into(),
    ]
}

/// Full OS patchset into the candidate BE without chrooting.
/// UNVERIFIED(L1): freebsd-update(8) — `-b` targets an alternate system
/// directory; `fetch install` downloads and installs. Whether freebsd-update
/// is safe against a non-running BE root is exactly what the checklist must
/// prove before `--mode os` is used anywhere real.
pub fn freebsd_update_in_be(be_mount: &str) -> Vec<String> {
    vec![
        "freebsd-update".into(),
        "-b".into(),
        be_mount.into(),
        "fetch".into(),
        "install".into(),
    ]
}

/// Pool sanity check for preflight (any pool; output only needs to exist).
/// Core documented form of zpool(8) (low risk).
pub fn zpool_status() -> Vec<String> {
    vec!["zpool".into(), "status".into()]
}

/// Reboot now. Core documented form of shutdown(8) (low risk).
pub fn shutdown_reboot() -> Vec<String> {
    vec!["shutdown".into(), "-r".into(), "now".into()]
}

/// Parse `bectl list` output and return the BE that is active / next-boot.
/// UNVERIFIED(L1): the 'N' flag meaning ("next boot" vs "now") — if 14.x
/// uses different letters, this function and the STAGE-04 checklist item 2
/// must be corrected together. Returns None when the table cannot be parsed
/// or no active row exists (callers treat None as a preflight failure).
pub fn parse_bectl_list(stdout: &str) -> Option<String> {
    let mut lines = stdout.lines().filter(|l| !l.trim().is_empty());
    let header = lines.next()?;
    let cols: Vec<&str> = header.split_whitespace().collect();
    let name_idx = cols.iter().position(|c| *c == "Name")?;
    let active_idx = cols.iter().position(|c| *c == "Active")?;
    for line in lines {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() > active_idx && cols[active_idx].contains('N') {
            return Some(cols[name_idx].to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bectl_list_parsing_picks_the_active_row() {
        let out = "Name         Active  Mountpoint  Space\n\
                   default      NR      /           98.2G\n\
                   uv-upd-1000  -       -           0B\n";
        assert_eq!(parse_bectl_list(out).as_deref(), Some("default"));
    }

    #[test]
    fn bectl_list_parsing_tolerates_flag_combinations() {
        // Real tables show combined flags like "NR" or "T" for temporary.
        // The parser takes the FIRST row whose Active column contains 'N' —
        // in bectl output the currently/next-boot BE is that first row.
        // Exact flag semantics are verified in STAGE-04 checklist item 2.
        let out = "Name  Active  Mountpoint  Space\n\
                   a     NR      /           1G\n\
                   b     T       /tmp/.be-b  1G\n\
                   c     N       -           1G\n";
        assert_eq!(parse_bectl_list(out).as_deref(), Some("a"));
    }

    #[test]
    fn bectl_list_garbage_is_none() {
        assert_eq!(parse_bectl_list(""), None);
        assert_eq!(parse_bectl_list("some random text"), None);
        let no_active = "Name  Active  Mountpoint  Space\n\
                         a     -       -           1G\n";
        assert_eq!(parse_bectl_list(no_active), None);
    }

    #[test]
    fn patch_mode_parse_and_catalog_argv() {
        assert_eq!(PatchMode::parse("pkg"), Ok(PatchMode::Pkg));
        assert_eq!(PatchMode::parse("os"), Ok(PatchMode::Os));
        assert!(PatchMode::parse("yolo").is_err());

        assert_eq!(
            chroot_pkg_upgrade("/tmp/.be-x"),
            vec!["pkg", "-c", "/tmp/.be-x", "upgrade", "-y"]
        );
        assert_eq!(
            freebsd_update_in_be("/tmp/.be-x"),
            vec!["freebsd-update", "-b", "/tmp/.be-x", "fetch", "install"]
        );
        assert_eq!(
            bectl_activate("uv-upd-1", true),
            vec!["bectl", "activate", "-t", "uv-upd-1"]
        );
        assert_eq!(
            bectl_activate("default", false),
            vec!["bectl", "activate", "default"]
        );
    }
}
