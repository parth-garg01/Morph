//! POSIX process control: limits applied in the child before `exec`, an
//! optional start gate, and killing a whole process tree.
//!
//! Everything that runs between `fork` and `exec` must be async-signal-safe,
//! so the `pre_exec` hook uses raw `libc` calls on values prepared in the
//! parent. That hook is the only unsafe code in this crate on POSIX.
#![allow(unsafe_code)]

use std::ffi::CString;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

use nix::sys::signal::{kill, killpg, Signal};
use nix::unistd::Pid;

/// What the child applies to itself before `exec`.
#[derive(Debug, Default, Clone)]
pub struct ChildSetup {
    pub max_processes: Option<u64>,
    pub fd_limit: Option<u64>,
    /// A cgroup-v2 directory the child joins (a delegated `MORPH_CGROUP_PATH`).
    pub cgroup_procs: Option<std::path::PathBuf>,
}

/// A start gate: the child reports its pid on one pipe, then blocks on the
/// other until the parent releases it (or closes it, which makes the child
/// exit with 126 before running anything).
///
/// `Command::spawn` only returns once the child has called `exec`, so the
/// parent must read the pid and release the gate from another thread.
pub struct Gate {
    pid_read: OwnedFd,
    pid_write: OwnedFd,
    go_read: OwnedFd,
    go_write: OwnedFd,
}

fn cloexec_pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let (read, write) = nix::unistd::pipe().map_err(std::io::Error::from)?;
    for fd in [&read, &write] {
        nix::fcntl::fcntl(
            fd.as_raw_fd(),
            nix::fcntl::FcntlArg::F_SETFD(nix::fcntl::FdFlag::FD_CLOEXEC),
        )
        .map_err(std::io::Error::from)?;
    }
    Ok((read, write))
}

/// The parent's ends of a gate, handed to the thread that releases it.
pub struct GateKeeper {
    pid_read: OwnedFd,
    go_write: OwnedFd,
}

impl GateKeeper {
    /// Block until the child reports its pid; `None` if it never does.
    pub fn child_pid(&self) -> Option<u32> {
        // Read up to the newline, not to EOF: the parent still holds a write
        // end until `spawn` returns.
        let mut text = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            match nix::unistd::read(self.pid_read.as_raw_fd(), &mut byte) {
                Ok(1) if byte[0] == b'\n' => break,
                Ok(1) => text.push(byte[0]),
                Err(nix::errno::Errno::EINTR) => continue,
                _ => return None,
            }
        }
        std::str::from_utf8(&text).ok()?.parse().ok()
    }

    /// Let the child continue to `exec`.
    pub fn release(self) {
        let _ = nix::unistd::write(&self.go_write, b"g");
    }
}

/// The ends the parent closes once `spawn` has returned.
pub struct GateRest {
    _pid_write: OwnedFd,
    _go_read: OwnedFd,
}

impl Gate {
    pub fn new() -> std::io::Result<Self> {
        let (pid_read, pid_write) = cloexec_pipe()?;
        let (go_read, go_write) = cloexec_pipe()?;
        Ok(Self {
            pid_read,
            pid_write,
            go_read,
            go_write,
        })
    }

    /// Split into the keeper (for the releasing thread) and the ends the
    /// parent drops after `spawn` returns.
    pub fn split(self) -> (GateKeeper, GateRest) {
        (
            GateKeeper {
                pid_read: self.pid_read,
                go_write: self.go_write,
            },
            GateRest {
                _pid_write: self.pid_write,
                _go_read: self.go_read,
            },
        )
    }

    fn raw(&self) -> (i32, i32, i32, i32) {
        (
            self.pid_read.as_raw_fd(),
            self.pid_write.as_raw_fd(),
            self.go_read.as_raw_fd(),
            self.go_write.as_raw_fd(),
        )
    }
}

/// Clamp requested limits to this host's hard limits, with a note for each
/// value that was lowered (a Linux profile replayed on macOS asks for more
/// open files than macOS allows).
pub fn clamp_limits(
    max_processes: Option<u64>,
    fd_limit: Option<u64>,
) -> (Option<u64>, Option<u64>, Vec<String>) {
    let mut notes = Vec::new();
    let mut clamp = |name: &str, res: rlimit::Resource, value: Option<u64>| {
        let value = value?;
        match res.get() {
            Ok((_, hard)) if hard != rlimit::INFINITY && value > hard => {
                notes.push(format!("{name} clamped from {value} to host hard limit {hard}"));
                Some(hard)
            }
            _ => Some(value),
        }
    };
    let mp = clamp("max_processes", rlimit::Resource::NPROC, max_processes);
    let fd = clamp("fd_limit", rlimit::Resource::NOFILE, fd_limit);
    (mp, fd, notes)
}

