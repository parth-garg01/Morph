//! A tiny HTTP/1.0 server and client: one request per connection, as the
//! Python fixtures' `http.server` did.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A server that answers every GET with `ok` after `delay`.
pub struct SlowServer {
    pub port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SlowServer {
    pub fn start(delay: Duration) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((conn, _)) => {
                        std::thread::spawn(move || serve(conn, delay));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(2)),
                }
            }
        });
        Ok(Self {
            port,
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for SlowServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn serve(mut conn: TcpStream, delay: Duration) {
    let _ = conn.set_nonblocking(false);
    let _ = conn.set_read_timeout(Some(Duration::from_secs(10)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match conn.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    // Precise sleep: the fixtures' margins are tens of milliseconds.
    let until = Instant::now() + delay;
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        std::thread::sleep(left.min(Duration::from_millis(2)));
    }
    // A client that already gave up is the expected path: ignore errors.
    let _ = conn.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nok");
    let _ = conn.shutdown(Shutdown::Write);
}

#[derive(Debug)]
pub enum GetError {
    Timeout,
    Other(String),
}

/// `GET /` on `127.0.0.1:port`, with `timeout` for connecting and for each read.
pub fn get(port: u16, timeout: Duration) -> Result<(), GetError> {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut conn = TcpStream::connect_timeout(&addr, timeout).map_err(classify)?;
    conn.set_nodelay(true).ok();
    conn.set_read_timeout(Some(timeout)).ok();
    conn.set_write_timeout(Some(timeout)).ok();
    conn.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .map_err(classify)?;
    let mut body = Vec::new();
    let mut chunk = [0u8; 256];
    loop {
        match conn.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(e) => return Err(classify(e)),
        }
    }
    let text = String::from_utf8_lossy(&body);
    if text.starts_with("HTTP/1.0 200") && text.ends_with("ok") {
        Ok(())
    } else if text.is_empty() {
        Err(GetError::Other(
            "server closed the connection without a response".into(),
        ))
    } else {
        Err(GetError::Other(format!(
            "unexpected response: {}",
            text.lines().next().unwrap_or("")
        )))
    }
}

fn classify(e: std::io::Error) -> GetError {
    match e.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => GetError::Timeout,
        _ => GetError::Other(e.to_string()),
    }
}
