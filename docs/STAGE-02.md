# Stage 2 — Declarative Configuration (`voidctl` + `system.toml`)

**Status:** implemented; pure-Rust portions executed and green on the host toolchain; every FreeBSD-facing command remains unverified (L1/L2).
**Date:** December 16, 2026
**Scope discipline:** this stage adds userland configuration logic only. No kernel, no installer, no jail runtime. Stage 1's VM gate (`UV-STAGE1-TEST-PASS`) still stands before anything Stage 3+.

---

## 1. What was built

```
void-daemons/
├── Cargo.toml                     # Cargo workspace (resolver = 2)
├── etc/system.toml                # worked example of the desired-state file
└── crates/
    ├── void-config/               # schema crate (pure logic, no I/O)
    │   ├── src/lib.rs             #   structs + validate() + unit tests
    │   └── tests/                 #   13 parse/validation tests + fixture
    └── voidctl/                   # CLI crate (thin main over a lib)
        ├── src/lib.rs             #   library surface so tests can run anywhere
        ├── src/state.rs           #   DesiredState / ObservedState model
        ├── src/diff.rs            #   diff engine (pure, deterministic order)
        ├── src/freebsd.rs         #   FreeBSD command catalog + live collection
        ├── src/apply.rs           #   plan builder, executors, journal
        ├── src/main.rs            #   clap CLI: validate / diff / apply / rollback
        └── tests/diff_tests.rs    #   21 orchestration + engine tests
```

### CLI surface

| Command | What it does | Works where |
| --- | --- | --- |
| `voidctl validate --file PATH` | parse + validate system.toml, report all errors at once | anywhere |
| `voidctl diff --state FILE [--json]` | diff desired vs an observed-state JSON snapshot | anywhere |
| `voidctl diff --live` | collect observed state on the machine | FreeBSD only |
| `voidctl apply --state FILE` / `--live` | take safety nets, then converge (ordered steps, abort on first failure, journal) | plan anywhere; execute FreeBSD only |
| `voidctl apply --dry-run` | print the full plan, run nothing | anywhere |
| `voidctl rollback [--yes]` | inspect the journal; `--yes` activates the pre-apply boot environment | inspect anywhere; activate FreeBSD only |

Exit codes: `0` success/no-op, `1` usage or config error, `2` apply failed mid-run, `3` rollback refused or failed.

### The `system.toml` schema (version 1)

Sections: `[system]` hostname; `[packages]` install/remove lists (unmanaged packages are never touched); `[sysctl]` runtime tunables (string values, as sysctl reports them); `[loader]` loader.conf(5) tunables; `[firewall]` enabled flag + pf rules lines (pf.conf(5) syntax); `[zfs]` pool name + per-dataset managed properties (allowlisted against zfsprops(7)); `[[domains]]` sandbox definitions (validated now, provisioned in a later stage); `[gpu]` profile enum (`desktop`/`compute`/`passthrough`); `[desktop]` preset enum (`none`/`gnome-macos`).

Validation is error-collecting (every problem reported in one pass), and rejects: wrong schema version, bad hostname/package/dataset/domain names, unknown zfs properties (typo can never silently pass), `@`/`#` in dataset names (snapshot/bookmark syntax), install/remove overlaps, duplicates, vnet domains without a bridge, zero memory/cpus, unknown enum values.

### Apply safety model

1. **Safety nets first, always:** `bectl create uv-apply-<ts>` (boot-environment clone) then `zfs snapshot -r <pool>@uv-apply-<ts>` (recursive pool snapshot). If either fails, nothing else runs.
2. **Fixed step order** (soft/reversible first, reboot-relevant last): sysctl → packages → zfs → firewall → loader → stubs.
3. **Abort on first failure**, persist the partial journal, and tell the user the exact rollback path.
4. **Firewall is atomic:** rules are written to voidctl's managed file `/var/db/unlimitedvoid/pf.rules`, then loaded with one `pfctl -f`.
5. **loader.conf is merged, not replaced:** comments and unmanaged keys are preserved; managed keys are updated in place or appended under a `voidctl` marker. The merge is proven idempotent by test.
6. **Honest stubs:** domains and gpu/desktop are validated, diffed and reported, and apply explicitly skips them with a warning — they are never half-done silently.

### Platform gate

`RealExecutor` checks `uname -s` at runtime and refuses to execute anything on a non-FreeBSD host. The same binary can therefore plan, diff offline and dry-run anywhere, but a wrong-machine accident fails safe. All system interaction goes through the `Executor` trait, which is why the orchestration is unit-testable off-FreeBSD.

