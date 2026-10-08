//! The contract every app follows, and the network hand-off.
//!
//! ```text
//! morph-demo <app> run            human-readable; exit 0 pass, 1 engineered failure, 2 invalid trial
//! morph-demo <app> test           machine mode: the last stdout line is a JSON result
//! morph-demo <app> run --fixed    the fixed variant (flags in any order)
//! ```
//!
//! The JSON line is `{"result": "pass|fail|error", "signal": ..., "duration_ms": N, "detail": ...}`.
//! Exit 2 means the app could not attempt the test (a locale that is not
//! installed, an unknown zone, a descriptor limit too low to start): Morph
//! marks the run invalid and never counts it.

use std::time::Instant;

use morph_shape::proxy::{front, EnvConditions, Proxy};
use serde_json::{json, Value};

pub struct Args {
    pub machine: bool,
    pub fixed: bool,
    pub options: Vec<(String, String)>,
}

impl Args {
    pub fn option(&self, name: &str) -> Option<&str> {
        self.options
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// `run|test [--fixed] [--NAME VALUE ...]`.
pub fn parse(args: &[String], value_flags: &[&str]) -> Result<Args, String> {
    let mut fixed = false;
    let mut positional = Vec::new();
    let mut options = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--fixed" {
            fixed = true;
        } else if let Some(name) = a.strip_prefix("--").filter(|n| value_flags.contains(n)) {
            let v = it.next().ok_or_else(|| format!("--{name} needs a value"))?;
            options.push((name.to_string(), v.clone()));
        } else {
            positional.push(a.clone());
        }
    }
    let command = positional.first().map(String::as_str).unwrap_or("run");
    if command != "run" && command != "test" {
        return Err(format!("unknown command {command:?}"));
    }
    Ok(Args {
        machine: command == "test",
        fixed,
        options,
    })
}

/// The outcome every app reports.
pub struct Outcome {
    pub result: &'static str,
    pub signal: Option<String>,
    pub duration_ms: u64,
    pub detail: String,
    pub extra: Vec<(&'static str, Value)>,
}

impl Outcome {
    pub fn new(
        result: &'static str,
        signal: Option<&str>,
        duration_ms: u64,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            result,
            signal: signal.map(String::from),
            duration_ms,
            detail: detail.into(),
            extra: Vec::new(),
        }
    }

    pub fn json(&self) -> Value {
        let mut v = json!({"result": self.result, "signal": self.signal, "duration_ms": self.duration_ms, "detail": self.detail});
        for (k, x) in &self.extra {
            v[*k] = x.clone();
        }
        v
    }

    /// Print (JSON in machine mode) and return the exit code.
    pub fn finish(&self, args: &Args, human: impl FnOnce(&Outcome) -> String) -> i32 {
        if args.machine {
            println!("{}", self.json());
        } else {
            println!("{}", human(self));
        }
        match self.result {
            "pass" => 0,
            "fail" => 1,
            _ => 2,
        }
    }

    pub fn label(&self) -> &'static str {
        match self.result {
            "pass" => "PASS",
            "fail" => "FAIL",
            _ => "ERROR",
        }
    }
}

pub fn elapsed_ms(t0: Instant) -> u64 {
    t0.elapsed().as_millis() as u64
}

/// A float from the environment, or a default.
pub fn env_f64(name: &str, default: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

pub fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

/// Put Morph's proxy in front of `upstream_port` when the run asked for
/// network conditions (`MORPH_NET_*`). App-specific overrides win. Returns
/// the port to connect to and the proxy (keep it alive while in use).
pub fn shaped_port(
    upstream_port: u16,
    latency_override: Option<f64>,
    loss_override: Option<f64>,
) -> std::io::Result<(u16, Option<Proxy>)> {
    let mut cond = EnvConditions::from_env();
    if let Some(l) = latency_override {
        cond.latency_ms = l;
    }
    if let Some(p) = loss_override {
        cond.packet_loss_percent = p;
    }
    front(upstream_port, cond)
}
