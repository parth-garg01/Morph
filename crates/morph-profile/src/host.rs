//! Facts about this host that more than one crate needs, spelled the way the
//! profile and the provenance fields expect them.

use std::sync::OnceLock;

use sha2::{Digest, Sha256};
use sysinfo::System;

/// `linux`, `darwin` or `windows` (the profile's `os.family` spelling).
pub fn os_family() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

/// The machine architecture as the OS names it: `arm64` on macOS, `AMD64`
/// on Windows, `x86_64` or `aarch64` on Linux.
pub fn arch() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "arm64",
        ("windows", "x86_64") => "AMD64",
        ("windows", "aarch64") => "ARM64",
        (_, a) => a,
    }
}

/// Logical processors.
pub fn logical_cpus() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}

/// Total physical RAM in MiB (truncated).
pub fn total_ram_mb() -> u64 {
    static RAM: OnceLock<u64> = OnceLock::new();
    *RAM.get_or_init(|| {
        let mut sys = System::new();
        sys.refresh_memory();
        sys.total_memory() / (1024 * 1024)
    })
}

/// A stable hash of (os, arch, logical cores, RAM MiB): the things that make
/// two results comparable. Deliberately excludes the hostname.
pub fn fingerprint() -> String {
    static FP: OnceLock<String> = OnceLock::new();
    FP.get_or_init(|| {
        let raw = format!(
            "{}|{}|{}|{}",
            os_family(),
            arch().to_lowercase(),
            logical_cpus(),
            total_ram_mb()
        );
        hex::encode(Sha256::digest(raw.as_bytes()))[..16].to_string()
    })
    .clone()
}
