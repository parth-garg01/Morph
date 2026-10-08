//! One run's conditions: what gets applied, how, and how faithfully.
//!
//! The network goes through the privileged helper when one is available
//! (`tc netem` on Linux, a dummynet pipe on macOS), and through the
//! user-space proxy otherwise. CPU and memory are enforced by a cgroup on
//! Linux (one the helper creates, or a delegated `MORPH_CGROUP_PATH`) and
//! carried as runtime hints elsewhere. Locale and timezone are environment
//! variables. Every field gets a fidelity entry saying what really happened.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use morph_shape_proto::{Capabilities, NetworkSpec, ResourceSpec};
use morph_types::pyfmt::float_repr;
use morph_types::{is_iana_timezone, EnvironmentProfile, Fidelity, FidelityEntry, FieldStatus};

use crate::hints::{
    cpu_hint_env, extend, memory_hint_env, no_native_side_effects, quota_hint_env, runtime_hint_detail, vars,
    PROXY_DETAIL,
};
use crate::journal;
use crate::locale::{to_posix_locale, windows_tz_value};
use crate::proxy::{Proxy, ProxyConfig};

/// Which host the adapter is written for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Linux,
    Macos,
    Windows,
    /// The proxy and hints only, on any host.
    ProxyOnly,
}

impl Platform {
    pub fn host() -> Self {
        if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::ProxyOnly
        }
    }

    /// The adapter name recorded in run provenance.
    pub fn adapter_name(self) -> &'static str {
        match self {
            Self::Linux => "LinuxAdapter",
            Self::Macos => "MacOSAdapter",
            Self::Windows => "WindowsAdapter",
            Self::ProxyOnly => "ProxyAdapter",
        }
    }
}

/// Why the helper did not apply something.
#[derive(Debug, Clone, PartialEq)]
pub enum NativeError {
    /// Another run is shaping the network right now.
    Busy(String),
    Failed(String),
}

/// The privileged helper, as the adapter sees it.
pub trait Native: Send + Sync {
    fn capabilities(&self) -> Capabilities;
    fn apply_network(&self, run_id: &str, spec: &NetworkSpec) -> Result<(String, String), NativeError>;
    fn apply_resources(&self, run_id: &str, spec: &ResourceSpec) -> Result<(String, String), NativeError>;
    fn attach(&self, run_id: &str, pid: u32) -> Result<(), String>;
    fn revert(&self, run_id: &str) -> Result<(), String>;
}

fn fid(status: FieldStatus, mechanism: &str, detail: impl Into<String>) -> FidelityEntry {
    FidelityEntry::new(status.as_str(), mechanism, detail)
}

/// Class-level claims: "this adapter has some mechanism for X".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassCaps {
    pub network: bool,
    pub cpu: bool,
    pub memory: bool,
    pub locale: bool,
}

pub struct Adapter {
    pub platform: Platform,
    pub seed: Option<u64>,
    run_id: String,
    native: Option<Arc<dyn Native>>,
    env: BTreeMap<String, String>,
    fidelity: Fidelity,
    proxy: Option<Proxy>,
    native_network: bool,
    native_cgroup: bool,
    delegated_cgroup: Option<PathBuf>,
    journal_entries: Vec<journal::StateEntry>,
}

impl Adapter {
    pub fn new(platform: Platform, native: Option<Arc<dyn Native>>) -> Self {
        let native = if no_native_side_effects() || platform == Platform::ProxyOnly {
            None
        } else {
            native
        };
        Self {
            platform,
            seed: None,
            run_id: format!("run-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
            native,
            env: BTreeMap::new(),
            fidelity: Fidelity::new(),
            proxy: None,
            native_network: false,
            native_cgroup: false,
            delegated_cgroup: None,
            journal_entries: Vec::new(),
        }
    }

    pub fn name(&self) -> &'static str {
        self.platform.adapter_name()
    }

    pub fn capabilities(&self) -> ClassCaps {
        let linux = self.platform == Platform::Linux;
        ClassCaps {
            network: true,
            cpu: linux,
            memory: linux,
            locale: true,
        }
    }

    fn native_caps(&self) -> Capabilities {
        self.native.as_ref().map(|n| n.capabilities()).unwrap_or_default()
    }

