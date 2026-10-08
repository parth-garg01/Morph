//! Morph's experiment engine.
//!
//! The engine takes trial callbacks instead of commands, so it runs the same
//! way against a real target, a scripted oracle in a test, or a recorded
//! replay. It does no IO; every observable step goes to an event sink.

pub mod progress;
pub mod sequential;
pub mod batch;
pub mod threshold;
pub mod boundary;
pub mod minimize;
