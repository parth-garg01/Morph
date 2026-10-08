//! Background jobs the daemon can cancel, and shutdown safety.
//!
//! Each trial cleans up its own conditions, so a job that stops between
//! trials leaves nothing behind; the helper reverts anything still applied
//! when this process exits.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::experiments::StopFlag;

pub struct Job {
    pub id: String,
    /// `experiment` or `threshold`.
    pub kind: String,
    pub stop: StopFlag,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl Job {
    pub fn running(&self) -> bool {
        self.handle
            .lock()
            .ok()
            .and_then(|h| h.as_ref().map(|h| !h.is_finished()))
            .unwrap_or(false)
    }
}

#[derive(Default)]
pub struct JobRegistry {
    jobs: Mutex<HashMap<String, Arc<Job>>>,
}

impl JobRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create(&self, id: &str, kind: &str) -> Arc<Job> {
        let job = Arc::new(Job {
            id: id.into(),
            kind: kind.into(),
            stop: Arc::new(AtomicBool::new(false)),
            handle: Mutex::new(None),
        });
        self.jobs
            .lock()
            .expect("jobs lock")
            .insert(id.into(), job.clone());
        job
    }

    pub fn start(&self, job: &Arc<Job>, work: impl FnOnce() + Send + 'static) {
        let handle = std::thread::Builder::new()
            .name(format!("{}-{}", job.kind, job.id))
            .spawn(work)
            .expect("spawn job thread");
        *job.handle.lock().expect("job lock") = Some(handle);
    }

    pub fn get(&self, id: &str) -> Option<Arc<Job>> {
        self.jobs.lock().ok()?.get(id).cloned()
    }

    pub fn running(&self) -> Vec<Arc<Job>> {
        self.jobs
            .lock()
            .map(|j| j.values().filter(|j| j.running()).cloned().collect())
            .unwrap_or_default()
    }

    /// Ask a job to stop between trials; false when unknown or finished.
    pub fn cancel(&self, id: &str) -> bool {
        match self.get(id) {
            Some(job) if job.running() => {
                job.stop.store(true, Ordering::Relaxed);
                true
            }
            _ => false,
        }
    }

    pub fn forget(&self, id: &str) {
        if let Ok(mut j) = self.jobs.lock() {
            j.remove(id);
        }
    }

    /// Stop every running job and wait for them up to `timeout`.
    pub fn shutdown(&self, timeout: Duration) {
        let jobs = self.running();
        for job in &jobs {
            job.stop.store(true, Ordering::Relaxed);
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline && jobs.iter().any(|j| j.running()) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = morph_shape::journal::cleanup_stale(&morph_shape::journal::state_dir());
    }
}
