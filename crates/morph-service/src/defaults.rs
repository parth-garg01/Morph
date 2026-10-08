//! Every default the CLI and the daemon share, so the same request means
//! the same experiment however it arrives.

/// Trials per condition in batch mode.
pub const TRIALS: u32 = 5;
/// Round budget in sequential mode.
pub const SEQUENTIAL_MAX_ROUNDS: u32 = 12;
/// Family-wise false-positive rate for the sequential stopping rule.
pub const ALPHA: f64 = 0.05;
/// Rounds before a sequential condition may be declared decisive.
pub const SEQUENTIAL_MIN_ROUNDS: u32 = 3;
pub const EXPERIMENT_MODES: [&str; 2] = ["sequential", "batch"];
pub const DEFAULT_EXPERIMENT_MODE: &str = "sequential";

/// Trials per probe in bisection mode.
pub const THRESHOLD_TRIALS: u32 = 3;
/// Trial budget for the Bayesian search.
pub const THRESHOLD_MAX_TRIALS: u32 = 30;
/// Default precision as a fraction of `high - low`.
pub const THRESHOLD_PRECISION_FRACTION: f64 = 0.02;
pub const THRESHOLD_CREDIBLE_MASS: f64 = 0.9;
pub const THRESHOLD_METHODS: [&str; 2] = ["bayes", "bisect"];
pub const DEFAULT_THRESHOLD_METHOD: &str = "bayes";
pub const THRESHOLD_LOW: f64 = 0.0;
pub const THRESHOLD_HIGH: f64 = 500.0;

/// Per-trial timeout in seconds.
pub const TIMEOUT_SEC: f64 = 30.0;
/// Upper bound for any timeout a caller may ask for.
pub const MAX_TIMEOUT_SEC: f64 = 86_400.0;

/// The flagship interaction fixture's operating point: neither condition
/// alone moves the failure rate, the pair drives it to about 100 %.
pub const DEMO_LATENCY_MS: f64 = 120.0;
pub const DEMO_PACKET_LOSS_PERCENT: f64 = 18.0;
pub const DEMO_COMMAND: &str = "morph-demo pool_retry test";

pub const SERVE_HOST: &str = "127.0.0.1";
pub const SERVE_PORT: u16 = 8000;
/// Origins the dashboard is served from in development (Vite).
pub const DEV_ORIGINS: [&str; 2] = ["http://localhost:5173", "http://127.0.0.1:5173"];

/// Experiments (and threshold searches) kept for `GET` and replay.
pub const MAX_CACHED_EXPERIMENTS: usize = 50;
/// Longest stdout/stderr tail kept per event in the replay log.
pub const EVENT_TAIL_CHARS: usize = 2048;

/// Precision for a search over `[low, high]`: 2 % of the range.
pub fn default_precision(low: f64, high: f64) -> f64 {
    (high - low) * THRESHOLD_PRECISION_FRACTION
}
