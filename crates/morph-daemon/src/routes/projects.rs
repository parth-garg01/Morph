//! Connect a project (upload, local directory, GitHub), and GitHub sign-in.

use std::path::{Component, Path as FsPath, PathBuf};

use axum::extract::{Multipart, Path};
use axum::Json;
use morph_projects::github::{self, GitHubError};
use morph_projects::setup::SKIP_DIRS;
use morph_projects::{connect, ConnectError, ConnectOptions, Project, Registry};
use morph_types::ProjectInfo;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{blocking, require_id, ApiError, ApiResult, Body, OptionalBody};

pub const UPLOAD_PREFIX: &str = "morph-project-";
pub const MAX_UPLOAD_BYTES: usize = 50 * 1024 * 1024;
pub const MAX_UPLOAD_FILES: usize = 5000;

fn registry() -> Registry {
    Registry::default_location()
}

fn github_error(e: GitHubError) -> ApiError {
    ApiError::new(e.status(), e.0)
}

fn connect_error(e: ConnectError) -> ApiError {
    match e {
        ConnectError::GitHub(g) => github_error(g),
        ConnectError::NotADirectory(m) => ApiError::not_found(format!("'{m}' is not a directory")),
        other => ApiError::new(400, other.to_string()),
    }
}

fn load(id: &str) -> ApiResult<Project> {
    require_id(id, "project id")?;
    registry()
        .load(id)
        .ok_or_else(|| ApiError::not_found(format!("No project '{id}'")))
}

/// One uploaded filename as a relative path inside the project; absolute
/// paths (POSIX, drive or UNC) and any `..` are refused.
pub fn safe_relative(name: &str) -> ApiResult<PathBuf> {
    if name.is_empty() {
        return Err(ApiError::new(400, "Upload contains a file with no name"));
    }
    let normalized = name.replace('\\', "/");
    let first = normalized.split('/').next().unwrap_or("");
    if normalized.starts_with('/') || (first.len() == 2 && first.ends_with(':')) {
        return Err(ApiError::new(400, format!("Absolute path rejected: '{name}'")));
    }
    let rel = PathBuf::from(&normalized);
    if rel.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(ApiError::new(400, format!("Path traversal rejected: '{name}'")));
    }
    if normalized.ends_with('/') || rel.file_name().is_none() {
        return Err(ApiError::new(400, format!("Not a file path: '{name}'")));
    }
    Ok(rel)
}

/// Write an uploaded tree to a temp dir, detect its command, register it.
pub async fn upload(mut form: Multipart) -> ApiResult<Json<ProjectInfo>> {
    let root = tempfile::Builder::new()
        .prefix(UPLOAD_PREFIX)
        .tempdir()
        .map_err(|e| ApiError::new(500, e.to_string()))?
        .keep();
    let cleanup = |e: ApiError| {
        let _ = std::fs::remove_dir_all(&root);
        e
    };
    let (mut total, mut files) = (0usize, 0usize);
    while let Some(field) = form
        .next_field()
        .await
        .map_err(|e| cleanup(ApiError::new(400, e.to_string())))?
    {
        if field.name() != Some("files") {
            continue;
        }
        files += 1;
        if files > MAX_UPLOAD_FILES {
            return Err(cleanup(ApiError::new(
                413,
                format!("Upload exceeds {MAX_UPLOAD_FILES} files"),
            )));
        }
        let name = field.file_name().unwrap_or_default().to_string();
        let rel = safe_relative(&name).map_err(cleanup)?;
        let bytes = field
            .bytes()
            .await
            .map_err(|e| cleanup(ApiError::new(400, e.to_string())))?;
        total += bytes.len();
        if total > MAX_UPLOAD_BYTES {
            return Err(cleanup(ApiError::new(
                413,
                format!("Upload exceeds the {} MB limit", MAX_UPLOAD_BYTES / (1024 * 1024)),
            )));
        }
        if rel
            .components()
            .any(|c| SKIP_DIRS.contains(&c.as_os_str().to_string_lossy().as_ref()))
        {
            continue;
        }
        let dest = root.join(&rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| cleanup(ApiError::new(500, e.to_string())))?;
        }
        std::fs::write(&dest, &bytes).map_err(|e| cleanup(ApiError::new(500, e.to_string())))?;
    }
    if files == 0 {
        return Err(cleanup(ApiError::new(400, "No files uploaded")));
    }
    let entries: Vec<PathBuf> = std::fs::read_dir(&root)
        .map(|es| es.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    let dir = if entries.len() == 1 && entries[0].is_dir() {
        entries[0].clone()
    } else {
        root.clone()
    };
    blocking(move || {
        let reg = registry();
        let mut project = connect(
            &dir.display().to_string(),
            ConnectOptions::default(),
            &reg,
            &mut |_| {},
        )
        .map_err(connect_error)?;
        project.source = "upload".into();
        reg.save(&project)
            .map_err(|e| ApiError::new(500, e.to_string()))?;
        Ok(Json(project.info()))
    })
    .await?
}

