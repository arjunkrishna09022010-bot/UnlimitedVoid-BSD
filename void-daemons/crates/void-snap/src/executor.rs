//! Execution layer: the [`Executor`] trait plus the two implementations.
//!
//! * [`RealExecutor`] — spawns real processes; refuses to run anything on a
//!   non-FreeBSD host (checked via `uname -s` at every call, defense in
//!   depth; the same check exists in the CLI dispatch).
//! * [`ScriptedExecutor`] — records every argv and returns scripted results,
//!   which is what makes the orchestration tests run anywhere (they prove
//!   WHICH commands would run, not that ZFS accepts them — that is the
//!   FreeBSD-host checklist's job).

use std::cell::RefCell;
use std::path::Path;
use std::process::{Command, Stdio};

/// Result of one command execution.
#[derive(Debug)]
pub struct RunOutput {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl RunOutput {
    /// Turn a finished run into an error if the command failed. The stderr
    /// is included, truncated, because a 2 MB zfs backtrace in a terminal is
    /// its own failure mode.
    pub fn require(self, label: &str) -> Result<RunOutput, String> {
        if self.ok {
            Ok(self)
        } else {
            Err(format!(
                "{label} failed with exit status != 0: {}",
                truncate(&self.stderr, 400)
            ))
        }
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max_chars).collect();
        format!("{cut}... [truncated]")
    }
}

pub trait Executor {
    /// Run a command to completion, capturing stdout/stderr.
    fn run(&self, argv: &[String]) -> Result<RunOutput, String>;
    /// Run a command, writing its stdout into a file (used for file-target
    /// replication). stderr is inherited so progress is visible live.
    fn run_stdout_to_file(&self, argv: &[String], path: &Path) -> Result<(), String>;
    /// Run two commands wired together: producer stdout -> consumer stdin
    /// (used for `zfs send | (ssh) zfs receive`). Both stderrs are inherited
    /// live — capturing them through pipes risks deadlock on long transfers.
    fn run_pipe(&self, producer: &[String], consumer: &[String]) -> Result<(), String>;
}

// ---------------------------------------------------------------------------
// RealExecutor
// ---------------------------------------------------------------------------

pub struct RealExecutor;

impl RealExecutor {
    /// Is this actually a FreeBSD host? Uses uname(1) rather than compile-time
    /// cfg! so the same binary can dry-run anywhere (mirrors voidctl).
    pub fn host_is_freebsd() -> bool {
        matches!(Command::new("uname").arg("-s").output(),
            Ok(o) if o.status.success()
                && String::from_utf8_lossy(&o.stdout).trim() == "FreeBSD")
    }

    /// Refuse before any spawn when not on FreeBSD.
    pub fn gate(what: &str) -> Result<(), String> {
        if Self::host_is_freebsd() {
            Ok(())
        } else {
            Err(format!(
                "REFUSED: cannot {what} — this host is not FreeBSD. void-snap only mutates \
                 ZFS on FreeBSD; offline analysis can be done through the library API."
            ))
        }
    }
}

