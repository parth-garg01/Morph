//! One run of a command, under a profile or unconstrained.

use std::collections::BTreeMap;

use axum::extract::State;
use axum::Json;
use morph_runtime::RunSpec;
use morph_service::{defaults, is_setup_error, setup_error_message};
use morph_types::{EnvironmentProfile, RunResult};
use serde::Deserialize;

use crate::error::{blocking, ApiError, ApiResult, Body};
use crate::state::Shared;

#[derive(Deserialize)]
pub struct RunRequest {
    command: String,
    #[serde(default)]
    profile: Option<EnvironmentProfile>,
    #[serde(default = "timeout")]
    timeout: f64,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    force_proxy: bool,
    #[serde(default)]
    env_overrides: BTreeMap<String, String>,
    #[serde(default = "local")]
    target: String,
    /// File the result in this project's workspace.
    #[serde(default)]
    project_id: Option<String>,
}

fn timeout() -> f64 {
    defaults::TIMEOUT_SEC
}
pub fn local() -> String {
    "local".into()
}

pub fn check_target(target: &str) -> ApiResult<()> {
    if target == "local" {
        Ok(())
    } else {
        Err(ApiError::new(
            400,
            format!("Run target '{target}' is not available. Only 'local' is supported until a remote host is configured."),
        ))
    }
}

pub fn check_timeout(t: f64) -> ApiResult<()> {
    if t > 0.0 && t <= defaults::MAX_TIMEOUT_SEC {
        Ok(())
    } else {
        Err(ApiError::validation(format!(
            "timeout must be in (0, {}]",
            defaults::MAX_TIMEOUT_SEC
        )))
    }
}

/// A run that fails is a 200 with `passed: false`; a run that never starts
/// is a 422, so it is never mistaken for an application failure.
pub async fn run(State(state): State<Shared>, Body(req): Body<RunRequest>) -> ApiResult<Json<RunResult>> {
    check_target(&req.target)?;
    check_timeout(req.timeout)?;
    if req.command.trim().is_empty() {
        return Err(ApiError::new(400, "command is empty"));
    }
    let force = state.opts.force_proxy || req.force_proxy;
    let cwd = req.cwd.clone();
    let command = req.command.clone();
    let project_id = req.project_id.clone();
    let result = blocking(move || {
        let c = morph_runtime::Controller::new(force);
        let mut spec = RunSpec::new(req.command, req.timeout).cwd(req.cwd);
        spec.env = req.env_overrides;
        match &req.profile {
            Some(p) => c.run(p, &spec),
            None => c.run_unconstrained(&spec),
        }
    })
    .await?;
    if is_setup_error(&result) {
        return Err(ApiError::new(
            422,
            setup_error_message(&result, &command, cwd.as_deref()),
        ));
    }
    let line = if result.passed {
        "passed".to_string()
    } else {
        format!("failed (exit {:?})", result.exit_code)
    };
    let item = morph_projects::Item::new("run", "Run", serde_json::to_value(&result).unwrap_or_default())
        .summary(format!("`{command}` {line}"));
    crate::routes::workspace::file_result(project_id.as_deref(), item);
    Ok(Json(result))
}
