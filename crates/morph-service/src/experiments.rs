//! The use cases: isolation, threshold search and the minimal condition set.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use morph_engine::{
    locate_boundary, run_experiment, run_sequential_experiment, search_threshold, BisectOptions,
    BoundaryOptions, RunAtFn, RunFn, SequentialOptions, Sink, TrialOutcome,
};
use morph_runtime::{Controller, RunSpec};
use morph_types::profile::{check_numeric, NUMERIC_BOUNDS};
use morph_types::{
    EnvironmentProfile, EventKind, ExperimentResult, NetworkInfo, ProfileField, RunResult, ThresholdResult,
    TrialEvent,
};
use serde::Serialize;
use serde_json::{json, Value};

use crate::defaults;
use crate::errors::{is_setup_error, setup_error_message, Result, ServiceError};

/// A flag a background job checks between trials.
pub type StopFlag = Arc<AtomicBool>;

fn stopped(stop: Option<&StopFlag>) -> bool {
    stop.is_some_and(|s| s.load(Ordering::Relaxed))
}

// ------------------------------------------------------------------ profiles

/// Read an `EnvironmentProfile` JSON file, with a clear error.
pub fn load_profile_file(path: &std::path::Path) -> Result<EnvironmentProfile> {
    if !path.is_file() {
        return Err(ServiceError::Invalid(format!(
            "Profile file '{}' not found",
            path.display()
        )));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| ServiceError::Invalid(format!("'{}': {e}", path.display())))?;
    serde_json::from_str(&text).map_err(|e| {
        let first = e.to_string().lines().next().unwrap_or_default().to_string();
        ServiceError::Invalid(format!(
            "'{}' is not an EnvironmentProfile: {first}",
            path.display()
        ))
    })
}

/// The host as it is, with latency and loss requested on top: what
/// `morph experiment` uses without `--profile`.
pub fn default_target_profile(
    latency_ms: f64,
    loss_percent: f64,
    base: Option<EnvironmentProfile>,
) -> EnvironmentProfile {
    let mut target = base.unwrap_or_else(morph_profile::capture_environment);
    target.network = Some(NetworkInfo {
        latency_ms: ProfileField::requested(latency_ms),
        packet_loss_percent: ProfileField::requested(loss_percent),
        ..NetworkInfo::unconstrained()
    });
    target
}

/// Fields a target may deviate in, in the order ddmin considers them.
pub const CONDITION_FIELDS: [&str; 10] = [
    "network.latency_ms",
    "network.packet_loss_percent",
    "network.bandwidth_mbps",
    "cpu.cores",
    "cpu.quota_percent",
    "memory.total_mb",
    "locale.locale",
    "locale.timezone",
    "process.max_processes",
    "process.fd_limit",
];

fn value_of(p: &EnvironmentProfile, path: &str) -> Option<Value> {
    p.field(path).map(|f| f.value.clone()).filter(|v| !v.is_null())
}

/// Dotted fields where `target` asks for something other than `base`.
pub fn deviating_conditions(target: &EnvironmentProfile, base: &EnvironmentProfile) -> Vec<String> {
    CONDITION_FIELDS
        .iter()
        .filter(|path| {
            let Some(t) = value_of(target, path) else {
                return false;
            };
            if path.starts_with("network.") && t.as_f64().is_some_and(|x| x <= 0.0) {
                return false;
            }
            let b = value_of(base, path);
            match (t.as_f64(), b.as_ref().and_then(Value::as_f64)) {
                (Some(x), Some(y)) => x != y,
                _ => Some(&t) != b.as_ref(),
            }
        })
        .map(|s| s.to_string())
        .collect()
}

// ------------------------------------------------------------------ runners

