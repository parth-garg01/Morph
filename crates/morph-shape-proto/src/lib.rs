//! The wire protocol between `morph` (unprivileged) and `morph-shaperd`
//! (root).
//!
//! One JSON object per line in each direction, request then response. The
//! transport is the helper's Unix socket when it runs as a service, or its
//! stdin/stdout when `morph` starts it with `sudo -n morph-shaperd --stdio`.
//!
//! The helper owns every change it makes for a connection. When the
//! connection closes, cleanly or because `morph` was killed, the helper
//! reverts all of them.

use serde::{Deserialize, Serialize};

/// Bumped on any incompatible change. Both sides refuse a mismatch.
pub const PROTOCOL_VERSION: u32 = 1;

/// Upper bounds the helper enforces on every request, whatever the client.
pub mod limits {
    pub const MAX_LATENCY_MS: f64 = 60_000.0;
    pub const MAX_JITTER_MS: f64 = 10_000.0;
    pub const MAX_BANDWIDTH_MBPS: f64 = 100_000.0;
    pub const MAX_RUN_ID_LEN: usize = 48;
    pub const MIN_MEMORY_MB: u64 = 16;
}

/// Network conditions for loopback, as the profile states them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetworkSpec {
    /// Round-trip time; the helper applies half per direction.
    pub latency_ms: f64,
    pub packet_loss_percent: f64,
    #[serde(default)]
    pub bandwidth_mbps: Option<f64>,
    #[serde(default)]
    pub jitter_ms: Option<f64>,
}

/// CPU and memory limits for one run's cgroup (Linux).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceSpec {
    /// 100 = one full core.
    #[serde(default)]
    pub cpu_quota_percent: Option<f64>,
    #[serde(default)]
    pub memory_mb: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// First message on every connection.
    Hello { version: u32 },
    /// Shape loopback for `run_id`. Only one run may shape the network at a
    /// time; a second gets `Busy`.
    ApplyNetwork { run_id: String, network: NetworkSpec },
    /// Create `run_id`'s cgroup with these limits.
    ApplyResources { run_id: String, resources: ResourceSpec },
    /// Move `pid` (which must belong to the caller) into `run_id`'s cgroup.
    Attach { run_id: String, pid: u32 },
    /// Undo everything applied for `run_id`.
    Revert { run_id: String },
    /// List what is currently applied.
    Status,
    /// Revert every journal entry, including ones from a crashed helper.
    CleanupAll,
}

/// What the helper can do on this host.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    pub network: bool,
    pub cgroups: bool,
    /// `tc netem on lo`, `dummynet pipe via pf anchor morph`, ...
    #[serde(default)]
    pub network_mechanism: String,
}

/// One change the helper has made and has not yet reverted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppliedEntry {
    pub run_id: String,
    pub kind: String,
    pub detail: String,
    /// The helper process that applied it.
    pub owner_pid: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Response {
    Hello {
        version: u32,
        platform: String,
        capabilities: Capabilities,
    },
    Applied {
        mechanism: String,
        detail: String,
    },
    Done,
    Busy {
        message: String,
    },
    Status {
        entries: Vec<AppliedEntry>,
    },
    Reverted {
        count: usize,
        failures: Vec<String>,
    },
    Error {
        message: String,
    },
}

/// Read one line and parse it.
pub fn decode<T: for<'de> Deserialize<'de>>(line: &str) -> Result<T, String> {
    serde_json::from_str(line.trim()).map_err(|e| format!("bad message: {e}"))
}

/// One message as a single line, newline included.
pub fn encode<T: Serialize>(msg: &T) -> String {
    let mut s = serde_json::to_string(msg).expect("protocol messages serialise");
    s.push('\n');
    s
}

/// A run id the helper accepts: short, `[A-Za-z0-9-]`, used in cgroup paths.
pub fn valid_run_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= limits::MAX_RUN_ID_LEN
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let r = Request::ApplyNetwork {
            run_id: "run-1".into(),
            network: NetworkSpec {
                latency_ms: 120.0,
                packet_loss_percent: 18.0,
                bandwidth_mbps: None,
                jitter_ms: None,
            },
        };
        let line = encode(&r);
        assert!(line.ends_with('\n') && line.contains(r#""op":"apply_network""#));
        assert_eq!(decode::<Request>(&line).unwrap(), r);
        let ok = Response::Applied {
            mechanism: "tc netem on lo".into(),
            detail: String::new(),
        };
        assert_eq!(decode::<Response>(&encode(&ok)).unwrap(), ok);
    }

    #[test]
    fn run_ids() {
        assert!(valid_run_id("run-1a2b3c"));
        assert!(!valid_run_id("../etc"));
        assert!(!valid_run_id(""));
        assert!(!valid_run_id(&"a".repeat(49)));
    }
}
