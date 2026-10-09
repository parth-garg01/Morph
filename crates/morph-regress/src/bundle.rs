//! Regression bundles on disk.
//!
//! ```text
//! .morph/regressions/<id>/
//!   bundle.json        format manifest (v2; absent in v1 bundles)
//!   environment.json   the EnvironmentProfile that triggers the failure
//!   command.json       {"command": ...}
//!   expected.json      {"expected_exit_code": 0, "expected_max_failure_rate": ...}
//!   metadata.json      regression_id, failure_signature, created_at, metadata
//! ```
//!
//! A *regression id* is a bare name resolved inside the store and validated
//! strictly; it is what the API passes around. A *bundle path* is an existing
//! directory the CLI was pointed at. Deleting only ever works by id.

use std::path::{Path, PathBuf};

use morph_types::{EnvironmentProfile, RegressionArtifact};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub const DEFAULT_DIR: &str = ".morph/regressions";
pub const FORMAT: &str = "morph.bundle";
pub const FORMAT_VERSION: u32 = 2;

#[derive(Debug, thiserror::Error)]
pub enum BundleError {
    #[error("invalid regression id: {0:?}")]
    InvalidId(String),
    #[error("Regression bundle not found at: {0}")]
    NotFound(String),
    #[error("Regression '{0}' already exists")]
    Exists(String),
    #[error("Incomplete regression bundle at {0}: missing environment.json or command.json")]
    Incomplete(String),
    #[error("{path}: {message}")]
    Invalid { path: String, message: String },
    #[error("{path}: bundle format {version} is newer than this Morph understands ({FORMAT_VERSION})")]
    TooNew { path: String, version: u32 },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// The manifest a v2 bundle starts with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    #[serde(default)]
    pub writer: String,
}

/// `[A-Za-z0-9._-]+`, and never `.` or `..`.
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn base(dir: Option<&Path>) -> PathBuf {
    dir.map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DIR))
}

/// `base/id`, guaranteed to be a direct child of `base`.
pub fn resolve_id(id: &str, dir: Option<&Path>) -> Result<PathBuf, BundleError> {
    if !is_valid_id(id) {
        return Err(BundleError::InvalidId(id.into()));
    }
    Ok(base(dir).join(id))
}

fn is_bundle(p: &Path) -> bool {
    p.is_dir() && p.join("environment.json").is_file()
}

/// The bundle directory for an id (inside the store) or an existing path.
///
/// A relative store is looked up in the working directory first and then in
/// every parent, the way git finds `.git`, so a regression replays from
/// anywhere inside its project.
pub fn locate(path_or_id: &str, dir: Option<&Path>) -> Result<PathBuf, BundleError> {
    let cwd = std::env::current_dir().unwrap_or_default();
    locate_from(&cwd, path_or_id, dir)
}

/// [`locate`], with the directory whose parents are searched given explicitly.
pub fn locate_from(start: &Path, path_or_id: &str, dir: Option<&Path>) -> Result<PathBuf, BundleError> {
    if is_valid_id(path_or_id) {
        let by_id = resolve_id(path_or_id, dir)?;
        if by_id.is_dir() {
            return Ok(by_id);
        }
        let as_path = PathBuf::from(path_or_id);
        if is_bundle(&as_path) {
            return Ok(as_path);
        }
        if by_id.is_relative() {
            let in_a_parent = start.ancestors().skip(1).map(|a| a.join(&by_id));
            if let Some(found) = in_a_parent.into_iter().find(|p| p.is_dir()) {
                return Ok(found);
            }
        }
        return Ok(by_id);
    }
    let as_path = PathBuf::from(path_or_id);
    if is_bundle(&as_path) {
        return Ok(as_path);
    }
    Err(BundleError::NotFound(path_or_id.into()))
}

fn write_json(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    let mut text = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
    text.push('\n');
    std::fs::write(path, text)
}

