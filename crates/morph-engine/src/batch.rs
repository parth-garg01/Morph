//! Fixed-N isolation and the 2x2 interaction test.
//!
//! Each candidate is tested against a shared baseline with a one-sided Fisher
//! exact test; with two or more candidates the p-values are Holm-adjusted so
//! the family-wise error stays at alpha. These p-values are only honest if
//! nobody stopped early, so they are computed once, at the end.

use morph_stats::{
    apply_holm, baseline_is_internally_flaky, classify_failure, compare_failure_rates,
    interaction_probability, minimum_trials_for_significance, INTERACTION_DRAWS,
};
use morph_types::pyfmt::{fmt_g, g};
use morph_types::{
    Classification, ComparisonResult, EffectLabel, EventKind, ExperimentResult, TrialBatch, TrialEvent,
};
use serde::Serialize;
use serde_json::{json, Map};

use crate::progress::{run_valid_trial, trial_event, EngineError, Result, Sink, TrialSlot};
use crate::sequential::RunFn;

/// Posterior probability of super-additivity needed to confirm an interaction.
pub const INTERACTION_CONFIRMATION_PROBABILITY: f64 = 0.95;

/// Run `n` trials of one condition.
pub fn run_trials(
    run: &mut RunFn<'_>,
    n: u32,
    condition_label: &str,
    profile_overrides: Option<Map<String, serde_json::Value>>,
    sink: Sink<'_>,
) -> Result<TrialBatch> {
    if n < 1 {
        return Err(EngineError::Input(format!("n must be >= 1, got {n}")));
    }
    let mut start = TrialEvent::new(EventKind::ConditionStart).condition(condition_label);
    start.total = Some(n);
    sink(start);

    let mut failures = 0;
    let mut run_results = Vec::new();
    for i in 0..n {
        let slot = TrialSlot {
            condition: condition_label,
            trial_index: Some(i),
            total: Some(n),
            param_value: None,
        };
        let (passed, result, elapsed_ms) = run_valid_trial(&mut **run, slot, sink)?;
        if !passed {
            failures += 1;
        }
        sink(trial_event(
            condition_label,
            i,
            n,
            passed,
            elapsed_ms,
            failures,
            result.as_ref(),
        ));
        if let Some(r) = result {
            run_results.push(r);
        }
    }
    let batch = TrialBatch {
        profile_overrides: profile_overrides.unwrap_or_default(),
        run_results,
        ..TrialBatch::new(condition_label, n, failures)
    };
    let mut done = TrialEvent::new(EventKind::ConditionDone).condition(condition_label);
    done.total = Some(n);
    done.failures = Some(failures);
    done.failure_rate = Some(batch.failure_rate());
    sink(done);
    Ok(batch)
}

/// One-sided Fisher of `treatment` against `baseline`, keeping the treatment
/// batch (and its runs) on the result.
pub fn compare_batches(
    baseline: &TrialBatch,
    treatment: &TrialBatch,
    alpha: f64,
) -> Result<ComparisonResult> {
    let cmp = compare_failure_rates(
        &treatment.condition_label,
        baseline.failures,
        baseline.total_runs,
        treatment.failures,
        treatment.total_runs,
        alpha,
    )
    .map_err(|e| EngineError::Input(e.to_string()))?;
    Ok(ComparisonResult {
        treatment: Some(treatment.clone()),
        ..cmp
    })
}

fn emit_comparison(sink: Sink<'_>, treatment: &TrialBatch, cmp: &ComparisonResult) {
    let mut ev = TrialEvent::new(EventKind::Comparison).condition(&treatment.condition_label);
    ev.failures = Some(treatment.failures);
    ev.failure_rate = Some(treatment.failure_rate());
    ev.p_value = cmp.p_value;
    ev.is_significant = Some(cmp.is_significant);
    ev.effect_label = Some(cmp.effect_label.as_str().into());
    ev.extra.insert("method".into(), json!(cmp.method.as_str()));
    ev.extra
        .insert("p_value_adjusted".into(), json!(cmp.p_value_adjusted));
    ev.extra
        .insert("risk_difference".into(), json!(cmp.risk_difference));
    ev.extra.insert(
        "risk_difference_ci".into(),
        json!(cmp.risk_difference_ci.map(|(a, b)| vec![a, b])),
    );
    sink(ev);
}

/// The warning to attach when `n` trials per arm can never reach significance.
pub fn small_sample_warning(n: u32, hypotheses: usize, alpha: f64) -> Option<String> {
    let minimum = minimum_trials_for_significance(alpha, hypotheses, true);
    if n >= minimum {
        return None;
    }
    let across = if hypotheses > 1 {
        format!(" across {hypotheses} candidates")
    } else {
        String::new()
    };
    Some(format!(
        "n={n} trials per condition can never reach significance at alpha={}{across}: even 0/{n} vs {n}/{n} \
         is not significant. Use at least n={minimum}. Any 'no_effect' verdict below is absence of evidence, \
         not evidence of absence.",
        g(alpha)
    ))
}

