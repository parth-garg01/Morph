//! A worker reached over SSH. It runs the same `morph run` against the same
//! profile, so there is no second execution engine to keep in step.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use morph_types::{CloudConfig, EnvironmentProfile, RunResult};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct WorkerUnavailable(pub String);

/// Scrub anything token-shaped from text bound for a log or an error.
pub fn redact(text: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|://[^/\s:]+:[^@\s]+@|AUTHORIZATION:\s*\S+\s+\S+)")
            .expect("valid")
    })
    .replace_all(text, "***")
    .into_owned()
}

pub fn network_disabled() -> bool {
    std::env::var("MORPH_NO_NETWORK")
        .is_ok_and(|v| matches!(v.trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

/// POSIX shell quoting, like Python's `shlex.quote`.
pub fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\"'\"'"))
    }
}

/// Quote a remote path but let a leading `~` still expand (`cd '~/x'` fails).
pub fn remote_path(path: &str) -> String {
    if path == "~" {
        return "\"$HOME\"".into();
    }
    match path.strip_prefix("~/") {
        Some("") => "\"$HOME\"".into(),
        Some(rest) => format!("\"$HOME\"/{}", sh_quote(rest)),
        None => sh_quote(path),
    }
}

/// What a probe found on the far end.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct WorkerInfo {
    pub reachable: bool,
    pub morph_version: String,
    pub morph_installed: bool,
    pub can_shape_network: bool,
    pub detail: String,
}

impl WorkerInfo {
    pub fn usable(&self) -> bool {
        self.reachable && self.morph_installed
    }
}

fn env_first(names: &[&str]) -> Option<String> {
    names.iter().find_map(|n| {
        std::env::var(n)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    })
}

/// Fill the config from the environment, so credentials need not be
/// committed. `MORPH_CLOUD_*` is canonical; `MORPH_WORKER_*` are aliases.
pub fn resolve_config(config: Option<&CloudConfig>) -> CloudConfig {
    let mut cfg = config.cloned().unwrap_or_default();
    if let Some(h) = env_first(&["MORPH_CLOUD_HOST", "MORPH_WORKER_HOST"]) {
        cfg.host = Some(h);
        cfg.enabled = true;
    }
    if let Some(u) = env_first(&["MORPH_CLOUD_USER", "MORPH_WORKER_USER"]) {
        cfg.user = Some(u);
    }
    if let Some(k) = env_first(&["MORPH_CLOUD_SSH_KEY", "MORPH_WORKER_SSH_KEY"]) {
        cfg.ssh_key = Some(k);
    }
    cfg
}

pub struct RemoteWorker {
    pub config: CloudConfig,
}

impl RemoteWorker {
    pub fn new(config: Option<&CloudConfig>) -> Self {
        Self {
            config: resolve_config(config),
        }
    }

    pub fn configured(&self) -> bool {
        self.config.host.as_deref().is_some_and(|h| !h.is_empty())
    }

