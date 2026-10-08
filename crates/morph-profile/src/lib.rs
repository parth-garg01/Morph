//! Captures the host's conditions into an `EnvironmentProfile`.
//!
//! Only conditions an application can see are read: OS family and version,
//! CPU, RAM, locale and timezone, filesystem behaviour, process limits and
//! the link type. No browser history, documents or credentials.

pub mod host;
pub mod collectors;
