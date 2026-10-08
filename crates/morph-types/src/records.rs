//! Smaller records: regression bundles, projects, `morph.yaml` config and the
//! parameter catalog the dashboard renders its controls from.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::profile::EnvironmentProfile;
use crate::telemetry::now_iso;

// ------------------------------------------------------------------ regression

/// A saved, replayable record of a discovered failure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RegressionArtifact {
    pub regression_id: String,
    pub environment: EnvironmentProfile,
    pub command: String,
    #[serde(default)]
    pub expected_exit_code: i32,
    #[serde(default)]
    pub expected_max_failure_rate: f64,
    #[serde(default)]
    pub failure_signature: Option<String>,
    #[serde(default = "now_iso")]
    pub created_at: String,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

/// What a replay of a bundle observed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReplayResult {
    pub regression_id: String,
    pub passed: bool,
    pub matches_expected: bool,
    pub failure_rate: f64,
    pub total_runs: u32,
    pub failures: u32,
    #[serde(default)]
    pub runs: Vec<crate::telemetry::RunResult>,
    pub regression: RegressionArtifact,
    #[serde(default)]
    pub summary: String,
}

// ------------------------------------------------------------------ projects

/// The API view of a connected project. The frontend feeds
/// `suggested_command` and `suggested_cwd` straight into `/run`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectInfo {
    pub project_id: String,
    pub name: String,
    pub path: String,
    pub file_count: u64,
    #[serde(default)]
    pub entrypoints: Vec<String>,
    #[serde(default)]
    pub suggested_command: Option<String>,
    #[serde(default)]
    pub suggested_cwd: Option<String>,
    /// Install steps that failed (empty: clean, or nothing to install).
    #[serde(default)]
    pub deps_failed: Vec<String>,
    /// `local`, `github` or `upload`.
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub commit: Option<String>,
    #[serde(default)]
    pub venv: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
}

fn default_source() -> String {
    "local".into()
}

// ------------------------------------------------------------------ config

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct AdaptersConfig {
    /// `proxy` or `native`.
    pub network: String,
    pub cpu: String,
    pub memory: String,
    pub locale: String,
}

impl Default for AdaptersConfig {
    fn default() -> Self {
        Self {
            network: "proxy".into(),
            cpu: "native".into(),
            memory: "native".into(),
            locale: "native".into(),
        }
    }
}

/// A remote worker Morph can hand a run to when this host cannot honour a
/// profile. Transport is plain SSH: the worker runs the same `morph run`
/// against the same profile. Dispatch is always explicit (`--cloud`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CloudConfig {
    pub enabled: bool,
    /// `ssh`, `gcp` or `pi`: provenance only.
    pub provider: String,
    pub host: Option<String>,
    pub user: Option<String>,
    pub ssh_key: Option<String>,
    /// The `morph` binary on the worker.
    #[serde(alias = "python")]
    pub binary: String,
    /// Working directory on the worker.
    pub workdir: String,
    pub connect_timeout: f64,
}

impl Default for CloudConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: "ssh".into(),
            host: None,
            user: None,
            ssh_key: None,
            binary: "morph".into(),
            workdir: "~/morph".into(),
            connect_timeout: 15.0,
        }
    }
}

/// GitHub sign-in for the dashboard's device flow. `client_id` is the public
/// id of an OAuth App with device flow enabled; it is not a secret.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct GithubConfig {
    pub client_id: Option<String>,
    pub scope: String,
}

impl Default for GithubConfig {
    fn default() -> Self {
        Self {
            client_id: None,
            scope: "repo,read:user".into(),
        }
    }
}

/// Project-level `morph.yaml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct MorphConfig {
    pub version: String,
    pub default_trials: u32,
    pub significance_level: f64,
    pub default_command: Option<String>,
    pub proxy_port: u16,
    pub adapters: AdaptersConfig,
    pub cloud: CloudConfig,
    pub github: GithubConfig,
    pub metadata: BTreeMap<String, String>,
}

impl Default for MorphConfig {
    fn default() -> Self {
        Self {
            version: "1.0".into(),
            default_trials: 5,
            significance_level: 0.05,
            default_command: None,
            proxy_port: 9876,
            adapters: AdaptersConfig::default(),
            cloud: CloudConfig::default(),
            github: GithubConfig::default(),
            metadata: BTreeMap::new(),
        }
    }
}

// ------------------------------------------------------------------ parameters

/// Metadata for one control the UI renders: adding a parameter is a metadata
/// entry, not new UI code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ParameterMetadata {
    pub name: String,
    /// Dotted path into the profile, e.g. `cpu.cores`.
    pub field_path: String,
    pub unit: String,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    /// A bool, number, string or null.
    #[serde(default)]
    pub default: Value,
    #[serde(default)]
    pub step: Option<f64>,
    #[serde(default = "yes")]
    pub detectable: bool,
    #[serde(default = "yes")]
    pub controllable: bool,
    #[serde(default)]
    pub experimentable: bool,
    /// OS family to badge: `local`, `approx`, `worker` or `unsupported`.
    #[serde(default)]
    pub platform_support: IndexMap<String, String>,
}

fn yes() -> bool {
    true
}

/// The parameter catalog, keyed by parameter id, in display order.
pub fn parameter_catalog() -> &'static IndexMap<String, ParameterMetadata> {
    static CATALOG: OnceLock<IndexMap<String, ParameterMetadata>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../catalog/parameters.json")).expect("parameter catalog is valid")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_loads_in_order() {
        let c = parameter_catalog();
        assert_eq!(c.keys().next().map(String::as_str), Some("cpu_cores"));
        assert_eq!(c["network_latency"].field_path, "network.latency_ms");
        assert!(c.len() >= 25);
    }

    #[test]
    fn config_accepts_legacy_python_key() {
        let c: MorphConfig = serde_json::from_value(serde_json::json!({"cloud": {"python": "x"}})).unwrap();
        assert_eq!(c.cloud.binary, "x");
        assert_eq!(c.proxy_port, 9876);
    }
}
