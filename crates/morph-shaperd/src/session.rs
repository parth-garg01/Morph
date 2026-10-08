//! One client connection: requests in, responses out, and on disconnect,
//! every change the connection made is reverted.

use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::sync::Arc;

use morph_shape_proto::{
    decode, encode, limits, valid_run_id, AppliedEntry, NetworkSpec, Request, ResourceSpec, Response,
    PROTOCOL_VERSION,
};

use crate::backend::{check_owner, Backend};
use crate::journal::{Entry, Journal, Undo};

pub struct Helper {
    pub backend: Box<dyn Backend>,
    pub journal: Journal,
}

fn pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    {
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None).is_ok()
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Helper {
    /// Revert entries whose owning helper has died (or every entry, when
    /// `all`). Returns the failures.
    pub fn cleanup(&self, all: bool) -> (usize, Vec<String>) {
        let Ok(mut locked) = self.journal.lock() else {
            return (0, vec!["cannot lock the journal".into()]);
        };
        let mut failures = Vec::new();
        let mut count = 0;
        let mut keep = Vec::new();
        for e in locked.entries.drain(..) {
            if all || !pid_alive(e.owner_pid) {
                count += 1;
                if let Err(err) = self.backend.revert(&e.undo) {
                    failures.push(format!("{}: {err}", e.detail));
                }
            } else {
                keep.push(e);
            }
        }
        locked.entries = keep;
        if let Err(e) = locked.save() {
            failures.push(format!("journal: {e}"));
        }
        (count, failures)
    }

    fn status(&self) -> Vec<AppliedEntry> {
        self.journal
            .entries()
            .into_iter()
            .map(|e| AppliedEntry {
                run_id: e.run_id,
                kind: match e.undo {
                    Undo::TcRoot { .. } => "tc".into(),
                    Undo::Dummynet { .. } => "dnctl".into(),
                    Undo::Cgroup { .. } => "cgroup".into(),
                },
                detail: e.detail,
                owner_pid: e.owner_pid,
            })
            .collect()
    }
}

fn check_network(spec: &NetworkSpec) -> Result<(), String> {
    let ok = |x: f64, max: f64| x.is_finite() && (0.0..=max).contains(&x);
    if !ok(spec.latency_ms, limits::MAX_LATENCY_MS) {
        return Err(format!("latency_ms out of range: {}", spec.latency_ms));
    }
    if !ok(spec.packet_loss_percent, 100.0) {
        return Err(format!(
            "packet_loss_percent out of range: {}",
            spec.packet_loss_percent
        ));
    }
    if spec
        .bandwidth_mbps
        .is_some_and(|b| !ok(b, limits::MAX_BANDWIDTH_MBPS))
    {
        return Err("bandwidth_mbps out of range".into());
    }
    if spec.jitter_ms.is_some_and(|j| !ok(j, limits::MAX_JITTER_MS)) {
        return Err("jitter_ms out of range".into());
    }
    Ok(())
}

fn check_resources(spec: &ResourceSpec) -> Result<(), String> {
    if spec
        .cpu_quota_percent
        .is_some_and(|q| !(q.is_finite() && q > 0.0 && q <= 100_000.0))
    {
        return Err("cpu_quota_percent out of range".into());
    }
    if spec.memory_mb.is_some_and(|m| m < limits::MIN_MEMORY_MB) {
        return Err(format!("memory_mb must be at least {}", limits::MIN_MEMORY_MB));
    }
    if spec.cpu_quota_percent.is_none() && spec.memory_mb.is_none() {
        return Err("nothing to apply".into());
    }
    Ok(())
}

pub struct Session {
    helper: Arc<Helper>,
    caller_uid: u32,
    runs: BTreeSet<String>,
    greeted: bool,
}

impl Session {
    pub fn new(helper: Arc<Helper>, caller_uid: u32) -> Self {
        Self {
            helper,
            caller_uid,
            runs: BTreeSet::new(),
            greeted: false,
        }
    }

