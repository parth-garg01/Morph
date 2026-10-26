//! A project's workspace: its saved items, imports, and the Analyze job.

use axum::extract::{Path, State};
use axum::Json;
use morph_projects::{Item, ItemMeta, ProjectStore, Registry, StoreError};
use morph_service::{analysis, classify_import, defaults, run_analysis, AnalysisSpec};
use morph_types::EnvironmentProfile;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{blocking, require_id, service_error, ApiError, ApiResult, Body};
use crate::routes::experiments::error_frame;
use crate::routes::runs::check_timeout;
use crate::state::Shared;

fn store_error(e: StoreError) -> ApiError {
    match e {
        StoreError::NotFound(id) => ApiError::not_found(format!("No item '{id}' in this project")),
        StoreError::InvalidId(id) => ApiError::new(422, format!("Invalid id '{id}'")),
        StoreError::UnknownKind(k) => ApiError::new(422, format!("Unknown item kind '{k}'")),
        StoreError::Io(e) => ApiError::new(500, format!("Could not read or write the workspace: {e}")),
    }
}

/// The project (404 when it is not registered) and its store.
fn open(id: &str) -> ApiResult<(morph_projects::Project, ProjectStore)> {
    require_id(id, "project id")?;
    let project = Registry::default_location()
        .load(id)
        .ok_or_else(|| ApiError::not_found(format!("No project '{id}'")))?;
    let store = ProjectStore::for_project(&project.id).map_err(store_error)?;
    Ok((project, store))
}

/// File a result into a project, if the request named one. A failure to
/// write is logged, never turned into a lost result: the caller still gets
/// its response.
pub fn file_result(project_id: Option<&str>, item: Item) -> Option<String> {
    let id = project_id?;
    let project = Registry::default_location().load(id)?;
    let store = ProjectStore::for_project(&project.id).ok()?;
    match store.save(&item) {
        Ok(_) => Some(item.id),
        Err(e) => {
            eprintln!("morph: could not save {} to project {id}: {e}", item.kind);
            None
        }
    }
}

pub async fn list(Path(id): Path<String>) -> ApiResult<Json<Vec<ItemMeta>>> {
    let (_, store) = open(&id)?;
    Ok(Json(blocking(move || store.list()).await?))
}

pub async fn get(Path((id, item)): Path<(String, String)>) -> ApiResult<Json<Item>> {
    let (_, store) = open(&id)?;
    blocking(move || store.load(&item))
        .await?
        .map(Json)
        .map_err(store_error)
}

