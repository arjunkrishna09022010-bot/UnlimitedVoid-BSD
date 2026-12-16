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

/// Validate an ssh hostspec (review finding H8: it was passed to ssh(1)
/// unvalidated, so a host starting with '-' became an ssh OPTION).
/// Accepted: `[user@]host` where both tokens contain only alphanumerics and
/// `. _ - :` (brackets allowed on the host for `[ipv6]`), and nothing
/// starts with '-'. Anything else is rejected before it can reach argv.
pub fn validate_ssh_host(host: &str) -> Result<(), String> {
    let (user, hostpart) = match host.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, host),
    };
    let check = |tok: &str, what: &str| -> Result<(), String> {
        if tok.is_empty() {
            return Err(format!("ssh target: empty {what} in {host:?}"));
        }
        if tok.starts_with('-') {
            return Err(format!(
                "ssh target: {what} must not start with '-' (option injection): {host:?}"
            ));
        }
        if !tok
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':'))
        {
            return Err(format!("ssh target: illegal character in {what}: {host:?}"));
        }
        Ok(())
    };
    if let Some(u) = user {
        check(u, "user")?;
    }
    // Bracketed IPv6: strip the brackets, then re-check the inner address.
    let bare = if let Some(inner) = hostpart
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
    {
        inner
    } else {
        hostpart
    };
    check(bare, "host")?;
    if hostpart.starts_with('[') != hostpart.ends_with(']') {
        return Err(format!("ssh target: unbalanced brackets: {host:?}"));
    }
    Ok(())
}

/// Validate a ZFS dataset/filesystem name as a receive target (review
/// finding H8: it went into a remote shell string unquoted and unvalidated).
/// Same character set as the project's dataset rule: alphanumerics plus
/// `. _ : / -`, must contain '/', must not contain '@' '#' '%', no leading
/// '-', no empty components.
pub fn validate_target_dataset(ds: &str) -> Result<(), String> {
    if ds.is_empty() || ds.starts_with('-') {
        return Err(format!("dataset {ds:?} is empty or starts with '-'"));
    }
    if !ds.contains('/') || ds.contains(['@', '#', '%']) {
        return Err(format!(
            "dataset {ds:?} must look like pool/path without '@', '#' or '%'"
        ));
    }
    if ds.starts_with('/') || ds.ends_with('/') || ds.contains("//") {
        return Err(format!("dataset {ds:?} has empty path components"));
    }
    if !ds
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '/' | '-'))
    {
        return Err(format!("dataset {ds:?} contains illegal characters"));
    }
    Ok(())
}

/// POSIX-shell single-quote a string for use inside a remote command line
/// (review finding H8: the remote command used to be interpolated raw).
pub fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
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
        validate_ssh_host(host)?;
        validate_target_dataset(dataset)?;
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

