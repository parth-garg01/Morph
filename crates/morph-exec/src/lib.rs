//! Runs a target command and reports what happened.
//!
//! - The command runs without a shell (`shell=False`): POSIX tokenises it with
//!   shell rules, Windows passes the command line through untouched.
//! - The child gets its own process group (POSIX) or Job Object (Windows), so
//!   a timeout ends the whole tree.
//! - Exit codes 2, 126 and 127, and launch failures, mark the run `invalid`:
//!   the app could not attempt the test, which is not evidence either way.
//! - stdout and stderr are bounded (tail kept); peak memory and CPU are
//!   sampled at 10 Hz.

pub mod parser;
pub mod runner;
#[cfg(unix)]
pub mod unix;
#[cfg(windows)]
pub mod windows;

pub use runner::{
    invalid_exit_reason, run, run_with_hook, ExecError, ExecSpec, StartHook, MAX_CAPTURE_CHARS,
};
