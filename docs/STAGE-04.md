# Stage 4 — Safe updates (candidate BE + boot-time health gate)

**Status:** implemented; the pure-Rust state machine, command catalog and orchestration are executed and green on the host toolchain; every FreeBSD-facing command (and the rc script) remains unverified (L1/L2). Clippy-clean, zero warnings.
**Date:** December 16, 2026
**Scope discipline:** this stage adds the update lifecycle only. It does not wire the healthcheck into the installer's rc.conf (Stage 1 follow-up), does not implement jail/domain patching, and does not touch `freebsd-update` on the *running* system. Stage 1's VM gate (`UV-STAGE1-TEST-PASS`) still stands before any real run.

---

## 1. What was built

```
void-daemons/crates/void-update/       # new workspace member
├── Cargo.toml
├── src/lib.rs        # crate map + design notes (why reboot logic stays in sh)
├── src/state.rs      # Phase enum, legal-transition matrix, journaled UpdateState + tests
├── src/catalog.rs    # doc-cited argv catalog (bectl, chroot pkg, freebsd-update) + tests
├── src/orchestrate.rs  # prepare / activate / rollback flows + THE scripted-executor tests
├── src/freebsd.rs    # RealExecutor (FreeBSD gate, --dry-run escapes the gate)
└── src/main.rs       # CLI: prepare / activate / rollback / status
release/overlay/etc/rc.d/void-healthcheck   # boot-time gate (POSIX sh, rc.subr)
```

### The lifecycle

```
void-update prepare  --mode pkg|os   (all BEFORE any reboot)
  Idle → Preflight        bectl list (discover stable BE), zpool status
   → CandidateReady
   → Patching             bectl create uv-upd-<ts>
                          bectl mount <candidate>            → mountpoint
                          chroot <mp> pkg upgrade -y         (or freebsd-update -b <mp>)
                          bectl umount <mp>
   → Armed                write /var/lib/void-update/candidate   (candidate + stable BE names)
void-update activate [--reboot]
   Armed → Activated      bectl activate -t <candidate>      (UNVERIFIED: one-shot flag)
  [ reboot — the candidate boots with the flag file present ]
void-healthcheck (rc script, runs at boot inside the candidate)
  checks pass  → bectl activate <candidate>  (permanent), flag removed  → Confirmed
  checks fail  → bectl activate <stable> + shutdown -r now, flag removed  → RolledBack
void-update rollback                (manual escape hatch, any time)
```

The state file (`/var/lib/void-update/state.json`) is saved after EVERY phase transition, so a crash mid-prepare never loses the position; the flag file (`candidate`) is the only contract between the Rust tool and the sh rc script — deliberately simple, deliberately in /var (not /etc), deliberately two plain lines.

### Design decisions (and the alternatives rejected)

