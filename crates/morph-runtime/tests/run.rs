//! The controller end to end. Commands are `morph-probe` invocations, so the
//! same tests run on every platform; what only POSIX has is marked.

use morph_corpus::probe;
use morph_runtime::{reconcile_profile_statuses, Controller, RunSpec};
use morph_types::{EnvironmentProfile, FieldStatus};
use serde_json::json;

fn profile(extra: serde_json::Value) -> EnvironmentProfile {
    let mut base = json!({
        "os": {"family": {"value": morph_profile::host::os_family(), "status": "captured"}, "version": {"value": "1"}},
        "cpu": {"architecture": {"value": morph_profile::host::arch()}, "cores": {"value": 2}, "logical_processors": {"value": 2}},
        "memory": {"total_mb": {"value": 4096, "status": "captured"}},
        "locale": {"locale": {"value": "de_DE.UTF-8"}, "timezone": {"value": "America/Sao_Paulo"}}
    });
    for (k, v) in extra.as_object().unwrap() {
        base[k] = v.clone();
    }
    serde_json::from_value(base).unwrap()
}

#[test]
fn conditions_reach_the_child_with_provenance() {
    let c = Controller::new(true);
    let p = profile(json!({
        "network": {"latency_ms": {"value": 120.0}, "packet_loss_percent": {"value": 18.0}},
        "env_vars": {"MORPH_TEST": "from-profile", "TZ": "UTC"}
    }));
    let spec = RunSpec::new(
        probe("echo-env MORPH_NET_LATENCY_MS MORPH_NET_PACKET_LOSS_PCT LC_ALL TZ MORPH_TEST"),
        20.0,
    );
    let r = c.run(&p, &spec);
    assert!(r.passed, "{r:?}");
    assert_eq!(r.stdout.trim(), "120.0 18.0 de_DE.UTF-8 UTC from-profile");
    assert_eq!(r.adapter.as_deref(), Some("ProxyAdapter"));
    assert_eq!(r.fidelity["network.latency_ms"].status, "approximated");
    assert_eq!(r.profile_hash.as_deref(), Some(p.hash().as_str()));
    assert!(r.seed.is_some());
    assert!(r
        .morph_version
        .as_deref()
        .unwrap()
        .starts_with(morph_types::MORPH_VERSION));
    assert_eq!(r.host_fingerprint.as_deref().map(str::len), Some(16));
}

#[test]
fn the_profile_timeout_applies() {
    let c = Controller::new(true);
    let p = profile(json!({"process": {"timeout_s": {"value": 0.5}}}));
    let r = c.run(&p, &RunSpec::new(probe("sleep 5"), 20.0));
    assert_eq!(r.error_type.as_deref(), Some("TimeoutExpired"));
}

/// A descriptor limit is a POSIX resource limit; Windows has no equivalent.
#[cfg(unix)]
#[test]
fn the_profile_fd_limit_applies() {
    let c = Controller::new(true);
    let p = profile(json!({"process": {"fd_limit": {"value": 64}}}));
    let r = c.run(&p, &RunSpec::new("sh -c 'ulimit -n'", 20.0));
    assert_eq!(r.stdout.trim(), "64");
}

#[test]
fn the_seed_is_handed_to_the_child() {
    let mut c = Controller::new(true);
    c.seed = Some(1234);
    let r = c.run(
        &profile(json!({})),
        &RunSpec::new(probe("echo-env MORPH_SEED"), 20.0),
    );
    assert_eq!(r.stdout.trim(), "1234");
    assert_eq!(r.seed, Some(1234));
}

#[test]
fn unconstrained_runs_are_stamped() {
    let r = Controller::new(true).run_unconstrained(&RunSpec::new(probe("exit 1"), 20.0));
    assert!(!r.passed && !r.invalid);
    assert!(r.morph_version.is_some() && r.host_fingerprint.is_some());
    assert!(r.adapter.is_none());
}

#[test]
fn reconcile_marks_what_this_host_can_do() {
    let c = Controller::new(true);
    let p =
        profile(json!({"network": {"latency_ms": {"value": 50.0}, "packet_loss_percent": {"value": 0.0}}}));
    let r = reconcile_profile_statuses(&p, &c.plan(&p));
    assert_eq!(r.os.family.status, FieldStatus::Reproduced);
    assert_eq!(r.cpu.architecture.status, FieldStatus::Reproduced);
    assert_eq!(
        r.network.as_ref().unwrap().latency_ms.status,
        FieldStatus::Approximated
    );
    assert_eq!(r.locale.timezone.status, FieldStatus::Reproduced);
    let mut other = p.clone();
    other.os.family.value = json!("plan9");
    assert_eq!(
        reconcile_profile_statuses(&other, &c.plan(&other))
            .os
            .family
            .status,
        FieldStatus::Unavailable
    );
}

/// The helper only exists on POSIX hosts.
#[cfg(unix)]
#[test]
fn a_requested_quota_attaches_the_child_through_the_helper() {
    use std::sync::Arc;

    use morph_shape::{HelperClient, Native, Platform};

    let bin = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/morph-shaperd");
    if !bin.exists() {
        eprintln!("skipping: build morph-shaperd first");
        return;
    }
    let dir = std::env::temp_dir().join(format!("morph-runtime-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let argv: Vec<std::ffi::OsString> = vec![
        bin.into(),
        "--stdio".into(),
        "--dry-run".into(),
        "--state-dir".into(),
        dir.clone().into(),
    ];
    let helper: Arc<dyn Native> = Arc::new(HelperClient::spawn(&argv, "stdio").unwrap());
    let c = Controller::with_native(Platform::Linux, Some(helper));
    let p = profile(json!({"cpu": {
        "architecture": {"value": "x"}, "cores": {"value": 2}, "logical_processors": {"value": 2},
        "quota_percent": {"value": 50.0, "status": "requested"}
    }}));
    let r = c.run(&p, &RunSpec::new(probe("pid"), 20.0));
    assert!(r.passed, "{r:?}");
    assert_eq!(r.fidelity["cpu.quota_percent"].status, "reproduced");
    let child_pid = r.stdout.trim();
    let log = std::fs::read_to_string(dir.join("dry-run.log")).unwrap();
    assert!(log.contains(&format!("attach {child_pid}")), "{log}");
    assert!(log.contains("revert Cgroup"), "{log}");
}