/// Build the plan. Exactly one of the three sources applies:
/// - `snapshot_full` — full send of one snapshot;
/// - `incremental_from` + `snapshot_full` — incremental stream from
///   FROM@snap to TO@snap (review finding M15: only full sends existed);
/// - `resume_token` — continuation of an interrupted resumable receive.
pub fn plan_send(
    snapshot_full: Option<&str>,
    target: &SendTarget,
    resume_token: Option<&str>,
    incremental_from: Option<&str>,
) -> Result<SendPlan, String> {
    if incremental_from.is_some() && resume_token.is_some() {
        return Err("--from and --resume-token are mutually exclusive".to_string());
    }
    let producer = if let (Some(from), Some(to)) = (incremental_from, snapshot_full) {
        let (f_ds, _f_snap) = from
            .rsplit_once('@')
            .ok_or_else(|| format!("--from {from:?} must be of the form DATASET@NAME"))?;
        let (t_ds, _t_snap) = to
            .rsplit_once('@')
            .ok_or_else(|| format!("--snapshot {to:?} must be of the form DATASET@NAME"))?;
        if f_ds != t_ds {
            return Err(format!(
                "incremental send requires both snapshots on the SAME dataset ({f_ds:?} vs {t_ds:?})"
            ));
        }
        catalog::zfs_send_incremental(from, to)
    } else {
        match (snapshot_full, resume_token) {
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
                return Err(
                    "nothing to send: pass --snapshot, or --from with --snapshot, or --resume-token"
                        .to_string(),
                );
            }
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

    /// Review finding H8: hostile hosts/datasets must be rejected before
    /// they can become ssh argv words or remote shell text.
    #[test]
    fn hostile_ssh_targets_are_rejected() {
        // Option injection via a leading dash.
        assert!(parse_target("ssh://-oProxyCommand=evil/zroot/b").is_err());
        assert!(validate_ssh_host("-oProxyCommand=evil").is_err());
        assert!(validate_ssh_host("user@-evilhost").is_err());
        // Shell metacharacters in the dataset.
        assert!(parse_target("ssh://bh/zroot/b;rm -rf /").is_err());
        assert!(parse_target("ssh://bh/$(reboot)").is_err());
        assert!(parse_target("ssh://bh/zroot/b@snap").is_err());
        assert!(validate_target_dataset("nodslash").is_err());
        // Legitimate user@host and dotted names still pass.
        assert!(validate_ssh_host("backup@backup.corp.example.com").is_ok());
        assert!(validate_ssh_host("[2001:db8::1]").is_ok());
        assert!(validate_target_dataset("zroot/backup").is_ok());
        assert!(validate_target_dataset("pool/Weird:name_2").is_ok());
    }

    #[test]
    fn remote_command_is_shell_quoted() {
        let consumer =
            catalog::ssh_receive("bh", &catalog::zfs_receive_resumable("zroot/b"));
        // The remote command arrives as ONE argv element, fully single-quoted.
        assert_eq!(consumer.len(), 3);
        assert_eq!(consumer[0], "ssh");
        assert_eq!(consumer[1], "bh");
        assert_eq!(
            consumer[2],
            "'zfs' 'receive' '-s' '-u' 'zroot/b'",
            "remote argv must be quoted as a single shell word"
        );
        // A name containing a single quote must not break out of the quotes.
        assert_eq!(shell_single_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    fn plan_full_send_to_ssh_wires_the_pipe() {
        let target = SendTarget::Ssh {
            host: "bh".to_string(),
            dataset: "zroot/b".to_string(),
        };
        let plan = plan_send(
            Some("zroot/home@uv-auto-20260101T010000"),
            &target,
            None,
            None,
        )
        .expect("plan ok");
        match &plan.steps[0] {
            SendStep::Pipe { producer, .. } => {
                assert_eq!(
                    producer,
                    &["zfs", "send", "zroot/home@uv-auto-20260101T010000"]
                );
            }
            other => panic!("expected pipe, got {other:?}"),
        }
    }

    /// Review finding M15: incremental sends now exist (send -I from a
    /// previous to a newer snapshot, same dataset).
    #[test]
    fn incremental_send_plans_send_i() {
        let target = SendTarget::Ssh {
            host: "bh".to_string(),
            dataset: "zroot/b".to_string(),
        };
        let plan = plan_send(
            Some("zroot/home@uv-auto-20260102T010000"),
            &target,
            None,
            Some("zroot/home@uv-auto-20260101T010000"),
        )
        .expect("plan ok");
        match &plan.steps[0] {
            SendStep::Pipe { producer, .. } => assert_eq!(
                producer,
                &[
                    "zfs",
                    "send",
                    "-I",
                    "zroot/home@uv-auto-20260101T010000",
                    "zroot/home@uv-auto-20260102T010000"
                ]
            ),
            other => panic!("expected pipe, got {other:?}"),
        }
        // Cross-dataset incrementals are invalid.
        assert!(plan_send(
            Some("zroot/other@uv-auto-20260102T010000"),
            &target,
            None,
            Some("zroot/home@uv-auto-20260101T010000")
        )
        .is_err());
        // --from with --resume-token is invalid.
        assert!(plan_send(None, &target, Some("tok"), Some("zroot/home@a")).is_err());
    }

    #[test]
    fn resume_plan_uses_send_t_and_rejects_file_target() {
        let target = SendTarget::Ssh {
            host: "bh".to_string(),
            dataset: "zroot/b".to_string(),
        };
        let plan = plan_send(None, &target, Some("tok123"), None).expect("plan ok");
        match &plan.steps[0] {
            SendStep::Pipe { producer, .. } => {
                assert_eq!(producer, &["zfs", "send", "-t", "tok123"]);
            }
            other => panic!("expected pipe, got {other:?}"),
        }
        let file = SendTarget::File {
            path: PathBuf::from("/tmp/x"),
        };
        assert!(plan_send(None, &file, Some("tok123"), None).is_err());
        assert!(plan_send(Some("a@b"), &file, Some("tok"), None).is_err());
        assert!(plan_send(None, &file, None, None).is_err());
    }

    #[test]
    fn execute_reports_resume_hint_on_pipe_failure() {
        let target = SendTarget::Ssh {
            host: "bh".to_string(),
            dataset: "zroot/b".to_string(),
        };
        let plan = plan_send(
            Some("zroot/home@uv-auto-20260101T010000"),
            &target,
            None,
            None,
        )
        .expect("plan");
        let mut ex = ScriptedExecutor::new();
        ex.fail_on
            .push("ssh bh 'zfs' 'receive' '-s' '-u' 'zroot/b'".to_string());
        let err = execute_send(&plan, &ex).expect_err("must fail");
        assert!(err.contains("resume"), "error should mention resume: {err}");
        assert_eq!(ex.calls_snapshot().len(), 2);
    }
}
