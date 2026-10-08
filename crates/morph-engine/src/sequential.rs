//! Sequential causal isolation: interleaved trials, anytime-valid stopping.
//!
//! Each round runs one baseline trial and one trial per still-active
//! candidate, rotating the order so no candidate always follows the baseline.
//! Every candidate trial is paired with that round's baseline trial and feeds
//! the candidate's e-process. A candidate stops once its e-value reaches
//! `K / alpha`, or when the round budget runs out.

use std::collections::HashSet;

use morph_stats::{
    baseline_is_internally_flaky, classify_failure, compare_failure_rates, PairedEvidence, SIGNIFICANCE_LEVEL,
};
use morph_types::pyfmt::fmt_g;
use morph_types::{
    Classification, ComparisonMethod, ComparisonResult, EffectLabel, EventKind, ExperimentResult, RunResult,
    TrialBatch, TrialEvent,
};
use serde_json::{json, Value};

use crate::progress::{run_valid_trial, trial_event, EngineError, Result, Sink, TrialOutcome, TrialSlot};

/// A zero-argument trial callback.
pub type RunFn<'a> = Box<dyn FnMut() -> TrialOutcome + 'a>;

/// Knobs for [`run_sequential_experiment`].
#[derive(Debug, Clone, Copy)]
pub struct SequentialOptions {
    /// Trials per condition, and per baseline.
    pub max_rounds: u32,
    pub alpha: f64,
    /// Rounds before a candidate may be declared decisive.
    pub min_rounds: u32,
}

impl Default for SequentialOptions {
    fn default() -> Self {
        Self {
            max_rounds: 12,
            alpha: SIGNIFICANCE_LEVEL,
            min_rounds: 3,
        }
    }
}

/// One condition's trials, turned into a batch at the end.
pub(crate) struct Arm {
    pub label: String,
    pub results: Vec<RunResult>,
    pub outcomes: Vec<bool>,
}

impl Arm {
    pub fn new(label: &str) -> Self {
        Self {
            label: label.to_string(),
            results: Vec::new(),
            outcomes: Vec::new(),
        }
    }

    pub fn failures(&self) -> u32 {
        self.outcomes.iter().filter(|ok| !**ok).count() as u32
    }

    pub fn batch(&self) -> TrialBatch {
        TrialBatch {
            run_results: self.results.clone(),
            ..TrialBatch::new(self.label.clone(), self.outcomes.len() as u32, self.failures())
        }
    }

    fn run_one(&mut self, run: &mut RunFn<'_>, total: u32, sink: Sink<'_>) -> Result<bool> {
        let slot = TrialSlot {
            condition: &self.label,
            trial_index: Some(self.outcomes.len() as u32),
            total: Some(total),
            param_value: None,
        };
        let (passed, result, elapsed_ms) = run_valid_trial(&mut **run, slot, sink)?;
        if let Some(r) = &result {
            self.results.push(r.clone());
        }
        self.outcomes.push(passed);
        sink(trial_event(
            &self.label,
            self.outcomes.len() as u32 - 1,
            total,
            passed,
            elapsed_ms,
            self.failures(),
            result.as_ref(),
        ));
        Ok(passed)
    }
}

fn evidence_summary(ev: &PairedEvidence) -> serde_json::Map<String, Value> {
    let finite = |x: f64| if x.is_finite() { json!(x) } else { Value::Null };
    let mut m = serde_json::Map::new();
    m.insert("label".into(), json!(ev.label));
    m.insert("pairs".into(), json!(ev.pairs));
    m.insert("discordant".into(), json!(ev.discordant));
    m.insert("treatment_worse".into(), json!(ev.treatment_worse));
    m.insert("baseline_worse".into(), json!(ev.baseline_worse));
    m.insert("both_failed".into(), json!(ev.both_failed));
    m.insert("both_passed".into(), json!(ev.both_passed));
    m.insert("e_value".into(), finite(ev.e_value()));
    m.insert("log10_e".into(), finite(ev.log10_e()));
    m.insert("anytime_p".into(), finite(ev.anytime_p()));
    m
}

