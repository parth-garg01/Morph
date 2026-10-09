//! Runs a command under a profile.
//!
//! The controller only ever runs on this machine. Routing a run to a remote
//! worker is an explicit decision made elsewhere (`morph run --cloud`); it
//! never happens as a side effect of building a controller.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use morph_exec::ExecSpec;
use morph_shape::{Adapter, Native, Platform};
use morph_types::{EnvironmentProfile, Fidelity, FieldStatus, ProfileField, RunResult, MORPH_VERSION};

/// `<version>+<short sha>` when built from a checkout, else the version.
pub fn morph_version() -> String {
    let sha = env!("MORPH_GIT_SHA");
    if sha.is_empty() {
        MORPH_VERSION.to_string()
    } else {
        format!("{MORPH_VERSION}+{sha}")
    }
}

/// The adapter platform for this host, or the proxy when forced.
pub fn default_platform(force_proxy: bool) -> Platform {
    if force_proxy {
        Platform::ProxyOnly
    } else {
        Platform::host()
    }
}

/// Inputs for one run.
#[derive(Debug, Clone)]
pub struct RunSpec {
    pub command: String,
    pub timeout: Duration,
    pub cwd: Option<PathBuf>,
    /// Extra environment for an unconstrained run (`POST /run` without a
    /// profile). Profile runs take theirs from `env_vars`.
    pub env: std::collections::BTreeMap<String, String>,
}

impl RunSpec {
    pub fn new(command: impl Into<String>, timeout_s: f64) -> Self {
        Self {
            command: command.into(),
            timeout: Duration::from_secs_f64(timeout_s.max(0.001)),
            cwd: None,
            env: Default::default(),
        }
    }

    pub fn cwd(mut self, cwd: Option<impl Into<PathBuf>>) -> Self {
        self.cwd = cwd.map(Into::into);
        self
    }
}

fn stamp(mut r: RunResult) -> RunResult {
    r.morph_version = Some(morph_version());
    r.host_fingerprint = Some(morph_profile::host::fingerprint());
    r
}

/// Applies profiles and runs commands. One controller may run many trials;
/// each run gets a fresh adapter that is cleaned up however the run ends.
pub struct Controller {
    pub platform: Platform,
    /// Explicit seed, else `MORPH_SEED`, else a fresh one per run (always
    /// recorded on the result, so any trial's loss pattern can be replayed).
    pub seed: Option<u64>,
    native: OnceLock<Option<Arc<dyn Native>>>,
}

impl Controller {
    pub fn new(force_proxy: bool) -> Self {
        let seed = std::env::var("MORPH_SEED")
            .ok()
            .and_then(|s| s.trim().parse().ok());
        Self {
            platform: default_platform(force_proxy),
            seed,
            native: OnceLock::new(),
        }
    }

    /// A controller with a given helper (or none), for tests and callers
    /// that manage the helper themselves.
    pub fn with_native(platform: Platform, native: Option<Arc<dyn Native>>) -> Self {
        let cell = OnceLock::new();
        let _ = cell.set(native);
        Self {
            platform,
            seed: None,
            native: cell,
        }
    }

    /// The helper, discovered on first need.
    fn native(&self) -> Option<Arc<dyn Native>> {
        self.native
            .get_or_init(|| {
                if self.platform == Platform::ProxyOnly {
                    None
                } else {
                    morph_shape::discover().map(|h| h as Arc<dyn Native>)
                }
            })
            .clone()
    }

    /// An adapter for planning (no helper is started just to plan).
    pub fn planning_adapter(&self) -> Adapter {
        Adapter::new(self.platform, self.native.get().cloned().flatten())
    }

