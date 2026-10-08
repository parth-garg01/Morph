//! The posterior behind probabilistic bisection.
//!
//! Horstein's probabilistic bisection (1963), whose geometric convergence with
//! a noisy oracle was proved by Waeber, Frazier and Henderson (2013), keeps a
//! posterior over where the boundary is and probes at its median. The response
//! model is QUEST's logistic dose-response curve (Watson and Pelli 1983):
//!
//! ```text
//! P(fail | x) = floor + (ceiling - floor) * sigmoid((x - theta) / scale)
//! ```
//!
//! The posterior ranges over a grid of `(theta, floor, ceiling)` triples, so
//! how flaky the app is gets learned from the same trials. Two extra
//! hypotheses, "never fails in range" and "always fails in range", stop the
//! search from fabricating a boundary.

use morph_types::{DosePoint, PosteriorPoint};

pub const FLOORS: [f64; 2] = [0.02, 0.10];
pub const CEILINGS: [f64; 3] = [0.60, 0.85, 0.98];
/// Prior mass on "never fails here", and again on "always fails".
pub const NO_BOUNDARY_PRIOR: f64 = 0.10;

/// `n` evenly spaced points from `low` to `high`, as numpy's `linspace`.
pub fn linspace(low: f64, high: f64, n: usize) -> Vec<f64> {
    if n == 1 {
        return vec![low];
    }
    let step = (high - low) / (n - 1) as f64;
    let mut v: Vec<f64> = (0..n).map(|i| i as f64 * step + low).collect();
    v[n - 1] = high;
    v
}

fn ln_clip(x: f64) -> f64 {
    x.clamp(1e-12, 1.0).ln()
}

/// Posterior masses on the three top-level hypotheses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HypothesisMass {
    pub boundary_in_range: f64,
    pub never_fails: f64,
    pub always_fails: f64,
}

/// Posterior over the boundary location on a grid, marginalised over the
/// nuisance floor and ceiling, plus the two no-boundary hypotheses.
#[derive(Debug, Clone)]
pub struct BoundaryPosterior {
    pub low: f64,
    pub high: f64,
    pub scale: f64,
    pub theta: Vec<f64>,
    /// Log posterior, laid out `[theta][floor][ceiling]`.
    log_post: Vec<f64>,
    log_never: [f64; 2],
    log_always: [f64; 3],
    pub observations: Vec<(f64, bool)>,
}

impl BoundaryPosterior {
    pub fn new(low: f64, high: f64, grid_size: usize) -> Self {
        assert!(high > low, "high must exceed low");
        let theta = linspace(low, high, grid_size);
        let (t, f, c) = (grid_size, FLOORS.len(), CEILINGS.len());
        let in_range = 1.0 - 2.0 * NO_BOUNDARY_PRIOR;
        Self {
            low,
            high,
            scale: (high - low) / 25.0,
            theta,
            log_post: vec![(in_range / (t * f * c) as f64).ln(); t * f * c],
            log_never: [(NO_BOUNDARY_PRIOR / f as f64).ln(); 2],
            log_always: [(NO_BOUNDARY_PRIOR / c as f64).ln(); 3],
            observations: Vec::new(),
        }
    }

    fn sigmoid(&self, x: f64, theta: f64) -> f64 {
        let z = ((x - theta) / self.scale).clamp(-60.0, 60.0);
        1.0 / (1.0 + (-z).exp())
    }

    /// Fold one trial at `x` into the posterior.
    pub fn update(&mut self, x: f64, failed: bool) {
        let mut i = 0;
        for &theta in &self.theta {
            let sig = self.sigmoid(x, theta);
            for fl in FLOORS {
                for ce in CEILINGS {
                    let p = fl + (ce - fl) * sig;
                    self.log_post[i] += ln_clip(if failed { p } else { 1.0 - p });
                    i += 1;
                }
            }
        }
        for (j, fl) in FLOORS.iter().enumerate() {
            self.log_never[j] += ln_clip(if failed { *fl } else { 1.0 - fl });
        }
        for (j, ce) in CEILINGS.iter().enumerate() {
            self.log_always[j] += ln_clip(if failed { *ce } else { 1.0 - ce });
        }
        self.observations.push((x, failed));
    }

