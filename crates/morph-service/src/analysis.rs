//! A project's two workspace use cases: importing a file, and the one
//! "Analyze" pass that chains the existing analyses.
//!
//! The analysis is the README's flow run as one job: prove the command
//! launches, isolate the cause, shrink it to the minimal failing set, then
//! locate the boundary of each numeric condition in that set. Each step
//! reports as it finishes, so a caller can save results one by one and a
//! cancelled analysis keeps what it had already learned.

use std::path::PathBuf;

use morph_runtime::{Controller, RunSpec};
use morph_types::profile::NUMERIC_BOUNDS;
use morph_types::{
    Classification, EnvironmentProfile, ExperimentResult, RegressionArtifact, ThresholdResult, TrialEvent,
};
use serde::Serialize;
use serde_json::{json, Value};

use crate::defaults;
use crate::errors::{Result, ServiceError};
use crate::experiments::{
    deviating_conditions, parameter_hurts_when_larger, probe_setup, run_isolation, run_minimize,
    run_threshold, IsolationSpec, MinimizeOutcome, MinimizeSpec, StopFlag, ThresholdSpec,
};

// ------------------------------------------------------------------ import

/// A file recognised for import: its kind, a suggested name, one line for
/// the project tree, and the body as Morph will store it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Imported {
    pub kind: &'static str,
    pub name: String,
    pub summary: String,
    pub data: Value,
}

fn text_at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(v, |cur, k| cur.get(k))
}

fn field_value(p: &EnvironmentProfile, path: &str) -> Option<Value> {
    p.field(path).map(|f| f.value.clone()).filter(|v| !v.is_null())
}

fn shown(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => morph_types::pyfmt::g(n.as_f64().unwrap_or_default()),
        other => other.to_string(),
    }
}

/// "windows 11, 4 cores, 8192 MB, en-IN, 180 ms, 2 % loss": what is set.
pub fn profile_summary(p: &EnvironmentProfile) -> String {
    let parts: [(&str, &str); 7] = [
        ("os.family", ""),
        ("os.version", ""),
        ("cpu.cores", " cores"),
        ("memory.total_mb", " MB"),
        ("locale.locale", ""),
        ("network.latency_ms", " ms"),
        ("network.packet_loss_percent", " % loss"),
    ];
    let mut out: Vec<String> = Vec::new();
    for (path, unit) in parts {
        let Some(v) = field_value(p, path) else { continue };
        if path.starts_with("network.") && v.as_f64().is_some_and(|x| x <= 0.0) {
            continue;
        }
        if path == "os.version" {
            if let Some(last) = out.last_mut() {
                *last = format!("{last} {}", shown(&v));
                continue;
            }
        }
        out.push(format!("{}{unit}", shown(&v)));
    }
    out.join(", ")
}

/// Recognise what a dropped JSON file is: a profile, a regression bundle,
/// an experiment result or a threshold result. Anything else is refused
/// with a sentence that says what Morph can read.
pub fn classify_import(content: &Value, file_name: Option<&str>) -> Result<Imported> {
    let stem = file_name
        .map(|n| n.rsplit(['/', '\\']).next().unwrap_or(n))
        .map(|n| n.strip_suffix(".json").unwrap_or(n).to_string())
        .filter(|n| !n.trim().is_empty());
    let bad = |what: &str, e: serde_json::Error| {
        let first = e.to_string().lines().next().unwrap_or_default().to_string();
        ServiceError::Invalid(format!("This looks like {what} but does not parse: {first}"))
    };
    if !content.is_object() {
        return Err(ServiceError::Invalid(
            "Morph imports a JSON object: a profile, a regression bundle, an experiment or a threshold result".into(),
        ));
    }
    if content.get("regression_id").is_some() && content.get("environment").is_some() {
        let a: RegressionArtifact =
            serde_json::from_value(content.clone()).map_err(|e| bad("a regression bundle", e))?;
        return Ok(Imported {
            kind: "regression",
            name: stem.unwrap_or_else(|| a.regression_id.clone()),
            summary: format!("`{}` under {}", a.command, profile_summary(&a.environment)),
            data: serde_json::to_value(&a).map_err(|e| ServiceError::Invalid(e.to_string()))?,
        });
    }
    if content.get("comparisons").is_some() || content.get("classification").is_some() {
        let r: ExperimentResult =
            serde_json::from_value(content.clone()).map_err(|e| bad("an experiment result", e))?;
        return Ok(Imported {
            kind: "experiment",
            name: stem.unwrap_or_else(|| "imported experiment".into()),
            summary: experiment_line(&r),
            data: serde_json::to_value(&r).map_err(|e| ServiceError::Invalid(e.to_string()))?,
        });
    }
    if content.get("parameter").is_some() && content.get("search_points").is_some() {
        let r: ThresholdResult =
            serde_json::from_value(content.clone()).map_err(|e| bad("a threshold result", e))?;
        return Ok(Imported {
            kind: "threshold",
            name: stem.unwrap_or_else(|| format!("threshold {}", r.parameter)),
            summary: threshold_line(&r),
            data: serde_json::to_value(&r).map_err(|e| ServiceError::Invalid(e.to_string()))?,
        });
    }
    if ["os", "cpu", "memory", "locale"]
        .iter()
        .all(|k| text_at(content, &[k]).is_some())
    {
        let p: EnvironmentProfile =
            serde_json::from_value(content.clone()).map_err(|e| bad("an environment profile", e))?;
        return Ok(Imported {
            kind: "profile",
            name: stem.unwrap_or_else(|| "imported profile".into()),
            summary: profile_summary(&p),
            data: serde_json::to_value(&p).map_err(|e| ServiceError::Invalid(e.to_string()))?,
        });
    }
    Err(ServiceError::Invalid(
        "Not a file Morph can read: expected an environment profile (os, cpu, memory, locale), a regression bundle, an experiment or a threshold result".into(),
    ))
}

