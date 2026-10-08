//! `morph doctor`: local health checks, each with a status a person can act on.

use std::path::Path;

use morph_shape::proxy::{Proxy, ProxyConfig};
use serde::Serialize;

use crate::config;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Check {
    pub name: String,
    /// `ok`, `warn`, `fail` or `skip`.
    pub status: String,
    pub detail: String,
}

impl Check {
    fn new(name: &str, status: &str, detail: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: status.into(),
            detail: detail.into(),
        }
    }

    pub fn ok(&self) -> bool {
        self.status != "fail"
    }
}

fn which(name: &str) -> Option<String> {
    let exts: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ""]
    } else {
        &[""]
    };
    let from_path = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths).find_map(|d| {
            exts.iter()
                .map(|e| d.join(format!("{name}{e}")))
                .find(|p| p.is_file())
        })
    });
    from_path
        .or_else(|| {
            [format!("/sbin/{name}"), format!("/usr/sbin/{name}")]
                .into_iter()
                .map(std::path::PathBuf::from)
                .find(|p| p.is_file())
        })
        .map(|p| p.display().to_string())
}

fn proxy_self_check() -> Check {
    match Proxy::start(ProxyConfig {
        latency_ms: 1.0,
        ..ProxyConfig::new(80)
    }) {
        Ok(p) => {
            let port = p.port();
            p.stop();
            Check::new(
                "proxy self-check",
                "ok",
                format!("user-space TCP proxy bound 127.0.0.1:{port}"),
            )
        }
        Err(e) => Check::new(
            "proxy self-check",
            "fail",
            format!("user-space proxy did not start: {e}"),
        ),
    }
}

/// Every check. `network = false` (or `MORPH_NO_NETWORK`) skips the worker probe.
pub fn doctor(network: bool) -> Vec<Check> {
    let network = network && !morph_remote::worker::network_disabled();
    let mut checks = vec![Check::new(
        "morph",
        "ok",
        format!(
            "{} at {}",
            morph_runtime::morph_version(),
            std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        ),
    )];

    let platform = morph_shape::Platform::host();
    let caps = morph_shape::Adapter::new(platform, None).capabilities();
    checks.push(Check::new(
        "adapter",
        "ok",
        format!(
            "{}: network={}, cpu={}, memory={}, locale={}",
            platform.adapter_name(),
            yes(caps.network),
            yes(caps.cpu),
            yes(caps.memory),
            yes(caps.locale)
        ),
    ));

    let os = morph_profile::host::os_family();
    if os == "linux" {
        let tc = which("tc");
        checks.push(Check::new(
            "tc",
            if tc.is_some() { "ok" } else { "warn" },
            tc.unwrap_or_else(|| "not found: network shaping falls back to the proxy".into()),
        ));
        let cg = Path::new("/sys/fs/cgroup/cgroup.controllers").exists();
        checks.push(Check::new(
            "cgroup v2",
            if cg { "ok" } else { "warn" },
            if cg {
                "/sys/fs/cgroup"
            } else {
                "not mounted: no CPU quota or memory limit"
            },
        ));
    } else if os == "darwin" {
        let dn = which("dnctl");
        checks.push(Check::new(
            "dnctl",
            if dn.is_some() { "ok" } else { "warn" },
            dn.unwrap_or_else(|| "not found: network shaping falls back to the proxy".into()),
        ));
    }

    match morph_shape::helper::shaperd_binary() {
        Some(bin) => checks.push(Check::new("morph-shaperd", "ok", bin.display().to_string())),
        None => checks.push(Check::new(
            "morph-shaperd",
            "warn",
            "not installed: native shaping is unavailable, the proxy is used",
        )),
    }
    if os != "windows" {
        match morph_shape::helper::discover_fresh() {
            Some(h) => checks.push(Check::new(
                "privileges",
                "ok",
                format!(
                    "native shaping via the helper ({}): {}",
                    h.via, h.capabilities.network_mechanism
                ),
            )),
            None => checks.push(Check::new(
                "privileges",
                "warn",
                "unprivileged: only the user-space proxy path can shape the network",
            )),
        }
    }

    checks.push(proxy_self_check());

    let dir = morph_shape::journal::state_dir();
    let pending = morph_shape::journal::describe(&dir);
    let cleaned = morph_shape::journal::cleanup_stale(&dir);
    let failed: Vec<String> = cleaned
        .iter()
        .filter(|(_, ok)| !ok)
        .map(|(e, _)| format!("{}: {}", e.kind, e.detail))
        .collect();
    let reverted: Vec<String> = cleaned
        .iter()
        .filter(|(_, ok)| *ok)
        .map(|(e, _)| format!("{}: {}", e.kind, e.detail))
        .collect();
    checks.push(if !failed.is_empty() {
        Check::new(
            "stale shaping",
            "fail",
            format!("could not revert: {}", failed.join("; ")),
        )
    } else if !reverted.is_empty() {
        Check::new(
            "stale shaping",
            "warn",
            format!("reverted stale rules: {}", reverted.join("; ")),
        )
    } else if !pending.is_empty() {
        Check::new(
            "stale shaping",
            "ok",
            format!("in use by live runs: {}", pending.join("; ")),
        )
    } else {
        Check::new("stale shaping", "ok", "no leftover tc/dnctl/cgroup changes")
    });

    let home = morph_projects::morph_home();
    let probe = home.join(".doctor-write-test");
    let writable = std::fs::create_dir_all(&home)
        .and_then(|_| std::fs::write(&probe, "ok"))
        .and_then(|_| std::fs::remove_file(&probe));
    checks.push(match writable {
        Ok(()) => Check::new("~/.morph", "ok", format!("writable: {}", home.display())),
        Err(e) => Check::new("~/.morph", "fail", format!("not writable: {e}")),
    });

    let loaded = config::load_config(None);
    checks.push(match (&loaded.path, &loaded.warning) {
        (None, _) => Check::new("morph.yaml", "skip", "no morph.yaml found (defaults apply)"),
        (Some(p), None) => Check::new("morph.yaml", "ok", p.display().to_string()),
        (Some(_), Some(w)) => Check::new("morph.yaml", "fail", w.clone()),
    });

    for tool in ["git", "gh", "uv", "npm", "curl", "ssh"] {
        let p = which(tool);
        checks.push(Check::new(
            tool,
            if p.is_some() { "ok" } else { "skip" },
            p.unwrap_or_else(|| "not installed".into()),
        ));
    }

    let worker = morph_remote::RemoteWorker::new(Some(&loaded.config.cloud));
    checks.push(if !worker.configured() {
        Check::new("worker", "skip", "no remote worker configured")
    } else if !network {
        Check::new(
            "worker",
            "skip",
            format!(
                "{}: probe skipped (MORPH_NO_NETWORK)",
                worker.target().unwrap_or_default()
            ),
        )
    } else {
        let info = worker.check();
        let detail = format!(
            "{}: reachable={} morph={} tc={}{}",
            worker.target().unwrap_or_default(),
            py_bool(info.reachable),
            py_bool(info.morph_installed),
            py_bool(info.can_shape_network),
            if info.detail.is_empty() {
                String::new()
            } else {
                format!(" ({})", info.detail)
            }
        );
        Check::new("worker", if info.usable() { "ok" } else { "fail" }, detail)
    });
    checks
}

fn yes(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

fn py_bool(b: bool) -> &'static str {
    if b {
        "True"
    } else {
        "False"
    }
}
