//! The one orchestration path behind the CLI and the daemon.
//!
//! `morph experiment` and `POST /experiments` call the same function with the
//! same defaults, so the same request is the same experiment however it
//! arrives. Nothing here knows about HTTP or argument parsing.

pub mod config;
pub mod defaults;
pub mod doctor;
pub mod errors;
pub mod experiments;
pub mod jobs;

pub use errors::{is_setup_error, setup_error_message, Result, ServiceError};
pub use experiments::{
    default_target_profile, deviating_conditions, load_profile_file, parameter_hurts_when_larger,
    run_isolation, run_minimize, run_threshold, IsolationSpec, MinimizeOutcome, MinimizeSpec, StopFlag,
    ThresholdSpec,
};
pub use jobs::{Job, JobRegistry};
