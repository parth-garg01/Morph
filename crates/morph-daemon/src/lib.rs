//! Morph's HTTP and WebSocket API: the backend of the React dashboard.
//!
//! Every route is mounted at `/api/v1` and at the root (a split deployment
//! with `VITE_API_URL` and the WebSocket URLs use root paths). Handlers are
//! thin: they validate, call `morph-service`, and map errors to statuses.

pub mod dashboard;
pub mod error;
pub mod openapi;
pub mod routes;
pub mod security;
pub mod state;
pub mod ws;

use std::net::SocketAddr;
use std::time::Duration;

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};

pub use state::{AppState, ServeOptions, Shared};

use routes::{experiments, meta, profiles, projects, regressions, runs, threshold, workspace};

fn api() -> Router<Shared> {
    Router::new()
        .route("/health", get(meta::health))
        .route("/version", get(meta::version))
        .route("/parameters", get(meta::parameters))
        .route("/platform", get(meta::platform))
        .route("/export/invariant", post(meta::export_invariant))
        .route("/profiles/capture", post(profiles::capture))
        .route("/profiles", post(profiles::save).get(profiles::list))
        .route("/profiles/reconcile", post(profiles::reconcile))
        .route("/profiles/fidelity", post(profiles::fidelity))
        .route("/profiles/{id}", get(profiles::get).delete(profiles::delete))
        .route("/run", post(runs::run))
        .route("/experiments", post(experiments::create).get(experiments::list))
        .route("/experiments/stream", post(experiments::stream))
        .route(
            "/experiments/{id}",
            get(experiments::get).delete(experiments::delete),
        )
        .route("/threshold", post(threshold::find))
        .route("/threshold/stream", post(threshold::stream))
        .route("/threshold/{id}", axum::routing::delete(threshold::delete))
        .route("/minimize", post(regressions::minimize))
        .route("/regressions", get(regressions::list).post(regressions::create))
        .route(
            "/regressions/{id}",
            get(regressions::get).delete(regressions::delete),
        )
        .route("/regressions/{id}/replay", post(regressions::replay))
        .route(
            "/projects/upload",
            post(projects::upload).layer(DefaultBodyLimit::max(
                projects::MAX_UPLOAD_BYTES + 8 * 1024 * 1024,
            )),
        )
        .route("/projects/local", post(projects::local))
        .route("/projects/github", post(projects::github))
        .route("/projects", get(projects::list))
        .route("/projects/github/auth-status", get(projects::auth_status))
        .route("/projects/github/device-code", post(projects::device_code))
        .route("/projects/github/poll-token", post(projects::poll_token))
        .route("/projects/github/repos", post(projects::repos))
        .route("/projects/{id}/install", post(projects::install))
        .route(
            "/projects/{id}",
            get(projects::get).put(projects::update).delete(projects::delete),
        )
        .route("/projects/{id}/items", get(workspace::list))
        .route(
            "/projects/{id}/items/{item}",
            get(workspace::get).delete(workspace::delete),
        )
        .route("/projects/{id}/import", post(workspace::import))
        .route("/projects/{id}/analyze", post(workspace::analyze))
        .route("/analysis/{id}", axum::routing::delete(workspace::cancel))
        .route("/ws/experiment/{id}", get(ws_experiment))
        .route("/ws/analysis/{id}", get(ws_analysis))
        .route("/ws/threshold/{id}", get(ws_threshold))
        .route("/openapi.json", get(|| async { Json(openapi::document()) }))
}

async fn ws_experiment(
    State(state): State<Shared>,
    Path(id): Path<String>,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade.on_upgrade(move |socket| ws::serve_socket(socket, state.ws.clone(), id, "experiment"))
}

async fn ws_threshold(
    State(state): State<Shared>,
    Path(id): Path<String>,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade.on_upgrade(move |socket| ws::serve_socket(socket, state.ws.clone(), id, "threshold"))
}

async fn ws_analysis(
    State(state): State<Shared>,
    Path(id): Path<String>,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade.on_upgrade(move |socket| ws::serve_socket(socket, state.ws.clone(), id, "analysis"))
}

/// The whole application.
pub fn app(state: Shared) -> Router {
    Router::new()
        .merge(api())
        .nest("/api/v1", api())
        .fallback(dashboard::fallback)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            security::trusted_host,
        ))
        .layer(security::cors(&state))
        .with_state(state)
}

/// Bind and serve until Ctrl-C, then stop running jobs and revert shaping.
pub async fn serve(addr: SocketAddr, mut opts: ServeOptions) -> std::io::Result<()> {
    opts.port = Some(addr.port());
    if opts.dashboard_dir.is_none() {
        opts.dashboard_dir = dashboard::find_dashboard();
    }
    let state = AppState::new(opts);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let shutdown_state = state.clone();
    axum::serve(listener, app(state))
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            let s = shutdown_state.clone();
            let _ = tokio::task::spawn_blocking(move || s.jobs.shutdown(Duration::from_secs(5))).await;
        })
        .await
}
