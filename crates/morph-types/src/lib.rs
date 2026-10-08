//! Morph's data contract.
//!
//! These types are the JSON the CLI prints with `--json`, the daemon serves,
//! the dashboard renders and regression bundles store. Field names, defaults
//! and enum spellings match the Python implementation (tag `python-final`)
//! exactly; `fixtures/golden/` holds its recorded output.

pub mod events;
pub mod profile;
pub mod pyfmt;
pub mod records;
pub mod results;
pub mod telemetry;

pub use events::{EventKind, TrialEvent};
pub use profile::{
    canonical_json, is_iana_timezone, number, CpuInfo, EnvironmentProfile, FieldStatus, FilesystemInfo,
    LocaleInfo, MemoryInfo, NetworkInfo, OsInfo, ProcessInfo, ProfileError, ProfileField,
};
pub use records::{
    parameter_catalog, AdaptersConfig, CloudConfig, GithubConfig, MorphConfig, ParameterMetadata,
    ProjectInfo, RegressionArtifact, ReplayResult,
};
pub use results::{
    Classification, ComparisonMethod, ComparisonResult, DosePoint, EffectLabel, ExperimentConfig,
    ExperimentResult, PosteriorPoint, SearchPoint, ThresholdMethod, ThresholdOutcome, ThresholdResult,
    TrialBatch,
};
pub use telemetry::{new_run_id, now_iso, Fidelity, FidelityEntry, RunResult, TelemetryData};

/// The Morph version every result is stamped with.
pub const MORPH_VERSION: &str = env!("CARGO_PKG_VERSION");
