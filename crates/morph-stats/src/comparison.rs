//! Baseline against treatment with exact, directional tests.
//!
//! The hypothesis is directional ("this condition makes the app fail more"),
//! so the decision uses the one-sided Fisher exact test. Every comparison also
//! reports the risk difference with a 95 % Newcombe hybrid-score interval
//! (Newcombe 1998, method 10). Holm's step-down adjustment (Holm 1979) covers
//! the K candidates one experiment tests.

use morph_types::{ComparisonMethod, ComparisonResult, EffectLabel};

use crate::special::{fisher_one_sided, normal_ppf};

pub const SIGNIFICANCE_LEVEL: f64 = 0.05;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CompareError {
    #[error("need 0 <= failures <= total, got {0}/{1}")]
    Counts(u32, u32),
    #[error("failures cannot exceed total")]
    FailuresExceedTotal,
    #[error("alpha must be in (0, 1)")]
    Alpha,
}

/// Wilson score interval for a binomial proportion; `(0, 0)` for an empty batch.
pub fn wilson_interval(failures: u32, total: u32, confidence: f64) -> Result<(f64, f64), CompareError> {
    if total == 0 {
        return Ok((0.0, 0.0));
    }
    if failures > total {
        return Err(CompareError::Counts(failures, total));
    }
    let z = normal_ppf(1.0 - (1.0 - confidence) / 2.0);
    let n = f64::from(total);
    let p = f64::from(failures) / n;
    let denom = 1.0 + z * z / n;
    let centre = (p + z * z / (2.0 * n)) / denom;
    let half = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt() / denom;
    Ok(((centre - half).max(0.0), (centre + half).min(1.0)))
}

/// Newcombe hybrid-score interval for `treatment rate - baseline rate`;
/// `None` when either batch is empty.
pub fn newcombe_risk_difference_ci(
    baseline_failures: u32,
    baseline_total: u32,
    treatment_failures: u32,
    treatment_total: u32,
    confidence: f64,
) -> Option<(f64, f64)> {
    if baseline_total == 0 || treatment_total == 0 {
        return None;
    }
    let p_t = f64::from(treatment_failures) / f64::from(treatment_total);
    let p_b = f64::from(baseline_failures) / f64::from(baseline_total);
    let (l_t, u_t) = wilson_interval(treatment_failures, treatment_total, confidence).ok()?;
    let (l_b, u_b) = wilson_interval(baseline_failures, baseline_total, confidence).ok()?;
    let d = p_t - p_b;
    let lower = d - ((p_t - l_t).powi(2) + (u_b - p_b).powi(2)).sqrt();
    let upper = d + ((u_t - p_t).powi(2) + (p_b - l_b).powi(2)).sqrt();
    Some((lower.max(-1.0), upper.min(1.0)))
}

/// One-sided Fisher exact tests of a treatment against the baseline.
pub fn compare_failure_rates(
    condition_label: &str,
    baseline_failures: u32,
    baseline_total: u32,
    treatment_failures: u32,
    treatment_total: u32,
    alpha: f64,
) -> Result<ComparisonResult, CompareError> {
    if baseline_failures > baseline_total || treatment_failures > treatment_total {
        return Err(CompareError::FailuresExceedTotal);
    }
    if !(alpha > 0.0 && alpha < 1.0) {
        return Err(CompareError::Alpha);
    }
    // Treatment row first, so "greater" tests "treatment odds of failure
    // exceed the baseline's".
    let (p_increase, p_decrease) = fisher_one_sided(
        u64::from(treatment_failures),
        u64::from(treatment_total - treatment_failures),
        u64::from(baseline_failures),
        u64::from(baseline_total - baseline_failures),
    );
    let (effect_label, is_significant) = if p_increase < alpha {
        (EffectLabel::SignificantIncrease, true)
    } else if p_decrease < alpha {
        (EffectLabel::SignificantDecrease, true)
    } else {
        (EffectLabel::NoEffect, false)
    };
    let rate = |f: u32, n: u32| if n == 0 { 0.0 } else { f64::from(f) / f64::from(n) };
    Ok(ComparisonResult {
        condition_label: condition_label.to_string(),
        baseline_failures,
        baseline_total,
        treatment_failures,
        treatment_total,
        p_value: Some(p_increase),
        p_value_decrease: Some(p_decrease),
        is_significant,
        effect_label,
        method: ComparisonMethod::Fisher,
        alpha,
        risk_difference: Some(
            rate(treatment_failures, treatment_total) - rate(baseline_failures, baseline_total),
        ),
        risk_difference_ci: newcombe_risk_difference_ci(
            baseline_failures,
            baseline_total,
            treatment_failures,
            treatment_total,
            0.95,
        ),
        ..ComparisonResult::default()
    })
}

/// Holm step-down adjusted p-values, in input order.
pub fn holm_adjust(p_values: &[f64]) -> Vec<f64> {
    let k = p_values.len();
    let mut order: Vec<usize> = (0..k).collect();
    // A stable sort, as Python's `sorted` is.
    order.sort_by(|&i, &j| p_values[i].total_cmp(&p_values[j]));
    let mut adjusted = vec![0.0; k];
    let mut running: f64 = 0.0;
    for (rank, &idx) in order.iter().enumerate() {
        running = running.max((k - rank) as f64 * p_values[idx]);
        adjusted[idx] = running.min(1.0);
    }
    adjusted
}

/// Holm-adjust the increase p-values of one experiment's candidates. With a
/// single candidate nothing changes except `p_value_adjusted` being set.
pub fn apply_holm(comparisons: Vec<ComparisonResult>, alpha: f64) -> Vec<ComparisonResult> {
    if comparisons.len() < 2 {
        return comparisons
            .into_iter()
            .map(|c| ComparisonResult {
                p_value_adjusted: c.p_value,
                ..c
            })
            .collect();
    }
    let raw: Vec<f64> = comparisons.iter().map(|c| c.p_value.unwrap_or(1.0)).collect();
    let adjusted = holm_adjust(&raw);
    comparisons
        .into_iter()
        .zip(adjusted)
        .map(|(c, p_adj)| {
            let (label, sig) = if p_adj < alpha {
                (EffectLabel::SignificantIncrease, true)
            } else if c.effect_label == EffectLabel::SignificantDecrease {
                (EffectLabel::SignificantDecrease, true)
            } else {
                (EffectLabel::NoEffect, false)
            };
            ComparisonResult {
                p_value_adjusted: Some(p_adj),
                method: ComparisonMethod::FisherHolm,
                alpha,
                is_significant: sig,
                effect_label: label,
                ..c
            }
        })
        .collect()
}

/// Smallest n per arm at which perfect separation (0/n against n/n) can be
/// significant. With perfect separation the one-sided Fisher p is
/// `1 / C(2n, n)`; Holm across K candidates needs the smallest p below
/// `alpha / K`.
pub fn minimum_trials_for_significance(alpha: f64, hypotheses: usize, one_sided: bool) -> u32 {
    let bar = alpha / hypotheses.max(1) as f64;
    let mut n: u32 = 1;
    loop {
        let p = if one_sided { 1.0 } else { 2.0 } / central_binomial(n);
        if p < bar {
            return n;
        }
        n += 1;
    }
}

fn central_binomial(n: u32) -> f64 {
    // C(2n, n) as an exact product while it fits, then in floating point.
    let mut c: f64 = 1.0;
    for i in 1..=u64::from(n) {
        c = c * (u64::from(n) + i) as f64 / i as f64;
    }
    c.round()
}