/// Run the command once, unconstrained, to prove it can launch. Its outcome
/// is never evidence: this run exists so an experiment stops before spending
/// trials on a command that never starts.
pub fn probe_setup(controller: &Controller, spec: &RunSpec, sink: Sink<'_>) -> Result<RunResult> {
    sink(
        TrialEvent::new(EventKind::PhaseStart)
            .phase("probe")
            .condition("baseline"),
    );
    let r = controller.run_unconstrained(spec);
    if is_setup_error(&r) {
        let cwd = spec.cwd.as_ref().map(|c| c.display().to_string());
        return Err(ServiceError::Setup(setup_error_message(
            &r,
            &spec.command,
            cwd.as_deref(),
        )));
    }
    let mut done = TrialEvent::new(EventKind::PhaseDone)
        .phase("probe")
        .condition("baseline");
    done.passed = Some(r.passed);
    done.duration_ms = Some(r.duration_ms);
    done.extra.insert("exit_code".into(), json!(r.exit_code));
    sink(done);
    Ok(r)
}

/// A trial callback: one run, under `profile` (or unconstrained for `None`).
pub fn result_runner<'a>(
    controller: &'a Controller,
    profile: Option<EnvironmentProfile>,
    spec: RunSpec,
    stop: Option<StopFlag>,
) -> RunFn<'a> {
    Box::new(move || {
        if stopped(stop.as_ref()) {
            return TrialOutcome::Cancelled;
        }
        let r = match &profile {
            None => controller.run_unconstrained(&spec),
            Some(p) => controller.run(p, &spec),
        };
        TrialOutcome::from(r)
    })
}

fn positive(f: &ProfileField) -> bool {
    f.as_f64().is_some_and(|v| v > 0.0)
}

/// Baseline plus one candidate per isolated network variable the target
/// requests (`latency_only`, `loss_only`) and the full target.
pub fn isolation_runners<'a>(
    controller: &'a Controller,
    target: &EnvironmentProfile,
    spec: &RunSpec,
    stop: Option<&StopFlag>,
) -> (RunFn<'a>, Vec<(String, RunFn<'a>)>) {
    let baseline = result_runner(controller, None, spec.clone(), stop.cloned());
    let mut candidates = Vec::new();
    if let Some(net) = &target.network {
        if positive(&net.latency_ms) {
            let mut only = target.clone();
            if let Some(n) = only.network.as_mut() {
                n.packet_loss_percent.value = json!(0.0);
            }
            candidates.push((
                "latency_only".to_string(),
                result_runner(controller, Some(only), spec.clone(), stop.cloned()),
            ));
        }
        if positive(&net.packet_loss_percent) {
            let mut only = target.clone();
            if let Some(n) = only.network.as_mut() {
                n.latency_ms.value = json!(0.0);
            }
            candidates.push((
                "loss_only".to_string(),
                result_runner(controller, Some(only), spec.clone(), stop.cloned()),
            ));
        }
    }
    candidates.push((
        "full_treatment".to_string(),
        result_runner(controller, Some(target.clone()), spec.clone(), stop.cloned()),
    ));
    (baseline, candidates)
}

// ------------------------------------------------------------------ isolation

#[derive(Debug, Clone)]
pub struct IsolationSpec {
    pub command: String,
    pub target_profile: Option<EnvironmentProfile>,
    pub cwd: Option<PathBuf>,
    pub timeout: f64,
    pub mode: String,
    pub trials: u32,
    pub max_rounds: u32,
    pub alpha: f64,
    pub min_rounds: u32,
    pub probe: bool,
}

