//! The morph binary: output contracts and exit codes.
#![cfg(unix)]

use std::path::Path;
use std::process::{Command, Output};

fn morph(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_morph"))
        .args(args)
        .current_dir(dir)
        .env("MORPH_HOME", dir.join("home"))
        .env("MORPH_NO_SUDO", "1")
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

fn json(o: &Output) -> serde_json::Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is not one JSON document ({e}): {}",
            String::from_utf8_lossy(&o.stdout)
        )
    })
}

const BOTH: &str = r#"sh -c 'test -z "$MORPH_NET_LATENCY_MS" || test -z "$MORPH_NET_PACKET_LOSS_PCT" || awk -v l="$MORPH_NET_LATENCY_MS" -v p="$MORPH_NET_PACKET_LOSS_PCT" "BEGIN{exit (l>0 && p>0)}"'"#;

#[test]
fn version_and_help() {
    let d = tempfile::tempdir().unwrap();
    let v = json(&morph(d.path(), &["version", "--json"]));
    assert_eq!(v["morph"], env!("CARGO_PKG_VERSION"));
    let help = morph(d.path(), &["--help"]);
    assert!(String::from_utf8_lossy(&help.stdout).contains("Exit codes: 0 success"));
}

#[test]
fn run_exit_codes() {
    let d = tempfile::tempdir().unwrap();
    let ok = morph(d.path(), &["run", "-c", "true", "--json"]);
    assert_eq!(ok.status.code(), Some(0));
    assert_eq!(json(&ok)["passed"], true);
    let app = morph(d.path(), &["run", "-c", "sh -c 'exit 7'", "--json"]);
    assert_eq!(app.status.code(), Some(7), "the application's own code");
    let setup = morph(d.path(), &["run", "-c", "no-such-binary-morph", "--json"]);
    assert_eq!(setup.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&setup.stderr).contains("setup error"));
    let slow = morph(d.path(), &["run", "-c", "sleep 5", "--timeout", "0.3", "--json"]);
    assert_eq!(slow.status.code(), Some(124));
    let usage = morph(d.path(), &["run", "--json"]);
    assert_eq!(usage.status.code(), Some(2));
    assert_eq!(json(&usage)["error"], "usage");
}

#[test]
fn run_with_inline_conditions() {
    let d = tempfile::tempdir().unwrap();
    let o = morph(
        d.path(),
        &[
            "run",
            "--latency",
            "80",
            "--loss",
            "2",
            "--cpu-quota",
            "50",
            "-c",
            "sh -c 'echo $MORPH_NET_LATENCY_MS $MORPH_CPU_QUOTA_PERCENT'",
            "--json",
        ],
    );
    assert_eq!(json(&o)["stdout"], "80.0 50.0\n");
}

#[test]
fn experiment_threshold_and_minimize() {
    let d = tempfile::tempdir().unwrap();
    let e = morph(d.path(), &["experiment", "-c", BOTH, "--json"]);
    assert_eq!(e.status.code(), Some(1), "an effect was found");
    let v = json(&e);
    assert_eq!(v["classification"], "environment_caused");
    assert!(v["experiment_id"].as_str().unwrap().starts_with("exp-"));
    let never = morph(
        d.path(),
        &[
            "threshold",
            "-c",
            "true",
            "--parameter",
            "network.latency_ms",
            "--max-trials",
            "8",
            "--json",
        ],
    );
    assert_eq!(never.status.code(), Some(3), "no boundary in range");
    assert_eq!(json(&never)["outcome"], "never_fails");
    let m = morph(d.path(), &["minimize", "-c", BOTH, "-n", "1", "--json"]);
    assert_eq!(m.status.code(), Some(0));
    assert_eq!(
        json(&m)["minimal"],
        serde_json::json!(["network.latency_ms", "network.packet_loss_percent"])
    );
}

#[test]
fn regressions_round_trip() {
    let d = tempfile::tempdir().unwrap();
    assert!(morph(d.path(), &["capture", "-o", "host.json"]).status.success());
    assert!(
        morph(d.path(), &["save", "--id", "r1", "-p", "host.json", "-c", "true"])
            .status
            .success()
    );
    let dup = morph(d.path(), &["save", "--id", "r1", "-p", "host.json", "-c", "true"]);
    assert_eq!(dup.status.code(), Some(2));
    let r = morph(d.path(), &["replay", "r1", "--json"]);
    assert_eq!(r.status.code(), Some(0));
    assert_eq!(json(&r)["matches_expected"], true);
    assert!(morph(
        d.path(),
        &["save", "--id", "r2", "-p", "host.json", "-c", "false", "--force"]
    )
    .status
    .success());
    assert_eq!(
        morph(d.path(), &["replay", "r2"]).status.code(),
        Some(1),
        "a violation"
    );
    assert!(morph(d.path(), &["export", "r1", "-o", "check.sh"])
        .status
        .success());
    assert!(std::fs::read_to_string(d.path().join("check.sh"))
        .unwrap()
        .contains("morph replay"));
    // A regression replays from anywhere inside its project.
    std::fs::create_dir_all(d.path().join("src/deep")).unwrap();
    let nested = morph(&d.path().join("src/deep"), &["replay", "r1", "--json"]);
    assert_eq!(
        nested.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&nested.stderr)
    );
    // The exported test finds its bundle from its own location, so it passes
    // from any working directory.
    let elsewhere = tempfile::tempdir().unwrap();
    let bin_dir = Path::new(env!("CARGO_BIN_EXE_morph")).parent().unwrap();
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let exported = Command::new("sh")
        .arg(d.path().join("check.sh"))
        .current_dir(elsewhere.path())
        .env("PATH", path)
        .env("MORPH_HOME", d.path().join("home"))
        .output()
        .unwrap();
    assert!(
        exported.status.success(),
        "{}",
        String::from_utf8_lossy(&exported.stderr)
    );
    assert_eq!(
        morph(d.path(), &["replay", "missing", "--json"]).status.code(),
        Some(2)
    );
}

#[test]
fn projects_connect_local() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("app")).unwrap();
    std::fs::write(d.path().join("app/main.py"), "print(1)").unwrap();
    let c = morph(d.path(), &["connect", "app", "--no-install", "--json"]);
    assert!(c.status.success(), "{}", String::from_utf8_lossy(&c.stderr));
    let p = json(&c);
    assert_eq!(p["command"], "python3 main.py");
    let list = json(&morph(d.path(), &["projects", "--json"]));
    assert_eq!(list.as_array().unwrap().len(), 1);
    // The human-readable path prints a table; it used to panic after connecting.
    let plain = morph(d.path(), &["connect", "app", "--no-install"]);
    assert!(
        plain.status.success(),
        "{}",
        String::from_utf8_lossy(&plain.stderr)
    );
    assert!(String::from_utf8_lossy(&plain.stdout).contains("Connected: app"));
    let id = p["id"].as_str().unwrap();
    assert!(morph(d.path(), &["projects", "--rm", id]).status.success());
}

#[test]
fn serve_answers_health() {
    let d = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_morph"))
        .args(["serve", "--port", &port.to_string()])
        .current_dir(d.path())
        .env("MORPH_HOME", d.path().join("home"))
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut body = String::new();
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if let Ok(o) = Command::new("curl")
            .args(["-s", &format!("http://127.0.0.1:{port}/api/v1/health")])
            .output()
        {
            body = String::from_utf8_lossy(&o.stdout).into_owned();
            if body.contains("ok") {
                break;
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(body.contains("\"status\":\"ok\""), "{body}");
}
