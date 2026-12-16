# Stage 3 — void-snap (scheduled snapshots, retention, clones, replication)

**Status:** implemented; pure-Rust portions executed and green on the host toolchain; every FreeBSD-facing command remains unverified (L1/L2). Clippy-clean, zero warnings.
**Date:** December 16, 2026
**Scope discipline:** this stage adds snapshot/clone/replication tooling only. No kernel, no installer, no jail runtime. Stage 1's VM gate (`UV-STAGE1-TEST-PASS`) and Stage 2's checklist still stand before deeper stages.

---

## 1. What was built

```
void-daemons/
├── Cargo.toml                            # workspace: + void-snap member, + chrono
├── etc/void-snap-policy.example.toml     # worked example of the retention policy
└── crates/void-snap/
    ├── Cargo.toml
    ├── src/lib.rs        # name scheme (uv-<kind>-<UTC ts>), prefix-aware parser + tests
    ├── src/policy.rs     # TOML policy, GFS retention engine, listing parser + tests
    ├── src/schedule.rs   # due-to-run decision with clock-skew refusal + tests
    ├── src/catalog.rs    # doc-cited FreeBSD argv catalog (zfs(8), ssh(1))
    ├── src/executor.rs   # Executor trait; RealExecutor (FreeBSD-gated); ScriptedExecutor
    ├── src/send.rs       # file / ssh:// targets, resumable send plans + tests
    ├── src/restore.rs    # clone-then-mount restore, NEVER zfs rollback + tests
    ├── src/main.rs       # clap CLI: snap/list/run/prune/clone/restore/send/resume
    └── tests/void_snap_tests.rs          # THE retention-policy test + THE restore test
```

Also committed in this stage's push: `tools/driver-db/` and `docs/DRIVER-STRATEGY.md` (driver policy pulled forward at the maintainer's request — see that document; no Stage 3 code depends on it).

### CLI surface

| Command | What it does | Works where |
| --- | --- | --- |
| `void-snap snap --dataset DS [--kind auto\|manual]` | create one snapshot now, name `uv-<kind>-<UTC ts>` | FreeBSD only |
| `void-snap list --dataset DS` | list snapshots, tagged `ours`/`foreign` with epochs | FreeBSD only |
| `void-snap run --policy FILE [--yes]` | schedule tick: snapshot if due, then prune (plan only without `--yes`) | FreeBSD only |
| `void-snap prune --policy FILE [--yes] [--json]` | retention only: keep/delete/foreign/future report | plan/JSON FreeBSD only |
| `void-snap clone --snapshot DS@N --target DS2 --mountpoint /path` | zero-copy clone (workspace pattern) | FreeBSD only |
| `void-snap restore --snapshot DS@N --target DS2 [--mountpoint /path]` | clone-then-mount copy-back; live data untouched | FreeBSD only |
| `void-snap send --snapshot DS@N --to file:PATH\|ssh://HOST/DS [--resume-token T]` | replication | FreeBSD only |
| `void-snap resume --token T --to ssh://HOST/DS` | resume an interrupted receive | FreeBSD only |
| `void-snap resume-token --dataset DS` | query the receive-side token | FreeBSD only |

Exit codes: `0` success/no-op/not-due, `1` usage or policy error, `2` operation failed mid-run, `3` refused by a safety gate (non-FreeBSD host).

### The retention engine (the core claim of this stage)

Grandfather-father-son over hour/day/week/month buckets, newest-first, a snapshot is kept if ANY class keeps it. Safety invariants, each one asserted by a test:

1. Only names that carry the configured prefix AND parse as `uv-<kind>-<YYYYMMDDTHHMMSS>` are ever deletion candidates.
2. Foreign snapshots (operator hand-made, other tools) are reported, never deleted — even if their names are similar.
3. Names in our namespace that fail to parse (a future format, a typo) are treated as foreign. Deletion candidates must positively parse.
4. Future-dated snapshots (clock skew) are never deletable and are reported separately.
5. The newest deletable snapshot is always kept, even under a sparse policy.
6. A policy with all keep counts zero is rejected at load ("refusing a policy that would delete everything").

The listing parser trusts the UTC timestamp embedded in OUR snapshot names, never the locale-dependent `creation` column; `creation` is only a cross-check that emits warnings on disagreement (>300 s) or non-numeric values. A parsing surprise therefore degrades to a warning, never a wrong deletion.

### Restore and replication design

* **Restore = clone → set mountpoint → mount.** `zfs rollback` is never issued; the live dataset is never mutated. The test asserts the exact three argvs AND the absence of any `rollback`/`destroy` argv. Cleanup (unmount + destroy of the clone) is printed for the operator, never automated.
* **Replication targets:** `file:PATH` (stdout of `zfs send` into a file; resumability correctly refused — a plain file cannot store receive state) and `ssh://HOST/DS` (local `zfs send` piped into `ssh host zfs receive -s DS`). On receive failure the error message carries the resume procedure; `send -t <token>` rebuilds the stream.
* **Scheduling:** `run` snapshots when the newest `uv-auto-*` snapshot is older than `schedule_minutes`; refuses to schedule at all if the newest snapshot is in the future (clock skew must be fixed first). Without `--yes` it only ever prints.

