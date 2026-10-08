//! Applies a profile's conditions to one run.
//!
//! - [`proxy`]: the user-space TCP proxy (latency, loss, bandwidth, jitter).
//! - [`adapter`]: one run's conditions and their per-field fidelity.
//! - [`hints`], [`locale`]: environment hand-offs for CPU, memory, locale, TZ.
//! - [`journal`]: the crash-safe record of changes made without the helper.

pub mod proxy;
pub mod hints;
pub mod locale;
pub mod journal;
