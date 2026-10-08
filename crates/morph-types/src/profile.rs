//! `EnvironmentProfile`: the portable JSON description of a machine's conditions.
//!
//! Every field is a [`ProfileField`] `{value, status}`. `status` records
//! provenance (`captured`, `requested`) and, after a run, what the runtime
//! achieved (`reproduced`, `approximated`, `unavailable`), so a result never
//! claims more than was delivered.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::pyfmt::{g, py_repr};

/// Provenance of one profile value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FieldStatus {
    Captured,
    #[default]
    Requested,
    Reproduced,
    Approximated,
    Unavailable,
}

impl FieldStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Captured => "captured",
            Self::Requested => "requested",
            Self::Reproduced => "reproduced",
            Self::Approximated => "approximated",
            Self::Unavailable => "unavailable",
        }
    }
}

/// One value with its provenance. `value` is untyped on purpose: a profile
/// carries numbers, strings and booleans, and `null` for an unknown value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProfileField {
    #[serde(default)]
    pub value: Value,
    #[serde(default)]
    pub status: FieldStatus,
}

impl ProfileField {
    pub fn new(value: impl Into<Value>, status: FieldStatus) -> Self {
        Self {
            value: value.into(),
            status,
        }
    }
    pub fn requested(value: impl Into<Value>) -> Self {
        Self::new(value, FieldStatus::Requested)
    }
    pub fn captured(value: impl Into<Value>) -> Self {
        Self::new(value, FieldStatus::Captured)
    }
    /// The value as a float when it is a real number (never a bool).
    pub fn as_f64(&self) -> Option<f64> {
        number(&self.value)
    }
    pub fn as_str(&self) -> Option<&str> {
        self.value.as_str()
    }
    pub fn as_bool(&self) -> Option<bool> {
        self.value.as_bool()
    }
}

