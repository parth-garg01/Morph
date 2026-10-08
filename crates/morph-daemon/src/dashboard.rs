//! Serve the built React dashboard from the API's own origin: one process,
//! one port, no CORS. Any path that is not an API route or a real file gets
//! `index.html` (for client-side routes), but only for a browser navigation;
//! an API client asking for JSON at an unknown path gets a 404.

use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::error::ApiError;
use crate::state::Shared;

/// `MORPH_DASHBOARD_DIR`, else `share/morph/dashboard` next to the binary,
/// else `frontend/dist` in the working directory or the source tree.
pub fn find_dashboard() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(d) = std::env::var("MORPH_DASHBOARD_DIR") {
        candidates.push(PathBuf::from(d));
    }
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        candidates.push(exe_dir.join("../share/morph/dashboard"));
        candidates.push(exe_dir.join("dashboard"));
    }
    candidates.push(PathBuf::from("frontend/dist"));
    candidates.push(PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../frontend/dist"
    )));
    candidates.into_iter().find(|d| d.join("index.html").is_file())
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "map" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn file(path: &Path, no_cache: bool) -> Response {
    match std::fs::read(path) {
        Ok(bytes) => {
            let mut r = Response::new(Body::from(bytes));
            r.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type(path)));
            if no_cache {
                r.headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            }
            r
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

pub async fn fallback(State(state): State<Shared>, req: Request) -> Response {
    let Some(root) = state.opts.dashboard_dir.clone() else {
        return ApiError::not_found("Not found").into_response();
    };
    let rel = req.uri().path().trim_start_matches('/').to_string();
    if !rel.is_empty() && !rel.split('/').any(|seg| seg == ".." || seg.contains('\\')) {
        let candidate = root.join(&rel);
        if candidate.is_file() {
            if let (Ok(c), Ok(r)) = (candidate.canonicalize(), root.canonicalize()) {
                if c.starts_with(&r) {
                    return file(&c, false);
                }
            }
        }
    }
    let wants_html = req
        .headers()
        .get(header::ACCEPT)
        .and_then(|a| a.to_str().ok())
        .is_some_and(|a| a.contains("text/html"));
    if !wants_html {
        return ApiError::not_found("Not found").into_response();
    }
    // The shell names the hashed bundle: never let a browser reuse an old one.
    file(&root.join("index.html"), true)
}
