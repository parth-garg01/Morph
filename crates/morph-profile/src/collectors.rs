//! One collector per profile section. Each reads only what an application can
//! actually see and marks every value `captured`.

use std::path::Path;
use std::process::Command;

use morph_types::{
    is_iana_timezone, CpuInfo, FieldStatus, FilesystemInfo, LocaleInfo, MemoryInfo, NetworkInfo, OsInfo,
    ProcessInfo, ProfileField,
};
use serde_json::Value;
use sysinfo::{CpuRefreshKind, Disks, RefreshKind, System};

use crate::host;

fn cap(v: impl Into<Value>) -> ProfileField {
    ProfileField::captured(v)
}

pub fn collect_os() -> OsInfo {
    let family = host::os_family();
    // Linux: the distribution version ("24.04"), not the kernel; macOS: the
    // product version ("15.1"); Windows: the release.
    let version = System::os_version()
        .or_else(System::kernel_version)
        .unwrap_or_default();
    let kernel = System::kernel_version().unwrap_or_default();
    OsInfo {
        family: cap(family),
        version: cap(version),
        kernel_version: Some(cap(kernel)),
    }
}

pub fn collect_cpu() -> CpuInfo {
    let sys = System::new_with_specifics(
        RefreshKind::nothing().with_cpu(CpuRefreshKind::nothing().with_frequency()),
    );
    let logical = host::logical_cpus();
    let physical = sys.physical_core_count().unwrap_or(logical);
    let clock = sys.cpus().iter().map(|c| c.frequency()).max().filter(|f| *f > 0);
    CpuInfo {
        architecture: cap(host::arch()),
        cores: cap(physical),
        logical_processors: cap(logical),
        clock_mhz: Some(cap(clock.map(Value::from).unwrap_or(Value::Null))),
        quota_percent: Some(cap(100.0)),
    }
}

pub fn collect_memory() -> MemoryInfo {
    let mut sys = System::new();
    sys.refresh_memory();
    let mib = |b: u64| ((b as f64) / (1024.0 * 1024.0)).round() as u64;
    let total = sys.total_memory();
    let pressure = if total > 0 {
        sys.used_memory() as f64 / total as f64 * 100.0
    } else {
        0.0
    };
    MemoryInfo {
        total_mb: cap(mib(total)),
        swap_mb: Some(cap(mib(sys.total_swap()))),
        pressure_percent: Some(cap((pressure * 10.0).round() / 10.0)),
    }
}

/// `ll_CC[.encoding][@modifier]`; rejects the bare `UTF-8` macOS terminals
/// put in `LC_CTYPE`.
fn is_posix_locale(s: &str) -> bool {
    let (rest, modifier) = s.split_once('@').map_or((s, None), |(a, b)| (a, Some(b)));
    if modifier.is_some_and(|m| m.is_empty() || !m.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
        return false;
    }
    let (name, enc) = rest.split_once('.').map_or((rest, None), |(a, b)| (a, Some(b)));
    let (lang, region) = name.split_once('_').map_or((name, None), |(a, b)| (a, Some(b)));
    (2..=3).contains(&lang.len())
        && lang.chars().all(|c| c.is_ascii_lowercase())
        && region.is_none_or(|r| r.len() == 2 && r.chars().all(|c| c.is_ascii_uppercase()))
        && enc.is_none_or(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

fn apple_locale() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = Command::new("defaults")
        .args(["read", "-g", "AppleLocale"])
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    is_posix_locale(&name).then_some(name)
}

/// The user's regional format on Windows as a BCP-47 tag (`en-IN`): the
/// locale that number, date and currency formatting follow, and what the C
/// runtime's `setlocale(LC_ALL, "")` selects. `sys_locale` reports the display
/// language instead, which is a separate setting.
#[cfg(windows)]
fn windows_user_locale() -> Option<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultLocaleName(name: *mut u16, len: i32) -> i32;
    }
    // LOCALE_NAME_MAX_LENGTH, terminator included.
    let mut buf = [0u16; 85];
    #[allow(unsafe_code)]
    // SAFETY: the buffer is valid for `len` UTF-16 units and the call writes
    // at most that many, returning the count including the terminator.
    let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    (n > 1).then(|| String::from_utf16_lossy(&buf[..n as usize - 1]))
}

