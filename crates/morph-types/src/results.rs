//! Experiment results: trial batches, comparisons, threshold searches and the
//! aggregated `ExperimentResult`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::profile::EnvironmentProfile;
use crate::telemetry::RunResult;

/// The tally of one condition's repeated runs. `failure_rate` is derived from
/// the counts on output and ignored on input, so it can never disagree.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
pub struct TrialBatch {
    pub condition_label: String,
    #[serde(default)]
    pub profile_overrides: Map<String, Value>,
    pub total_runs: u32,
    pub failures: u32,
    #[serde(default)]
    pub run_results: Vec<RunResult>,
}

impl TrialBatch {
    pub fn new(condition_label: impl Into<String>, total_runs: u32, failures: u32) -> Self {
        Self {
            condition_label: condition_label.into(),
            profile_overrides: Map::new(),
            total_runs,
            failures,
            run_results: Vec::new(),
        }
    }

    /// `failures / total_runs`, 0.0 for an empty batch.
    pub fn failure_rate(&self) -> f64 {
        if self.total_runs == 0 {
            0.0
        } else {
            f64::from(self.failures) / f64::from(self.total_runs)
        }
    }
}

impl Serialize for TrialBatch {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Out<'a> {
            condition_label: &'a str,
            profile_overrides: &'a Map<String, Value>,
            total_runs: u32,
            failures: u32,
            run_results: &'a [RunResult],
            failure_rate: f64,
        }
        Out {
            condition_label: &self.condition_label,
            profile_overrides: &self.profile_overrides,
            total_runs: self.total_runs,
            failures: self.failures,
            run_results: &self.run_results,
            failure_rate: self.failure_rate(),
        }
        .serialize(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EffectLabel {
    #[default]
    NoEffect,
    SignificantIncrease,
    SignificantDecrease,
}

impl EffectLabel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoEffect => "no_effect",
            Self::SignificantIncrease => "significant_increase",
            Self::SignificantDecrease => "significant_decrease",
        }
    }
}

/// How a comparison's decision was reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonMethod {
    /// One one-sided Fisher exact test on a fixed batch.
    #[default]
    Fisher,
    /// The same, with Holm-Bonferroni across every candidate.
    FisherHolm,
    /// Sequential and anytime-valid.
    PairedEValue,
}

impl ComparisonMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fisher => "fisher",
            Self::FisherHolm => "fisher_holm",
            Self::PairedEValue => "paired_e_value",
        }
    }
}

/// One treatment condition against the baseline.
///
/// `p_value` is the one-sided p for "the treatment fails more often" (or the
/// anytime-valid p in sequential mode); `p_value_decrease` the mirror image;
/// `risk_difference` is `treatment rate - baseline rate` with a 95 % Newcombe
/// interval.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComparisonResult {
    #[serde(default)]
    pub condition_label: String,
    #[serde(default)]
    pub baseline_failures: u32,
    #[serde(default)]
    pub baseline_total: u32,
    #[serde(default)]
    pub treatment_failures: u32,
    #[serde(default)]
    pub treatment_total: u32,
    #[serde(default)]
    pub p_value: Option<f64>,
    #[serde(default)]
    pub is_significant: bool,
    #[serde(default)]
    pub effect_label: EffectLabel,
    #[serde(default)]
    pub baseline: Option<TrialBatch>,
    #[serde(default)]
    pub treatment: Option<TrialBatch>,
    #[serde(default)]
    pub method: ComparisonMethod,
    #[serde(default = "default_alpha")]
    pub alpha: f64,
    #[serde(default)]
    pub p_value_decrease: Option<f64>,
    #[serde(default)]
    pub p_value_adjusted: Option<f64>,
    #[serde(default)]
    pub e_value: Option<f64>,
    #[serde(default)]
    pub pairs: Option<u32>,
    #[serde(default)]
    pub stopped_early: Option<bool>,
    #[serde(default)]
    pub risk_difference: Option<f64>,
    #[serde(default)]
    pub risk_difference_ci: Option<(f64, f64)>,
}

fn default_alpha() -> f64 {
    0.05
}

impl Default for ComparisonResult {
    fn default() -> Self {
        Self {
            condition_label: String::new(),
            baseline_failures: 0,
            baseline_total: 0,
            treatment_failures: 0,
            treatment_total: 0,
            p_value: None,
            is_significant: false,
            effect_label: EffectLabel::NoEffect,
            baseline: None,
            treatment: None,
            method: ComparisonMethod::Fisher,
            alpha: default_alpha(),
            p_value_decrease: None,
            p_value_adjusted: None,
            e_value: None,
            pairs: None,
            stopped_early: None,
            risk_difference: None,
            risk_difference_ci: None,
        }
    }
}

impl ComparisonResult {
    pub fn baseline_failure_rate(&self) -> f64 {
        rate(self.baseline_failures, self.baseline_total)
    }
    pub fn treatment_failure_rate(&self) -> f64 {
        rate(self.treatment_failures, self.treatment_total)
    }
}

fn rate(f: u32, n: u32) -> f64 {
    if n == 0 {
        0.0
    } else {
        f64::from(f) / f64::from(n)
    }
}

/// One value a threshold search evaluated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SearchPoint {
    pub value: f64,
    #[serde(default)]
    pub failure_rate: Option<f64>,
    #[serde(default)]
    pub passed: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ThresholdOutcome {
    BoundaryFound,
    NeverFails,
    AlwaysFails,
    #[default]
    Inconclusive,
}

