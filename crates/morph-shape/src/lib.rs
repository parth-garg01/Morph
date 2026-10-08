//! Applies a profile's conditions to one run.
//!
//! - [`proxy`]: the user-space TCP proxy (latency, loss, bandwidth, jitter).
//! - [`adapter`]: one run's conditions and their per-field fidelity.
//! - [`hints`], [`locale`]: environment hand-offs for CPU, memory, locale, TZ.
//! - [`journal`]: the crash-safe record of changes made without the helper.
//! - [`helper`]: discovery of, and the client for, `morph-shaperd`.

pub mod adapter;
pub mod helper;
pub mod hints;
pub mod journal;
pub mod locale;
pub mod proxy;

pub use adapter::{plan_proxy_path, Adapter, ClassCaps, Native, NativeError, Platform};
pub use helper::{discover, HelperClient};
