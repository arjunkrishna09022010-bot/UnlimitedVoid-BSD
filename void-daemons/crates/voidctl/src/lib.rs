//! voidctl — library surface, so integration tests can exercise the diff
//! engine, plan building and apply orchestration without a FreeBSD host.
//!
//! The binary lives in src/main.rs and is a thin CLI wrapper over this lib.

pub mod apply;
pub mod diff;
pub mod freebsd;
pub mod state;

/// Canonical location of the desired-state file.
/// (Our own path convention; the directory does not exist until voidctl or the
/// installer creates it.)
pub const DEFAULT_CONFIG_PATH: &str = "/etc/unlimitedvoid/system.toml";
