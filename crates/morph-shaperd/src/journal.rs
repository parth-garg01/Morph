//! The helper's journal: every change, written to disk before it is made.
//!
//! The file lives in a root-only directory (`/run/morph` on Linux,
//! `/var/run/morph` on macOS), so it is cleared by a reboot, which also
//! clears every qdisc, pf rule and cgroup it could describe. Writes go to a
//! temporary file that is fsynced and renamed into place, under an exclusive
//! lock, so two helpers never interleave.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How to undo one change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Undo {
    /// `tc qdisc del dev <iface> root`
    TcRoot { iface: String },
    /// Flush the pf anchor, delete the dummynet pipe, release the pf token.
    Dummynet {
        anchor: String,
        pipe: u32,
        token: Option<String>,
    },
    /// Kill what is left in the cgroup and remove it.
    Cgroup { path: String },
}

impl Undo {
    pub fn is_network(&self) -> bool {
        matches!(self, Undo::TcRoot { .. } | Undo::Dummynet { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub run_id: String,
    pub detail: String,
    pub undo: Undo,
    /// The helper process that made the change.
    pub owner_pid: u32,
    /// Seconds since the epoch.
    pub created: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Doc {
    version: u32,
    entries: Vec<Entry>,
}

pub struct Journal {
    dir: PathBuf,
}

/// An exclusive lock on the journal, held for one read-modify-write.
pub struct Locked<'a> {
    journal: &'a Journal,
    _lock: Flock,
    pub entries: Vec<Entry>,
}

#[cfg(unix)]
type Flock = nix::fcntl::Flock<File>;
#[cfg(not(unix))]
type Flock = File;

impl Journal {
    pub fn new(dir: impl Into<PathBuf>) -> std::io::Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(Self { dir })
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join("shaperd.json")
    }

    fn lock_file(&self) -> std::io::Result<Flock> {
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join("shaperd.lock"))?;
        #[cfg(unix)]
        {
            nix::fcntl::Flock::lock(f, nix::fcntl::FlockArg::LockExclusive)
                .map_err(|(_, e)| std::io::Error::from(e))
        }
        #[cfg(not(unix))]
        {
            Ok(f)
        }
    }

    /// Lock and read.
    pub fn lock(&self) -> std::io::Result<Locked<'_>> {
        let lock = self.lock_file()?;
        let entries = read(&self.path());
        Ok(Locked {
            journal: self,
            _lock: lock,
            entries,
        })
    }

    pub fn entries(&self) -> Vec<Entry> {
        read(&self.path())
    }
}

fn read(path: &Path) -> Vec<Entry> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Doc>(&t).ok())
        .map(|d| d.entries)
        .unwrap_or_default()
}

impl Locked<'_> {
    /// Write the entries back: temp file, fsync, rename, fsync the directory.
    pub fn save(&self) -> std::io::Result<()> {
        let path = self.journal.path();
        if self.entries.is_empty() {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            return Ok(());
        }
        let tmp = path.with_extension("tmp");
        let body = serde_json::to_vec_pretty(&Doc {
            version: 1,
            entries: self.entries.clone(),
        })
        .map_err(std::io::Error::other)?;
        let mut f = File::create(&tmp)?;
        f.write_all(&body)?;
        f.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        if let Ok(d) = File::open(&self.journal.dir) {
            let _ = d.sync_all();
        }
        Ok(())
    }
}
