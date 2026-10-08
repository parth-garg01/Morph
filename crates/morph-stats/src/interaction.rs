//! The 2x2 interaction contrast.
//!
//! The posterior probability that the design is super-additive,
//! `p_both - p_a - p_b + p_neither > 0`, under independent Jeffreys
//! Beta(f + 1/2, n - f + 1/2) posteriors for the four cell rates (Rothman's
//! additive-interaction contrast), estimated by Monte Carlo.

use morph_types::TrialBatch;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use rand_distr::{Beta, Distribution};

pub const INTERACTION_DRAWS: usize = 20_000;

/// Values near 0.5 mean "no evidence either way"; near 1, the combination
/// fails more than the separate effects would add up to.
pub fn interaction_probability(
    neither: &TrialBatch,
    a_only: &TrialBatch,
    b_only: &TrialBatch,
    both: &TrialBatch,
    draws: usize,
    seed: u64,
) -> f64 {
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let beta = |b: &TrialBatch| {
        Beta::new(
            f64::from(b.failures) + 0.5,
            f64::from(b.total_runs - b.failures) + 0.5,
        )
        .expect("Jeffreys parameters are positive")
    };
    let (bn, ba, bb, bab) = (beta(neither), beta(a_only), beta(b_only), beta(both));
    // Draw each cell's whole sample in turn, as the reference implementation did.
    let mut cells = [
        vec![0.0; draws],
        vec![0.0; draws],
        vec![0.0; draws],
        vec![0.0; draws],
    ];
    for (cell, dist) in cells.iter_mut().zip([&bab, &ba, &bb, &bn]) {
        for v in cell.iter_mut() {
            *v = dist.sample(&mut rng);
        }
    }
    let positive = (0..draws)
        .filter(|&i| cells[0][i] - cells[1][i] - cells[2][i] + cells[3][i] > 0.0)
        .count();
    positive as f64 / draws as f64
}
