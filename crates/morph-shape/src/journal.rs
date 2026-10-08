//! The user-level record of native side effects (`~/.morph/state/shaping.json`).
//!
//! `finally` does not run on SIGKILL or a pulled plug. Every change Morph
//! makes without the helper (a write to a delegated cgroup) is recorded here
//! before it is applied and removed after it is reverted, so `morph doctor`
//! can undo what a dead process left. The format is the Python
//! implementation's, so leftovers from either can be cleaned by both.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Restore {
    pub path: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateEntry {
    pub id: String,
    /// `tc`, `dnctl` or `cgroup`.
    pub kind: String,
    #[serde(default)]
    pub detail: String,
    /// An argv that reverts the change.
    #[serde(default)]
    pub undo: Option<Vec<String>>,
    /// A value to write back to a file to revert the change.
    #[serde(default)]
    pub restore: Option<Restore>,
    pub pid: u32,
    #[serde(default)]
    pub created: f64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    entries: Vec<StateEntry>,
}

/// `~/.morph/state`, or `MORPH_STATE_DIR`.
pub fn state_dir() -> PathBuf {
    if let Ok(d) = std::env::var("MORPH_STATE_DIR") {
        return PathBuf::from(d);
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".morph")
        .join("state")
}

pub fn state_file(base: &Path) -> PathBuf {
    base.join("shaping.json")
}

fn read(base: &Path) -> Vec<StateEntry> {
    std::fs::read_to_string(state_file(base))
        .ok()
        .and_then(|t| serde_json::from_str::<File>(&t).ok())
        .map(|f| f.entries)
        .unwrap_or_default()
}

fn write(base: &Path, entries: &[StateEntry]) {
    let path = state_file(base);
    let _ = std::fs::create_dir_all(base);
    if entries.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let tmp = path.with_extension("tmp");
    let body = serde_json::to_string_pretty(&File {
        entries: entries.to_vec(),
    })
    .expect("entries serialise");
    // Write, flush to disk, then rename: a crash leaves the old or the new
    // file, never half of one. A journal we cannot write never blocks a run.
    let ok = std::fs::File::create(&tmp)
        .and_then(|mut f| {
            std::io::Write::write_all(&mut f, body.as_bytes())?;
            f.sync_all()
        })
        .is_ok();
    if ok {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Append an entry. Call before applying the side effect.
pub fn record(
    base: &Path,
    kind: &str,
    detail: String,
    undo: Option<Vec<String>>,
    restore: Option<Restore>,
) -> StateEntry {
    let entry = StateEntry {
        id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(),
        kind: kind.into(),
        detail,
        undo,
        restore,
        pid: std::process::id(),
        created: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0),
    };
    let mut all = read(base);
    all.push(entry.clone());
    write(base, &all);
    entry
}

/// Remove an entry. Call after reverting the side effect.
pub fn forget(base: &Path, id: &str) {
    let all: Vec<StateEntry> = read(base).into_iter().filter(|e| e.id != id).collect();
    write(base, &all);
}

/// Every recorded change not yet reverted, this process's or a dead one's.
pub fn pending(base: &Path) -> Vec<StateEntry> {
    read(base)
}

fn pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    {
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None).is_ok()
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// Entries whose owner no longer exists: leftovers from a crash.
pub fn stale(base: &Path) -> Vec<StateEntry> {
    read(base).into_iter().filter(|e| !pid_alive(e.pid)).collect()
}

fn revert(entry: &StateEntry) -> bool {
    let mut ok = true;
    if let Some(r) = &entry.restore {
        ok &= std::fs::write(&r.path, &r.value).is_ok();
    }
    if let Some(argv) = entry.undo.as_ref().filter(|a| !a.is_empty()) {
        ok &= std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .is_ok_and(|o| o.status.success());
    }
    ok
}

/// Revert every stale entry and forget it whether or not the revert worked:
/// a rule already gone (the box rebooted) fails to delete, and keeping it
/// would make every later `doctor` report the same ghost.
pub fn cleanup_stale(base: &Path) -> Vec<(StateEntry, bool)> {
    stale(base)
        .into_iter()
        .map(|e| {
            let ok = revert(&e);
            forget(base, &e.id);
            (e, ok)
        })
        .collect()
}

/// Human-readable lines for `morph doctor`.
pub fn describe(base: &Path) -> Vec<String> {
    read(base)
        .into_iter()
        .map(|e| {
            let owner = if e.pid == std::process::id() {
                "this process".to_string()
            } else if pid_alive(e.pid) {
                format!("pid {}", e.pid)
            } else {
                format!("pid {} (dead)", e.pid)
            };
            format!("{}: {} [{owner}]", e.kind, e.detail)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_forget_and_clean_up_a_dead_owner() {
        let dir = std::env::temp_dir().join(format!("morph-journal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let target = dir.join("value.txt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&target, "limited").unwrap();
        let e = record(
            &dir,
            "cgroup",
            "test".into(),
            None,
            Some(Restore {
                path: target.display().to_string(),
                value: "max".into(),
            }),
        );
        assert_eq!(pending(&dir).len(), 1);
        assert!(stale(&dir).is_empty(), "our own entry is not stale");
        forget(&dir, &e.id);
        assert!(pending(&dir).is_empty());
        assert!(!state_file(&dir).exists());

        // A dead owner's entry is reverted by cleanup.
        let mut all = vec![record(
            &dir,
            "cgroup",
            "dead".into(),
            None,
            Some(Restore {
                path: target.display().to_string(),
                value: "max".into(),
            }),
        )];
        all[0].pid = 999_999;
        write(&dir, &all);
        let cleaned = cleanup_stale(&dir);
        assert_eq!(cleaned.len(), 1);
        assert!(cleaned[0].1);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "max");
        assert!(pending(&dir).is_empty());
    }
}
