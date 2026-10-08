//! What a trial returns, how invalid trials are retried, and the engine's
//! error type.

use std::time::Instant;

use morph_types::{EventKind, RunResult, TrialEvent};
use serde_json::json;

/// Longest stdout/stderr tail an event carries.
pub const TAIL_CHARS: usize = 2000;
/// First attempt plus up to two retries.
pub const INVALID_TRIAL_ATTEMPTS: u32 = 3;

/// What one trial callback produced.
#[derive(Debug, Clone)]
pub enum TrialOutcome {
    /// Pass (`true`) or fail, with nothing else to report.
    Passed(bool),
    /// A full run, so events can carry output and timing.
    Run(Box<RunResult>),
    /// The caller asked to stop; the engine returns [`EngineError::Cancelled`].
    Cancelled,
}

impl From<bool> for TrialOutcome {
    fn from(b: bool) -> Self {
        Self::Passed(b)
    }
}

impl From<RunResult> for TrialOutcome {
    fn from(r: RunResult) -> Self {
        Self::Run(Box::new(r))
    }
}

/// Problems that are not verdicts.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EngineError {
    /// A trial could not run at all (exit 2/126/127, launch failure), even
    /// after retries. Report a setup problem, never a verdict.
    #[error("condition '{condition}': trial was invalid on {attempts} consecutive attempts{}", .reason.as_ref().map(|r| format!(": {r}")).unwrap_or_default())]
    InvalidTrial {
        condition: String,
        reason: Option<String>,
        attempts: u32,
    },
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Input(String),
}

pub type Result<T> = std::result::Result<T, EngineError>;

/// The event sink every engine function takes.
pub type Sink<'a> = &'a mut dyn FnMut(TrialEvent);

/// The last `TAIL_CHARS` characters of `text`, or `None` when it is empty.
pub fn tail(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let count = text.chars().count();
    Some(if count > TAIL_CHARS {
        text.chars().skip(count - TAIL_CHARS).collect()
    } else {
        text.to_string()
    })
}

/// Where one trial ran, for the events it emits.
#[derive(Debug, Clone, Copy, Default)]
pub struct TrialSlot<'a> {
    pub condition: &'a str,
    pub trial_index: Option<u32>,
    pub total: Option<u32>,
    pub param_value: Option<f64>,
}

/// Run one trial, retrying while the runtime reports it invalid.
///
/// Each invalid attempt emits a `trial` event with `passed: null` and
/// `extra.invalid = true`. Returns `(passed, result, elapsed_ms)`.
pub fn run_valid_trial(
    run: &mut dyn FnMut() -> TrialOutcome,
    slot: TrialSlot<'_>,
    sink: Sink<'_>,
) -> Result<(bool, Option<RunResult>, f64)> {
    let mut reason = None;
    for attempt in 0..INVALID_TRIAL_ATTEMPTS {
        let start = Instant::now();
        let raw = run();
        let mut elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        let (passed, result) = match raw {
            TrialOutcome::Passed(p) => (p, None),
            TrialOutcome::Run(r) => (r.passed, Some(*r)),
            TrialOutcome::Cancelled => return Err(EngineError::Cancelled),
        };
        let Some(result) = result else {
            return Ok((passed, None, elapsed_ms));
        };
        if result.duration_ms != 0.0 {
            elapsed_ms = result.duration_ms;
        }
        if !result.invalid {
            return Ok((passed, Some(result), elapsed_ms));
        }
        reason = result
            .invalid_reason
            .clone()
            .or_else(|| result.error_message.clone())
            .or_else(|| result.error_type.clone());
        let mut ev = TrialEvent::new(EventKind::Trial).condition(slot.condition);
        ev.trial_index = slot.trial_index;
        ev.total = slot.total;
        ev.duration_ms = Some(elapsed_ms);
        ev.error_type = result.error_type.clone();
        ev.stdout_tail = tail(&result.stdout);
        ev.stderr_tail = tail(&result.stderr);
        ev.param_value = slot.param_value;
        ev.extra.insert("invalid".into(), json!(true));
        ev.extra.insert("reason".into(), json!(reason));
        ev.extra.insert("attempt".into(), json!(attempt + 1));
        sink(ev);
    }
    Err(EngineError::InvalidTrial {
        condition: slot.condition.to_string(),
        reason,
        attempts: INVALID_TRIAL_ATTEMPTS,
    })
}

/// A `trial` event for a finished, valid trial.
pub fn trial_event(
    condition: &str,
    trial_index: u32,
    total: u32,
    passed: bool,
    elapsed_ms: f64,
    failures_so_far: u32,
    result: Option<&RunResult>,
) -> TrialEvent {
    let mut ev = TrialEvent::new(EventKind::Trial).condition(condition);
    ev.trial_index = Some(trial_index);
    ev.total = Some(total);
    ev.passed = Some(passed);
    ev.duration_ms = Some(elapsed_ms);
    ev.failures_so_far = Some(failures_so_far);
    if let Some(r) = result {
        ev.error_type = r.error_type.clone();
        ev.stdout_tail = tail(&r.stdout);
        ev.stderr_tail = tail(&r.stderr);
    }
    ev
}
