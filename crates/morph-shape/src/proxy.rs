//! A user-space TCP proxy that behaves like a slow, lossy network path.
//!
//! The target connects to the proxy's port instead of its upstream, and the
//! proxy relays bytes through a delay line in each direction:
//!
//! - `latency_ms` is the round-trip time. Each direction adds half of it.
//!   Chunks are pipelined, so latency never caps throughput.
//! - Loss never corrupts or drops bytes, because TCP retransmits. A lost chunk
//!   arrives late, after a retransmission stall of `max(200 ms, 3 x RTT)` that
//!   doubles on each consecutive loss. Order is kept, so a stalled chunk
//!   blocks the ones behind it. After `max_retransmits` consecutive losses the
//!   path is dead and the connection is reset, which is how "offline" looks.
//! - `bandwidth_kbps` is a token bucket per direction, shared by every
//!   connection (one link).
//! - The seed (or `MORPH_SEED`) makes the loss pattern reproducible.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use rand_distr::{Distribution, Normal};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Notify};
use tokio::time::Instant;

pub const CHUNK_SIZE: usize = 4096;
/// Linux's minimum RTO, which is what a developer watching a stall sees.
pub const MIN_RTO: Duration = Duration::from_millis(200);
pub const RTO_RTT_MULTIPLIER: f64 = 3.0;
pub const MAX_RTO: Duration = Duration::from_secs(60);
/// Far below Linux's tcp_retries2 on purpose: a test harness must surface
/// "offline" as a reset within seconds.
pub const DEFAULT_MAX_RETRANSMITS: u32 = 6;
/// Bytes queued in one direction before the reader pauses.
pub const HIGH_WATER_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub upstream_host: String,
    pub upstream_port: u16,
    pub listen_host: String,
    /// 0 picks a free port.
    pub listen_port: u16,
    pub latency_ms: f64,
    pub packet_loss_percent: f64,
    pub bandwidth_kbps: Option<f64>,
    pub jitter_ms: f64,
    pub seed: Option<u64>,
    pub max_retransmits: u32,
    pub chunk_size: usize,
}

impl ProxyConfig {
    pub fn new(upstream_port: u16) -> Self {
        Self {
            upstream_host: "127.0.0.1".into(),
            upstream_port,
            listen_host: "127.0.0.1".into(),
            listen_port: 0,
            latency_ms: 0.0,
            packet_loss_percent: 0.0,
            bandwidth_kbps: None,
            jitter_ms: 0.0,
            seed: None,
            max_retransmits: DEFAULT_MAX_RETRANSMITS,
            chunk_size: CHUNK_SIZE,
        }
    }

    fn one_way(&self) -> Duration {
        Duration::from_secs_f64(self.latency_ms.max(0.0) / 2000.0)
    }

    fn base_rto(&self) -> Duration {
        MIN_RTO.max(Duration::from_secs_f64(
            RTO_RTT_MULTIPLIER * self.latency_ms.max(0.0) / 1000.0,
        ))
    }
}

/// `MORPH_SEED` as a number, if set.
pub fn seed_from_env() -> Option<u64> {
    std::env::var("MORPH_SEED")
        .ok()
        .and_then(|v| v.trim().parse().ok())
}

/// Counters for tests and the fidelity report.
#[derive(Debug, Default)]
pub struct ProxyStats {
    pub chunks: AtomicU64,
    pub losses: AtomicU64,
    pub resets: AtomicU64,
    stall_us: AtomicU64,
}

impl ProxyStats {
    pub fn stall_seconds(&self) -> f64 {
        self.stall_us.load(Ordering::Relaxed) as f64 / 1e6
    }
}

/// Per-direction shared state: the bandwidth token bucket.
struct Link {
    bytes_per_s: Option<f64>,
    next_free_at: Mutex<Option<Instant>>,
}

impl Link {
    fn transmit_done_at(&self, now: Instant, nbytes: usize) -> Instant {
        let Some(rate) = self.bytes_per_s else { return now };
        let mut next = self.next_free_at.lock().expect("link lock");
        let start = next.map_or(now, |n| n.max(now));
        let done = start + Duration::from_secs_f64(nbytes as f64 / rate);
        *next = Some(done);
        done
    }
}

struct Shared {
    cfg: ProxyConfig,
    rng: Mutex<ChaCha8Rng>,
    up: Link,
    down: Link,
    stats: Arc<ProxyStats>,
}

impl Shared {
    /// (retransmission stall for one chunk, path dead). Each attempt is lost
    /// with probability p; a loss costs one RTO and doubles the next.
    fn stall_for_chunk(&self) -> (Duration, bool) {
        let p = self.cfg.packet_loss_percent;
        if p <= 0.0 {
            return (Duration::ZERO, false);
        }
        let mut rng = self.rng.lock().expect("rng lock");
        let mut stall = Duration::ZERO;
        let mut rto = self.cfg.base_rto();
        let mut attempts = 0;
        while rng.gen::<f64>() * 100.0 < p {
            attempts += 1;
            self.stats.losses.fetch_add(1, Ordering::Relaxed);
            stall += rto;
            rto = (rto * 2).min(MAX_RTO);
            if attempts >= self.cfg.max_retransmits {
                return (stall, true);
            }
        }
        (stall, false)
    }