fn classification_name(c: Classification) -> String {
    serde_json::to_value(c)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".into())
}

/// One line for an experiment: its verdict and what it blamed.
pub fn experiment_line(r: &ExperimentResult) -> String {
    let c = classification_name(r.classification);
    if r.strongest_condition.is_empty() {
        c
    } else {
        format!("{c}: {}", r.strongest_condition)
    }
}

/// One line for a threshold search: the boundary and its interval, or why
/// there is none.
pub fn threshold_line(r: &ThresholdResult) -> String {
    let g = |x: f64| morph_types::pyfmt::g((x * 10.0).round() / 10.0);
    match (r.boundary_estimate, r.credible_low, r.credible_high) {
        (Some(b), Some(lo), Some(hi)) => {
            format!("{} boundary {} ({} to {})", r.parameter, g(b), g(lo), g(hi))
        }
        (Some(b), _, _) => format!("{} boundary {}", r.parameter, g(b)),
        _ => format!("{}: no boundary in range", r.parameter),
    }
}

// ------------------------------------------------------------------ analysis

/// Which steps to run, and the knobs they share.
#[derive(Debug, Clone)]
pub struct AnalysisSpec {
    pub command: String,
    pub cwd: Option<PathBuf>,
    pub timeout: f64,
    pub target_profile: EnvironmentProfile,
    /// The host the target is compared with; captured when absent.
    pub base_profile: Option<EnvironmentProfile>,
    pub isolate: bool,
    pub minimize: bool,
    pub threshold: bool,
    pub max_rounds: u32,
    pub alpha: f64,
    /// Trials per subset for the minimal set.
    pub minimize_runs: u32,
    /// Trial budget per threshold search.
    pub threshold_trials: u32,
    /// At most this many parameters get a threshold search.
    pub max_threshold_parameters: usize,
}

impl AnalysisSpec {
    pub fn new(command: impl Into<String>, target: EnvironmentProfile) -> Self {
        Self {
            command: command.into(),
            cwd: None,
            timeout: defaults::TIMEOUT_SEC,
            target_profile: target,
            base_profile: None,
            isolate: true,
            minimize: true,
            threshold: true,
            max_rounds: defaults::SEQUENTIAL_MAX_ROUNDS,
            alpha: defaults::ALPHA,
            minimize_runs: 3,
            threshold_trials: defaults::THRESHOLD_MAX_TRIALS,
            max_threshold_parameters: 2,
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.command.trim().is_empty() {
            return Err(ServiceError::Invalid("'command' must not be empty".into()));
        }
        if !(self.isolate || self.minimize || self.threshold) {
            return Err(ServiceError::Invalid("choose at least one analysis step".into()));
        }
        if !(self.timeout > 0.0 && self.timeout <= defaults::MAX_TIMEOUT_SEC) {
            return Err(ServiceError::Invalid(format!(
                "'timeout' must be in (0, {}] seconds",
                morph_types::pyfmt::g(defaults::MAX_TIMEOUT_SEC)
            )));
        }
        if self.max_rounds < 1 || self.minimize_runs < 1 || self.threshold_trials < 1 {
            return Err(ServiceError::Invalid(
                "rounds, runs and trials must each be at least 1".into(),
            ));
        }
        if !(self.alpha > 0.0 && self.alpha < 1.0) {
            return Err(ServiceError::Invalid(
                "'alpha' must be strictly between 0 and 1".into(),
            ));
        }
        Ok(())
    }
}

/// How one step ended. `result` carries what it produced, so a caller can
/// file it the moment the step is done.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepReport {
    /// `probe`, `isolate`, `minimize` or `threshold:<parameter>`.
    pub step: String,
    /// `running`, `done`, `skipped` or `failed`.
    pub status: &'static str,
    #[serde(default)]
    pub detail: String,
    /// The kind of `result`: `experiment`, `minimize` or `threshold`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

impl StepReport {
    fn new(step: impl Into<String>, status: &'static str, detail: impl Into<String>) -> Self {
        Self {
            step: step.into(),
            status,
            detail: detail.into(),
            kind: None,
            result: None,
        }
    }