    /// Journal a change before it is made. A network change is refused while
    /// another live run holds loopback; the check and the write share one
    /// lock, so two helpers cannot both pass it.
    fn record(&self, run_id: &str, detail: String, undo: Undo) -> Result<String, Option<String>> {
        let mut locked = self
            .helper
            .journal
            .lock()
            .map_err(|e| Some(format!("journal: {e}")))?;
        if undo.is_network()
            && locked
                .entries
                .iter()
                .any(|e| e.undo.is_network() && e.run_id != run_id && pid_alive(e.owner_pid))
        {
            return Err(None);
        }
        let id = format!("{}-{}", run_id, locked.entries.len() + 1);
        locked.entries.push(Entry {
            id: id.clone(),
            run_id: run_id.into(),
            detail,
            undo,
            owner_pid: std::process::id(),
            created: now(),
        });
        locked.save().map_err(|e| Some(format!("journal: {e}")))?;
        Ok(id)
    }

    fn update(&self, id: &str, undo: Undo) {
        if let Ok(mut locked) = self.helper.journal.lock() {
            if let Some(e) = locked.entries.iter_mut().find(|e| e.id == id) {
                e.undo = undo;
            }
            let _ = locked.save();
        }
    }

    fn forget(&self, id: &str) {
        if let Ok(mut locked) = self.helper.journal.lock() {
            locked.entries.retain(|e| e.id != id);
            let _ = locked.save();
        }
    }

    fn apply_network(&mut self, run_id: &str, spec: &NetworkSpec) -> Response {
        if let Err(e) = check_network(spec) {
            return Response::Error { message: e };
        }
        if !self.helper.backend.capabilities().network {
            return Response::Error {
                message: "native network shaping is not available on this host".into(),
            };
        }
        // A dead helper's entries are stale: undo them before checking.
        self.helper.cleanup(false);
        let mut undo = self.helper.backend.plan_network(run_id);
        let detail = format!("{run_id}: {}ms / {}%", spec.latency_ms, spec.packet_loss_percent);
        let id = match self.record(run_id, detail, undo.clone()) {
            Ok(id) => id,
            Err(None) => {
                return Response::Busy {
                    message: "another run is shaping the network".into(),
                }
            }
            Err(Some(e)) => return Response::Error { message: e },
        };
        self.runs.insert(run_id.to_string());
        match self.helper.backend.apply_network(spec, &mut undo) {
            Ok((mechanism, detail)) => {
                self.update(&id, undo);
                Response::Applied { mechanism, detail }
            }
            Err(e) => {
                let _ = self.helper.backend.revert(&undo);
                self.forget(&id);
                Response::Error { message: e }
            }
        }
    }

    fn apply_resources(&mut self, run_id: &str, spec: &ResourceSpec) -> Response {
        if let Err(e) = check_resources(spec) {
            return Response::Error { message: e };
        }
        let undo = match self.helper.backend.plan_resources(run_id) {
            Ok(u) => u,
            Err(e) => return Response::Error { message: e },
        };
        let id = match self.record(run_id, format!("{run_id}: cgroup"), undo.clone()) {
            Ok(id) => id,
            Err(e) => {
                return Response::Error {
                    message: e.unwrap_or_default(),
                }
            }
        };
        self.runs.insert(run_id.to_string());
        match self.helper.backend.apply_resources(spec, &undo) {
            Ok(detail) => Response::Applied {
                mechanism: "cgroup v2".into(),
                detail,
            },
            Err(e) => {
                let _ = self.helper.backend.revert(&undo);
                self.forget(&id);
                Response::Error { message: e }
            }
        }
    }

