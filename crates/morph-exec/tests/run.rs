//! The runner against real processes.

use std::time::{Duration, Instant};

use morph_exec::{run, ExecSpec};

fn spec(cmd: &str) -> ExecSpec {
    ExecSpec::new(cmd, Duration::from_secs(20))
}

#[cfg(unix)]
mod unix {
    use super::*;
    use morph_exec::run_with_hook;

    #[test]
    fn pass_fail_and_output() {
        let r = run(&spec("sh -c 'echo hello; echo oops >&2; exit 0'")).unwrap();
        assert!(r.passed);
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "hello\n");
        assert_eq!(r.stderr, "oops\n");
        assert!(!r.invalid);

        let r = run(&spec("sh -c 'echo \"ValueError: bad input\" >&2; exit 1'")).unwrap();
        assert!(!r.passed);
        assert_eq!(r.error_type.as_deref(), Some("ValueError"));
        assert_eq!(r.error_message.as_deref(), Some("bad input"));
    }

    #[test]
    fn invalid_exit_codes_and_launch_failures() {
        let r = run(&spec("sh -c 'exit 2'")).unwrap();
        assert!(r.invalid && !r.passed);
        assert!(r.invalid_reason.unwrap().starts_with("exit 2"));

        let r = run(&spec("definitely-not-a-command-morph")).unwrap();
        assert_eq!(r.exit_code, 127);
        assert!(r.invalid);
        assert_eq!(r.error_type.as_deref(), Some("FileNotFoundError"));

        let r = run(&spec("echo 'unclosed")).unwrap();
        assert_eq!(r.exit_code, 2);
        assert!(r.invalid);
        assert!(run(&spec("   ")).is_err());
    }

    #[test]
    fn timeout_kills_the_whole_tree() {
        let marker = std::env::temp_dir().join(format!("morph-exec-tree-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let cmd = format!("sh -c '(sleep 3; touch {}) & sleep 30'", marker.display());
        let mut s = spec(&cmd);
        s.timeout = Duration::from_millis(500);
        let start = Instant::now();
        let r = run(&s).unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "took {:?}",
            start.elapsed()
        );
        assert_eq!(r.error_type.as_deref(), Some("TimeoutExpired"));
        assert_eq!(r.error_message.as_deref(), Some("Command timed out after 0.5s"));
        assert!(!r.passed && !r.invalid);
        assert_eq!(r.telemetry.unwrap().extra["timed_out"], true);
        // The backgrounded grandchild died with the group, so it never wrote.
        std::thread::sleep(Duration::from_secs(4));
        assert!(!marker.exists(), "grandchild survived the timeout");
    }

    #[test]
    fn env_cwd_and_fd_limit() {
        let mut s = spec("sh -c 'echo $MORPH_TEST_VAR; pwd; ulimit -n'");
        s.env_overrides
            .insert("MORPH_TEST_VAR".into(), Some("set-by-morph".into()));
        s.env_overrides.insert("HOME".into(), None);
        let dir = tempfile_dir();
        s.cwd = Some(dir.clone());
        s.fd_limit = Some(64);
        let r = run(&s).unwrap();
        let lines: Vec<&str> = r.stdout.lines().collect();
        assert_eq!(lines[0], "set-by-morph");
        assert_eq!(
            std::fs::canonicalize(lines[1]).unwrap(),
            std::fs::canonicalize(&dir).unwrap()
        );
        assert_eq!(lines[2], "64");
    }

    #[test]
    fn output_is_bounded_with_the_tail_kept() {
        let r = run(&spec("sh -c 'yes x | head -c 5000000; echo END'")).unwrap();
        assert!(r
            .stdout
            .starts_with("[... morph: output truncated, tail kept ...]"));
        assert!(r.stdout.ends_with("END\n"));
        assert!(r.stdout.chars().count() <= morph_exec::MAX_CAPTURE_CHARS + 64);
    }

    #[test]
    fn start_hook_runs_before_the_target() {
        let marker = std::env::temp_dir().join(format!("morph-exec-gate-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let cmd = format!("sh -c 'test -e {} && echo gated'", marker.display());
        let m = marker.clone();
        let mut hook = move |_pid: u32| {
            std::thread::sleep(Duration::from_millis(200));
            std::fs::write(&m, "x").map_err(|e| e.to_string())
        };
        let r = run_with_hook(&spec(&cmd), Some(&mut hook)).unwrap();
        assert_eq!(r.stdout, "gated\n", "{r:?}");
        let mut failing = |_pid: u32| Err("helper refused".to_string());
        let r = run_with_hook(&spec("sh -c 'echo never'"), Some(&mut failing)).unwrap();
        assert!(r.invalid);
        assert_eq!(r.stdout, "");
    }

    /// sysinfo raises the soft limit to the hard one on its first process
    /// scan. A run must leave it alone: captures report it and children
    /// inherit it. (Only meaningful where soft < hard, the usual case.)
    #[cfg(target_os = "linux")]
    #[test]
    fn a_run_leaves_the_open_file_limit_alone() {
        let before = rlimit::Resource::NOFILE.get().unwrap();
        // Long enough for the monitor thread to scan the process table.
        assert!(run(&spec("sleep 0.3")).unwrap().passed);
        assert_eq!(rlimit::Resource::NOFILE.get().unwrap(), before);
    }

    fn tempfile_dir() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("morph-exec-cwd-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }
}

#[cfg(windows)]
mod windows {
    use super::*;

    #[test]
    fn pass_fail_and_timeout() {
        let r = run(&spec("cmd /C echo hello")).unwrap();
        assert!(r.passed, "{r:?}");
        assert!(r.stdout.contains("hello"));
        let r = run(&spec("cmd /C exit 3")).unwrap();
        assert_eq!(r.exit_code, 3);
        let mut s = spec("cmd /C ping -n 30 127.0.0.1");
        s.timeout = Duration::from_millis(500);
        let start = Instant::now();
        let r = run(&s).unwrap();
        assert!(start.elapsed() < Duration::from_secs(10));
        assert_eq!(r.error_type.as_deref(), Some("TimeoutExpired"));
        let r = run(&spec("definitely-not-a-command-morph.exe")).unwrap();
        assert!(r.invalid);
    }
}
