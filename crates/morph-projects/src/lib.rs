//! Projects Morph has been pointed at.
//!
//! - [`registry`]: the registry under `~/.morph/projects`.
//! - [`setup`]: connect a local path or a GitHub repo and detect its command.
//! - [`env`]: per-project virtualenv or `npm ci`.
//! - [`github`]: repo names, tokens, clone, and HTTP calls for the device flow.

pub mod env;
pub mod github;
pub mod registry;
pub mod setup;

pub use registry::{morph_home, Project, Registry};
pub use setup::{connect, count_files, detect_command, entrypoints, reinstall, ConnectError, ConnectOptions};