    pub fn adapter_name(&self) -> &'static str {
        self.platform.adapter_name()
    }

    /// Run with no conditions applied: the experiment baseline.
    pub fn run_unconstrained(&self, spec: &RunSpec) -> RunResult {
        let exec = ExecSpec {
            command: spec.command.clone(),
            timeout: spec.timeout,
            cwd: spec.cwd.clone(),
            env_overrides: spec
                .env
                .iter()
                .map(|(k, v)| (k.clone(), Some(v.clone())))
                .collect(),
            ..ExecSpec::default()
        };
        match morph_exec::run(&exec) {
            Ok(r) => stamp(r),
            Err(e) => stamp(invalid_result(&spec.command, &e.to_string())),
        }
    }

    /// Apply `profile`, run the command once, and clean up.
    ///
    /// `process.timeout_s` overrides the spec's timeout; `max_processes` and
    /// `fd_limit` become POSIX rlimits. The result carries the seed, the
    /// profile hash, the adapter and its per-field fidelity.
    pub fn run(&self, profile: &EnvironmentProfile, spec: &RunSpec) -> RunResult {
        let mut timeout = spec.timeout;
        if let Some(t) = profile
            .field("process.timeout_s")
            .and_then(ProfileField::as_f64)
            .filter(|t| *t > 0.0)
        {
            timeout = Duration::from_secs_f64(t);
        }
        let seed = self.seed.unwrap_or_else(|| u64::from(rand::random::<u32>()));
        let wants_native = wants_native(profile);
        let mut adapter = Adapter::new(self.platform, if wants_native { self.native() } else { None });
        adapter.seed = Some(seed);

        if let Err(e) = apply_conditions(&mut adapter, profile) {
            let mut r = invalid_result(&spec.command, &format!("could not apply conditions: {e}"));
            r.seed = Some(seed);
            r.fidelity = adapter.fidelity();
            return stamp(r);
        }
        let mut env: std::collections::BTreeMap<String, Option<String>> = adapter
            .env_overrides()
            .into_iter()
            .map(|(k, v)| (k, Some(v)))
            .collect();
        env.entry("MORPH_SEED".into())
            .or_insert_with(|| Some(seed.to_string()));
        // What the user asked for wins over the adapter's own exports.
        for (k, v) in &profile.env_vars {
            env.insert(k.clone(), Some(v.clone()));
        }
        let limit = |path: &str| {
            profile
                .field(path)
                .and_then(ProfileField::as_f64)
                .filter(|v| *v > 0.0)
                .map(|v| v as u64)
        };
        let exec = ExecSpec {
            command: spec.command.clone(),
            env_overrides: env,
            timeout,
            cwd: spec.cwd.clone(),
            max_processes: limit("process.max_processes"),
            fd_limit: limit("process.fd_limit"),
            cgroup: adapter.delegated_cgroup(),
        };
        let outcome = if adapter.needs_attach() {
            let attach = |pid: u32| adapter.attach(pid);
            let mut hook = attach;
            morph_exec::run_with_hook(&exec, Some(&mut hook))
        } else {
            morph_exec::run(&exec)
        };
        let mut result = match outcome {
            Ok(r) => r,
            Err(e) => invalid_result(&spec.command, &e.to_string()),
        };
        result.seed = Some(seed);
        result.profile_hash = Some(profile.hash());
        result.adapter = Some(adapter.name().to_string());
        result.fidelity = adapter.fidelity();
        adapter.cleanup();
        stamp(result)
    }

    /// What this host would do for each field, without applying anything.
    pub fn plan(&self, profile: &EnvironmentProfile) -> Fidelity {
        self.planning_adapter().plan(profile)
    }
}

fn invalid_result(command: &str, message: &str) -> RunResult {
    RunResult {
        command: Some(command.to_string()),
        error_type: Some("SetupError".into()),
        error_message: Some(message.to_string()),
        stderr: message.to_string(),
        invalid: true,
        invalid_reason: Some(message.to_string()),
        passed: false,
        ..RunResult::outcome(2)
    }
}

fn requested(profile: &EnvironmentProfile, path: &str) -> bool {
    profile
        .field(path)
        .is_some_and(|f| f.status == FieldStatus::Requested && !f.value.is_null())
}

/// True when the run may need the helper: requested network shaping, or a
/// requested CPU quota or memory limit.
fn wants_native(profile: &EnvironmentProfile) -> bool {
    let net = profile.network.as_ref().is_some_and(|n| {
        n.latency_ms.as_f64().unwrap_or(0.0) > 0.0
            || n.packet_loss_percent.as_f64().unwrap_or(0.0) > 0.0
            || n.available.as_ref().is_some_and(|a| a.as_bool() == Some(false))
    });
    net || requested(profile, "cpu.quota_percent") || requested(profile, "memory.total_mb")
}