    pub fn target(&self) -> Result<String, WorkerUnavailable> {
        let host = self
            .config
            .host
            .clone()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| {
                WorkerUnavailable("No worker host. Set cloud.host in morph.yaml or MORPH_CLOUD_HOST.".into())
            })?;
        Ok(match &self.config.user {
            Some(u) if !u.is_empty() => format!("{u}@{host}"),
            _ => host,
        })
    }

    /// The full ssh argv for `remote_command`, without connecting.
    pub fn ssh_argv(&self, remote_command: &str) -> Result<Vec<String>, WorkerUnavailable> {
        let mut argv: Vec<String> = vec![
            "ssh".into(),
            "-o".into(),
            "BatchMode=yes".into(),
            "-o".into(),
            format!("ConnectTimeout={}", self.config.connect_timeout as u64),
            "-o".into(),
            "StrictHostKeyChecking=accept-new".into(),
        ];
        if let Some(key) = self.config.ssh_key.as_deref().filter(|k| !k.is_empty()) {
            let key = key.strip_prefix("~/").map_or(key.to_string(), |rest| {
                std::env::var("HOME")
                    .map(|h| format!("{h}/{rest}"))
                    .unwrap_or_else(|_| key.to_string())
            });
            argv.extend(["-i".into(), key]);
        }
        argv.push(self.target()?);
        argv.push(remote_command.into());
        Ok(argv)
    }

    fn ssh(
        &self,
        remote_command: &str,
        stdin: Option<&str>,
        timeout: Duration,
    ) -> Result<(i32, String, String), WorkerUnavailable> {
        if network_disabled() {
            return Err(WorkerUnavailable(format!(
                "MORPH_NO_NETWORK is set: refusing to open an SSH connection to {}",
                self.target()?
            )));
        }
        let argv = self.ssh_argv(remote_command)?;
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    WorkerUnavailable("ssh is not installed on this machine".into())
                } else {
                    WorkerUnavailable(e.to_string())
                }
            })?;
        if let Some(mut s) = child.stdin.take() {
            let _ = s.write_all(stdin.unwrap_or_default().as_bytes());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let pid = child.id();
        std::thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        match rx.recv_timeout(timeout) {
            Ok(Ok(out)) => Ok((
                out.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            )),
            Ok(Err(e)) => Err(WorkerUnavailable(e.to_string())),
            Err(_) => {
                // The child is owned by the waiting thread; end it by pid.
                if cfg!(windows) {
                    let _ = Command::new("taskkill")
                        .args(["/PID", &pid.to_string(), "/T", "/F"])
                        .status();
                } else {
                    let _ = Command::new("kill").arg(pid.to_string()).status();
                }
                Err(WorkerUnavailable(format!(
                    "worker did not answer within {}s",
                    timeout.as_secs()
                )))
            }
        }
    }

    /// The probe shell: the morph binary's version, then whether `sudo tc` works.
    pub fn probe_command(&self) -> String {
        format!(
            "{} version --json 2>/dev/null; (sudo -n /sbin/tc qdisc show dev lo >/dev/null 2>&1 && echo TC_OK || echo TC_NO)",
            remote_path(&self.config.binary)
        )
    }

    /// Confirm the worker can do the job before a run depends on it: it
    /// answers, Morph is installed, and it can shape the network.
    pub fn check(&self) -> WorkerInfo {
        if !self.configured() {
            return WorkerInfo {
                detail: "no host configured".into(),
                ..Default::default()
            };
        }
        let timeout = Duration::from_secs_f64(self.config.connect_timeout + 15.0);
        let (code, stdout, stderr) = match self.ssh(&self.probe_command(), None, timeout) {
            Ok(r) => r,
            Err(e) => {
                return WorkerInfo {
                    detail: redact(&e.0).chars().take(200).collect(),
                    ..Default::default()
                }
            }
        };
        if code != 0 && stdout.trim().is_empty() {
            let last = stderr
                .trim()
                .lines()
                .last()
                .map(redact)
                .unwrap_or_else(|| "ssh failed".into());
            return WorkerInfo {
                detail: last.chars().take(200).collect(),
                ..Default::default()
            };
        }
        let mut info = WorkerInfo {
            reachable: true,
            can_shape_network: stdout.contains("TC_OK"),
            ..Default::default()
        };
        if let Some(v) = last_json_object(&stdout) {
            info.morph_version = v
                .get("morph")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            info.morph_installed = !info.morph_version.is_empty();
        }
        if !info.morph_installed {
            info.detail = format!("morph is not installed as {} on the worker", self.config.binary);
        } else if !info.can_shape_network {
            info.detail = "no passwordless `sudo tc`: network shaping will not work there".into();
        }
        info
    }

    /// The shell run on the worker; the profile arrives on stdin. The run is
    /// local-only there (no `--cloud`), so a worker never recurses.
    pub fn build_run_command(&self, command: &str, timeout: f64) -> String {
        format!(
            "set -eu; f=\"$(mktemp)\"; trap 'rm -f \"$f\"' EXIT; cat > \"$f\"; cd {} 2>/dev/null || true; \
             {} run --profile \"$f\" --command {} --timeout {} --json",
            remote_path(&self.config.workdir),
            remote_path(&self.config.binary),
            sh_quote(command),
            morph_types::pyfmt::g(timeout),
        )
    }

    /// Run `command` under `profile` on the worker. Never fabricates a trial:
    /// no result, a refusal, or a command the worker cannot find is an error.
    pub fn run(
        &self,
        profile: &EnvironmentProfile,
        command: &str,
        timeout: f64,
    ) -> Result<RunResult, WorkerUnavailable> {
        let body = serde_json::to_string(profile).map_err(|e| WorkerUnavailable(e.to_string()))?;
        let wait = Duration::from_secs_f64(timeout + self.config.connect_timeout + 30.0);
        let (code, stdout, stderr) =
            self.ssh(&self.build_run_command(command, timeout), Some(&body), wait)?;
        let Some(payload) = last_json_object(&stdout) else {
            return Err(WorkerUnavailable(format!(
                "worker returned no run result. exit={code} stderr={}",
                redact(stderr.trim()).chars().take(300).collect::<String>()
            )));
        };
        if payload.get("error").is_some() && payload.get("exit_code").is_none() {
            let why = payload
                .get("detail")
                .or_else(|| payload.get("error"))
                .map(|v| v.to_string())
                .unwrap_or_default();
            return Err(WorkerUnavailable(format!(
                "worker refused the run: {}",
                redact(&why)
            )));
        }
        let result: RunResult = serde_json::from_value(payload)
            .map_err(|e| WorkerUnavailable(format!("unreadable run result: {e}")))?;
        if result.exit_code == 127 || result.error_type.as_deref() == Some("FileNotFoundError") {
            return Err(WorkerUnavailable(format!(
                "worker could not find the command '{command}': only commands relative to {} on the worker are routable (project files are not synced)",
                self.config.workdir
            )));
        }
        Ok(result)
    }
}

/// The last JSON object printed on stdout, ignoring any banner above it.
pub fn last_json_object(text: &str) -> Option<Value> {
    text.lines()
        .rev()
        .map(str::trim)
        .filter(|l| l.starts_with('{') && l.ends_with('}'))
        .find_map(|l| serde_json::from_str::<Value>(l).ok().filter(Value::is_object))
}
