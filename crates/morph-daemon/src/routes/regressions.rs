//! Regression bundles: list, save, load, replay, delete; and ddmin.

use axum::extract::{Path, Query, State};
use axum::Json;
use morph_service::{
    defaults, is_setup_error, run_minimize, setup_error_message, MinimizeOutcome, MinimizeSpec,
};
use morph_types::{EnvironmentProfile, RegressionArtifact, ReplayResult};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{blocking, require_id, service_error, ApiError, ApiResult, Body, OptionalBody};
use crate::routes::runs::check_timeout;
use crate::state::Shared;

pub async fn list(State(state): State<Shared>) -> Json<Vec<RegressionArtifact>> {
    Json(morph_regress::list(Some(&state.opts.regressions_dir)))
}

#[derive(Deserialize)]
pub struct Overwrite {
    #[serde(default)]
    overwrite: bool,
}

pub async fn create(
    State(state): State<Shared>,
    Query(q): Query<Overwrite>,
    Body(artifact): Body<RegressionArtifact>,
) -> ApiResult<Json<Value>> {
    require_id(&artifact.regression_id, "regression_id")?;
    match morph_regress::save(
        &artifact,
        Some(&state.opts.regressions_dir),
        q.overwrite,
        &morph_runtime::morph_version(),
    ) {
        Ok(path) => Ok(Json(
            json!({"status": "created", "regression_id": artifact.regression_id, "path": path.display().to_string()}),
        )),
        Err(morph_regress::BundleError::Exists(id)) => Err(ApiError::new(
            409,
            format!("Regression '{id}' already exists; add ?overwrite=true to replace it"),
        )),
        Err(e) => Err(ApiError::new(500, format!("Failed to save regression: {e}"))),
    }
}

pub async fn get(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Json<RegressionArtifact>> {
    require_id(&id, "regression id")?;
    match morph_regress::load(&id, Some(&state.opts.regressions_dir)) {
        Ok(a) => Ok(Json(a)),
        Err(morph_regress::BundleError::NotFound(_)) => {
            Err(ApiError::not_found(format!("Regression '{id}' not found")))
        }
        Err(e) => Err(ApiError::new(500, e.to_string())),
    }
}

#[derive(Deserialize)]
pub struct ReplayRequest {
    #[serde(default = "one")]
    trials: u32,
    #[serde(default = "timeout")]
    timeout: f64,
}

fn one() -> u32 {
    1
}
fn timeout() -> f64 {
    defaults::TIMEOUT_SEC
}

pub async fn replay(
    State(state): State<Shared>,
    Path(id): Path<String>,
    OptionalBody(req): OptionalBody<ReplayRequest>,
) -> ApiResult<Json<ReplayResult>> {
    require_id(&id, "regression id")?;
    let req = req.unwrap_or(ReplayRequest {
        trials: 1,
        timeout: defaults::TIMEOUT_SEC,
    });
    if req.trials < 1 {
        return Err(ApiError::validation("trials must be at least 1"));
    }
    check_timeout(req.timeout)?;
    let artifact = morph_regress::load(&id, Some(&state.opts.regressions_dir))
        .map_err(|_| ApiError::not_found(format!("Regression '{id}' not found")))?;
    let st = state.clone();
    let result =
        blocking(move || morph_regress::replay(&artifact, &st.controller(), req.trials, req.timeout, None))
            .await?;
    if !result.runs.is_empty() && result.runs.iter().all(is_setup_error) {
        return Err(ApiError::new(
            422,
            setup_error_message(&result.runs[0], &result.regression.command, None),
        ));
    }
    Ok(Json(result))
}

pub async fn delete(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require_id(&id, "regression id")?;
    if !morph_regress::delete(&id, Some(&state.opts.regressions_dir)) {
        return Err(ApiError::not_found(format!("Regression '{id}' not found")));
    }
    Ok(Json(json!({"status": "deleted", "regression_id": id})))
}

#[derive(Deserialize)]
pub struct MinimizeRequest {
    command: String,
    target_profile: EnvironmentProfile,
    #[serde(default)]
    conditions: Option<Vec<String>>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default = "timeout")]
    timeout: f64,
    #[serde(default = "three")]
    runs: u32,
    #[serde(default = "half")]
    failure_rate_threshold: f64,
}

fn three() -> u32 {
    3
}
fn half() -> f64 {
    0.5
}

/// ddmin over the target's deviations: a 1-minimal failing subset.
pub async fn minimize(
    State(state): State<Shared>,
    Body(req): Body<MinimizeRequest>,
) -> ApiResult<Json<MinimizeOutcome>> {
    if req.command.trim().is_empty() {
        return Err(ApiError::validation("command must not be empty"));
    }
    check_timeout(req.timeout)?;
    let spec = MinimizeSpec {
        command: req.command,
        target_profile: req.target_profile,
        conditions: req.conditions,
        base_profile: None,
        cwd: req.cwd.map(Into::into),
        timeout: req.timeout,
        runs: req.runs,
        failure_rate_threshold: req.failure_rate_threshold,
        probe: true,
    };
    let st = state.clone();
    blocking(move || run_minimize(&spec, &st.controller(), None))
        .await?
        .map(Json)
        .map_err(|e| service_error(e, 400))
}
