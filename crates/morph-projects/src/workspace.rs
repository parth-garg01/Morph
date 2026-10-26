//! What a project has learned, kept on disk (`~/.morph/workspaces/<project>/`).
//!
//! Every profile imported into a project and every result produced for it
//! (a run, an experiment, a threshold search, a minimal set, an analysis) is
//! one JSON file under `items/`, so the workspace survives a restart of
//! `morph serve`. The store is deliberately dumb: it keeps what it is given
//! and never reinterprets it.

use std::path::{Path, PathBuf};

use morph_types::now_iso;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::registry::morph_home;

/// What an item holds. The dashboard picks a viewer by this.
pub const ITEM_KINDS: [&str; 7] = [
    "profile",
    "run",
    "experiment",
    "threshold",
    "minimize",
    "analysis",
    "regression",
];

/// One saved thing, with its body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub name: String,
    /// One line for the project tree.
    #[serde(default)]
    pub summary: String,
    #[serde(default = "now_iso")]
    pub created_at: String,
    /// Items this one was made from, such as the profile an analysis used.
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub data: Value,
}

/// An item without its body: what a listing returns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemMeta {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub summary: String,
    pub created_at: String,
    pub sources: Vec<String>,
}

impl Item {
    pub fn new(kind: &str, name: impl Into<String>, data: Value) -> Self {
        Self {
            id: new_item_id(kind),
            kind: kind.into(),
            name: name.into(),
            summary: String::new(),
            created_at: now_iso(),
            sources: Vec::new(),
            data,
        }
    }

    pub fn summary(mut self, s: impl Into<String>) -> Self {
        self.summary = s.into();
        self
    }

    pub fn sources(mut self, s: Vec<String>) -> Self {
        self.sources = s;
        self
    }

    pub fn meta(&self) -> ItemMeta {
        ItemMeta {
            id: self.id.clone(),
            kind: self.kind.clone(),
            name: self.name.clone(),
            summary: self.summary.clone(),
            created_at: self.created_at.clone(),
            sources: self.sources.clone(),
        }
    }
}

/// `<kind>-<8 hex>`, or `item-` for a kind the store does not know.
pub fn new_item_id(kind: &str) -> String {
    let prefix = match kind {
        "profile" => "prof",
        "run" => "run",
        "experiment" => "exp",
        "threshold" => "thr",
        "minimize" => "min",
        "analysis" => "ana",
        "regression" => "reg",
        _ => "item",
    };
    format!("{prefix}-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

/// Letters, digits, `.`, `_`, `-`; never a path.
fn safe(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id != "."
        && id != ".."
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("invalid id '{0}'")]
    InvalidId(String),
    #[error("unknown item kind '{0}'")]
    UnknownKind(String),
    #[error("item '{0}' not found")]
    NotFound(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// The items of one project.
pub struct ProjectStore {
    dir: PathBuf,
}

impl ProjectStore {
    /// `~/.morph/workspaces/<project_id>`.
    pub fn for_project(project_id: &str) -> Result<Self, StoreError> {
        Self::under(&morph_home().join("workspaces"), project_id)
    }

    /// `<root>/<project_id>`, for tests and a moved home.
    pub fn under(root: &Path, project_id: &str) -> Result<Self, StoreError> {
        if !safe(project_id) {
            return Err(StoreError::InvalidId(project_id.into()));
        }
        Ok(Self {
            dir: root.join(project_id),
        })
    }

    fn items_dir(&self) -> PathBuf {
        self.dir.join("items")
    }

    fn path_of(&self, id: &str) -> Result<PathBuf, StoreError> {
        if !safe(id) {
            return Err(StoreError::InvalidId(id.into()));
        }
        Ok(self.items_dir().join(format!("{id}.json")))
    }

    /// Write (or replace) an item. The file is written whole, then renamed,
    /// so a crash never leaves half an item behind.
    pub fn save(&self, item: &Item) -> Result<PathBuf, StoreError> {
        if !ITEM_KINDS.contains(&item.kind.as_str()) {
            return Err(StoreError::UnknownKind(item.kind.clone()));
        }
        let path = self.path_of(&item.id)?;
        std::fs::create_dir_all(self.items_dir())?;
        let mut text = serde_json::to_string_pretty(item).map_err(std::io::Error::other)?;
        text.push('\n');
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
        Ok(path)
    }

    pub fn load(&self, id: &str) -> Result<Item, StoreError> {
        let path = self.path_of(id)?;
        let text = std::fs::read_to_string(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => StoreError::NotFound(id.into()),
            _ => StoreError::Io(e),
        })?;
        serde_json::from_str(&text).map_err(|e| StoreError::Io(std::io::Error::other(e)))
    }

    /// Newest first; unreadable files are skipped.
    pub fn list(&self) -> Vec<ItemMeta> {
        let Ok(entries) = std::fs::read_dir(self.items_dir()) else {
            return Vec::new();
        };
        let mut out: Vec<ItemMeta> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .filter_map(|p| std::fs::read_to_string(p).ok())
            .filter_map(|t| serde_json::from_str::<Item>(&t).ok())
            .map(|i| i.meta())
            .collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        out
    }

    pub fn delete(&self, id: &str) -> Result<(), StoreError> {
        let path = self.path_of(id)?;
        std::fs::remove_file(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => StoreError::NotFound(id.into()),
            _ => StoreError::Io(e),
        })
    }

    /// Forget the whole workspace (when its project is removed).
    pub fn remove_all(&self) -> std::io::Result<()> {
        match std::fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store() -> (tempfile::TempDir, ProjectStore) {
        let dir = tempfile::tempdir().unwrap();
        let s = ProjectStore::under(dir.path(), "proj-1").unwrap();
        (dir, s)
    }

    #[test]
    fn saves_lists_loads_and_deletes() {
        let (_d, s) = store();
        assert!(s.list().is_empty());
        let mut a = Item::new("profile", "customer", json!({"os": {}})).summary("Windows");
        a.created_at = "2026-01-01T00:00:00+00:00".into();
        let mut b = Item::new("experiment", "isolation", json!({"classification": "no_effect"}));
        b.created_at = "2026-01-02T00:00:00+00:00".into();
        s.save(&a).unwrap();
        s.save(&b).unwrap();
        let listed = s.list();
        assert_eq!(
            listed.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            [b.id.as_str(), a.id.as_str()]
        );
        assert_eq!(s.load(&a.id).unwrap(), a);
        s.delete(&a.id).unwrap();
        assert!(matches!(s.load(&a.id), Err(StoreError::NotFound(_))));
        assert!(matches!(s.delete(&a.id), Err(StoreError::NotFound(_))));
    }

    #[test]
    fn refuses_paths_and_unknown_kinds() {
        let (_d, s) = store();
        assert!(matches!(s.load("../x"), Err(StoreError::InvalidId(_))));
        assert!(ProjectStore::under(Path::new("/tmp"), "a/b").is_err());
        assert!(matches!(
            s.save(&Item::new("binary", "x", Value::Null)),
            Err(StoreError::UnknownKind(_))
        ));
    }

    #[test]
    fn ids_carry_their_kind() {
        assert!(new_item_id("experiment").starts_with("exp-"));
        assert!(new_item_id("analysis").starts_with("ana-"));
        assert!(safe(&new_item_id("threshold")));
    }

    #[test]
    fn remove_all_is_idempotent() {
        let (_d, s) = store();
        s.save(&Item::new("run", "r", Value::Null)).unwrap();
        s.remove_all().unwrap();
        s.remove_all().unwrap();
        assert!(s.list().is_empty());
    }
}
