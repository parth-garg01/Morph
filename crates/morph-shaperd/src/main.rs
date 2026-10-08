//! `morph-shaperd`: Morph's privileged shaping helper.
//!
//! ```text
//! morph-shaperd --stdio              serve one client on stdin/stdout (sudo -n)
//! morph-shaperd --socket PATH        serve clients on a Unix socket (service)
//! morph-shaperd --cleanup            revert everything in the journal and exit
//! morph-shaperd --status             print the journal and exit
//! morph-shaperd --check              print what this host supports and exit
//!   --state-dir DIR                  journal directory (default /run/morph)
//!   --dry-run                        journal and log, change nothing (no root)
//! ```
//!
//! The helper is small on purpose: it shapes loopback, manages per-run
//! cgroups, and keeps a journal. Every change is journalled before it is
//! made and reverted when its client disconnects, so a killed `morph` never
//! leaves a stale qdisc, pf rule or cgroup behind.

mod backend;
mod journal;
mod session;

use std::sync::Arc;

use session::{Helper, Session};

struct Args {
    mode: String,
    socket: Option<String>,
    state_dir: Option<String>,
    dry_run: bool,
}

fn parse() -> Result<Args, String> {
    let mut args = Args {
        mode: String::new(),
        socket: None,
        state_dir: None,
        dry_run: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--stdio" | "--cleanup" | "--status" | "--check" => args.mode = a,
            "--socket" => {
                args.mode = a;
                args.socket = Some(it.next().ok_or("--socket needs a path")?);
            }
            "--state-dir" => args.state_dir = Some(it.next().ok_or("--state-dir needs a directory")?),
            "--dry-run" => args.dry_run = true,
            "--version" => args.mode = a,
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    if args.mode.is_empty() {
        return Err("give one of --stdio, --socket PATH, --cleanup, --status, --check".into());
    }
    Ok(args)
}

fn default_state_dir() -> &'static str {
    if cfg!(target_os = "macos") {
        "/var/run/morph"
    } else {
        "/run/morph"
    }
}

#[cfg(unix)]
fn euid() -> u32 {
    nix::unistd::geteuid().as_raw()
}

#[cfg(not(unix))]
fn euid() -> u32 {
    u32::MAX
}

/// Who asked for this helper: `SUDO_UID` under sudo, else the real uid.
#[cfg(unix)]
fn caller_uid() -> u32 {
    std::env::var("SUDO_UID")
        .ok()
        .and_then(|u| u.parse().ok())
        .unwrap_or_else(|| nix::unistd::getuid().as_raw())
}

#[cfg(not(unix))]
fn caller_uid() -> u32 {
    0
}

fn backend(dry_run: bool, state_dir: &str) -> Box<dyn backend::Backend> {
    if dry_run {
        return Box::new(backend::DryRun {
            log: std::path::Path::new(state_dir).join("dry-run.log"),
        });
    }
    if cfg!(target_os = "macos") {
        Box::new(backend::Macos)
    } else {
        Box::new(backend::Linux::new())
    }
}

#[cfg(unix)]
fn serve_socket(helper: Arc<Helper>, path: &str) -> std::io::Result<()> {
    use std::io::BufReader;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    let _ = std::fs::remove_file(path);
    if let Some(parent) = std::path::Path::new(path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(path)?;
    // Root and the `morph` group may connect.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
    if let Ok(Some(group)) = nix::unistd::Group::from_name("morph") {
        let _ = nix::unistd::chown(path, None, Some(group.gid));
    }
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let helper = helper.clone();
        std::thread::spawn(move || {
            let Some(uid) = peer_uid(&stream) else { return };
            let Ok(read) = stream.try_clone() else { return };
            Session::new(helper, uid).serve(BufReader::new(read), stream);
        });
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn peer_uid(stream: &std::os::unix::net::UnixStream) -> Option<u32> {
    nix::sys::socket::getsockopt(stream, nix::sys::socket::sockopt::PeerCredentials)
        .ok()
        .map(|c| c.uid())
}

#[cfg(all(unix, not(target_os = "linux")))]
fn peer_uid(stream: &std::os::unix::net::UnixStream) -> Option<u32> {
    nix::unistd::getpeereid(stream).ok().map(|(uid, _)| uid.as_raw())
}

fn main() {
    let args = match parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("morph-shaperd: {e}");
            std::process::exit(2);
        }
    };
    if args.mode == "--version" {
        println!(
            "morph-shaperd {} (protocol {})",
            env!("CARGO_PKG_VERSION"),
            morph_shape_proto::PROTOCOL_VERSION
        );
        return;
    }
    if !cfg!(unix) {
        eprintln!("morph-shaperd: Windows has no native shaping; Morph uses its proxy there");
        std::process::exit(2);
    }
    if !args.dry_run && euid() != 0 {
        eprintln!("morph-shaperd: must run as root (or pass --dry-run)");
        std::process::exit(1);
    }
    let state_dir = args
        .state_dir
        .clone()
        .unwrap_or_else(|| default_state_dir().into());
    let journal = match journal::Journal::new(&state_dir) {
        Ok(j) => j,
        Err(e) => {
            eprintln!("morph-shaperd: {state_dir}: {e}");
            std::process::exit(1);
        }
    };
    let helper = Arc::new(Helper {
        backend: backend(args.dry_run, &state_dir),
        journal,
    });

    match args.mode.as_str() {
        "--check" => {
            let caps = helper.backend.capabilities();
            println!(
                "{}",
                serde_json::json!({"platform": helper.backend.platform(), "capabilities": caps})
            );
        }
        "--status" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&helper.journal.entries()).unwrap_or_default()
            );
        }
        "--cleanup" => {
            let (count, failures) = helper.cleanup(true);
            println!("reverted {count} change(s)");
            for f in &failures {
                eprintln!("  failed: {f}");
            }
            std::process::exit(i32::from(!failures.is_empty()));
        }
        "--stdio" => {
            // A helper that died mid-run left entries behind: undo them first.
            helper.cleanup(false);
            let stdin = std::io::stdin();
            Session::new(helper, caller_uid()).serve(stdin.lock(), std::io::stdout());
        }
        "--socket" => {
            // A new service owns nothing: every entry is from a dead one.
            helper.cleanup(true);
            #[cfg(unix)]
            if let Err(e) = serve_socket(helper, args.socket.as_deref().unwrap_or_default()) {
                eprintln!("morph-shaperd: {e}");
                std::process::exit(1);
            }
        }
        _ => unreachable!(),
    }
}