## 2. What actually executed (honest section)

Rust stable 1.100.1 (2026-11-25), Linux x86_64 sandbox, `cargo test --workspace`, `cargo clippy --workspace --all-targets` (zero warnings), binary smoke runs:

| Suite | Result |
| --- | --- |
| `void-config` (unchanged) | 3 + 13 passed |
| `voidctl` (unchanged) | 21 passed |
| `void-snap` unit tests (lib/policy/schedule/catalog/executor/send/restore) | 24 passed |
| `void-snap` integration tests (orchestration) | 4 passed |
| **Workspace total** | **65 passed, 0 failed** |

Binary smoke tests (real runs on Linux, exercising the refusal gates):

- `void-snap snap --dataset zroot/home` → `ERROR: REFUSED: ... this host is not FreeBSD`, exit **3**.
- `void-snap prune --policy etc/void-snap-policy.example.toml` → REFUSED, exit **3**.
- `void-snap run --policy /nonexistent.toml` → policy-load error, exit **1** (policy is validated before the platform gate by design).
- The committed example policy is itself exercised by `example_policy_file_parses` (catches doc/code drift).

Two Stage 2 files were touched, for lint hygiene only (all 37 Stage 2 tests still green): a doc-list indentation fix in `void-config`, a redundant `.into()` removed in `voidctl/freebsd.rs`, and one **justified** `#[allow(clippy::result_large_err)]` on `run_apply` — `ApplyFailure` deliberately embeds the partial journal; boxing it would buy nothing on this low-frequency path. The justification is commented at the site.

**What this proves and what it does not.** Executed claims: the GFS engine produces exactly the hand-computed keep/delete sets; foreign/malformed/future/newest snapshots survive every adversarial listing tried; prune aborts on the first failed destroy and never lets a foreign name reach an argv; restore emits exactly clone/set-mountpoint/mount and never rollback; the CLI refuses to touch a non-FreeBSD host. Still unverified: every zfs(8)/ssh(1) argv itself, and anything about real ZFS behavior — all L1/L2, gated by the checklist below.

## 3. FreeBSD verification checklist (run on a 14.x host or VM — test machines only)

1. `cargo test` in `void-daemons/` (Rust via `pkg install rust`): confirm 65/65.
2. Confirm each catalog flag against the man page on that host: `zfs(8)` `list -Hp -o name,creation -t snapshot` (does `-p` really print creation as epoch seconds?), `zfs clone`, `zfs set mountpoint=`, `zfs mount`, `zfs send`, `zfs send -t`, `zfs receive -s`, the `receive_resume_token` property (name and idle value per zfsprops(7)), `ssh(1)` remote-command argument passing.
3. `void-snap snap --dataset zroot/home` twice within one second — confirm the second fails cleanly with ZFS's duplicate-name error (exit 2, no partial state).
4. `void-snap list --dataset zroot/home` — hand-check `ours`/`foreign` tagging and epochs against `zfs list -t snapshot`.
5. On a **disposable test dataset** (e.g. a throwaway `zroot/snaptmp`): create 5 snapshots at known times, run `void-snap prune --policy <policy> --yes`, confirm exactly the policy-selected ones are destroyed and foreign snapshots survive.
6. Break the transfer deliberately: `void-snap send --snapshot ... --to ssh://host/zroot/b` with the network cut mid-stream — confirm the resume-token message, then `resume-token` + `resume` complete the transfer (this is the resumable-flag verification; the least-tested claim in this stage).
7. `void-snap restore --snapshot ... --target zroot/restore-test` — confirm the clone mounts, the live dataset is untouched, and the printed cleanup works.
8. Only then: promote Stage 3 claims to L3 in the evidence table, with the transaction log attached.

## 4. Unverified assumptions (each one, one gate away from L3)

| # | Assumption | Cited source | Level |
| --- | --- | --- | --- |
| 1 | `zfs list -Hp -o name,creation -t snapshot <ds>` emits `<full>\t<epoch>` lines | zfs(8) | L1 |
| 2 | `-p` makes `creation` numeric (epoch seconds) rather than a date string | zfs(8) | L1 |
| 3 | `zfs clone <snap> <fs>` requires same-pool target and does not auto-mount | zfs(8), zfsconcepts(7) | L1 |
| 4 | `zfs set mountpoint=<abs> <fs>` + `zfs mount <fs>` mounts the clone at the path | zfs(8), zfsprops(7) | L1 |
| 5 | `zfs send -t <token>` resumes a saved partial receive | zfs(8) | L1 |
| 6 | `zfs receive -s <ds>` stores partial state for resumability | zfs(8) | L1 |
| 7 | `receive_resume_token` exists as a readable property; idle value is "", "-", or "0" (our guess — verify what an idle dataset actually returns) | zfsprops(7) | L0 |
| 8 | `ssh host zfs receive -s ds` passes the argv intact to the remote zfs | ssh(1) | L2 |
| 9 | Deleting a prefix-filtered snapshot never affects datasets outside `<ds>` (snapshot destroy is name-scoped) | zfs(8) | L2 |
| 10 | Second-resolution snapshot names can collide under automated tight loops (accepted limitation; ZFS errors, we surface exit 2) | design choice | L1 |
| 11 | `/etc/unlimitedvoid/void-snap.toml` as the conventional policy location | our own convention | L1 |