/// Paired, round-robin isolation with anytime-valid early stopping.
///
/// `candidates` keeps its order: it decides the rotation and the order of the
/// comparisons in the result.
pub fn run_sequential_experiment(
    baseline_run: &mut RunFn<'_>,
    candidates: &mut [(String, RunFn<'_>)],
    opts: SequentialOptions,
    sink: Sink<'_>,
) -> Result<ExperimentResult> {
    if candidates.is_empty() {
        return Err(EngineError::Input(
            "at least one candidate condition is required".into(),
        ));
    }
    if opts.max_rounds < 1 {
        return Err(EngineError::Input("max_rounds must be >= 1".into()));
    }
    let labels: Vec<String> = candidates.iter().map(|(l, _)| l.clone()).collect();
    let k = labels.len();
    let alpha = opts.alpha;
    let threshold = PairedEvidence::threshold(alpha, k).map_err(|e| EngineError::Input(e.to_string()))?;
    let mut baseline = Arm::new("baseline");
    let mut arms: Vec<Arm> = labels.iter().map(|l| Arm::new(l)).collect();
    let mut evidence: Vec<PairedEvidence> = labels.iter().map(PairedEvidence::new).collect();
    let mut active: HashSet<usize> = (0..k).collect();
    let mut stopped_early = vec![false; k];

    sink(
        TrialEvent::new(EventKind::PhaseStart)
            .phase("isolation")
            .extra("mode", "sequential"),
    );
    let mut start = TrialEvent::new(EventKind::ConditionStart).condition("baseline");
    start.total = Some(opts.max_rounds);
    sink(start);
    for label in &labels {
        let mut ev = TrialEvent::new(EventKind::ConditionStart).condition(label);
        ev.total = Some(opts.max_rounds);
        sink(ev);
    }

    for rnd in 0..opts.max_rounds as usize {
        if active.is_empty() {
            break;
        }
        let base_ok = baseline.run_one(baseline_run, opts.max_rounds, sink)?;
        for i in 0..k {
            let idx = (i + rnd) % k;
            if !active.contains(&idx) {
                continue;
            }
            let ok = arms[idx].run_one(&mut candidates[idx].1, opts.max_rounds, sink)?;
            let ev = &mut evidence[idx];
            ev.update(base_ok, ok);
            let decisive = rnd as u32 + 1 >= opts.min_rounds && ev.decisive(alpha, k);
            let arm = &arms[idx];
            let mut e = TrialEvent::new(EventKind::Evidence).condition(&labels[idx]);
            e.e_value = Some(ev.e_value());
            e.evidence_threshold = Some(threshold);
            e.pairs = Some(ev.pairs);
            e.decisive = Some(decisive);
            e.p_value = Some(ev.anytime_p());
            e.failures = Some(arm.failures());
            e.failure_rate = Some(f64::from(arm.failures()) / arm.outcomes.len() as f64);
            e.extra = evidence_summary(ev);
            sink(e);
            if decisive {
                active.remove(&idx);
                stopped_early[idx] = (rnd as u32) + 1 < opts.max_rounds;
            }
        }
    }

    let baseline_batch = baseline.batch();
    let mut done = TrialEvent::new(EventKind::ConditionDone).condition("baseline");
    done.total = Some(baseline_batch.total_runs);
    done.failures = Some(baseline_batch.failures);
    done.failure_rate = Some(baseline_batch.failure_rate());
    sink(done);

    let mut comparisons = Vec::with_capacity(k);
    for (idx, label) in labels.iter().enumerate() {
        let batch = arms[idx].batch();
        let ev = &evidence[idx];
        let fisher = compare_failure_rates(
            label,
            baseline_batch.failures,
            baseline_batch.total_runs,
            batch.failures,
            batch.total_runs,
            SIGNIFICANCE_LEVEL,
        )
        .map_err(|e| EngineError::Input(e.to_string()))?;
        // The decision is the sequential one. Fisher's p on the final batch is
        // kept in `p_value_adjusted` only for readers who want the familiar
        // number; it is not valid after optional stopping.
        let significant = ev.decisive(alpha, k) && ev.pairs >= opts.min_rounds;
        let cmp = ComparisonResult {
            method: ComparisonMethod::PairedEValue,
            alpha,
            treatment: Some(batch.clone()),
            e_value: Some(ev.e_value()),
            pairs: Some(ev.pairs),
            stopped_early: Some(stopped_early[idx]),
            p_value: Some(ev.anytime_p()),
            p_value_adjusted: fisher.p_value,
            is_significant: significant,
            effect_label: if significant {
                EffectLabel::SignificantIncrease
            } else {
                EffectLabel::NoEffect
            },
            ..fisher
        };
        let mut done = TrialEvent::new(EventKind::ConditionDone).condition(label);
        done.total = Some(batch.total_runs);
        done.failures = Some(batch.failures);
        done.failure_rate = Some(batch.failure_rate());
        sink(done);
        let mut c = TrialEvent::new(EventKind::Comparison).condition(label);
        c.failures = Some(batch.failures);
        c.failure_rate = Some(batch.failure_rate());
        c.p_value = cmp.p_value;
        c.e_value = cmp.e_value;
        c.pairs = cmp.pairs;
        c.is_significant = Some(cmp.is_significant);
        c.effect_label = Some(cmp.effect_label.as_str().into());
        c.extra.insert("method".into(), json!("paired_e_value"));
        c.extra.insert("stopped_early".into(), json!(stopped_early[idx]));
        sink(c);
        comparisons.push(cmp);
    }
    sink(TrialEvent::new(EventKind::PhaseDone).phase("isolation"));

    // Strongest: the largest e-value, then the highest failure rate; the first
    // of equals wins, as Python's max() does.
    let mut strongest: Option<&ComparisonResult> = None;
    for c in comparisons
        .iter()
        .filter(|c| c.effect_label == EffectLabel::SignificantIncrease)
    {
        let key = (c.e_value.unwrap_or(0.0), c.treatment_failure_rate());
        if strongest.is_none_or(|s| key > (s.e_value.unwrap_or(0.0), s.treatment_failure_rate())) {
            strongest = Some(c);
        }
    }

    let (classification, strongest_condition, summary) = match strongest {
        None => (
            if baseline_is_internally_flaky(&baseline_batch) {
                Classification::ApplicationInternal
            } else {
                Classification::NoEffect
            },
            "none".to_string(),
            format!(
                "No candidate reached the evidence threshold (E >= {threshold:.0}) within {} rounds.",
                opts.max_rounds
            ),
        ),
        Some(s) => {
            let idx = labels
                .iter()
                .position(|l| *l == s.condition_label)
                .expect("known label");
            let treatment = arms[idx].batch();
            (
                classify_failure(&baseline_batch, &treatment, true),
                s.condition_label.clone(),
                format!(
                    "Baseline failed {}/{}; '{}' failed {}/{} (E = {} after {} pairs, anytime p = {}).",
                    baseline_batch.failures,
                    baseline_batch.total_runs,
                    s.condition_label,
                    s.treatment_failures,
                    s.treatment_total,
                    fmt_g(s.e_value.unwrap_or(0.0), 3),
                    s.pairs.unwrap_or(0),
                    fmt_g(s.p_value.unwrap_or(1.0), 3),
                ),
            )
        }
    };

    let mut v = TrialEvent::new(EventKind::Verdict).phase("isolation");
    v.classification = Some(classification.as_str().into());
    v.strongest_condition = Some(strongest_condition.clone());
    v.p_value = strongest.and_then(|s| s.p_value);
    v.e_value = strongest.and_then(|s| s.e_value);
    v.is_significant = strongest.map(|s| s.is_significant);
    v.extra.insert("summary".into(), json!(summary));
    v.extra.insert("mode".into(), json!("sequential"));
    sink(v);

    Ok(ExperimentResult {
        baseline: Some(baseline_batch),
        comparisons,
        classification,
        strongest_condition,
        summary,
        ..ExperimentResult::default()
    })
}
