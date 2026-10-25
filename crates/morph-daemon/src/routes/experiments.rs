//! Isolation experiments: blocking, streamed, listed, fetched, cancelled.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use morph_runtime::RunSpec;
use morph_service::{defaults, run_isolation, IsolationSpec, ServiceError};
use morph_types::profile::PROFILE_FIELD_PATHS;
use morph_types::{EnvironmentProfile, ExperimentResult};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{blocking, require_id, service_error, ApiError, ApiResult, Body};
use crate::routes::profiles::load_saved;
use crate::routes::workspace::file_result;
use crate::state::Shared;

#[derive(Deserialize)]
pub struct ExperimentRequest {
    #[serde(default)]
    profile_id: Option<String>,
    #[serde(default)]
    target_profile: Option<EnvironmentProfile>,
    command: String,
    #[serde(default = "trials")]
    trials: u32,
    #[serde(default)]
    parameters: Option<Vec<String>>,
    #[serde(default = "timeout")]
    timeout_sec: f64,
    #[serde(default = "mode")]
    mode: String,
    #[serde(default = "rounds")]
    max_rounds: u32,
    #[serde(default = "alpha")]
    alpha: f64,
    #[serde(default)]
    cwd: Option<String>,
    /// File the result in this project's workspace.
    #[serde(default)]
    project_id: Option<String>,
}

fn trials() -> u32 {
    defaults::TRIALS
}
fn timeout() -> f64 {
    defaults::TIMEOUT_SEC
}
fn mode() -> String {
    defaults::DEFAULT_EXPERIMENT_MODE.into()
}
fn rounds() -> u32 {
    defaults::SEQUENTIAL_MAX_ROUNDS
}
fn alpha() -> f64 {
    defaults::ALPHA
}

impl ExperimentRequest {
    /// Field checks (422), then the saved profile and the target rule.
    fn into_spec(self, state: &Shared) -> ApiResult<IsolationSpec> {
        if self.command.trim().is_empty() {
            return Err(ApiError::validation("Value error, command must not be empty"));
        }
        if !defaults::EXPERIMENT_MODES.contains(&self.mode.as_str()) {
            return Err(ApiError::validation("Input should be 'sequential' or 'batch'"));
        }
        if self.trials < 1 || self.max_rounds < 1 || !(self.alpha > 0.0 && self.alpha < 1.0) {
            return Err(ApiError::validation(
                "trials and max_rounds must be at least 1, alpha in (0, 1)",
            ));
        }
        crate::routes::runs::check_timeout(self.timeout_sec)?;
        let mut target = self.target_profile;
        if target.is_none() {
            if let Some(id) = &self.profile_id {
                target = load_saved(state, id)?;
                if target.is_none() {
                    return Err(ApiError::validation(format!(
                        "Value error, no saved profile with id '{id}'"
                    )));
                }
            }
        }
        for p in self.parameters.unwrap_or_default() {
            if !PROFILE_FIELD_PATHS.contains(&p.as_str()) {
                return Err(ApiError::validation(format!(
                    "Value error, unknown parameter '{p}': expected '<section>.<field>' of a profile"
                )));
            }
        }
        if target.is_none() {
            return Err(ApiError::validation(
                "Value error, target_profile is required: without a target there is no condition to isolate",
            ));
        }
        let mut spec = IsolationSpec::new(self.command, target);
        spec.cwd = self.cwd.map(Into::into);
        spec.timeout = self.timeout_sec;
        spec.mode = self.mode;
        spec.trials = self.trials;
        spec.max_rounds = self.max_rounds;
        spec.alpha = self.alpha;
        Ok(spec)
    }
}

