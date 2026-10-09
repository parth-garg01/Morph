//! Run one command and turn what happened into a `RunResult`.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use morph_types::pyfmt::float_repr;
use morph_types::{new_run_id, now_iso, RunResult, TelemetryData};
use serde_json::json;

use crate::parser::{extract_error_message, extract_error_type, extract_stack_trace};

/// stdout and stderr are each bounded to this many characters; the tail is
/// kept, because the failure is at the end of the output.
pub const MAX_CAPTURE_CHARS: usize = 2 * 1024 * 1024;
const TRUNCATION_NOTE: &str = "[... morph: output truncated, tail kept ...]\n";
/// Sampling interval for peak memory and CPU. Faster sampling perturbed the
/// timing-sensitive runs Morph measures.
const MONITOR_INTERVAL: Duration = Duration::from_millis(100);
#[cfg(unix)]
const KILL_GRACE: Duration = Duration::from_secs(3);

/// Exit 2 means the app could not even attempt the test (the corpus
/// convention); 126 and 127 are "not executable" and "not found".
pub fn invalid_exit_reason(code: i32) -> Option<&'static str> {
    match code {
        2 => Some("exit 2: the app could not attempt the test (setup/usage error)"),
        126 => Some("exit 126: command is not executable"),
        127 => Some("exit 127: command not found"),
        _ => None,
    }
}

/// Everything needed to run a target once.
#[derive(Debug, Clone, Default)]
pub struct ExecSpec {
    pub command: String,
    /// Added to (`Some`) or removed from (`None`) the inherited environment.
    pub env_overrides: BTreeMap<String, Option<String>>,
    pub timeout: Duration,
    pub cwd: Option<PathBuf>,
    /// POSIX `RLIMIT_NPROC`, clamped to the host's hard limit.
    pub max_processes: Option<u64>,
    /// POSIX `RLIMIT_NOFILE`, clamped to the host's hard limit.
    pub fd_limit: Option<u64>,
    /// A cgroup-v2 directory the child joins itself (a delegated cgroup).
    pub cgroup: Option<PathBuf>,
}

impl ExecSpec {
    pub fn new(command: impl Into<String>, timeout: Duration) -> Self {
        Self {
            command: command.into(),
            timeout,
            ..Default::default()
        }
    }
}

/// Called with the child's pid while it is held before `exec` (Linux) or
/// still suspended (Windows). The privileged helper uses it to move the
/// child into a cgroup before any target code runs.
pub type StartHook<'a> = &'a mut (dyn FnMut(u32) -> Result<(), String> + Send);

#[derive(Debug, thiserror::Error)]
pub enum ExecError {
    #[error("command is empty")]
    EmptyCommand,
}

#[cfg_attr(windows, allow(dead_code))]
fn tokenize(command: &str) -> Result<(String, Vec<String>), String> {
    let argv = shell_words::split(command).map_err(|e| e.to_string())?;
    let mut it = argv.into_iter();
    let program = it.next().ok_or_else(|| "command is empty".to_string())?;
    Ok((program, it.collect()))
}

/// Windows passes the command line through untouched: CreateProcess does its
/// own quoting, and re-splitting a raw path like `C:\Users\...` with POSIX
/// rules corrupts it. Only the program token is separated out.
#[cfg_attr(not(windows), allow(dead_code))]
fn split_windows(command: &str) -> (String, String) {
    let c = command.trim_start();
    if let Some(rest) = c.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return (rest[..end].to_string(), rest[end + 1..].trim_start().to_string());
        }
    }
    match c.split_once(char::is_whitespace) {
        Some((p, rest)) => (p.to_string(), rest.trim_start().to_string()),
        None => (c.to_string(), String::new()),
    }
}

fn seed_from(spec: &ExecSpec) -> Option<u64> {
    match spec.env_overrides.get("MORPH_SEED") {
        Some(Some(v)) => v.trim().parse().ok(),
        Some(None) => None,
        None => std::env::var("MORPH_SEED")
            .ok()
            .and_then(|v| v.trim().parse().ok()),
    }
}

fn early(spec: &ExecSpec, exit_code: i32, error_type: &str, message: String, elapsed: Duration) -> RunResult {
    RunResult {
        stderr: message.clone(),
        duration_ms: elapsed.as_secs_f64() * 1000.0,
        error_type: Some(error_type.into()),
        error_message: Some(message.clone()),
        telemetry: Some(TelemetryData::default()),
        invalid: true,
        invalid_reason: Some(format!("could not launch: {error_type}: {message}")),
        command: Some(spec.command.clone()),
        seed: seed_from(spec),
        passed: false,
        ..RunResult::outcome(exit_code)
    }
}

