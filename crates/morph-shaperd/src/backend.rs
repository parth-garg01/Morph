//! What the helper actually does on each OS.
//!
//! Every command runs with a cleared environment and a fixed `PATH`, from
//! absolute tool locations, with arguments built from validated numbers only.

use std::path::Path;
use std::process::Command;

use morph_shape_proto::{Capabilities, NetworkSpec, ResourceSpec};

use crate::journal::Undo;

pub type Result<T> = std::result::Result<T, String>;

pub trait Backend: Send + Sync {
    fn capabilities(&self) -> Capabilities;
    fn platform(&self) -> &'static str;
    /// How the network change for `run_id` will be undone (journalled first).
    fn plan_network(&self, run_id: &str) -> Undo;
    /// Apply it; may complete `undo` (the pf token). Returns (mechanism, detail).
    fn apply_network(&self, spec: &NetworkSpec, undo: &mut Undo) -> Result<(String, String)>;
    fn plan_resources(&self, run_id: &str) -> Result<Undo>;
    fn apply_resources(&self, spec: &ResourceSpec, undo: &Undo) -> Result<String>;
    fn attach(&self, undo: &Undo, pid: u32) -> Result<()>;
    fn revert(&self, undo: &Undo) -> Result<()>;
}

/// Run a system tool. Fails with its stderr when it exits non-zero.
fn run(program: &str, args: &[String], stdin: Option<&str>) -> Result<String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin");
    let output = if let Some(input) = stdin {
        use std::io::Write;
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("{program}: {e}"))?;
        if let Some(mut s) = child.stdin.take() {
            s.write_all(input.as_bytes())
                .map_err(|e| format!("{program}: {e}"))?;
        }
        child.wait_with_output().map_err(|e| format!("{program}: {e}"))?
    } else {
        cmd.output().map_err(|e| format!("{program}: {e}"))?
    };
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if output.status.success() {
        Ok(text)
    } else {
        Err(format!("{program} {}: {}", args.join(" "), text.trim()))
    }
}

fn first_existing(paths: &[&str]) -> Option<String> {
    paths
        .iter()
        .find(|p| Path::new(p).exists())
        .map(|p| p.to_string())
}

