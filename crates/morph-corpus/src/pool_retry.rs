//! Failure B (the flagship): latency AND packet loss, together.
//!
//! Sixteen requests share a 2-slot pool, each with a 0.5 s read timeout and
//! five retries, all within a 2.8 s deadline; the server answers in 80 ms.
//!
//! - Latency alone (120 ms RTT): each request costs 200 ms. Slower, fine.
//! - Loss alone (18 %): a loss stalls a chunk by `max(200 ms, 3 x RTT)` =
//!   200 ms; 280 ms still fits the read timeout.
//! - Both: the stall is 360 ms, 200 + 360 > 500, so every loss burns a full
//!   read timeout and holds a slot, and the queue cascades past the deadline.
//!
//! The fix sizes the pool to the batch (no queueing).

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::common::{elapsed_ms, env_f64, env_u64, shaped_port, Args, Outcome};
use crate::http::{get, SlowServer};

/// A counting semaphore: the connection pool's slots.
struct Slots {
    free: Mutex<usize>,
    cv: Condvar,
}

impl Slots {
    fn acquire_until(&self, deadline: Instant) -> bool {
        let mut free = self.free.lock().expect("slots lock");
        while *free == 0 {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            free = self.cv.wait_timeout(free, left).expect("slots lock").0;
        }
        *free -= 1;
        true
    }

    fn release(&self) {
        *self.free.lock().expect("slots lock") += 1;
        self.cv.notify_one();
    }
}

pub fn main(args: &Args) -> i32 {
    let deadline_s = env_f64("MORPH_B_DEADLINE", 2.8);
    let n = env_u64("MORPH_B_N", 16) as usize;
    let pool = if args.fixed {
        n
    } else {
        env_u64("MORPH_B_POOL", 2) as usize
    };
    let req_timeout = env_f64("MORPH_B_REQ_TIMEOUT", 0.5);
    let retries = env_u64("MORPH_B_RETRIES", 5);
    let server_delay = env_f64("MORPH_B_SERVER_DELAY", 0.08);
    let lat = std::env::var("MORPH_B_PROXY_LATENCY_MS")
        .ok()
        .and_then(|v| v.parse().ok());
    let loss = std::env::var("MORPH_B_PROXY_LOSS_PCT")
        .ok()
        .and_then(|v| v.parse().ok());

    let server = match SlowServer::start(Duration::from_secs_f64(server_delay)) {
        Ok(s) => s,
        Err(e) => {
            return Outcome::new("error", Some("ServerStartFailed"), 0, e.to_string())
                .finish(args, |o| o.detail.clone())
        }
    };
    let (port, proxy) = match shaped_port(server.port, lat, loss) {
        Ok(p) => p,
        Err(e) => {
            return Outcome::new("error", Some("ProxyStartFailed"), 0, e.to_string())
                .finish(args, |o| o.detail.clone())
        }
    };
    let slots = Arc::new(Slots {
        free: Mutex::new(pool),
        cv: Condvar::new(),
    });
    let t0 = Instant::now();
    let deadline_at = t0 + Duration::from_secs_f64(deadline_s);
    // A slot wait gives up at the deadline plus one request timeout.
    let pool_deadline = deadline_at + Duration::from_secs_f64(req_timeout);
    let handles: Vec<_> = (0..n)
        .map(|_| {
            let slots = slots.clone();
            std::thread::spawn(move || {
                for _ in 0..=retries {
                    if Instant::now() >= deadline_at {
                        return false;
                    }
                    if !slots.acquire_until(pool_deadline) {
                        continue;
                    }
                    let ok = get(port, Duration::from_secs_f64(req_timeout)).is_ok();
                    slots.release();
                    if ok {
                        return true;
                    }
                }
                false
            })
        })
        .collect();
    let succeeded = handles
        .into_iter()
        .map(|h| h.join().unwrap_or(false))
        .filter(|ok| *ok)
        .count();
    let duration = elapsed_ms(t0);
    drop(proxy);
    drop(server);
    let failed = duration as f64 > deadline_s * 1000.0 || succeeded < n;
    let detail = format!(
        "{succeeded}/{n} requests completed in {duration}ms (deadline {:.0}ms, pool {pool})",
        deadline_s * 1000.0
    );
    let outcome = Outcome::new(
        if failed { "fail" } else { "pass" },
        failed.then_some("DeadlineExceeded"),
        duration,
        detail,
    );
    outcome.finish(args, |o| format!("[pool_retry] {}\n  {}", o.label(), o.detail))
}
