//! Morph's HTTP and WebSocket API: the backend of the React dashboard.
//!
//! Every route is mounted at `/api/v1` and at the root (a split deployment
//! with `VITE_API_URL` and the WebSocket URLs use root paths). Handlers are
//! thin: they validate, call `morph-service`, and map errors to statuses.

pub mod error;
pub mod ws;
pub mod state;
pub mod security;
pub mod dashboard;
pub mod routes;
