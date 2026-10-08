//! Failure A: a fixed client timeout under network latency.
//!
//! The server answers in 200 ms; the client waits 250 ms. On a calm network
//! that passes. Add the round trip (120 ms) and the response arrives after
//! 320 ms: `TimeoutException`. The fix waits 1 s. Flips at about 42 ms RTT
//! when proxied, since the proxy adds half the RTT each way.

use std::time::{Duration, Instant};

use crate::common::{elapsed_ms, env_f64, shaped_port, Args, Outcome};
use crate::http::{get, GetError, SlowServer};

pub fn main(args: &Args) -> i32 {
    let delay = env_f64("MORPH_A_RESP_DELAY_S", 0.20);
    let timeout = if args.fixed {
        env_f64("MORPH_A_FIXED_TIMEOUT", 1.0)
    } else {
        env_f64("MORPH_A_TIMEOUT", 0.25)
    };
    let outcome = match run_once(delay, timeout) {
        Ok(o) => o,
        Err(e) => Outcome::new("error", Some("ServerStartFailed"), 0, e.to_string()),
    };
    outcome.finish(args, |o| {
        let mut s = format!(
            "[timeout] {} in {}ms (timeout={:.0}ms, signal={})",
            o.label(),
            o.duration_ms,
            timeout * 1000.0,
            o.signal.as_deref().unwrap_or("None")
        );
        if !o.detail.is_empty() {
            s.push_str(&format!("\n  detail: {}", o.detail));
        }
        s
    })
}

fn run_once(delay: f64, timeout: f64) -> std::io::Result<Outcome> {
    let server = SlowServer::start(Duration::from_secs_f64(delay))?;
    let (port, proxy) = shaped_port(server.port, None, None)?;
    let t0 = Instant::now();
    let r = get(port, Duration::from_secs_f64(timeout));
    let ms = elapsed_ms(t0);
    drop(proxy);
    drop(server);
    Ok(match r {
        Ok(()) => Outcome::new("pass", None, ms, ""),
        Err(GetError::Timeout) => Outcome::new(
            "fail",
            Some("TimeoutException"),
            ms,
            format!("deadline {:.0}ms exceeded", timeout * 1000.0),
        ),
        Err(GetError::Other(m)) => Outcome::new("error", Some("HTTPError"), ms, m),
    })
}