impl IsolationSpec {
    pub fn new(command: impl Into<String>, target: Option<EnvironmentProfile>) -> Self {
        Self {
            command: command.into(),
            target_profile: target,
            cwd: None,
            timeout: defaults::TIMEOUT_SEC,
            mode: defaults::DEFAULT_EXPERIMENT_MODE.into(),
            trials: defaults::TRIALS,
            max_rounds: defaults::SEQUENTIAL_MAX_ROUNDS,
            alpha: defaults::ALPHA,
            min_rounds: defaults::SEQUENTIAL_MIN_ROUNDS,
            probe: true,
        }
    }

    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(ServiceError::Invalid(m.into()));
        if self.command.trim().is_empty() {
            return bad("'command' must not be empty");
        }
        if !defaults::EXPERIMENT_MODES.contains(&self.mode.as_str()) {
            return bad(&format!(
                "'mode' must be one of {}",
                defaults::EXPERIMENT_MODES.join(", ")
            ));
        }
        if self.trials < 1 {
            return bad("'trials' must be at least 1");
        }
        if self.max_rounds < 1 {
            return bad("'max_rounds' must be at least 1");
        }
        if !(self.alpha > 0.0 && self.alpha < 1.0) {
            return bad("'alpha' must be strictly between 0 and 1");
        }
        if !(self.timeout > 0.0 && self.timeout <= defaults::MAX_TIMEOUT_SEC) {
            return bad(&format!(
                "'timeout' must be in (0, {}] seconds",
                morph_types::pyfmt::g(defaults::MAX_TIMEOUT_SEC)
            ));
        }
        if self.target_profile.is_none() {
            return bad("'target_profile' is required: without a target there is no condition to isolate");
        }
        Ok(())
    }

    fn run_spec(&self) -> RunSpec {
        RunSpec {
            cwd: self.cwd.clone(),
            ..RunSpec::new(self.command.clone(), self.timeout)
        }
    }
}

/// Probe, build the runners, run the engine in the requested mode.
pub fn run_isolation(
    spec: &IsolationSpec,
    controller: &Controller,
    stop: Option<&StopFlag>,
    sink: Sink<'_>,
) -> Result<ExperimentResult> {
    spec.validate()?;
    let target = spec.target_profile.clone().expect("validated");
    let run_spec = spec.run_spec();
    if spec.probe {
        probe_setup(controller, &run_spec, sink)?;
    }
    let (mut baseline, mut candidates) = isolation_runners(controller, &target, &run_spec, stop);
    let mut result = if spec.mode == "sequential" {
        let opts = SequentialOptions {
            max_rounds: spec.max_rounds,
            alpha: spec.alpha,
            min_rounds: spec.min_rounds.min(spec.max_rounds),
        };
        run_sequential_experiment(&mut baseline, &mut candidates, opts, sink)?
    } else {
        run_experiment(
            &mut baseline,
            &mut candidates,
            spec.trials,
            morph_stats::SIGNIFICANCE_LEVEL,
            sink,
        )?
    };
    result.target_profile = Some(target);
    Ok(result)
}

// ------------------------------------------------------------------ threshold

/// Parameters that hurt when they get smaller: searched on the negated axis.
pub const DECREASING_PARAMETERS: [&str; 8] = [
    "process.fd_limit",
    "process.max_processes",
    "memory.total_mb",
    "memory.available_mb",
    "cpu.cores",
    "cpu.quota_percent",
    "network.bandwidth_mbps",
    "network.bandwidth_kbps",
];

pub fn parameter_hurts_when_larger(parameter: &str) -> bool {
    !DECREASING_PARAMETERS.contains(&parameter)
}

#[derive(Debug, Clone)]
pub struct ThresholdSpec {
    pub command: String,
    pub parameter: String,
    pub low: f64,
    pub high: f64,
    pub profile: Option<EnvironmentProfile>,
    pub cwd: Option<PathBuf>,
    pub timeout: f64,
    pub method: String,
    pub trials: u32,
    pub precision: Option<f64>,
    pub max_trials: u32,
    pub credible_mass: f64,
    pub probe: bool,
}