/// Keeps the last `cap` bytes of a stream and notes whether any were dropped.
struct TailBuf {
    data: Vec<u8>,
    dropped: bool,
    cap: usize,
}

impl TailBuf {
    fn push(&mut self, chunk: &[u8]) {
        self.data.extend_from_slice(chunk);
        if self.data.len() > self.cap * 2 {
            let cut = self.data.len() - self.cap;
            self.data.drain(..cut);
            self.dropped = true;
        }
    }

    fn finish(mut self) -> String {
        if self.data.len() > self.cap {
            let cut = self.data.len() - self.cap;
            self.data.drain(..cut);
            self.dropped = true;
        }
        let text = String::from_utf8_lossy(&self.data).into_owned();
        let count = text.chars().count();
        if count > MAX_CAPTURE_CHARS || self.dropped {
            let keep: String = text
                .chars()
                .skip(count.saturating_sub(MAX_CAPTURE_CHARS))
                .collect();
            format!("{TRUNCATION_NOTE}{keep}")
        } else {
            text
        }
    }
}

fn reader(mut stream: impl Read + Send + 'static, done: mpsc::Sender<()>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut buf = TailBuf {
            data: Vec::new(),
            dropped: false,
            cap: MAX_CAPTURE_CHARS * 4,
        };
        let mut chunk = [0u8; 64 * 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.push(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = done.send(());
        buf.finish()
    })
}

#[derive(Default)]
struct Stats {
    peak_rss: u64,
    cpu_max: f32,
}

/// Sample the tree's resident memory and the root's CPU until told to stop.
fn monitor(pid: u32, stop: Arc<AtomicBool>, stats: Arc<Mutex<Stats>>) -> thread::JoinHandle<()> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    #[cfg(unix)]
    crate::unix::leave_fd_limit_alone();
    thread::spawn(move || {
        let mut sys = System::new();
        let kind = ProcessRefreshKind::nothing().with_memory().with_cpu();
        let root = Pid::from_u32(pid);
        while !stop.load(Ordering::Relaxed) {
            sys.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
            if sys.process(root).is_none() {
                break;
            }
            let mut tree = vec![root];
            let mut rss = 0;
            let mut i = 0;
            while i < tree.len() {
                let p = tree[i];
                if let Some(proc_) = sys.process(p) {
                    rss += proc_.memory();
                }
                for (cpid, c) in sys.processes() {
                    if c.parent() == Some(p) && !tree.contains(cpid) {
                        tree.push(*cpid);
                    }
                }
                i += 1;
            }
            let cpu = sys.process(root).map(|p| p.cpu_usage()).unwrap_or(0.0);
            if let Ok(mut s) = stats.lock() {
                s.peak_rss = s.peak_rss.max(rss);
                s.cpu_max = s.cpu_max.max(cpu);
            }
            let mut slept = Duration::ZERO;
            while slept < MONITOR_INTERVAL && !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(10));
                slept += Duration::from_millis(10);
            }
        }
    })
}

/// Run `spec` with no start hook. See [`run_with_hook`].
/// Spawn the child. On POSIX with a hook, a scoped thread reads the child's
/// pid from the gate, runs the hook and releases the gate while `spawn`
/// waits for `exec`.
fn spawn(
    cmd: &mut Command,
    hook: &mut Option<StartHook<'_>>,
    #[cfg(unix)] gate: Option<crate::unix::Gate>,
) -> std::io::Result<(std::process::Child, Option<String>)> {
    #[cfg(unix)]
    if let (Some(gate), Some(h)) = (gate, hook.as_mut()) {
        let (keeper, rest) = gate.split();
        return thread::scope(|scope| {
            let releaser = scope.spawn(move || match keeper.child_pid() {
                Some(pid) => match h(pid) {
                    Ok(()) => {
                        keeper.release();
                        None
                    }
                    // Dropping the keeper closes the gate; the child exits 126.
                    Err(msg) => Some(msg),
                },
                None => Some("the child exited before it reached the start gate".to_string()),
            });
            let spawned = cmd.spawn();
            drop(rest);
            let hook_error = releaser
                .join()
                .unwrap_or_else(|_| Some("start hook panicked".into()));
            spawned.map(|c| (c, hook_error))
        });
    }
    let _ = hook;
    cmd.spawn().map(|c| (c, None))
}