    fn native_network_mechanism(&self) -> Option<String> {
        let caps = self.native_caps();
        caps.network.then_some(caps.network_mechanism)
    }

    /// A delegated cgroup-v2 directory (`MORPH_CGROUP_PATH`) Morph may write
    /// to, created and handed over by the operator. Linux only.
    fn delegated_base(&self) -> Option<PathBuf> {
        if self.platform != Platform::Linux || no_native_side_effects() {
            return None;
        }
        let p = std::env::var("MORPH_CGROUP_PATH").ok()?.trim().to_string();
        let p = PathBuf::from(p);
        (!p.as_os_str().is_empty() && p.is_dir()).then_some(p)
    }

    fn note(&mut self, path: &str, status: FieldStatus, mechanism: &str, detail: impl Into<String>) {
        self.fidelity.insert(path.into(), fid(status, mechanism, detail));
    }

    // ---------------------------------------------------------------- network

    pub fn apply_network(
        &mut self,
        latency_ms: f64,
        loss_percent: f64,
        bandwidth_mbps: Option<f64>,
        jitter_ms: Option<f64>,
    ) -> std::io::Result<()> {
        if latency_ms <= 0.0 && loss_percent <= 0.0 {
            return Ok(());
        }
        if matches!(self.platform, Platform::Linux | Platform::Macos) {
            if let Some(native) = self.native.clone().filter(|n| n.capabilities().network) {
                let spec = NetworkSpec {
                    latency_ms,
                    packet_loss_percent: loss_percent,
                    bandwidth_mbps,
                    jitter_ms,
                };
                if let Ok((mechanism, detail)) = native.apply_network(&self.run_id, &spec) {
                    self.native_network = true;
                    let (lat, loss) = if self.platform == Platform::Linux {
                        (
                            "netem delay applied to the interface",
                            "netem loss applied to the interface",
                        )
                    } else {
                        ("loopback TCP shaped", "loopback TCP shaped")
                    };
                    let _ = detail;
                    self.note("network.latency_ms", FieldStatus::Reproduced, &mechanism, lat);
                    self.note(
                        "network.packet_loss_percent",
                        FieldStatus::Reproduced,
                        &mechanism,
                        loss,
                    );
                    if bandwidth_mbps.is_some_and(|b| b > 0.0) {
                        let d = if self.platform == Platform::Linux {
                            "netem rate"
                        } else {
                            "pipe bw"
                        };
                        self.note("network.bandwidth_mbps", FieldStatus::Reproduced, &mechanism, d);
                    }
                    if jitter_ms.is_some_and(|j| j > 0.0) {
                        self.note(
                            "network.jitter_ms",
                            FieldStatus::Reproduced,
                            &mechanism,
                            "per-packet delay variation",
                        );
                    }
                    return Ok(());
                }
            }
        }
        self.apply_proxy(latency_ms, loss_percent, bandwidth_mbps, jitter_ms)
    }

