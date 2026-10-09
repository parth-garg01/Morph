//! Make a connected project runnable: a per-project virtualenv with its
//! declared Python dependencies, or `npm ci` for a Node project.
//!
//! Best effort: a step that keeps failing is recorded and the rest continue,
//! because a partly installed project can still be useful. A failure that
//! looks like a network hiccup is retried, since a slow or lossy network is
//! exactly what makes installs fail.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Progress lines go to a callback, so the CLI can print them and the API can drop them.
pub type Logger<'a> = &'a mut dyn FnMut(&str);

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EnvResult {
    /// The environment that was built, if any.
    pub venv: Option<PathBuf>,
    pub ok: bool,
    /// Human-readable labels of the steps that failed.
    pub failed: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct EnvError(pub String);

const TRANSIENT: [&str; 14] = [
    "timed out",
    "timeout",
    "connection",
    "temporary failure",
    "network",
    "reset by peer",
    "could not resolve",
    "ssl",
    "handshake",
    "503",
    "502",
    "429",
    "failed to fetch",
    "read error",
];

pub fn venv_python(venv: &Path) -> PathBuf {
    if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        venv.join("bin").join("python")
    }
}

fn venv_bin(venv: &Path) -> PathBuf {
    venv.join(if cfg!(windows) { "Scripts" } else { "bin" })
}

/// How a detected command names the Python interpreter: the first of the
/// usual launchers on PATH. A python.org install on Windows often has only
/// the `py` launcher there, and no Windows installer ships `python3.exe`.
pub fn python_command() -> &'static str {
    static FOUND: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FOUND.get_or_init(|| {
        let (order, fallback): (&[(&str, &str)], &str) = if cfg!(windows) {
            (
                &[("py", "py -3"), ("python", "python"), ("python3", "python3")],
                "python",
            )
        } else {
            (&[("python3", "python3"), ("python", "python")], "python3")
        };
        order
            .iter()
            .find(|(launcher, _)| which(launcher).is_some())
            .map_or(fallback, |(_, command)| command)
    })
}

/// The arguments after a `py` launcher, without its `-3` or `-3.12` switch.
fn after_py_switch(rest: &str) -> &str {
    match rest.split_once(' ') {
        Some((switch, tail)) if switch.starts_with("-3") => tail.trim_start(),
        None if rest.starts_with("-3") => "",
        _ => rest,
    }
}

fn which(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) {
        &["", ".exe", ".cmd"]
    } else {
        &[""]
    };
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths).find_map(|d| {
            exts.iter()
                .map(|e| d.join(format!("{name}{e}")))
                .find(|p| p.is_file())
        })
    })
}

/// Run one install step; `true` on success. Retries look-like-network failures.
fn step(argv: &[String], cwd: &Path, log: &mut dyn FnMut(&str), retries: u32) -> bool {
    let mut last = String::new();
    for attempt in 0..=retries {
        if attempt > 0 {
            log(&format!(
                "  retry {attempt}/{retries} (looked like a network error)…"
            ));
            std::thread::sleep(Duration::from_secs(2 * u64::from(attempt)));
        }
        log(&format!("$ {}", argv.join(" ")));
        let out = Command::new(&argv[0])
            .args(&argv[1..])
            .current_dir(cwd)
            .env("UV_HTTP_TIMEOUT", "120")
            .env("PIP_DEFAULT_TIMEOUT", "120")
            .output();
        let out = match out {
            Ok(o) => o,
            Err(e) => {
                last = e.to_string();
                log(&format!("  ! {last}"));
                continue;
            }
        };
        let stdout = String::from_utf8_lossy(&out.stdout);
        if !stdout.trim().is_empty() {
            log(tail(stdout.trim(), 1500));
        }
        if out.status.success() {
            return true;
        }
        last = String::from_utf8_lossy(if out.stderr.is_empty() {
            &out.stdout
        } else {
            &out.stderr
        })
        .trim()
        .to_string();
        log(&format!("  ! {}", tail(&last, 1500)));
        let low = last.to_lowercase();
        if !TRANSIENT.iter().any(|w| low.contains(w)) {
            break;
        }
    }
    let _ = last;
    false
}

fn tail(s: &str, n: usize) -> &str {
    let start = s
        .char_indices()
        .rev()
        .nth(n.saturating_sub(1))
        .map_or(0, |(i, _)| i);
    &s[start..]
}

fn pyproject_has_metadata(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("pyproject.toml"))
        .is_ok_and(|t| t.contains("[project]") || t.contains("[build-system]") || t.contains("[tool.poetry]"))
}

fn test_extras(dir: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(dir.join("pyproject.toml")) else {
        return Vec::new();
    };
    let Ok(doc) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let optional = doc
        .get("project")
        .and_then(|p| p.get("optional-dependencies"))
        .and_then(|o| o.as_table());
    ["test", "tests", "dev", "testing"]
        .iter()
        .filter(|n| optional.is_some_and(|o| o.contains_key(**n)))
        .map(|n| n.to_string())
        .collect()
}

fn extra_requirement_files(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = [
        "requirements-dev.txt",
        "requirements-test.txt",
        "requirements_dev.txt",
        "dev-requirements.txt",
        "test-requirements.txt",
    ]
    .iter()
    .map(|n| dir.join(n))
    .filter(|p| p.is_file())
    .collect();
    if let Ok(entries) = std::fs::read_dir(dir.join("requirements")) {
        let mut more: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "txt"))
            .collect();
        more.sort();
        found.extend(more);
    }
    found
}