pub fn run(spec: &ExecSpec) -> Result<RunResult, ExecError> {
    run_with_hook(spec, None)
}

/// Run `spec.command` once.
///
/// Never fails for anything the child does: an unparsable or unlaunchable
/// command, a refused limit, or a failing start hook comes back as an
/// `invalid` result. Output is bounded (tail kept) and decoded lossily. On
/// timeout the whole process tree is killed and the result says
/// `TimeoutExpired`.
pub fn run_with_hook(spec: &ExecSpec, mut hook: Option<StartHook<'_>>) -> Result<RunResult, ExecError> {
    if spec.command.trim().is_empty() {
        return Err(ExecError::EmptyCommand);
    }
    let seed = seed_from(spec);
    let start = Instant::now();

    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let (program, rest) = split_windows(&spec.command);
        let mut c = Command::new(program);
        if !rest.is_empty() {
            c.raw_arg(rest);
        }
        c.creation_flags(crate::windows::SPAWN_FLAGS);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = match tokenize(&spec.command) {
        Ok((program, args)) => {
            let mut c = Command::new(program);
            c.args(args);
            c
        }
        Err(e) => {
            let mut r = early(
                spec,
                2,
                "ValueError",
                format!("cannot parse command: {e}"),
                start.elapsed(),
            );
            r.stderr = e;
            return Ok(r);
        }
    };

    for (k, v) in &spec.env_overrides {
        match v {
            Some(v) => cmd.env(k, v),
            None => cmd.env_remove(k),
        };
    }
    if let Some(cwd) = &spec.cwd {
        cmd.current_dir(cwd);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    let (limit_notes, gate) = {
        let (max_processes, fd_limit, notes) = crate::unix::clamp_limits(spec.max_processes, spec.fd_limit);
        let setup = crate::unix::ChildSetup {
            max_processes,
            fd_limit,
            cgroup_procs: spec.cgroup.clone(),
        };
        let gate = if hook.is_some() {
            crate::unix::Gate::new().ok()
        } else {
            None
        };
        crate::unix::prepare(&mut cmd, &setup, gate.as_ref());
        (notes, gate)
    };
    #[cfg(not(unix))]
    let limit_notes: Vec<String> = Vec::new();

    let spawned = spawn(
        &mut cmd,
        &mut hook,
        #[cfg(unix)]
        gate,
    );
    let (mut child, hook_error) = match spawned {
        Ok(pair) => pair,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(early(
                spec,
                127,
                "FileNotFoundError",
                e.to_string(),
                start.elapsed(),
            ));
        }
        Err(e) => {
            let kind = if e.kind() == std::io::ErrorKind::PermissionDenied {
                "PermissionError"
            } else {
                "OSError"
            };
            return Ok(early(spec, 126, kind, e.to_string(), start.elapsed()));
        }
    };
    let pid = child.id();

    #[cfg(windows)]
    let job = crate::windows::Job::adopt(&child).ok();
    #[cfg(windows)]
    let hook_error = match hook.as_mut() {
        Some(h) => h(pid).err(),
        None => hook_error,
    };

    if let Some(msg) = hook_error {
        #[cfg(unix)]
        crate::unix::kill_tree(pid, Duration::from_millis(200));
        #[cfg(windows)]
        if let Some(j) = &job {
            j.terminate();
        }
        let _ = child.wait();
        return Ok(early(spec, 126, "StartHookError", msg, start.elapsed()));
    }

    let (done_tx, done_rx) = mpsc::channel();
    let out = reader(child.stdout.take().expect("piped stdout"), done_tx.clone());
    let err = reader(child.stderr.take().expect("piped stderr"), done_tx);
    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(Mutex::new(Stats::default()));
    let mon = monitor(pid, stop.clone(), stats.clone());

    let (status_tx, status_rx) = mpsc::channel();
    let waiter = thread::spawn(move || {
        let status = child.wait();
        let _ = status_tx.send(status.ok().and_then(|s| s.code()).unwrap_or(-1));
    });

    // Like Python's communicate(): finished means the process exited AND both
    // pipes reached EOF, all within the timeout.
    let deadline = start + spec.timeout;
    let mut exit_code = None;
    let mut eofs = 0;
    let mut timed_out = false;
    while exit_code.is_none() || eofs < 2 {
        let now = Instant::now();
        if now >= deadline {
            timed_out = true;
            break;
        }
        let slice = (deadline - now).min(Duration::from_millis(20));
        if exit_code.is_none() {
            if let Ok(code) = status_rx.recv_timeout(slice) {
                exit_code = Some(code);
            }
        } else if done_rx.recv_timeout(slice).is_ok() {
            eofs += 1;
            continue;
        }
        while done_rx.try_recv().is_ok() {
            eofs += 1;
        }
    }

    if timed_out {
        #[cfg(unix)]
        crate::unix::kill_tree(pid, KILL_GRACE);
        #[cfg(windows)]
        if let Some(j) = &job {
            j.terminate();
        }
        if exit_code.is_none() {
            exit_code = status_rx.recv_timeout(Duration::from_secs(5)).ok();
        }
        let grace = Instant::now() + Duration::from_secs(5);
        while eofs < 2 && Instant::now() < grace {
            if done_rx.recv_timeout(Duration::from_millis(50)).is_ok() {
                eofs += 1;
            }
        }
    }
    let duration_ms = start.elapsed().as_secs_f64() * 1000.0;
    stop.store(true, Ordering::Relaxed);
    let _ = mon.join();
    let _ = waiter.join();
    // A daemonised grandchild that escaped the kill may still hold a pipe:
    // collect what was read only if the reader finished.
    let stdout = if eofs >= 2 || out.is_finished() {
        out.join().unwrap_or_default()
    } else {
        String::new()
    };
    let stderr = if eofs >= 2 || err.is_finished() {
        err.join().unwrap_or_default()
    } else {
        String::new()
    };

    let stats = stats.lock().map(|s| (s.peak_rss, s.cpu_max)).unwrap_or((0, 0.0));
    let peak_mb = (stats.0 > 0).then(|| stats.0 as f64 / (1024.0 * 1024.0));
    let mut exit_code = exit_code.unwrap_or(-1);

    let (passed, error_type, error_message, invalid, invalid_reason);
    if timed_out {
        passed = false;
        error_type = Some("TimeoutExpired".to_string());
        error_message = Some(format!(
            "Command timed out after {}s",
            float_repr(spec.timeout.as_secs_f64())
        ));
        if exit_code == 0 {
            exit_code = -1;
        }
        invalid = false;
        invalid_reason = None;
    } else {
        passed = exit_code == 0;
        error_type = if passed {
            None
        } else {
            extract_error_type(&stderr, &stdout)
        };
        error_message = if passed {
            None
        } else {
            extract_error_message(&stderr, &stdout)
        };
        invalid_reason = invalid_exit_reason(exit_code).map(String::from);
        invalid = invalid_reason.is_some();
    }

    let mut extra = serde_json::Map::new();
    if !passed {
        if let Some(st) = extract_stack_trace(&stderr) {
            extra.insert("stack_trace".into(), json!(st));
        }
    }
    if timed_out {
        extra.insert("timed_out".into(), json!(true));
    }
    if !limit_notes.is_empty() {
        extra.insert("rlimit_notes".into(), json!(limit_notes));
    }

    Ok(RunResult {
        run_id: new_run_id(),
        exit_code,
        stdout,
        stderr,
        duration_ms,
        peak_memory_mb: peak_mb,
        passed,
        error_type,
        error_message,
        timestamp: now_iso(),
        telemetry: Some(TelemetryData {
            cpu_percent: (stats.1 > 0.0).then_some(f64::from(stats.1)),
            memory_rss_mb: peak_mb,
            extra,
            ..TelemetryData::default()
        }),
        invalid,
        invalid_reason,
        command: Some(spec.command.clone()),
        seed,
        ..RunResult::outcome(exit_code)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_split_keeps_raw_arguments() {
        assert_eq!(
            split_windows(r#""C:\Program Files\x\app.exe" --flag "a b""#),
            (
                r"C:\Program Files\x\app.exe".to_string(),
                r#"--flag "a b""#.to_string()
            )
        );
        assert_eq!(split_windows("app.exe"), ("app.exe".to_string(), String::new()));
    }

    #[test]
    fn tokenize_posix() {
        assert_eq!(
            tokenize("a 'b c' d").unwrap(),
            ("a".into(), vec!["b c".into(), "d".into()])
        );
        assert!(tokenize("a 'unclosed").is_err());
    }
}
