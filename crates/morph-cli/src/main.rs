//! `morph`: test software in environments you don't physically have.
//!
//! Conventions every subcommand follows:
//!
//! - `--profile/-p`, `--command/-c`, `--project`, `--cwd`, `--trials/-n`,
//!   `--timeout` and `--json` mean the same thing everywhere.
//! - With `--json`, stdout carries exactly one JSON document; diagnostics and
//!   progress go to stderr, so `morph ... --json | jq` always works.
//! - Exit codes: 0 success or no effect; 1 a failure result; 2 a usage or
//!   setup error; 3 no threshold in range; 124 the run timed out; 128+n the
//!   run died from signal n.

mod commands;
mod ui;

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};
use morph_service::defaults;

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILURE: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_NO_BOUNDARY: i32 = 3;
pub const EXIT_TIMEOUT: i32 = 124;

const EPILOG: &str = "Exit codes: 0 success / no effect; 1 failure result (run failed, replay violated, effect found, \
minimize could not reproduce the failure); 2 usage or setup error (bad flags, missing file, malformed profile, command \
cannot launch); 3 threshold found no boundary in range; 124 run timed out. `morph run` is a wrapper: when the \
application fails it exits with the application's own code (1 if there is none), so use --json and read \"passed\", \
\"exit_code\" and \"error_type\" when the application itself may exit 3 or 124. An application that exits 2 is treated \
as unable to attempt the test (a setup error, never counted in a failure rate), so reserve 2 for that.";

