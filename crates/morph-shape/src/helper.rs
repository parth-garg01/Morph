//! The client side of `morph-shaperd`.
//!
//! Discovery, in order: nothing when `MORPH_NO_NATIVE` or `MORPH_NO_NETWORK`
//! is set; the service socket when the helper is installed as a service;
//! `morph-shaperd --stdio` directly when Morph runs as root; `sudo -n
//! morph-shaperd --stdio` otherwise, which fails at once without cached
//! credentials. A stdio helper lives as long as this process and reverts
//! everything when it exits, however it exits.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use morph_shape_proto::{
    decode, encode, Capabilities, NetworkSpec, Request, ResourceSpec, Response, PROTOCOL_VERSION,
};

use crate::adapter::{Native, NativeError};
use crate::hints::no_native_side_effects;

enum Conn {
    Child {
        child: Child,
        stdin: ChildStdin,
        stdout: BufReader<ChildStdout>,
    },
    #[cfg(unix)]
    Socket {
        stream: std::os::unix::net::UnixStream,
        reader: BufReader<std::os::unix::net::UnixStream>,
    },
}

impl Conn {
    fn ask(&mut self, req: &Request) -> Result<Response, String> {
        let line = encode(req);
        let mut reply = String::new();
        let n = match self {
            Conn::Child { stdin, stdout, .. } => {
                stdin
                    .write_all(line.as_bytes())
                    .and_then(|_| stdin.flush())
                    .map_err(|e| e.to_string())?;
                stdout.read_line(&mut reply).map_err(|e| e.to_string())?
            }
            #[cfg(unix)]
            Conn::Socket { stream, reader } => {
                stream.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
                reader.read_line(&mut reply).map_err(|e| e.to_string())?
            }
        };
        if n == 0 {
            return Err("the helper closed the connection".into());
        }
        decode(&reply)
    }
}

impl Drop for Conn {
    #[allow(irrefutable_let_patterns)]
    fn drop(&mut self) {
        if let Conn::Child { child, .. } = self {
            // Closing stdin (dropped with self) makes the helper revert and
            // exit; reap it so it does not linger as a zombie.
            let _ = child.try_wait();
        }
    }
}

/// A live connection to the helper.
pub struct HelperClient {
    conn: Mutex<Conn>,
    pub capabilities: Capabilities,
    pub platform: String,
    /// How it was reached: `socket`, `stdio` or `sudo`.
    pub via: String,
}

impl HelperClient {
    fn handshake(mut conn: Conn, via: &str) -> Result<Self, String> {
        match conn.ask(&Request::Hello {
            version: PROTOCOL_VERSION,
        })? {
            Response::Hello {
                platform,
                capabilities,
                ..
            } => Ok(Self {
                conn: Mutex::new(conn),
                capabilities,
                platform,
                via: via.into(),
            }),
            Response::Error { message } => Err(message),
            other => Err(format!("unexpected reply {other:?}")),
        }
    }

    /// Spawn `argv` (a helper in `--stdio` mode, possibly under sudo).
    pub fn spawn(argv: &[OsString], via: &str) -> Result<Self, String> {
        let (program, args) = argv.split_first().ok_or("empty helper command")?;
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        Self::handshake(Conn::Child { child, stdin, stdout }, via)
    }

    #[cfg(unix)]
    pub fn connect(path: &std::path::Path) -> Result<Self, String> {
        let stream = std::os::unix::net::UnixStream::connect(path).map_err(|e| e.to_string())?;
        let reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
        Self::handshake(Conn::Socket { stream, reader }, "socket")
    }

    pub fn ask(&self, req: &Request) -> Result<Response, String> {
        self.conn
            .lock()
            .map_err(|_| "helper lock poisoned".to_string())?
            .ask(req)
    }
}

fn applied(r: Result<Response, String>) -> Result<(String, String), NativeError> {
    match r {
        Ok(Response::Applied { mechanism, detail }) => Ok((mechanism, detail)),
        Ok(Response::Busy { message }) => Err(NativeError::Busy(message)),
        Ok(Response::Error { message }) => Err(NativeError::Failed(message)),
        Ok(other) => Err(NativeError::Failed(format!("unexpected reply {other:?}"))),
        Err(e) => Err(NativeError::Failed(e)),
    }
}

