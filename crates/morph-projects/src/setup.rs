//! Connect a project: find it (local path or GitHub), work out how to run
//! it, optionally prepare its environment, and remember it.

use std::path::{Path, PathBuf};

use crate::env::{command_in_env, prepare};
use crate::github;
use crate::registry::{morph_home, Project, Registry};

pub const SKIP_DIRS: [&str; 7] = [
    ".git",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    "dist",
    "build",
];
pub const ENTRYPOINT_NAMES: [&str; 7] = [
    "__main__.py",
    "main.py",
    "app.py",
    "run.py",
    "manage.py",
    "index.js",
    "server.js",
];
/// The interpreter a detected command names. The Windows installers ship
/// `python.exe` and no `python3.exe`.
const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };

/// Files under `dir`, skipping VCS, dependency and build directories.
pub fn count_files(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !SKIP_DIRS.contains(&name.to_string_lossy().as_ref()) {
                    stack.push(e.path());
                }
            } else if ft.is_file() {
                total += 1;
            }
        }
    }
    total
}

fn pyproject_scripts(dir: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(dir.join("pyproject.toml")) else {
        return Vec::new();
    };
    let Ok(doc) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    doc.get("project")
        .and_then(|p| p.get("scripts"))
        .and_then(|s| s.as_table())
        .map(|t| t.keys().cloned().collect())
        .unwrap_or_default()
}

fn pytest_target(dir: &Path) -> String {
    let target = ["tests", "test"]
        .into_iter()
        .find(|n| dir.join(n).is_dir())
        .unwrap_or(".");
    format!("{PYTHON} -m pytest -q -x -p no:cacheprovider -o addopts= {target}")
}

/// `(command, cwd)` for a project: a detection, never a guess. Prefers
/// running the app over its whole test suite; `(None, None)` when nothing is
/// recognised, so the caller asks.
pub fn detect_command(dir: &Path) -> (Option<String>, Option<String>) {
    let cwd = Some(dir.display().to_string());
    let some = |c: String| (Some(c), cwd.clone());
    if let Some(script) = pyproject_scripts(dir).into_iter().next() {
        return some(format!("{script} --help"));
    }
    if dir.join("__main__.py").is_file() {
        return some(format!("{PYTHON} __main__.py"));
    }
    for name in ["main.py", "app.py", "run.py", "server.py", "cli.py"] {
        if dir.join(name).is_file() {
            return some(format!("{PYTHON} {name}"));
        }
    }
    if dir.join("manage.py").is_file() {
        return some(format!("{PYTHON} manage.py check"));
    }
    if let Ok(text) = std::fs::read_to_string(dir.join("package.json")) {
        let scripts = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.get("scripts").cloned());
        if scripts.as_ref().and_then(|s| s.get("start")).is_some() {
            return some("npm start".into());
        }
        if scripts.as_ref().and_then(|s| s.get("test")).is_some() {
            return some("npm test".into());
        }
    }
    // Compiled toolchains: their test runners are the natural target.
    if dir.join("Cargo.toml").is_file() {
        return some("cargo test --quiet".into());
    }
    if dir.join("go.mod").is_file() {
        return some("go test ./...".into());
    }
    if dir.join("pom.xml").is_file() {
        return some("mvn -q test".into());
    }
    if dir.join("build.gradle").is_file() || dir.join("build.gradle.kts").is_file() {
        let gradle = if dir.join("gradlew").is_file() {
            "./gradlew"
        } else {
            "gradle"
        };
        return some(format!("{gradle} test"));
    }
    let top_py: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|es| {
            es.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "py"))
                .collect()
        })
        .unwrap_or_default();
    if top_py.len() == 1 {
        let name = top_py[0]
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        return some(format!("{PYTHON} {name}"));
    }
    if dir.join("pytest.ini").is_file() || dir.join("tests").is_dir() || dir.join("test").is_dir() {
        return some(pytest_target(dir));
    }
    (None, None)
}

/// A GitHub repo rather than a local directory.
pub fn looks_like_repo(source: &str) -> bool {
    let s = source.trim();
    if expand_home(s).exists() {
        return false;
    }
    s.starts_with("http://")
        || s.starts_with("https://")
        || s.starts_with("git@")
        || (s.contains('/') && !s.contains(' ') && !s.starts_with(['.', '/', '~']))
}

