//! What every handler shares.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use morph_service::defaults::MAX_CACHED_EXPERIMENTS;
use morph_service::JobRegistry;
use morph_types::ExperimentResult;

use crate::ws::WsManager;

/// Server options decided at startup.
#[derive(Debug, Clone, Default)]
pub struct ServeOptions {
    /// Extra browser origins for CORS.
    pub origins: Vec<String>,
    /// Extra Host header values (for a non-loopback bind).
    pub allowed_hosts: Vec<String>,
    /// The port the server binds, so its own origin is allowed.
    pub port: Option<u16>,
    /// A built dashboard to serve at `/` (index.html inside).
    pub dashboard_dir: Option<PathBuf>,
    /// Where saved profiles live (`.morph/profiles`).
    pub profiles_dir: PathBuf,
    /// Where regression bundles live (`.morph/regressions`).
    pub regressions_dir: PathBuf,
    /// Force the user-space proxy for every run (tests, CI).
    pub force_proxy: bool,
}

impl ServeOptions {
    pub fn new() -> Self {
        Self {
            profiles_dir: PathBuf::from(".morph/profiles"),
            regressions_dir: PathBuf::from(morph_regress::DEFAULT_DIR),
            ..Default::default()
        }
    }
}

pub struct AppState {
    pub opts: ServeOptions,
    pub jobs: JobRegistry,
    pub ws: WsManager,
    cache: Mutex<IndexMap<String, ExperimentResult>>,
}

pub type Shared = Arc<AppState>;

impl AppState {
    pub fn new(opts: ServeOptions) -> Shared {
        Arc::new(Self {
            opts,
            jobs: JobRegistry::new(),
            ws: WsManager::default(),
            cache: Mutex::new(IndexMap::new()),
        })
    }

    pub fn controller(&self) -> morph_runtime::Controller {
        morph_runtime::Controller::new(self.opts.force_proxy)
    }

    /// Keep a result, evicting the oldest beyond the cap (with its log and job).
    pub fn cache_put(&self, id: &str, result: ExperimentResult) {
        let evicted: Vec<String> = {
            let mut c = self.cache.lock().expect("cache lock");
            c.shift_remove(id);
            c.insert(id.into(), result);
            let mut out = Vec::new();
            while c.len() > MAX_CACHED_EXPERIMENTS {
                if let Some((old, _)) = c.shift_remove_index(0) {
                    out.push(old);
                }
            }
            out
        };
        for old in evicted {
            self.ws.drop_job(&old);
            self.jobs.forget(&old);
        }
    }

    pub fn cache_get(&self, id: &str) -> Option<ExperimentResult> {
        self.cache.lock().expect("cache lock").get(id).cloned()
    }

    pub fn cache_remove(&self, id: &str) {
        self.cache.lock().expect("cache lock").shift_remove(id);
    }

    pub fn cache_entries(&self) -> Vec<(String, ExperimentResult)> {
        self.cache
            .lock()
            .expect("cache lock")
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Open a job log, forgetting whatever the cap evicts.
    pub fn open_job(&self, id: &str) {
        for old in self.ws.open_log(id) {
            self.cache_remove(&old);
            self.jobs.forget(&old);
        }
    }
}