    fn apply_proxy(
        &mut self,
        latency_ms: f64,
        loss_percent: f64,
        bandwidth_mbps: Option<f64>,
        jitter_ms: Option<f64>,
    ) -> std::io::Result<()> {
        // The hand-off for targets that host their own localhost server: they
        // read these and front their server with the same proxy in-process.
        self.env
            .insert("MORPH_NET_LATENCY_MS".into(), float_repr(latency_ms));
        self.env
            .insert("MORPH_NET_PACKET_LOSS_PCT".into(), float_repr(loss_percent));
        let bandwidth_kbps = bandwidth_mbps.filter(|b| *b > 0.0).map(|b| b * 1000.0);
        if let Some(kbps) = bandwidth_kbps {
            self.env
                .insert("MORPH_NET_BANDWIDTH_KBPS".into(), float_repr(kbps));
        }
        if let Some(j) = jitter_ms.filter(|j| *j > 0.0) {
            self.env.insert("MORPH_NET_JITTER_MS".into(), float_repr(j));
        }
        if let Some(seed) = self.seed {
            self.env.insert("MORPH_SEED".into(), seed.to_string());
        }
        let cfg = ProxyConfig {
            latency_ms,
            packet_loss_percent: loss_percent,
            bandwidth_kbps,
            jitter_ms: jitter_ms.unwrap_or(0.0),
            seed: self.seed,
            ..ProxyConfig::new(80)
        };
        match Proxy::start(cfg) {
            Ok(proxy) => {
                self.env
                    .insert("MORPH_PROXY_PORT".into(), proxy.port().to_string());
                self.env.insert("MORPH_PROXY_HOST".into(), "127.0.0.1".into());
                self.env.insert("MORPH_UPSTREAM_PORT".into(), "80".into());
                self.proxy = Some(proxy);
                for f in ["network.latency_ms", "network.packet_loss_percent"] {
                    self.note(f, FieldStatus::Approximated, "user-space proxy", PROXY_DETAIL);
                }
                if bandwidth_kbps.is_some() {
                    self.note(
                        "network.bandwidth_mbps",
                        FieldStatus::Approximated,
                        "user-space proxy",
                        format!("{PROXY_DETAIL} (token bucket)"),
                    );
                }
                if jitter_ms.is_some_and(|j| j > 0.0) {
                    self.note(
                        "network.jitter_ms",
                        FieldStatus::Approximated,
                        "user-space proxy",
                        PROXY_DETAIL,
                    );
                }
                Ok(())
            }
            Err(e) => {
                for f in ["network.latency_ms", "network.packet_loss_percent"] {
                    self.note(
                        f,
                        FieldStatus::Unavailable,
                        "none",
                        "proxy failed to start; MORPH_NET_* hint only",
                    );
                }
                Err(e)
            }
        }
    }

    // ------------------------------------------------------------- cpu, memory

    /// Apply CPU and memory limits. `enforce` allows a cgroup (the helper's
    /// or a delegated one); without it only runtime hints are exported. The
    /// runtime enforces requested values, never ones captured from a host.
    pub fn apply_resources(
        &mut self,
        max_cores: Option<u64>,
        quota_percent: Option<f64>,
        memory_mb: Option<u64>,
        enforce: bool,
    ) {
        if let Some(cores) = max_cores.filter(|c| *c > 0) {
            let h = cpu_hint_env(cores);
            let detail = runtime_hint_detail(&vars(&h));
            extend(&mut self.env, h);
            self.note("cpu.cores", FieldStatus::Approximated, "runtime hints", detail);
        }
        let quota = quota_percent.filter(|q| *q > 0.0);
        let memory = memory_mb.filter(|m| *m > 0);
        if quota.is_none() && memory.is_none() {
            return;
        }

        // 1. A per-run cgroup from the helper (Linux, root).
        if enforce && self.platform == Platform::Linux {
            if let Some(native) = self.native.clone().filter(|n| n.capabilities().cgroups) {
                let spec = ResourceSpec {
                    cpu_quota_percent: quota,
                    memory_mb: memory,
                };
                if let Ok((_, detail)) = native.apply_resources(&self.run_id, &spec) {
                    self.native_cgroup = true;
                    if quota.is_some() {
                        self.note(
                            "cpu.quota_percent",
                            FieldStatus::Reproduced,
                            "cgroup v2 cpu.max",
                            detail.clone(),
                        );
                    }
                    if memory.is_some() {
                        self.note(
                            "memory.total_mb",
                            FieldStatus::Reproduced,
                            "cgroup v2 memory.max",
                            detail,
                        );
                    }
                    return;
                }
            }
        }

        // 2. A delegated cgroup the child joins itself.
        if let Some(base) = self.delegated_base().filter(|_| enforce) {
            let mut cpu_ok = quota.is_none();
            if let Some(q) = quota {
                let period = 100_000u64;
                let quota_us = (period as f64 * q / 100.0) as u64;
                cpu_ok = self.write_cgroup(
                    &base,
                    "cpu.max",
                    format!("{quota_us} {period}"),
                    "max 100000",
                    format!("cpu.max={}% in {}", float_repr(q), base.display()),
                );
            }
            let mut mem_ok = memory.is_none();
            if let Some(m) = memory {
                mem_ok = self.write_cgroup(
                    &base,
                    "memory.max",
                    (m * 1024 * 1024).to_string(),
                    "max",
                    format!("memory.max={m}MB in {}", base.display()),
                );
            }
            if quota.is_some() && cpu_ok {
                self.note(
                    "cpu.quota_percent",
                    FieldStatus::Reproduced,
                    "cgroup v2 cpu.max",
                    format!("child joins {}", base.display()),
                );
            }
            if memory.is_some() && mem_ok {
                self.note(
                    "memory.total_mb",
                    FieldStatus::Reproduced,
                    "cgroup v2 memory.max",
                    format!("child joins {}", base.display()),
                );
            }
            if (quota.is_some() && cpu_ok) || (memory.is_some() && mem_ok) {
                self.delegated_cgroup = Some(base);
            }
            if cpu_ok && mem_ok {
                return;
            }
            // Whatever failed falls through to hints below.
            if let Some(q) = quota.filter(|_| !cpu_ok) {
                self.quota_hint(q);
            }
            if let Some(m) = memory.filter(|_| !mem_ok) {
                self.memory_hint(m);
            }
            return;
        }

        // 3. Hints only.
        if let Some(q) = quota {
            self.quota_hint(q);
        }
        if let Some(m) = memory {
            self.memory_hint(m);
        }
    }