/// The locale a child would inherit, as a POSIX name, and its BCP-47 tag.
fn locale_pair() -> (String, String) {
    #[cfg(windows)]
    if let Some(tag) = windows_user_locale().or_else(sys_locale::get_locale) {
        let (lang, region) = tag.split_once('-').unwrap_or((&tag, ""));
        let posix = if region.is_empty() {
            format!("{}.UTF-8", lang.to_lowercase())
        } else {
            format!("{}_{}.UTF-8", lang.to_lowercase(), region.to_uppercase())
        };
        return (posix, tag);
    }
    let mut posix = None;
    for var in ["LC_ALL", "LC_CTYPE", "LANG"] {
        let value = std::env::var(var).unwrap_or_default();
        let value = value.trim();
        if !value.is_empty() && value != "C" && value != "POSIX" && is_posix_locale(value) {
            posix = Some(if value.contains('.') {
                value.to_string()
            } else {
                format!("{value}.UTF-8")
            });
            break;
        }
    }
    let posix = posix
        .or_else(|| apple_locale().map(|a| format!("{a}.UTF-8")))
        .or_else(|| {
            sys_locale::get_locale()
                .map(|t| t.replace('-', "_"))
                .filter(|n| is_posix_locale(n))
                .map(|n| format!("{n}.UTF-8"))
        })
        .unwrap_or_else(|| "en_US.UTF-8".into());
    let base = posix
        .split('.')
        .next()
        .unwrap_or("")
        .split('@')
        .next()
        .unwrap_or("");
    let tag = if base.is_empty() || base == "C" || base == "POSIX" {
        "en-US".into()
    } else {
        base.replace('_', "-")
    };
    (posix, tag)
}

fn iana_from_localtime_symlink() -> Option<String> {
    let target = std::fs::read_link("/etc/localtime").ok()?;
    let target = target.to_string_lossy();
    let idx = target.rfind("zoneinfo/")?;
    let name = target[idx + "zoneinfo/".len()..].trim_matches('/');
    (!name.is_empty()).then(|| name.to_string())
}

/// An IANA zone when one can be proven (`captured`), else an abbreviation
/// marked `approximated`: a child cannot interpret "IST" as anything but UTC.
fn timezone() -> (String, FieldStatus) {
    let env_tz = std::env::var("TZ")
        .unwrap_or_default()
        .trim()
        .trim_start_matches(':')
        .to_string();
    let candidates = [
        Some(env_tz),
        iana_time_zone::get_timezone().ok(),
        iana_from_localtime_symlink(),
        std::fs::read_to_string("/etc/timezone")
            .ok()
            .map(|s| s.trim().to_string()),
    ];
    for name in candidates.into_iter().flatten() {
        if !name.is_empty() && is_iana_timezone(&name) {
            return (name, FieldStatus::Captured);
        }
    }
    ("UTC".into(), FieldStatus::Approximated)
}

pub fn collect_locale() -> LocaleInfo {
    let (posix, tag) = locale_pair();
    let (tz, tz_status) = timezone();
    LocaleInfo {
        locale: cap(posix),
        timezone: ProfileField::new(tz, tz_status),
        language_tag: Some(cap(tag)),
    }
}

