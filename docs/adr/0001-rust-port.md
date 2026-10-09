# ADR 0001: Port Morph from Python to Rust

- Status: accepted, and complete. The Python implementation is removed from `main`.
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
    cli["morph-cli<br/>binary: morph"] --> service
    daemon["morph-daemon<br/>axum, /api/v1 and root, WebSocket"] --> service
    cli --> daemon
    service["morph-service<br/>use cases"] --> engine
    service --> runtime
    service --> regress
    service --> projects
    service --> remote
    engine["morph-engine<br/>sequential, batch, threshold, ddmin"] --> stats
    engine --> types
    runtime["morph-runtime<br/>profile to RunResult"] --> shape
    runtime --> exec
    runtime --> profile
    regress["morph-regress<br/>bundles, replay, export"] --> runtime
    remote["morph-remote<br/>capability check, SSH worker"] --> runtime
    shape["morph-shape<br/>proxy, adapter, helper client"] --> proto
    shaperd["morph-shaperd<br/>binary, root"] --> proto
    corpus["morph-corpus<br/>morph-demo, morph-probe"] --> shape
    proto["morph-shape-proto"]
    exec["morph-exec<br/>spawn, limits, kill tree"]
    profile["morph-profile<br/>host capture"]
    stats["morph-stats<br/>e-values, Fisher, posterior"]
    projects["morph-projects<br/>registry, clone, setup"]
    types["morph-types<br/>the data contract"]
    exec --> types
    shape --> types
    profile --> types
    projects --> types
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
6. `morph-corpus` is a dev-dependency of the other crates, never a normal one.

## Parity

A recorder script ran the Python engine once and wrote its exact outputs to
`fixtures/golden/`. The Rust tests compare against them. The script was removed
with the Python code, so the fixtures are kept forever.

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
- The Textual TUI and the 2D surface and blame endpoints are not ported. No
  dashboard screen called them.

## What changed during the build

The plan above held. These are the points where the build departed from it or
had to decide something the plan left open.

### Decisions that reversed the plan

- **Root mounts kept.** The plan dropped the routes mounted at the root and
  kept only `/api/v1`. They stayed. The dashboard opens its WebSockets at
  `/ws/...`, and a split deployment with `VITE_API_URL` calls root paths.
  Every route is mounted at both.

### Shaping and execution

- **Cgroups only for requested fields.** A CPU quota or memory limit is
  enforced only when the profile marks it `requested`. A value captured from
  another host is never enforced. Otherwise replaying a capture from a small
  machine would throttle every run without anyone asking.
- **Halved native latency.** `network.latency_ms` is a round trip. `netem` on
  `lo` and a dummynet pipe both delay each pass, and a packet crosses loopback
  once per direction. The helper applies half the value, so the native path and
  the proxy mean the same thing by one number.
- **The `com.apple/morph` anchor.** On macOS the helper loads its rules under
  an anchor the stock `/etc/pf.conf` already evaluates. The main ruleset is
  never edited. `pfctl -E` takes one reference on pf being enabled and the
  revert releases exactly that one.
- **A start gate before `exec`.** The helper must put a process into its
  cgroup before the target runs. The child reports its pid on a pipe and waits
  on a second one. The parent releases it after the attach.
- **Job Objects on Windows.** The child is created suspended, assigned to a
  Job Object with kill-on-close, then resumed. A timeout ends the whole tree.
- **`sysinfo` and the open-file limit.** `sysinfo` raises the soft
  `RLIMIT_NOFILE` on first use. `morph-exec` records the limit and restores
  it, so a captured `fd_limit` does not change during a session (#19).

### Dependencies

- **`curl` for HTTP.** GitHub API calls go through the system `curl`. That
  keeps `ring` and a TLS stack out of the dependency tree, which keeps the
  build small and cross-checkable.

### Fixtures

- **GIL emulation in the race app.** The Python fixture depended on the
  interpreter lock: a thread is switched out only after a 5 ms interval or
  when it blocks. Plain Rust threads race at baseline and turn the verdict
  into `application_internal`. The port models the lock explicitly (`Gil` in
  `crates/morph-corpus/src/race.rs`).
- **`morph-probe`.** Integration tests used `sh -c` one-liners as targets,
  which kept them off Windows. A small binary now plays the target on every
  platform (#27).

### Capture

- **Unknown is `null`.** Link type and speed are read from the default route
  on Linux, macOS and Windows. When the host does not reveal them the field is
  `null`, not an invented `ethernet` at 1000 Mbit/s (#24).
- **The user locale on Windows** comes from `GetUserDefaultLocaleName`, not
  from the display language (#23).

### Projects and regressions

- **The interpreter that is present.** Detected commands use `py -3`, `python`
  or `python3` on Windows and `python3` or `python` elsewhere, resolved once
  (#25).
- **Bundles are found like `.git`.** `morph replay <id>` looks in the working
  directory and then in every parent. Exported tests look upward from their own
  location. A regression replays from anywhere inside its project (#26).
- **Bundle format v2.** New bundles start with `bundle.json` (format,
  version, writer). v1 bundles written by Python still load. A newer version
  is refused.

### Removal

- **Python is gone.** `morph/`, `tests/`, `apps/`, the packaging files, the
  recorder script and the Python CI were deleted once the dashboard ran
  against `morph serve` on every screen. `cloud.python` in `morph.yaml` became
  `cloud.binary`; the old key is still read as an alias.
