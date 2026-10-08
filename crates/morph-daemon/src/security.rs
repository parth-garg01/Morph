//! This server runs commands on the developer's machine, so:
//!
//! - CORS allows the dashboard's dev origins and the server's own origin,
//!   never `*`, never with credentials: a hostile page cannot call `/run`.
//! - The `Host` header must be a loopback name (plus explicit additions), so
//!   DNS rebinding cannot get around the origin list.

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::error::ApiError;
use crate::state::Shared;

pub const LOOPBACK_HOSTS: [&str; 4] = ["127.0.0.1", "localhost", "testserver", "[::1]"];

pub fn allowed_origins(state: &Shared) -> Vec<String> {
    let mut out: Vec<String> = morph_service::defaults::DEV_ORIGINS
        .iter()
        .map(|s| s.to_string())
        .collect();
    if let Some(p) = state.opts.port {
        out.push(format!("http://localhost:{p}"));
        out.push(format!("http://127.0.0.1:{p}"));
    }
    for o in &state.opts.origins {
        if !out.contains(o) {
            out.push(o.clone());
        }
    }
    out
}

pub fn cors(state: &Shared) -> CorsLayer {
    let origins: Vec<HeaderValue> = allowed_origins(state)
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([axum::http::header::CONTENT_TYPE, axum::http::header::ACCEPT])
}

fn host_name(host: &str) -> &str {
    if host.starts_with('[') {
        return host.split_once(']').map_or(host, |(h, _)| &host[..h.len() + 1]);
    }
    host.split(':').next().unwrap_or(host)
}

/// Reject a request whose `Host` is not an allowed name.
pub async fn trusted_host(State(state): State<Shared>, req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(axum::http::header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let name = host_name(host);
    let ok = LOOPBACK_HOSTS.contains(&name) || state.opts.allowed_hosts.iter().any(|h| h == name || h == "*");
    if ok {
        next.run(req).await
    } else {
        ApiError::new(400, "Invalid host header").into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_names() {
        assert_eq!(host_name("127.0.0.1:8000"), "127.0.0.1");
        assert_eq!(host_name("localhost"), "localhost");
        assert_eq!(host_name("[::1]:8000"), "[::1]");
    }
}
