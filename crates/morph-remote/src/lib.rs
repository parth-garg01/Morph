//! Running on another machine when this one cannot honour a profile.
//!
//! Dispatch is always explicit (`morph run --cloud`): a configured worker
//! never changes a plain local run, and a worker that is down never degrades
//! into a silent local run.

pub mod capability;
pub mod worker;

use std::path::PathBuf;

use morph_runtime::{Controller, RunSpec};
use morph_types::{CloudConfig, EnvironmentProfile, RunResult};
use serde::Serialize;

pub use capability::{assess_locally, HostCapability, Shortfall};
pub use worker::{RemoteWorker, WorkerInfo, WorkerUnavailable};

/// The host cannot satisfy the profile and no worker can take it. An error,
/// never a degraded run: evidence about the wrong environment is worse than
/// none.
#[derive(Debug, Clone, thiserror::Error)]
#[error("NOT_REPRODUCIBLE_LOCALLY: {}. {reason}", .capability.summary())]
pub struct NotReproducibleAnywhere {
    pub capability: HostCapability,
    pub reason: String,
}

/// Where a run went, and why.
#[derive(Debug, Clone, Serialize)]
pub struct RunPlacement {
    /// `local` or `cloud`.
    pub location: String,
    pub capability: HostCapability,
    pub worker_target: Option<String>,
}

impl RunPlacement {
    pub fn summary(&self) -> String {
        if self.location == "local" {
            "ran on this host".into()
        } else {
            format!(
                "routed to {}: {}",
                self.worker_target.clone().unwrap_or_default(),
                self.capability.summary()
            )
        }
    }
}

/// Run on whichever machine can honour `profile`: here when it fits, else on
/// the worker when `allow_cloud` and one is configured. `cwd` applies to a
/// local run only; the worker uses its own checkout.
pub fn run_anywhere(
    profile: &EnvironmentProfile,
    command: &str,
    timeout: f64,
    cloud: Option<&CloudConfig>,
    controller: &Controller,
    allow_cloud: bool,
    cwd: Option<PathBuf>,
) -> Result<(RunResult, RunPlacement), NotReproducibleAnywhere> {
    let capability = assess_locally(profile);
    if capability.reproducible_locally() {
        let spec = RunSpec {
            cwd,
            ..RunSpec::new(command, timeout)
        };
        let result = controller.run(profile, &spec);
        return Ok((
            result,
            RunPlacement {
                location: "local".into(),
                capability,
                worker_target: None,
            },
        ));
    }
    if !allow_cloud {
        return Err(NotReproducibleAnywhere {
            capability,
            reason: "Cloud routing was not permitted for this run.".into(),
        });
    }
    let worker = RemoteWorker::new(cloud);
    if !worker.configured() {
        return Err(NotReproducibleAnywhere {
            capability,
            reason: "No worker is configured. Set cloud.host in morph.yaml, or MORPH_CLOUD_HOST in the environment.".into(),
        });
    }
    match worker.run(profile, command, timeout) {
        Ok(result) => {
            let target = worker.target().ok();
            Ok((
                result,
                RunPlacement {
                    location: "cloud".into(),
                    capability,
                    worker_target: target,
                },
            ))
        }
        Err(e) => Err(NotReproducibleAnywhere {
            capability,
            reason: format!("The worker could not run it: {e}"),
        }),
    }
}