    fn normaliser(&self) -> f64 {
        let all = self
            .log_post
            .iter()
            .chain(&self.log_never)
            .chain(&self.log_always);
        let m = all.clone().copied().fold(f64::NEG_INFINITY, f64::max);
        m + all.map(|v| (v - m).exp()).sum::<f64>().ln()
    }

    pub fn probabilities(&self) -> HypothesisMass {
        let z = self.normaliser();
        HypothesisMass {
            boundary_in_range: self.log_post.iter().map(|v| (v - z).exp()).sum(),
            never_fails: self.log_never.iter().map(|v| (v - z).exp()).sum(),
            always_fails: self.log_always.iter().map(|v| (v - z).exp()).sum(),
        }
    }

    /// Normalised weights over the in-range grid.
    fn weights(&self) -> Vec<f64> {
        let m = self.log_post.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let w: Vec<f64> = self.log_post.iter().map(|v| (v - m).exp()).collect();
        let s: f64 = w.iter().sum();
        w.into_iter().map(|v| v / s).collect()
    }

    /// Marginal posterior over theta, given a boundary in range.
    pub fn density(&self) -> Vec<f64> {
        let fc = FLOORS.len() * CEILINGS.len();
        let m = self.log_post.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let w: Vec<f64> = self
            .log_post
            .chunks(fc)
            .map(|cell| cell.iter().map(|v| (v - m).exp()).sum::<f64>())
            .collect();
        let s: f64 = w.iter().sum();
        w.into_iter().map(|v| v / s).collect()
    }

    /// The smallest grid value whose cumulative mass reaches `q`.
    pub fn quantile(&self, q: f64) -> f64 {
        let mut cdf = 0.0;
        for (i, d) in self.density().into_iter().enumerate() {
            cdf += d;
            if cdf >= q {
                return self.theta[i];
            }
        }
        *self.theta.last().expect("non-empty grid")
    }

    pub fn median(&self) -> f64 {
        self.quantile(0.5)
    }

    pub fn credible_interval(&self, mass: f64) -> (f64, f64) {
        let tail = (1.0 - mass) / 2.0;
        (self.quantile(tail), self.quantile(1.0 - tail))
    }

    /// Posterior-mean floor and ceiling: how flaky the app is.
    pub fn nuisance_estimate(&self) -> (f64, f64) {
        let w = self.weights();
        let (mut fl, mut ce) = (0.0, 0.0);
        let mut i = 0;
        for _ in &self.theta {
            for f in FLOORS {
                for c in CEILINGS {
                    fl += w[i] * f;
                    ce += w[i] * c;
                    i += 1;
                }
            }
        }
        (fl, ce)
    }

    /// Posterior-mean `P(fail | x)` along the range: the curve a UI draws.
    pub fn dose_response(&self, points: usize) -> Vec<DosePoint> {
        let w = self.weights();
        linspace(self.low, self.high, points)
            .into_iter()
            .map(|x| {
                let mut p_fail = 0.0;
                let mut i = 0;
                for &theta in &self.theta {
                    let sig = self.sigmoid(x, theta);
                    for fl in FLOORS {
                        for ce in CEILINGS {
                            p_fail += (fl + (ce - fl) * sig) * w[i];
                            i += 1;
                        }
                    }
                }
                DosePoint {
                    value: x,
                    failure_probability: p_fail,
                }
            })
            .collect()
    }

    pub fn posterior_points(&self) -> Vec<PosteriorPoint> {
        self.theta
            .iter()
            .zip(self.density())
            .map(|(&value, density)| PosteriorPoint { value, density })
            .collect()
    }
}
