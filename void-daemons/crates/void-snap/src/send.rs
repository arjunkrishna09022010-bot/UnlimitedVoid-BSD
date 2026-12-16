//! Replication: `zfs send` to a file on an external disk, or piped into a
//! (possibly remote) resumable `zfs receive`. Blueprint Stage 3: "zfs send |
//! zfs receive replication to an external disk or network target
//! (resumable)".
//!
//! Honesty note (docs/STAGE-03.md, assumption table): the resumable flags
//! (`receive -s`, `send -t`, `receive_resume_token`) are UNVERIFIED(L1) —
//! they are the least-verified part of this stage. The code paths exist, the
//! argvs are cited, and the failure path tells the operator exactly how to
//! resume; but nothing here has touched a FreeBSD host yet.

use crate::catalog;
use crate::executor::Executor;
use std::path::PathBuf;

/// Where a stream goes. Parsed from CLI text:
/// `file:<PATH>` or `ssh://<HOST>/<DATASET>` (the URL form avoids the ':'
/// ambiguity — dataset names may legally contain ':').
#[derive(Debug, Clone, PartialEq)]
pub enum SendTarget {
    File { path: PathBuf },
    Ssh { host: String, dataset: String },
}

pub fn parse_target(s: &str) -> Result<SendTarget, String> {
    if let Some(rest) = s.strip_prefix("file:") {
        if rest.is_empty() {
            return Err("file: target needs a path after the colon".to_string());
        }
        return Ok(SendTarget::File {
            path: PathBuf::from(rest),
        });
    }
    if let Some(rest) = s.strip_prefix("ssh://") {
        let (host, dataset) = rest
            .split_once('/')
            .ok_or("ssh:// target needs the form ssh://HOST/DATASET")?;
        if host.is_empty() || dataset.is_empty() {
            return Err("ssh:// target needs a non-empty host and dataset".to_string());
        }
        return Ok(SendTarget::Ssh {
            host: host.to_string(),
            dataset: dataset.to_string(),
        });
    }
    Err(format!(
        "unknown target {s:?}: use file:<PATH> or ssh://<HOST>/<DATASET>"
    ))
}

/// One step of a replication plan.
#[derive(Debug)]
pub enum SendStep {
    /// Write the producer's stdout into a local file.
    ToFile { argv: Vec<String>, path: PathBuf },
    /// producer stdout -> consumer stdin.
    Pipe {
        producer: Vec<String>,
        consumer: Vec<String>,
    },
}

#[derive(Debug)]
pub struct SendPlan {
    pub label: String,
    pub steps: Vec<SendStep>,
}

/// Build the plan. `snapshot_full` is required for a fresh full send;
/// `resume_token` replaces it (the stream is a continuation, not a snapshot).
pub fn plan_send(
    snapshot_full: Option<&str>,
    target: &SendTarget,
    resume_token: Option<&str>,
) -> Result<SendPlan, String> {
    let producer = match (snapshot_full, resume_token) {
        (Some(snap), Some(tok)) => {
            return Err(format!(
                "pass either --snapshot ({snap:?}) or --resume-token ({tok:?}), not both"
            ));
        }
        (Some(snap), None) => {
            if !snap.contains('@') {
                return Err(format!("snapshot {snap:?} must be of the form DATASET@NAME"));
            }
            catalog::zfs_send_full(snap)
        }
        (None, Some(tok)) => {
            if tok.is_empty() {
                return Err("--resume-token must be non-empty".to_string());
            }
            catalog::zfs_send_resume(tok)
        }
        (None, None) => {
            return Err("nothing to send: pass --snapshot or --resume-token".to_string());
        }
    };
    match target {
        SendTarget::File { path } => {
            if resume_token.is_some() {
                return Err(
                    "resumable streams require a receiving ZFS dataset; a plain file target \
                     cannot store partial receive state. For files, simply re-run the full \
                     send (and consider --snapshot for the newer snapshot)."
                        .to_string(),
                );
            }
            Ok(SendPlan {
                label: format!("zfs send -> file {}", path.display()),
                steps: vec![SendStep::ToFile {
                    argv: producer,
                    path: path.clone(),
                }],
            })
        }
        SendTarget::Ssh { host, dataset } => {
            let consumer = catalog::ssh_receive(host, &catalog::zfs_receive_resumable(dataset));
            Ok(SendPlan {
                label: format!("zfs send -> ssh://{host}/{dataset}"),
                steps: vec![SendStep::Pipe {
                    producer,
                    consumer,
                }],
            })
        }
    }
}

