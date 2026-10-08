//! Can this host satisfy the profile, and if not, would a bigger one?
//!
//! Morph never fakes hardware equivalence. A shortfall a larger machine
//! fixes (RAM, cores, OS, architecture) justifies a worker; a limit no
//! machine fixes stays reported honestly. Software conditions (locale,
//! timezone, network shaping) are the adapters' business, not shortfalls.

use morph_types::{EnvironmentProfile, ProfileField};
use serde::Serialize;

/// Requested RAM may exceed the host's by this fraction (capture rounding).
pub const MEMORY_TOLERANCE: f64 = 0.02;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shortfall {
    pub field_path: String,
    pub requested: serde_json::Value,
    pub available: serde_json::Value,
    pub detail: String,
}

impl std::fmt::Display for Shortfall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let show = |v: &serde_json::Value| morph_types::pyfmt::py_str(v);
        write!(
            f,
            "{}: requested {}, host has {}",
            self.field_path,
            show(&self.requested),
            show(&self.available)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HostCapability {
    pub total_memory_mb: u64,
    pub logical_cores: usize,
    pub architecture: String,
    pub os_family: String,
    pub shortfalls: Vec<Shortfall>,
}

impl HostCapability {
    pub fn reproducible_locally(&self) -> bool {
        self.shortfalls.is_empty()
    }

    pub fn summary(&self) -> String {
        if self.reproducible_locally() {
            "profile fits this host".into()
        } else {
            self.shortfalls
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        }
    }
}

fn arch_family(a: &str) -> &str {
    match a.trim().to_lowercase().as_str() {
        "x86_64" | "amd64" | "x64" => "x86_64",
        "arm64" | "aarch64" => "arm64",
        _ => "",
    }
}

pub fn same_arch(requested: &str, actual: &str) -> bool {
    let (r, a) = (requested.trim().to_lowercase(), actual.trim().to_lowercase());
    r == a || (!arch_family(&r).is_empty() && arch_family(&r) == arch_family(&a))
}

pub fn same_os(requested: &str, actual: &str) -> bool {
    let norm = |s: &str| match s.trim().to_lowercase().as_str() {
        "darwin" | "macos" | "mac" | "osx" => "darwin".to_string(),
        "windows" | "win32" | "win" => "windows".to_string(),
        other => other.to_string(),
    };
    norm(requested) == norm(actual)
}

/// Compare `profile` with this machine's physical resources.
pub fn assess_locally(profile: &EnvironmentProfile) -> HostCapability {
    use morph_profile::host;
    let mut cap = HostCapability {
        total_memory_mb: host::total_ram_mb(),
        logical_cores: host::logical_cpus(),
        architecture: host::arch().to_string(),
        os_family: host::os_family().to_string(),
        shortfalls: Vec::new(),
    };
    let short = |path: &str, req: serde_json::Value, avail: serde_json::Value, detail: &str| Shortfall {
        field_path: path.into(),
        requested: req,
        available: avail,
        detail: detail.into(),
    };
    if let Some(mb) = profile
        .memory
        .total_mb
        .as_f64()
        .map(|m| m as u64)
        .filter(|m| *m > 0)
    {
        if mb as f64 > cap.total_memory_mb as f64 * (1.0 + MEMORY_TOLERANCE) {
            cap.shortfalls.push(short(
                "memory.total_mb",
                mb.into(),
                cap.total_memory_mb.into(),
                "a host with less RAM cannot be made to behave like one with more",
            ));
        }
    }
    if let Some(q) = profile.cpu.quota_percent.as_ref().and_then(ProfileField::as_f64) {
        if q < 100.0 && !same_os("linux", &cap.os_family) {
            cap.shortfalls.push(short(
                "cpu.quota_percent",
                q.into(),
                100.0.into(),
                "CPU quota throttling needs cgroups, which only Linux has",
            ));
        }
    }
    if let Some(cores) = profile.cpu.cores.as_f64().map(|c| c as usize).filter(|c| *c > 0) {
        if cores > cap.logical_cores {
            cap.shortfalls.push(short(
                "cpu.cores",
                cores.into(),
                cap.logical_cores.into(),
                "cores can be taken away from a process, not added",
            ));
        }
    }
    if let Some(arch) = profile
        .cpu
        .architecture
        .as_str()
        .map(str::trim)
        .filter(|a| !a.is_empty())
    {
        if !same_arch(arch, &cap.architecture) {
            cap.shortfalls.push(short(
                "cpu.architecture",
                arch.into(),
                cap.architecture.clone().into(),
                "a different instruction set needs a machine that has it",
            ));
        }
    }
    if let Some(os) = profile
        .os
        .family
        .as_str()
        .map(str::trim)
        .filter(|o| !o.is_empty())
    {
        if !same_os(os, &cap.os_family) {
            cap.shortfalls.push(short(
                "os.family",
                os.into(),
                cap.os_family.clone().into(),
                "Morph does not turn one OS into another",
            ));
        }
    }
    cap
}
