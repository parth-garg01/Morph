//! The on-disk registry of projects (`~/.morph/projects/<id>.json`).
//!
//! A project is a directory plus the command that runs it, remembered across
//! sessions. `morph connect` writes one; `--project <id>` and the dashboard
//! read it back.

use std::path::{Path, PathBuf};

use morph_types::{now_iso, ProjectInfo};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    #[serde(default = "new_id")]
    pub id: String,
    pub name: String,
    /// `local`, `github` or `upload`.
    #[serde(default = "local")]
    pub source: String,
    /// Working directory on disk.
    pub path: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// `owner/repo` for GitHub sources.
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub commit: Option<String>,
    /// The isolated environment prepared for it, if any.
    #[serde(default)]
    pub venv: Option<String>,
    /// Install steps that did not succeed.
    #[serde(default)]
    pub deps_failed: Vec<String>,
    #[serde(default)]
    pub entrypoints: Vec<String>,
    #[serde(default)]
    pub file_count: u64,
    #[serde(default = "now_iso")]
    pub created_at: String,
}

fn new_id() -> String {
    format!("proj-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

fn local() -> String {
    "local".into()
}

impl Project {
    pub fn new(name: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            id: new_id(),
            name: name.into(),
            source: local(),
            path: path.into(),
            command: None,
            cwd: None,
            repo: None,
            branch: None,
            commit: None,
            venv: None,
            deps_failed: Vec::new(),
            entrypoints: Vec::new(),
            file_count: 0,
            created_at: now_iso(),
        }
    }

    /// The API view the dashboard consumes.
    pub fn info(&self) -> ProjectInfo {
        ProjectInfo {
            project_id: self.id.clone(),
            name: self.name.clone(),
            path: self.path.clone(),
            file_count: self.file_count,
            entrypoints: self.entrypoints.clone(),
            suggested_command: self.command.clone(),
            suggested_cwd: self.cwd.clone(),
            deps_failed: self.deps_failed.clone(),
            source: self.source.clone(),
            repo: self.repo.clone(),
            branch: self.branch.clone(),
            commit: self.commit.clone(),
            venv: self.venv.clone(),
            created_at: Some(self.created_at.clone()),
        }
    }
}

/// `~/.morph`, or `MORPH_HOME`.
pub fn morph_home() -> PathBuf {
    if let Ok(h) = std::env::var("MORPH_HOME") {
        return PathBuf::from(h);
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".morph")
}

pub struct Registry {
    dir: PathBuf,
}

impl Registry {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// `~/.morph/projects`.
    pub fn default_location() -> Self {
        Self::new(morph_home().join("projects"))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn save(&self, p: &Project) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{}.json", p.id));
        let mut text = serde_json::to_string_pretty(p).map_err(std::io::Error::other)?;
        text.push('\n');
        std::fs::write(&path, text)?;
        Ok(path)
    }

    /// Newest first; unreadable files are skipped.
    pub fn list(&self) -> Vec<Project> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out: Vec<Project> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .filter_map(|p| std::fs::read_to_string(p).ok())
            .filter_map(|t| serde_json::from_str(&t).ok())
            .collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        out
    }

    /// By id, or else by name.
    pub fn load(&self, id_or_name: &str) -> Option<Project> {
        if !id_or_name.contains(['/', '\\']) && id_or_name != ".." {
            let direct = self.dir.join(format!("{id_or_name}.json"));
            if let Ok(t) = std::fs::read_to_string(direct) {
                if let Ok(p) = serde_json::from_str(&t) {
                    return Some(p);
                }
            }
        }
        self.list().into_iter().find(|p| p.name == id_or_name)
    }

    pub fn delete(&self, id_or_name: &str) -> bool {
        match self.load(id_or_name) {
            Some(p) => std::fs::remove_file(self.dir.join(format!("{}.json", p.id))).is_ok(),
            None => false,
        }
    }
}
