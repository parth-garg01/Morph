//! Failure C: a race EXPOSED by CPU pressure (the bug is in the app).
//!
//! Eight threads meet at a barrier and run an unlocked check-then-act on a
//! shared cache: exactly one should populate it. The Python fixture relied
//! on the GIL: a thread is only switched out when another has waited a full
//! switch interval (5 ms) or when it blocks, so on a calm CPU each thread
//! finishes the tiny window first. This port keeps that scheduling model
//! with an explicit interpreter lock, so the fixture behaves the same:
//!
//! - Calm CPU: no switch lands in the window, double-call rate about 0.
//! - A cgroup CPU quota: the process freezes mid-window, the waiters' switch
//!   interval expires, and the holder yields inside the window.
//! - `MORPH_C_YIELD_EVERY=N` (root-free): a sleep inside the window on every
//!   Nth iteration hands the lock over, exactly as a preemption would.
//!
//! The fix holds a real lock across check and act. Environment-EXPOSED.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::common::{elapsed_ms, env_f64, env_u64, Args, Outcome};

/// An interpreter lock with GIL scheduling: a waiter asks the holder to drop
/// it after one switch interval; the holder checks between "bytecodes".
struct Gil {
    held: Mutex<bool>,
    cv: Condvar,
    drop_request: AtomicBool,
    interval: Duration,
}

impl Gil {
    fn acquire(&self) {
        let mut held = self.held.lock().expect("gil");
        while *held {
            let (h, timeout) = self.cv.wait_timeout(held, self.interval).expect("gil");
            held = h;
            if timeout.timed_out() && *held {
                self.drop_request.store(true, Ordering::Release);
            }
        }
        *held = true;
    }

    fn release(&self) {
        *self.held.lock().expect("gil") = false;
        self.cv.notify_one();
    }

    /// The eval-loop check: drop and re-take the lock when someone waited long enough.
    fn tick(&self) {
        if self.drop_request.swap(false, Ordering::AcqRel) {
            self.release();
            std::thread::yield_now();
            self.acquire();
        }
    }

    /// A blocking call releases the lock for its duration.
    fn sleep(&self, d: Duration) {
        self.release();
        std::thread::sleep(d);
        self.acquire();
    }
}

fn run_once(
    threads: usize,
    spin: u64,
    use_lock: bool,
    yield_in_window: bool,
    gil: &Arc<Gil>,
    app_lock: &Arc<Mutex<()>>,
) -> u32 {
    let cache = Arc::new(Mutex::new(None::<u32>));
    let calls = Arc::new(AtomicU32::new(0));
    let barrier = Arc::new(Barrier::new(threads));
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            let (cache, calls, barrier, gil, app_lock) = (
                cache.clone(),
                calls.clone(),
                barrier.clone(),
                gil.clone(),
                app_lock.clone(),
            );
            std::thread::spawn(move || {
                barrier.wait();
                gil.acquire();
                let guard = use_lock.then(|| app_lock.lock().expect("app lock"));
                let missing = cache.lock().expect("cache").is_none(); // check
                gil.tick();
                if missing {
                    if yield_in_window {
                        // Blocking inside the window hands over the interpreter.
                        gil.sleep(Duration::from_micros(500));
                    }
                    let mut x = 0u64;
                    for i in 0..spin {
                        // The race window: an interpreted loop, one check per step.
                        x = std::hint::black_box(x.wrapping_add(i));
                        gil.tick();
                    }
                    let n = calls.fetch_add(1, Ordering::SeqCst) + 1; // act
                    *cache.lock().expect("cache") = Some(n);
                }
                drop(guard);
                gil.release();
            })
        })
        .collect();
    for h in handles {
        let _ = h.join();
    }
    calls.load(Ordering::SeqCst)
}

pub fn main(args: &Args) -> i32 {
    let iters = env_u64("MORPH_C_ITERS", 300);
    let threads = env_u64("MORPH_C_THREADS", 8) as usize;
    let spin = env_u64("MORPH_C_SPIN", 200);
    let max_rate = env_f64("MORPH_C_MAX_RATE", 0.05);
    let yield_every = env_u64("MORPH_C_YIELD_EVERY", 0);
    let interval = env_f64("MORPH_C_SWITCH_INTERVAL", 0.005);
    let gil = Arc::new(Gil {
        held: Mutex::new(false),
        cv: Condvar::new(),
        drop_request: AtomicBool::new(false),
        interval: Duration::from_secs_f64(interval),
    });
    let app_lock = Arc::new(Mutex::new(()));
    let t0 = Instant::now();
    let mut doubles = 0;
    for i in 0..iters {
        // The fixed variant holds a real lock, so it never yields in the window.
        let yield_here = !args.fixed && yield_every > 0 && i % yield_every == 0;
        if run_once(threads, spin, args.fixed, yield_here, &gil, &app_lock) != 1 {
            doubles += 1;
        }
    }
    let duration = elapsed_ms(t0);
    let rate = doubles as f64 / iters.max(1) as f64;
    let failed = rate > max_rate;
    let mut outcome = Outcome::new(
        if failed { "fail" } else { "pass" },
        failed.then_some("RaceDetected"),
        duration,
        format!("{doubles}/{iters} iterations double-called (rate {rate:.3}, threshold {max_rate})"),
    );
    outcome.extra.push(("rate", serde_json::json!(rate)));
    outcome.finish(args, |o| {
        let mut s = format!("[race] {} in {}ms\n  {}", o.label(), o.duration_ms, o.detail);
        if args.fixed {
            s.push_str("\n  (--fixed: check-then-act is lock-protected)");
        }
        s
    })
}
