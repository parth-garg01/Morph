//! Running on another machine when this one cannot honour a profile.
//!
//! Dispatch is always explicit (`morph run --cloud`): a configured worker
//! never changes a plain local run, and a worker that is down never degrades
//! into a silent local run.

pub mod capability;
pub mod worker;