fn expand_home(s: &str) -> PathBuf {
    match s.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(s),
    }
}

/// Entrypoint files present at the project root.
pub fn entrypoints(dir: &Path) -> Vec<String> {
    ENTRYPOINT_NAMES
        .iter()
        .filter(|n| dir.join(n).is_file())
        .map(|n| n.to_string())
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error(transparent)]
    GitHub(#[from] github::GitHubError),
    #[error("'{0}' is not a directory")]
    NotADirectory(String),
    #[error(transparent)]
    Env(#[from] crate::env::EnvError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Default)]
pub struct ConnectOptions<'a> {
    pub token: Option<&'a str>,
    pub branch: Option<&'a str>,
    pub install: bool,
    pub name: Option<&'a str>,
}

/// Add `source` (a local path or a GitHub repo) as a runnable project.
pub fn connect(
    source: &str,
    opts: ConnectOptions<'_>,
    registry: &Registry,
    log: &mut dyn FnMut(&str),
) -> Result<Project, ConnectError> {
    let (path, src, repo, commit, ident) = if looks_like_repo(source) {
        let (owner, name) = github::normalize_repo(source)?;
        let dest = morph_home().join("checkouts").join(format!("{owner}-{name}"));
        if dest.exists() {
            let _ = std::fs::remove_dir_all(&dest);
        }
        std::fs::create_dir_all(&dest)?;
        let (path, sha) = github::clone(source, &dest, opts.token, opts.branch)?;
        (path, "github", Some(format!("{owner}/{name}")), Some(sha), name)
    } else {
        let p = expand_home(source);
        let p = std::fs::canonicalize(&p).map_err(|_| ConnectError::NotADirectory(source.into()))?;
        if !p.is_dir() {
            return Err(ConnectError::NotADirectory(source.into()));
        }
        let ident = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "project".into());
        (p, "local", None, None, ident)
    };
    let (mut command, cwd) = detect_command(&path);
    let mut venv = None;
    let mut deps_failed = Vec::new();
    if opts.install {
        log(&format!("preparing environment for {ident}…"));
        let result = prepare(
            &path,
            &morph_home().join("venvs").join(&ident),
            command.as_deref(),
            log,
        )?;
        deps_failed = result.failed;
        if let Some(v) = result.venv {
            command = command.map(|c| command_in_env(&c, Some(&v)));
            venv = Some(v.display().to_string());
        }
    }
    let mut project = Project::new(opts.name.unwrap_or(&ident), path.display().to_string());
    project.source = src.into();
    project.command = command;
    project.cwd = cwd;
    project.repo = repo;
    project.branch = opts.branch.map(String::from);
    project.commit = commit;
    project.venv = venv;
    project.deps_failed = deps_failed;
    project.entrypoints = entrypoints(&path);
    project.file_count = count_files(&path);
    registry.save(&project)?;
    Ok(project)
}

/// The command with any environment path put back to the bare interpreter (or
/// re-detected), so a fresh install can rewrite it cleanly.
pub fn bare_command(project: &Project) -> Option<String> {
    let cmd = project.command.clone()?;
    match &project.venv {
        Some(v) if cmd.contains(v.as_str()) => {
            let (head, rest) = cmd
                .split_once(' ')
                .map_or((cmd.as_str(), None), |(h, r)| (h, Some(r)));
            if head.contains("/python") || head.contains("\\python") {
                Some(format!(
                    "{PYTHON}{}",
                    rest.map(|r| format!(" {r}")).unwrap_or_default()
                ))
            } else {
                detect_command(Path::new(&project.path)).0
            }
        }
        _ => Some(cmd),
    }
}

/// Re-run the dependency install for a connected project (no re-clone).
pub fn reinstall(
    project: &Project,
    registry: &Registry,
    log: &mut dyn FnMut(&str),
) -> Result<Project, ConnectError> {
    let bare = bare_command(project);
    let result = prepare(
        Path::new(&project.path),
        &morph_home().join("venvs").join(&project.name),
        bare.as_deref(),
        log,
    )?;
    let mut updated = project.clone();
    updated.deps_failed = result.failed;
    if let Some(v) = result.venv {
        if let Some(b) = &bare {
            updated.command = Some(command_in_env(b, Some(&v)));
        }
        updated.venv = Some(v.display().to_string());
    }
    registry.save(&updated)?;
    Ok(updated)
}