/// The filesystem type of the longest mount point above `path`.
fn fstype_for(path: &Path) -> Option<String> {
    let disks = Disks::new_with_refreshed_list();
    disks
        .list()
        .iter()
        .filter(|d| path.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.file_system().to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

fn free_mb(path: &Path) -> Option<u64> {
    let disks = Disks::new_with_refreshed_list();
    disks
        .list()
        .iter()
        .filter(|d| path.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| ((d.available_space() as f64) / (1024.0 * 1024.0)).round() as u64)
}

fn case_sensitive() -> bool {
    let Ok(dir) = tempfile::tempdir() else { return true };
    let probe = dir.path().join("morph_case_probe");
    if std::fs::write(&probe, "x").is_err() {
        return true;
    }
    !dir.path().join("MORPH_CASE_PROBE").exists()
}

pub fn collect_filesystem() -> FilesystemInfo {
    let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
    FilesystemInfo {
        case_sensitive: cap(case_sensitive()),
        filesystem_type: fstype_for(&cwd).map(cap),
        read_only: Some(cap(false)),
        disk_space_limit_mb: Some(cap(free_mb(&cwd).unwrap_or(0))),
        disk_read_latency_ms: Some(cap(0.0)),
        disk_write_latency_ms: Some(cap(0.0)),
    }
}

/// The host's own link: no added latency or loss. The connection type and
/// speed come from the first non-loopback interface the OS reports.
pub fn collect_network() -> NetworkInfo {
    let (conn_type, speed) = link_type_and_speed();
    NetworkInfo {
        latency_ms: cap(0.0),
        packet_loss_percent: cap(0.0),
        bandwidth_mbps: Some(cap(speed)),
        jitter_ms: Some(cap(0.0)),
        available: Some(cap(true)),
        connection_type: Some(cap(conn_type)),
    }
}

/// Medium and link speed (Mbit/s) of the adapter that carries the default
/// route, or of the first adapter that is up when none has a gateway.
/// Loopback and tunnel adapters are skipped, and so are virtual switches such
/// as the WSL one in practice, because they have no gateway.
#[cfg(windows)]
#[allow(unsafe_code)]
fn windows_link() -> Option<(&'static str, f64)> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH};
    const AF_UNSPEC: u32 = 0;
    // Skip anycast, multicast and DNS lists; include gateways.
    const FLAGS: u32 = 0x2 | 0x4 | 0x8 | 0x80;
    const ERROR_BUFFER_OVERFLOW: u32 = 111;
    const IF_OPER_STATUS_UP: i32 = 1;
    const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
    const IF_TYPE_IEEE80211: u32 = 71;
    const IF_TYPE_TUNNEL: u32 = 131;

    // u64 elements keep the buffer aligned for the adapter records.
    let mut buf = vec![0u64; 4096];
    for _ in 0..3 {
        let mut size = (buf.len() * 8) as u32;
        // SAFETY: `buf` is writable for `size` bytes and aligned for
        // IP_ADAPTER_ADDRESSES_LH; the call writes a linked list inside it.
        let rc = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC,
                FLAGS,
                std::ptr::null(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if rc == ERROR_BUFFER_OVERFLOW {
            buf = vec![0u64; size as usize / 8 + 1];
            continue;
        }
        if rc != 0 {
            return None;
        }
        let mut fallback = None;
        let mut next = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        while !next.is_null() {
            // SAFETY: `next` is the list head or a `Next` pointer the call
            // wrote, both inside `buf`, which outlives this loop.
            let adapter = unsafe { &*next };
            next = adapter.Next;
            let skip = [IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL].contains(&adapter.IfType);
            if adapter.OperStatus != IF_OPER_STATUS_UP || skip {
                continue;
            }
            let kind = if adapter.IfType == IF_TYPE_IEEE80211 {
                "wifi"
            } else {
                "ethernet"
            };
            // Bits per second; 0 or all ones when the driver does not know.
            let bps = adapter.TransmitLinkSpeed;
            let mbps = if bps == 0 || bps == u64::MAX {
                1000.0
            } else {
                (bps as f64 / 1e6).round()
            };
            if !adapter.FirstGatewayAddress.is_null() {
                return Some((kind, mbps));
            }
            fallback.get_or_insert((kind, mbps));
        }
        return fallback;
    }
    None
}

fn link_type_and_speed() -> (&'static str, f64) {
    #[cfg(windows)]
    if let Some(link) = windows_link() {
        return link;
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = std::fs::read_dir("/sys/class/net") {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_lowercase();
                if name == "lo" {
                    continue;
                }
                let up = std::fs::read_to_string(e.path().join("operstate")).is_ok_and(|s| s.trim() == "up");
                if !up {
                    continue;
                }
                let wifi = e.path().join("wireless").exists() || name.starts_with("wl");
                let speed = std::fs::read_to_string(e.path().join("speed"))
                    .ok()
                    .and_then(|s| s.trim().parse::<f64>().ok())
                    .filter(|s| *s > 0.0)
                    .unwrap_or(1000.0);
                return (if wifi { "wifi" } else { "ethernet" }, speed);
            }
        }
    }
    ("ethernet", 1000.0)
}

pub fn collect_process_limits() -> ProcessInfo {
    let (max_processes, fd_limit) = soft_limits();
    ProcessInfo {
        timeout_s: Some(cap(0.0)),
        max_processes: max_processes.map(cap),
        thread_limit: None,
        fd_limit: fd_limit.map(cap),
    }
}

#[cfg(unix)]
fn soft_limits() -> (Option<u64>, Option<u64>) {
    use rlimit::Resource;
    let clamp = |v: u64| v.min(i64::MAX as u64);
    let nproc = Resource::NPROC.get().ok().map(|(soft, _)| clamp(soft));
    let nofile = Resource::NOFILE.get().ok().map(|(soft, _)| clamp(soft));
    (nproc, nofile)
}

#[cfg(windows)]
fn soft_limits() -> (Option<u64>, Option<u64>) {
    // The C runtime's stdio stream limit is what an application runs into.
    #[allow(unsafe_code)]
    // SAFETY: _getmaxstdio takes no arguments and only reads CRT state.
    let max = unsafe { _getmaxstdio() };
    (None, (max > 0).then_some(max as u64))
}

#[cfg(windows)]
extern "C" {
    fn _getmaxstdio() -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_locale_is_the_regional_format() {
        let tag = windows_user_locale().expect("Windows always has a user locale");
        assert!(!tag.is_empty() && !tag.contains('_'), "{tag}");
        assert_eq!(locale_pair().1, tag);
    }

    #[cfg(windows)]
    #[test]
    fn windows_link_is_read_from_the_adapters() {
        // A machine with no adapter up reports nothing, which is also valid.
        if let Some((kind, mbps)) = windows_link() {
            assert!(kind == "wifi" || kind == "ethernet");
            assert!(mbps > 0.0, "{mbps}");
            assert_eq!(link_type_and_speed(), (kind, mbps));
        }
    }

    #[test]
    fn posix_locale_shapes() {
        for ok in [
            "en_US.UTF-8",
            "de_DE",
            "pt_BR.utf8",
            "sr_RS@latin",
            "fil_PH.UTF-8",
            "en",
        ] {
            assert!(is_posix_locale(ok), "{ok}");
        }
        for bad in ["UTF-8", "C", "en_us", "EN_US", "", "en_US.", "en_US@rg=inzzzz"] {
            assert!(!is_posix_locale(bad), "{bad}");
        }
    }
}
