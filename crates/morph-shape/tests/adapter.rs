//! The adapter's decisions and fidelity, with a fake helper.

use std::sync::{Arc, Mutex};

use morph_shape::{Adapter, Native, NativeError, Platform};
use morph_shape_proto::{Capabilities, NetworkSpec, ResourceSpec};
use morph_types::EnvironmentProfile;

#[derive(Default)]
struct FakeHelper {
    calls: Mutex<Vec<String>>,
    busy: bool,
}

impl Native for FakeHelper {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            network: true,
            cgroups: true,
            network_mechanism: "tc netem on lo".into(),
        }
    }
    fn apply_network(&self, run_id: &str, spec: &NetworkSpec) -> Result<(String, String), NativeError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("net {run_id} {}", spec.latency_ms));
        if self.busy {
            return Err(NativeError::Busy("another run is shaping".into()));
        }
        Ok(("tc netem on lo".into(), String::new()))
    }
    fn apply_resources(&self, run_id: &str, _: &ResourceSpec) -> Result<(String, String), NativeError> {
        self.calls.lock().unwrap().push(format!("res {run_id}"));
        Ok(("cgroup v2".into(), format!("/sys/fs/cgroup/morph/{run_id}")))
    }
    fn attach(&self, _: &str, pid: u32) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("attach {pid}"));
        Ok(())
    }
    fn revert(&self, run_id: &str) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("revert {run_id}"));
        Ok(())
    }
}

fn profile(json: serde_json::Value) -> EnvironmentProfile {
    let mut base = serde_json::json!({
        "os": {"family": {"value": "linux"}, "version": {"value": "6"}},
        "cpu": {"architecture": {"value": "x86_64"}, "cores": {"value": 4}, "logical_processors": {"value": 4}},
        "memory": {"total_mb": {"value": 8000}},
        "locale": {"locale": {"value": "de_DE.UTF-8"}, "timezone": {"value": "Europe/Berlin"}}
    });
    for (k, v) in json.as_object().unwrap() {
        base[k] = v.clone();
    }
    serde_json::from_value(base).unwrap()
}

#[test]
fn proxy_path_sets_the_hand_off_and_reports_approximated() {
    let mut a = Adapter::new(Platform::ProxyOnly, None);
    a.seed = Some(9);
    a.apply_network(120.0, 18.0, None, None).unwrap();
    let env = a.env_overrides();
    assert_eq!(env["MORPH_NET_LATENCY_MS"], "120.0");
    assert_eq!(env["MORPH_NET_PACKET_LOSS_PCT"], "18.0");
    assert_eq!(env["MORPH_SEED"], "9");
    assert!(env["MORPH_PROXY_PORT"].parse::<u16>().unwrap() > 0);
    let f = a.fidelity();
    assert_eq!(f["network.latency_ms"].status, "approximated");
    assert_eq!(f["network.latency_ms"].mechanism, "user-space proxy");
    a.cleanup();
    assert!(a.env_overrides().is_empty() && a.fidelity().is_empty());
}

#[test]
fn helper_path_reports_reproduced_and_reverts_on_cleanup() {
    let helper = Arc::new(FakeHelper::default());
    let mut a = Adapter::new(Platform::Linux, Some(helper.clone()));
    a.apply_network(50.0, 0.0, Some(10.0), None).unwrap();
    a.apply_resources(Some(2), Some(50.0), Some(512), true);
    let f = a.fidelity();
    assert_eq!(f["network.latency_ms"].status, "reproduced");
    assert_eq!(f["network.bandwidth_mbps"].mechanism, "tc netem on lo");
    assert_eq!(f["cpu.quota_percent"].status, "reproduced");
    assert_eq!(f["memory.total_mb"].mechanism, "cgroup v2 memory.max");
    assert_eq!(f["cpu.cores"].status, "approximated");
    assert!(a.proxy().is_none());
    assert!(a.needs_attach());
    a.attach(4242).unwrap();
    a.cleanup();
    let calls = helper.calls.lock().unwrap().clone();
    assert!(calls.iter().any(|c| c == "attach 4242"));
    assert!(calls.last().unwrap().starts_with("revert run-"));
}

#[test]
fn captured_values_are_hinted_not_enforced() {
    let helper = Arc::new(FakeHelper::default());
    let mut a = Adapter::new(Platform::Linux, Some(helper.clone()));
    a.apply_resources(Some(8), Some(100.0), Some(16384), false);
    assert_eq!(a.fidelity()["cpu.quota_percent"].status, "approximated");
    assert!(!a.needs_attach());
    assert!(helper.calls.lock().unwrap().is_empty());
}

