//! Projects Morph has been pointed at.
//!
//! - [`registry`]: the registry under `~/.morph/projects`.
//! - [`setup`]: connect a local path or a GitHub repo and detect its command.
//! - [`env`]: per-project virtualenv or `npm ci`.
//! - [`github`]: repo names, tokens, clone, and HTTP calls for the device flow.

pub mod registry;
pub mod github;
pub mod env;
