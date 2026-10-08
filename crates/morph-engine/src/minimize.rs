//! The minimal failing condition set, by delta debugging.
//!
//! `ddmin` (Zeller and Hildebrandt 2002) finds a 1-minimal subset: it still
//! fails, and removing any single condition makes it pass. For a flaky target
//! the oracle is [`batch_oracle`], a small batch per subset with a
//! failure-rate threshold. Results are memoised, so `oracle_calls` counts
//! distinct subsets.

use std::collections::{BTreeSet, HashMap};

use serde::Serialize;

use crate::progress::{run_valid_trial, EngineError, Result, TrialSlot};
use crate::sequential::RunFn;

pub type Subset = BTreeSet<String>;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MinimizeResult {
    pub minimal: Subset,
    /// False when the full set did not fail: then nothing was minimised.
    pub reproduced: bool,
    pub oracle_calls: usize,
    /// Every distinct subset evaluated, with the oracle's answer, in order.
    pub history: Vec<(Subset, bool)>,
}

/// A 1-minimal subset of `conditions` for which `fails` is true. Assumes the
/// empty set passes and checks the full set first.
pub fn ddmin(
    conditions: &[String],
    fails: &mut dyn FnMut(&Subset) -> Result<bool>,
) -> Result<MinimizeResult> {
    let mut items: Vec<String> = Vec::new();
    for c in conditions {
        if !items.contains(c) {
            items.push(c.clone());
        }
    }
    let mut cache: HashMap<Subset, bool> = HashMap::new();
    let mut history: Vec<(Subset, bool)> = Vec::new();
    let mut test = |subset: &[String]| -> Result<bool> {
        let key: Subset = subset.iter().cloned().collect();
        if let Some(v) = cache.get(&key) {
            return Ok(*v);
        }
        let v = fails(&key)?;
        cache.insert(key.clone(), v);
        history.push((key, v));
        Ok(v)
    };

    if items.is_empty() || !test(&items)? {
        return Ok(MinimizeResult {
            minimal: Subset::new(),
            reproduced: false,
            oracle_calls: cache.len(),
            history,
        });
    }

    let mut current = items;
    let mut n = 2usize;
    while current.len() >= 2 {
        let chunk = (current.len() / n).max(1);
        let mut subsets: Vec<Vec<String>> = current.chunks(chunk).map(<[String]>::to_vec).collect();
        if subsets.len() > n {
            // Merge the remainder into the last chunk.
            let tail: Vec<String> = subsets.drain(n - 1..).flatten().collect();
            subsets.push(tail);
        }
        let mut reduced = false;
        for subset in &subsets {
            if subset.len() < current.len() && test(subset)? {
                current = subset.clone();
                n = 2;
                reduced = true;
                break;
            }
        }
        if reduced {
            continue;
        }
        if subsets.len() > 1 {
            for subset in &subsets {
                let complement: Vec<String> =
                    current.iter().filter(|c| !subset.contains(c)).cloned().collect();
                if !complement.is_empty() && test(&complement)? {
                    current = complement;
                    n = (n - 1).max(2);
                    reduced = true;
                    break;
                }
            }
        }
        if reduced {
            continue;
        }
        if n >= current.len() {
            break;
        }
        n = current.len().min(2 * n);
    }
    let calls = cache.len();
    Ok(MinimizeResult {
        minimal: current.into_iter().collect(),
        reproduced: true,
        oracle_calls: calls,
        history,
    })
}

/// A `fails(subset)` oracle for a possibly flaky target: run the subset's
/// trial `runs` times and answer "fails" when the failure rate is strictly
/// above `failure_rate_threshold`.
pub fn batch_oracle<'a>(
    mut run_fn_for: impl FnMut(&Subset) -> RunFn<'a> + 'a,
    runs: u32,
    failure_rate_threshold: f64,
) -> Result<impl FnMut(&Subset) -> Result<bool> + 'a> {
    if runs < 1 {
        return Err(EngineError::Input(format!("runs must be >= 1, got {runs}")));
    }
    if !(0.0..1.0).contains(&failure_rate_threshold) {
        return Err(EngineError::Input(
            "failure_rate_threshold must be in [0, 1)".into(),
        ));
    }
    Ok(move |subset: &Subset| {
        let mut run = run_fn_for(subset);
        let label = if subset.is_empty() {
            "none".to_string()
        } else {
            subset.iter().cloned().collect::<Vec<_>>().join("+")
        };
        let mut failures = 0;
        let mut quiet = |_| {};
        for i in 0..runs {
            let slot = TrialSlot {
                condition: &label,
                trial_index: Some(i),
                total: Some(runs),
                param_value: None,
            };
            let (passed, _, _) = run_valid_trial(&mut *run, slot, &mut quiet)?;
            if !passed {
                failures += 1;
            }
        }
        Ok(f64::from(failures) / f64::from(runs) > failure_rate_threshold)
    })
}
