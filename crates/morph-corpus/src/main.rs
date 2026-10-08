//! `morph-demo`: six deliberately faulty apps, one per kind of environment
//! failure, each with a one-line fix behind `--fixed`.
//!
//! ```text
//! morph-demo timeout      run|test [--fixed]   latency vs a fixed client timeout
//! morph-demo pool_retry   run|test [--fixed]   latency AND loss together (the flagship)
//! morph-demo race         run|test [--fixed]   a race exposed by CPU pressure
//! morph-demo locale_parse run|test [--fixed] [--locale NAME]
//! morph-demo fd_limit     run|test [--fixed]   a descriptor leak under a low ulimit
//! morph-demo tz_dst       run|test [--fixed] [--tz ZONE]
//! ```

mod common;
mod fd_limit;
mod http;
mod locale_parse;
mod pool_retry;
mod race;
mod timeout;
mod tz_dst;

const USAGE: &str = "usage: morph-demo <timeout|pool_retry|race|locale_parse|fd_limit|tz_dst> run|test [--fixed] [--locale NAME] [--tz ZONE]";

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some((app, rest)) = argv.split_first() else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let args = match common::parse(rest, &["locale", "tz"]) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    let code = match app.as_str() {
        "timeout" => timeout::main(&args),
        "pool_retry" => pool_retry::main(&args),
        "race" => race::main(&args),
        "locale_parse" => locale_parse::main(&args),
        "fd_limit" => fd_limit::main(&args),
        "tz_dst" => tz_dst::main(&args),
        other => {
            eprintln!("unknown app {other:?}\n{USAGE}");
            2
        }
    };
    std::process::exit(code);
}
