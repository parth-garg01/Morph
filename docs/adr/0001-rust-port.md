# ADR 0001: Port Morph from Python to Rust

- Status: accepted
- Date: 2026-10-09
- Baseline: tag `python-final` (commit `ea9d9f4`)

## Context

Morph becomes a product. The agent runs on customer machines, and native
network and resource shaping needs root. A Python runtime, numpy and scipy are
heavy to ship and hard to audit for a privileged component.

## Decision

1. Rewrite Morph in Rust as a Cargo workspace. It is a modular monolith: one
   crate per concern and strict dependency rules.
2. Keep the React dashboard. It talks to the daemon through the same
   `/api/v1` contract (`contracts/openapi.python.json`).
3. Split the privileged shaping helper (`morph-shaperd`) from the
   unprivileged main binary (`morph`).
4. Keep the user-space proxy as the default network path. Native shaping is
   an upgrade.
5. Remove the Python implementation when the port reaches parity. Do not keep
   a Python shim.

## Crate map

```mermaid
flowchart TD
    cli[morph-cli<br/>binary: morph] --> service
    daemon[morph-daemon<br/>axum, /api/v1, WebSocket] --> service
    cli --> daemon
    service[morph-service<br/>use cases] --> engine
    service --> runtime
    service --> regress
    service --> projects
    service --> remote
    engine[morph-engine<br/>sequential, batch, threshold, ddmin] --> stats
    engine --> types
    runtime[morph-runtime<br/>profile to RunResult] --> shape
    runtime --> exec
    runtime --> profile
    shape[morph-shape<br/>proxy, native plans, helper client] --> proto
    shaperd[morph-shaperd<br/>binary, root] --> proto
    proto[morph-shape-proto]
    exec[morph-exec<br/>spawn, limits, kill tree]
    profile[morph-profile<br/>host capture]
    stats[morph-stats<br/>e-values, Fisher, posterior]
    regress[morph-regress<br/>bundles, replay, export]
    types[morph-types<br/>the data contract]
    exec --> types
    shape --> types
    profile --> types
    regress --> types
    stats --> types
```

## Dependency rules

1. Arrows point down only. No cycles.
2. `morph-types`, `morph-stats` and `morph-engine` do no IO and read no clock
   for decisions. Given the same trial outcomes, they give the same result.
3. Only `morph-runtime` joins shaping and process execution.
4. `morph-shaperd` depends only on `morph-shape-proto` and system crates.
5. `morph-cli` and `morph-daemon` hold no business logic. They call
   `morph-service`.

## Parity

`tools/record_golden.py` ran the Python engine once and wrote its exact
outputs to `fixtures/golden/`. The Rust tests compare against them:

| Quantity | Tolerance |
|---|---|
| Special functions, p-values | relative 1e-9 |
| e-values | absolute 1e-9 in log space |
| Posterior densities | relative 1e-9 |
| Decisions: stop round, verdict, outcome, ddmin set | exact |

The interaction test uses Monte Carlo draws. Its probability is compared
within 0.02, because numpy's generator is not reproduced.

## Consequences

- The proxy loss pattern uses ChaCha8 seeded from `MORPH_SEED`, not Python's
  Mersenne Twister. Bundles store no seed, so no saved artifact changes.
- Exported regression tests call `morph replay`. They no longer import a
  Python package, so any CI language can run them.
- The Textual TUI, the 2D surface and blame endpoints and the root-mounted
  duplicate routes are not ported.
