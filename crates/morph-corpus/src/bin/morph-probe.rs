//! `morph-probe`: a deterministic stand-in for an application under test.
//!
//! The integration tests of the other crates need commands that exit with a
//! code, print what Morph handed them, or fail exactly when a condition is
//! present. `sh -c` did that on POSIX only; this does it everywhere, with no
//! shell and no timing.
//!
//! ```text
//! morph-probe exit <code>
//! morph-probe echo-env <VAR>...       values on one line, unset ones left out
//! morph-probe sleep <seconds>
//! morph-probe pid
//! morph-probe fail-if-all <cond>...   exit 1 when every condition holds
//!     VAR            set and not empty
//!     VAR:gt:<n>     a number greater than <n>
//!     VAR:eq:<text>  exactly <text>
//! ```
//!
//! Anything else is a usage error (exit 2), which Morph treats as a setup
//! problem and never as a failure of the application.

use std::time::Duration;

const USAGE: &str =
    "usage: morph-probe exit <code> | echo-env <VAR>... | sleep <seconds> | pid | fail-if-all <cond>...";

fn holds(condition: &str) -> Result<bool, String> {
    let mut parts = condition.splitn(3, ':');
    let value = std::env::var(parts.next().unwrap_or_default()).unwrap_or_default();
    match (parts.next(), parts.next()) {
        (None, _) => Ok(!value.is_empty()),
        (Some("eq"), Some(text)) => Ok(value == text),
        (Some("gt"), Some(limit)) => {
            let limit: f64 = limit.parse().map_err(|_| format!("not a number: {limit:?}"))?;
            Ok(value.trim().parse::<f64>().is_ok_and(|v| v > limit))
        }
        _ => Err(format!("unknown condition {condition:?}")),
    }
}

fn run(args: &[String]) -> Result<i32, String> {
    let (mode, rest) = args.split_first().ok_or("no mode given")?;
    match (mode.as_str(), rest) {
        ("exit", [code]) => code.parse().map_err(|_| format!("not an exit code: {code:?}")),
        ("echo-env", names) => {
            let values: Vec<String> = names
                .iter()
                .filter_map(|n| std::env::var(n).ok().filter(|v| !v.is_empty()))
                .collect();
            println!("{}", values.join(" "));
            Ok(0)
        }
        ("sleep", [seconds]) => {
            let seconds: f64 = seconds
                .parse()
                .map_err(|_| format!("not a duration: {seconds:?}"))?;
            std::thread::sleep(Duration::from_secs_f64(seconds));
            Ok(0)
        }
        ("pid", []) => {
            println!("{}", std::process::id());
            Ok(0)
        }
        ("fail-if-all", conditions) if !conditions.is_empty() => {
            for c in conditions {
                if !holds(c)? {
                    return Ok(0);
                }
            }
            eprintln!("ConditionMet: {}", conditions.join(" "));
            Ok(1)
        }
        _ => Err(format!("bad arguments for {mode:?}")),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = run(&args).unwrap_or_else(|e| {
        eprintln!("{e}\n{USAGE}");
        2
    });
    std::process::exit(code);
}
