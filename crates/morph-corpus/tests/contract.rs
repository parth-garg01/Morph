//! The contract every demo app keeps, checked through the real `morph-demo`
//! binary: it passes at baseline, fails the engineered way under its
//! condition, passes again with `--fixed`, and exits 2 when it cannot attempt
//! the test.
//!
//! Conditions are injected the way Morph injects them on an unprivileged
//! host: `MORPH_NET_*`, `TZ`, a locale and the apps' own knobs in the child's
//! environment.

use std::process::Command;
use std::sync::{Mutex, MutexGuard};

use serde_json::Value;

const DEMO: &str = env!("CARGO_BIN_EXE_morph-demo");

/// Variables that would change an app's behaviour if the caller's shell
/// exported them.
const LEAKY: &[&str] = &[
    "MORPH_NET_LATENCY_MS",
    "MORPH_NET_PACKET_LOSS_PCT",
    "MORPH_NET_JITTER_MS",
    "MORPH_NET_BANDWIDTH_KBPS",
    "MORPH_SEED",
    "MORPH_C_YIELD_EVERY",
    "MORPH_D_LOCALE",
    "MORPH_F_TZ",
    "LC_ALL",
    "LC_NUMERIC",
    "LANG",
    "TZ",
];

const LATENCY: (&str, &str) = ("MORPH_NET_LATENCY_MS", "120");
const LOSS: (&str, &str) = ("MORPH_NET_PACKET_LOSS_PCT", "18");

/// The apps race real deadlines, so they run one at a time: a loaded machine
/// must not turn a baseline into a failure.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Run {
    code: i32,
    json: Value,
    stderr: String,
}

impl Run {
    fn signal(&self) -> &str {
        self.json["signal"].as_str().unwrap_or("")
    }
    fn detail(&self) -> &str {
        self.json["detail"].as_str().unwrap_or("")
    }
}