---

## 2. What actually executed (honest section)

Run in the project sandbox, Linux, Rust stable 1.100.1 (installed 2026-12-16), `cargo test`:

| Suite | Result |
| --- | --- |
| `void-config` unit tests | 3 passed |
| `void-config` parse/validation tests | 13 passed |
| `voidctl` diff/orchestration tests | 21 passed |
| **Total** | **37 passed, 0 failed, warnings shown: none** |

The full suite was executed twice: once on the working tree before pushing, and once again on the pushed commit after re-cloning it (guards against any transcription error between tested tree and pushed tree).

CLI smoke tests (real binary runs, from the pushed commit):

- `voidctl validate --file etc/system.toml` → `OK: etc/system.toml (4 packages, 2 sysctl, 2 loader, 2 zfs datasets, 2 domains)`, exit 0.
- `voidctl diff --state <fixture.json>` on a deliberately drifted state → 5 changes printed in deterministic order, including `[firewall] modify ruleset: 573ad50c (no recorded applied ruleset hash; ruleset will be re-applied)` and `[domains] add web: vnet=true (domain creation is a stub in this stage)`, exit 0.

**What this proves and what it does not.** Per the evidence ladder: the schema, validation, diff engine, plan ordering, failure-abort behavior, loader merge and journal are now *executed* claims (host toolchain). The command catalog — the argv vectors for `pkg`, `sysctl`, `zfs`, `bectl`, `pfctl` — and the live-state collector have never touched a FreeBSD host and stay L1/L2. Host-toolchain execution is not VM verification; the L3 promotion requires the checklist below.

---

## 3. FreeBSD verification checklist (run on a 14.x host or VM — test machines only)

1. `cargo test` inside `void-daemons/` on the FreeBSD host (Rust via `pkg install rust`): confirm 37/37.
2. `voidctl validate --file etc/system.toml` — confirm the example validates.
3. Confirm each catalog flag against the man page on that host: `pkg-query(8) -a`, `pkg-install(8)/pkg-remove(8) -y`, `sysctl(8) -n` (multi-OID value ordering!), `zfs(8) get -H -o property,value` (column format), `zfs(8) create -p`, `zfs(8) snapshot -r`, `bectl(8) create/activate`, `pfctl(8) -f`, `loader.conf(5)` duplicate-key semantics.
4. `voidctl diff --live` against a real machine; hand-check the observed state against `pkg info`, `sysctl`, `zfs get`, `cat /boot/loader.conf`.
5. `voidctl apply --live --dry-run` — read the printed plan line by line.
6. On a **disposable test VM**: one real `voidctl apply --live`. During the packages step, break network deliberately — confirm the run aborts at that step, the journal lands in `/var/db/unlimitedvoid/latest-apply.json`, and no step after packages ran.
7. `voidctl rollback --yes`, reboot, confirm the pre-apply BE comes up with `bectl list` and `zfs mount`.
8. Re-apply with network restored; confirm idempotence (second apply converges with zero changes; loader merge is a no-op).
9. Only then: promote Stage 2 claims to L3 in the evidence table, with the serial/transaction log attached.

## 4. Unverified assumptions (each one, one gate away from L3)

| # | Assumption | Cited source | Level |
| --- | --- | --- | --- |
| 1 | `pkg query -a '%n'` lists every installed package's name | pkg-query(8) | L1 |
| 2 | `pkg install -y` / `pkg remove -y` are non-interactive | pkg-install(8), pkg-remove(8) | L1 |
| 3 | `sysctl -n a b c` prints values one per OID in argument order | sysctl(8) | L1 |
| 4 | `sysctl name=value` sets runtime-only (no persistence without /etc/sysctl.conf — deliberately deferred) | sysctl(8) | L2 |
| 5 | `zfs get -H -o property,value <props> <ds>` emits `<property>\t<value>` lines | zfs(8) | L1 |
| 6 | `zfs create -p` creates missing parent datasets | zfs(8) | L1 |
| 7 | `zfs snapshot -r pool@name` recurses over all descendants | zfs(8) | L1 |
| 8 | `bectl create <name>` clones the active BE; `bectl activate <name>` selects it for next boot | bectl(8) | L1 |
| 9 | `pfctl -f <file>` loads the ruleset atomically | pfctl(8) | L1 |
| 10 | loader.conf(5) duplicate keys: later assignment wins (our merge keeps single occurrences) | loader.conf(5) | L1 |
| 11 | `/var/db/unlimitedvoid/` as voidctl's state dir (journal + managed pf rules file) — our own convention, must be created at install time by Stage 1 follow-up | none (design choice) | L1 |
| 12 | `jls(8)` output parsing — deliberately NOT implemented; domain live-state collection deferred | jls(8) | L0 |

