//! Liveness, version, parameters, platform and the invariant export.

use axum::extract::State;
use axum::Json;
use morph_regress::{invariant_script, Envelope};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{blocking, ApiError, ApiResult, Body};
use crate::state::Shared;

pub async fn health(State(state): State<Shared>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "service": "morph-api",
        "version": morph_types::MORPH_VERSION,
        "running_jobs": state.jobs.running().len(),
    }))
}

pub async fn version() -> Json<Value> {
    Json(json!({
        "morph": morph_types::MORPH_VERSION,
        "build": morph_runtime::morph_version(),
        "runtime": "rust",
        "platform": morph_profile::host::os_family(),
        "api": "v1",
    }))
}

pub async fn parameters() -> Json<Value> {
    Json(serde_json::to_value(morph_types::parameter_catalog()).unwrap_or_default())
}

fn family_label(f: &str) -> &str {
    match f {
        "windows" => "Windows",
        "darwin" => "macOS",
        "linux" => "Linux",
        other => other,
    }
}

/// Host OS and the run targets that genuinely exist. `remote-ssh` reports
/// `available: false` with the real reason until a worker is configured.
pub async fn platform(State(state): State<Shared>) -> ApiResult<Json<Value>> {
    let force = state.opts.force_proxy;
    blocking(move || {
        let os = morph_profile::collectors::collect_os();
        let family = os.family.as_str().unwrap_or_default().to_string();
        let version = if family == "windows" {
            os.kernel_version.as_ref().and_then(|k| k.as_str()).unwrap_or_default().to_string()
        } else {
            os.version.as_str().unwrap_or_default().to_string()
        };
        let controller = morph_runtime::Controller::new(force);
        let adapter = controller.planning_adapter();
        let caps = adapter.capabilities();
        let mut probe = morph_profile::capture_environment().with_unconstrained_network();
        if let Some(n) = probe.network.as_mut() {
            n.latency_ms.value = json!(1.0);
            n.packet_loss_percent.value = json!(1.0);
        }
        let fidelity = adapter.plan(&probe);
        let cfg = morph_service::config::load_config(None).config;
        let worker = morph_remote::RemoteWorker::new(Some(&cfg.cloud));
        let target = worker.target().ok().filter(|_| worker.configured());
        Json(json!({
            "host": {"family": family, "version": version, "arch": morph_profile::host::arch()},
            "targets": [
                {
                    "id": "local",
                    "family": family,
                    "label": format!("This machine ({})", family_label(&family)),
                    "available": true,
                    "reason": null,
                    "capabilities": {"network": caps.network, "cpu": caps.cpu, "memory": caps.memory, "locale": caps.locale},
                    "fidelity": fidelity,
                },
                {
                    "id": "remote-ssh",
                    "family": "linux",
                    "label": match &target { Some(t) => format!("Remote Linux host ({t})"), None => "Remote Linux host (SSH)".into() },
                    "available": target.is_some(),
                    "reason": if target.is_some() { Value::Null } else { json!("No remote host configured") },
                    "capabilities": {},
                    "fidelity": {},
                }
            ]
        }))
    })
    .await
}

#[derive(Deserialize)]
pub struct ExportInvariantRequest {
    #[serde(default = "service_name")]
    project_name: String,
    command: String,
    safe_latency_ms: f64,
    #[serde(default = "one")]
    safe_packet_loss: f64,
    #[serde(default = "one")]
    safe_cpu_quota: f64,
    #[serde(default = "latency_param")]
    param_name: String,
    #[serde(default)]
    boundary_estimate: Option<f64>,
    #[serde(default)]
    divergence_summary: Option<String>,
}

fn service_name() -> String {
    "service".into()
}
fn one() -> f64 {
    1.0
}
fn latency_param() -> String {
    "network.latency_ms".into()
}

/// An executable guardrail that runs the command under its safe envelope.
pub async fn export_invariant(Body(req): Body<ExportInvariantRequest>) -> ApiResult<Json<Value>> {
    let envelope = Envelope {
        project_name: req.project_name.clone(),
        command: req.command,
        safe_latency_ms: req.safe_latency_ms,
        safe_packet_loss: req.safe_packet_loss,
        safe_cpu_quota: req.safe_cpu_quota,
        param_name: req.param_name,
        boundary_estimate: req.boundary_estimate,
        divergence_summary: req.divergence_summary,
    };
    let (filename, code) = invariant_script(&envelope).map_err(|e| ApiError::new(400, e))?;
    Ok(Json(json!({
        "filename": filename,
        "code": code,
        "summary": format!("Generated executable invariant guardrail for {}.", req.project_name),
    })))
}
