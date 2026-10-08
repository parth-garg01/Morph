//! Causal classification: an application bug, or a failure the environment
//! introduced or merely amplified.

use morph_types::{Classification, TrialBatch};

use crate::comparison::wilson_interval;

/// The baseline is "internally flaky" when the lower bound of the 95 % Wilson
/// interval on its failure rate exceeds this. A point estimate would call 1/5
/// (rate 0.20, interval 0.01 to 0.62) an application bug on one bad run.
pub const BASELINE_INTERNAL_FAILURE_THRESHOLD: f64 = 0.10;

/// True when the baseline's failure rate is confidently above the threshold.
pub fn baseline_is_internally_flaky(baseline: &TrialBatch) -> bool {
    wilson_interval(baseline.failures, baseline.total_runs, 0.95)
        .map(|(lower, _)| lower > BASELINE_INTERNAL_FAILURE_THRESHOLD)
        .unwrap_or(false)
}

/// The four-way verdict for the strongest comparison.
pub fn classify_failure(
    baseline: &TrialBatch,
    treatment: &TrialBatch,
    is_significant: bool,
) -> Classification {
    if baseline_is_internally_flaky(baseline) {
        return Classification::ApplicationInternal;
    }
    if !is_significant || treatment.failure_rate() <= baseline.failure_rate() {
        return Classification::NoEffect;
    }
    if baseline.failures > 0 {
        return Classification::EnvironmentExposed;
    }
    Classification::EnvironmentCaused
}
