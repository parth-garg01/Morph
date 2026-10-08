//! Failure E: a descriptor leak that only a low `ulimit -n` exposes.
//!
//! The client opens a new keep-alive connection for every request and keeps
//! them all (the leak). 48 requests need about 100 descriptors with the
//! server's side; under a 64 limit `accept` or `connect` hits EMFILE. The fix
//! reuses the idle connection. A limit too low to even start is an invalid
//! trial.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::common::{elapsed_ms, env_f64, env_u64, Args, Outcome};

fn soft_limit() -> Option<u64> {
    #[cfg(unix)]
    {
        rlimit::Resource::NOFILE.get().ok().map(|(soft, _)| soft)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Descriptors open in this process; `None` when even listing them fails,
/// which is itself the symptom.
fn fd_count() -> Option<usize> {
    ["/dev/fd", "/proc/self/fd"]
        .iter()
        .find_map(|p| std::fs::read_dir(p).ok().map(|d| d.count()))
}

fn is_exhausted(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(code) if code == libc::EMFILE || code == libc::ENFILE)
}

/// A keep-alive line server: one `ok` per request line until the client closes.
fn start_server(stop: Arc<AtomicBool>) -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((conn, _)) => {
                    std::thread::spawn(move || {
                        let _ = conn.set_nonblocking(false);
                        let Ok(write) = conn.try_clone() else { return };
                        let mut write = write;
                        for line in BufReader::new(conn).lines() {
                            if line.is_err() || write.write_all(b"ok\n").is_err() {
                                return;
                            }
                        }
                    });
                }
                // EMFILE on accept: the server cannot take the connection; the
                // client then times out waiting for a reply.
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    });
    Ok(port)
}

fn request(conn: &mut TcpStream) -> std::io::Result<()> {
    conn.write_all(b"GET /item\n")?;
    let mut buf = Vec::new();
    let mut b = [0u8; 64];
    while !buf.ends_with(b"\n") {
        let n = conn.read(&mut b)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "server closed the connection",
            ));
        }
        buf.extend_from_slice(&b[..n]);
    }
    Ok(())
}

fn exhausted_detail(i: usize, n: u64, what: &str) -> String {
    let fds = fd_count().map(|c| c.to_string()).unwrap_or_else(|| "?".into());
    let limit = soft_limit()
        .map(|l| l.to_string())
        .unwrap_or_else(|| "None".into());
    format!(
        "request {}/{n}: {what} ({fds} descriptors open, soft limit {limit})",
        i + 1
    )
}

pub fn main(args: &Args) -> i32 {
    let n = env_u64("MORPH_E_REQUESTS", 48);
    let timeout = Duration::from_secs_f64(env_f64("MORPH_E_TIMEOUT_S", 2.0));
    let min_fds = env_u64("MORPH_E_MIN_FDS", 16);
    let t0 = Instant::now();
    let finish = |o: Outcome| {
        o.finish(args, |o| {
            format!(
                "[fd_limit] {} in {}ms{}\n  {}",
                o.label(),
                o.duration_ms,
                if args.fixed {
                    "  (--fixed: pool reuses its idle connection)"
                } else {
                    ""
                },
                o.detail
            )
        })
    };
    if let Some(limit) = soft_limit().filter(|l| *l < min_fds) {
        return finish(Outcome::new(
            "error",
            Some("LimitTooLowToRun"),
            0,
            format!("soft RLIMIT_NOFILE is {limit}, below the {min_fds} this app needs just to start; the environment cannot run it at all"),
        ));
    }
    let stop = Arc::new(AtomicBool::new(false));
    let port = match start_server(stop.clone()) {
        Ok(p) => p,
        Err(e) => {
            return finish(Outcome::new(
                "error",
                Some("ServerStartFailed"),
                0,
                format!("could not start the local server: {e}"),
            ));
        }
    };
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut pool: Vec<TcpStream> = Vec::new();
    let mut result: (Option<&'static str>, String) = (None, String::new());
    for i in 0..n as usize {
        let reuse = args.fixed && !pool.is_empty();
        if !reuse {
            match TcpStream::connect_timeout(&addr, timeout) {
                Ok(c) => {
                    let _ = c.set_read_timeout(Some(timeout));
                    pool.push(c);
                }
                Err(e) if is_exhausted(&e) => {
                    result = (Some("EMFILE"), exhausted_detail(i, n, &e.to_string()));
                    break;
                }
                Err(e) => {
                    result = (Some("error"), format!("request {}: {e}", i + 1));
                    break;
                }
            }
        }
        let conn = pool.last_mut().expect("a connection");
        if let Err(e) = request(conn) {
            let near_limit = match (fd_count(), soft_limit()) {
                (None, Some(_)) => true,
                (Some(f), Some(l)) => f as u64 + 2 >= l,
                _ => false,
            };
            result = if near_limit {
                (
                    Some("EMFILE"),
                    exhausted_detail(i, n, &format!("server could not accept; {e}")),
                )
            } else {
                (Some("error"), format!("request {}: {e}", i + 1))
            };
            break;
        }
    }
    let pooled = pool.len();
    drop(pool);
    stop.store(true, Ordering::Relaxed);
    let ms = elapsed_ms(t0);
    finish(match result {
        (None, _) => Outcome::new(
            "pass",
            None,
            ms,
            format!("{n}/{n} requests, {pooled} pooled connections"),
        ),
        (Some("EMFILE"), d) => Outcome::new("fail", Some("EMFILE"), ms, d),
        (Some(sig), d) => Outcome::new("error", Some(sig), ms, d),
    })
}
