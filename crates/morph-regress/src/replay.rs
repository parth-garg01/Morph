//! Replay a bundle and say whether the application still honours it.

use std::path::PathBuf;

use morph_runtime::{Controller, RunSpec};
use morph_types::{RegressionArtifact, ReplayResult};

/// Run `artifact` `trials` times under its environment. A trial fails when
/// the exit code differs from the expected one or the run did not pass; the
/// replay matches when the failure rate is within the recorded maximum.
pub fn replay(
    artifact: &RegressionArtifact,
    controller: &Controller,
    trials: u32,
    timeout_s: f64,
    cwd: Option<PathBuf>,
) -> ReplayResult {
    let spec = RunSpec {
        cwd,
        ..RunSpec::new(artifact.command.clone(), timeout_s)
    };
    let mut runs = Vec::with_capacity(trials as usize);
    let mut failures = 0;
    for _ in 0..trials {
        let r = controller.run(&artifact.environment, &spec);
        if r.exit_code != artifact.expected_exit_code || !r.passed {
            failures += 1;
        }
        runs.push(r);
    }
    let failure_rate = if trials > 0 {
        f64::from(failures) / f64::from(trials)
    } else {
        0.0
    };
    let matches_expected = failure_rate <= artifact.expected_max_failure_rate;
    let summary = format!(
        "Regression '{}' replayed across {trials} trial(s): {failures} failure(s) ({:.1}%). \
         Expected max failure rate: {:.1}%. Result: {}.",
        artifact.regression_id,
        failure_rate * 100.0,
        artifact.expected_max_failure_rate * 100.0,
        if matches_expected { "PASS" } else { "FAIL" },
    );
    ReplayResult {
        regression_id: artifact.regression_id.clone(),
        passed: matches_expected,
        matches_expected,
        failure_rate,
        total_runs: trials,
        failures,
        runs,
        regression: artifact.clone(),
        summary,
    }
}
