# How Morph works

> From "it fails on the user's machine" to "it fails when latency exceeds 42 ms
> under 18 % loss, and nothing else matters", with the statistics that let you
> say so out loud.

Morph is a pipeline of small steps. Each step is a crate under `crates/`, and
each produces a typed result the next one consumes. This page walks the
pipeline once, end to end, and explains the maths where the maths is the point.

```
capture  ->  reproduce  ->  run  ->  sequential isolation  ->  interaction test
         ->  probabilistic bisection  ->  ddmin minimal set  ->  classification
         ->  regression export
```

The crate map and the contracts are in [architecture.md](./architecture.md).

## 1. Capture

`morph capture` (`crates/morph-profile`) reads the conditions an application can
actually see: OS family and version, CPU architecture and cores, RAM, locale
and timezone, filesystem behaviour, process limits (`ulimit -n`, `ulimit -u`)
and the type and speed of the default network link.

The result is an `EnvironmentProfile` (`crates/morph-types/src/profile.rs`):
plain JSON, one `{value, status}` pair per field. `status` records provenance.
It is `captured` on the source machine and `requested` when a developer typed
it. After a run it becomes `reproduced`, `approximated` or `unavailable`, so a
result can never quietly claim more than the runtime delivered. A value the
host does not reveal is recorded as `null`.

`morph define -t high-latency` writes the same shape with a requested network
section. `profiles/` holds the ones the demo uses.

## 2. Reproduce

`morph run -p profile.json -c "<command>"` hands the profile to the
`Controller` (`crates/morph-runtime`). It builds an `Adapter`
(`crates/morph-shape/src/adapter.rs`) and asks it to apply each section.

**Network.** When the privileged helper `morph-shaperd` is reachable, the
kernel does the work: `tc netem` on Linux, a dummynet pipe through `pf` on
macOS. Otherwise the adapter starts Morph's user-space TCP proxy
(`crates/morph-shape/src/proxy.rs`) and exports `MORPH_NET_LATENCY_MS` and
`MORPH_NET_PACKET_LOSS_PCT` to the child.

The proxy is a proper delay line. `latency_ms` is a round-trip time. Chunks
are pipelined, so latency never caps throughput. Packet loss never corrupts
bytes: a lost chunk is delivered late, after a simulated retransmission stall
of `max(200 ms, 3 x RTT)` that doubles on consecutive losses. That is how TCP
turns loss into delay. An application therefore fails under loss the way it
fails in production: by a deadline, not by a parse error.

**Locale and timezone** are exported as `LC_ALL`, `LANG` and `TZ`.

**Process limits** are applied with `setrlimit` in the child before `exec`.

**CPU quota and memory** are cgroup limits on Linux, through the helper or a
delegated cgroup, and only for values the profile marks `requested`. Elsewhere
they travel as runtime hints (`GOMAXPROCS`, `NODE_OPTIONS`, `GOMEMLIMIT` and
friends) and are reported as `approximated`, never faked.

Every field gets a *fidelity* record (`status`, `mechanism`, `detail`) saying
what was actually done. That record travels with the result.

Native changes are dangerous to leave behind, because no cleanup code runs on
SIGKILL or a pulled plug. So the helper writes every change to a journal
*before* it makes it, and reverts everything a client applied the moment that
client disconnects. `morph helper cleanup` undoes whatever a dead helper left.
The details are in [helper.md](./helper.md).

## 3. Run

`crates/morph-exec` launches the command without a shell. It starts the child
in its own process group (a Job Object on Windows) so the whole tree can be
killed on timeout, and records exit code, bounded stdout and stderr, duration,
peak memory and CPU.

Exit code `0` is a pass and `1` a failure. Exit code `2`, plus `126`, `127` and
"cannot launch", marks the trial *invalid* (`RunResult.invalid`, with
`invalid_reason`): the app could not attempt the test at all. The engine
retries an invalid trial three times and otherwise stops with an error. It
never counts one as evidence either way.

