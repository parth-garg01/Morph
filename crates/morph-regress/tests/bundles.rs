//! Bundles on disk, replay, and export.

use std::path::Path;

use morph_regress::*;
use morph_types::{EnvironmentProfile, RegressionArtifact};

fn fixture_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/bundles")
}

fn artifact(id: &str, command: &str, max_rate: f64) -> RegressionArtifact {
    let text =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles/locale_de.json"))
            .unwrap();
    let environment: EnvironmentProfile = serde_json::from_str(&text).unwrap();
    RegressionArtifact {
        regression_id: id.into(),
        environment,
        command: command.into(),
        expected_exit_code: 0,
        expected_max_failure_rate: max_rate,
        failure_signature: Some("sig".into()),
        created_at: "2026-10-09T00:00:00+00:00".into(),
        metadata: serde_json::Map::new(),
    }
}

#[test]
fn a_python_written_v1_bundle_loads() {
    let a = load("flagship-v1", Some(&fixture_dir())).unwrap();
    assert_eq!(a.regression_id, "flagship-v1");
    assert_eq!(a.command, "python3 -m apps.pool_retry test");
    assert_eq!(a.expected_max_failure_rate, 0.1);
    assert_eq!(a.failure_signature.as_deref(), Some("full_treatment"));
    assert_eq!(a.metadata["classification"], "environment_caused");
    assert_eq!(
        a.environment.field("network.latency_ms").unwrap().as_f64(),
        Some(120.0)
    );
}

#[test]
fn save_load_round_trip_and_the_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let a = artifact("locale-001", "true", 0.0);
    let p = save(&a, Some(dir.path()), false, "test").unwrap();
    let m: Manifest = serde_json::from_str(&std::fs::read_to_string(p.join("bundle.json")).unwrap()).unwrap();
    assert_eq!((m.format.as_str(), m.version), ("morph.bundle", 2));
    assert_eq!(load("locale-001", Some(dir.path())).unwrap(), a);
    assert!(matches!(
        save(&a, Some(dir.path()), false, "test"),
        Err(BundleError::Exists(_))
    ));
    assert_eq!(list(Some(dir.path())).len(), 1);
}

#[test]
fn a_bundle_is_found_from_a_subdirectory_of_its_project() {
    let project = tempfile::tempdir().unwrap();
    let store = project.path().join(DEFAULT_DIR);
    save(&artifact("lease-001", "true", 0.0), Some(&store), false, "test").unwrap();
    let nested = project.path().join("services").join("checkout");
    // No store here or in the working directory: the project's own is used.
    let found = morph_regress::bundle::locate_from(&nested, "lease-001", None).unwrap();
    assert_eq!(found, store.join("lease-001"));
    // An id nobody saved still resolves to the default place, for the error.
    let missing = morph_regress::bundle::locate_from(&nested, "nope-001", None).unwrap();
    assert_eq!(missing, Path::new(DEFAULT_DIR).join("nope-001"));
}

#[test]
fn ids_are_confined_to_the_store() {
    let dir = tempfile::tempdir().unwrap();
    for bad in ["..", ".", "a/b", "../x", ""] {
        assert!(!delete(bad, Some(dir.path())), "{bad}");
        assert!(load(bad, Some(dir.path())).is_err(), "{bad}");
    }
    let mut a = artifact("x", "true", 0.0);
    a.regression_id = "../escape".into();
    assert!(matches!(
        save(&a, Some(dir.path()), true, "t"),
        Err(BundleError::InvalidId(_))
    ));
}

#[test]
fn a_newer_format_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let p = save(&artifact("future", "true", 0.0), Some(dir.path()), false, "t").unwrap();
    std::fs::write(p.join("bundle.json"), r#"{"format":"morph.bundle","version":99}"#).unwrap();
    assert!(matches!(
        load("future", Some(dir.path())),
        Err(BundleError::TooNew { .. })
    ));
}

#[cfg(unix)]
#[test]
fn replay_reports_compliance() {
    let ctrl = morph_runtime::Controller::new(true);
    let ok = replay(
        &artifact("ok", "sh -c 'test \"$LC_ALL\" = de_DE.UTF-8'", 0.0),
        &ctrl,
        2,
        20.0,
        None,
    );
    assert!(ok.matches_expected && ok.passed, "{}", ok.summary);
    assert_eq!(ok.failures, 0);
    let bad = replay(&artifact("bad", "sh -c 'exit 1'", 0.0), &ctrl, 2, 20.0, None);
    assert!(!bad.matches_expected);
    assert_eq!(bad.summary, "Regression 'bad' replayed across 2 trial(s): 2 failure(s) (100.0%). Expected max failure rate: 0.0%. Result: FAIL.");
}

#[cfg(unix)]
#[test]
fn exports_are_valid_scripts() {
    let a = artifact("checkout-001", "python3 main.py --flag 'x y'", 0.05);
    let dir = tempfile::tempdir().unwrap();
    for (format, check) in [
        (Format::Shell, Some("sh")),
        (Format::Pytest, None),
        (Format::GithubActions, None),
    ] {
        let code = export_ci_test(&a, "checkout-001", format);
        assert!(
            code.contains("morph replay") || code.contains(r#""morph", "replay""#),
            "{code}"
        );
        if let Some(sh) = check {
            let f = dir.path().join(format.file_name("checkout-001"));
            std::fs::write(&f, &code).unwrap();
            let st = std::process::Command::new(sh).arg("-n").arg(&f).status().unwrap();
            assert!(st.success(), "{code}");
        }
    }
    let (name, code) = invariant_script(&Envelope {
        project_name: "shop".into(),
        command: "npm test -- --grep 'it''s'".into(),
        safe_latency_ms: 160.0,
        safe_packet_loss: 1.0,
        safe_cpu_quota: 0.5,
        param_name: "network.latency_ms".into(),
        boundary_estimate: Some(172.3),
        divergence_summary: Some("line one\nline two".into()),
    })
    .unwrap();
    assert_eq!(name, "test_morph_invariant.sh");
    assert!(
        code.contains("network.latency_ms <= 160ms") && code.contains("~172.3ms"),
        "{code}"
    );
    assert!(code.contains("--latency 160 --loss 1 --cpu-quota 50"), "{code}");
    let f = dir.path().join(name);
    std::fs::write(&f, &code).unwrap();
    assert!(std::process::Command::new("sh")
        .arg("-n")
        .arg(&f)
        .status()
        .unwrap()
        .success());
}
