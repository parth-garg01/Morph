//! Capture, save, load, reconcile and plan environment profiles.

use axum::extract::{Path, State};
use axum::Json;
use morph_types::{EnvironmentProfile, Fidelity};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{blocking, require_id, ApiError, ApiResult, Body};
use crate::state::Shared;

pub async fn capture() -> ApiResult<Json<EnvironmentProfile>> {
    Ok(Json(blocking(morph_profile::capture_environment).await?))
}

#[derive(Deserialize)]
pub struct SaveRequest {
    id: String,
    profile: EnvironmentProfile,
    #[serde(default)]
    #[allow(dead_code)]
    description: Option<String>,
    #[serde(default)]
    overwrite: bool,
}

fn path_for(state: &Shared, id: &str) -> ApiResult<std::path::PathBuf> {
    require_id(id, "profile id")?;
    Ok(state.opts.profiles_dir.join(format!("{id}.json")))
}

pub async fn save(State(state): State<Shared>, Body(req): Body<SaveRequest>) -> ApiResult<Json<Value>> {
    let target = path_for(&state, &req.id)?;
    if target.exists() && !req.overwrite {
        return Err(ApiError::new(
            409,
            format!(
                "Profile '{}' already exists; send overwrite=true to replace it",
                req.id
            ),
        ));
    }
    std::fs::create_dir_all(&state.opts.profiles_dir).map_err(|e| ApiError::new(500, e.to_string()))?;
    let text = serde_json::to_string_pretty(&req.profile).map_err(|e| ApiError::new(500, e.to_string()))?;
    std::fs::write(&target, text).map_err(|e| ApiError::new(500, e.to_string()))?;
    Ok(Json(
        json!({"id": req.id, "status": "saved", "path": target.display().to_string()}),
    ))
}

pub async fn list(State(state): State<Shared>) -> Json<Value> {
    let mut out: Vec<Value> = std::fs::read_dir(&state.opts.profiles_dir)
        .map(|es| {
            es.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "json"))
                .map(|p| {
                    json!({
                        "id": p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                        "filename": p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                        "path": p.display().to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Json(Value::Array(out))
}

/// A saved profile by id, if any.
pub fn load_saved(state: &Shared, id: &str) -> ApiResult<Option<EnvironmentProfile>> {
    let path = path_for(state, id)?;
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path).map_err(|e| ApiError::new(500, e.to_string()))?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| ApiError::new(500, format!("Failed to parse profile '{id}': {e}")))
}

pub async fn get(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Json<EnvironmentProfile>> {
    load_saved(&state, &id)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("Profile '{id}' not found")))
}

pub async fn delete(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let path = path_for(&state, &id)?;
    if !path.exists() {
        return Err(ApiError::not_found(format!("Profile '{id}' not found")));
    }
    std::fs::remove_file(&path).map_err(|e| ApiError::new(500, e.to_string()))?;
    Ok(Json(json!({"id": id, "status": "deleted"})))
}

/// Field statuses set to what this host can really do.
pub async fn reconcile(
    State(state): State<Shared>,
    Body(profile): Body<EnvironmentProfile>,
) -> ApiResult<Json<EnvironmentProfile>> {
    let force = state.opts.force_proxy;
    blocking(move || {
        let c = morph_runtime::Controller::new(force);
        Json(morph_runtime::reconcile_profile_statuses(
            &profile,
            &c.plan(&profile),
        ))
    })
    .await
}

/// How faithfully this host would apply each field. Runs nothing.
pub async fn fidelity(
    State(state): State<Shared>,
    Body(profile): Body<EnvironmentProfile>,
) -> ApiResult<Json<Fidelity>> {
    let force = state.opts.force_proxy;
    blocking(move || Json(morph_runtime::Controller::new(force).plan(&profile.with_unconstrained_network())))
        .await
}