/// The experiment as a workspace item.
pub fn experiment_item(result: &ExperimentResult) -> morph_projects::Item {
    morph_projects::Item::new(
        "experiment",
        "Isolation",
        serde_json::to_value(result).unwrap_or_default(),
    )
    .summary(morph_service::analysis::experiment_line(result))
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

/// Run the whole experiment and return the verdict (blocks).
pub async fn create(
    State(state): State<Shared>,
    Body(req): Body<ExperimentRequest>,
) -> ApiResult<Json<ExperimentResult>> {
    let project_id = req.project_id.clone();
    let spec = req.into_spec(&state)?;
    let st = state.clone();
    let result = blocking(move || run_isolation(&spec, &st.controller(), None, &mut |_| {})).await?;
    let mut result = result.map_err(|e| service_error(e, 422))?;
    let id = new_id("exp");
    result.experiment_id = id.clone();
    state.cache_put(&id, result.clone());
    file_result(project_id.as_deref(), experiment_item(&result));
    Ok(Json(result))
}

/// Error frame for a failed job.
pub fn error_frame(e: &ServiceError) -> Value {
    match e {
        ServiceError::Cancelled(_) => json!({"type": "error", "message": "cancelled", "cancelled": true}),
        ServiceError::Setup(m) => json!({"type": "error", "message": m, "setup_error": true}),
        other => json!({"type": "error", "message": other.to_string()}),
    }
}

/// Probe synchronously (a setup error is a 422 here, not an error frame),
/// then run in the background; progress goes to `/ws/experiment/{id}`.
pub async fn stream(
    State(state): State<Shared>,
    Body(req): Body<ExperimentRequest>,
) -> ApiResult<Json<Value>> {
    let project_id = req.project_id.clone();
    let mut spec = req.into_spec(&state)?;
    spec.validate().map_err(|e| service_error(e, 422))?;
    let st = state.clone();
    let probe_spec = RunSpec {
        cwd: spec.cwd.clone(),
        ..RunSpec::new(spec.command.clone(), spec.timeout)
    };
    blocking(move || morph_service::experiments::probe_setup(&st.controller(), &probe_spec, &mut |_| {}))
        .await?
        .map_err(|e| service_error(e, 422))?;
    spec.probe = false;
    let id = new_id("exp");
    state.open_job(&id);
    let job = state.jobs.create(&id, "experiment");
    let mode = spec.mode.clone();
    let (st, job_id, stop) = (state.clone(), id.clone(), job.stop.clone());
    state.jobs.start(&job, move || {
        let ws = st.ws.clone();
        let mut sink = |e: morph_types::TrialEvent| {
            let mut v = serde_json::to_value(&e).unwrap_or_default();
            v["type"] = json!("event");
            ws.emit(&job_id, v);
        };
        let frame = match run_isolation(&spec, &st.controller(), Some(&stop), &mut sink) {
            Ok(mut result) => {
                result.experiment_id = job_id.clone();
                st.cache_put(&job_id, result.clone());
                file_result(project_id.as_deref(), experiment_item(&result));
                json!({"type": "done", "result": result})
            }
            Err(e) => error_frame(&e),
        };
        st.ws.emit(&job_id, frame);
    });
    Ok(Json(
        json!({"experiment_id": id, "status": "running", "mode": mode}),
    ))
}

/// Every experiment still in memory, oldest first.
pub async fn list(State(state): State<Shared>) -> Json<Value> {
    let mut out = Vec::new();
    let log_ids = state.ws.ids();
    for id in &log_ids {
        let result = state.cache_get(id);
        let running = state.jobs.get(id).is_some_and(|j| j.running());
        out.push(json!({
            "experiment_id": id,
            "status": if running { "running" } else if result.is_some() { "done" } else { "error" },
            "classification": result.as_ref().map(|r| r.classification),
            "strongest_condition": result.as_ref().map(|r| r.strongest_condition.clone()),
        }));
    }
    for (id, r) in state.cache_entries() {
        if !log_ids.contains(&id) {
            out.push(json!({"experiment_id": id, "status": "done", "classification": r.classification, "strongest_condition": r.strongest_condition}));
        }
    }
    Json(Value::Array(out))
}

/// A finished experiment; 202 with a status while a streamed one runs.
pub async fn get(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    require_id(&id, "experiment id")?;
    if let Some(r) = state.cache_get(&id) {
        return Ok(Json(r).into_response());
    }
    if state.ws.known(&id) {
        let running = state.jobs.get(&id).is_some_and(|j| j.running());
        let body = json!({"experiment_id": id, "status": if running { "running" } else { "stopped" }});
        return Ok((StatusCode::ACCEPTED, Json(body)).into_response());
    }
    Err(ApiError::not_found(format!("Experiment '{id}' not found")))
}

/// Stop a running experiment after its current trial, or forget a finished one.
pub async fn delete(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require_id(&id, "experiment id")?;
    if state.cache_get(&id).is_none() && !state.ws.known(&id) {
        return Err(ApiError::not_found(format!("Experiment '{id}' not found")));
    }
    let cancelled = state.jobs.cancel(&id);
    if !cancelled {
        state.cache_remove(&id);
        state.ws.drop_job(&id);
        state.jobs.forget(&id);
    }
    Ok(Json(
        json!({"experiment_id": id, "cancelled": cancelled, "deleted": !cancelled}),
    ))
}