/// Hand every relevant condition to the adapter.
pub fn apply_conditions(adapter: &mut Adapter, profile: &EnvironmentProfile) -> std::io::Result<()> {
    if let Some(net) = &profile.network {
        let latency = net.latency_ms.as_f64().unwrap_or(0.0);
        let mut loss = net.packet_loss_percent.as_f64().unwrap_or(0.0);
        let bandwidth = net
            .bandwidth_mbps
            .as_ref()
            .and_then(ProfileField::as_f64)
            .filter(|b| *b > 0.0);
        let jitter = net
            .jitter_ms
            .as_ref()
            .and_then(ProfileField::as_f64)
            .filter(|j| *j > 0.0);
        // "Offline" is 100 % loss: every chunk stalls until the path is
        // declared dead and the connection is reset.
        if net.available.as_ref().is_some_and(|a| a.as_bool() == Some(false)) {
            loss = 100.0;
        }
        adapter.apply_network(latency, loss, bandwidth, jitter)?;
    }
    let cores = profile.cpu.cores.as_f64().filter(|c| *c > 0.0).map(|c| c as u64);
    let quota = profile.cpu.quota_percent.as_ref().and_then(ProfileField::as_f64);
    let memory = profile
        .memory
        .total_mb
        .as_f64()
        .filter(|m| *m > 0.0)
        .map(|m| m as u64);
    let enforce = requested(profile, "cpu.quota_percent") || requested(profile, "memory.total_mb");
    adapter.apply_resources(cores, quota, memory, enforce);
    adapter.apply_locale(profile.locale.locale.as_str(), profile.locale.timezone.as_str());
    Ok(())
}

/// A copy of `profile` with each field's status set to what this host can
/// really do: `reproduced`, `approximated` or `unavailable`.
pub fn reconcile_profile_statuses(profile: &EnvironmentProfile, report: &Fidelity) -> EnvironmentProfile {
    let mut updated = profile.clone();
    // OS and architecture: nothing applies them; they match the host or not.
    let same_os = updated.os.family.as_str().map(str::to_lowercase).as_deref()
        == Some(morph_profile::host::os_family());
    updated.os.family.status = if same_os {
        FieldStatus::Reproduced
    } else {
        FieldStatus::Unavailable
    };
    updated.os.version.status = if same_os {
        FieldStatus::Approximated
    } else {
        FieldStatus::Unavailable
    };
    updated.cpu.architecture.status =
        if updated.cpu.architecture.as_str() == Some(morph_profile::host::arch()) {
            FieldStatus::Reproduced
        } else {
            FieldStatus::Unavailable
        };
    for path in [
        "cpu.cores",
        "cpu.quota_percent",
        "memory.total_mb",
        "locale.locale",
        "locale.timezone",
        "network.latency_ms",
        "network.packet_loss_percent",
        "network.bandwidth_mbps",
    ] {
        let status = report
            .get(path)
            .and_then(|e| serde_json::from_value(serde_json::Value::String(e.status.clone())).ok());
        if let Some(field) = field_mut(&mut updated, path) {
            field.status = status.unwrap_or(FieldStatus::Unavailable);
        }
    }
    updated
}

fn field_mut<'a>(p: &'a mut EnvironmentProfile, path: &str) -> Option<&'a mut ProfileField> {
    match path {
        "cpu.cores" => Some(&mut p.cpu.cores),
        "cpu.quota_percent" => p.cpu.quota_percent.as_mut(),
        "memory.total_mb" => Some(&mut p.memory.total_mb),
        "locale.locale" => Some(&mut p.locale.locale),
        "locale.timezone" => Some(&mut p.locale.timezone),
        "network.latency_ms" => p.network.as_mut().map(|n| &mut n.latency_ms),
        "network.packet_loss_percent" => p.network.as_mut().map(|n| &mut n.packet_loss_percent),
        "network.bandwidth_mbps" => p.network.as_mut().and_then(|n| n.bandwidth_mbps.as_mut()),
        _ => None,
    }
}
