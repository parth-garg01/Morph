//! Probabilistic bisection: locating a failure boundary with a flaky oracle.
//!
//! Each single trial updates a posterior over the boundary (see
//! `morph_stats::boundary`), and the next probe goes to the posterior median.
//! The answer is a credible interval, not a point, and the "never fails" and
//! "always fails" hypotheses stop the search from inventing a boundary.

use morph_stats::BoundaryPosterior;
use morph_types::{EventKind, SearchPoint, ThresholdMethod, ThresholdOutcome, ThresholdResult, TrialEvent};
use serde_json::json;

use crate::progress::{run_valid_trial, EngineError, Result, Sink, TrialSlot};
use crate::threshold::RunAtFn;

#[derive(Debug, Clone, Copy)]
pub struct BoundaryOptions {
    pub max_trials: u32,
    /// Stop once the credible interval is this narrow (default 2 % of range).
    pub precision: Option<f64>,
    pub credible_mass: f64,
    pub grid_size: usize,
    pub min_trials: u32,
    /// `true`: more is worse (latency, loss). `false`: less is worse (a limit).
    pub increasing: bool,
}

impl Default for BoundaryOptions {
    fn default() -> Self {
        Self {
            max_trials: 30,
            precision: None,
            credible_mass: 0.9,
            grid_size: 256,
            min_trials: 6,
            increasing: true,
        }
    }
}

/// Probabilistic bisection for the value of `parameter` at which failures
/// begin. A decreasing parameter is searched on its negation and every
/// reported value is mapped back, so callers see real units.
pub fn locate_boundary(
    parameter: &str,
    run_at: &mut RunAtFn<'_>,
    low: f64,
    high: f64,
    opts: BoundaryOptions,
    sink: Sink<'_>,
) -> Result<ThresholdResult> {
    if opts.increasing {
        return locate_increasing(parameter, &mut |x| run_at(x), low, high, opts, sink);
    }
    let mut flipped_sink = |mut ev: TrialEvent| {
        ev.param_value = ev.param_value.map(|v| -v);
        ev.boundary_estimate = ev.boundary_estimate.map(|v| -v);
        // The credible band swaps ends when the axis is mirrored.
        let (lo, hi) = (ev.safe_value, ev.failure_value);
        ev.safe_value = hi.map(|v| -v);
        ev.failure_value = lo.map(|v| -v);
        sink(ev);
    };
    let inner = locate_increasing(
        parameter,
        &mut |u| run_at(-u),
        -high,
        -low,
        opts,
        &mut flipped_sink,
    )?;
    let neg = |v: Option<f64>| v.map(|x| -x);
    Ok(ThresholdResult {
        boundary_estimate: neg(inner.boundary_estimate),
        credible_low: neg(inner.credible_high),
        credible_high: neg(inner.credible_low),
        safe_value: neg(inner.safe_value),
        failure_value: neg(inner.failure_value),
        search_points: inner
            .search_points
            .into_iter()
            .map(|p| SearchPoint { value: -p.value, ..p })
            .collect(),
        posterior: inner
            .posterior
            .into_iter()
            .rev()
            .map(|mut p| {
                p.value = -p.value;
                p
            })
            .collect(),
        dose_response: inner
            .dose_response
            .into_iter()
            .rev()
            .map(|mut p| {
                p.value = -p.value;
                p
            })
            .collect(),
        ..inner
    })
}