Each `RunResult` also carries provenance: the `seed` the proxy used (so a loss
pattern can be replayed), `morph_version`, a `host_fingerprint`, the
`profile_hash` of the exact conditions requested, the `adapter` that applied
them and its `fidelity` map. Two results are comparable only when those agree.

## 4. Sequential isolation

This is the step the rest of the pipeline exists for. Given a target profile
that deviates from the host, Morph builds a baseline and a set of *candidate*
conditions (`crates/morph-service/src/experiments.rs`): one per isolated
network variable (`latency_only`, `loss_only`) plus the full target
(`full_treatment`). For each candidate it asks whether the application fails
more often than on the unconstrained host.

```mermaid
flowchart TD
    start(["morph experiment"]) --> probe["Probe: run the command once with nothing applied"]
    probe -->|cannot launch| setup["Setup error, exit code 2"]
    probe -->|launches| build["Build the runners: baseline, latency_only, loss_only, full_treatment"]
    build --> round["Round r: one baseline trial, then one trial per active candidate, order rotated"]
    round --> pair["Pair each candidate trial with the baseline trial of this round"]
    pair --> ev["Update that candidate's e-value"]
    ev --> check{"E at least K / alpha, and r at least 3?"}
    check -->|yes| stop["The candidate is decisive: stop its lane"]
    check -->|no| more{"Rounds left, and a candidate still active?"}
    stop --> more
    more -->|yes| round
    more -->|no| strongest["Pick the strongest candidate: largest e-value, then highest failure rate"]
    strongest --> classify["Classify against the baseline"]
    classify --> verdict(["environment_caused, environment_exposed, application_internal or no_effect"])
```

The obvious design is N baseline runs, then N runs per candidate, then one
Fisher test. It has a flaw when the result is watched live: a p-value that is
checked after every trial and acted on when it first dips below 0.05 no longer
has a 5 % false-positive rate. That is optional stopping, and the console *is*
a live view. So the default mode (`crates/morph-engine/src/sequential.rs`) is a
paired, round-robin design with an anytime-valid statistic.

**Pairing.** Each round runs one baseline trial and one trial per candidate,
rotating the order so no candidate always follows the baseline. Slow drift on
the host (thermal throttling, a backup starting) hits both arms of every pair
equally.

**The e-process** (`crates/morph-stats/src/anytime.rs`). Under the null
hypothesis that a candidate and the baseline fail with the same probability, a
*discordant* pair, one where exactly one arm failed, is equally likely to be
either way round. So the sequence "which arm failed" is a fair-coin stream.
Concordant pairs carry no information and are skipped. Against that fair coin
Morph runs Robbins' Beta-mixture likelihood ratio: with `k` treatment-failed
pairs among `m` discordant ones and a Beta(a, b) prior on the alternative
`q = P(treatment is the failing arm)`,

```
E_m  =  2^m * B(a + k, b + m - k) / B(a, b)
```

restricted to the one-sided alternative `q >= 1/2` ("treatment is worse").
`E_m` is a non-negative supermartingale with expectation 1 under the null, so
by Ville's inequality

```
P_H0( E_t >= 1/alpha  for some t )  <=  alpha
```

Rejecting the moment the running e-value reaches `1/alpha` controls the
type-I error at *every* stopping time, whether you stop at round 3 or round
30. `min(1, 1/E)` is a p-value that stays valid however long you watch it.
With `K` candidates sharing one budget the bar is `K/alpha` (a Bonferroni
split), which keeps the family-wise error at `alpha`. With three candidates
and `alpha = 0.05` the bar is 60, and perfect separation reaches it after 9
pairs.

Reading the number: `E = 20` means the data are twenty times more likely under
"this condition fails more" than under "no difference".