/// Save `artifact` under `dir/<id>`. With `overwrite = false` an existing
/// bundle is an error.
pub fn save(
    artifact: &RegressionArtifact,
    dir: Option<&Path>,
    overwrite: bool,
    writer: &str,
) -> Result<PathBuf, BundleError> {
    let target = resolve_id(&artifact.regression_id, dir)?;
    if !overwrite && target.join("command.json").exists() {
        return Err(BundleError::Exists(artifact.regression_id.clone()));
    }
    std::fs::create_dir_all(&target)?;
    write_json(
        &target.join("bundle.json"),
        &Manifest {
            format: FORMAT.into(),
            version: FORMAT_VERSION,
            writer: writer.into(),
        },
    )?;
    write_json(&target.join("environment.json"), &artifact.environment)?;
    write_json(
        &target.join("command.json"),
        &json!({ "command": artifact.command }),
    )?;
    write_json(
        &target.join("expected.json"),
        &json!({
            "expected_exit_code": artifact.expected_exit_code,
            "expected_max_failure_rate": artifact.expected_max_failure_rate,
        }),
    )?;
    write_json(
        &target.join("metadata.json"),
        &json!({
            "regression_id": artifact.regression_id,
            "failure_signature": artifact.failure_signature,
            "created_at": artifact.created_at,
            "metadata": artifact.metadata,
        }),
    )?;
    Ok(target)
}

fn read_obj(path: &Path) -> Result<Map<String, Value>, BundleError> {
    if !path.exists() {
        return Ok(Map::new());
    }
    let text = std::fs::read_to_string(path)?;
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err(BundleError::Invalid {
            path: path.display().to_string(),
            message: "not a JSON object".into(),
        }),
        Err(e) => Err(BundleError::Invalid {
            path: path.display().to_string(),
            message: e.to_string(),
        }),
    }
}

/// Load a bundle directory. v1 bundles (no manifest, either spelling of the
/// expected keys) load leniently; a newer format is refused with a clear
/// message rather than misread.
pub fn load_path(p: &Path) -> Result<RegressionArtifact, BundleError> {
    if !p.is_dir() {
        return Err(BundleError::NotFound(p.display().to_string()));
    }
    let (env_path, cmd_path) = (p.join("environment.json"), p.join("command.json"));
    if !env_path.exists() || !cmd_path.exists() {
        return Err(BundleError::Incomplete(p.display().to_string()));
    }
    if let Ok(m) = std::fs::read_to_string(p.join("bundle.json")) {
        let manifest: Manifest = serde_json::from_str(&m).map_err(|e| BundleError::Invalid {
            path: p.join("bundle.json").display().to_string(),
            message: e.to_string(),
        })?;
        if manifest.version > FORMAT_VERSION {
            return Err(BundleError::TooNew {
                path: p.display().to_string(),
                version: manifest.version,
            });
        }
    }
    let environment: EnvironmentProfile = serde_json::from_str(&std::fs::read_to_string(&env_path)?)
        .map_err(|e| BundleError::Invalid {
            path: env_path.display().to_string(),
            message: e.to_string(),
        })?;
    let cmd = read_obj(&cmd_path)?;
    let exp = read_obj(&p.join("expected.json"))?;
    let meta = read_obj(&p.join("metadata.json"))?;
    let num =
        |m: &Map<String, Value>, keys: &[&str]| keys.iter().find_map(|k| m.get(*k).and_then(Value::as_f64));
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(RegressionArtifact {
        regression_id: meta
            .get("regression_id")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or(name),
        environment,
        command: cmd
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        expected_exit_code: num(&exp, &["expected_exit_code", "exit_code"]).unwrap_or(0.0) as i32,
        expected_max_failure_rate: num(&exp, &["expected_max_failure_rate", "max_failure_rate"])
            .unwrap_or(0.0),
        failure_signature: meta
            .get("failure_signature")
            .and_then(Value::as_str)
            .map(String::from),
        created_at: meta
            .get("created_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        metadata: meta
            .get("metadata")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
    })
}

/// Load by id (inside the store) or from a bundle directory. A malformed id
/// is "not found", so an HTTP caller sees 404, never a read outside the store.
pub fn load(path_or_id: &str, dir: Option<&Path>) -> Result<RegressionArtifact, BundleError> {
    let p = match locate(path_or_id, dir) {
        Ok(p) => p,
        Err(BundleError::InvalidId(id)) => return Err(BundleError::NotFound(id)),
        Err(e) => return Err(e),
    };
    load_path(&p)
}

/// Every valid bundle in the store, by name; unreadable ones are skipped.
pub fn list(dir: Option<&Path>) -> Vec<RegressionArtifact> {
    let Ok(entries) = std::fs::read_dir(base(dir)) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_bundle(p))
        .collect();
    paths.sort();
    paths.iter().filter_map(|p| load_path(p).ok()).collect()
}

/// Delete a bundle by id. Anything that is not a bare id inside the store is
/// refused (returns false).
pub fn delete(id: &str, dir: Option<&Path>) -> bool {
    let Ok(target) = resolve_id(id, dir) else {
        return false;
    };
    if is_bundle(&target) {
        std::fs::remove_dir_all(target).is_ok()
    } else {
        false
    }
}