#[derive(Parser)]
#[command(name = "morph", version, about = "Morph: test software in environments you don't physically have.", after_help = EPILOG)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Mode {
    Sequential,
    Batch,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Method {
    Bayes,
    Bisect,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Template {
    Default,
    HighLatency,
    Constrained,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum ExportFormat {
    Sh,
    Pytest,
    Github,
}

#[derive(Subcommand)]
pub enum HelperCmd {
    /// Whether the privileged helper is reachable, and what it has applied.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Revert everything the helper has recorded (stale qdiscs, pf rules, cgroups).
    Cleanup,
    /// Print a systemd unit (Linux) or launchd plist (macOS) for the helper service.
    Install,
}

#[derive(Subcommand)]
pub enum Cmd {
    // ------------------------------------------------------------- projects
    /// Add a GitHub repo or local directory as a runnable project.
    Connect {
        /// owner/repo, a GitHub URL, or a local directory path.
        source: String,
        #[arg(long, short = 'b')]
        branch: Option<String>,
        /// GitHub token (else gh CLI or environment).
        #[arg(long)]
        token: Option<String>,
        /// Skip building an isolated environment and installing dependencies.
        #[arg(long)]
        no_install: bool,
        /// Registry name (default: repo or directory name).
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Rebuild a connected project's environment (no re-clone).
    Reinstall {
        /// Connected project id or name.
        project: String,
    },
    /// List connected projects (or --rm one).
    Projects {
        #[arg(long = "rm")]
        remove: Option<String>,
        #[arg(long)]
        json: bool,
    },

    // --------------------------------------------------------- environments
    /// Capture the environment of this machine.
    Capture {
        /// Save the profile here (default: stdout).
        #[arg(long, short = 'o')]
        output: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Write a template environment profile for editing.
    Define {
        #[arg(long, short = 'o', default_value = "target_profile.json")]
        output: PathBuf,
        #[arg(long, short = 't', value_enum, default_value = "default")]
        template: Template,
        /// high-latency template: round-trip latency (ms).
        #[arg(long, default_value_t = defaults::DEMO_LATENCY_MS)]
        latency: f64,
        /// high-latency template: packet loss (%).
        #[arg(long, default_value_t = defaults::DEMO_PACKET_LOSS_PERCENT)]
        loss: f64,
    },

    // ---------------------------------------------------- run & experiment
    /// Run a command once under an environment profile.
    Run {
        #[arg(long, short = 'c')]
        command: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, short = 'p')]
        profile: Option<PathBuf>,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long, default_value_t = defaults::TIMEOUT_SEC)]
        timeout: f64,
        /// Without --profile: this host plus this round-trip latency (ms).
        #[arg(long)]
        latency: Option<f64>,
        /// Without --profile: this host plus this packet loss (%).
        #[arg(long)]
        loss: Option<f64>,
        /// Without --profile: a CPU quota (100 = one core).
        #[arg(long)]
        cpu_quota: Option<f64>,
        /// Use the user-space proxy even when native shaping is available.
        #[arg(long)]
        force_proxy: bool,
        /// Route to the remote worker if this host cannot satisfy the profile.
        #[arg(long)]
        cloud: bool,
        #[arg(long)]
        json: bool,
    },
    /// Isolate which condition makes the command fail.
    Experiment {
        #[arg(long, short = 'c')]
        command: Option<String>,
        #[arg(long)]
        project: Option<String>,
        /// Target profile (default: this host plus --latency / --loss).
        #[arg(long, short = 'p')]
        profile: Option<PathBuf>,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long, value_enum, default_value = "sequential")]
        mode: Mode,
        /// Trials per condition (batch mode).
        #[arg(long, short = 'n', default_value_t = defaults::TRIALS)]
        trials: u32,
        /// Round budget (sequential mode).
        #[arg(long, default_value_t = defaults::SEQUENTIAL_MAX_ROUNDS)]
        max_rounds: u32,
        /// Family-wise false-positive rate.
        #[arg(long, default_value_t = defaults::ALPHA)]
        alpha: f64,
        #[arg(long, default_value_t = defaults::DEMO_LATENCY_MS)]
        latency: f64,
        #[arg(long, default_value_t = defaults::DEMO_PACKET_LOSS_PERCENT)]
        loss: f64,
        #[arg(long, default_value_t = defaults::TIMEOUT_SEC)]
        timeout: f64,
        #[arg(long)]
        json: bool,
    },
    /// Run the flagship experiment: latency alone passes, loss alone passes, together they fail.
    Demo {
        #[arg(long, default_value_t = defaults::SEQUENTIAL_MAX_ROUNDS)]
        max_rounds: u32,
        #[arg(long, default_value_t = defaults::DEMO_LATENCY_MS)]
        latency: f64,
        #[arg(long, default_value_t = defaults::DEMO_PACKET_LOSS_PERCENT)]
        loss: f64,
        #[arg(long, default_value_t = 60.0)]
        timeout: f64,
        #[arg(long)]
        json: bool,
    },
    /// Locate the value of one parameter at which failures begin.
    Threshold {
        #[arg(long, short = 'c')]
        command: Option<String>,
        #[arg(long)]
        project: Option<String>,
        /// Base profile (default: the captured host).
        #[arg(long, short = 'p')]
        profile: Option<PathBuf>,
        #[arg(long)]
        cwd: Option<String>,
        /// Parameter to search, e.g. network.latency_ms.
        #[arg(long)]
        parameter: String,
        #[arg(long, default_value_t = defaults::THRESHOLD_LOW, allow_negative_numbers = true)]
        low: f64,
        #[arg(long, default_value_t = defaults::THRESHOLD_HIGH, allow_negative_numbers = true)]
        high: f64,
        #[arg(long, value_enum, default_value = "bayes")]
        method: Method,
        /// Trials per probe (bisect).
        #[arg(long, short = 'n', default_value_t = defaults::THRESHOLD_TRIALS)]
        trials: u32,
        /// Total trial budget (bayes).
        #[arg(long, default_value_t = defaults::THRESHOLD_MAX_TRIALS)]
        max_trials: u32,
        /// Stop width (default: 2 % of the range).
        #[arg(long)]
        precision: Option<f64>,
        #[arg(long, default_value_t = defaults::TIMEOUT_SEC)]
        timeout: f64,
        #[arg(long)]
        json: bool,
    },
    /// Find the minimal set of conditions that still reproduces the failure (ddmin).
    Minimize {
        #[arg(long, short = 'c')]
        command: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, short = 'p')]
        profile: Option<PathBuf>,
        #[arg(long)]
        cwd: Option<String>,
        /// Condition to consider (repeatable; default: every deviating field).
        #[arg(long)]
        condition: Vec<String>,
        /// Runs per candidate subset.
        #[arg(long, short = 'n', default_value_t = 3)]
        runs: u32,
        /// Failure rate above which a subset fails.
        #[arg(long, default_value_t = 0.5)]
        fail_rate: f64,
        #[arg(long, default_value_t = defaults::DEMO_LATENCY_MS)]
        latency: f64,
        #[arg(long, default_value_t = defaults::DEMO_PACKET_LOSS_PERCENT)]
        loss: f64,
        #[arg(long, default_value_t = defaults::TIMEOUT_SEC)]
        timeout: f64,
        #[arg(long)]
        json: bool,
    },
    /// Check the remote worker, and whether a profile even needs one.
    Cloud {
        #[arg(long, short = 'p')]
        profile: Option<PathBuf>,
    },

    // ---------------------------------------------------------- regressions
    /// Freeze a profile and a command as a replayable regression bundle.
    Save {
        #[arg(long = "id")]
        regression_id: String,
        #[arg(long, short = 'p')]
        profile: PathBuf,
        #[arg(long, short = 'c')]
        command: String,
        #[arg(long, default_value_t = 0, allow_negative_numbers = true)]
        expected_exit: i32,
        #[arg(long, default_value_t = 0.0)]
        max_failure_rate: f64,
        /// Short note on how the failure presents.
        #[arg(long = "signature")]
        failure_signature: Option<String>,
        #[arg(long = "dir", default_value = morph_regress::DEFAULT_DIR)]
        base_dir: PathBuf,
        /// Replace an existing bundle with the same id.
        #[arg(long)]
        force: bool,
    },
    /// Replay a regression bundle and check its invariant.
    Replay {
        /// Bundle directory or regression id.
        regression: String,
        #[arg(long, short = 'n', default_value_t = 1)]
        trials: u32,
        #[arg(long, default_value_t = defaults::TIMEOUT_SEC)]
        timeout: f64,
        #[arg(long = "dir", default_value = morph_regress::DEFAULT_DIR)]
        base_dir: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Export a regression as a CI test (shell script, pytest or GitHub Actions step).
    Export {
        regression: String,
        #[arg(long, short = 'o')]
        output: Option<PathBuf>,
        #[arg(long, value_enum, default_value = "sh")]
        format: ExportFormat,
        #[arg(long = "dir", default_value = morph_regress::DEFAULT_DIR)]
        base_dir: PathBuf,
    },

    // ------------------------------------------------- interfaces & health
    /// Start the API server behind the dashboard.
    Serve {
        /// Bind address; loopback by default (the API runs commands and has no auth).
        #[arg(long, short = 'H', default_value = defaults::SERVE_HOST)]
        host: String,
        #[arg(long, short = 'p', default_value_t = defaults::SERVE_PORT)]
        port: u16,
        /// Extra browser origin to allow (repeatable).
        #[arg(long)]
        origin: Vec<String>,
        /// A built dashboard directory to serve at / (default: found automatically).
        #[arg(long)]
        dashboard: Option<PathBuf>,
    },
    /// Check this machine: adapter, tools, privileges, proxy, config, worker.
    Doctor {
        /// Skip the worker probe.
        #[arg(long)]
        no_network: bool,
        #[arg(long)]
        json: bool,
    },
    /// Print the version (JSON for remote probes).
    Version {
        #[arg(long)]
        json: bool,
    },
    /// The privileged shaping helper.
    Helper {
        #[command(subcommand)]
        command: HelperCmd,
    },
}

fn main() {
    // Before any thread starts: tokens and hosts from the nearest .env.
    morph_service::config::load_env_file(None);
    let cli = Cli::parse();
    let code = commands::dispatch(cli.command);
    std::process::exit(code);
}