#[test]
fn a_busy_helper_falls_back_to_the_proxy() {
    let helper = Arc::new(FakeHelper {
        busy: true,
        ..Default::default()
    });
    let mut a = Adapter::new(Platform::Macos, Some(helper));
    a.apply_network(80.0, 5.0, None, None).unwrap();
    assert!(a.proxy().is_some());
    assert_eq!(a.fidelity()["network.packet_loss_percent"].status, "approximated");
}

#[test]
fn locale_and_timezone() {
    let mut a = Adapter::new(Platform::Macos, None);
    a.apply_locale(Some("de-DE"), Some("America/Sao_Paulo"));
    let env = a.env_overrides();
    assert_eq!(env["LC_ALL"], "de_DE.UTF-8");
    assert_eq!(env["TZ"], "America/Sao_Paulo");
    assert_eq!(a.fidelity()["locale.timezone"].status, "reproduced");

    let mut w = Adapter::new(Platform::Windows, None);
    w.apply_locale(None, Some("Asia/Kolkata"));
    assert_eq!(w.env_overrides()["TZ"], "MRP-5:30");
    assert_eq!(w.env_overrides()["MORPH_TZ"], "Asia/Kolkata");
    assert_eq!(w.fidelity()["locale.timezone"].status, "approximated");
}

#[test]
fn hints_without_cgroups() {
    let mut a = Adapter::new(Platform::Macos, None);
    a.apply_resources(Some(2), Some(50.0), Some(1024), true);
    let env = a.env_overrides();
    assert_eq!(env["GOMAXPROCS"], "2");
    assert_eq!(env["MORPH_CPU_QUOTA_PERCENT"], "50.0");
    assert_eq!(env["NODE_OPTIONS"], "--max-old-space-size=1024");
    let f = a.fidelity();
    assert!(f["memory.total_mb"]
        .detail
        .ends_with("macOS has no per-process cap, a Linux worker enforces it"));
}

#[test]
fn plans_without_applying() {
    let p = profile(
        serde_json::json!({"network": {"latency_ms": {"value": 120}, "packet_loss_percent": {"value": 18}}}),
    );
    let plain = Adapter::new(Platform::Macos, None).plan(&p);
    assert_eq!(plain["network.latency_ms"].status, "approximated");
    assert_eq!(plain["locale.timezone"].status, "reproduced");
    let helper = Arc::new(FakeHelper::default());
    let native = Adapter::new(Platform::Linux, Some(helper.clone())).plan(&p);
    assert_eq!(native["network.latency_ms"].status, "reproduced");
    assert_eq!(native["memory.total_mb"].status, "reproduced");
    assert!(
        helper.calls.lock().unwrap().is_empty(),
        "planning must not apply anything"
    );

    let idle = profile(
        serde_json::json!({"network": {"latency_ms": {"value": 0}, "packet_loss_percent": {"value": 0}}}),
    );
    assert_eq!(
        Adapter::new(Platform::Windows, None).plan(&idle)["network.latency_ms"].mechanism,
        "none needed"
    );
}

/// The real helper binary in dry-run mode behind the real client.
#[cfg(unix)]
#[test]
fn the_client_talks_to_a_dry_run_helper() {
    let bin = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/morph-shaperd");
    if !bin.exists() {
        eprintln!("skipping: build morph-shaperd first");
        return;
    }
    let dir = std::env::temp_dir().join(format!("morph-client-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let argv: Vec<std::ffi::OsString> = vec![
        bin.into(),
        "--stdio".into(),
        "--dry-run".into(),
        "--state-dir".into(),
        dir.clone().into(),
    ];
    let client = Arc::new(morph_shape::HelperClient::spawn(&argv, "stdio").unwrap());
    assert_eq!(client.platform, "dry-run");
    let mut a = Adapter::new(Platform::Linux, Some(client.clone()));
    a.apply_network(100.0, 2.0, None, None).unwrap();
    a.apply_resources(None, Some(25.0), None, true);
    assert_eq!(a.fidelity()["network.latency_ms"].mechanism, "dry run");
    assert_eq!(a.fidelity()["cpu.quota_percent"].status, "reproduced");
    a.attach(std::process::id()).unwrap();
    a.cleanup();
    let log = std::fs::read_to_string(dir.join("dry-run.log")).unwrap();
    assert_eq!(log.matches("revert").count(), 2, "{log}");
}