impl Native for HelperClient {
    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }

    fn apply_network(&self, run_id: &str, spec: &NetworkSpec) -> Result<(String, String), NativeError> {
        applied(self.ask(&Request::ApplyNetwork {
            run_id: run_id.into(),
            network: spec.clone(),
        }))
    }

    fn apply_resources(&self, run_id: &str, spec: &ResourceSpec) -> Result<(String, String), NativeError> {
        applied(self.ask(&Request::ApplyResources {
            run_id: run_id.into(),
            resources: spec.clone(),
        }))
    }

    fn attach(&self, run_id: &str, pid: u32) -> Result<(), String> {
        match self.ask(&Request::Attach {
            run_id: run_id.into(),
            pid,
        })? {
            Response::Done => Ok(()),
            Response::Error { message } => Err(message),
            other => Err(format!("unexpected reply {other:?}")),
        }
    }

    fn revert(&self, run_id: &str) -> Result<(), String> {
        match self.ask(&Request::Revert {
            run_id: run_id.into(),
        })? {
            Response::Reverted { failures, .. } if failures.is_empty() => Ok(()),
            Response::Reverted { failures, .. } => Err(failures.join("; ")),
            Response::Error { message } => Err(message),
            other => Err(format!("unexpected reply {other:?}")),
        }
    }
}

/// The service socket path.
pub fn socket_path() -> PathBuf {
    if let Ok(p) = std::env::var("MORPH_SHAPERD_SOCKET") {
        return PathBuf::from(p);
    }
    PathBuf::from(if cfg!(target_os = "macos") {
        "/var/run/morph/shaperd.sock"
    } else {
        "/run/morph/shaperd.sock"
    })
}

/// `MORPH_SHAPERD`, else next to the running executable, else on `PATH`.
pub fn shaperd_binary() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("MORPH_SHAPERD") {
        return Some(PathBuf::from(p));
    }
    let name = if cfg!(windows) {
        "morph-shaperd.exe"
    } else {
        "morph-shaperd"
    };
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(PathBuf::from))
    {
        for candidate in [dir.join(name), dir.join("..").join(name)] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join(name))
            .find(|p| p.is_file())
    })
}

/// Find and connect to the helper. `None` means "no native shaping here",
/// which is normal: the proxy and hints take over.
pub fn discover_fresh() -> Option<HelperClient> {
    if no_native_side_effects() || !cfg!(unix) {
        return None;
    }
    #[cfg(unix)]
    {
        let sock = socket_path();
        if sock.exists() {
            if let Ok(c) = HelperClient::connect(&sock) {
                return Some(c);
            }
        }
        let bin = shaperd_binary()?;
        // Test hook: a dry-run helper with its own journal, no root.
        if let Ok(dir) = std::env::var("MORPH_SHAPERD_DRY_RUN_DIR") {
            let argv: Vec<OsString> = vec![
                bin.into(),
                "--stdio".into(),
                "--dry-run".into(),
                "--state-dir".into(),
                dir.into(),
            ];
            return HelperClient::spawn(&argv, "stdio").ok();
        }
        if nix::unistd::geteuid().is_root() {
            return HelperClient::spawn(&[bin.into(), "--stdio".into()], "stdio").ok();
        }
        if std::env::var("MORPH_NO_SUDO").is_ok() {
            return None;
        }
        let sudo = ["/usr/bin/sudo", "/bin/sudo"]
            .into_iter()
            .map(PathBuf::from)
            .find(|p| p.exists())?;
        HelperClient::spawn(&[sudo.into(), "-n".into(), bin.into(), "--stdio".into()], "sudo").ok()
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// [`discover_fresh`], once per process.
pub fn discover() -> Option<Arc<HelperClient>> {
    static HELPER: OnceLock<Option<Arc<HelperClient>>> = OnceLock::new();
    HELPER.get_or_init(|| discover_fresh().map(Arc::new)).clone()
}
