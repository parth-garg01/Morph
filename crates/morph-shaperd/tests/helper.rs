//! The helper binary end to end, in --dry-run mode (no root needed).
//! The helper refuses to start on Windows (no native shaping there), so these
//! tests are Unix-only.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use morph_shape_proto::{decode, encode, NetworkSpec, Request, ResourceSpec, Response, PROTOCOL_VERSION};

struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Client {
    fn start(dir: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_morph-shaperd"))
            .args(["--stdio", "--dry-run", "--state-dir"])
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut c = Self { child, stdin, stdout };
        assert!(matches!(
            c.ask(Request::Hello {
                version: PROTOCOL_VERSION
            }),
            Response::Hello { .. }
        ));
        c
    }

    fn ask(&mut self, r: Request) -> Response {
        let s = self.stdin.as_mut().unwrap();
        s.write_all(encode(&r).as_bytes()).unwrap();
        s.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        decode(&line).unwrap()
    }

    /// Close stdin, as a finished or killed `morph` does, and wait.
    fn hang_up(mut self) {
        drop(self.stdin.take());
        self.child.wait().unwrap();
    }
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("morph-shaperd-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn net(latency: f64) -> NetworkSpec {
    NetworkSpec {
        latency_ms: latency,
        packet_loss_percent: 5.0,
        bandwidth_mbps: None,
        jitter_ms: None,
    }
}

fn journal_entries(d: &Path) -> usize {
    std::fs::read_to_string(d.join("shaperd.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .map(|v| v["entries"].as_array().map_or(0, |a| a.len()))
        .unwrap_or(0)
}

#[test]
fn apply_attach_and_revert_on_hang_up() {
    let d = dir("lifecycle");
    let mut c = Client::start(&d);
    let r = c.ask(Request::ApplyNetwork {
        run_id: "run-a".into(),
        network: net(120.0),
    });
    assert!(
        matches!(&r, Response::Applied { detail, .. } if detail == "delay 60ms"),
        "{r:?}"
    );
    assert!(matches!(
        c.ask(Request::Attach {
            run_id: "run-a".into(),
            pid: 1234
        }),
        Response::Error { .. }
    ));
    let r = c.ask(Request::ApplyResources {
        run_id: "run-a".into(),
        resources: ResourceSpec {
            cpu_quota_percent: Some(50.0),
            memory_mb: Some(256),
        },
    });
    assert!(matches!(r, Response::Applied { .. }), "{r:?}");
    assert_eq!(
        c.ask(Request::Attach {
            run_id: "run-a".into(),
            pid: 1234
        }),
        Response::Done
    );
    assert_eq!(journal_entries(&d), 2);
    c.hang_up();
    assert_eq!(journal_entries(&d), 0, "hang-up must revert everything");
    let log = std::fs::read_to_string(d.join("dry-run.log")).unwrap();
    assert_eq!(log.matches("revert").count(), 2, "{log}");
}

#[test]
fn rejects_bad_input() {
    let d = dir("input");
    let mut c = Client::start(&d);
    assert!(matches!(
        c.ask(Request::ApplyNetwork {
            run_id: "../x".into(),
            network: net(1.0)
        }),
        Response::Error { .. }
    ));
    assert!(matches!(
        c.ask(Request::ApplyNetwork {
            run_id: "r".into(),
            network: net(-1.0)
        }),
        Response::Error { .. }
    ));
    assert!(matches!(
        c.ask(Request::ApplyNetwork {
            run_id: "r".into(),
            network: net(f64::NAN)
        }),
        Response::Error { .. }
    ));
    assert!(matches!(
        c.ask(Request::ApplyResources {
            run_id: "r".into(),
            resources: ResourceSpec {
                cpu_quota_percent: None,
                memory_mb: Some(1)
            }
        }),
        Response::Error { .. }
    ));
    c.hang_up();
    assert_eq!(journal_entries(&d), 0);
}

#[test]
fn one_network_at_a_time_across_helpers() {
    let d = dir("busy");
    let mut a = Client::start(&d);
    let mut b = Client::start(&d);
    assert!(matches!(
        a.ask(Request::ApplyNetwork {
            run_id: "run-a".into(),
            network: net(50.0)
        }),
        Response::Applied { .. }
    ));
    assert!(matches!(
        b.ask(Request::ApplyNetwork {
            run_id: "run-b".into(),
            network: net(50.0)
        }),
        Response::Busy { .. }
    ));
    a.hang_up();
    assert!(matches!(
        b.ask(Request::ApplyNetwork {
            run_id: "run-b".into(),
            network: net(50.0)
        }),
        Response::Applied { .. }
    ));
    b.hang_up();
    assert_eq!(journal_entries(&d), 0);
}

#[test]
fn a_killed_helper_is_cleaned_up_by_the_next_one() {
    let d = dir("crash");
    let mut a = Client::start(&d);
    assert!(matches!(
        a.ask(Request::ApplyNetwork {
            run_id: "run-a".into(),
            network: net(50.0)
        }),
        Response::Applied { .. }
    ));
    // SIGKILL: no Drop, no revert. The journal still holds the change.
    a.child.kill().unwrap();
    a.child.wait().unwrap();
    assert_eq!(journal_entries(&d), 1);
    // The next helper reverts it on start.
    let b = Client::start(&d);
    assert_eq!(journal_entries(&d), 0);
    b.hang_up();
    let log = std::fs::read_to_string(d.join("dry-run.log")).unwrap();
    assert!(log.contains("revert TcRoot"), "{log}");
}
