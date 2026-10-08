//! The one orchestration path behind the CLI and the daemon.
//!
//! `morph experiment` and `POST /experiments` call the same function with the
//! same defaults, so the same request is the same experiment however it
//! arrives. Nothing here knows about HTTP or argument parsing.

pub mod defaults;
pub mod config;
pub mod errors;
pub mod experiments;
pub mod jobs;
