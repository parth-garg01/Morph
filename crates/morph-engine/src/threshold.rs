//! Deterministic bisection for a failure threshold.
//!
//! Halves the interval and takes a majority vote of `trials` runs at each
//! probe. Fine for a deterministic target; on a flaky one a single unlucky
//! vote sends it into the wrong half for good, so the default search is
//! [`crate::boundary::locate_boundary`].

use morph_types::{EventKind, SearchPoint, ThresholdMethod, ThresholdOutcome, ThresholdResult, TrialEvent};
use serde_json::json;

use crate::progress::{run_valid_trial, EngineError, Result, Sink, TrialOutcome, TrialSlot};

pub const DEFAULT_FAILURE_RATE_THRESHOLD: f64 = 0.5;

/// A one-argument trial callback: run once at `value`.
pub type RunAtFn<'a> = Box<dyn FnMut(f64) -> TrialOutcome + 'a>;

#[derive(Debug, Clone, Copy)]
pub struct BisectOptions {
    pub trials: u32,
    pub precision: f64,
    pub failure_rate_threshold: f64,
}

impl Default for BisectOptions {
    fn default() -> Self {
        Self {
            trials: 5,
            precision: 1.0,
            failure_rate_threshold: DEFAULT_FAILURE_RATE_THRESHOLD,
        }
    }
}

/// Bisection between `low` (expected to pass) and `high` (expected to fail).
/// Both ends are probed first: if `high` passes the outcome is `never_fails`,
/// if `low` fails it is `always_fails`.
pub fn search_threshold(
    parameter: &str,
    run_at: &mut RunAtFn<'_>,
    low: f64,
    high: f64,
    opts: BisectOptions,
    sink: Sink<'_>,
) -> Result<ThresholdResult> {
    let BisectOptions {
        trials,
        precision,
        failure_rate_threshold,
    } = opts;
    if trials < 1 {
        return Err(EngineError::Input(format!("trials must be >= 1, got {trials}")));
    }
    if !(precision > 0.0) {
        return Err(EngineError::Input(format!(
            "precision must be > 0, got {precision}"
        )));
    }
    if !(high > low) {
        return Err(EngineError::Input(format!(
            "high ({high}) must exceed low ({low})"
        )));
    }
    if !(0.0..1.0).contains(&failure_rate_threshold) {
        return Err(EngineError::Input(
            "failure_rate_threshold must be in [0, 1)".into(),
        ));
    }
    sink(
        TrialEvent::new(EventKind::PhaseStart)
            .phase("threshold")
            .condition(parameter),
    );
    let mut points: Vec<SearchPoint> = Vec::new();
    let mut safe_value = low;
    let mut failure_value = high;

    let mut probe = |value: f64, safe: f64, fail: f64, points: &mut Vec<SearchPoint>, sink: Sink<'_>| {
        let mut failures = 0;
        for i in 0..trials {
            let slot = TrialSlot {
                condition: parameter,
                trial_index: Some(i),
                total: Some(trials),
                param_value: Some(value),
            };
            let (passed, _, _) = run_valid_trial(&mut || run_at(value), slot, sink)?;
            if !passed {
                failures += 1;
            }
        }
        let rate = f64::from(failures) / f64::from(trials);
        let point_passed = rate <= failure_rate_threshold;
        points.push(SearchPoint {
            value,
            failure_rate: Some(rate),
            passed: Some(point_passed),
        });
        let mut ev = TrialEvent::new(EventKind::SearchProbe)
            .phase("threshold")
            .condition(parameter);
        ev.param_value = Some(value);
        ev.failures = Some(failures);
        ev.total = Some(trials);
        ev.failure_rate = Some(rate);
        ev.safe_value = Some(safe);
        ev.failure_value = Some(fail);
        ev.extra.insert("passed".into(), json!(point_passed));
        sink(ev);
        Ok::<f64, EngineError>(rate)
    };

    let finish = |outcome: ThresholdOutcome,
                  safe: Option<f64>,
                  fail: Option<f64>,
                  estimate: Option<f64>,
                  points: Vec<SearchPoint>,
                  sink: Sink<'_>| {
        let mut ev = TrialEvent::new(EventKind::PhaseDone)
            .phase("threshold")
            .condition(parameter);
        ev.safe_value = safe;
        ev.failure_value = fail;
        ev.boundary_estimate = estimate;
        ev.extra.insert("outcome".into(), json!(outcome.as_str()));
        ev.extra.insert("trials_per_probe".into(), json!(trials));
        ev.extra.insert("probes".into(), json!(points.len()));
        sink(ev);
        ThresholdResult {
            safe_value: safe,
            failure_value: fail,
            boundary_estimate: estimate,
            search_points: points,
            outcome,
            method: ThresholdMethod::Bisection,
            trials: Some(trials),
            ..ThresholdResult::new(parameter)
        }
    };

    if probe(high, safe_value, failure_value, &mut points, sink)? <= failure_rate_threshold {
        return Ok(finish(
            ThresholdOutcome::NeverFails,
            Some(high),
            None,
            None,
            points,
            sink,
        ));
    }
    if probe(low, safe_value, failure_value, &mut points, sink)? > failure_rate_threshold {
        return Ok(finish(
            ThresholdOutcome::AlwaysFails,
            None,
            Some(low),
            None,
            points,
            sink,
        ));
    }
    while failure_value - safe_value > precision {
        let mid = (safe_value + failure_value) / 2.0;
        if probe(mid, safe_value, failure_value, &mut points, sink)? > failure_rate_threshold {
            failure_value = mid;
        } else {
            safe_value = mid;
        }
    }
    let estimate = (safe_value + failure_value) / 2.0;
    Ok(finish(
        ThresholdOutcome::BoundaryFound,
        Some(safe_value),
        Some(failure_value),
        Some(estimate),
        points,
        sink,
    ))
}
