//! `RunResult`: the structured outcome of one application run.

use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A fresh `run-<12 hex>` identifier.
pub fn new_run_id() -> String {
    format!("run-{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}

/// Now, as Python's `datetime.now(UTC).isoformat()` prints it.
pub fn now_iso() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.6f+00:00")
        .to_string()
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
pub struct TelemetryData {
    #[serde(default)]
    pub cpu_percent: Option<f64>,
    #[serde(default)]
    pub memory_rss_mb: Option<f64>,
    #[serde(default)]
    pub network_rx_bytes: Option<i64>,
    #[serde(default)]
    pub network_tx_bytes: Option<i64>,
    #[serde(default)]
    pub extra: Map<String, Value>,
}

/// How faithfully one profile field was applied for a run.
///
/// `status` is a field status: `reproduced` (a native mechanism enforced it),
/// `approximated` (applied partly, or only for cooperating targets) or
/// `unavailable` (nothing on this host enforces it).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FidelityEntry {
    pub status: String,
    /// `tc netem on lo`, `user-space proxy`, `env hint`, `none`, ...
    #[serde(default)]
    pub mechanism: String,
    #[serde(default)]
    pub detail: String,
}

impl FidelityEntry {
    pub fn new(status: &str, mechanism: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            status: status.into(),
            mechanism: mechanism.into(),
            detail: detail.into(),
        }
    }
}

/// Per-field fidelity, in the order the adapter reported it.
pub type Fidelity = IndexMap<String, FidelityEntry>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RunResult {
    #[serde(default = "new_run_id")]
    pub run_id: String,
    pub exit_code: i32,
    #[serde(default)]
    pub stdout: String,
    #[serde(default)]
    pub stderr: String,
    #[serde(default)]
    pub duration_ms: f64,
    #[serde(default)]
    pub peak_memory_mb: Option<f64>,
    pub passed: bool,
    #[serde(default)]
    pub error_type: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default = "now_iso")]
    pub timestamp: String,
    #[serde(default)]
    pub telemetry: Option<TelemetryData>,

    /// A trial that could not attempt the test at all (exit 2 by the corpus
    /// convention, 126/127, a launch failure). `passed` stays false, but the
    /// engine retries it instead of counting it as evidence.
    #[serde(default)]
    pub invalid: bool,
    #[serde(default)]
    pub invalid_reason: Option<String>,

    // --- provenance ---
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub morph_version: Option<String>,
    /// sha256(os|arch|cores|ram)[:16]
    #[serde(default)]
    pub host_fingerprint: Option<String>,
    /// sha256 of the canonical profile JSON
    #[serde(default)]
    pub profile_hash: Option<String>,
    /// Name of the adapter that applied the conditions.
    #[serde(default)]
    pub adapter: Option<String>,
    #[serde(default)]
    pub fidelity: Fidelity,
}

impl RunResult {
    /// A result with only the outcome set; everything else defaults.
    pub fn outcome(exit_code: i32) -> Self {
        Self {
            run_id: new_run_id(),
            exit_code,
            stdout: String::new(),
            stderr: String::new(),
            duration_ms: 0.0,
            peak_memory_mb: None,
            passed: exit_code == 0,
            error_type: None,
            error_message: None,
            timestamp: now_iso(),
            telemetry: None,
            invalid: false,
            invalid_reason: None,
            command: None,
            seed: None,
            morph_version: None,
            host_fingerprint: None,
            profile_hash: None,
            adapter: None,
            fidelity: Fidelity::new(),
        }
    }
}