impl ThresholdOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BoundaryFound => "boundary_found",
            Self::NeverFails => "never_fails",
            Self::AlwaysFails => "always_fails",
            Self::Inconclusive => "inconclusive",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ThresholdMethod {
    /// Deterministic halving with a majority vote per probe.
    #[default]
    Bisection,
    /// Bayesian, noise-aware (Horstein / Waeber-Frazier-Henderson).
    ProbabilisticBisection,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PosteriorPoint {
    pub value: f64,
    pub density: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DosePoint {
    pub value: f64,
    pub failure_probability: f64,
}

/// Where along one parameter failures begin.
///
/// For the probabilistic method `safe_value` / `failure_value` are the bounds
/// of the `credible_mass` interval and `boundary_estimate` its posterior
/// median. `boundary_estimate` is set only when `outcome` is `boundary_found`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ThresholdResult {
    pub parameter: String,
    #[serde(default)]
    pub safe_value: Option<f64>,
    #[serde(default)]
    pub failure_value: Option<f64>,
    #[serde(default)]
    pub boundary_estimate: Option<f64>,
    #[serde(default)]
    pub search_points: Vec<SearchPoint>,
    #[serde(default)]
    pub outcome: ThresholdOutcome,
    #[serde(default)]
    pub method: ThresholdMethod,
    /// Bisection: trials per probe. Probabilistic: total trials.
    #[serde(default)]
    pub trials: Option<u32>,
    #[serde(default)]
    pub credible_mass: Option<f64>,
    #[serde(default)]
    pub credible_low: Option<f64>,
    #[serde(default)]
    pub credible_high: Option<f64>,
    #[serde(default)]
    pub probability_boundary_in_range: Option<f64>,
    #[serde(default)]
    pub probability_never_fails: Option<f64>,
    #[serde(default)]
    pub probability_always_fails: Option<f64>,
    #[serde(default)]
    pub floor_failure_rate: Option<f64>,
    #[serde(default)]
    pub ceiling_failure_rate: Option<f64>,
    #[serde(default)]
    pub posterior: Vec<PosteriorPoint>,
    #[serde(default)]
    pub dose_response: Vec<DosePoint>,
}

impl ThresholdResult {
    pub fn new(parameter: impl Into<String>) -> Self {
        Self {
            parameter: parameter.into(),
            safe_value: None,
            failure_value: None,
            boundary_estimate: None,
            search_points: Vec::new(),
            outcome: ThresholdOutcome::Inconclusive,
            method: ThresholdMethod::Bisection,
            trials: None,
            credible_mass: None,
            credible_low: None,
            credible_high: None,
            probability_boundary_in_range: None,
            probability_never_fails: None,
            probability_always_fails: None,
            floor_failure_rate: None,
            ceiling_failure_rate: None,
            posterior: Vec::new(),
            dose_response: Vec::new(),
        }
    }
}

/// The four-way verdict (plus `unknown` before anything ran).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Classification {
    /// Baseline clean, treatment significantly worse.
    EnvironmentCaused,
    /// Baseline has some failures, treatment amplifies them.
    EnvironmentExposed,
    /// Baseline already fails often regardless of environment.
    ApplicationInternal,
    /// No candidate produced a significant increase.
    NoEffect,
    #[default]
    Unknown,
}

impl Classification {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EnvironmentCaused => "environment_caused",
            Self::EnvironmentExposed => "environment_exposed",
            Self::ApplicationInternal => "application_internal",
            Self::NoEffect => "no_effect",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExperimentConfig {
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub target_profile: Option<EnvironmentProfile>,
    pub command: String,
    #[serde(default = "default_trials")]
    pub trials: u32,
    #[serde(default)]
    pub parameters: Option<Vec<String>>,
    #[serde(default = "default_timeout")]
    pub timeout_sec: f64,
}

fn default_trials() -> u32 {
    5
}
fn default_timeout() -> f64 {
    30.0
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
pub struct ExperimentResult {
    #[serde(default)]
    pub experiment_id: String,
    #[serde(default)]
    pub target_profile: Option<EnvironmentProfile>,
    #[serde(default)]
    pub baseline: Option<TrialBatch>,
    #[serde(default)]
    pub comparisons: Vec<ComparisonResult>,
    #[serde(default)]
    pub interactions: Vec<ComparisonResult>,
    #[serde(default)]
    pub thresholds: Vec<ThresholdResult>,
    #[serde(default)]
    pub classification: Classification,
    #[serde(default)]
    pub strongest_condition: String,
    #[serde(default)]
    pub summary: String,
    /// Honesty notes a UI must show next to the verdict.
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_serialises_failure_rate() {
        let b = TrialBatch::new("x", 4, 1);
        let v = serde_json::to_value(&b).unwrap();
        assert_eq!(v["failure_rate"], 0.25);
        let back: TrialBatch = serde_json::from_value(v).unwrap();
        assert_eq!(back, b);
    }

    #[test]
    fn comparison_round_trips_fixture_shape() {
        let text = include_str!("../../../fixtures/golden/batch.json");
        let all: serde_json::Value = serde_json::from_str(text).unwrap();
        for (_, case) in all.as_object().unwrap() {
            let r: ExperimentResult = serde_json::from_value(case["result"].clone()).unwrap();
            let back = serde_json::to_value(&r).unwrap();
            assert_eq!(back, case["result"]);
        }
    }
}