    fn jitter(&self) -> Duration {
        if self.cfg.jitter_ms <= 0.0 {
            return Duration::ZERO;
        }
        let normal = Normal::new(0.0, self.cfg.jitter_ms / 1000.0).expect("positive jitter");
        let mut rng = self.rng.lock().expect("rng lock");
        Duration::from_secs_f64(normal.sample(&mut *rng).abs())
    }
}

enum Item {
    Data(Vec<u8>),
    Eof,
    Dead,
}

#[derive(Debug)]
struct PathDead;

async fn read_some(stream: &TcpStream, buf: &mut [u8]) -> usize {
    loop {
        if stream.readable().await.is_err() {
            return 0;
        }
        match stream.try_read(buf) {
            Ok(n) => return n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(_) => return 0,
        }
    }
}

async fn write_all(stream: &TcpStream, mut data: &[u8]) -> std::io::Result<()> {
    while !data.is_empty() {
        stream.writable().await?;
        match stream.try_write(data) {
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Relay `src` to `dst` through an ordered delay line. The reader never
/// sleeps: each chunk is stamped with a delivery time and queued.
async fn pump(
    src: Arc<TcpStream>,
    dst: Arc<TcpStream>,
    shared: Arc<Shared>,
    upstream_direction: bool,
) -> Result<(), PathDead> {
    let (tx, mut rx) = mpsc::unbounded_channel::<(Instant, Item)>();
    let buffered = Arc::new(AtomicU64::new(0));
    let drained = Arc::new(Notify::new());

    let deliver_buffered = buffered.clone();
    let deliver_drained = drained.clone();
    let deliver = async move {
        while let Some((due, item)) = rx.recv().await {
            tokio::time::sleep_until(due).await;
            match item {
                Item::Dead => return Err(PathDead),
                Item::Eof => {
                    let _ = socket2::SockRef::from(&*dst).shutdown(std::net::Shutdown::Write);
                    return Ok(());
                }
                Item::Data(chunk) => {
                    let n = chunk.len() as u64;
                    if write_all(&dst, &chunk).await.is_err() {
                        return Ok(());
                    }
                    deliver_buffered.fetch_sub(n, Ordering::Relaxed);
                    deliver_drained.notify_one();
                }
            }
        }
        Ok(())
    };

    let read_shared = shared.clone();
    let read = async move {
        let link = if upstream_direction {
            &read_shared.up
        } else {
            &read_shared.down
        };
        let cfg = &read_shared.cfg;
        let mut last_due: Option<Instant> = None;
        let mut buf = vec![0u8; cfg.chunk_size];
        loop {
            while buffered.load(Ordering::Relaxed) as usize >= HIGH_WATER_BYTES {
                drained.notified().await;
            }
            let n = read_some(&src, &mut buf).await;
            let now = Instant::now();
            if n == 0 {
                // Forward the half-close, in order, behind any queued data.
                let due = last_due.map_or(now + cfg.one_way(), |l| l.max(now + cfg.one_way()));
                let _ = tx.send((due, Item::Eof));
                break;
            }
            read_shared.stats.chunks.fetch_add(1, Ordering::Relaxed);
            let (stall, dead) = read_shared.stall_for_chunk();
            read_shared
                .stats
                .stall_us
                .fetch_add(stall.as_micros() as u64, Ordering::Relaxed);
            let sent_at = link.transmit_done_at(now, n);
            let due = sent_at + cfg.one_way() + read_shared.jitter() + stall;
            let due = last_due.map_or(due, |l| due.max(l));
            last_due = Some(due);
            if dead {
                // Stop reading; the reset fires once the stall has elapsed.
                let _ = tx.send((due, Item::Dead));
                break;
            }
            buffered.fetch_add(n as u64, Ordering::Relaxed);
            let _ = tx.send((due, Item::Data(buf[..n].to_vec())));
        }
    };

    let (_, delivered) = tokio::join!(read, deliver);
    delivered
}

/// Close with a reset (`ECONNRESET` at the peer), as a dead path does.
fn reset(stream: &TcpStream) {
    let _ = socket2::SockRef::from(stream).set_linger(Some(Duration::ZERO));
}

async fn handle(client: TcpStream, shared: Arc<Shared>) {
    let target = (shared.cfg.upstream_host.clone(), shared.cfg.upstream_port);
    let Ok(upstream) = TcpStream::connect(target).await else {
        return;
    };
    let _ = client.set_nodelay(true);
    let _ = upstream.set_nodelay(true);
    let (client, upstream) = (Arc::new(client), Arc::new(upstream));
    let up = pump(client.clone(), upstream.clone(), shared.clone(), true);
    let down = pump(upstream.clone(), client.clone(), shared.clone(), false);
    tokio::pin!(up, down);
    // If either direction dies, reset both; if one reaches EOF cleanly, let
    // the other finish (a response after the request's half-close).
    let dead = tokio::select! {
        r = &mut up => r.is_err() || (&mut down).await.is_err(),
        r = &mut down => r.is_err() || (&mut up).await.is_err(),
    };
    if dead {
        shared.stats.resets.fetch_add(1, Ordering::Relaxed);
        reset(&client);
        reset(&upstream);
    }
}

/// A running proxy on its own thread and runtime, usable from sync code.
pub struct Proxy {
    port: u16,
    stats: Arc<ProxyStats>,
    shutdown: Arc<Notify>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Proxy {
    /// Bind and start serving; returns once the port is known, so a bind
    /// failure is reported here.
    pub fn start(cfg: ProxyConfig) -> std::io::Result<Self> {
        let seed = cfg.seed.or_else(seed_from_env);
        let rng = match seed {
            Some(s) => ChaCha8Rng::seed_from_u64(s),
            None => ChaCha8Rng::from_entropy(),
        };
        let bytes_per_s = cfg
            .bandwidth_kbps
            .filter(|b| *b > 0.0)
            .map(|kbps| kbps * 1000.0 / 8.0);
        let stats = Arc::new(ProxyStats::default());
        let listen = format!("{}:{}", cfg.listen_host, cfg.listen_port);
        let shared = Arc::new(Shared {
            cfg,
            rng: Mutex::new(rng),
            up: Link {
                bytes_per_s,
                next_free_at: Mutex::new(None),
            },
            down: Link {
                bytes_per_s,
                next_free_at: Mutex::new(None),
            },
            stats: stats.clone(),
        });
        let shutdown = Arc::new(Notify::new());
        let (port_tx, port_rx) = std::sync::mpsc::channel::<std::io::Result<u16>>();
        let stop = shutdown.clone();
        let thread = std::thread::Builder::new()
            .name("morph-proxy".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = port_tx.send(Err(e));
                        return;
                    }
                };
                rt.block_on(async move {
                    let listener = match TcpListener::bind(&listen).await {
                        Ok(l) => l,
                        Err(e) => {
                            let _ = port_tx.send(Err(e));
                            return;
                        }
                    };
                    let port = listener.local_addr().map(|a: SocketAddr| a.port()).unwrap_or(0);
                    let _ = port_tx.send(Ok(port));
                    let mut tasks = tokio::task::JoinSet::new();
                    loop {
                        tokio::select! {
                            _ = stop.notified() => break,
                            accepted = listener.accept() => {
                                if let Ok((client, _)) = accepted {
                                    tasks.spawn(handle(client, shared.clone()));
                                }
                            }
                            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
                        }
                    }
                    // A relay parked on a stall or a silent peer must not outlive
                    // the proxy.
                    tasks.abort_all();
                    while tasks.join_next().await.is_some() {}
                });
            })?;
        let port = port_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "proxy did not start"))??;
        Ok(Self {
            port,
            stats,
            shutdown,
            thread: Some(thread),
        })
    }

    /// The bound listen port.
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn stats(&self) -> &ProxyStats {
        &self.stats
    }

    /// Stop accepting, cancel every relay and join the thread.
    pub fn stop(mut self) {
        self.shutdown_now();
    }

    fn shutdown_now(&mut self) {
        self.shutdown.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.shutdown_now();
    }
}