impl ThresholdSpec {
    pub fn new(command: impl Into<String>, parameter: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            parameter: parameter.into(),
            low: defaults::THRESHOLD_LOW,
            high: defaults::THRESHOLD_HIGH,
            profile: None,
            cwd: None,
            timeout: defaults::TIMEOUT_SEC,
            method: defaults::DEFAULT_THRESHOLD_METHOD.into(),
            trials: defaults::THRESHOLD_TRIALS,
            precision: None,
            max_trials: defaults::THRESHOLD_MAX_TRIALS,
            credible_mass: defaults::THRESHOLD_CREDIBLE_MASS,
            probe: true,
        }
    }

    pub fn validate(&self) -> Result<()> {
        let bad = |m: String| Err(ServiceError::Invalid(m));
        if self.command.trim().is_empty() {
            return bad("'command' must not be empty".into());
        }
        if !defaults::THRESHOLD_METHODS.contains(&self.method.as_str()) {
            return bad(format!(
                "'method' must be one of {}",
                defaults::THRESHOLD_METHODS.join(", ")
            ));
        }
        if self.high <= self.low {
            return bad("'high' must be greater than 'low'".into());
        }
        if NUMERIC_BOUNDS.iter().any(|(p, _, _)| *p == self.parameter) {
            for v in [self.low, self.high] {
                if let Some(problem) = check_numeric(&self.parameter, &json!(v)) {
                    return bad(problem);
                }
            }
        } else if [
            "os",
            "cpu",
            "memory",
            "locale",
            "filesystem",
            "network",
            "process",
        ]
        .contains(&self.parameter.split('.').next().unwrap_or(""))
        {
            let mut names: Vec<&str> = NUMERIC_BOUNDS.iter().map(|(p, _, _)| *p).collect();
            names.sort();
            return bad(format!(
                "'{}' is not a numeric parameter; a threshold search needs one of: {}",
                self.parameter,
                names.join(", ")
            ));
        }
        if self.trials < 1 {
            return bad("'trials' must be at least 1".into());
        }
        if self.max_trials < 1 {
            return bad("'max_trials' must be at least 1".into());
        }
        if self.precision.is_some_and(|p| p <= 0.0) {
            return bad("'precision' must be greater than 0".into());
        }
        if !(self.credible_mass > 0.0 && self.credible_mass < 1.0) {
            return bad("'credible_mass' must be strictly between 0 and 1".into());
        }
        if !(self.timeout > 0.0 && self.timeout <= defaults::MAX_TIMEOUT_SEC) {
            return bad(format!(
                "'timeout' must be in (0, {}] seconds",
                morph_types::pyfmt::g(defaults::MAX_TIMEOUT_SEC)
            ));
        }
        Ok(())
    }

    pub fn effective_precision(&self) -> f64 {
        self.precision
            .unwrap_or_else(|| defaults::default_precision(self.low, self.high))
    }
}

/// Locate the failure boundary of one parameter.
pub fn run_threshold(
    spec: &ThresholdSpec,
    controller: &Controller,
    stop: Option<&StopFlag>,
    sink: Sink<'_>,
) -> Result<ThresholdResult> {
    spec.validate()?;
    // An absent network section means "unconstrained": fill it so a network
    // parameter can be searched at all.
    let base = spec
        .profile
        .clone()
        .unwrap_or_else(morph_profile::capture_environment)
        .with_unconstrained_network();
    // Fail on an unknown parameter before spending a trial.
    base.clone()
        .set_field(&spec.parameter, json!(spec.low))
        .map_err(|e| ServiceError::Invalid(e.0))?;
    let run_spec = RunSpec {
        cwd: spec.cwd.clone(),
        ..RunSpec::new(spec.command.clone(), spec.timeout)
    };
    if spec.probe {
        probe_setup(controller, &run_spec, sink)?;
    }
    let parameter = spec.parameter.clone();
    let stop = stop.cloned();
    let mut run_at: RunAtFn<'_> = Box::new(move |value: f64| {
        if stopped(stop.as_ref()) {
            return TrialOutcome::Cancelled;
        }
        let mut candidate = base.clone();
        if candidate.set_field(&parameter, json!(value)).is_err() {
            return TrialOutcome::Cancelled;
        }
        TrialOutcome::from(controller.run(&candidate, &run_spec))
    });
    let result = if spec.method == "bayes" {
        let opts = BoundaryOptions {
            max_trials: spec.max_trials,
            precision: Some(spec.effective_precision()),
            credible_mass: spec.credible_mass,
            increasing: parameter_hurts_when_larger(&spec.parameter),
            ..BoundaryOptions::default()
        };
        locate_boundary(&spec.parameter, &mut run_at, spec.low, spec.high, opts, sink)?
    } else {
        let opts = BisectOptions {
            trials: spec.trials,
            precision: spec.effective_precision(),
            ..BisectOptions::default()
        };
        search_threshold(&spec.parameter, &mut run_at, spec.low, spec.high, opts, sink)?
    };
    Ok(result)
}

// ------------------------------------------------------------------ minimize