impl Executor for RealExecutor {
    fn run(&self, argv: &[String]) -> Result<RunOutput, String> {
        Self::gate("run a ZFS command")?;
        if argv.is_empty() {
            return Err("internal error: empty argv".to_string());
        }
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]);
        let out = cmd
            .output()
            .map_err(|e| format!("failed to spawn {}: {e}", argv[0]))?;
        Ok(RunOutput {
            ok: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    fn run_stdout_to_file(&self, argv: &[String], path: &Path) -> Result<(), String> {
        Self::gate("write a zfs stream to a file")?;
        if argv.is_empty() {
            return Err("internal error: empty argv".to_string());
        }
        // Review finding M15: File::create silently TRUNCATES an existing
        // file — a re-run could destroy a previous (possibly complete) stream
        // without warning. Refuse instead; the operator deletes deliberately.
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => format!(
                    "refusing to overwrite existing stream file {path:?}: delete it first \
                     (a previous full or partial stream may be there)"
                ),
                _ => format!("cannot create target file {path:?}: {e}"),
            })?;
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]).stdout(Stdio::from(file));
        let status = cmd
            .status()
            .map_err(|e| format!("failed to spawn {}: {e}", argv[0]))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!(
                "{} failed with exit status != 0 (stream file {path:?} may be partial; \
                 delete it and re-run)",
                argv[0]
            ))
        }
    }

    fn run_pipe(&self, producer: &[String], consumer: &[String]) -> Result<(), String> {
        Self::gate("pipe a zfs stream into a receiver")?;
        if producer.is_empty() || consumer.is_empty() {
            return Err("internal error: empty argv in pipe".to_string());
        }
        let mut p = Command::new(&producer[0]);
        p.args(&producer[1..]).stdout(Stdio::piped());
        let mut producer_child = p
            .spawn()
            .map_err(|e| format!("failed to spawn {}: {e}", producer[0]))?;
        let producer_stdout = producer_child
            .stdout
            .take()
            .ok_or_else(|| "internal error: producer stdout not captured".to_string())?;

        let mut c = Command::new(&consumer[0]);
        c.args(&consumer[1..]).stdin(Stdio::from(producer_stdout));
        let mut consumer_child = c
            .spawn()
            .map_err(|e| format!("failed to spawn {}: {e}", consumer[0]))?;

        // Wait for the consumer first: its exit status is the meaningful one
        // (a short send is fine as long as the receive completed).
        let consumer_status = consumer_child
            .wait()
            .map_err(|e| format!("failed to wait for {}: {e}", consumer[0]))?;
        let producer_status = producer_child
            .wait()
            .map_err(|e| format!("failed to wait for {}: {e}", producer[0]))?;

        if !consumer_status.success() {
            return Err(format!(
                "{} failed; the transfer can be resumed — query the receive-side resume \
                 token and re-run with --resume-token (see void-snap resume)",
                consumer[0]
            ));
        }
        if !producer_status.success() {
            return Err(format!("{} failed mid-stream", producer[0]));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// ScriptedExecutor
// ---------------------------------------------------------------------------

/// Test double: records argvs, returns scripted results. Not thread-safe by
/// design (tests are single-threaded); `RefCell` keeps the trait methods
/// `&self`.
pub struct ScriptedExecutor {
    /// Exact `argv.join(" ")` strings that fail when invoked.
    pub fail_on: Vec<String>,
    /// Exact `argv.join(" ")` -> stdout for successful runs (listings).
    pub outputs: Vec<(String, String)>,
    pub calls: RefCell<Vec<Vec<String>>>,
}

impl ScriptedExecutor {
    pub fn new() -> ScriptedExecutor {
        ScriptedExecutor {
            fail_on: Vec::new(),
            outputs: Vec::new(),
            calls: RefCell::new(Vec::new()),
        }
    }

    pub fn argv_key(argv: &[String]) -> String {
        argv.join(" ")
    }

    pub fn calls_snapshot(&self) -> Vec<Vec<String>> {
        self.calls.borrow().clone()
    }

    fn scripted_run(&self, argv: &[String]) -> Result<RunOutput, String> {
        let key = Self::argv_key(argv);
        if self.fail_on.contains(&key) {
            return Ok(RunOutput {
                ok: false,
                stdout: String::new(),
                stderr: format!("scripted failure for: {key}"),
            });
        }
        let stdout = self
            .outputs
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        Ok(RunOutput {
            ok: true,
            stdout,
            stderr: String::new(),
        })
    }
}

impl Default for ScriptedExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl Executor for ScriptedExecutor {
    fn run(&self, argv: &[String]) -> Result<RunOutput, String> {
        self.calls.borrow_mut().push(argv.to_vec());
        self.scripted_run(argv)
    }

    fn run_stdout_to_file(&self, argv: &[String], _path: &Path) -> Result<(), String> {
        self.calls.borrow_mut().push(argv.to_vec());
        self.scripted_run(argv).map(|_| ())
    }

    fn run_pipe(&self, producer: &[String], consumer: &[String]) -> Result<(), String> {
        self.calls.borrow_mut().push(producer.to_vec());
        self.calls.borrow_mut().push(consumer.to_vec());
        for argv in [producer, consumer] {
            let key = Self::argv_key(argv);
            if self.fail_on.contains(&key) {
                return Err(format!(
                    "scripted pipe failure on: {key}; the transfer can be resumed — query \
                     the receive-side resume token and re-run with --resume-token"
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_is_char_safe() {
        let s = "é".repeat(600);
        let t = truncate(&s, 400);
        assert!(t.chars().count() > 400 && t.ends_with("[truncated]"));
        assert_eq!(truncate("short", 400), "short");
    }

    #[test]
    fn scripted_records_and_fails() {
        let mut ex = ScriptedExecutor::new();
        ex.fail_on
            .push("zfs destroy zroot/home@uv-auto-20260101T010000".to_string());
        let ok = ex
            .run(&["zfs".to_string(), "list".to_string()])
            .expect("ok run");
        assert!(ok.ok);
        let bad = ex
            .run(&[
                "zfs".to_string(),
                "destroy".to_string(),
                "zroot/home@uv-auto-20260101T010000".to_string(),
            ])
            .expect("scripted failures are Ok(RunOutput), not spawn errors");
        assert!(!bad.ok);
        assert_eq!(ex.calls_snapshot().len(), 2);
    }
}