## 5. Failure modes and what void-snap does about them

| Failure | Behavior |
| --- | --- |
| Clock skew (snapshot names in the future) | `run` refuses to schedule at all with a named error; future snapshots are pruned-protected and reported |
| A foreign tool creates snapshots with similar names | Never deletion candidates; the positive-parse rule (invariant 3) means even maliciously crafted `uv-*`-adjacent names are safe unless they parse exactly |
| Destroy fails mid-prune (e.g. snapshot is a clone origin) | Abort immediately; earlier deletions already happened (idempotent on re-run), the failing one and all later ones are left; error names the snapshot |
| Transfer dies mid-stream (network, remote reboot) | Receive-side keeps partial state (`-s`); error message names the resume procedure; `resume-token` + `resume` complete it |
| Operator runs it on a laptop running Linux | Every mutating command refuses before any spawn (exit 3); verified by the smoke tests in section 2 |
| Policy typo (dataset with `@`, all-zero keep counts) | Rejected at load with a collected message; prune never starts |

## 6. Red-team findings (caught during this stage's own execution)

1. **TOML table-header trap:** the first version of `etc/void-snap-policy.example.toml` put `prefix = "uv-"` *after* the `[keep]` header — in TOML that key belongs to `[keep]`, so the policy silently loaded with an empty prefix. The `example_policy_file_parses` test caught it on first run. Fixed twice over: the file was reordered with an explanatory comment, and `Policy.prefix` now defaults to the code-owned `uv-` constant rather than an empty string if the key is missing.
2. **GFS slot-stacking is surprising:** with `hourly=2 daily=2 weekly=1 monthly=1`, the two hourly slots land on the two globally newest snapshots (the newest is in every class's newest bucket). Hand-computed the exact sets and froze them in `gfs_retention_exact_sets`. Documented as standard GFS "kept by any class" semantics; the properties we actually need (newest survives, one per bucket, nothing foreign dies) hold.
3. **The parser trusts the name, not ZFS:** `creation` may come back locale-formatted or differently scaled (assumption 2). Decision: our names are authoritative; `creation` only warns. A hostile or weird listing can produce noise, never deletions.
4. **Resume-token idle value is a guess:** treating "", "-", "0" as "no pending receive" is explicitly L0 (assumption 7) and says so in the command's own output until verified.
5. **File targets cannot be resumable** — rather than silently writing partial files, `plan_send` refuses `--resume-token` with a file target and explains why; `run_stdout_to_file` names a possibly-partial file in its error.
6. **Defense in depth on the destructive path:** even though the engine is proven, `execute_deletes` re-parses each name against the prefix right before spawning `zfs destroy`, and aborts with exit 3 ("internal safety check failed") if any argv ever fails that check.

## 7. Evidence table

| Claim | Level | Evidence |
| --- | --- | --- |
| GFS retention engine produces exact keep/delete sets; all safety invariants hold | Executed (host toolchain) | 24 unit tests incl. hand-computed GFS scenario |
| Prune orchestration: list → decide → destroy exactly the picked, abort on first failure, foreign never touched | Executed (host toolchain, scripted executor) | integration tests |
| Restore = clone/set/mount, never rollback/destroy | Executed (host toolchain, scripted executor) | restore test |
| Resumable send argv wiring (send / send -t / receive -s / ssh pipe) | Executed (argv wiring only) | send tests |
| Non-FreeBSD refusal gates | Executed (real binary on Linux) | section 2 smoke runs, exit 3 |
| `zfs`/`ssh` argv correctness on a real host | L1/L2 | section 4 table, unverified on FreeBSD |
| Resumable transfer actually resumes | L0 | checklist §3.6 not yet run |
| End-to-end on a real FreeBSD VM | L0 | checklist §3 not yet run |

## 8. Stage gate

Stage 3 moves to L3 only after checklist §3 is executed on a FreeBSD 14.x test machine with logs attached. Per the blueprint's one-stage-at-a-time discipline, Stage 4 (Safe updates) scaffolding remains blocked on Stage 1's `UV-STAGE1-TEST-PASS` and this stage's checklist — unless the maintainer explicitly orders it forward, as happened with the driver policy (Stage 11), which is documented separately in `docs/DRIVER-STRATEGY.md`.