/// Conditions handed to a target through `MORPH_NET_*`: a target that hosts
/// its own localhost server puts this proxy in front of it in-process.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EnvConditions {
    pub latency_ms: f64,
    pub packet_loss_percent: f64,
    pub bandwidth_kbps: Option<f64>,
}

impl EnvConditions {
    pub fn from_env() -> Self {
        let num = |k: &str| std::env::var(k).ok().and_then(|v| v.trim().parse::<f64>().ok());
        Self {
            latency_ms: num("MORPH_NET_LATENCY_MS").unwrap_or(0.0),
            packet_loss_percent: num("MORPH_NET_PACKET_LOSS_PCT").unwrap_or(0.0),
            bandwidth_kbps: num("MORPH_NET_BANDWIDTH_KBPS"),
        }
    }

    pub fn is_shaped(&self) -> bool {
        self.latency_ms > 0.0 || self.packet_loss_percent > 0.0
    }
}

/// Put the proxy in front of `upstream_port` when a condition applies.
/// Returns the port to connect to and the proxy (keep it alive while in use).
pub fn front(upstream_port: u16, cond: EnvConditions) -> std::io::Result<(u16, Option<Proxy>)> {
    if !cond.is_shaped() {
        return Ok((upstream_port, None));
    }
    let cfg = ProxyConfig {
        latency_ms: cond.latency_ms,
        packet_loss_percent: cond.packet_loss_percent,
        bandwidth_kbps: cond.bandwidth_kbps,
        ..ProxyConfig::new(upstream_port)
    };
    let proxy = Proxy::start(cfg)?;
    Ok((proxy.port(), Some(proxy)))
}
