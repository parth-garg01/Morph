//! Capability, ssh argv and the worker's shell, without a network.

use morph_remote::worker::{last_json_object, remote_path, sh_quote};
use morph_remote::*;
use morph_types::{CloudConfig, EnvironmentProfile};
use serde_json::json;

fn profile(os: &str, arch: &str, cores: u64, ram: u64) -> EnvironmentProfile {
    serde_json::from_value(json!({
        "os": {"family": {"value": os}, "version": {"value": "1"}},
        "cpu": {"architecture": {"value": arch}, "cores": {"value": cores}, "logical_processors": {"value": cores}},
        "memory": {"total_mb": {"value": ram}},
        "locale": {"locale": {"value": "en_US.UTF-8"}, "timezone": {"value": "UTC"}}
    }))
    .unwrap()
}

#[test]
fn host_profile_fits_and_bigger_ones_do_not() {
    let host = morph_profile::capture_environment();
    let cap = assess_locally(&host);
    assert!(cap.reproducible_locally(), "{}", cap.summary());
    let big = profile(
        morph_profile::host::os_family(),
        morph_profile::host::arch(),
        4096,
        10_000_000,
    );
    let cap = assess_locally(&big);
    let paths: Vec<&str> = cap.shortfalls.iter().map(|s| s.field_path.as_str()).collect();
    assert_eq!(paths, ["memory.total_mb", "cpu.cores"]);
    let other = profile("plan9", "riscv64", 1, 1);
    let paths: Vec<String> = assess_locally(&other)
        .shortfalls
        .into_iter()
        .map(|s| s.field_path)
        .collect();
    assert_eq!(paths, ["cpu.architecture", "os.family"]);
    assert!(capability::same_arch("amd64", "x86_64") && capability::same_os("macos", "darwin"));
}

#[test]
fn ssh_argv_and_remote_shell() {
    let cfg = CloudConfig {
        host: Some("10.0.0.5".into()),
        user: Some("ci".into()),
        ..CloudConfig::default()
    };
    let w = RemoteWorker::new(Some(&cfg));
    assert!(w.configured());
    let argv = w.ssh_argv("true").unwrap();
    assert_eq!(&argv[..2], ["ssh", "-o"]);
    assert!(argv.contains(&"BatchMode=yes".to_string()));
    assert_eq!(argv[argv.len() - 2], "ci@10.0.0.5");
    let cmd = w.build_run_command("morph-demo pool_retry test --flag 'x'", 30.0);
    assert!(cmd.contains(r#"cd "$HOME"/morph"#), "{cmd}");
    assert!(cmd.contains("morph run --profile \"$f\" --command 'morph-demo pool_retry test --flag '\"'\"'x'\"'\"'' --timeout 30 --json"), "{cmd}");
    assert!(!cmd.contains("--cloud"));
    assert_eq!(remote_path("/opt/morph"), "/opt/morph");
    assert_eq!(sh_quote("a b"), "'a b'");
}

#[test]
fn json_and_refusals() {
    assert_eq!(
        last_json_object("banner\n{\"a\":1}\nnoise\n{\"b\":2}\n").unwrap(),
        json!({"b": 2})
    );
    assert!(last_json_object("no json").is_none());
    assert_eq!(
        worker::redact("token ghp_abcdefghijklmnopqrstuvwxyz0123 here"),
        "token *** here"
    );
}

#[test]
fn no_worker_means_an_honest_refusal() {
    std::env::remove_var("MORPH_CLOUD_HOST");
    let ctrl = morph_runtime::Controller::new(true);
    let p = profile("plan9", "riscv64", 1, 1);
    let err = run_anywhere(&p, "true", 5.0, None, &ctrl, true, None).unwrap_err();
    assert!(
        err.to_string()
            .starts_with("NOT_REPRODUCIBLE_LOCALLY: cpu.architecture"),
        "{err}"
    );
    let err = run_anywhere(&p, "true", 5.0, None, &ctrl, false, None).unwrap_err();
    assert!(err.reason.contains("not permitted"));
}
