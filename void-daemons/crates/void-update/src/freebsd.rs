//! The real-world executor. `RealExecutor` refuses to touch a non-FreeBSD
//! host unless dry-run; both branches print what they would do so `--dry-run`
//! output is the review surface for the STAGE-04 checklist.

use crate::orchestrate::Executor;
use std::path::Path;
use std::process::Command;

pub struct RealExecutor {
    /// true = print only. A dry-run is allowed on ANY host by design: the
    /// whole point is reviewing the exact argv sequence before FreeBSD.
    pub dry_run: bool,
}

/// Is this actually a FreeBSD host? uname(1) at runtime, not compile-time,
/// so the same binary can dry-run anywhere (mirrors voidctl/void-snap).
pub fn host_is_freebsd() -> bool {
    matches!(Command::new("uname").arg("-s").output(),
        Ok(o) if o.status.success()
            && String::from_utf8_lossy(&o.stdout).trim() == "FreeBSD")
}

/// True when the process runs as uid 0. Probed via `id -u` (core utility,
/// argument list exec) instead of pulling in libc bindings.
pub fn is_root() -> bool {
    matches!(Command::new("id").arg("-u").output(),
        Ok(o) if o.status.success()
            && String::from_utf8_lossy(&o.stdout).trim() == "0")
}

/// Privileged subcommands (prepare/activate/confirm/rollback) mutate boot
/// configuration and must run as root on a real host. `--dry-run` only
/// prints, so it stays available to unprivileged reviewers (review finding
/// L16: no root checks existed at all before).
pub fn require_root(dry_run: bool) -> Result<(), String> {
    if dry_run {
        return Ok(());
    }
    if is_root() {
        Ok(())
    } else {
        Err("this subcommand mutates the system and must run as root (use --dry-run to preview)".to_string())
    }
}

impl Executor for RealExecutor {
    fn run(&mut self, argv: &[String]) -> Result<String, String> {
        if argv.is_empty() {
            return Err("internal error: empty argv".to_string());
        }
        if self.dry_run {
            println!("dry-run: {}", argv.join(" "));
            return Ok(String::new());
        }
        if !host_is_freebsd() {
            return Err(format!(
                "REFUSED: `{}` — this host is not FreeBSD. Use --dry-run to review the plan.",
                argv[0]
            ));
        }
        let out = Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .map_err(|e| format!("failed to spawn `{}`: {e}", argv[0]))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(format!(
                "`{}` exited with {}: {}",
                argv.join(" "),
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }

    fn write_file(&mut self, path: &Path, content: &str) -> Result<(), String> {
        if self.dry_run {
            println!("dry-run: write {} ({} bytes)", path.display(), content.len());
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("creating {}: {e}", parent.display()))?;
        }
        std::fs::write(path, content).map_err(|e| format!("writing {}: {e}", path.display()))
    }
}
