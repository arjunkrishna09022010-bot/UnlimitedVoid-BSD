//! Catalog of FreeBSD commands used by void-snap, in the same discipline as
//! voidctl's catalog (docs/STAGE-02.md): every argv carries a man-page
//! citation and an evidence tag. Nothing here executes — the argv vectors are
//! only ever run by an [`crate::executor::Executor`], and `RealExecutor`
//! refuses non-FreeBSD hosts.
//!
//! The riskiest claims in this stage are the resumable-send flags
//! (`send -t`, `receive -s`, the `receive_resume_token` property). They are
//! OpenZFS features documented in zfs(8)/zfsconcepts(7) on FreeBSD, but they
//! have NEVER been executed by this project — treat them as UNVERIFIED(L1)
//! until the checklist in docs/STAGE-03.md section 3 passes on a FreeBSD
//! 14.x host.

/// Create one snapshot: `zfs snapshot <dataset>@<name>`.
/// Core documented form of zfs(8) (low risk).
pub fn zfs_snapshot_one(dataset: &str, name: &str) -> Vec<String> {
    vec!["zfs".into(), "snapshot".into(), format!("{dataset}@{name}")]
}

/// Scriptable snapshot listing for one dataset.
/// UNVERIFIED(L1): zfs(8) — `-H` scriptable (no headers, tab-separated),
/// `-p` parseable (dates as epoch seconds), `-o name,creation` column
/// selection, `-t snapshot` type filter. VERIFY all four on FreeBSD 14.x.
/// Our parser does not *trust* `creation` (see policy::collect_from_list_output):
/// it is a cross-check only, so a format surprise degrades to a warning,
/// never a wrong deletion.
pub fn zfs_list_snapshots_parseable(dataset: &str) -> Vec<String> {
    vec![
        "zfs".into(),
        "list".into(),
        "-Hp".into(),
        "-o".into(),
        "name,creation".into(),
        "-t".into(),
        "snapshot".into(),
        dataset.into(),
    ]
}

/// Destroy one snapshot. DESTRUCTIVE. Callers must gate this:
/// `policy::decide` puts only prefix-matching, name-parseable snapshots in
/// the delete list, the CLI requires `--yes`, and `RealExecutor` requires a
/// FreeBSD host. `zfs destroy <dataset>@<snapshot>` is the documented form.
pub fn zfs_destroy_snapshot(full_name: &str) -> Vec<String> {
    vec!["zfs".into(), "destroy".into(), full_name.into()]
}

/// Clone a snapshot into a new dataset (zero copy).
/// UNVERIFIED(L1): zfs(8) — `zfs clone <snapshot> <filesystem>`; the clone
/// must be in the same pool as the origin. Verify on FreeBSD 14.x.
pub fn zfs_clone(snapshot_full: &str, target: &str) -> Vec<String> {
    vec!["zfs".into(), "clone".into(), snapshot_full.into(), target.into()]
}

/// Set a dataset property (`mountpoint` here). Core documented zfs(8) form;
/// mountpoint semantics per zfsprops(7).
pub fn zfs_set_mountpoint(target: &str, mountpoint: &str) -> Vec<String> {
    vec![
        "zfs".into(),
        "set".into(),
        format!("mountpoint={mountpoint}"),
        target.into(),
    ]
}

/// Mount a dataset now. UNVERIFIED(L1): zfs(8) — `zfs mount <filesystem>`;
/// clones are not mounted automatically on creation. Verify.
pub fn zfs_mount(target: &str) -> Vec<String> {
    vec!["zfs".into(), "mount".into(), target.into()]
}

/// Full (non-incremental) stream of one snapshot to stdout.
/// Core documented form of `zfs send <snapshot>` (low risk).
pub fn zfs_send_full(snapshot_full: &str) -> Vec<String> {
    vec!["zfs".into(), "send".into(), snapshot_full.into()]
}

/// Incremental stream between two snapshots of the SAME dataset.
/// Review finding M15: only full sends existed; replication re-sent
/// everything every run. UNVERIFIED(L1): zfs(8) `-I <snap>` — "generate a
/// stream that packages all the intermediate snapshot[s] between the first
/// argument and the second"; verify on 14.x with two real snapshots before
/// trusting (STAGE-03 checklist).
pub fn zfs_send_incremental(from_snapshot: &str, to_snapshot: &str) -> Vec<String> {
    vec![
        "zfs".into(),
        "send".into(),
        "-I".into(),
        from_snapshot.into(),
        to_snapshot.into(),
    ]
}

/// Resume an interrupted receive-side stream.
/// UNVERIFIED(L1): zfs(8) — `zfs send -t <token>` resumes a stream whose
/// receive was saved with `receive -s`; the token is the
/// `receive_resume_token` property of the receiving dataset. This is the
/// single least-verified argv in the catalog. Verify on FreeBSD 14.x with a
/// deliberately interrupted receive before trusting it.
pub fn zfs_send_resume(token: &str) -> Vec<String> {
    vec!["zfs".into(), "send".into(), "-t".into(), token.into()]
}

/// Receive a stream into a dataset, saving partial state so an interrupted
/// transfer can be resumed. `-u` means the received dataset is NOT mounted
/// and its mountpoint property is not used — review finding M15: without
/// it, `zfs receive` could mount the incoming dataset over LIVE receiver
/// paths. UNVERIFIED(L1): zfs(8) — `-s` (store partial state) combined
/// with `-u` (no mount); verify both on 14.x (STAGE-03 checklist).
pub fn zfs_receive_resumable(target_dataset: &str) -> Vec<String> {
    vec![
        "zfs".into(),
        "receive".into(),
        "-s".into(),
        "-u".into(),
        target_dataset.into(),
    ]
}

/// Read the receive-side resume token of a (local) dataset.
/// UNVERIFIED(L1): `zfs get -Hp -o value receive_resume_token <ds>` —
/// property existence and the value's meaning ("-" when no receive is in
/// progress?) must be verified; our parser treats "", "-" and "0" as "no
/// token" which is a guess, not a documented fact.
pub fn zfs_get_receive_resume_token(target_dataset: &str) -> Vec<String> {
    vec![
        "zfs".into(),
        "get".into(),
        "-Hp".into(),
        "-o".into(),
        "value".into(),
        "receive_resume_token".into(),
        target_dataset.into(),
    ]
}

/// Run a zfs receive on a remote host via ssh(1). Review finding H8: the
/// remote command used to be appended as raw argv words (option injection
/// via the host, shell injection via the dataset). Now the host is
/// validated in send::validate_ssh_host BEFORE this function, and the
/// remote command is emitted as ONE argv element, each word POSIX
/// single-quoted, so the remote shell cannot reinterpret anything.
/// UNVERIFIED(L1): the remote zfs path assumed to be on the remote PATH;
/// verify with a real ssh target before trusting (STAGE-03 checklist).
pub fn ssh_receive(host: &str, remote_argv: &[String]) -> Vec<String> {
    let remote_cmd = remote_argv
        .iter()
        .map(|w| crate::send::shell_single_quote(w))
        .collect::<Vec<_>>()
        .join(" ");
    vec!["ssh".into(), host.into(), remote_cmd]
}
