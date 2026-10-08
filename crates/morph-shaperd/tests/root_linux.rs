//! The real Linux backend: tc netem on lo and per-run cgroups, through
//! `sudo -n morph-shaperd --stdio`. Runs only with MORPH_ROOT_TESTS=1 (the
//! CI root job); everywhere else it returns early.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use morph_shape_proto::{decode, encode, NetworkSpec, Request, ResourceSpec, Response, PROTOCOL_VERSION};

fn enabled() -> bool {
    std::env::var("MORPH_ROOT_TESTS").is_ok_and(|v| v == "1")
}

struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

const STATE: &str = "/tmp/morph-root-tests";

impl Client {
    fn start() -> Self {
        let mut child = Command::new("sudo")
            .args([
                "-n",
                env!("CARGO_BIN_EXE_morph-shaperd"),
                "--stdio",
                "--state-dir",
                STATE,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("sudo");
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

    fn hang_up(mut self) {
        drop(self.stdin.take());
        self.child.wait().unwrap();
    }
}

fn qdisc() -> String {
    String::from_utf8_lossy(
        &Command::new("tc")
            .args(["qdisc", "show", "dev", "lo"])
            .output()
            .unwrap()
            .stdout,
    )
    .into_owned()
}

fn echo_rtt() -> Duration {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut c, _) = listener.accept().unwrap();
        let mut b = [0u8; 4];
        c.read_exact(&mut b).unwrap();
        c.write_all(&b).unwrap();
    });
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_nodelay(true).unwrap();
    let start = Instant::now();
    s.write_all(b"ping").unwrap();
    let mut b = [0u8; 4];
    s.read_exact(&mut b).unwrap();
    start.elapsed()
}

#[test]
fn netem_on_lo_gives_the_requested_round_trip_and_is_removed() {
    if !enabled() {
        return;
    }
    let mut c = Client::start();
    let r = c.ask(Request::ApplyNetwork {
        run_id: "run-net".into(),
        network: NetworkSpec {
            latency_ms: 100.0,
            packet_loss_percent: 0.0,
            bandwidth_mbps: None,
            jitter_ms: None,
        },
    });
    assert!(matches!(r, Response::Applied { .. }), "{r:?}");
    let q = qdisc();
    assert!(q.contains("netem") && q.contains("delay 50"), "{q}");
    let rtt = echo_rtt();
    assert!(
        rtt >= Duration::from_millis(95) && rtt < Duration::from_millis(400),
        "rtt {rtt:?}"
    );
    c.hang_up();
    assert!(!qdisc().contains("netem"), "qdisc left behind: {}", qdisc());
}

#[test]
fn a_cgroup_limits_the_attached_process_and_is_removed() {
    if !enabled() {
        return;
    }
    let mut c = Client::start();
    let r = c.ask(Request::ApplyResources {
        run_id: "run-cg".into(),
        resources: ResourceSpec {
            cpu_quota_percent: Some(20.0),
            memory_mb: Some(64),
        },
    });
    assert!(matches!(r, Response::Applied { .. }), "{r:?}");
    let dir = "/sys/fs/cgroup/morph/run-cg";
    assert_eq!(
        std::fs::read_to_string(format!("{dir}/cpu.max")).unwrap().trim(),
        "20000 100000"
    );
    assert_eq!(
        std::fs::read_to_string(format!("{dir}/memory.max"))
            .unwrap()
            .trim(),
        (64 * 1024 * 1024).to_string()
    );
    let mut sleeper = Command::new("sleep").arg("30").spawn().unwrap();
    assert_eq!(
        c.ask(Request::Attach {
            run_id: "run-cg".into(),
            pid: sleeper.id()
        }),
        Response::Done
    );
    let cg = std::fs::read_to_string(format!("/proc/{}/cgroup", sleeper.id())).unwrap();
    assert!(cg.contains("/morph/run-cg"), "{cg}");
    c.hang_up();
    // cgroup.kill ended the process and the directory is gone.
    let status = sleeper.wait().unwrap();
    assert!(!status.success());
    assert!(!std::path::Path::new(dir).exists());
}

#[test]
fn a_killed_helper_leaves_nothing_after_the_next_start() {
    if !enabled() {
        return;
    }
    let mut c = Client::start();
    let r = c.ask(Request::ApplyNetwork {
        run_id: "run-crash".into(),
        network: NetworkSpec {
            latency_ms: 40.0,
            packet_loss_percent: 1.0,
            bandwidth_mbps: None,
            jitter_ms: None,
        },
    });
    assert!(matches!(r, Response::Applied { .. }), "{r:?}");
    // Kill the root helper itself (not sudo) so nothing gets to clean up.
    let out = Command::new("sudo")
        .args(["-n", "pkill", "-9", "-f", "morph-shaperd --stdio"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let _ = c.child.wait();
    assert!(qdisc().contains("netem"), "the crash should leave the qdisc");
    let next = Client::start();
    assert!(
        !qdisc().contains("netem"),
        "the next helper must revert it: {}",
        qdisc()
    );
    next.hang_up();
}