/// `12.5` as `12.5`, `40.0` as `40`: tc and dnctl read plain decimals.
fn num(x: f64) -> String {
    let s = format!("{x:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

// ------------------------------------------------------------------ Linux

pub struct Linux {
    tc: Option<String>,
    cgroup_root: String,
}

impl Linux {
    pub fn new() -> Self {
        Self {
            tc: first_existing(&["/usr/sbin/tc", "/sbin/tc", "/usr/bin/tc", "/bin/tc"]),
            cgroup_root: "/sys/fs/cgroup".into(),
        }
    }

    fn cgroup_v2(&self) -> bool {
        Path::new(&self.cgroup_root).join("cgroup.controllers").exists()
    }

    fn base(&self) -> String {
        format!("{}/morph", self.cgroup_root)
    }

    fn ensure_base(&self) -> Result<()> {
        let base = self.base();
        std::fs::create_dir_all(&base).map_err(|e| format!("mkdir {base}: {e}"))?;
        for dir in [self.cgroup_root.as_str(), base.as_str()] {
            let ctl = format!("{dir}/cgroup.subtree_control");
            let current = std::fs::read_to_string(&ctl).unwrap_or_default();
            for c in ["cpu", "memory"] {
                if !current.split_whitespace().any(|x| x == c) {
                    std::fs::write(&ctl, format!("+{c}")).map_err(|e| format!("enable {c} in {dir}: {e}"))?;
                }
            }
        }
        Ok(())
    }
}

/// The uid that owns `pid`.
fn pid_uid(pid: u32) -> Result<u32> {
    let status =
        std::fs::read_to_string(format!("/proc/{pid}/status")).map_err(|e| format!("pid {pid}: {e}"))?;
    status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|u| u.parse().ok())
        .ok_or_else(|| format!("pid {pid}: no Uid line"))
}

impl Backend for Linux {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            network: self.tc.is_some(),
            cgroups: self.cgroup_v2(),
            network_mechanism: "tc netem on lo".into(),
        }
    }

    fn platform(&self) -> &'static str {
        "linux"
    }

    fn plan_network(&self, _run_id: &str) -> Undo {
        Undo::TcRoot { iface: "lo".into() }
    }

    fn apply_network(&self, spec: &NetworkSpec, _undo: &mut Undo) -> Result<(String, String)> {
        let tc = self.tc.clone().ok_or("tc is not installed")?;
        // Every packet crosses lo once in each direction, so half the RTT per
        // pass gives the requested round trip.
        let mut args: Vec<String> = ["qdisc", "replace", "dev", "lo", "root", "netem"]
            .map(String::from)
            .to_vec();
        args.push("delay".into());
        args.push(format!("{}ms", num(spec.latency_ms / 2.0)));
        if let Some(j) = spec.jitter_ms.filter(|j| *j > 0.0) {
            args.push(format!("{}ms", num(j / 2.0)));
        }
        if spec.packet_loss_percent > 0.0 {
            args.push("loss".into());
            args.push(format!("{}%", num(spec.packet_loss_percent)));
        }
        if let Some(bw) = spec.bandwidth_mbps.filter(|b| *b > 0.0) {
            args.push("rate".into());
            args.push(format!("{}mbit", num(bw)));
        }
        run(&tc, &args, None)?;
        Ok(("tc netem on lo".into(), args[5..].join(" ")))
    }

    fn plan_resources(&self, run_id: &str) -> Result<Undo> {
        if !self.cgroup_v2() {
            return Err("cgroup v2 is not mounted at /sys/fs/cgroup".into());
        }
        Ok(Undo::Cgroup {
            path: format!("{}/{run_id}", self.base()),
        })
    }

    fn apply_resources(&self, spec: &ResourceSpec, undo: &Undo) -> Result<String> {
        let Undo::Cgroup { path } = undo else {
            return Err("not a cgroup".into());
        };
        self.ensure_base()?;
        std::fs::create_dir_all(path).map_err(|e| format!("mkdir {path}: {e}"))?;
        let mut parts = Vec::new();
        if let Some(q) = spec.cpu_quota_percent {
            let period = 100_000u64;
            let quota = ((period as f64) * q / 100.0).max(1000.0) as u64;
            std::fs::write(format!("{path}/cpu.max"), format!("{quota} {period}"))
                .map_err(|e| format!("cpu.max: {e}"))?;
            parts.push(format!("cpu.max={quota} {period}"));
        }
        if let Some(mb) = spec.memory_mb {
            std::fs::write(format!("{path}/memory.max"), (mb * 1024 * 1024).to_string())
                .map_err(|e| format!("memory.max: {e}"))?;
            // Without this the limit leaks into swap and is not a limit.
            let _ = std::fs::write(format!("{path}/memory.swap.max"), "0");
            parts.push(format!("memory.max={mb}MiB"));
        }
        Ok(format!("{} in {path}", parts.join(", ")))
    }

    fn attach(&self, undo: &Undo, pid: u32) -> Result<()> {
        let Undo::Cgroup { path } = undo else {
            return Err("not a cgroup".into());
        };
        std::fs::write(format!("{path}/cgroup.procs"), pid.to_string())
            .map_err(|e| format!("attach {pid}: {e}"))
    }

    fn revert(&self, undo: &Undo) -> Result<()> {
        match undo {
            Undo::TcRoot { iface } => {
                let tc = self.tc.clone().ok_or("tc is not installed")?;
                let args = ["qdisc", "del", "dev", iface.as_str(), "root"]
                    .map(String::from)
                    .to_vec();
                match run(&tc, &args, None) {
                    Ok(_) => Ok(()),
                    // Already gone (a reboot, or someone else removed it).
                    Err(e)
                        if e.contains("No such file")
                            || e.contains("Cannot delete qdisc with handle of zero") =>
                    {
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            }
            Undo::Cgroup { path } => {
                if !Path::new(path).exists() {
                    return Ok(());
                }
                let _ = std::fs::write(format!("{path}/cgroup.kill"), "1");
                for _ in 0..50 {
                    if std::fs::remove_dir(path).is_ok() || !Path::new(path).exists() {
                        return Ok(());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(format!("could not remove {path}"))
            }
            Undo::Dummynet { .. } => Err("dummynet entry on Linux".into()),
        }
    }
}

/// Only the owner of a process (or root) may move it into a cgroup.
pub fn check_owner(pid: u32, caller_uid: u32) -> Result<()> {
    if pid <= 1 {
        return Err(format!("refusing to attach pid {pid}"));
    }
    if caller_uid == 0 {
        return Ok(());
    }
    let owner = pid_uid(pid)?;
    if owner == caller_uid {
        Ok(())
    } else {
        Err(format!(
            "pid {pid} belongs to uid {owner}, not the caller ({caller_uid})"
        ))
    }
}

// ------------------------------------------------------------------ macOS

/// The stock `/etc/pf.conf` evaluates `com.apple/*` anchors, so rules loaded
/// under this name take effect without editing the main ruleset.
pub const PF_ANCHOR: &str = "com.apple/morph";
const PIPE: u32 = 41_000;

pub struct Macos;

impl Backend for Macos {
    fn capabilities(&self) -> Capabilities {
        let ok = Path::new("/usr/sbin/dnctl").exists() && Path::new("/sbin/pfctl").exists();
        Capabilities {
            network: ok,
            cgroups: false,
            network_mechanism: format!("dummynet pipe via pf anchor {PF_ANCHOR}"),
        }
    }

    fn platform(&self) -> &'static str {
        "darwin"
    }

    fn plan_network(&self, _run_id: &str) -> Undo {
        Undo::Dummynet {
            anchor: PF_ANCHOR.into(),
            pipe: PIPE,
            token: None,
        }
    }

    fn apply_network(&self, spec: &NetworkSpec, undo: &mut Undo) -> Result<(String, String)> {
        let Undo::Dummynet { token, .. } = undo else {
            return Err("not a dummynet entry".into());
        };
        // One rule on the way out: each packet passes the pipe once per
        // direction, so half the RTT per pass gives the requested round trip.
        let mut args: Vec<String> = vec!["pipe".into(), PIPE.to_string(), "config".into()];
        args.push("delay".into());
        args.push(num(spec.latency_ms / 2.0));
        if spec.packet_loss_percent > 0.0 {
            args.push("plr".into());
            args.push(num(spec.packet_loss_percent / 100.0));
        }
        if let Some(bw) = spec.bandwidth_mbps.filter(|b| *b > 0.0) {
            args.push("bw".into());
            args.push(format!("{}Mbit/s", num(bw)));
        }
        run("/usr/sbin/dnctl", &args, None)?;
        let rules = format!("dummynet out quick on lo0 proto tcp from any to any pipe {PIPE}\n");
        run(
            "/sbin/pfctl",
            &["-a".into(), PF_ANCHOR.into(), "-f".into(), "-".into()],
            Some(&rules),
        )?;
        // -E takes a reference on pf being enabled; -X releases exactly ours.
        let out = run("/sbin/pfctl", &["-E".into()], None).unwrap_or_default();
        *token = out
            .lines()
            .find_map(|l| l.strip_prefix("Token : "))
            .map(|t| t.trim().to_string());
        Ok((
            format!("dummynet pipe via pf anchor {PF_ANCHOR}"),
            args[3..].join(" "),
        ))
    }

    fn plan_resources(&self, _run_id: &str) -> Result<Undo> {
        Err("macOS has no cgroups".into())
    }

    fn apply_resources(&self, _: &ResourceSpec, _: &Undo) -> Result<String> {
        Err("macOS has no cgroups".into())
    }

    fn attach(&self, _: &Undo, _: u32) -> Result<()> {
        Err("macOS has no cgroups".into())
    }

    fn revert(&self, undo: &Undo) -> Result<()> {
        let Undo::Dummynet { anchor, pipe, token } = undo else {
            return Err("not a dummynet entry".into());
        };
        let mut errors = Vec::new();
        if let Err(e) = run(
            "/sbin/pfctl",
            &["-a".into(), anchor.clone(), "-F".into(), "all".into()],
            None,
        ) {
            errors.push(e);
        }
        let _ = run(
            "/usr/sbin/dnctl",
            &["pipe".into(), "delete".into(), pipe.to_string()],
            None,
        );
        if let Some(t) = token {
            let _ = run("/sbin/pfctl", &["-X".into(), t.clone()], None);
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

// ------------------------------------------------------------------ dry run

/// Journals and logs everything, changes nothing. For tests and `--dry-run`.
pub struct DryRun {
    pub log: std::path::PathBuf,
}

impl DryRun {
    fn log(&self, line: String) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
        {
            let _ = writeln!(f, "{line}");
        }
    }
}

impl Backend for DryRun {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            network: true,
            cgroups: true,
            network_mechanism: "dry run".into(),
        }
    }

    fn platform(&self) -> &'static str {
        "dry-run"
    }

    fn plan_network(&self, _run_id: &str) -> Undo {
        Undo::TcRoot { iface: "lo".into() }
    }

    fn apply_network(&self, spec: &NetworkSpec, _undo: &mut Undo) -> Result<(String, String)> {
        self.log(format!(
            "apply_network {} {}",
            num(spec.latency_ms),
            num(spec.packet_loss_percent)
        ));
        Ok((
            "dry run".into(),
            format!("delay {}ms", num(spec.latency_ms / 2.0)),
        ))
    }

    fn plan_resources(&self, run_id: &str) -> Result<Undo> {
        Ok(Undo::Cgroup {
            path: format!("/dry-run/morph/{run_id}"),
        })
    }

    fn apply_resources(&self, spec: &ResourceSpec, undo: &Undo) -> Result<String> {
        self.log(format!(
            "apply_resources {:?} {:?} {:?}",
            spec.cpu_quota_percent, spec.memory_mb, undo
        ));
        Ok("dry run".into())
    }

    fn attach(&self, undo: &Undo, pid: u32) -> Result<()> {
        self.log(format!("attach {pid} {undo:?}"));
        Ok(())
    }

    fn revert(&self, undo: &Undo) -> Result<()> {
        self.log(format!("revert {undo:?}"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_for_tools() {
        assert_eq!(num(60.0), "60");
        assert_eq!(num(12.5), "12.5");
        assert_eq!(num(0.18), "0.18");
    }
}