    fn attach(&self, run_id: &str, pid: u32) -> Response {
        if !self.runs.contains(run_id) {
            return Response::Error {
                message: format!("{run_id} was not applied on this connection"),
            };
        }
        if self.helper.backend.platform() != "dry-run" {
            if let Err(e) = check_owner(pid, self.caller_uid) {
                return Response::Error { message: e };
            }
        }
        let entry = self
            .helper
            .journal
            .entries()
            .into_iter()
            .find(|e| e.run_id == run_id && matches!(e.undo, Undo::Cgroup { .. }));
        match entry {
            Some(e) => match self.helper.backend.attach(&e.undo, pid) {
                Ok(()) => Response::Done,
                Err(err) => Response::Error { message: err },
            },
            None => Response::Error {
                message: format!("{run_id} has no cgroup"),
            },
        }
    }

    fn revert(&mut self, run_id: &str) -> Response {
        self.runs.remove(run_id);
        let Ok(mut locked) = self.helper.journal.lock() else {
            return Response::Error {
                message: "cannot lock the journal".into(),
            };
        };
        let mut failures = Vec::new();
        let mut count = 0;
        let mut keep = Vec::new();
        for e in locked.entries.drain(..) {
            if e.run_id == run_id && e.owner_pid == std::process::id() {
                count += 1;
                if let Err(err) = self.helper.backend.revert(&e.undo) {
                    failures.push(err);
                }
            } else {
                keep.push(e);
            }
        }
        locked.entries = keep;
        let _ = locked.save();
        Response::Reverted { count, failures }
    }

    /// Handle one request.
    pub fn handle(&mut self, req: Request) -> Response {
        if !self.greeted && !matches!(req, Request::Hello { .. }) {
            return Response::Error {
                message: "say hello first".into(),
            };
        }
        let check_id = |id: &str| {
            (!valid_run_id(id)).then(|| Response::Error {
                message: format!("invalid run id {id:?}"),
            })
        };
        match req {
            Request::Hello { version } => {
                if version != PROTOCOL_VERSION {
                    return Response::Error {
                        message: format!("protocol {version} is not {PROTOCOL_VERSION}"),
                    };
                }
                self.greeted = true;
                Response::Hello {
                    version: PROTOCOL_VERSION,
                    platform: self.helper.backend.platform().into(),
                    capabilities: self.helper.backend.capabilities(),
                }
            }
            Request::ApplyNetwork { run_id, network } => {
                check_id(&run_id).unwrap_or_else(|| self.apply_network(&run_id, &network))
            }
            Request::ApplyResources { run_id, resources } => {
                check_id(&run_id).unwrap_or_else(|| self.apply_resources(&run_id, &resources))
            }
            Request::Attach { run_id, pid } => check_id(&run_id).unwrap_or_else(|| self.attach(&run_id, pid)),
            Request::Revert { run_id } => check_id(&run_id).unwrap_or_else(|| self.revert(&run_id)),
            Request::Status => Response::Status {
                entries: self.helper.status(),
            },
            Request::CleanupAll => {
                if self.caller_uid != 0 && !self.runs.is_empty() {
                    return Response::Error {
                        message: "finish this connection's runs first".into(),
                    };
                }
                let (count, failures) = self.helper.cleanup(true);
                Response::Reverted { count, failures }
            }
        }
    }

    /// Serve requests until EOF, then revert this connection's runs.
    pub fn serve(mut self, input: impl BufRead, mut output: impl Write) {
        for line in input.lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            let resp = match decode::<Request>(&line) {
                Ok(req) => self.handle(req),
                Err(e) => Response::Error { message: e },
            };
            if output
                .write_all(encode(&resp).as_bytes())
                .and_then(|_| output.flush())
                .is_err()
            {
                break;
            }
        }
    }
}

impl Drop for Session {
    /// The connection is gone (the client finished, or was killed): undo
    /// everything it applied.
    fn drop(&mut self) {
        for run_id in std::mem::take(&mut self.runs) {
            let _ = self.revert(&run_id);
        }
    }
}