1. **Reboot-time logic lives in POSIX sh, not Rust.** The healthcheck must run inside a possibly half-updated candidate BE that may not even have a Rust toolchain installed. sh + rc.subr is the only thing guaranteed present. The Rust side handles everything before the reboot; after the reboot the flag file is the interface.
2. **Patch inside the candidate, never the running system.** `chroot <mount> pkg upgrade -y` is the Stage 4 default (packages are the main update vector for a workstation and `pkg` inside a chroot operates on the candidate's own database). `freebsd-update -b <mount> fetch install` is implemented and cataloged but flagged L1 — whether freebsd-update(8) is safe against a non-running BE root is exactly what the checklist must prove first.
3. **The health gate checks boot-critical basics only**: root writable, IPv4 default route, sshd running when rc.conf enables it, plus operator hooks in `/etc/healthcheck.d/*.sh` (nonzero exit = unhealthy). Anything fancier invites false rollbacks.
4. **Charset guards on every BE name** before it reaches a bectl argv — Rust-side (`safe_be_name`) and sh-side (`safe_name` case pattern), both tested/reviewed. A hostile flag file cannot inject argv tokens.

## 2. What actually executed (honest section)

Rust stable 1.100.1 (2026-11-25), Linux x86_64 sandbox, `cargo test --workspace`, `cargo clippy --workspace --all-targets` (zero warnings), binary smoke runs:

| Suite | Result |
| --- | --- |
| `void-config` (unchanged) | 3 + 13 passed |
| `voidctl` (unchanged) | 21 passed |
| `void-snap` (unchanged) | 24 + 4 passed |
| `void-update` unit tests (state 5, catalog 4, orchestrate 6) | 15 passed |
| **Workspace total** | **80 passed, 0 failed** |

Key scripted-executor proofs (all in `orchestrate.rs` tests):

- **The exact safety sequence**: prepare in pkg mode issues precisely `bectl list` → `zpool status` → `bectl create uv-upd-1000` → `bectl mount` → `chroot <mp> pkg upgrade -y` → `bectl umount` — six commands, nothing else, and writes the flag file with candidate+stable names.
- **A patch failure aborts mid-cycle**: state lands on disk as `failed` (not just in memory), no activation is ever issued, and no flag file is written — a failed prepare cannot arm anything.
- **Prepare refuses to re-run while armed** (no commands run at all).
- **Activate is temporary, rollback is permanent**: `bectl activate -t <candidate>` vs `bectl activate <stable>`, with the flag cleared on rollback.
- **Hostile BE names rejected** (`../../evil` fails the charset guard).

Binary smoke runs (Linux): `void-update status --state-dir <empty>` → friendly "no update state / health gate: not armed"; `void-update prepare --dry-run` correctly prints the first argv, then fails honestly because there is no real `bectl` to answer it — the error names the checklist item.

**What this proves and what it does not.** Executed: the state machine cannot skip phases, every phase transition is journaled with timestamps, the update plan is reconstructible, failures are persisted, and the argv vectors are exactly the documented ones. Unverified: every bectl/freebsd-update/chroot/netstat flag (L1, §4), and the entire rc script (L1 — it has never executed anywhere, not even sh -n on FreeBSD's /bin/sh). Host-toolchain execution is not VM verification; L3 requires checklist §3.

## 3. FreeBSD verification checklist (run on a 14.x host or VM — test machines only)

1. `sh -n release/overlay/etc/rc.d/void-healthcheck` on FreeBSD (its /bin/sh differs from bash); then `cargo test --workspace` there (expect 80/80). Note: the rc script is stored mode 644 in git (the GitHub push API cannot set the executable bit) — install it with `install -m 555` so rc(8)/rc.subr can invoke it directly; the scripted install (Stage 1 overlay) must do the same when it lands.
2. `bectl list` — confirm column headers and the Active-column flag letters. If the active marker is not 'N' (e.g. it is 'NR' only for mounted, or 'T' means temporary), update `parse_bectl_list` accordingly. **This gates everything.**
3. `bectl mount <name>` — confirm the bare absolute mountpoint is printed on stdout. If the output is decorated, fix the mountpoint extraction in `orchestrate::prepare`.
4. **`bectl activate -t <name>` — confirm the `-t` one-shot flag exists and what it does.** This is the blueprint's core assumption. If `-t` does not exist: STOP; redesign with `nextboot.conf` or two-boot semantics and document it in STAGE-04 §8 before any real use.
5. `freebsd-update -b <BE-mount> fetch` — confirm it operates against the alternate root without touching the running system; if not, restrict Stage 4 to `--mode pkg` in code and docs.
6. Dry cycle on a **disposable test VM**: `void-update prepare --dry-run` (read the printed argvs), then real `prepare` on a cloned pool; inspect the candidate BE (`bectl list`, `chroot <mp> pkg info` shows upgraded packages); `activate --reboot`.
7. Success path: boot the candidate with network up — expect the log line `CONFIRMED: <candidate> promoted to stable`, flag file gone, `bectl list` showing candidate Active.
8. Failure path: boot the candidate with the default route deliberately broken — expect `HEALTH CHECK FAILED`, automatic reboot into the stable BE, flag gone. **This is the M1 exit test: "break an update in a VM and recover with no manual steps."**
9. Only then: promote Stage 4 claims to L3 in the evidence table with serial logs attached.

## 4. Unverified assumptions (each one, one gate away from L3)

| # | Assumption | Cited source | Level |
| --- | --- | --- | --- |
| 1 | `bectl activate -t <name>` exists and boots the candidate exactly once | bectl(8) | **L0 — the critical one** |
| 2 | `bectl list` columns are `Name Active Mountpoint Space`; active row carries 'N' | bectl(8) | L1 |
| 3 | `bectl mount <name>` prints a bare absolute mountpoint on stdout | bectl(8) | L1 |
| 4 | `bectl umount <mountpoint>` accepts the mountpoint form | bectl(8) | L1 |
| 5 | `chroot <dir> pkg upgrade -y` upgrades the candidate's packages against its own local database | chroot(8), pkg(8) | L1 |
| 6 | `freebsd-update -b <dir> fetch install` is safe against a non-running BE root | freebsd-update(8) | L1 |
| 7 | `netstat -rn -f inet` prints `default` as the first column of the default route | netstat(1) | L1 |
| 8 | rc.subr `REQUIRE: NETWORKING SERVERS / BEFORE: LOGIN` runs the gate after sshd starts | rc(8), rc.subr(8) | L2 |
| 9 | `logger -t <tag>` exists on 14.x (used as best-effort beside the file log) | logger(1) | L2 |
| 10 | `service sshd onestatus` returns nonzero when sshd is not running | service(8) | L2 |
| 11 | `shutdown -r now` from an rc script reboots cleanly mid-boot | shutdown(8) | L2 |
| 12 | `/var/lib/void-update` as the state dir — our own convention | none (design choice) | L1 |

## 5. Failure modes and what this stage does about them

| Failure | Behavior |
| --- | --- |
| `bectl create` fails (pool full, name collision) | Preflight/create error → phase `failed` persisted, no flag file, nothing armed; running system untouched |
| Patching fails inside the candidate | Same: `failed` persisted, candidate BE left for inspection (`bectl list`), nothing activated |
| Candidate boots but network/sshd/root-rw is broken | rc script re-activates the stable BE and reboots — unattended recovery (the M1 exit test) |
| The rc script never runs (rc var not enabled, ordering bug) | Candidate stays temporary IF assumption #1 holds; if `-t` is not one-shot, the machine stays on a broken BE — **documented honest boundary: checklist item 4 gates real use** |
| Hostile/malformed flag file | Charset guard in BOTH Rust and sh; malformed flag → warn, clear, do nothing |
| Operator reboots into the wrong BE manually mid-cycle | `void-update rollback --to <name>` re-activates any known-good BE and clears the flag |

**Known, stated limitation:** the health gate cannot catch a candidate that fails to boot at all (kernel panic, mountroot failure). That class is covered ONLY by one-shot activation semantics (assumption #1). If `-t` proves unreliable, the honest fallback is documented: activate the stable BE for next boot before rebooting into the candidate via nextboot(8)-style mechanisms — a redesign note in §8, not a silent promise.

## 6. Red-team findings (caught during this stage's own execution)

1. **State persistence on failure**: the first implementation journaled `Failed` transitions in memory only — a crash after a mid-prepare failure would leave the state file claiming an earlier healthy phase. The scripted-failure test caught it; every error path now saves the state file before returning.
2. **BE-name injection**: a flag file is data an attacker (or a careless script) can write. Names are charset-guarded in Rust (`safe_be_name`) *and* re-guarded in the sh script (`safe_name` case pattern) before touching bectl — defense in depth across the process boundary.
3. **Double `bectl list`**: preflight initially re-listed BEs although state initialization had just done so; the scripted test caught the duplicated call. One discovery, one authority (`state.stable_be`).
4. **`set -eu` scope in the rc script**: enabling `set -eu` at the top of an rc.subr script can abort rc framework internals on unbound variables. The script enables it inside `void_healthcheck_run` only, after the flag file is parsed, and every health check is an explicit function returning true/false instead of a bare pipeline.
5. **Flag-file race with shutdown**: the failure path removes the flag BEFORE `shutdown -r now`; if the remove failed, `set -eu` would abort before the reboot — the `rm -f` is guarded to never block recovery.
6. **The dry-run honesty rule**: `--dry-run` prints argvs on any host but still needs real command *output* (bectl list) to plan further — so a dry-run on Linux stops at the first discovery step with a named error instead of fabricating a plan. Verified in the smoke test.

## 7. Evidence table

| Claim | Level | Evidence |
| --- | --- | --- |
| Lifecycle cannot skip phases; every transition journaled | Executed (host toolchain) | 5 state-machine tests incl. illegal-transition and crash-recovery cases |
| Prepare issues exactly the documented safety sequence; aborts + persists `failed`; never arms a broken patch | Executed (host toolchain, scripted executor) | 6 orchestration tests |
| Activate = one-shot flag, rollback = permanent, flag cleared | Executed (host toolchain) | activate/rollback test |
| BE names charset-guarded in Rust and sh | Executed (Rust side) / reviewed (sh side) | guard tests + §6.2 |
| CLI binary behaves (status/dry-run refusal) | Executed (host toolchain) | §2 smoke runs |
| bectl/freebsd-update/chroot/netstat argv correctness | L0/L1/L2 | §4 table, unverified on FreeBSD |
| rc script runs and orders correctly at boot | L0 | checklist §3.7/§3.8 not yet run |
| End-to-end M1 exit test (break update in VM, auto-recover) | L0 | checklist §3.8 |

## 8. Stage gate

Stage 4 moves to L3 only after checklist §3 runs on a FreeBSD 14.x test VM with serial logs attached; **checklist item 4 (`bectl activate -t`) gates all real use**. Stage 5 (Security hardening) scaffolding stays blocked per the one-stage-at-a-time discipline unless the maintainer explicitly orders it forward (as happened with Stage 11's driver policy — see docs/DRIVER-STRATEGY.md).