fn finish(mut cmd: Command, env: &[(&str, &str)]) -> Run {
    for name in LEAKY {
        cmd.env_remove(name);
    }
    cmd.envs(env.iter().copied());
    let out = cmd.output().expect("the command starts");
    let stdout = String::from_utf8_lossy(&out.stdout);
    Run {
        code: out.status.code().unwrap_or(-1),
        json: stdout
            .lines()
            .last()
            .and_then(|line| serde_json::from_str(line).ok())
            .unwrap_or(Value::Null),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// `morph-demo <app> test <args>` with `env` added to a clean environment.
fn demo(app: &str, args: &[&str], env: &[(&str, &str)]) -> Run {
    let mut cmd = Command::new(DEMO);
    cmd.arg(app).arg("test").args(args);
    finish(cmd, env)
}

fn assert_passes(run: &Run) {
    assert_eq!(run.code, 0, "{} {}", run.json, run.stderr);
    assert_eq!(run.json["result"], "pass");
}

fn assert_fails_with(run: &Run, signal: &str) {
    assert_eq!(run.code, 1, "{} {}", run.json, run.stderr);
    assert_eq!(run.json["result"], "fail");
    assert_eq!(run.signal(), signal);
}

#[test]
fn bad_arguments_are_a_usage_error() {
    let usage = |args: &[&str]| Command::new(DEMO).args(args).output().unwrap().status.code();
    assert_eq!(usage(&[]), Some(2));
    assert_eq!(usage(&["no_such_app", "test"]), Some(2));
    assert_eq!(usage(&["timeout", "frobnicate"]), Some(2));
    assert_eq!(
        usage(&["locale_parse", "test", "--locale"]),
        Some(2),
        "a flag with no value"
    );
}

#[test]
fn the_json_line_has_the_documented_shape() {
    let _g = one_at_a_time();
    let run = demo("timeout", &[], &[LATENCY]);
    for key in ["result", "signal", "duration_ms", "detail"] {
        assert!(run.json.get(key).is_some(), "missing {key}: {}", run.json);
    }
    assert!(run.json["duration_ms"].is_u64());
    assert!(!run.detail().is_empty());
}

#[test]
fn timeout_fails_under_latency() {
    let _g = one_at_a_time();
    let baseline = demo("timeout", &[], &[]);
    assert_passes(&baseline);
    assert_eq!(baseline.stderr, "");
    assert_fails_with(&demo("timeout", &[], &[LATENCY]), "TimeoutException");
    assert_passes(&demo("timeout", &["--fixed"], &[LATENCY]));
}

#[test]
fn pool_retry_fails_only_on_the_combination() {
    let _g = one_at_a_time();
    assert_passes(&demo("pool_retry", &[], &[]));
    // Loss is random, so the combination is judged over three seeded runs.
    let mut failures = 0;
    for seed in ["1", "2", "3"] {
        let run = demo("pool_retry", &[], &[LATENCY, LOSS, ("MORPH_SEED", seed)]);
        assert!(
            run.code == 0 || run.code == 1,
            "seed {seed}: {} {}",
            run.json,
            run.stderr
        );
        if run.code == 1 {
            assert_eq!(run.signal(), "DeadlineExceeded");
            failures += 1;
        }
    }
    assert!(
        failures >= 2,
        "latency with loss failed only {failures} of 3 runs"
    );
    let mut passes = 0;
    for seed in ["4", "5", "6"] {
        let run = demo("pool_retry", &["--fixed"], &[LATENCY, LOSS, ("MORPH_SEED", seed)]);
        passes += usize::from(run.code == 0);
    }
    assert!(passes >= 2, "the fixed variant passed only {passes} of 3 runs");
}

#[test]
fn race_appears_when_threads_are_preempted() {
    let _g = one_at_a_time();
    let knob = ("MORPH_C_YIELD_EVERY", "1");
    assert_passes(&demo("race", &[], &[]));
    assert_fails_with(&demo("race", &[], &[knob]), "RaceDetected");
    let fixed = demo("race", &["--fixed"], &[knob]);
    assert_passes(&fixed);
    assert_eq!(fixed.json["rate"], 0.0);
}

#[test]
fn locale_parse_misreads_the_decimal_point() {
    let _g = one_at_a_time();
    // The Windows C runtime ignores LC_ALL and starts in the user's regional
    // format, so the period-decimal baseline is requested by name there.
    let baseline: &[&str] = if cfg!(windows) {
        &["--locale", "en_US"]
    } else {
        &[]
    };
    assert_passes(&demo("locale_parse", baseline, &[]));

    let unknown = demo("locale_parse", &["--locale", "zz_ZZ"], &[]);
    assert_eq!(unknown.code, 2, "{}", unknown.json);
    assert_eq!(unknown.signal(), "LocaleUnavailable");

    let german = demo("locale_parse", &["--locale", "de_DE.UTF-8"], &[]);
    if german.code == 2 {
        eprintln!("skipped: de_DE.UTF-8 is not installed on this host");
        return;
    }
    assert_fails_with(&german, "LocaleParseMismatch");
    assert!(
        german.detail().contains("15.0"),
        "silent 10x corruption: {}",
        german.detail()
    );
    assert_passes(&demo(
        "locale_parse",
        &["--locale", "de_DE.UTF-8", "--fixed"],
        &[],
    ));
}

#[test]
fn tz_dst_skips_a_day_across_the_transition() {
    let _g = one_at_a_time();
    assert_passes(&demo("tz_dst", &[], &[("TZ", "UTC")]));
    assert_passes(&demo("tz_dst", &[], &[("TZ", "Asia/Kolkata")]));
    let target = ("TZ", "America/Sao_Paulo");
    let drift = demo("tz_dst", &[], &[target]);
    assert_fails_with(&drift, "ScheduleDrift");
    assert!(drift.detail().contains("2018-11-05"), "{}", drift.detail());
    assert_fails_with(
        &demo("tz_dst", &["--tz", "America/Sao_Paulo"], &[]),
        "ScheduleDrift",
    );
    assert_passes(&demo("tz_dst", &["--fixed"], &[target]));
    let unknown = demo("tz_dst", &[], &[("TZ", "Nowhere/Bogus")]);
    assert_eq!(unknown.code, 2, "{}", unknown.json);
    assert_eq!(unknown.signal(), "TimezoneUnavailable");
}

#[test]
fn fd_limit_passes_with_room_to_spare() {
    let _g = one_at_a_time();
    assert_passes(&demo("fd_limit", &[], &[]));
}

/// `RLIMIT_NOFILE` lowered in the child before exec, as Morph applies it.
#[cfg(unix)]
fn fd_limited(limit: &str, args: &[&str]) -> Run {
    let mut cmd = Command::new("sh");
    cmd.args([
        "-c",
        r#"ulimit -n "$1" && shift && exec "$@""#,
        "sh",
        limit,
        DEMO,
        "fd_limit",
        "test",
    ])
    .args(args);
    finish(cmd, &[])
}

#[cfg(unix)]
#[test]
fn fd_limit_leaks_descriptors_under_a_low_limit() {
    let _g = one_at_a_time();
    assert_passes(&fd_limited("256", &[]));
    assert_fails_with(&fd_limited("64", &[]), "EMFILE");
    assert_passes(&fd_limited("64", &["--fixed"]));
    let starved = fd_limited("8", &[]);
    assert_eq!(starved.code, 2, "{}", starved.json);
    assert_eq!(starved.signal(), "LimitTooLowToRun");
}

/// The flagship, end to end through the real `morph` binary: latency alone
/// passes, loss alone passes, together they fail.
///
/// Statistical and about 90 seconds long, so it runs on request:
/// `cargo test --workspace -- --ignored flagship`. It needs the `morph`
/// binary beside `morph-demo`, which a workspace build puts there.
#[test]
#[ignore = "statistical and slow; run with -- --ignored"]
fn flagship_experiment_blames_the_combination() {
    let _g = one_at_a_time();
    let morph = std::path::Path::new(DEMO).with_file_name(if cfg!(windows) { "morph.exe" } else { "morph" });
    assert!(
        morph.is_file(),
        "build the workspace first: {} is missing",
        morph.display()
    );
    let home = std::env::temp_dir().join(format!("morph-corpus-flagship-{}", std::process::id()));
    let quote = if cfg!(windows) { '"' } else { '\'' };
    let command = format!("{quote}{DEMO}{quote} pool_retry test");
    let mut cmd = Command::new(morph);
    cmd.args(["experiment", "-c", &command, "--max-rounds", "14", "--json"])
        .env("MORPH_HOME", &home)
        .env("MORPH_NO_SUDO", "1");
    let run = finish(cmd, &[]);
    let _ = std::fs::remove_dir_all(&home);
    assert_eq!(
        run.json["classification"], "environment_caused",
        "{} {}",
        run.json, run.stderr
    );
    assert_eq!(run.json["strongest_condition"], "full_treatment");
}