    fn with(mut self, kind: &'static str, result: Value) -> Self {
        self.kind = Some(kind);
        self.result = Some(result);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnalysisOutcome {
    pub steps: Vec<StepReport>,
    pub experiment: Option<ExperimentResult>,
    pub minimize: Option<MinimizeOutcome>,
    pub thresholds: Vec<ThresholdResult>,
    pub summary: String,
}

/// Numeric conditions worth a boundary, with the range to search: from the
/// host (or no shaping, for the network) to the target, oriented so the
/// failing end is where the engine expects it.
pub fn threshold_ranges(
    conditions: &[String],
    target: &EnvironmentProfile,
    base: &EnvironmentProfile,
) -> Vec<(String, f64, f64)> {
    conditions
        .iter()
        .filter(|c| NUMERIC_BOUNDS.iter().any(|(p, _, _)| p == c))
        .filter_map(|c| {
            let t = field_value(target, c)?.as_f64()?;
            let h = if c.starts_with("network.") {
                0.0
            } else {
                field_value(base, c)?.as_f64()?
            };
            let (low, high) = if parameter_hurts_when_larger(c) {
                (h, t)
            } else {
                (t, h)
            };
            (high > low).then(|| (c.clone(), low, high))
        })
        .collect()
}

fn found_cause(r: &ExperimentResult) -> bool {
    matches!(
        r.classification,
        Classification::EnvironmentCaused | Classification::EnvironmentExposed
    )
}

/// Run the selected steps in order. `on_step` hears every step start and
/// end; `sink` hears every trial. A cancel stops between trials and the
/// steps already done stay done.
pub fn run_analysis(
    spec: &AnalysisSpec,
    controller: &Controller,
    stop: Option<&StopFlag>,
    sink: &mut dyn FnMut(TrialEvent),
    on_step: &mut dyn FnMut(&StepReport),
) -> Result<AnalysisOutcome> {
    spec.validate()?;
    let mut steps: Vec<StepReport> = Vec::new();
    let mut report = |r: StepReport, steps: &mut Vec<StepReport>| {
        on_step(&r);
        if r.status != "running" {
            steps.push(r);
        }
    };
    let run_spec = RunSpec {
        cwd: spec.cwd.clone(),
        ..RunSpec::new(spec.command.clone(), spec.timeout)
    };
    let base = spec
        .base_profile
        .clone()
        .unwrap_or_else(morph_profile::capture_environment)
        .with_unconstrained_network();
    let target = spec.target_profile.clone();
    let deviating = deviating_conditions(&target.with_unconstrained_network(), &base);

    report(
        StepReport::new("probe", "running", "checking the command launches"),
        &mut steps,
    );
    let probe = probe_setup(controller, &run_spec, sink)?;
    report(
        StepReport::new(
            "probe",
            "done",
            if probe.passed {
                "the command launches and passes unconstrained".to_string()
            } else {
                format!(
                    "the command launches but fails unconstrained (exit {:?})",
                    probe.exit_code
                )
            },
        ),
        &mut steps,
    );

    let mut experiment = None;
    if spec.isolate {
        report(
            StepReport::new("isolate", "running", "sequential isolation"),
            &mut steps,
        );
        let mut iso = IsolationSpec::new(spec.command.clone(), Some(target.clone()));
        iso.cwd = spec.cwd.clone();
        iso.timeout = spec.timeout;
        iso.max_rounds = spec.max_rounds;
        iso.alpha = spec.alpha;
        iso.probe = false;
        match run_isolation(&iso, controller, stop, sink) {
            Ok(r) => {
                let value = serde_json::to_value(&r).unwrap_or_default();
                report(
                    StepReport::new("isolate", "done", experiment_line(&r)).with("experiment", value),
                    &mut steps,
                );
                experiment = Some(r);
            }
            Err(e @ ServiceError::Cancelled(_)) => return Err(e),
            Err(e) => report(StepReport::new("isolate", "failed", e.to_string()), &mut steps),
        }
    }
    // Isolation that found no environmental cause leaves nothing to shrink
    // or bound: say so instead of spending trials on it.
    let no_cause = experiment
        .as_ref()
        .filter(|r| !found_cause(r))
        .map(experiment_line);

    let mut minimize = None;
    if spec.minimize {
        if let Some(why) = &no_cause {
            report(
                StepReport::new(
                    "minimize",
                    "skipped",
                    format!("isolation found no environmental cause ({why})"),
                ),
                &mut steps,
            );
        } else if deviating.is_empty() {
            report(
                StepReport::new(
                    "minimize",
                    "skipped",
                    "the profile does not differ from this host",
                ),
                &mut steps,
            );
        } else {
            report(
                StepReport::new(
                    "minimize",
                    "running",
                    format!("ddmin over {}", deviating.join(", ")),
                ),
                &mut steps,
            );
            let m = MinimizeSpec {
                command: spec.command.clone(),
                target_profile: target.clone(),
                conditions: Some(deviating.clone()),
                base_profile: Some(base.clone()),
                cwd: spec.cwd.clone(),
                timeout: spec.timeout,
                runs: spec.minimize_runs,
                failure_rate_threshold: 0.5,
                probe: false,
            };
            match run_minimize(&m, controller, stop) {
                Ok(out) => {
                    let value = serde_json::to_value(&out).unwrap_or_default();
                    report(
                        StepReport::new("minimize", "done", out.summary.clone()).with("minimize", value),
                        &mut steps,
                    );
                    minimize = Some(out);
                }
                Err(e @ ServiceError::Cancelled(_)) => return Err(e),
                Err(e) => report(StepReport::new("minimize", "failed", e.to_string()), &mut steps),
            }
        }
    }

    let mut thresholds = Vec::new();
    if spec.threshold {
        let candidates: Vec<String> = match &minimize {
            Some(m) if m.reproduced => m.minimal.clone(),
            _ => deviating.clone(),
        };
        let ranges = threshold_ranges(&candidates, &target, &base);
        if let Some(why) = &no_cause {
            report(
                StepReport::new(
                    "threshold",
                    "skipped",
                    format!("isolation found no environmental cause ({why})"),
                ),
                &mut steps,
            );
        } else if minimize.as_ref().is_some_and(|m| !m.reproduced) {
            report(
                StepReport::new(
                    "threshold",
                    "skipped",
                    "the full profile did not fail, so there is no boundary to find",
                ),
                &mut steps,
            );
        } else if ranges.is_empty() {
            report(
                StepReport::new("threshold", "skipped", "no numeric condition to bound"),
                &mut steps,
            );
        }
        if no_cause.is_none() && minimize.as_ref().is_none_or(|m| m.reproduced) {
            for (parameter, low, high) in ranges.into_iter().take(spec.max_threshold_parameters) {
                let step = format!("threshold:{parameter}");
                report(
                    StepReport::new(
                        step.clone(),
                        "running",
                        format!(
                            "searching {} to {}",
                            morph_types::pyfmt::g(low),
                            morph_types::pyfmt::g(high)
                        ),
                    ),
                    &mut steps,
                );
                let mut t = ThresholdSpec::new(spec.command.clone(), parameter.clone());
                t.low = low;
                t.high = high;
                t.profile = Some(target.clone());
                t.cwd = spec.cwd.clone();
                t.timeout = spec.timeout;
                t.max_trials = spec.threshold_trials;
                t.probe = false;
                match run_threshold(&t, controller, stop, sink) {
                    Ok(r) => {
                        let value = serde_json::to_value(&r).unwrap_or_default();
                        report(
                            StepReport::new(step, "done", threshold_line(&r)).with("threshold", value),
                            &mut steps,
                        );
                        thresholds.push(r);
                    }
                    Err(e @ ServiceError::Cancelled(_)) => return Err(e),
                    Err(e) => report(StepReport::new(step, "failed", e.to_string()), &mut steps),
                }
            }
        }
    }

    let summary = summarise(experiment.as_ref(), minimize.as_ref(), &thresholds, &steps);
    Ok(AnalysisOutcome {
        steps,
        experiment,
        minimize,
        thresholds,
        summary,
    })
}

fn summarise(
    experiment: Option<&ExperimentResult>,
    minimize: Option<&MinimizeOutcome>,
    thresholds: &[ThresholdResult],
    steps: &[StepReport],
) -> String {
    let mut parts = Vec::new();
    if let Some(r) = experiment {
        parts.push(format!("Verdict {}.", experiment_line(r)));
    }
    if let Some(m) = minimize.filter(|m| m.reproduced) {
        parts.push(format!("Minimal failing set: {}.", m.minimal.join(", ")));
    }
    for t in thresholds {
        parts.push(format!("{}.", threshold_line(t)));
    }
    let failed: Vec<&str> = steps
        .iter()
        .filter(|s| s.status == "failed")
        .map(|s| s.step.as_str())
        .collect();
    if !failed.is_empty() {
        parts.push(format!("Failed steps: {}.", failed.join(", ")));
    }
    if parts.is_empty() {
        "Nothing was concluded.".into()
    } else {
        parts.join(" ")
    }
}

/// The JSON frame for a step, as the daemon streams it.
pub fn step_frame(r: &StepReport) -> Value {
    let mut v = json!({"type": "step", "step": r.step, "status": r.status, "detail": r.detail});
    if let Some(k) = r.kind {
        v["kind"] = json!(k);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flagship() -> Value {
        serde_json::from_str(include_str!("../../../profiles/flagship.json")).unwrap()
    }

    #[test]
    fn recognises_a_profile() {
        let got = classify_import(&flagship(), Some("customer/flagship.json")).unwrap();
        assert_eq!(got.kind, "profile");
        assert_eq!(got.name, "flagship");
        assert!(got.summary.contains("ms"), "{}", got.summary);
    }

    #[test]
    fn recognises_a_bundle_and_results() {
        let bundle = json!({"regression_id": "lease", "environment": flagship(), "command": "./app"});
        assert_eq!(classify_import(&bundle, None).unwrap().kind, "regression");
        let exp = json!({"classification": "environment_caused", "strongest_condition": "full_treatment", "comparisons": []});
        let got = classify_import(&exp, None).unwrap();
        assert_eq!(
            (got.kind, got.summary.as_str()),
            ("experiment", "environment_caused: full_treatment")
        );
        let thr = json!({"parameter": "network.latency_ms", "search_points": [], "boundary_estimate": 134.0});
        assert_eq!(
            classify_import(&thr, None).unwrap().summary,
            "network.latency_ms boundary 134"
        );
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        for bad in [json!([1, 2]), json!({"hello": 1}), json!("text")] {
            assert!(classify_import(&bad, None).is_err());
        }
        let broken = json!({"os": 1, "cpu": 1, "memory": 1, "locale": 1});
        let e = classify_import(&broken, None).unwrap_err().to_string();
        assert!(e.contains("environment profile"), "{e}");
    }

    #[test]
    fn ranges_run_from_host_to_target() {
        let target: EnvironmentProfile = serde_json::from_value(flagship()).unwrap();
        let base = target.clone().with_unconstrained_network();
        let conds = vec!["network.latency_ms".to_string(), "locale.locale".to_string()];
        let r = threshold_ranges(&conds, &target, &base);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].0, "network.latency_ms");
        assert_eq!(r[0].1, 0.0);
        assert!(r[0].2 > 0.0);
    }

    #[test]
    fn decreasing_parameters_search_down_from_the_host() {
        let mut target: EnvironmentProfile = serde_json::from_value(flagship()).unwrap();
        let base = target.clone();
        let host_cores = field_value(&base, "cpu.cores").unwrap().as_f64().unwrap();
        target.set_field("cpu.cores", json!(1)).unwrap();
        let r = threshold_ranges(&["cpu.cores".to_string()], &target, &base);
        if host_cores > 1.0 {
            assert_eq!(r, vec![("cpu.cores".to_string(), 1.0, host_cores)]);
        } else {
            assert!(r.is_empty());
        }
    }

    #[test]
    fn spec_needs_a_step_and_a_command() {
        let p: EnvironmentProfile = serde_json::from_value(flagship()).unwrap();
        let mut s = AnalysisSpec::new("", p.clone());
        assert!(s.validate().is_err());
        s = AnalysisSpec::new("./app", p);
        assert!(s.validate().is_ok());
        s.isolate = false;
        s.minimize = false;
        s.threshold = false;
        assert!(s.validate().is_err());
    }
}