/// Install the new process group, limits, cgroup join and gate on `cmd`.
pub fn prepare(cmd: &mut Command, setup: &ChildSetup, gate: Option<&Gate>) {
    // Own process group: pgid == pid, so a timeout can signal the whole group.
    cmd.process_group(0);
    let wants = setup.max_processes.is_some() || setup.fd_limit.is_some() || setup.cgroup_procs.is_some();
    if !wants && gate.is_none() {
        return;
    }
    let nproc = setup.max_processes.map(|v| v as libc::rlim_t);
    let nofile = setup.fd_limit.map(|v| v as libc::rlim_t);
    let cgroup = setup
        .cgroup_procs
        .as_ref()
        .and_then(|p| CString::new(p.join("cgroup.procs").as_os_str().as_encoded_bytes()).ok());
    let gate_fds = gate.map(Gate::raw);
    // SAFETY: the closure runs in the child between fork and exec. It only
    // calls async-signal-safe functions (read, write, close, setrlimit, open,
    // getpid, _exit) on values captured by copy, and allocates nothing.
    unsafe {
        cmd.pre_exec(move || {
            if let Some((pid_read, pid_write, go_read, go_write)) = gate_fds {
                libc::close(pid_read);
                libc::close(go_write);
                let mut buf = [0u8; 21];
                let len = format_pid(libc::getpid() as u32, &mut buf);
                buf[len] = b'\n';
                libc::write(pid_write, buf.as_ptr().cast(), len + 1);
                libc::close(pid_write);
                let mut byte = 0u8;
                loop {
                    let n = libc::read(go_read, (&mut byte as *mut u8).cast(), 1);
                    if n == 1 {
                        break;
                    }
                    let interrupted = std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR);
                    if n < 0 && interrupted {
                        continue;
                    }
                    // The parent closed the gate: do not run the target.
                    libc::_exit(126);
                }
                libc::close(go_read);
            }
            if let Some(v) = nproc {
                let lim = libc::rlimit {
                    rlim_cur: v,
                    rlim_max: v,
                };
                if libc::setrlimit(libc::RLIMIT_NPROC, &lim) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            if let Some(v) = nofile {
                let lim = libc::rlimit {
                    rlim_cur: v,
                    rlim_max: v,
                };
                if libc::setrlimit(libc::RLIMIT_NOFILE, &lim) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            if let Some(path) = &cgroup {
                let fd = libc::open(path.as_ptr(), libc::O_WRONLY);
                if fd < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let mut buf = [0u8; 20];
                let len = format_pid(libc::getpid() as u32, &mut buf);
                let written = libc::write(fd, buf.as_ptr().cast(), len);
                libc::close(fd);
                if written < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

/// Decimal digits of `pid` into `buf` without allocating; returns the length.
fn format_pid(mut pid: u32, buf: &mut [u8]) -> usize {
    let mut tmp = [0u8; 20];
    let mut n = 0;
    loop {
        tmp[n] = b'0' + (pid % 10) as u8;
        n += 1;
        pid /= 10;
        if pid == 0 {
            break;
        }
    }
    for i in 0..n {
        buf[i] = tmp[n - 1 - i];
    }
    n
}

/// Keep sysinfo from moving this process's open-file limit.
///
/// The first time sysinfo scans processes on Linux it raises the soft
/// `RLIMIT_NOFILE` to the hard limit, so it can keep `/proc` files open
/// between scans. Morph reports that limit in a capture and children inherit
/// it, so it has to stay where the user set it: tell sysinfo to keep no files
/// open, then put the soft limit back. Runs once per process.
pub(crate) fn leave_fd_limit_alone() {
    #[cfg(target_os = "linux")]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let before = rlimit::Resource::NOFILE.get();
            sysinfo::set_open_files_limit(0);
            if let Ok((soft, hard)) = before {
                let _ = rlimit::Resource::NOFILE.set(soft, hard);
            }
        });
    }
}

/// Every live descendant of `root`, from one process-table snapshot.
fn descendants(root: u32) -> Vec<u32> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    leave_fd_limit_alone();
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let mut out = Vec::new();
    let mut frontier = vec![root];
    while let Some(p) = frontier.pop() {
        for (pid, proc_) in sys.processes() {
            if proc_.parent().map(|pp| pp.as_u32()) == Some(p) {
                out.push(pid.as_u32());
                frontier.push(pid.as_u32());
            }
        }
    }
    out
}

fn alive(pid: u32) -> bool {
    kill(Pid::from_raw(pid as i32), None).is_ok()
}

/// Terminate `pid` and every descendant: SIGTERM to the process group and to
/// anything that left it, a grace period, then SIGKILL.
pub fn kill_tree(pid: u32, grace: Duration) {
    let desc = descendants(pid);
    let signal_all = |sig: Signal| {
        let _ = killpg(Pid::from_raw(pid as i32), sig);
        for d in &desc {
            let _ = kill(Pid::from_raw(*d as i32), sig);
        }
    };
    signal_all(Signal::SIGTERM);
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        if !alive(pid) && desc.iter().all(|d| !alive(*d)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    signal_all(Signal::SIGKILL);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_digits() {
        let mut b = [0u8; 20];
        let n = format_pid(40213, &mut b);
        assert_eq!(&b[..n], b"40213");
        let n = format_pid(0, &mut b);
        assert_eq!(&b[..n], b"0");
    }
}