/// Create `venv_dir` and install `project_dir`'s dependencies into it.
pub fn prepare(
    project_dir: &Path,
    venv_dir: &Path,
    command: Option<&str>,
    log: &mut dyn FnMut(&str),
) -> Result<EnvResult, EnvError> {
    let wants_pytest =
        command.is_some_and(|c| format!(" {c}").contains(" pytest") || c.trim().starts_with("pytest"));
    let python_project = ["requirements.txt", "pyproject.toml", "setup.py"]
        .iter()
        .any(|f| project_dir.join(f).is_file());
    let s = |x: &Path| x.display().to_string();

    if python_project || wants_pytest {
        let uv = which("uv");
        let created = match &uv {
            Some(uv) => step(&[s(uv), "venv".into(), s(venv_dir)], project_dir, log, 0),
            None => {
                let py = which("python3")
                    .or_else(|| which("python"))
                    .ok_or_else(|| EnvError("no python3 on PATH".into()))?;
                step(
                    &[s(&py), "-m".into(), "venv".into(), s(venv_dir)],
                    project_dir,
                    log,
                    0,
                )
            }
        };
        if !created {
            return Err(EnvError("could not create the virtualenv".into()));
        }
        let py = s(&venv_python(venv_dir));
        let venv_pip = vec![py.clone(), "-m".into(), "pip".into(), "install".into()];
        let uv_pip = uv.as_ref().map(|u| {
            vec![
                s(u),
                "pip".into(),
                "install".into(),
                "--python".into(),
                py.clone(),
            ]
        });
        let mut failed = Vec::new();
        let mut install = |label: &str, args: Vec<String>, log: &mut dyn FnMut(&str)| {
            let primary = [uv_pip.clone().unwrap_or_else(|| venv_pip.clone()), args.clone()].concat();
            if step(&primary, project_dir, log, 2) {
                return;
            }
            if uv_pip.is_some() {
                log("  falling back to the venv's own pip…");
                if step(&[venv_pip.clone(), args].concat(), project_dir, log, 1) {
                    return;
                }
            }
            failed.push(label.to_string());
        };
        if project_dir.join("requirements.txt").is_file() {
            install(
                "requirements.txt",
                vec!["-r".into(), s(&project_dir.join("requirements.txt"))],
                log,
            );
        }
        for f in extra_requirement_files(project_dir) {
            let label = f
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            install(&label, vec!["-r".into(), s(&f)], log);
        }
        if pyproject_has_metadata(project_dir) || project_dir.join("setup.py").is_file() {
            let extras = if wants_pytest {
                test_extras(project_dir)
            } else {
                Vec::new()
            };
            let spec = if extras.is_empty() {
                ".".to_string()
            } else {
                format!(".[{}]", extras.join(","))
            };
            install(&format!("pip install -e {spec}"), vec!["-e".into(), spec], log);
        }
        if wants_pytest {
            install("pytest", vec!["pytest".into()], log);
        }
        if !failed.is_empty() {
            log(&format!(
                "  [!] some dependencies did not install: {}",
                failed.join(", ")
            ));
        }
        return Ok(EnvResult {
            venv: Some(venv_dir.to_path_buf()),
            ok: failed.is_empty(),
            failed,
        });
    }

    if project_dir.join("package.json").is_file() {
        if let Some(npm) = which("npm") {
            let verb = if project_dir.join("package-lock.json").is_file() {
                "ci"
            } else {
                "install"
            };
            let ok = step(&[s(&npm), verb.into()], project_dir, log, 2);
            return Ok(EnvResult {
                venv: None,
                ok,
                failed: if ok { vec![] } else { vec!["npm install".into()] },
            });
        }
        return Ok(EnvResult {
            venv: None,
            ok: true,
            failed: vec![],
        });
    }
    log("no requirements.txt / pyproject.toml / package.json -- nothing to install");
    Ok(EnvResult {
        venv: None,
        ok: true,
        failed: vec![],
    })
}

/// Point a leading `python`/`python3`/`py -3`/`pytest`, or a console script
/// the install created, at the environment.
pub fn command_in_env(command: &str, venv: Option<&Path>) -> String {
    let Some(venv) = venv else {
        return command.to_string();
    };
    let py = venv_python(venv);
    if !py.exists() {
        return command.to_string();
    }
    let (head, rest) = command
        .split_once(' ')
        .map_or((command, None), |(h, r)| (h, Some(r)));
    let rest = if head == "py" {
        rest.map(after_py_switch).filter(|r| !r.is_empty())
    } else {
        rest
    };
    let sep_rest = rest.map(|r| format!(" {r}")).unwrap_or_default();
    if head == "py" || head == "python" || head == "python3" || head.starts_with("python3.") {
        return format!("\"{}\"{sep_rest}", py.display());
    }
    if head == "pytest" {
        return format!("\"{}\" -m pytest{sep_rest}", py.display());
    }
    let bin = venv_bin(venv);
    for candidate in [bin.join(head), bin.join(format!("{head}.exe"))] {
        if candidate.exists() {
            return format!("\"{}\"{sep_rest}", candidate.display());
        }
    }
    command.to_string()
}
