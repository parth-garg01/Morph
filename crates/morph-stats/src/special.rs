//! Special functions and exact distributions the tests are built on.

use statrs::distribution::{ContinuousCDF, Normal};
use statrs::function::{beta, gamma::ln_gamma};

/// `ln B(a, b)`.
pub fn ln_beta(a: f64, b: f64) -> f64 {
    beta::ln_beta(a, b)
}

/// The regularised incomplete beta function `I_x(a, b)`.
pub fn beta_inc(a: f64, b: f64, x: f64) -> f64 {
    beta::beta_reg(a, b, x)
}

/// The standard normal quantile (scipy's `norm.ppf`).
pub fn normal_ppf(p: f64) -> f64 {
    Normal::new(0.0, 1.0).expect("standard normal").inverse_cdf(p)
}

fn ln_choose(n: u64, k: u64) -> f64 {
    ln_gamma(n as f64 + 1.0) - ln_gamma(k as f64 + 1.0) - ln_gamma((n - k) as f64 + 1.0)
}

fn choose_exact(n: u64, k: u64) -> Option<u128> {
    let k = k.min(n - k);
    let mut c: u128 = 1;
    for i in 0..k {
        c = c.checked_mul(u128::from(n - i))? / u128::from(i + 1);
    }
    Some(c)
}

fn hypergeom_cdf_exact(lo: u64, x: u64, total: u64, successes: u64, draws: u64) -> Option<f64> {
    let denom = choose_exact(total, draws)?;
    let mut num: u128 = 0;
    for k in lo..=x {
        let term = choose_exact(successes, k)?.checked_mul(choose_exact(total - successes, draws - k)?)?;
        num = num.checked_add(term)?;
    }
    Some(num as f64 / denom as f64)
}

/// `P(X <= x)` for a hypergeometric variable: `total` items, `successes` of
/// them marked, `draws` taken without replacement. Exact (one rounding) while
/// the binomials fit in 128 bits, log-space beyond that, so a p-value of
/// exactly `alpha` is never pushed below it by summation error.
pub fn hypergeom_cdf(x: i64, total: u64, successes: u64, draws: u64) -> f64 {
    let lo = (draws + successes).saturating_sub(total) as i64;
    let hi = draws.min(successes) as i64;
    if x < lo {
        return 0.0;
    }
    if x >= hi {
        return 1.0;
    }
    if let Some(p) = hypergeom_cdf_exact(lo as u64, x as u64, total, successes, draws) {
        return p.clamp(0.0, 1.0);
    }
    let denom = ln_choose(total, draws);
    let mut sum = 0.0;
    for k in lo..=x {
        let k = k as u64;
        sum += (ln_choose(successes, k) + ln_choose(total - successes, draws - k) - denom).exp();
    }
    sum.clamp(0.0, 1.0)
}

/// One-sided Fisher exact tests on the 2x2 table `[[a, b], [c, d]]`, as
/// scipy's `fisher_exact(..., alternative="greater")` and `"less"` compute
/// them. A zero row or column sum gives p = 1 for both.
pub fn fisher_one_sided(a: u64, b: u64, c: u64, d: u64) -> (f64, f64) {
    let (row0, row1, col0, col1) = (a + b, c + d, a + c, b + d);
    if row0 == 0 || row1 == 0 || col0 == 0 || col1 == 0 {
        return (1.0, 1.0);
    }
    let n = row0 + row1;
    let less = hypergeom_cdf(a as i64, n, row0, col0);
    let greater = hypergeom_cdf(b as i64, n, row0, col1);
    (greater, less)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values() {
        // scipy: fisher_exact([[4, 1], [0, 5]], "greater") -> 0.0238095...
        let (g, l) = fisher_one_sided(4, 1, 0, 5);
        assert!((g - 0.023_809_523_809_523_8).abs() < 1e-12);
        assert!((l - 1.0).abs() < 1e-12);
        assert!((normal_ppf(0.975) - 1.959_963_984_540_054).abs() < 1e-9);
        assert!((beta_inc(2.0, 3.0, 0.5) - 0.6875).abs() < 1e-12);
    }
}
