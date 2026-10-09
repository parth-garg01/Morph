//! The use cases end to end against real (shell) targets, proxy path only.
#![cfg(unix)]

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use morph_runtime::Controller;
use morph_service::config::{parse_config, parse_env_file};
use morph_service::*;
use morph_types::{Classification, EnvironmentProfile, ThresholdOutcome};
use serde_json::json;

/// `base` with the given top-level sections replaced.
fn with(base: &EnvironmentProfile, extra: serde_json::Value) -> EnvironmentProfile {
    let mut p = serde_json::to_value(base).unwrap();
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    serde_json::from_value(p).unwrap()
}

fn host_with(extra: serde_json::Value) -> EnvironmentProfile {
    with(&morph_profile::capture_environment(), extra)
}

/// Fails only when latency AND loss are both applied: the flagship shape.
const BOTH: &str = r#"sh -c 'test -z "$MORPH_NET_LATENCY_MS" || test -z "$MORPH_NET_PACKET_LOSS_PCT" || awk -v l="$MORPH_NET_LATENCY_MS" -v p="$MORPH_NET_PACKET_LOSS_PCT" "BEGIN{exit (l>0 && p>0)}"'"#;

#[test]
fn sequential_isolation_finds_the_combination() {
    let target = default_target_profile(120.0, 18.0, None);
    let mut spec = IsolationSpec::new(BOTH, Some(target));
    spec.max_rounds = 12;
    let mut events = Vec::new();
    let r = run_isolation(&spec, &Controller::new(true), None, &mut |e| events.push(e)).unwrap();
    assert_eq!(
        r.classification,
        Classification::EnvironmentCaused,
        "{}",
        r.summary
    );
    assert_eq!(r.strongest_condition, "full_treatment");
    let labels: Vec<&str> = r.comparisons.iter().map(|c| c.condition_label.as_str()).collect();
    assert_eq!(labels, ["latency_only", "loss_only", "full_treatment"]);
    assert!(events.iter().any(|e| e.phase == "probe"));
    assert!(r.target_profile.is_some());
}

#[test]
fn batch_mode_runs_too() {
    let mut spec = IsolationSpec::new(BOTH, Some(default_target_profile(120.0, 18.0, None)));
    spec.mode = "batch".into();
    spec.trials = 3;
    let r = run_isolation(&spec, &Controller::new(true), None, &mut |_| {}).unwrap();
    assert_eq!(r.comparisons.len(), 3);
    assert!(r.summary.starts_with("WARNING: n=3"), "{}", r.summary);
}

#[test]
fn threshold_search_locates_the_boundary() {
    let cmd = r#"sh -c 'awk -v l="${MORPH_NET_LATENCY_MS:-0}" "BEGIN{exit (l>137)}"'"#;
    let mut spec = ThresholdSpec::new(cmd, "network.latency_ms");
    spec.max_trials = 16;
    let r = run_threshold(&spec, &Controller::new(true), None, &mut |_| {}).unwrap();
    assert_eq!(r.outcome, ThresholdOutcome::BoundaryFound);
    let est = r.boundary_estimate.unwrap();
    assert!((100.0..180.0).contains(&est), "{est}");
    spec.method = "bisect".into();
    spec.precision = Some(5.0);
    let r = run_threshold(&spec, &Controller::new(true), None, &mut |_| {}).unwrap();
    assert!(
        (r.safe_value.unwrap()..=r.failure_value.unwrap()).contains(&137.0),
        "{r:?}"
    );
}

#[test]
fn minimize_finds_the_minimal_set() {
    let cmd = r#"sh -c 'test "$LC_ALL" != de_DE.UTF-8 || test -z "$MORPH_NET_LATENCY_MS"'"#;
    let target = host_with(json!({
        "network": {"latency_ms": {"value": 80.0}, "packet_loss_percent": {"value": 0.0}},
        "locale": {"locale": {"value": "de_DE.UTF-8"}, "timezone": {"value": "Asia/Tokyo"}}
    }));
    let mut base = morph_profile::capture_environment();
    base.locale.locale.value = json!("en_US.UTF-8");
    base.locale.timezone.value = json!("UTC");
    let spec = MinimizeSpec {
        command: cmd.into(),
        target_profile: target,
        conditions: None,
        base_profile: Some(base),
        cwd: None,
        timeout: 20.0,
        runs: 1,
        failure_rate_threshold: 0.5,
        probe: true,
    };
    let out = run_minimize(&spec, &Controller::new(true), None).unwrap();
    assert!(out.reproduced, "{out:?}");
    assert_eq!(out.minimal, ["locale.locale", "network.latency_ms"], "{out:?}");
}

#[test]
fn setup_errors_and_cancellation() {
    let spec = IsolationSpec::new(
        "definitely-not-a-command-morph",
        Some(default_target_profile(50.0, 0.0, None)),
    );
    let err = run_isolation(&spec, &Controller::new(true), None, &mut |_| {}).unwrap_err();
    assert!(
        matches!(&err, ServiceError::Setup(m) if m.starts_with("setup error: command or working directory not found")),
        "{err}"
    );
    let stop: StopFlag = Arc::new(AtomicBool::new(true));
    let spec = IsolationSpec::new("true", Some(default_target_profile(50.0, 0.0, None)));
    let err = run_isolation(&spec, &Controller::new(true), Some(&stop), &mut |_| {}).unwrap_err();
    assert!(matches!(err, ServiceError::Cancelled(_)));
    let mut bad = IsolationSpec::new("true", None);
    assert!(matches!(
        run_isolation(&bad, &Controller::new(true), None, &mut |_| {}),
        Err(ServiceError::Invalid(_))
    ));
    bad.target_profile = Some(default_target_profile(1.0, 0.0, None));
    bad.alpha = 2.0;
    assert!(bad.validate().is_err());
}

#[test]
fn config_and_env_files() {
    let c = parse_config("default_trials: 9\ncloud:\n  host: box\n  python: ~/venv/bin/python\n").unwrap();
    assert_eq!(c.default_trials, 9);
    assert_eq!(c.cloud.host.as_deref(), Some("box"));
    assert_eq!(c.cloud.binary, "~/venv/bin/python");
    assert!(parse_config("default_trials: [1, 2").is_err());
    let env = parse_env_file("# c\nexport A=1\nB=\"two words\"\nC='x' \nD=v # note\nbad line\n");
    assert_eq!(
        env,
        [
            ("A".into(), "1".into()),
            ("B".into(), "two words".into()),
            ("C".into(), "x".into()),
            ("D".into(), "v".into())
        ]
    );
    // Target and base come from one capture: two captures of a live host need
    // not agree on every field, and this test is about the requested change.
    let host = morph_profile::capture_environment();
    let target = with(
        &host,
        json!({"network": {"latency_ms": {"value": 50.0}, "packet_loss_percent": {"value": 0.0}}}),
    );
    assert_eq!(deviating_conditions(&target, &host), ["network.latency_ms"]);
}

#[test]
fn doctor_reports() {
    std::env::set_var("MORPH_NO_SUDO", "1");
    let checks = doctor::doctor(false);
    let names: Vec<&str> = checks.iter().map(|c| c.name.as_str()).collect();
    for n in [
        "morph",
        "adapter",
        "proxy self-check",
        "stale shaping",
        "~/.morph",
        "worker",
    ] {
        assert!(names.contains(&n), "{names:?}");
    }
    assert!(checks.iter().find(|c| c.name == "proxy self-check").unwrap().ok());
}
