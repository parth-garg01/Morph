//! Threshold search: blocking and streamed.

use axum::extract::{Path, State};
use axum::Json;
use morph_runtime::RunSpec;
use morph_service::{defaults, run_threshold, ThresholdSpec};
use morph_types::{EnvironmentProfile, ThresholdResult};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{blocking, require_id, service_error, ApiError, ApiResult, Body};
use crate::routes::experiments::error_frame;
use crate::routes::runs::{check_target, check_timeout, local};
use crate::routes::workspace::file_result;
use crate::state::Shared;

#[derive(Deserialize)]
pub struct ThresholdRequest {
    command: String,
    parameter: String,
    #[serde(default = "low")]
    low: f64,
    #[serde(default = "high")]
    high: f64,
    #[serde(default = "method")]
    method: String,
    #[serde(default = "trials")]
    trials: u32,
    #[serde(default = "max_trials")]
    max_trials: u32,
    #[serde(default)]
    precision: Option<f64>,
    #[serde(default = "mass")]
    credible_mass: f64,
    #[serde(default)]
    profile: Option<EnvironmentProfile>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default = "timeout")]
    timeout: f64,
    #[serde(default = "local")]
    target: String,
    /// File the result in this project's workspace.
    #[serde(default)]
    project_id: Option<String>,
}

fn low() -> f64 {
    defaults::THRESHOLD_LOW
}
fn high() -> f64 {
    defaults::THRESHOLD_HIGH
}
fn method() -> String {
    defaults::DEFAULT_THRESHOLD_METHOD.into()
}
fn trials() -> u32 {
    defaults::THRESHOLD_TRIALS
}
fn max_trials() -> u32 {
    defaults::THRESHOLD_MAX_TRIALS
}
fn mass() -> f64 {
    defaults::THRESHOLD_CREDIBLE_MASS
}
fn timeout() -> f64 {
    defaults::TIMEOUT_SEC
}

/// Validate before a trial is spent: field rules are 422, the parameter and
/// range 400.
fn prepare(req: ThresholdRequest) -> ApiResult<ThresholdSpec> {
    if req.command.trim().is_empty() {
        return Err(ApiError::validation("Value error, command must not be empty"));
    }
    if req.high <= req.low {
        return Err(ApiError::validation(
            "Value error, 'high' must be greater than 'low'",
        ));
    }
    if !defaults::THRESHOLD_METHODS.contains(&req.method.as_str()) {
        return Err(ApiError::validation("Input should be 'bayes' or 'bisect'"));
    }
    check_timeout(req.timeout)?;
    check_target(&req.target)?;
    let mut spec = ThresholdSpec::new(req.command, req.parameter);
    spec.low = req.low;
    spec.high = req.high;
    spec.method = req.method;
    spec.trials = req.trials;
    spec.max_trials = req.max_trials;
    spec.precision = req.precision;
    spec.credible_mass = req.credible_mass;
    spec.cwd = req.cwd.map(Into::into);
    spec.timeout = req.timeout;
    spec.validate().map_err(|e| service_error(e, 400))?;
    let base = req
        .profile
        .clone()
        .unwrap_or_else(morph_profile::capture_environment)
        .with_unconstrained_network();
    base.clone()
        .set_field(&spec.parameter, json!(spec.low))
        .map_err(|e| ApiError::new(400, e.0))?;
    spec.profile = req.profile;
    Ok(spec)
}

fn threshold_item(r: &ThresholdResult) -> morph_projects::Item {
    morph_projects::Item::new(
        "threshold",
        format!("Threshold {}", r.parameter),
        serde_json::to_value(r).unwrap_or_default(),
    )
    .summary(morph_service::analysis::threshold_line(r))
}

pub async fn find(
    State(state): State<Shared>,
    Body(req): Body<ThresholdRequest>,
) -> ApiResult<Json<ThresholdResult>> {
    let project_id = req.project_id.clone();
    let spec = blocking(move || prepare(req)).await??;
    let st = state.clone();
    let result = blocking(move || run_threshold(&spec, &st.controller(), None, &mut |_| {}))
        .await?
        .map_err(|e| service_error(e, 400))?;
    file_result(project_id.as_deref(), threshold_item(&result));
    Ok(Json(result))
}

pub async fn stream(
    State(state): State<Shared>,
    Body(req): Body<ThresholdRequest>,
) -> ApiResult<Json<Value>> {
    let project_id = req.project_id.clone();
    let mut spec = blocking(move || prepare(req)).await??;
    let st = state.clone();
    let probe_spec = RunSpec {
        cwd: spec.cwd.clone(),
        ..RunSpec::new(spec.command.clone(), spec.timeout)
    };
    blocking(move || morph_service::experiments::probe_setup(&st.controller(), &probe_spec, &mut |_| {}))
        .await?
        .map_err(|e| service_error(e, 422))?;
    spec.probe = false;
    let id = format!("thr-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    state.open_job(&id);
    let job = state.jobs.create(&id, "threshold");
    let method = spec.method.clone();
    let (st, job_id, stop) = (state.clone(), id.clone(), job.stop.clone());
    state.jobs.start(&job, move || {
        let ws = st.ws.clone();
        let mut sink = |e: morph_types::TrialEvent| {
            let mut v = serde_json::to_value(&e).unwrap_or_default();
            v["type"] = json!("event");
            ws.emit(&job_id, v);
        };
        let frame = match run_threshold(&spec, &st.controller(), Some(&stop), &mut sink) {
            Ok(result) => {
                file_result(project_id.as_deref(), threshold_item(&result));
                json!({"type": "done", "result": result})
            }
            Err(e) => error_frame(&e),
        };
        st.ws.emit(&job_id, frame);
    });
    Ok(Json(
        json!({"threshold_id": id, "status": "running", "method": method}),
    ))
}

pub async fn delete(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require_id(&id, "threshold id")?;
    if !state.ws.known(&id) {
        return Err(ApiError::not_found(format!("Threshold search '{id}' not found")));
    }
    let cancelled = state.jobs.cancel(&id);
    if !cancelled {
        state.ws.drop_job(&id);
        state.jobs.forget(&id);
    }
    Ok(Json(
        json!({"threshold_id": id, "cancelled": cancelled, "deleted": !cancelled}),
    ))
}
