//! Anytime-valid evidence that a condition makes an application fail more often.
//!
//! A fixed-size Fisher test is only honest if nobody looks before the last
//! trial. Morph's console is a live view, so it uses an e-process instead: a
//! non-negative supermartingale with expectation 1 under the null. By Ville's
//! inequality `P_H0(E_t >= 1/alpha for some t) <= alpha`, so rejecting the
//! moment the e-value reaches `1/alpha` controls the type-I error at every
//! stopping time.
//!
//! Trials run in matched pairs (one baseline, one treatment). Under the null a
//! discordant pair, where exactly one arm failed, is equally likely either way
//! round, so "which arm failed" is a fair coin. Against it Morph runs Robbins'
//! Beta-mixture likelihood ratio. With `k` treatment-failed pairs among `m`
//! discordant ones and a Beta(a, b) mixture:
//!
//! ```text
//! E_m = 2^m * B(a + k, b + m - k) / B(a, b)
//! ```
//!
//! The one-sided version restricts the mixture to `q >= 1/2`.

use crate::special::{beta_inc, ln_beta};

/// The uniform mixture over `q`, Robbins' classic choice.
pub const DEFAULT_PRIOR: (f64, f64) = (1.0, 1.0);

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EvidenceError {
    #[error("need 0 <= treatment_worse <= discordant, got {0}, {1}")]
    Counts(u32, u32),
    #[error("prior parameters must be positive")]
    Prior,
    #[error("alpha must be in (0, 1)")]
    Alpha,
}

/// Natural log of the e-value after `discordant` discordant pairs, of which
/// `treatment_worse` were "treatment failed, baseline passed". Exact for any
/// count; `0.0` (E = 1) before any discordant pair.
pub fn log_e_value(
    treatment_worse: u32,
    discordant: u32,
    one_sided: bool,
    prior: (f64, f64),
) -> Result<f64, EvidenceError> {
    let (k, m) = (treatment_worse, discordant);
    if k > m {
        return Err(EvidenceError::Counts(k, m));
    }
    if m == 0 {
        return Ok(0.0);
    }
    let (a, b) = prior;
    if a <= 0.0 || b <= 0.0 {
        return Err(EvidenceError::Prior);
    }
    let (kf, mf) = (f64::from(k), f64::from(m));
    let mut log_e = mf * std::f64::consts::LN_2 + ln_beta(a + kf, b + mf - kf) - ln_beta(a, b);
    if one_sided {
        // Tail masses through 1 - I_x(a, b) = I_{1-x}(b, a), so nothing
        // underflows for moderate m.
        let tail_post = beta_inc(b + mf - kf, a + kf, 0.5);
        let tail_prior = beta_inc(b, a, 0.5);
        if tail_post <= 0.0 {
            return Ok(f64::NEG_INFINITY);
        }
        log_e += tail_post.ln() - tail_prior.ln();
    }
    Ok(log_e)
}

/// An anytime-valid p-value: `min(1, 1/E)`.
pub fn anytime_p_value(e: f64) -> f64 {
    if e <= 0.0 {
        1.0
    } else {
        (1.0 / e).min(1.0)
    }
}

/// Running evidence for one treatment against its interleaved baseline.
#[derive(Debug, Clone, PartialEq)]
pub struct PairedEvidence {
    pub label: String,
    pub one_sided: bool,
    pub prior: (f64, f64),
    pub pairs: u32,
    pub discordant: u32,
    /// Treatment failed, baseline passed.
    pub treatment_worse: u32,
    /// Baseline failed, treatment passed.
    pub baseline_worse: u32,
    pub both_failed: u32,
    pub both_passed: u32,
    pub log_e: f64,
}

impl PairedEvidence {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            one_sided: true,
            prior: DEFAULT_PRIOR,
            pairs: 0,
            discordant: 0,
            treatment_worse: 0,
            baseline_worse: 0,
            both_failed: 0,
            both_passed: 0,
            log_e: 0.0,
        }
    }

    /// Record one matched pair and return the new e-value.
    pub fn update(&mut self, baseline_passed: bool, treatment_passed: bool) -> f64 {
        self.pairs += 1;
        match (baseline_passed, treatment_passed) {
            (true, false) => {
                self.discordant += 1;
                self.treatment_worse += 1;
            }
            (false, true) => {
                self.discordant += 1;
                self.baseline_worse += 1;
            }
            (true, true) => self.both_passed += 1,
            (false, false) => self.both_failed += 1,
        }
        self.log_e = log_e_value(self.treatment_worse, self.discordant, self.one_sided, self.prior)
            .expect("counts are consistent by construction");
        self.e_value()
    }

    pub fn e_value(&self) -> f64 {
        if self.log_e > f64::NEG_INFINITY {
            self.log_e.exp()
        } else {
            0.0
        }
    }

    /// Evidence in decibans-friendly units: 1.3 means E = 20.
    pub fn log10_e(&self) -> f64 {
        if self.log_e > f64::NEG_INFINITY {
            self.log_e / std::f64::consts::LN_10
        } else {
            f64::NEG_INFINITY
        }
    }

    pub fn anytime_p(&self) -> f64 {
        anytime_p_value(self.e_value())
    }

    /// E-value needed to reject when `hypotheses` conditions share one alpha
    /// (a Bonferroni split keeps the family-wise error at alpha).
    pub fn threshold(alpha: f64, hypotheses: usize) -> Result<f64, EvidenceError> {
        if !(alpha > 0.0 && alpha < 1.0) {
            return Err(EvidenceError::Alpha);
        }
        Ok(hypotheses.max(1) as f64 / alpha)
    }

    pub fn decisive(&self, alpha: f64, hypotheses: usize) -> bool {
        Self::threshold(alpha, hypotheses).is_ok_and(|t| self.e_value() >= t)
    }
}
