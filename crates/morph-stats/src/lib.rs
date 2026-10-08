//! Morph's statistics.
//!
//! Pure functions: no IO, no clock. Every result is checked against the
//! Python implementation's recorded output in `fixtures/golden/`.

pub mod anytime;
pub mod boundary;
pub mod classify;
pub mod comparison;
pub mod interaction;
pub mod special;

pub use anytime::{anytime_p_value, log_e_value, EvidenceError, PairedEvidence, DEFAULT_PRIOR};
pub use boundary::{BoundaryPosterior, HypothesisMass};
pub use classify::{baseline_is_internally_flaky, classify_failure};
pub use comparison::{
    apply_holm, compare_failure_rates, holm_adjust, minimum_trials_for_significance,
    newcombe_risk_difference_ci, wilson_interval, CompareError, SIGNIFICANCE_LEVEL,
};
pub use interaction::{interaction_probability, INTERACTION_DRAWS};