#[derive(Debug, Clone)]
pub struct MinimizeSpec {
    pub command: String,
    pub target_profile: EnvironmentProfile,
    pub conditions: Option<Vec<String>>,
    pub base_profile: Option<EnvironmentProfile>,
    pub cwd: Option<PathBuf>,
    pub timeout: f64,
    pub runs: u32,
    pub failure_rate_threshold: f64,
    pub probe: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MinimizeOutcome {
    pub conditions: Vec<String>,
    pub minimal: Vec<String>,
    pub reproduced: bool,
    pub oracle_calls: usize,
    pub history: Vec<Value>,
    pub summary: String,
}

/// ddmin over the conditions the target deviates in: the smallest subset
/// that still fails (`runs` trials per subset, majority rule).
pub fn run_minimize(
    spec: &MinimizeSpec,
    controller: &Controller,
    stop: Option<&StopFlag>,
) -> Result<MinimizeOutcome> {
    if spec.command.trim().is_empty() {
        return Err(ServiceError::Invalid("'command' must not be empty".into()));
    }
    if spec.runs < 1 {
        return Err(ServiceError::Invalid("'runs' must be at least 1".into()));
    }
    if !(0.0..1.0).contains(&spec.failure_rate_threshold) {
        return Err(ServiceError::Invalid(
            "'failure_rate_threshold' must be in [0, 1)".into(),
        ));
    }
    if !(spec.timeout > 0.0 && spec.timeout <= defaults::MAX_TIMEOUT_SEC) {
        return Err(ServiceError::Invalid(format!(
            "'timeout' must be in (0, {}] seconds",
            morph_types::pyfmt::g(defaults::MAX_TIMEOUT_SEC)
        )));
    }
    let base = spec
        .base_profile
        .clone()
        .unwrap_or_else(morph_profile::capture_environment)
        .with_unconstrained_network();
    let target = spec.target_profile.with_unconstrained_network();
    if let Some(conds) = &spec.conditions {
        for c in conds {
            target
                .clone()
                .set_field(c, json!(0))
                .map_err(|e| ServiceError::Invalid(e.0))?;
        }
    }
    let conditions = spec
        .conditions
        .clone()
        .unwrap_or_else(|| deviating_conditions(&target, &base));
    if conditions.is_empty() {
        return Err(ServiceError::Invalid(
            "the target profile does not deviate from the host in any condition".into(),
        ));
    }
    let run_spec = RunSpec {
        cwd: spec.cwd.clone(),
        ..RunSpec::new(spec.command.clone(), spec.timeout)
    };
    if spec.probe {
        probe_setup(controller, &run_spec, &mut |_| {})?;
    }
    let conds = conditions.clone();
    let stop = stop.cloned();
    let run_fn_for = move |subset: &morph_engine::Subset| {
        let mut profile = base.clone();
        for c in &conds {
            if subset.contains(c) {
                if let Some(v) = value_of(&target, c) {
                    let _ = profile.set_field(c, v);
                }
            }
        }
        result_runner(controller, Some(profile), run_spec.clone(), stop.clone())
    };
    let mut oracle = morph_engine::batch_oracle(run_fn_for, spec.runs, spec.failure_rate_threshold)?;
    let result = morph_engine::ddmin(&conditions, &mut oracle)?;
    let minimal: Vec<String> = result.minimal.iter().cloned().collect();
    let summary = if result.reproduced {
        format!(
            "Minimal failing set: {} ({} of {} conditions, {} subsets tried).",
            minimal.join(", "),
            minimal.len(),
            conditions.len(),
            result.oracle_calls
        )
    } else {
        format!(
            "The full condition set ({}) did not fail ({} runs per subset): nothing to minimise.",
            conditions.join(", "),
            spec.runs
        )
    };
    Ok(MinimizeOutcome {
        history: result
            .history
            .iter()
            .map(|(s, f)| json!({"conditions": s.iter().collect::<Vec<_>>(), "fails": f}))
            .collect(),
        conditions,
        minimal,
        reproduced: result.reproduced,
        oracle_calls: result.oracle_calls,
        summary,
    })
}
