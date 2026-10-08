//! The engine against the Python implementation's recorded event streams.

use morph_engine::*;
use morph_types::TrialEvent;
use serde_json::Value;

fn load(name: &str) -> Value {
    let path = format!("{}/../../fixtures/golden/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Deep equality with a relative tolerance on numbers. The Python recorder
/// wrote non-finite floats as strings; Rust (like pydantic) writes null.
fn same(path: &str, got: &Value, want: &Value, rel: f64) -> std::result::Result<(), String> {
    match (got, want) {
        (Value::Null, Value::String(s)) if ["inf", "-inf", "nan"].contains(&s.as_str()) => Ok(()),
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            if a == b || (a - b).abs() <= rel * a.abs().max(b.abs()) || (a - b).abs() < 1e-12 {
                Ok(())
            } else {
                Err(format!("{path}: {a} != {b}"))
            }
        }
        (Value::Object(a), Value::Object(b)) => {
            for (k, wv) in b {
                if k == "duration_ms" || k == "run_id" || k == "timestamp" {
                    continue;
                }
                let gv = a.get(k).unwrap_or(&Value::Null);
                same(&format!("{path}.{k}"), gv, wv, rel)?;
            }
            for k in a.keys() {
                if !b.contains_key(k) && k != "duration_ms" {
                    return Err(format!("{path}: unexpected key {k}"));
                }
            }
            Ok(())
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Err(format!("{path}: length {} != {}", a.len(), b.len()));
            }
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                same(&format!("{path}[{i}]"), x, y, rel)?;
            }
            Ok(())
        }
        (a, b) if a == b => Ok(()),
        (a, b) => Err(format!("{path}: {a} != {b}")),
    }
}

fn scripted(pattern: &str) -> RunFn<'static> {
    let chars: Vec<bool> = pattern.chars().map(|c| c == '.').collect();
    let mut i = 0;
    Box::new(move || {
        let ok = chars[i % chars.len()];
        i += 1;
        TrialOutcome::Passed(ok)
    })
}

/// The candidates in the order Python inserted them. The fixture file sorts
/// object keys, so the order comes from the recorded comparisons instead.
fn candidates(case: &Value, result: &Value) -> Vec<(String, RunFn<'static>)> {
    result["comparisons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let label = c["condition_label"].as_str().unwrap();
            (
                label.to_string(),
                scripted(case["candidates"][label].as_str().unwrap()),
            )
        })
        .collect()
}

fn events_json(events: &[TrialEvent]) -> Value {
    serde_json::to_value(events).unwrap()
}

#[test]
fn sequential_matches() {
    for (name, case) in load("sequential.json").as_object().unwrap() {
        let mut events = Vec::new();
        let mut base = scripted(case["case"]["baseline"].as_str().unwrap());
        let mut cands = candidates(&case["case"], &case["result"]);
        let opts = SequentialOptions {
            max_rounds: case["max_rounds"].as_u64().unwrap() as u32,
            ..Default::default()
        };
        let res = run_sequential_experiment(&mut base, &mut cands, opts, &mut |e| events.push(e)).unwrap();
        let got = serde_json::to_value(&res).unwrap();
        same(name, &got, &case["result"], 1e-9).unwrap();
        same(
            &format!("{name}/events"),
            &events_json(&events),
            &case["events"],
            1e-9,
        )
        .unwrap();
    }
}

#[test]
fn batch_matches() {
    for (name, case) in load("batch.json").as_object().unwrap() {
        let mut events = Vec::new();
        let mut base = scripted(case["case"]["baseline"].as_str().unwrap());
        let mut cands = candidates(&case["case"], &case["result"]);
        let n = case["n"].as_u64().unwrap() as u32;
        let res = run_experiment(&mut base, &mut cands, n, 0.05, &mut |e| events.push(e)).unwrap();
        same(name, &serde_json::to_value(&res).unwrap(), &case["result"], 1e-9).unwrap();
        same(
            &format!("{name}/events"),
            &events_json(&events),
            &case["events"],
            1e-9,
        )
        .unwrap();
    }
}

