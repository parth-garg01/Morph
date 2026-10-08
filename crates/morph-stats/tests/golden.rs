//! The statistics against the Python implementation's recorded output.

use morph_stats::*;
use morph_types::TrialBatch;
use serde_json::Value;

fn load(name: &str) -> Value {
    let path = format!("{}/../../fixtures/golden/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn f(v: &Value) -> f64 {
    match v {
        Value::String(s) if s == "-inf" => f64::NEG_INFINITY,
        Value::String(s) if s == "inf" => f64::INFINITY,
        other => other.as_f64().unwrap_or_else(|| panic!("not a number: {other}")),
    }
}

fn close(a: f64, b: f64, rel: f64) -> bool {
    if a == b {
        return true;
    }
    (a - b).abs() <= rel * a.abs().max(b.abs()).max(1e-300) || (a - b).abs() < 1e-14
}

#[test]
fn anytime_log_e_matches() {
    let rows = load("anytime_log_e.json");
    let mut checked = 0;
    for r in rows.as_array().unwrap() {
        let k = r["k"].as_u64().unwrap() as u32;
        let m = r["m"].as_u64().unwrap() as u32;
        let prior = (f(&r["prior"][0]), f(&r["prior"][1]));
        let got = log_e_value(k, m, r["one_sided"].as_bool().unwrap(), prior).unwrap();
        let want = f(&r["log_e"]);
        if want.is_infinite() {
            assert_eq!(got, want, "k={k} m={m}");
        } else {
            assert!(
                (got - want).abs() < 1e-9,
                "k={k} m={m} prior={prior:?}: {got} vs {want}"
            );
        }
        checked += 1;
    }
    assert!(checked > 2000);
}

#[test]
fn wilson_matches() {
    for r in load("wilson.json").as_array().unwrap() {
        let (lo, hi) = wilson_interval(
            r["failures"].as_u64().unwrap() as u32,
            r["total"].as_u64().unwrap() as u32,
            f(&r["confidence"]),
        )
        .unwrap();
        assert!((lo - f(&r["interval"][0])).abs() < 1e-12, "{r}");
        assert!((hi - f(&r["interval"][1])).abs() < 1e-12, "{r}");
    }
}

#[test]
fn compare_failure_rates_matches() {
    let rows = load("compare_failure_rates.json");
    for r in rows.as_array().unwrap() {
        let u = |k: &str| r[k].as_u64().unwrap() as u32;
        let got = compare_failure_rates("c", u("bf"), u("bt"), u("tf"), u("tt"), f(&r["alpha"])).unwrap();
        let want = &r["result"];
        assert!(close(got.p_value.unwrap(), f(&want["p_value"]), 1e-9), "{r}");
        assert!(
            close(got.p_value_decrease.unwrap(), f(&want["p_value_decrease"]), 1e-9),
            "{r}"
        );
        assert_eq!(
            got.effect_label.as_str(),
            want["effect_label"].as_str().unwrap(),
            "{r}"
        );
        assert_eq!(got.is_significant, want["is_significant"].as_bool().unwrap());
        assert!(close(
            got.risk_difference.unwrap(),
            f(&want["risk_difference"]),
            1e-12
        ));
        match (&got.risk_difference_ci, &want["risk_difference_ci"]) {
            (None, Value::Null) => {}
            (Some((a, b)), Value::Array(w)) => {
                assert!((a - f(&w[0])).abs() < 1e-9 && (b - f(&w[1])).abs() < 1e-9, "{r}");
            }
            other => panic!("ci mismatch {other:?}"),
        }
    }
}

#[test]
fn holm_and_min_trials_match() {
    for r in load("holm.json").as_array().unwrap() {
        let p: Vec<f64> = r["p"].as_array().unwrap().iter().map(f).collect();
        let want: Vec<f64> = r["adjusted"].as_array().unwrap().iter().map(f).collect();
        let got = holm_adjust(&p);
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(&want) {
            assert!((g - w).abs() < 1e-15, "{p:?}");
        }
    }
    for r in load("min_trials.json").as_array().unwrap() {
        let n = minimum_trials_for_significance(
            f(&r["alpha"]),
            r["hypotheses"].as_u64().unwrap() as usize,
            r["one_sided"].as_bool().unwrap(),
        );
        assert_eq!(u64::from(n), r["n"].as_u64().unwrap(), "{r}");
    }
}

#[test]
fn classification_matches() {
    for r in load("classify.json").as_array().unwrap() {
        let u = |k: &str| r[k].as_u64().unwrap() as u32;
        let b = TrialBatch::new("baseline", u("bt"), u("bf"));
        let t = TrialBatch::new("t", u("tt"), u("tf"));
        let got = classify_failure(&b, &t, r["significant"].as_bool().unwrap());
        assert_eq!(got.as_str(), r["verdict"].as_str().unwrap(), "{r}");
    }
}

#[test]
fn interaction_probability_is_close() {
    let fixture = load("interaction.json");
    for r in fixture["probability"].as_array().unwrap() {
        let total = r["total"].as_u64().unwrap() as u32;
        let cells: Vec<TrialBatch> = r["failures"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, x)| TrialBatch::new(i.to_string(), total, x.as_u64().unwrap() as u32))
            .collect();
        let p = interaction_probability(&cells[0], &cells[1], &cells[2], &cells[3], INTERACTION_DRAWS, 0);
        assert!((p - f(&r["probability"])).abs() < 0.02, "{r}: {p}");
    }
}