fn locate_increasing(
    parameter: &str,
    run_at: &mut dyn FnMut(f64) -> crate::progress::TrialOutcome,
    low: f64,
    high: f64,
    opts: BoundaryOptions,
    sink: Sink<'_>,
) -> Result<ThresholdResult> {
    if !(high > low) {
        return Err(EngineError::Input(format!(
            "high ({high}) must exceed low ({low})"
        )));
    }
    if opts.max_trials < 1 {
        return Err(EngineError::Input(format!(
            "max_trials must be >= 1, got {}",
            opts.max_trials
        )));
    }
    let precision = opts.precision.unwrap_or((high - low) * 0.02);
    if !(precision > 0.0) {
        return Err(EngineError::Input(format!(
            "precision must be > 0, got {precision}"
        )));
    }
    let mut post = BoundaryPosterior::new(low, high, opts.grid_size);
    sink(
        TrialEvent::new(EventKind::PhaseStart)
            .phase("threshold")
            .condition(parameter),
    );
    let mut points = Vec::new();

    // Anchor the ends first: two trials at each bound separate the
    // no-boundary hypotheses from a genuine boundary faster than bisection.
    let mut schedule = std::collections::VecDeque::from([low, high, high, low]);
    let mut trials: u32 = 0;
    while trials < opts.max_trials {
        let x = schedule.pop_front().unwrap_or_else(|| post.median());
        let slot = TrialSlot {
            condition: parameter,
            trial_index: Some(trials),
            total: None,
            param_value: Some(x),
        };
        let (passed, _, _) = run_valid_trial(&mut || run_at(x), slot, sink)?;
        post.update(x, !passed);
        trials += 1;

        let (lo, hi) = post.credible_interval(opts.credible_mass);
        let med = post.median();
        let probs = post.probabilities();
        let rate = if passed { 0.0 } else { 1.0 };
        points.push(SearchPoint {
            value: x,
            failure_rate: Some(rate),
            passed: Some(passed),
        });
        let mut ev = TrialEvent::new(EventKind::SearchProbe)
            .phase("threshold")
            .condition(parameter);
        ev.param_value = Some(x);
        ev.failures = Some(u32::from(!passed));
        ev.total = Some(1);
        ev.failure_rate = Some(rate);
        ev.safe_value = Some(lo);
        ev.failure_value = Some(hi);
        ev.boundary_estimate = Some(med);
        ev.extra.insert("passed".into(), json!(passed));
        ev.extra.insert("trial".into(), json!(trials));
        ev.extra
            .insert("boundary_in_range".into(), json!(probs.boundary_in_range));
        ev.extra.insert("never_fails".into(), json!(probs.never_fails));
        ev.extra.insert("always_fails".into(), json!(probs.always_fails));
        sink(ev);
        if trials >= opts.min_trials
            && schedule.is_empty()
            && (probs.boundary_in_range < 0.5 || hi - lo <= precision)
        {
            break;
        }
    }

    let probs = post.probabilities();
    let (floor, ceiling) = post.nuisance_estimate();
    let (lo, hi) = post.credible_interval(opts.credible_mass);
    let med = post.median();
    let in_range = probs.boundary_in_range >= 0.5;
    // A no-boundary verdict needs one no-boundary hypothesis to hold a
    // majority on its own; otherwise nothing is reported as safe or failing.
    let outcome = if in_range {
        ThresholdOutcome::BoundaryFound
    } else if probs.never_fails >= 0.5 {
        ThresholdOutcome::NeverFails
    } else if probs.always_fails >= 0.5 {
        ThresholdOutcome::AlwaysFails
    } else {
        ThresholdOutcome::Inconclusive
    };
    let result = ThresholdResult {
        safe_value: if in_range {
            Some(lo)
        } else if outcome == ThresholdOutcome::NeverFails {
            Some(high)
        } else {
            None
        },
        failure_value: if in_range {
            Some(hi)
        } else if outcome == ThresholdOutcome::AlwaysFails {
            Some(low)
        } else {
            None
        },
        boundary_estimate: in_range.then_some(med),
        search_points: points,
        outcome,
        method: ThresholdMethod::ProbabilisticBisection,
        credible_mass: Some(opts.credible_mass),
        credible_low: in_range.then_some(lo),
        credible_high: in_range.then_some(hi),
        probability_boundary_in_range: Some(probs.boundary_in_range),
        probability_never_fails: Some(probs.never_fails),
        probability_always_fails: Some(probs.always_fails),
        floor_failure_rate: Some(floor),
        ceiling_failure_rate: Some(ceiling),
        trials: Some(trials),
        posterior: post.posterior_points(),
        dose_response: post.dose_response(40),
        ..ThresholdResult::new(parameter)
    };
    let mut ev = TrialEvent::new(EventKind::PhaseDone)
        .phase("threshold")
        .condition(parameter);
    ev.safe_value = result.safe_value;
    ev.failure_value = result.failure_value;
    ev.boundary_estimate = result.boundary_estimate;
    ev.extra
        .insert("boundary_in_range".into(), json!(probs.boundary_in_range));
    ev.extra.insert("never_fails".into(), json!(probs.never_fails));
    ev.extra.insert("always_fails".into(), json!(probs.always_fails));
    ev.extra.insert("trials".into(), json!(trials));
    ev.extra.insert("outcome".into(), json!(outcome.as_str()));
    sink(ev);
    Ok(result)
}