pub async fn delete(Path((id, item)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    let (_, store) = open(&id)?;
    let gone = item.clone();
    blocking(move || store.delete(&item))
        .await?
        .map_err(store_error)?;
    Ok(Json(json!({"deleted": true, "id": gone})))
}

#[derive(Deserialize)]
pub struct ImportRequest {
    content: Value,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    name: Option<String>,
    /// Recognise only: nothing is saved.
    #[serde(default)]
    dry_run: bool,
}

/// Recognise a dropped file and, unless `dry_run`, file it.
pub async fn import(Path(id): Path<String>, Body(req): Body<ImportRequest>) -> ApiResult<Json<Value>> {
    let (_, store) = open(&id)?;
    let found = classify_import(&req.content, req.file_name.as_deref()).map_err(|e| service_error(e, 422))?;
    let name = req
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| found.name.clone());
    if req.dry_run {
        return Ok(Json(
            json!({"kind": found.kind, "name": name, "summary": found.summary, "saved": false}),
        ));
    }
    let item = Item::new(found.kind, name, found.data).summary(found.summary);
    let meta = item.meta();
    blocking(move || store.save(&item)).await?.map_err(store_error)?;
    let mut out = serde_json::to_value(meta).unwrap_or_default();
    out["saved"] = json!(true);
    Ok(Json(out))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Steps {
    isolate: Option<bool>,
    minimize: Option<bool>,
    threshold: Option<bool>,
}

#[derive(Deserialize)]
pub struct AnalyzeRequest {
    /// A profile item of this project to analyse under.
    #[serde(default)]
    profile_item: Option<String>,
    /// Or the profile itself.
    #[serde(default)]
    target_profile: Option<EnvironmentProfile>,
    /// Defaults to the project's command and working directory.
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    steps: Steps,
    #[serde(default = "timeout")]
    timeout_sec: f64,
    #[serde(default = "rounds")]
    max_rounds: u32,
    #[serde(default = "alpha")]
    alpha: f64,
}

fn timeout() -> f64 {
    defaults::TIMEOUT_SEC
}
fn rounds() -> u32 {
    defaults::SEQUENTIAL_MAX_ROUNDS
}
fn alpha() -> f64 {
    defaults::ALPHA
}

/// Start an analysis in the background; progress and step results go to
/// `/ws/analysis/{id}`, and every finished step is filed in the project.
pub async fn analyze(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Body(req): Body<AnalyzeRequest>,
) -> ApiResult<Json<Value>> {
    let (project, store) = open(&id)?;
    check_timeout(req.timeout_sec)?;
    let (target, source) = match (req.target_profile, &req.profile_item) {
        (Some(p), _) => (p, None),
        (None, Some(item_id)) => {
            let item_id = item_id.clone();
            let item = blocking(move || store.load(&item_id))
                .await?
                .map_err(store_error)?;
            if item.kind != "profile" {
                return Err(ApiError::validation(format!(
                    "'{}' is a {}, not a profile",
                    item.id, item.kind
                )));
            }
            let p: EnvironmentProfile = serde_json::from_value(item.data)
                .map_err(|e| ApiError::validation(format!("saved profile does not parse: {e}")))?;
            (p, Some(item.id))
        }
        (None, None) => {
            return Err(ApiError::validation(
                "choose a profile to analyse under: profile_item or target_profile",
            ))
        }
    };
    let command = req
        .command
        .or(project.command.clone())
        .filter(|c| !c.trim().is_empty())
        .ok_or_else(|| ApiError::validation("this project has no command yet: set one first"))?;
    let cwd = req.cwd.or(project.cwd.clone()).unwrap_or(project.path.clone());
    let mut spec = AnalysisSpec::new(command.clone(), target);
    spec.cwd = Some(cwd.into());
    spec.timeout = req.timeout_sec;
    spec.max_rounds = req.max_rounds;
    spec.alpha = req.alpha;
    spec.isolate = req.steps.isolate.unwrap_or(true);
    spec.minimize = req.steps.minimize.unwrap_or(true);
    spec.threshold = req.steps.threshold.unwrap_or(true);
    spec.validate().map_err(|e| service_error(e, 422))?;

    let analysis_id = morph_projects::workspace::new_item_id("analysis");
    state.open_job(&analysis_id);
    let job = state.jobs.create(&analysis_id, "analysis");
    let (st, job_id, stop) = (state.clone(), analysis_id.clone(), job.stop.clone());
    let project_id = project.id.clone();
    let sources: Vec<String> = source.iter().cloned().collect();
    state.jobs.start(&job, move || {
        let ws = st.ws.clone();
        let mut filed: Vec<Value> = Vec::new();
        let mut on_step = |r: &morph_service::StepReport| {
            let mut frame = analysis::step_frame(r);
            if let (Some(kind), Some(result)) = (r.kind, &r.result) {
                let item = Item::new(kind, step_name(&r.step), result.clone())
                    .summary(r.detail.clone())
                    .sources(sources.clone());
                if let Some(item_id) = file_result(Some(&project_id), item) {
                    frame["item_id"] = json!(item_id);
                    filed.push(json!({"step": r.step, "kind": kind, "item_id": item_id}));
                }
            }
            ws.emit(&job_id, frame);
        };
        let mut sink = |e: morph_types::TrialEvent| {
            let mut v = serde_json::to_value(&e).unwrap_or_default();
            v["type"] = json!("event");
            ws.emit(&job_id, v);
        };
        let outcome = run_analysis(&spec, &st.controller(), Some(&stop), &mut sink, &mut on_step);
        let frame = match outcome {
            Ok(out) => {
                let steps: Vec<Value> = out
                    .steps
                    .iter()
                    .map(|s| json!({"step": s.step, "status": s.status, "detail": s.detail}))
                    .collect();
                let data = json!({
                    "command": spec.command,
                    "summary": out.summary,
                    "steps": steps,
                    "items": filed,
                });
                let item = Item {
                    id: job_id.clone(),
                    ..Item::new("analysis", "Analysis", data.clone())
                }
                .summary(out.summary.clone())
                .sources(sources.clone());
                file_result(Some(&project_id), item);
                json!({"type": "done", "result": data, "item_id": job_id})
            }
            Err(e) => error_frame(&e),
        };
        ws.emit(&job_id, frame);
    });
    Ok(Json(
        json!({"analysis_id": analysis_id, "status": "running", "command": command}),
    ))
}

/// "Isolation", "Minimal set", "Threshold network.latency_ms".
fn step_name(step: &str) -> String {
    match step {
        "isolate" => "Isolation".into(),
        "minimize" => "Minimal set".into(),
        s => match s.strip_prefix("threshold:") {
            Some(p) => format!("Threshold {p}"),
            None => s.to_string(),
        },
    }
}

/// Stop a running analysis after its current trial.
pub async fn cancel(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require_id(&id, "analysis id")?;
    if !state.ws.known(&id) {
        return Err(ApiError::not_found(format!("Analysis '{id}' not found")));
    }
    Ok(Json(
        json!({"analysis_id": id, "cancelled": state.jobs.cancel(&id)}),
    ))
}