    fn hint_suffix(&self, memory: bool) -> &'static str {
        match (self.platform, memory) {
            (Platform::Linux, _) => "; set MORPH_CGROUP_PATH to a writable cgroup to enforce it",
            (Platform::Macos, false) => "; macOS has no cgroups, a Linux worker enforces it",
            (Platform::Macos, true) => "; macOS has no per-process cap, a Linux worker enforces it",
            (Platform::ProxyOnly, false) => "; the demo corpus throttles itself from it",
            _ => "",
        }
    }

    fn quota_hint(&mut self, q: f64) {
        extend(&mut self.env, quota_hint_env(q));
        let detail = format!(
            "{}{}",
            runtime_hint_detail("MORPH_CPU_QUOTA_PERCENT"),
            self.hint_suffix(false)
        );
        self.note(
            "cpu.quota_percent",
            FieldStatus::Approximated,
            "runtime hints",
            detail,
        );
    }

    fn memory_hint(&mut self, m: u64) {
        let h = memory_hint_env(m);
        let detail = format!("{}{}", runtime_hint_detail(&vars(&h)), self.hint_suffix(true));
        extend(&mut self.env, h);
        self.note(
            "memory.total_mb",
            FieldStatus::Approximated,
            "runtime hints",
            detail,
        );
    }

    fn write_cgroup(
        &mut self,
        base: &std::path::Path,
        file: &str,
        value: String,
        restore: &str,
        detail: String,
    ) -> bool {
        let path = base.join(file);
        let dir = journal::state_dir();
        let entry = journal::record(
            &dir,
            "cgroup",
            detail,
            None,
            Some(journal::Restore {
                path: path.display().to_string(),
                value: restore.into(),
            }),
        );
        if std::fs::write(&path, value).is_err() {
            journal::forget(&dir, &entry.id);
            return false;
        }
        self.journal_entries.push(entry);
        true
    }

    // ------------------------------------------------------------------ locale

    pub fn apply_locale(&mut self, locale: Option<&str>, timezone: Option<&str>) {
        let windows = self.platform == Platform::Windows;
        if let Some(l) = locale.filter(|l| !l.is_empty()) {
            let posix = to_posix_locale(l);
            self.env.insert("LC_ALL".into(), posix.clone());
            self.env.insert("LANG".into(), posix);
            if windows {
                self.note("locale.locale", FieldStatus::Approximated, "env",
                    "LC_ALL/LANG exported, but the MSVC CRT ignores them; only targets that read the variables themselves honour it");
            } else {
                self.note(
                    "locale.locale",
                    FieldStatus::Reproduced,
                    "env",
                    "LC_ALL/LANG exported to the child",
                );
            }
        }
        let Some(tz) = timezone.filter(|t| !t.is_empty()) else {
            return;
        };
        if windows {
            // The MSVC CRT misparses an IANA name: export the zone's current
            // offset in its own syntax, and the IANA name as MORPH_TZ.
            match windows_tz_value(tz) {
                Some(posix) => {
                    self.env.insert("TZ".into(), posix.clone());
                    self.env.insert("MORPH_TZ".into(), tz.into());
                    self.note(
                        "locale.timezone",
                        FieldStatus::Approximated,
                        "env",
                        format!(
                            "TZ={posix} (the zone's current UTC offset; DST transitions are not reproduced)"
                        ),
                    );
                }
                None => self.note(
                    "locale.timezone",
                    FieldStatus::Unavailable,
                    "",
                    format!("'{tz}' is not an IANA zone name; TZ left untouched"),
                ),
            }
            return;
        }
        self.env.insert("TZ".into(), tz.into());
        if is_iana_timezone(tz) {
            self.note(
                "locale.timezone",
                FieldStatus::Reproduced,
                "env",
                "TZ exported (IANA zone)",
            );
        } else {
            self.note(
                "locale.timezone",
                FieldStatus::Approximated,
                "env",
                format!("TZ='{tz}' is not an IANA zone name; libc will treat it as UTC"),
            );
        }
    }

    // ------------------------------------------------------------- read back

    pub fn env_overrides(&self) -> BTreeMap<String, String> {
        self.env.clone()
    }

    pub fn fidelity(&self) -> Fidelity {
        self.fidelity.clone()
    }

    /// The delegated cgroup the child joins itself, if one is in use.
    pub fn delegated_cgroup(&self) -> Option<PathBuf> {
        self.delegated_cgroup.clone()
    }

    /// True when the child must be attached to the helper's cgroup before it
    /// runs (see `morph_exec::run_with_hook`).
    pub fn needs_attach(&self) -> bool {
        self.native_cgroup
    }

    pub fn attach(&self, pid: u32) -> Result<(), String> {
        match &self.native {
            Some(n) if self.native_cgroup => n.attach(&self.run_id, pid),
            _ => Ok(()),
        }
    }

    pub fn proxy(&self) -> Option<&Proxy> {
        self.proxy.as_ref()
    }

    /// Undo everything. Idempotent.
    pub fn cleanup(&mut self) {
        if let Some(p) = self.proxy.take() {
            p.stop();
        }
        if self.native_network || self.native_cgroup {
            if let Some(n) = &self.native {
                let _ = n.revert(&self.run_id);
            }
        }
        let dir = journal::state_dir();
        for e in self.journal_entries.drain(..) {
            if let Some(r) = &e.restore {
                let _ = std::fs::write(&r.path, &r.value);
            }
            journal::forget(&dir, &e.id);
        }
        self.native_network = false;
        self.native_cgroup = false;
        self.delegated_cgroup = None;
        self.env.clear();
        self.fidelity.clear();
    }

    // -------------------------------------------------------------------- plan

    /// Predict the fidelity for `profile` without applying anything.
    pub fn plan(&self, profile: &EnvironmentProfile) -> Fidelity {
        let windows = self.platform == Platform::Windows;
        let mut out = plan_proxy_path(profile, windows);
        if let Some(mech) = self
            .native_network_mechanism()
            .filter(|_| matches!(self.platform, Platform::Linux | Platform::Macos))
        {
            let detail = if self.platform == Platform::Linux {
                "netem on the interface"
            } else {
                "loopback TCP shaped"
            };
            for (path, entry) in out.iter_mut() {
                if path.starts_with("network.") {
                    *entry = fid(FieldStatus::Reproduced, &mech, detail);
                }
            }
        }
        if self.platform == Platform::Linux {
            let helper_cg = self.native_caps().cgroups;
            if helper_cg {
                out.insert(
                    "memory.total_mb".into(),
                    fid(
                        FieldStatus::Reproduced,
                        "cgroup v2 memory.max",
                        "per-run cgroup created by morph-shaperd",
                    ),
                );
                out.insert(
                    "cpu.quota_percent".into(),
                    fid(
                        FieldStatus::Reproduced,
                        "cgroup v2 cpu.max",
                        "per-run cgroup created by morph-shaperd",
                    ),
                );
            } else if let Some(base) = self.delegated_base() {
                let b = base.display().to_string();
                out.insert(
                    "memory.total_mb".into(),
                    fid(FieldStatus::Reproduced, "cgroup v2 memory.max", b.clone()),
                );
                out.insert(
                    "cpu.quota_percent".into(),
                    fid(FieldStatus::Reproduced, "cgroup v2 cpu.max", b),
                );
            } else {
                let hint = "; set MORPH_CGROUP_PATH to a writable cgroup to enforce it";
                out.insert(
                    "memory.total_mb".into(),
                    fid(
                        FieldStatus::Approximated,
                        "runtime hints",
                        format!("{}{hint}", runtime_hint_detail(&vars(&memory_hint_env(1)))),
                    ),
                );
                out.insert(
                    "cpu.quota_percent".into(),
                    fid(
                        FieldStatus::Approximated,
                        "runtime hints",
                        format!("{}{hint}", runtime_hint_detail("MORPH_CPU_QUOTA_PERCENT")),
                    ),
                );
            }
            out.insert(
                "cpu.cores".into(),
                fid(
                    FieldStatus::Approximated,
                    "runtime hints",
                    runtime_hint_detail(&vars(&cpu_hint_env(1))),
                ),
            );
        }
        out
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn wants_network(profile: &EnvironmentProfile) -> bool {
    let Some(net) = &profile.network else { return false };
    let lat = net.latency_ms.as_f64().unwrap_or(0.0);
    let loss = net.packet_loss_percent.as_f64().unwrap_or(0.0);
    let offline = net.available.as_ref().is_some_and(|a| a.as_bool() == Some(false));
    lat > 0.0 || loss > 0.0 || offline
}

/// The prediction shared by every adapter whose network path is the proxy.
pub fn plan_proxy_path(profile: &EnvironmentProfile, windows: bool) -> Fidelity {
    let mut out = Fidelity::new();
    if wants_network(profile) {
        for f in ["network.latency_ms", "network.packet_loss_percent"] {
            out.insert(
                f.into(),
                fid(FieldStatus::Approximated, "user-space proxy", PROXY_DETAIL),
            );
        }
        if profile
            .field("network.bandwidth_mbps")
            .and_then(|f| f.as_f64())
            .is_some_and(|b| b != 0.0)
        {
            out.insert(
                "network.bandwidth_mbps".into(),
                fid(
                    FieldStatus::Approximated,
                    "user-space proxy",
                    format!("{PROXY_DETAIL} (token bucket)"),
                ),
            );
        }
    } else if profile.network.is_some() {
        // Nothing requested: nothing to reproduce, and saying so is accurate.
        for f in ["network.latency_ms", "network.packet_loss_percent"] {
            out.insert(
                f.into(),
                fid(FieldStatus::Reproduced, "none needed", "no shaping requested"),
            );
        }
    }
    out.insert(
        "cpu.cores".into(),
        fid(
            FieldStatus::Approximated,
            "runtime hints",
            runtime_hint_detail(&vars(&cpu_hint_env(1))),
        ),
    );
    if profile
        .field("cpu.quota_percent")
        .and_then(|f| f.as_f64())
        .is_some_and(|q| q != 0.0)
    {
        out.insert(
            "cpu.quota_percent".into(),
            fid(
                FieldStatus::Approximated,
                "runtime hints",
                runtime_hint_detail("MORPH_CPU_QUOTA_PERCENT"),
            ),
        );
    }
    out.insert(
        "memory.total_mb".into(),
        fid(
            FieldStatus::Approximated,
            "runtime hints",
            runtime_hint_detail(&vars(&memory_hint_env(1))),
        ),
    );
    if windows {
        out.insert(
            "locale.locale".into(),
            fid(
                FieldStatus::Approximated,
                "env",
                "LC_ALL exported; the MSVC CRT ignores it",
            ),
        );
        out.insert(
            "locale.timezone".into(),
            fid(
                FieldStatus::Approximated,
                "env",
                "TZ exported; the MSVC CRT ignores IANA names",
            ),
        );
    } else {
        out.insert(
            "locale.locale".into(),
            fid(FieldStatus::Reproduced, "env", "LC_ALL/LANG exported"),
        );
        let tz = profile.locale.timezone.as_str().unwrap_or("").to_string();
        let entry = if is_iana_timezone(&tz) {
            fid(FieldStatus::Reproduced, "env", "TZ exported (IANA zone)")
        } else {
            fid(
                FieldStatus::Approximated,
                "env",
                format!("TZ='{tz}' is not an IANA zone; libc treats it as UTC"),
            )
        };
        out.insert("locale.timezone".into(), entry);
    }
    out
}