`morph experiment --mode batch` (`crates/morph-engine/src/batch.rs`) keeps the
fixed-N design for readers who want the familiar Fisher table. It uses the
one-sided exact test (the hypothesis is directional) with Holm's step-down
correction across the `K` candidates, and reports a Newcombe risk-difference
interval beside each p-value. Its p-values are only honest if nobody stopped
early, so they are computed once, at the end.

## 5. Interaction test

A single-variable sweep can miss the failures Morph most wants to find: the
ones where latency alone passes, loss alone passes, and only the pair fails.
`detect_interaction` (`crates/morph-engine/src/batch.rs`) runs the four cells
of the 2x2 design: `neither`, `A`, `B`, `A+B`.

The test is Bayesian (`crates/morph-stats/src/interaction.rs`). Each cell gets
an independent Jeffreys posterior, Beta(f + 1/2, n - f + 1/2). Morph estimates
the posterior probability that the design is super-additive,

```
p_both - p_a - p_b + p_neither  >  0
```

and confirms an interaction only when that probability is above 0.95, the
combination is a significant increase, and neither single condition is on its
own at least as strong. That is the claim the `pool_retry`
app exists to make, and the reason the demo profile turns two knobs at once.

## 6. Probabilistic bisection

Once a continuous parameter is implicated, Morph asks where along it failures
begin. Plain bisection (`crates/morph-engine/src/threshold.rs`,
`--method bisect`) halves an interval and takes a majority vote at each probe.
With a flaky oracle, say an application that fails 70 % of the time at 200 ms
and 5 % of the time at 100 ms, one unlucky vote sends it into the wrong half
for good. It then reports that wrong answer to a decimal place.

The default (`crates/morph-engine/src/boundary.rs`, `--method bayes`) is
Horstein's probabilistic bisection (1963), whose geometric convergence under a
noisy oracle was proved by Waeber, Frazier and Henderson (2013).

```mermaid
flowchart TD
    s(["morph threshold"]) --> p["Probe: run the command once with nothing applied"]
    p --> prior["Prior over a grid of theta, floor and ceiling, plus two extra hypotheses: never fails, always fails"]
    prior --> anchor["Anchor the ends first: two trials at low, two at high"]
    anchor --> pick["Next probe x: the posterior median"]
    pick --> run["Run one trial at x"]
    run --> upd["Bayes update of the posterior with pass or fail at x"]
    upd --> ci["Read the 90 % credible interval and the three hypothesis probabilities"]
    ci --> done{"Budget spent, or interval narrower than the precision, or a boundary in range now unlikely?"}
    done -->|no| pick
    done -->|yes| out{"Which hypothesis holds at least half the mass?"}
    out -->|boundary in range| b["boundary_found: median and credible interval"]
    out -->|never fails| n["never_fails: no threshold reported"]
    out -->|always fails| a["always_fails: no threshold reported"]
    out -->|none| i["inconclusive"]
```

The posterior (`crates/morph-stats/src/boundary.rs`) is over the boundary
location `theta` on a grid. The response model is the logistic dose-response
curve of QUEST (Watson and Pelli, 1983):

```
P(fail | x)  =  floor + (ceiling - floor) * sigmoid((x - theta) / scale)
```

`floor` is the failure rate far below the boundary (flakiness that has nothing
to do with the parameter). `ceiling` is the rate far above it (a fault that
bites 80 % of the time is still a fault). Rather than guess them, the posterior
ranges over a small grid of `(theta, floor, ceiling)` triples and `theta` is
marginalised out, so "how flaky is this app" is learned from the same trials.

Two extra hypotheses, "never fails in this range" and "always fails in this
range", guard against invented boundaries. If either wins, no threshold is
reported.

The result is a credible interval (`credible_low`, `credible_high`, 90 % mass
by default) and a posterior median, plus the whole posterior and dose-response
curve for a UI to draw. The search stops when the interval is narrower than
the requested precision (2 % of the range by default) or the trial budget (30
by default) runs out.