/// A shared baseline, then each candidate, each compared against the baseline
/// (Holm-adjusted with two or more candidates).
pub fn isolate_variables(
    baseline_run: &mut RunFn<'_>,
    candidates: &mut [(String, RunFn<'_>)],
    n: u32,
    alpha: f64,
    sink: Sink<'_>,
) -> Result<(TrialBatch, Vec<ComparisonResult>)> {
    if candidates.is_empty() {
        return Err(EngineError::Input(
            "at least one candidate condition is required".into(),
        ));
    }
    let warning = small_sample_warning(n, candidates.len(), alpha);
    let mut start = TrialEvent::new(EventKind::PhaseStart).phase("isolation");
    start
        .extra
        .insert("warnings".into(), json!(warning.iter().collect::<Vec<_>>()));
    start.extra.insert("n".into(), json!(n));
    start.extra.insert("alpha".into(), json!(alpha));
    sink(start);

    let baseline = run_trials(baseline_run, n, "baseline", None, sink)?;
    let mut raw = Vec::with_capacity(candidates.len());
    for (label, run) in candidates.iter_mut() {
        let treatment = run_trials(run, n, label, None, sink)?;
        raw.push(compare_batches(&baseline, &treatment, alpha)?);
    }
    let comparisons = apply_holm(raw, alpha);
    for cmp in &comparisons {
        emit_comparison(sink, cmp.treatment.as_ref().expect("treatment kept"), cmp);
    }
    sink(TrialEvent::new(EventKind::PhaseDone).phase("isolation"));
    Ok((baseline, comparisons))
}

/// End-to-end fixed-N isolation: picks the strongest significant condition
/// (smallest adjusted p, then highest failure rate) and classifies it.
pub fn run_experiment(
    baseline_run: &mut RunFn<'_>,
    candidates: &mut [(String, RunFn<'_>)],
    n: u32,
    alpha: f64,
    sink: Sink<'_>,
) -> Result<ExperimentResult> {
    let k_candidates = candidates.len();
    let (baseline, comparisons) = isolate_variables(baseline_run, candidates, n, alpha, sink)?;
    let warnings: Vec<String> = small_sample_warning(n, k_candidates, alpha).into_iter().collect();

    let key = |c: &ComparisonResult| {
        (
            c.p_value_adjusted.or(c.p_value).unwrap_or(1.0),
            -c.treatment_failure_rate(),
        )
    };
    let mut strongest: Option<&ComparisonResult> = None;
    for c in comparisons
        .iter()
        .filter(|c| c.effect_label == EffectLabel::SignificantIncrease)
    {
        if strongest.is_none_or(|s| key(c) < key(s)) {
            strongest = Some(c);
        }
    }

    let k = comparisons.len();
    let family = if k > 1 {
        format!(
            " (K={k} candidates, family-wise error controlled at alpha={} by Holm)",
            g(alpha)
        )
    } else {
        String::new()
    };
    let (classification, strongest_condition, mut summary) = match strongest {
        None => (
            if baseline_is_internally_flaky(&baseline) {
                Classification::ApplicationInternal
            } else {
                Classification::NoEffect
            },
            "none".to_string(),
            format!(
                "No candidate condition produced a statistically significant increase in failures{family}."
            ),
        ),
        Some(s) => {
            let treatment = s.treatment.clone().unwrap_or_else(|| {
                TrialBatch::new(s.condition_label.clone(), s.treatment_total, s.treatment_failures)
            });
            let mut p_text = format!("one-sided p={}", fmt_g(s.p_value.unwrap_or(1.0), 4));
            if let (true, Some(adj)) = (k > 1, s.p_value_adjusted) {
                p_text += &format!(", Holm-adjusted p={}", fmt_g(adj, 4));
            }
            let rd = s.risk_difference.unwrap_or(0.0);
            let ci_text = s
                .risk_difference_ci
                .map(|(lo, hi)| format!(", risk difference {rd:+.2} (95% CI {lo:+.2} to {hi:+.2})"))
                .unwrap_or_default();
            (
                classify_failure(&baseline, &treatment, s.is_significant),
                s.condition_label.clone(),
                format!(
                    "Baseline failed {}/{} runs; '{}' failed {}/{} ({p_text}{ci_text}){family}.",
                    baseline.failures,
                    baseline.total_runs,
                    s.condition_label,
                    s.treatment_failures,
                    s.treatment_total
                ),
            )
        }
    };
    if !warnings.is_empty() {
        summary = format!("WARNING: {} {summary}", warnings.join(" "));
    }

    let mut v = TrialEvent::new(EventKind::Verdict).phase("isolation");
    v.classification = Some(classification.as_str().into());
    v.strongest_condition = Some(strongest_condition.clone());
    v.p_value = strongest.and_then(|s| s.p_value);
    v.is_significant = strongest.map(|s| s.is_significant);
    v.extra.insert("summary".into(), json!(summary));
    v.extra.insert("warnings".into(), json!(warnings));
    v.extra.insert("n".into(), json!(n));
    v.extra.insert("alpha".into(), json!(alpha));
    sink(v);

    Ok(ExperimentResult {
        baseline: Some(baseline),
        comparisons,
        classification,
        strongest_condition,
        summary,
        warnings,
        ..ExperimentResult::default()
    })
}

/// The four cells of a 2x2 run and what they show.
#[derive(Debug, Clone, Serialize)]
pub struct InteractionResult {
    pub neither: TrialBatch,
    pub a_only: TrialBatch,
    pub b_only: TrialBatch,
    pub both: TrialBatch,
    pub a_alone_comparison: ComparisonResult,
    pub b_alone_comparison: ComparisonResult,
    pub combined_comparison: ComparisonResult,
    pub interaction_probability: f64,
    pub excess_failure_rate: f64,
    pub interaction_confirmed: bool,
}

/// The four callbacks of a 2x2 design.
pub struct InteractionCells<'a> {
    pub neither: RunFn<'a>,
    pub a: RunFn<'a>,
    pub b: RunFn<'a>,
    pub both: RunFn<'a>,
}

/// Run all four cells and test the interaction.
///
/// Confirmed only when the posterior probability of super-additivity exceeds
/// 0.95, the combination is a significant increase, and neither single
/// condition is on its own at least as strong. "A alone was not significant
/// at n=5" is never treated as "A alone has no effect".
pub fn detect_interaction(
    cells: &mut InteractionCells<'_>,
    label_a: &str,
    label_b: &str,
    n: u32,
    alpha: f64,
    seed: u64,
    sink: Sink<'_>,
) -> Result<InteractionResult> {
    sink(TrialEvent::new(EventKind::PhaseStart).phase("interaction"));
    let both_label = format!("{label_a}+{label_b}");
    let neither = run_trials(&mut cells.neither, n, "neither", None, sink)?;
    let a_only = run_trials(&mut cells.a, n, label_a, None, sink)?;
    let b_only = run_trials(&mut cells.b, n, label_b, None, sink)?;
    let both = run_trials(&mut cells.both, n, &both_label, None, sink)?;

    let a_alone = compare_batches(&neither, &a_only, alpha)?;
    let b_alone = compare_batches(&neither, &b_only, alpha)?;
    let combined = compare_batches(&neither, &both, alpha)?;
    for (t, c) in [(&a_only, &a_alone), (&b_only, &b_alone), (&both, &combined)] {
        emit_comparison(sink, t, c);
    }

    let prob = interaction_probability(&neither, &a_only, &b_only, &both, INTERACTION_DRAWS, seed);
    let excess = both.failure_rate() - a_only.failure_rate() - b_only.failure_rate() + neither.failure_rate();
    let weaker = |c: &ComparisonResult, b: &TrialBatch| {
        c.effect_label != EffectLabel::SignificantIncrease || b.failure_rate() < both.failure_rate()
    };
    let confirmed = prob > INTERACTION_CONFIRMATION_PROBABILITY
        && combined.effect_label == EffectLabel::SignificantIncrease
        && weaker(&a_alone, &a_only)
        && weaker(&b_alone, &b_only);

    let mut v = TrialEvent::new(EventKind::Verdict)
        .phase("interaction")
        .condition(&both_label);
    v.is_significant = Some(combined.is_significant);
    v.p_value = combined.p_value;
    v.extra.insert("interaction_confirmed".into(), json!(confirmed));
    v.extra.insert("interaction_probability".into(), json!(prob));
    v.extra.insert("excess_failure_rate".into(), json!(excess));
    v.extra.insert(
        "single_rates".into(),
        json!({ label_a: a_only.failure_rate(), label_b: b_only.failure_rate() }),
    );
    v.extra.insert("combined_rate".into(), json!(both.failure_rate()));
    sink(v);
    sink(TrialEvent::new(EventKind::PhaseDone).phase("interaction"));

    Ok(InteractionResult {
        neither,
        a_only,
        b_only,
        both,
        a_alone_comparison: a_alone,
        b_alone_comparison: b_alone,
        combined_comparison: combined,
        interaction_probability: prob,
        excess_failure_rate: excess,
        interaction_confirmed: confirmed,
    })
}
