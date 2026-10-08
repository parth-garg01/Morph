//! `morph.yaml` (committed, nothing secret) and `.env` (gitignored: tokens,
//! hosts, keys). Both are found by walking up from the working directory,
//! stopping at a git root or the home directory, so a stray `~/morph.yaml`
//! cannot configure every project below it.

use std::path::{Path, PathBuf};

use morph_types::MorphConfig;

pub const CONFIG_FILENAMES: [&str; 2] = ["morph.yaml", "morph.yml"];

fn walk_up(start: &Path, mut found: impl FnMut(&Path) -> Option<PathBuf>) -> Option<PathBuf> {
    let home = dirs::home_dir().and_then(|h| h.canonicalize().ok());
    let mut current = start.canonicalize().unwrap_or_else(|_| start.to_path_buf());
    loop {
        if let Some(p) = found(&current) {
            return Some(p);
        }
        if current.join(".git").exists() || Some(&current) == home.as_ref() || !current.pop() {
            return None;
        }
    }
}

/// The nearest `morph.yaml` (or `.yml`).
pub fn find_config_path(start: Option<&Path>) -> Option<PathBuf> {
    let start = start
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    walk_up(&start, |dir| {
        CONFIG_FILENAMES.iter().map(|n| dir.join(n)).find(|p| p.is_file())
    })
}

/// The parsed config, or the defaults. A malformed file is reported in
/// `warning` instead of silently becoming the defaults.
pub struct Loaded {
    pub config: MorphConfig,
    pub path: Option<PathBuf>,
    pub warning: Option<String>,
}

pub fn load_config(path_or_dir: Option<&Path>) -> Loaded {
    let file = match path_or_dir {
        Some(p) if p.is_file() => Some(p.to_path_buf()),
        Some(p) if p.is_dir() => find_config_path(Some(p)),
        Some(_) => None,
        None => find_config_path(None),
    };
    let Some(file) = file else {
        return Loaded {
            config: MorphConfig::default(),
            path: None,
            warning: None,
        };
    };
    match std::fs::read_to_string(&file)
        .map_err(|e| e.to_string())
        .and_then(|t| parse_config(&t))
    {
        Ok(config) => Loaded {
            config,
            path: Some(file),
            warning: None,
        },
        Err(e) => Loaded {
            config: MorphConfig::default(),
            warning: Some(format!("ignoring malformed {}: {e}", file.display())),
            path: Some(file),
        },
    }
}

pub fn parse_config(text: &str) -> Result<MorphConfig, String> {
    if text.trim().is_empty() {
        return Ok(MorphConfig::default());
    }
    serde_yaml::from_str(text).map_err(|e| e.to_string())
}

pub fn save_config(config: &MorphConfig, path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(
        path,
        serde_yaml::to_string(config).map_err(std::io::Error::other)?,
    )
}

/// The nearest `.env`, or `MORPH_ENV_FILE`.
pub fn find_env_file(start: Option<&Path>) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("MORPH_ENV_FILE") {
        let p = PathBuf::from(explicit);
        return p.is_file().then_some(p);
    }
    let start = start
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    walk_up(&start, |dir| Some(dir.join(".env")).filter(|p| p.is_file()))
}

/// `KEY=VALUE` pairs from a dotenv file: `#` comments, an optional `export`,
/// single or double quotes.
pub fn parse_env_file(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let line = line.strip_prefix("export ").unwrap_or(line);
            let (k, v) = line.split_once('=')?;
            let k = k.trim();
            if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return None;
            }
            let v = v.trim();
            let v = if (v.starts_with('"') && v.ends_with('"') && v.len() >= 2)
                || (v.starts_with('\'') && v.ends_with('\'') && v.len() >= 2)
            {
                v[1..v.len() - 1].to_string()
            } else {
                v.split(" #").next().unwrap_or(v).trim().to_string()
            };
            Some((k.to_string(), v))
        })
        .collect()
}

/// Load the nearest `.env` into the process environment. Values already set
/// win, as a container or CI runner expects. Call once at startup, before
/// any thread starts.
pub fn load_env_file(start: Option<&Path>) -> Option<PathBuf> {
    let path = find_env_file(start)?;
    let text = std::fs::read_to_string(&path).ok()?;
    for (k, v) in parse_env_file(&text) {
        if std::env::var_os(&k).is_none() {
            std::env::set_var(k, v);
        }
    }
    Some(path)
}