## 5. Failure modes and what voidctl does about them

| Failure | Behavior |
| --- | --- |
| Safety-net command fails (`bectl create` / `zfs snapshot`) | Apply never starts; nothing mutated; exit 2 with the exact argv and stderr |
| Any step fails (e.g. pkg network error) | Abort immediately; later steps never run; partial journal persisted; message names the pre-apply BE and the rollback command |
| pf ruleset loaded but broken | Rules went through `pfctl -f` atomically; recovery is BE-independent: reload previous rules file or reboot into pre-apply BE and restore it |
| loader.conf corrupted by a bad merge | Next boot still safe: boot into the pre-apply BE (`voidctl rollback --yes`) — the BE clone predates the write |
| Ran on the wrong machine (not FreeBSD) | RealExecutor refuses before spawning anything |
| Config typo (unknown zfs property, bad domain name) | Rejected at validate time with a collected error list; apply refuses to run at all |

**Known, stated limitation:** BE-level rollback reverts disk state (loader.conf, zfs properties, files), not runtime-only mutations (sysctl values set in memory, packages installed before the abort). Those are journaled so they can be reverted manually, and sysctl/package-level reversal is a planned later-stage refinement. This is the same honest boundary the blueprint draws: the safety net guarantees a bootable, known-good machine after reboot — not magic in-place time travel.

## 6. Red-team findings (caught during this stage's own execution)

1. **Dataset names may legally contain `:`** (OpenZFS allows it in filesystem names). The original design parsed `dataset:property` from a single target string — that would corrupt on such names. Fix: `PlannedChange` carries a separate `dataset` field; the property is taken from the *last* `:` (`rsplit_once`). Caught at design review, before any test.
2. **The converged-state test fixture was itself wrong:** it seeded installed packages as `install ∪ remove`, which manufactured a phantom `Remove telnet` change out of a converged machine. The test suite caught it on first run; "converged" now means the remove list is already absent. This is the test suite doing its job — recorded here because a fixture bug that silently agrees with wrong code is worse than a failing test.
3. **Missing dataset must plan one `create`, not N property sets** — applying `zfs set` against a nonexistent dataset would abort. Diff now emits a single Add per absent dataset; property changes only for datasets observed to exist.
4. **Live pf drift detection was deferred, not faked:** parsing/normalizing `pfctl -s rules` output (macro expansion, rule reordering) cannot be honestly compared byte-for-byte to the source file. v1 hashes voidctl's own managed rules file instead, states the limitation here, and defers live introspection.
5. **The apply plan is fully reconstructible from config + diff + file paths** — no hidden global state — which is exactly what makes the orchestration testable off-FreeBSD with a scripted executor (safety nets first, sysctl before packages, abort mid-run with nothing after it, journal round-trip).

## 7. Evidence table

| Claim | Level | Evidence |
| --- | --- | --- |
| Schema parses/validates per spec; rejects all malformed cases tested | Executed (host toolchain) | 16 void-config tests green |
| Diff engine output correct, complete, deterministic | Executed (host toolchain) | 21 voidctl tests green |
| Apply ordering: safety nets → sysctl → packages → zfs → firewall → loader; abort-on-failure; journal | Executed (host toolchain, scripted executor) | happy-path + failure-path tests |
| loader.conf merge preserves/uniques/idempotent | Executed (host toolchain) | merge tests |
| CLI surface end-to-end (validate, offline diff) | Executed (host toolchain) | smoke runs, §2 |
| `pkg`/`sysctl`/`zfs`/`bectl`/`pfctl` argv correctness | L1/L2 | §4 table (man-page citations, unverified on FreeBSD) |
| Live-state collection | L1 | built, gated to FreeBSD, never run on FreeBSD |
| End-to-end convergence on a real FreeBSD VM | L0 | checklist §3 not yet run |

## 8. Stage gate

Stage 2 moves to L3 only after checklist §3 is executed on a FreeBSD 14.x test machine with logs attached. Stage 3 and beyond remain blocked on Stage 1's `UV-STAGE1-TEST-PASS`, per the one-stage-at-a-time discipline.