/// A JSON value as a number, the way Python's `isinstance(v, (int, float))
/// and not isinstance(v, bool)` sees it.
pub fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OsInfo {
    pub family: ProfileField,
    pub version: ProfileField,
    #[serde(default)]
    pub kernel_version: Option<ProfileField>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CpuInfo {
    pub architecture: ProfileField,
    pub cores: ProfileField,
    pub logical_processors: ProfileField,
    #[serde(default)]
    pub clock_mhz: Option<ProfileField>,
    #[serde(default)]
    pub quota_percent: Option<ProfileField>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MemoryInfo {
    pub total_mb: ProfileField,
    #[serde(default)]
    pub swap_mb: Option<ProfileField>,
    #[serde(default)]
    pub pressure_percent: Option<ProfileField>,
}

/// `locale` is a POSIX locale name usable as `LC_ALL` (`en_US.UTF-8`);
/// `timezone` an IANA zone name (`Asia/Kolkata`); `language_tag` the BCP-47
/// companion of `locale` (`en-US`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LocaleInfo {
    pub locale: ProfileField,
    pub timezone: ProfileField,
    #[serde(default)]
    pub language_tag: Option<ProfileField>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FilesystemInfo {
    pub case_sensitive: ProfileField,
    #[serde(default)]
    pub filesystem_type: Option<ProfileField>,
    #[serde(default)]
    pub read_only: Option<ProfileField>,
    #[serde(default)]
    pub disk_space_limit_mb: Option<ProfileField>,
    #[serde(default)]
    pub disk_read_latency_ms: Option<ProfileField>,
    #[serde(default)]
    pub disk_write_latency_ms: Option<ProfileField>,
}

/// `latency_ms` is a round-trip time everywhere: profile, proxy, native
/// shaping and threshold results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NetworkInfo {
    pub latency_ms: ProfileField,
    pub packet_loss_percent: ProfileField,
    #[serde(default)]
    pub bandwidth_mbps: Option<ProfileField>,
    #[serde(default)]
    pub jitter_ms: Option<ProfileField>,
    #[serde(default)]
    pub available: Option<ProfileField>,
    #[serde(default)]
    pub connection_type: Option<ProfileField>,
}

impl NetworkInfo {
    /// An unconstrained network section: 0 ms, 0 % loss, both requested.
    pub fn unconstrained() -> Self {
        Self {
            latency_ms: ProfileField::requested(0.0),
            packet_loss_percent: ProfileField::requested(0.0),
            bandwidth_mbps: None,
            jitter_ms: None,
            available: None,
            connection_type: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProcessInfo {
    #[serde(default)]
    pub timeout_s: Option<ProfileField>,
    #[serde(default)]
    pub max_processes: Option<ProfileField>,
    #[serde(default)]
    pub thread_limit: Option<ProfileField>,
    #[serde(default)]
    pub fd_limit: Option<ProfileField>,
}

/// The profile as it is written on disk and on the wire. Deserialisation goes
/// through [`EnvironmentProfile::validate`], so an out-of-range value never
/// becomes "no condition applied" silently.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RawProfile")]
pub struct EnvironmentProfile {
    pub version: String,
    pub os: OsInfo,
    pub cpu: CpuInfo,
    pub memory: MemoryInfo,
    pub locale: LocaleInfo,
    pub filesystem: Option<FilesystemInfo>,
    pub network: Option<NetworkInfo>,
    pub process: Option<ProcessInfo>,
    pub env_vars: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct RawProfile {
    #[serde(default = "default_version")]
    version: String,
    os: OsInfo,
    cpu: CpuInfo,
    memory: MemoryInfo,
    locale: LocaleInfo,
    #[serde(default)]
    filesystem: Option<FilesystemInfo>,
    #[serde(default)]
    network: Option<NetworkInfo>,
    #[serde(default)]
    process: Option<ProcessInfo>,
    #[serde(default)]
    env_vars: BTreeMap<String, String>,
}

fn default_version() -> String {
    "1.0".into()
}

impl TryFrom<RawProfile> for EnvironmentProfile {
    type Error = ProfileError;

    fn try_from(r: RawProfile) -> Result<Self, Self::Error> {
        let p = EnvironmentProfile {
            version: r.version,
            os: r.os,
            cpu: r.cpu,
            memory: r.memory,
            locale: r.locale,
            filesystem: r.filesystem,
            network: r.network,
            process: r.process,
            env_vars: r.env_vars,
        };
        p.validate()?;
        Ok(p)
    }
}

/// A profile that failed validation; the message lists every problem.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct ProfileError(pub String);

/// Hard limits for numeric fields: what a value can physically be (a captured
/// host may exceed the narrower slider ranges in the parameter catalog).
/// `None` is "no upper limit".
pub const NUMERIC_BOUNDS: &[(&str, f64, Option<f64>)] = &[
    ("cpu.cores", 1.0, None),
    ("cpu.logical_processors", 1.0, None),
    ("cpu.clock_mhz", 0.0, None),
    ("cpu.quota_percent", 0.0, None),
    ("memory.total_mb", 1.0, None),
    ("memory.swap_mb", 0.0, None),
    ("memory.pressure_percent", 0.0, Some(100.0)),
    ("network.latency_ms", 0.0, None),
    ("network.packet_loss_percent", 0.0, Some(100.0)),
    ("network.bandwidth_mbps", 0.0, None),
    ("network.jitter_ms", 0.0, None),
    ("filesystem.disk_space_limit_mb", 0.0, None),
    ("filesystem.disk_read_latency_ms", 0.0, None),
    ("filesystem.disk_write_latency_ms", 0.0, None),
    ("process.timeout_s", 0.0, None),
    ("process.max_processes", 1.0, None),
    ("process.thread_limit", 1.0, None),
    ("process.fd_limit", 1.0, None),
];

/// Every `<section>.<field>` a profile can carry.
pub const PROFILE_FIELD_PATHS: &[&str] = &[
    "os.family",
    "os.version",
    "os.kernel_version",
    "cpu.architecture",
    "cpu.cores",
    "cpu.logical_processors",
    "cpu.clock_mhz",
    "cpu.quota_percent",
    "memory.total_mb",
    "memory.swap_mb",
    "memory.pressure_percent",
    "locale.locale",
    "locale.timezone",
    "locale.language_tag",
    "filesystem.case_sensitive",
    "filesystem.filesystem_type",
    "filesystem.read_only",
    "filesystem.disk_space_limit_mb",
    "filesystem.disk_read_latency_ms",
    "filesystem.disk_write_latency_ms",
    "network.latency_ms",
    "network.packet_loss_percent",
    "network.bandwidth_mbps",
    "network.jitter_ms",
    "network.available",
    "network.connection_type",
    "process.timeout_s",
    "process.max_processes",
    "process.thread_limit",
    "process.fd_limit",
];

/// Why `value` is not acceptable for the numeric field at `path`, or `None`.
pub fn check_numeric(path: &str, value: &Value) -> Option<String> {
    let (_, low, high) = NUMERIC_BOUNDS.iter().find(|(p, _, _)| *p == path)?;
    let Some(x) = number(value) else {
        return Some(format!("{path} must be a number, got {}", py_repr(value)));
    };
    if !x.is_finite() {
        return Some(format!("{path} must be a finite number"));
    }
    if x < *low || high.is_some_and(|h| x > h) {
        let limit = match high {
            Some(h) => format!("between {} and {}", g(*low), g(*h)),
            None => format!("at least {}", g(*low)),
        };
        return Some(format!("{path} must be {limit}, got {}", g(x)));
    }
    None
}

/// True for an IANA zone name (`UTC` and the empty string count as valid).
pub fn is_iana_timezone(name: &str) -> bool {
    if name.is_empty() || name == "UTC" {
        return true;
    }
    name.parse::<chrono_tz::Tz>().is_ok()
}

impl EnvironmentProfile {
    /// Every problem with the numeric bounds and the requested timezone.
    pub fn validate(&self) -> Result<(), ProfileError> {
        let mut problems = Vec::new();
        for (path, _, _) in NUMERIC_BOUNDS {
            let Some(field) = self.field(path) else { continue };
            if field.value.is_null() {
                continue;
            }
            // -1 is the OS spelling of "unlimited" for a process limit.
            if path.starts_with("process.") && number(&field.value) == Some(-1.0) {
                continue;
            }
            if let Some(problem) = check_numeric(path, &field.value) {
                problems.push(problem);
            }
        }
        let tz = &self.locale.timezone;
        if tz.status == FieldStatus::Requested {
            if let Some(name) = tz.as_str() {
                if !name.is_empty() && !is_iana_timezone(name) {
                    problems.push(format!("locale.timezone '{name}' is not an IANA zone name"));
                }
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(ProfileError(problems.join("; ")))
        }
    }

    /// The field at a dotted path such as `network.latency_ms`.
    pub fn field(&self, path: &str) -> Option<&ProfileField> {
        let (section, name) = path.split_once('.')?;
        match section {
            "os" => match name {
                "family" => Some(&self.os.family),
                "version" => Some(&self.os.version),
                "kernel_version" => self.os.kernel_version.as_ref(),
                _ => None,
            },
            "cpu" => match name {
                "architecture" => Some(&self.cpu.architecture),
                "cores" => Some(&self.cpu.cores),
                "logical_processors" => Some(&self.cpu.logical_processors),
                "clock_mhz" => self.cpu.clock_mhz.as_ref(),
                "quota_percent" => self.cpu.quota_percent.as_ref(),
                _ => None,
            },
            "memory" => match name {
                "total_mb" => Some(&self.memory.total_mb),
                "swap_mb" => self.memory.swap_mb.as_ref(),
                "pressure_percent" => self.memory.pressure_percent.as_ref(),
                _ => None,
            },
            "locale" => match name {
                "locale" => Some(&self.locale.locale),
                "timezone" => Some(&self.locale.timezone),
                "language_tag" => self.locale.language_tag.as_ref(),
                _ => None,
            },
            "filesystem" => {
                let f = self.filesystem.as_ref()?;
                match name {
                    "case_sensitive" => Some(&f.case_sensitive),
                    "filesystem_type" => f.filesystem_type.as_ref(),
                    "read_only" => f.read_only.as_ref(),
                    "disk_space_limit_mb" => f.disk_space_limit_mb.as_ref(),
                    "disk_read_latency_ms" => f.disk_read_latency_ms.as_ref(),
                    "disk_write_latency_ms" => f.disk_write_latency_ms.as_ref(),
                    _ => None,
                }
            }
            "network" => {
                let n = self.network.as_ref()?;
                match name {
                    "latency_ms" => Some(&n.latency_ms),
                    "packet_loss_percent" => Some(&n.packet_loss_percent),
                    "bandwidth_mbps" => n.bandwidth_mbps.as_ref(),
                    "jitter_ms" => n.jitter_ms.as_ref(),
                    "available" => n.available.as_ref(),
                    "connection_type" => n.connection_type.as_ref(),
                    _ => None,
                }
            }
            "process" => {
                let p = self.process.as_ref()?;
                match name {
                    "timeout_s" => p.timeout_s.as_ref(),
                    "max_processes" => p.max_processes.as_ref(),
                    "thread_limit" => p.thread_limit.as_ref(),
                    "fd_limit" => p.fd_limit.as_ref(),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// A mutable slot for the field at a dotted path, creating an absent
    /// optional section (network, process, filesystem) on the way. `None`
    /// when the path names no profile field.
    pub fn slot_mut(&mut self, path: &str) -> Option<&mut Option<ProfileField>> {
        let (section, name) = path.split_once('.')?;
        if !PROFILE_FIELD_PATHS.contains(&path) {
            return None;
        }
        // Required fields are exposed through a scratch Option so one API
        // serves both kinds; see `set_field`.
        match section {
            "os" => match name {
                "kernel_version" => Some(&mut self.os.kernel_version),
                _ => None,
            },
            "cpu" => match name {
                "clock_mhz" => Some(&mut self.cpu.clock_mhz),
                "quota_percent" => Some(&mut self.cpu.quota_percent),
                _ => None,
            },
            "memory" => match name {
                "swap_mb" => Some(&mut self.memory.swap_mb),
                "pressure_percent" => Some(&mut self.memory.pressure_percent),
                _ => None,
            },
            "locale" => match name {
                "language_tag" => Some(&mut self.locale.language_tag),
                _ => None,
            },
            "filesystem" => {
                let f = self.filesystem.get_or_insert_with(|| FilesystemInfo {
                    case_sensitive: ProfileField::requested(true),
                    filesystem_type: None,
                    read_only: None,
                    disk_space_limit_mb: None,
                    disk_read_latency_ms: None,
                    disk_write_latency_ms: None,
                });
                match name {
                    "filesystem_type" => Some(&mut f.filesystem_type),
                    "read_only" => Some(&mut f.read_only),
                    "disk_space_limit_mb" => Some(&mut f.disk_space_limit_mb),
                    "disk_read_latency_ms" => Some(&mut f.disk_read_latency_ms),
                    "disk_write_latency_ms" => Some(&mut f.disk_write_latency_ms),
                    _ => None,
                }
            }
            "network" => {
                let n = self.network.get_or_insert_with(NetworkInfo::unconstrained);
                match name {
                    "bandwidth_mbps" => Some(&mut n.bandwidth_mbps),
                    "jitter_ms" => Some(&mut n.jitter_ms),
                    "available" => Some(&mut n.available),
                    "connection_type" => Some(&mut n.connection_type),
                    _ => None,
                }
            }
            "process" => {
                let p = self.process.get_or_insert_with(ProcessInfo::default);
                match name {
                    "timeout_s" => Some(&mut p.timeout_s),
                    "max_processes" => Some(&mut p.max_processes),
                    "thread_limit" => Some(&mut p.thread_limit),
                    "fd_limit" => Some(&mut p.fd_limit),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The required (non-optional) field at a path, creating its section.
    fn required_mut(&mut self, path: &str) -> Option<&mut ProfileField> {
        let (section, name) = path.split_once('.')?;
        match (section, name) {
            ("os", "family") => Some(&mut self.os.family),
            ("os", "version") => Some(&mut self.os.version),
            ("cpu", "architecture") => Some(&mut self.cpu.architecture),
            ("cpu", "cores") => Some(&mut self.cpu.cores),
            ("cpu", "logical_processors") => Some(&mut self.cpu.logical_processors),
            ("memory", "total_mb") => Some(&mut self.memory.total_mb),
            ("locale", "locale") => Some(&mut self.locale.locale),
            ("locale", "timezone") => Some(&mut self.locale.timezone),
            ("filesystem", "case_sensitive") => {
                self.slot_mut("filesystem.read_only")?;
                Some(&mut self.filesystem.as_mut()?.case_sensitive)
            }
            ("network", "latency_ms") => Some(
                &mut self
                    .network
                    .get_or_insert_with(NetworkInfo::unconstrained)
                    .latency_ms,
            ),
            ("network", "packet_loss_percent") => Some(
                &mut self
                    .network
                    .get_or_insert_with(NetworkInfo::unconstrained)
                    .packet_loss_percent,
            ),
            _ => None,
        }
    }

    /// Set the field at a dotted path to `value` with status `requested`,
    /// creating it (and its section) when absent.
    pub fn set_field(&mut self, path: &str, value: Value) -> Result<(), ProfileError> {
        if !path.contains('.') {
            return Err(ProfileError(format!(
                "Parameter '{path}' must be '<section>.<field>', e.g. 'network.latency_ms'"
            )));
        }
        if let Some(f) = self.required_mut(path) {
            f.value = value;
            f.status = FieldStatus::Requested;
            return Ok(());
        }
        match self.slot_mut(path) {
            Some(slot) => {
                *slot = Some(ProfileField::requested(value));
                Ok(())
            }
            None => Err(ProfileError(format!("'{path}' is not a settable profile field"))),
        }
    }

    /// A copy with an absent network section filled in as unconstrained.
    pub fn with_unconstrained_network(&self) -> Self {
        let mut p = self.clone();
        if p.network.is_none() {
            p.network = Some(NetworkInfo::unconstrained());
        }
        p
    }

    /// Every field present in the profile, with its dotted path.
    pub fn fields(&self) -> Vec<(&'static str, &ProfileField)> {
        PROFILE_FIELD_PATHS
            .iter()
            .filter_map(|p| self.field(p).map(|f| (*p, f)))
            .collect()
    }

    /// sha256 of the canonical (sorted-key, compact) profile JSON.
    pub fn hash(&self) -> String {
        let v = serde_json::to_value(self).expect("profile serialises");
        let canonical = canonical_json(&v);
        hex::encode(Sha256::digest(canonical.as_bytes()))
    }
}

/// Compact JSON with object keys sorted at every level.
pub fn canonical_json(v: &Value) -> String {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::String(k.clone()), canonical_json(&map[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => {
            format!(
                "[{}]",
                items.iter().map(canonical_json).collect::<Vec<_>>().join(",")
            )
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn minimal() -> Value {
        json!({
            "os": {"family": {"value": "linux"}, "version": {"value": "6.1"}},
            "cpu": {"architecture": {"value": "x86_64"}, "cores": {"value": 4}, "logical_processors": {"value": 8}},
            "memory": {"total_mb": {"value": 16000}},
            "locale": {"locale": {"value": "en_US.UTF-8"}, "timezone": {"value": "UTC"}}
        })
    }

    #[test]
    fn parses_minimal_profile_with_defaults() {
        let p: EnvironmentProfile = serde_json::from_value(minimal()).unwrap();
        assert_eq!(p.version, "1.0");
        assert_eq!(p.os.family.status, FieldStatus::Requested);
        assert!(p.network.is_none());
        let back = serde_json::to_value(&p).unwrap();
        assert_eq!(back["network"], Value::Null);
        assert_eq!(back["env_vars"], json!({}));
    }

    #[test]
    fn rejects_out_of_range_values() {
        let mut v = minimal();
        v["network"] = json!({"latency_ms": {"value": -5}, "packet_loss_percent": {"value": 150}});
        let err = serde_json::from_value::<EnvironmentProfile>(v)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("network.latency_ms must be at least 0, got -5"),
            "{err}"
        );
        assert!(
            err.contains("network.packet_loss_percent must be between 0 and 100, got 150"),
            "{err}"
        );
    }

    #[test]
    fn unlimited_process_limit_is_allowed() {
        let mut v = minimal();
        v["process"] = json!({"fd_limit": {"value": -1}});
        assert!(serde_json::from_value::<EnvironmentProfile>(v).is_ok());
    }

    #[test]
    fn rejects_unknown_requested_timezone() {
        let mut v = minimal();
        v["locale"]["timezone"] = json!({"value": "Mars/Olympus", "status": "requested"});
        assert!(serde_json::from_value::<EnvironmentProfile>(v.clone()).is_err());
        v["locale"]["timezone"]["status"] = json!("captured");
        assert!(serde_json::from_value::<EnvironmentProfile>(v).is_ok());
    }

    #[test]
    fn set_field_creates_sections() {
        let mut p: EnvironmentProfile = serde_json::from_value(minimal()).unwrap();
        p.set_field("network.latency_ms", json!(120.0)).unwrap();
        p.set_field("process.fd_limit", json!(64)).unwrap();
        assert_eq!(p.field("network.latency_ms").unwrap().as_f64(), Some(120.0));
        assert_eq!(
            p.field("network.packet_loss_percent").unwrap().as_f64(),
            Some(0.0)
        );
        assert_eq!(p.field("process.fd_limit").unwrap().as_f64(), Some(64.0));
        assert!(p.set_field("network.nope", json!(1)).is_err());
        assert!(p.set_field("latency", json!(1)).is_err());
    }

    #[test]
    fn hash_is_stable_under_key_order() {
        let p: EnvironmentProfile = serde_json::from_value(minimal()).unwrap();
        assert_eq!(p.hash(), p.clone().hash());
        assert_eq!(p.hash().len(), 64);
    }

    #[test]
    fn every_demo_profile_parses() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../profiles");
        let mut seen = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                let text = std::fs::read_to_string(&path).unwrap();
                let p: EnvironmentProfile =
                    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                assert!(!p.fields().is_empty());
                seen += 1;
            }
        }
        assert!(seen >= 6);
    }
}
