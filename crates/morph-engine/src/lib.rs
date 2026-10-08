//! Morph's experiment engine.
//!
//! The engine takes trial callbacks instead of commands, so it runs the same
//! way against a real target, a scripted oracle in a test, or a recorded
//! replay. It does no IO; every observable step goes to an event sink.

pub mod batch;
pub mod boundary;
pub mod minimize;
pub mod progress;
pub mod sequential;
pub mod threshold;

pub use batch::{
    compare_batches, detect_interaction, isolate_variables, run_experiment, run_trials, small_sample_warning,
    InteractionCells, InteractionResult,
};
pub use boundary::{locate_boundary, BoundaryOptions};
pub use minimize::{batch_oracle, ddmin, MinimizeResult, Subset};
pub use progress::{EngineError, Result, Sink, TrialOutcome, INVALID_TRIAL_ATTEMPTS};
pub use sequential::{run_sequential_experiment, RunFn, SequentialOptions};
pub use threshold::{search_threshold, BisectOptions, RunAtFn};
