//! Runtime hints: how CPU and memory limits are approximated without cgroups.
//!
//! Thread pools size themselves from the `*_NUM_THREADS` family and
//! `GOMAXPROCS`; Node and the JVM cap their heaps from `NODE_OPTIONS` and
//! `JAVA_TOOL_OPTIONS`; Go from `GOMEMLIMIT`. A program that ignores them is
//! not constrained, so a hint is `approximated`, never `reproduced`.

use std::collections::BTreeMap;

pub const PROXY_DETAIL: &str = "user-space proxy: only traffic routed through MORPH_PROXY_* is shaped";

/// `exported as {vars}; honoured by runtimes that read them, not enforced by the kernel`
pub fn runtime_hint_detail(vars: &str) -> String {
    format!("exported as {vars}; honoured by runtimes that read them, not enforced by the kernel")
}

/// Ordered `(name, value)` pairs, so details list variables in a stable order.
pub type Hints = Vec<(&'static str, String)>;

pub fn cpu_hint_env(max_cores: u64) -> Hints {
    let n = max_cores.to_string();
    [
        "MORPH_MAX_CORES",
        "OMP_NUM_THREADS",
        "MKL_NUM_THREADS",
        "OPENBLAS_NUM_THREADS",
        "NUMEXPR_NUM_THREADS",
        "GOMAXPROCS",
        "UV_THREADPOOL_SIZE",
        "RAYON_NUM_THREADS",
    ]
    .into_iter()
    .map(|k| (k, n.clone()))
    .collect()
}

pub fn quota_hint_env(quota_percent: f64) -> Hints {
    vec![(
        "MORPH_CPU_QUOTA_PERCENT",
        morph_types::pyfmt::float_repr(quota_percent),
    )]
}

pub fn memory_hint_env(limit_mb: u64) -> Hints {
    vec![
        ("MORPH_MEMORY_LIMIT_MB", limit_mb.to_string()),
        ("NODE_OPTIONS", format!("--max-old-space-size={limit_mb}")),
        ("JAVA_TOOL_OPTIONS", format!("-Xmx{limit_mb}m")),
        ("GOMEMLIMIT", format!("{limit_mb}MiB")),
    ]
}

/// `A, B, C`: the variable names of a hint set.
pub fn vars(h: &Hints) -> String {
    h.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ")
}

pub fn extend(env: &mut BTreeMap<String, String>, h: Hints) {
    for (k, v) in h {
        env.insert(k.to_string(), v);
    }
}

fn truthy(v: Option<String>) -> bool {
    matches!(
        v.as_deref().map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

/// True when tests or CI ask Morph not to touch tc, dnctl, cgroups or sudo.
pub fn no_native_side_effects() -> bool {
    truthy(std::env::var("MORPH_NO_NATIVE").ok()) || truthy(std::env::var("MORPH_NO_NETWORK").ok())
}