/// Execute the plan sequentially; abort on the first failing step. The error
/// message carries the resume instructions (RealExecutor's run_pipe embeds
/// them; the scripted executor mirrors the wording so tests can assert it).
pub fn execute_send(plan: &SendPlan, exec: &dyn Executor) -> Result<(), String> {
    println!("send plan: {}", plan.label);
    for step in &plan.steps {
        match step {
            SendStep::ToFile { argv, path } => exec.run_stdout_to_file(argv, path)?,
            SendStep::Pipe {
                producer,
                consumer,
            } => exec.run_pipe(producer, consumer)?,
        }
    }
    Ok(())
}

/// Query the receive-side resume token of a local dataset. Returns None when
/// the reported value is one of "", "-", "0" — that mapping is a GUESS about
/// zfs behavior, flagged as UNVERIFIED in docs/STAGE-03.md; the checklist
/// step verifies what an idle dataset actually reports.
pub fn query_resume_token(
    exec: &dyn Executor,
    target_dataset: &str,
) -> Result<Option<String>, String> {
    let out = exec
        .run(&catalog::zfs_get_receive_resume_token(target_dataset))?
        .require("zfs get receive_resume_token")?;
    let v = out.stdout.trim();
    if v.is_empty() || v == "-" || v == "0" {
        Ok(None)
    } else {
        Ok(Some(v.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::ScriptedExecutor;

    #[test]
    fn target_parsing() {
        let t = parse_target("file:/mnt/backup/x.stream").expect("file ok");
        assert_eq!(
            t,
            SendTarget::File {
                path: PathBuf::from("/mnt/backup/x.stream")
            }
        );
        let t = parse_target("ssh://backuphost/zroot/backup").expect("ssh ok");
        assert_eq!(
            t,
            SendTarget::Ssh {
                host: "backuphost".to_string(),
                dataset: "zroot/backup".to_string()
            }
        );
        assert!(parse_target("scp:host:x").is_err());
        assert!(parse_target("file:").is_err());
        assert!(parse_target("ssh://onlyhost").is_err());
        // ':' inside a path or dataset stays unambiguous by construction.
        let t = parse_target("file:/mnt/weird:name/x").expect("file ok");
        assert!(matches!(t, SendTarget::File { .. }));
    }

    #[test]
    fn plan_full_send_to_ssh_wires_the_pipe() {
        let target = SendTarget::Ssh {
            host: "bh".to_string(),
            dataset: "zroot/b".to_string(),
        };
        let plan = plan_send(Some("zroot/home@uv-auto-20260101T010000"), &target, None)
            .expect("plan ok");
        match &plan.steps[0] {
            SendStep::Pipe { producer, consumer } => {
                assert_eq!(
                    producer,
                    &["zfs", "send", "zroot/home@uv-auto-20260101T010000"]
                );
                assert_eq!(
                    consumer,
                    &["ssh", "bh", "zfs", "receive", "-s", "zroot/b"]
                );
            }
            other => panic!("expected pipe, got {other:?}"),
        }
    }

    #[test]
    fn resume_plan_uses_send_t_and_rejects_file_target() {
        let target = SendTarget::Ssh {
            host: "bh".to_string(),
            dataset: "zroot/b".to_string(),
        };
        let plan = plan_send(None, &target, Some("tok123")).expect("plan ok");
        match &plan.steps[0] {
            SendStep::Pipe { producer, .. } => {
                assert_eq!(producer, &["zfs", "send", "-t", "tok123"]);
            }
            other => panic!("expected pipe, got {other:?}"),
        }
        let file = SendTarget::File {
            path: PathBuf::from("/tmp/x"),
        };
        assert!(plan_send(None, &file, Some("tok123")).is_err());
        assert!(plan_send(Some("a@b"), &file, Some("tok")).is_err());
        assert!(plan_send(None, &file, None).is_err());
    }

    #[test]
    fn execute_reports_resume_hint_on_pipe_failure() {
        let target = SendTarget::Ssh {
            host: "bh".to_string(),
            dataset: "zroot/b".to_string(),
        };
        let plan =
            plan_send(Some("zroot/home@uv-auto-20260101T010000"), &target, None).expect("plan");
        let mut ex = ScriptedExecutor::new();
        ex.fail_on.push("ssh bh zfs receive -s zroot/b".to_string());
        let err = execute_send(&plan, &ex).expect_err("must fail");
        assert!(err.contains("resume"), "error should mention resume: {err}");
        assert_eq!(ex.calls_snapshot().len(), 2);
    }
}