A parameter that hurts when it gets *smaller*, such as `process.fd_limit`, is
searched on its negation and every reported value is mapped back, so callers
see real units.

## 7. Minimal condition set

A target profile can deviate from the host in five fields when only two
matter. `morph minimize` (`crates/morph-engine/src/minimize.rs`) applies delta
debugging, `ddmin` (Zeller and Hildebrandt, 2002), over the set of deviating
conditions. It repeatedly tries to remove subsets while the application still
fails, and returns a *1-minimal* set: one from which removing any single
condition makes the failure go away.

For a flaky target the oracle is a small batch under each subset with a
failure-rate threshold, so one lucky pass cannot derail the search. Results
are memoised, and `oracle_calls` reports how many distinct subsets were
actually run.

## 8. Classification

`crates/morph-stats/src/classify.rs` turns the strongest comparison into one
of four verdicts:

| verdict | meaning |
|---|---|
| `application_internal` | the baseline already fails often (the lower bound of a 95 % Wilson interval on its rate is above 10 %); the environment is not the story |
| `environment_caused` | the baseline never failed and the treatment is significantly worse |
| `environment_exposed` | the baseline fails a little and the treatment amplifies it: the bug is in the application, the condition only makes it visible (the `race` app's story) |
| `no_effect` | the treatment did not significantly raise the failure rate |

The Wilson bound is what stops one bad baseline run (1 of 5, rate 0.20,
interval 0.01 to 0.62) from being called an application bug.

## 9. Regression export

`morph save` freezes the profile, command and expected outcome as a regression
bundle (`crates/morph-regress`). `morph replay` runs it again under the same
conditions and reports `COMPLIANT` or `VIOLATION`. `morph export` writes a
test a CI job can run: a shell script by default, a pytest file or a GitHub
Actions step on request. The exported test only calls `morph replay`, so it
works whatever language the project is written in.

The condition that broke the app becomes the test that proves the fix, and
stays.

## Why the statistics are not decoration

Every number Morph shows live is safe to act on the moment it appears: the
e-value by construction, the credible interval because it is a posterior, the
Wilson bound because it is an interval rather than a point. The numbers that
are *not* safe to watch (a fixed-N Fisher p-value) are computed once, at the
end, and labelled as such. That is the difference between "we ran it a few
times and it looked significant" and a verdict you can put in a bug report.

The implementation is checked against `fixtures/golden/`: the recorded output
of the original Python engine. Special functions and p-values must match
within a relative 1e-9, and every decision (stop round, verdict, outcome,
minimal set) must match exactly. See [contributing.md](./contributing.md).

## References

- Ramdas, A., Grünwald, P., Vovk, V. and Shafer, G. (2023). *Game-theoretic
  statistics and safe anytime-valid inference.* Statistical Science 38(4).
- Turner, R. J., Ly, A. and Grünwald, P. D. (2024). *Safe tests and
  always-valid confidence intervals for contingency tables and beyond.*
  Journal of Statistical Planning and Inference.
- Holm, S. (1979). *A simple sequentially rejective multiple test procedure.*
  Scandinavian Journal of Statistics 6(2), 65-70.
- Horstein, M. (1963). *Sequential transmission using noiseless feedback.*
  IEEE Transactions on Information Theory 9(3).
- Waeber, R., Frazier, P. I. and Henderson, S. G. (2013). *Bisection search
  with noisy responses.* SIAM Journal on Control and Optimization 51(3).
- Watson, A. B. and Pelli, D. G. (1983). *QUEST: a Bayesian adaptive
  psychometric method.* Perception and Psychophysics 33(2).
- Zeller, A. and Hildebrandt, R. (2002). *Simplifying and isolating
  failure-inducing input.* IEEE Transactions on Software Engineering 28(2).
- Newcombe, R. G. (1998). *Interval estimation for the difference between
  independent proportions.* Statistics in Medicine 17, 873-890.
