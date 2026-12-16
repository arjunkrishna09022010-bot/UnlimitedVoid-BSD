//! void-update — safe-update state machine for UnlimitedVoid BSD
//! (blueprint Stage 4: "updates that recover themselves").
//!
//! The lifecycle, all before the reboot:
//!
//!   Idle → Preflight → CandidateReady → Patching → Armed → Activated
//!
//! After the reboot, a separate POSIX rc script (`void-healthcheck`, shipped
//! in `release/overlay/etc/rc.d/`) is the boot-time gate: if the candidate BE
//! boots unhealthy, it re-activates the previous stable BE and reboots; if
//! healthy, it promotes the candidate to stable. The rc script records the
//! end state (`Confirmed` / `RolledBack`) by rewriting the flag file, which
//! `void-update status` reports. Reboot-time logic deliberately stays in sh:
//! it must run in a BE possibly missing the Rust toolchain.
//!
//! Every FreeBSD command lives in [`catalog`] with a man-page citation and an
//! UNVERIFIED tag (same discipline as voidctl/void-snap, see
//! docs/STAGE-02.md §1 and docs/STAGE-04.md §4). Nothing here executes on a
//! non-FreeBSD host unless the caller explicitly passes `--dry-run`.

pub mod catalog;
pub mod freebsd;
pub mod orchestrate;
pub mod state;