#[test]
fn interaction_decisions_match() {
    for case in load("interaction.json")["detect"].as_array().unwrap() {
        let c: Vec<&str> = case["cells"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let mut cells = InteractionCells {
            neither: scripted(c[0]),
            a: scripted(c[1]),
            b: scripted(c[2]),
            both: scripted(c[3]),
        };
        let r = detect_interaction(&mut cells, "A", "B", 8, 0.05, 0, &mut |_| {}).unwrap();
        assert_eq!(
            r.interaction_confirmed,
            case["interaction_confirmed"].as_bool().unwrap(),
            "{case}"
        );
        assert!((r.interaction_probability - case["interaction_probability"].as_f64().unwrap()).abs() < 0.02);
        assert!((r.excess_failure_rate - case["excess_failure_rate"].as_f64().unwrap()).abs() < 1e-12);
    }
}

fn oracle(kind: &str) -> RunAtFn<'static> {
    let kind = kind.to_string();
    let mut i = 0u32;
    Box::new(move |x: f64| {
        i += 1;
        let passed = match kind.as_str() {
            "step" => x < 137.0,
            "noisy" => (x < 200.0) != if x >= 200.0 { i % 5 == 0 } else { i % 7 == 0 },
            "never" => true,
            "always" => false,
            "decreasing" => x >= 100.0,
            other => panic!("{other}"),
        };
        TrialOutcome::Passed(passed)
    })
}

#[test]
fn probabilistic_bisection_matches() {
    for (name, case) in load("boundary.json").as_object().unwrap() {
        let mut events = Vec::new();
        let opts = BoundaryOptions {
            max_trials: case["max_trials"].as_u64().unwrap() as u32,
            increasing: case["increasing"].as_bool().unwrap(),
            ..Default::default()
        };
        let mut run_at = oracle(case["kind"].as_str().unwrap());
        let res = locate_boundary(
            "network.latency_ms",
            &mut run_at,
            case["low"].as_f64().unwrap(),
            case["high"].as_f64().unwrap(),
            opts,
            &mut |e| events.push(e),
        )
        .unwrap();
        same(name, &serde_json::to_value(&res).unwrap(), &case["result"], 1e-7).unwrap();
        same(
            &format!("{name}/events"),
            &events_json(&events),
            &case["events"],
            1e-7,
        )
        .unwrap();
    }
}

#[test]
fn bisection_matches() {
    for (kind, case) in load("bisection.json").as_object().unwrap() {
        let mut events = Vec::new();
        let mut run_at = oracle(kind);
        let opts = BisectOptions {
            trials: 3,
            ..Default::default()
        };
        let res = search_threshold("network.latency_ms", &mut run_at, 0.0, 500.0, opts, &mut |e| {
            events.push(e)
        })
        .unwrap();
        same(kind, &serde_json::to_value(&res).unwrap(), &case["result"], 1e-12).unwrap();
        same(
            &format!("{kind}/events"),
            &events_json(&events),
            &case["events"],
            1e-12,
        )
        .unwrap();
    }
}

#[test]
fn ddmin_matches() {
    let universe: Vec<String> = [
        "latency_ms",
        "packet_loss_percent",
        "locale",
        "timezone",
        "fd_limit",
        "cpu_quota",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for case in load("ddmin.json").as_array().unwrap() {
        let needed: Vec<Vec<String>> = serde_json::from_value(case["needed"].clone()).unwrap();
        let trivial = needed == vec![Vec::<String>::new()];
        let mut fails = |s: &Subset| -> morph_engine::Result<bool> {
            Ok(!trivial && !s.is_empty() && needed.iter().any(|g| g.iter().all(|c| s.contains(c))))
        };
        let r = ddmin(&universe, &mut fails).unwrap();
        let minimal: Vec<String> = r.minimal.iter().cloned().collect();
        assert_eq!(serde_json::to_value(&minimal).unwrap(), case["minimal"], "{case}");
        assert_eq!(r.reproduced, case["reproduced"].as_bool().unwrap());
        assert_eq!(
            r.oracle_calls as u64,
            case["oracle_calls"].as_u64().unwrap(),
            "{case}"
        );
        let history: Vec<(Vec<String>, bool)> = r
            .history
            .iter()
            .map(|(s, f)| (s.iter().cloned().collect(), *f))
            .collect();
        assert_eq!(serde_json::to_value(&history).unwrap(), case["history"], "{case}");
    }
}

#[test]
fn invalid_trials_are_retried_then_reported() {
    let mut calls = 0;
    let mut base: RunFn<'_> = Box::new(|| {
        calls += 1;
        let mut r = morph_types::RunResult::outcome(127);
        r.invalid = true;
        r.invalid_reason = Some("command not found".into());
        TrialOutcome::from(r)
    });
    let mut cands = vec![("a".to_string(), scripted("."))];
    let mut events = Vec::new();
    let err = run_sequential_experiment(&mut base, &mut cands, SequentialOptions::default(), &mut |e| {
        events.push(e)
    })
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "condition 'baseline': trial was invalid on 3 consecutive attempts: command not found"
    );
    drop(base);
    assert_eq!(calls, 3);
    assert_eq!(
        events.iter().filter(|e| e.extra.get("invalid").is_some()).count(),
        3
    );
}