#[derive(Deserialize)]
pub struct LocalRequest {
    path: String,
    #[serde(default)]
    install: bool,
    #[serde(default)]
    name: Option<String>,
}

/// Register a directory on this machine (relative to the server's cwd).
pub async fn local(Body(req): Body<LocalRequest>) -> ApiResult<Json<ProjectInfo>> {
    blocking(move || {
        let raw = req.path.trim();
        if raw.is_empty() {
            return Err(ApiError::validation("path must not be empty"));
        }
        let expanded = raw.strip_prefix("~/").map_or(PathBuf::from(raw), |r| {
            std::env::var("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join(r)
        });
        let resolved = std::fs::canonicalize(&expanded)
            .map_err(|_| ApiError::not_found(format!("Path '{}' does not exist", req.path)))?;
        if !resolved.is_dir() {
            return Err(ApiError::new(
                400,
                format!("Path '{}' is a file, not a directory", req.path),
            ));
        }
        let reg = registry();
        if let Some(existing) = reg
            .list()
            .into_iter()
            .find(|p| p.source == "local" && FsPath::new(&p.path) == resolved)
        {
            return Ok(Json(existing.info()));
        }
        let opts = ConnectOptions {
            install: req.install,
            name: req.name.as_deref(),
            ..Default::default()
        };
        connect(&resolved.display().to_string(), opts, &reg, &mut |_| {})
            .map(|p| Json(p.info()))
            .map_err(connect_error)
    })
    .await?
}

#[derive(Deserialize)]
pub struct GithubRequest {
    repo: String,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    install: bool,
    #[serde(default)]
    name: Option<String>,
}

/// Clone into `~/.morph/checkouts/<owner>-<repo>` and register it. The
/// token stays on the server.
pub async fn github(Body(req): Body<GithubRequest>) -> ApiResult<Json<ProjectInfo>> {
    github::normalize_repo(&req.repo).map_err(|e| ApiError::new(400, e.0))?;
    if morph_remote::worker::network_disabled() {
        return Err(ApiError::new(503, "Network access disabled (MORPH_NO_NETWORK)"));
    }
    blocking(move || {
        let opts = ConnectOptions {
            token: req.token.as_deref(),
            branch: req.branch.as_deref(),
            install: req.install,
            name: req.name.as_deref(),
        };
        connect(&req.repo, opts, &registry(), &mut |_| {})
            .map(|p| Json(p.info()))
            .map_err(connect_error)
    })
    .await?
}

pub async fn list() -> Json<Vec<ProjectInfo>> {
    Json(registry().list().iter().map(Project::info).collect())
}

/// Where the server would find a GitHub token (never the token itself).
pub async fn auth_status() -> ApiResult<Json<Value>> {
    let source = blocking(|| github::token_source(None)).await?;
    Ok(Json(json!({"authenticated": source != "none", "source": source})))
}

pub async fn install(Path(id): Path<String>) -> ApiResult<Json<ProjectInfo>> {
    let project = load(&id)?;
    if !FsPath::new(&project.path).is_dir() {
        return Err(ApiError::new(
            410,
            format!("Project directory is gone: {}", project.path),
        ));
    }
    blocking(move || {
        morph_projects::reinstall(&project, &registry(), &mut |_| {})
            .map(|p| Json(p.info()))
            .map_err(|e| ApiError::new(422, format!("Could not build the environment: {e}")))
    })
    .await?
}

pub async fn get(Path(id): Path<String>) -> ApiResult<Json<ProjectInfo>> {
    Ok(Json(load(&id)?.info()))
}

#[derive(Deserialize)]
pub struct UpdateRequest {
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
}

/// Persist the command the user typed when detection found none.
pub async fn update(Path(id): Path<String>, Body(req): Body<UpdateRequest>) -> ApiResult<Json<ProjectInfo>> {
    let mut project = load(&id)?;
    if let Some(c) = req.command {
        project.command = Some(c.trim().to_string()).filter(|c| !c.is_empty());
    }
    if let Some(c) = req.cwd {
        project.cwd = Some(c.trim().to_string()).filter(|c| !c.is_empty());
    }
    registry()
        .save(&project)
        .map_err(|e| ApiError::new(500, e.to_string()))?;
    Ok(Json(project.info()))
}

pub async fn delete(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require_id(&id, "project id")?;
    let reg = registry();
    let project = reg.load(&id);
    if !reg.delete(&id) {
        return Err(ApiError::not_found(format!("No project '{id}'")));
    }
    if let Some(store) = project
        .as_ref()
        .and_then(|p| morph_projects::ProjectStore::for_project(&p.id).ok())
    {
        let _ = store.remove_all();
    }
    if let Some(p) = project.filter(|p| p.source == "upload") {
        let folder = PathBuf::from(&p.path);
        let in_temp =
            folder.parent().and_then(|d| d.canonicalize().ok()) == std::env::temp_dir().canonicalize().ok();
        if in_temp
            && folder
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(UPLOAD_PREFIX))
        {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
    Ok(Json(json!({"deleted": true})))
}

fn client_id(explicit: Option<String>) -> ApiResult<String> {
    explicit
        .filter(|c| !c.trim().is_empty())
        .or_else(|| std::env::var("GITHUB_CLIENT_ID").ok().filter(|c| !c.trim().is_empty()))
        .or_else(|| morph_service::config::load_config(None).config.github.client_id.filter(|c| !c.trim().is_empty()))
        .ok_or_else(|| {
            ApiError::new(
                400,
                "GitHub sign-in is not configured on this server. The device flow needs the public client id of a GitHub OAuth App with Device Flow enabled: put it under `github.client_id` in morph.yaml or export GITHUB_CLIENT_ID. Alternatively run `gh auth login` (Morph reads that token automatically) or set MORPH_GITHUB_TOKEN.",
            )
        })
}

fn github_call(
    method: &'static str,
    url: &'static str,
    form: Vec<(&'static str, String)>,
    token: Option<String>,
) -> ApiResult<Value> {
    let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
    github::http_json(method, url, Some(&pairs), token.as_deref())
        .map_err(|(code, msg)| ApiError::new(code, msg))
}

#[derive(Deserialize, Default)]
pub struct DeviceCodeRequest {
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default = "scope")]
    scope: String,
}

fn scope() -> String {
    "repo,read:user".into()
}

pub async fn device_code(OptionalBody(req): OptionalBody<DeviceCodeRequest>) -> ApiResult<Json<Value>> {
    let req = req.unwrap_or(DeviceCodeRequest {
        client_id: None,
        scope: scope(),
    });
    let id = client_id(req.client_id)?;
    blocking(move || {
        github_call(
            "POST",
            "https://github.com/login/device/code",
            vec![("client_id", id), ("scope", req.scope)],
            None,
        )
    })
    .await?
    .map(Json)
}

#[derive(Deserialize)]
pub struct PollRequest {
    device_code: String,
    #[serde(default)]
    client_id: Option<String>,
}

pub async fn poll_token(Body(req): Body<PollRequest>) -> ApiResult<Json<Value>> {
    let id = client_id(req.client_id)?;
    blocking(move || {
        github_call(
            "POST",
            "https://github.com/login/oauth/access_token",
            vec![
                ("client_id", id),
                ("device_code", req.device_code),
                (
                    "grant_type",
                    "urn:ietf:params:oauth:grant-type:device_code".into(),
                ),
            ],
            None,
        )
    })
    .await?
    .map(Json)
}

#[derive(Deserialize, Default)]
pub struct ReposRequest {
    #[serde(default)]
    token: Option<String>,
}

/// Repositories the given (or the server's own) token can see.
pub async fn repos(OptionalBody(req): OptionalBody<ReposRequest>) -> ApiResult<Json<Value>> {
    let explicit = req.and_then(|r| r.token);
    blocking(move || {
        let token = github::resolve_token(explicit.as_deref())
            .ok_or_else(|| ApiError::new(401, "No GitHub token: pass one, run `gh auth login`, or set MORPH_GITHUB_TOKEN."))?;
        let raw = github::http_json("GET", "https://api.github.com/user/repos?per_page=100&sort=updated", None, Some(&token))
            .map_err(|(code, msg)| ApiError::new(code, msg))?;
        let repos: Vec<Value> = raw
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|r| r.get("full_name").and_then(Value::as_str).is_some_and(|n| !n.is_empty()))
                    .map(|r| {
                        json!({
                            "full_name": r["full_name"],
                            "name": r.get("name").cloned().unwrap_or(json!("")),
                            "private": r.get("private").and_then(Value::as_bool).unwrap_or(false),
                            "default_branch": r.get("default_branch").cloned().unwrap_or(json!("main")),
                            "description": r.get("description").filter(|d| !d.is_null()).cloned().unwrap_or(json!("")),
                            "html_url": r.get("html_url").cloned().unwrap_or(json!("")),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Json(Value::Array(repos)))
    })
    .await?
}
