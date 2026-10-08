//! Live progress events emitted by the experiment engine.
//!
//! Statistics stay honest: a per-trial event never carries a p-value. The one
//! statistic that may be streamed live is the e-value on `evidence` events,
//! because it is anytime-valid.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// A named phase begins: `isolation`, `interaction` or `threshold`.
    PhaseStart,
    /// Trials for one condition begin.
    ConditionStart,
    /// One trial finished (pass/fail and timing only, never a p-value).
    Trial,
    /// Every trial for one condition finished.
    ConditionDone,
    /// One treatment compared against the baseline (carries the p-value).
    Comparison,
    /// Running anytime-valid e-value for one treatment (sequential mode).
    Evidence,
    /// A threshold search evaluated one parameter value.
    SearchProbe,
    /// Final classification.
    Verdict,
    PhaseDone,
}

/// One observable step of an experiment. Fields are populated per `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrialEvent {
    pub kind: EventKind,
    #[serde(default)]
    pub condition: String,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub trial_index: Option<u32>,
    #[serde(default)]
    pub total: Option<u32>,

    #[serde(default)]
    pub passed: Option<bool>,
    #[serde(default)]
    pub duration_ms: Option<f64>,
    #[serde(default)]
    pub failures_so_far: Option<u32>,
    #[serde(default)]
    pub error_type: Option<String>,
    #[serde(default)]
    pub stdout_tail: Option<String>,
    #[serde(default)]
    pub stderr_tail: Option<String>,

    #[serde(default)]
    pub failures: Option<u32>,
    #[serde(default)]
    pub failure_rate: Option<f64>,

    #[serde(default)]
    pub p_value: Option<f64>,
    #[serde(default)]
    pub is_significant: Option<bool>,
    #[serde(default)]
    pub effect_label: Option<String>,
    #[serde(default)]
    pub classification: Option<String>,
    #[serde(default)]
    pub strongest_condition: Option<String>,

    #[serde(default)]
    pub e_value: Option<f64>,
    #[serde(default)]
    pub evidence_threshold: Option<f64>,
    #[serde(default)]
    pub pairs: Option<u32>,
    #[serde(default)]
    pub decisive: Option<bool>,

    #[serde(default)]
    pub param_value: Option<f64>,
    #[serde(default)]
    pub safe_value: Option<f64>,
    #[serde(default)]
    pub failure_value: Option<f64>,
    #[serde(default)]
    pub boundary_estimate: Option<f64>,

    #[serde(default)]
    pub extra: Map<String, Value>,
}

impl TrialEvent {
    pub fn new(kind: EventKind) -> Self {
        Self {
            kind,
            condition: String::new(),
            phase: String::new(),
            trial_index: None,
            total: None,
            passed: None,
            duration_ms: None,
            failures_so_far: None,
            error_type: None,
            stdout_tail: None,
            stderr_tail: None,
            failures: None,
            failure_rate: None,
            p_value: None,
            is_significant: None,
            effect_label: None,
            classification: None,
            strongest_condition: None,
            e_value: None,
            evidence_threshold: None,
            pairs: None,
            decisive: None,
            param_value: None,
            safe_value: None,
            failure_value: None,
            boundary_estimate: None,
            extra: Map::new(),
        }
    }

    pub fn condition(mut self, c: impl Into<String>) -> Self {
        self.condition = c.into();
        self
    }

    pub fn phase(mut self, p: impl Into<String>) -> Self {
        self.phase = p.into();
        self
    }

    pub fn extra(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.extra.insert(key.into(), value.into());
        self
    }
}
