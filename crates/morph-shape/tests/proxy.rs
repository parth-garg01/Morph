//! The proxy against a local echo server.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use morph_shape::proxy::{Proxy, ProxyConfig};

fn echo_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut conn = conn;
                let mut buf = [0u8; 65536];
                loop {
                    match conn.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if conn.write_all(&buf[..n]).is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
    });
    port
}

fn proxy(upstream: u16, latency: f64, loss: f64, seed: u64) -> Proxy {
    Proxy::start(ProxyConfig {
        latency_ms: latency,
        packet_loss_percent: loss,
        seed: Some(seed),
        ..ProxyConfig::new(upstream)
    })
    .unwrap()
}

#[test]
fn ping_takes_one_round_trip() {
    let p = proxy(echo_server(), 50.0, 0.0, 1);
    let mut s = TcpStream::connect(("127.0.0.1", p.port())).unwrap();
    s.set_nodelay(true).unwrap();
    let start = Instant::now();
    s.write_all(b"ping").unwrap();
    let mut got = [0u8; 4];
    s.read_exact(&mut got).unwrap();
    let rtt = start.elapsed();
    assert_eq!(&got, b"ping");
    assert!(
        rtt >= Duration::from_millis(45) && rtt < Duration::from_millis(400),
        "rtt {rtt:?}"
    );
}

#[test]
fn latency_does_not_cap_throughput_and_bytes_survive_loss() {
    let p = proxy(echo_server(), 50.0, 5.0, 7);
    let mut s = TcpStream::connect(("127.0.0.1", p.port())).unwrap();
    let payload: Vec<u8> = (0..1024 * 1024).map(|i| (i * 31 % 251) as u8).collect();
    let mut reader = s.try_clone().unwrap();
    let expected = payload.len();
    let start = Instant::now();
    let rx = std::thread::spawn(move || {
        let mut got = vec![0u8; expected];
        reader.read_exact(&mut got).unwrap();
        got
    });
    s.write_all(&payload).unwrap();
    let got = rx.join().unwrap();
    assert_eq!(got, payload, "bytes were corrupted in transit");
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "took {:?}",
        start.elapsed()
    );
    assert!(p.stats().losses.load(Ordering::Relaxed) > 0);
}

#[test]
fn total_loss_resets_the_connection() {
    let p = Proxy::start(ProxyConfig {
        latency_ms: 10.0,
        packet_loss_percent: 100.0,
        max_retransmits: 3,
        seed: Some(3),
        ..ProxyConfig::new(echo_server())
    })
    .unwrap();
    let mut s = TcpStream::connect(("127.0.0.1", p.port())).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let start = Instant::now();
    s.write_all(b"hello").unwrap();
    let mut buf = [0u8; 8];
    let r = s.read(&mut buf);
    // 200 + 400 + 800 ms of stalls, then a reset (or EOF), never data.
    assert!(matches!(r, Err(_) | Ok(0)), "{r:?}");
    assert!(
        start.elapsed() >= Duration::from_millis(1300),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(p.stats().resets.load(Ordering::Relaxed), 1);
}

#[test]
fn the_seed_reproduces_the_loss_pattern() {
    let upstream = echo_server();
    let losses = |seed| {
        let p = proxy(upstream, 1.0, 30.0, seed);
        let mut s = TcpStream::connect(("127.0.0.1", p.port())).unwrap();
        s.set_nodelay(true).unwrap();
        for _ in 0..20 {
            s.write_all(b"x").unwrap();
            let mut b = [0u8; 1];
            s.read_exact(&mut b).unwrap();
        }
        let n = p.stats().losses.load(Ordering::Relaxed);
        p.stop();
        n
    };
    assert_eq!(losses(42), losses(42));
}

#[test]
fn bandwidth_caps_throughput() {
    let p = Proxy::start(ProxyConfig {
        bandwidth_kbps: Some(800.0),
        ..ProxyConfig::new(echo_server())
    })
    .unwrap();
    let mut s = TcpStream::connect(("127.0.0.1", p.port())).unwrap();
    let payload = vec![7u8; 50_000];
    let start = Instant::now();
    s.write_all(&payload).unwrap();
    let mut got = vec![0u8; payload.len()];
    s.read_exact(&mut got).unwrap();
    // 50 kB at 100 kB/s each way: at least ~0.5 s.
    assert!(
        start.elapsed() >= Duration::from_millis(450),
        "{:?}",
        start.elapsed()
    );
}
