# Morph: architecture

> The map of the Rust workspace: which crate does what, how one run flows through them, and where each contract lives.

This document follows the code. Where it and the [PRD](./Morph_PRD.md) disagree, the code wins. Related pages:

| Page | Covers |
|---|---|
| [how-it-works.md](./how-it-works.md) | The pipeline and the statistics, step by step |
| [helper.md](./helper.md) | The privileged helper `morph-shaperd`: protocol, journal, install, security |
| [faultyapps.md](./faultyapps.md) | The demo corpus (`morph-demo`) |
| [cloud.md](./cloud.md) | Running on an SSH worker |
| [projects.md](./projects.md) | Connecting a repository or a directory |
| [deployment.md](./deployment.md) | Laptop, CI runner and worker setups |
| [contributing.md](./contributing.md) | Workspace layout, test tiers, golden fixtures |
| [adr/0001-rust-port.md](./adr/0001-rust-port.md) | Why Rust, and what changed during the port |

The PRD, the [Design Spec](./Morph_Design_Spec.md), [ui-spec.md](./ui-spec.md) and the pitch deck in `docs/deck/` are kept as historical documents. They describe the original Python build.

---

## 1. What Morph does

1. **Capture.** Read the conditions an application can see on a machine: OS, CPU, RAM, locale, timezone, filesystem, process limits, network link.
2. **Reproduce.** Apply those conditions on another machine. Native controls go through a root helper when one is available. Otherwise a user-space proxy and environment hints are used.
3. **Run.** Start the application under the conditions and record what happened.
4. **Experiment.** Paired sequential trials with anytime-valid evidence, or a fixed-N batch. A 2x2 interaction test. Probabilistic bisection for thresholds. Delta debugging for the minimal condition set.
5. **Classify.** `environment_caused`, `environment_exposed`, `application_internal` or `no_effect`.
6. **Export.** Save the failure as a replayable bundle and a CI test.

```
CAPTURE or DEFINE -> REPRODUCE -> RUN -> ISOLATE -> INTERACTION -> THRESHOLD -> MINIMIZE -> CLASSIFY -> FIX -> REPLAY -> EXPORT
```

Morph ships as three binaries and one web app:

| Binary | Crate | Runs as | Purpose |
|---|---|---|---|
| `morph` | `morph-cli` | the user | CLI, and the API server behind the dashboard (`morph serve`) |
| `morph-shaperd` | `morph-shaperd` | root | Native network shaping and per-run cgroups (Linux, macOS) |
| `morph-demo` | `morph-corpus` | the user | Six deliberately faulty apps for demos and tests |
| dashboard | `frontend/` | the browser | React, TypeScript and Vite, served by `morph serve` |

---

## 2. Crate map

Sixteen crates in one Cargo workspace. An arrow means "depends on".

```mermaid
flowchart TD
    cli["morph-cli<br/>binary: morph"] --> daemon
    cli --> service
    daemon["morph-daemon<br/>axum, /api/v1 and root, WebSocket"] --> service
    service["morph-service<br/>use cases, config, jobs, doctor"] --> engine
    service --> runtime
    service --> regress
    service --> projects
    service --> remote
    engine["morph-engine<br/>sequential, batch, threshold, ddmin"] --> stats
    regress["morph-regress<br/>bundles, replay, export"] --> runtime
    remote["morph-remote<br/>capability check, SSH worker"] --> runtime
    runtime["morph-runtime<br/>profile to RunResult"] --> shape
    runtime --> exec
    runtime --> profile
    shape["morph-shape<br/>proxy, adapter, helper client"] --> proto
    shaperd["morph-shaperd<br/>binary, root"] --> proto
    corpus["morph-corpus<br/>binaries: morph-demo, morph-probe"] --> shape
    projects["morph-projects<br/>registry, clone, setup"] --> types
    exec["morph-exec<br/>spawn, limits, kill tree"] --> types
    profile["morph-profile<br/>host capture"] --> types
    stats["morph-stats<br/>e-values, Fisher, posterior"] --> types
    engine --> types
    shape --> types
    proto["morph-shape-proto<br/>helper wire protocol"]
    types["morph-types<br/>the data contract"]
```

### Dependency rules

1. Arrows point down only. There are no cycles.
2. `morph-types`, `morph-stats` and `morph-engine` do no IO and read no clock for decisions. The same trial outcomes give the same result.
3. Only `morph-runtime` joins shaping and process execution.
4. `morph-shaperd` depends only on `morph-shape-proto` and system crates. The root binary stays small and easy to audit.
5. `morph-cli` and `morph-daemon` hold no business logic. They validate, call `morph-service`, and present the result.
6. Other crates use `morph-corpus` only as a dev-dependency, for its test binaries.

### What each crate holds

| Crate | Modules | Responsibility |
|---|---|---|
| `morph-types` | `profile`, `telemetry`, `results`, `events`, `records`, `pyfmt` | Every JSON shape Morph reads or writes. `pyfmt` reproduces Python's `%g` and `repr` so summaries stay byte-identical. |
| `morph-stats` | `anytime`, `comparison`, `boundary`, `interaction`, `classify`, `special` | Pure statistics: the e-process, Fisher, Wilson, Newcombe, Holm, the boundary posterior, the 2x2 contrast, the four-way verdict. |
| `morph-engine` | `sequential`, `batch`, `boundary`, `threshold`, `minimize`, `progress` | Experiment designs. Takes trial callbacks and an event sink, so it runs the same against a real target or a scripted oracle. |
| `morph-profile` | `collectors`, `host` | Captures the host into an `EnvironmentProfile`. Host fingerprint. |
| `morph-exec` | `runner`, `unix`, `windows`, `parser` | Starts the command without a shell, applies rlimits, samples memory and CPU, kills the whole tree on timeout. |
| `morph-shape-proto` | `lib` | The helper's wire protocol: one JSON object per line. |
| `morph-shape` | `adapter`, `proxy`, `helper`, `hints`, `locale`, `journal` | Decides how each condition is applied and reports the fidelity per field. Holds the user-space proxy and the helper client. |
| `morph-shaperd` | `main`, `session`, `journal`, `backend` | The root helper: `tc netem`, dummynet through `pf`, cgroup v2, a crash-safe journal. |
| `morph-runtime` | `lib` | `Controller`: apply a profile, run once, clean up. `reconcile_profile_statuses`. |
| `morph-regress` | `bundle`, `replay`, `export` | Regression bundles on disk, replay, CI test export. |
| `morph-projects` | `registry`, `setup`, `env`, `github` | Connected projects under `~/.morph`, command detection, per-project environments, GitHub auth. |
| `morph-remote` | `capability`, `worker`, `lib` | Does this host fall short of the profile, and the SSH worker that can take the run. |
| `morph-service` | `experiments`, `config`, `defaults`, `doctor`, `jobs`, `errors` | The one orchestration path shared by the CLI and the daemon. |
| `morph-daemon` | `routes/*`, `ws`, `security`, `dashboard`, `openapi`, `state`, `error` | HTTP and WebSocket API, and static serving of the dashboard. |
| `morph-cli` | `main`, `commands`, `ui` | Argument parsing and terminal output. |
| `morph-corpus` | `timeout`, `pool_retry`, `race`, `locale_parse`, `fd_limit`, `tz_dst`, `http`, `common`, `bin/morph-probe` | The demo apps, and a deterministic stand-in app for tests. |

---

## 3. Repository layout

```
Cargo.toml                  workspace manifest, shared dependency versions
crates/                     the sixteen crates above
frontend/                   React dashboard (src/api, src/screens, src/components, src/theme)
Website/                    landing page (separate app, not served by morph)
profiles/                   one EnvironmentProfile per demo condition
fixtures/golden/            recorded outputs of the Python engine: the parity oracle
fixtures/bundles/           a v1 regression bundle that must keep loading
contracts/                  openapi.python.json and parameters.json: the API contract
scripts/setup_gcp_worker.sh bootstrap an SSH worker
docs/                       this folder
morph.yaml                  project configuration (committed, nothing secret)
.env.example                every environment variable Morph reads
deny.toml                   licence, advisory and ban policy for cargo-deny
.github/                    workflows (rust.yml, release.yml), Dependabot, CODEOWNERS, templates
```

State outside the repository:

| Path | Holds |
|---|---|
| `~/.morph/projects/<id>.json` | Registry of connected projects (`MORPH_HOME` moves `~/.morph`) |
| `~/.morph/checkouts/`, `~/.morph/venvs/` | Cloned repositories and per-project environments |
| `~/.morph/state/shaping.json` | User-level journal of native side effects (`MORPH_STATE_DIR` moves it) |
| `/run/morph/` (Linux), `/var/run/morph/` (macOS) | The helper's journal and service socket, root only |
| `.morph/regressions/<id>/` | Regression bundles, in the project |

---

## 4. Data contract (`morph-types`)

These types are the JSON the CLI prints with `--json`, the daemon serves, the dashboard renders and bundles store. Field names and enum spellings match the Python implementation at the tag `python-final`.

### 4.1 Environment profile (`profile.rs`)

Every field is a `ProfileField {value, status}`. `status` is one of `captured`, `requested`, `reproduced`, `approximated`, `unavailable`.

| Section | Fields |
|---|---|
| `os` | `family`, `version`, `kernel_version?` |
| `cpu` | `architecture`, `cores`, `logical_processors`, `clock_mhz?`, `quota_percent?` |
| `memory` | `total_mb`, `swap_mb?`, `pressure_percent?` |
| `locale` | `locale`, `timezone`, `language_tag?` |
| `filesystem?` | `case_sensitive`, `filesystem_type?`, `read_only?`, `disk_space_limit_mb?`, `disk_read_latency_ms?`, `disk_write_latency_ms?` |
| `network?` | `latency_ms`, `packet_loss_percent`, `bandwidth_mbps?`, `jitter_ms?`, `available?`, `connection_type?` |
| `process?` | `timeout_s?`, `max_processes?`, `thread_limit?`, `fd_limit?` |
| `env_vars` | A map exported to the child as written. It wins over the adapter's own exports. |

Rules that hold everywhere:

- `network.latency_ms` is a **round-trip** time: in the profile, the proxy, the helper and every threshold result.
- `network.available = false` means offline. It is applied as 100 % loss.
- A captured value the host does not reveal is `null`. It is never guessed.
- The profile is validated on every parse.

### 4.2 Run result (`telemetry.rs`)

`RunResult` carries `run_id`, `exit_code`, `stdout`, `stderr`, `duration_ms`, `peak_memory_mb?`, `passed`, `error_type?`, `error_message?`, `timestamp` and `telemetry`.

Two groups of fields make results trustworthy:

- **Invalid trials.** `invalid` and `invalid_reason`. Set for exit codes 2, 126 and 127, and when the command cannot launch.
- **Provenance.** `command`, `seed`, `morph_version`, `host_fingerprint`, `profile_hash`, `adapter` and `fidelity`.

`fidelity` maps a profile path such as `network.latency_ms` to `{status, mechanism, detail}`: what was really done for that field.

### 4.3 Results (`results.rs`)

| Type | Main fields |
|---|---|
| `TrialBatch` | `condition_label`, `total_runs`, `failures`, `failure_rate`, `run_results` |
| `ComparisonResult` | baseline and treatment counts, `p_value`, `is_significant`, `effect_label`, `method` (`fisher`, `fisher_holm`, `paired_e_value`), `alpha`, `e_value?`, `pairs?`, `stopped_early?`, `risk_difference?`, `risk_difference_ci?` |
| `ExperimentResult` | `experiment_id`, `target_profile?`, `baseline`, `comparisons`, `classification`, `strongest_condition`, `summary` |
| `ThresholdResult` | `parameter`, `safe_value?`, `failure_value?`, `boundary_estimate?`, `search_points`, `outcome`, `method`, `credible_low?`, `credible_high?`, the three hypothesis probabilities, `posterior`, `dose_response` |

`outcome` is `boundary_found`, `never_fails`, `always_fails` or `inconclusive`.

### 4.4 Events (`events.rs`)

`TrialEvent.kind` is one of `phase_start`, `condition_start`, `trial`, `condition_done`, `comparison`, `evidence`, `search_probe`, `verdict`, `phase_done`.

- A `trial` event never carries a p-value.
- An `evidence` event carries `e_value`, `evidence_threshold`, `pairs` and `decisive`. The e-value is the one statistic that may be streamed live, because it is anytime-valid.
- A `search_probe` event carries `param_value`, `safe_value`, `failure_value` and `boundary_estimate`.

### 4.5 Records (`records.rs`)

`RegressionArtifact` (`regression_id`, `environment`, `command`, `expected_exit_code`, `expected_max_failure_rate`, `failure_signature?`, `created_at`, `metadata`), `ReplayResult`, `ProjectInfo`, `MorphConfig` and `ParameterMetadata`. The parameter catalog the dashboard builds its controls from lives in `crates/morph-types/catalog/`.

---

## 5. One run, end to end

`morph run -p profile.json -c "<command>"` and `POST /run` take the same path.

```mermaid
sequenceDiagram
    autonumber
    participant U as CLI or daemon
    participant S as morph-service
    participant R as morph-runtime
    participant A as morph-shape adapter
    participant H as helper or proxy
    participant E as morph-exec
    participant C as target process

    U->>S: run profile and command
    S->>R: Controller run
    R->>A: apply network, resources and locale
    alt helper reachable and a condition is requested
        A->>H: ApplyNetwork and ApplyResources
        H-->>A: Applied with mechanism and detail
    else no helper
        A->>H: start the user-space proxy
        Note over A: export MORPH_NET variables and runtime hints
    end
    R->>E: run_with_hook with env, limits and timeout
    E->>C: spawn, the child waits at the start gate
    C-->>E: pid on the pid pipe
    E->>A: start hook with the pid
    A->>H: Attach pid to the run cgroup
    H-->>A: Done
    E->>C: release the gate, exec the command
    C-->>E: exit code, stdout and stderr
    E-->>R: RunResult
    R->>A: cleanup
    A->>H: Revert the run
    R-->>S: RunResult with seed, profile hash, adapter and fidelity
    S-->>U: result
```

Steps 8 to 13 are the start gate. It is only used when the helper created a cgroup for the run. Without one, `morph-exec` starts the command directly.

### 5.1 The controller (`morph-runtime`)

`Controller::run(profile, spec)`:

1. Takes the timeout from `process.timeout_s` when the profile sets one.
2. Picks a seed: an explicit one, else `MORPH_SEED`, else a fresh one. The seed is always recorded on the result.
3. Builds a fresh `Adapter`. The helper is discovered lazily, and only when the profile asks for network shaping or a **requested** CPU quota or memory limit.
4. Applies network, resources and locale. A failure here returns an invalid result with `error_type = "SetupError"`.
5. Builds the child environment: the adapter's exports, then `MORPH_SEED`, then the profile's `env_vars` on top.
6. Runs the command through `morph-exec`, with the attach hook when a helper cgroup exists.
7. Stamps the result with seed, profile hash, adapter name and fidelity. Then cleans up.

`run_unconstrained` runs the same command with nothing applied. That is the experiment baseline.

### 5.2 How each condition is applied (`morph-shape`)

| Condition | Linux | macOS | Windows |
|---|---|---|---|
| Network | Helper: `tc qdisc replace dev lo root netem`. No helper: proxy. | Helper: dummynet pipe through the `pf` anchor `com.apple/morph`. No helper: proxy. | Proxy. |
| CPU quota | Helper cgroup `cpu.max`, or a delegated `MORPH_CGROUP_PATH`. Otherwise a hint. | Hint only. | Hint only. |
| Memory limit | Helper cgroup `memory.max` (swap disabled), or a delegated cgroup. Otherwise a hint. | Hint only. | Hint only. |
| CPU cores | Runtime hints. | Runtime hints. | Runtime hints. |
| Locale | `LC_ALL`, `LANG`. | Same. | Exported, but the MSVC runtime ignores them: `approximated`. |
| Timezone | `TZ` (IANA name). | Same. | `TZ` in POSIX offset form plus `MORPH_TZ` with the IANA name: `approximated`. |
| Process limits | `setrlimit` in the child before `exec`. | Same. | Not applied. |

Three rules decide the status of a field:

- **Cgroups only for requested fields.** A CPU or memory value captured from another host is never enforced. Only a value with status `requested` is.
- **A hint is `approximated`.** Hints are `OMP_NUM_THREADS` and its family, `GOMAXPROCS`, `NODE_OPTIONS`, `JAVA_TOOL_OPTIONS`, `GOMEMLIMIT`, plus `MORPH_CPU_QUOTA_PERCENT` and `MORPH_MEMORY_LIMIT_MB`. A program that ignores them is not constrained.
- **Native delay is halved.** `netem` and dummynet delay each pass. A packet crosses loopback once per direction, so the helper applies half the round-trip time.

`reconcile_profile_statuses` copies those statuses back into a profile, so the dashboard can show what this host can really do before a run.

### 5.3 The proxy hand-off

Without the helper, nothing system-wide is intercepted. The adapter starts a `Proxy` and exports:

| Variable | Meaning |
|---|---|
| `MORPH_NET_LATENCY_MS` | Round-trip time to inject |
| `MORPH_NET_PACKET_LOSS_PCT` | Loss probability per chunk |
| `MORPH_NET_BANDWIDTH_KBPS` | Optional token-bucket cap |
| `MORPH_NET_JITTER_MS` | Optional extra delay |
| `MORPH_SEED` | Makes the loss pattern reproducible |
| `MORPH_PROXY_HOST`, `MORPH_PROXY_PORT`, `MORPH_UPSTREAM_PORT` | The adapter's own listener, for a target with an external upstream |

A target that hosts its own localhost server reads `MORPH_NET_*` and puts the same proxy in front of that server. Every `morph-demo` app does this.

Proxy behaviour (`proxy.rs`):

- Latency is a round trip. Each direction adds half. Chunks are pipelined, so latency never caps throughput.
- Loss never corrupts or drops bytes. A lost chunk arrives late, after a stall of `max(200 ms, 3 x RTT)` that doubles on each consecutive loss. Order is kept.
- After `max_retransmits` consecutive losses the connection is reset. That is how "offline" looks.
- Bandwidth is one token bucket per direction, shared by every connection.
- The loss pattern comes from ChaCha8 seeded with the run's seed.

### 5.4 Process execution (`morph-exec`)

- **No shell.** POSIX tokenises the command with shell rules. Windows passes the command line through untouched.
- **Own process tree.** A new process group on POSIX. A Job Object on Windows: the child is created suspended, assigned to the job, then resumed.
- **Limits.** `RLIMIT_NPROC` and `RLIMIT_NOFILE` in the child, clamped to the hard limit with a note. The child can also join a delegated cgroup by itself.
- **Start gate.** When the helper must attach a cgroup, the child reports its pid on one pipe and waits on a second. The parent releases it after the attach. If the attach fails the gate closes and the child exits 126 without running the target.
- **Timeout.** The whole tree gets SIGTERM, a grace period, then SIGKILL. On Windows the job is terminated. `error_type` is `TimeoutExpired`.
- **Output.** stdout and stderr are bounded to 2 MiB each. The tail is kept. `parser.rs` extracts the error type, message and stack trace.
- **Sampling.** Peak memory and CPU at 10 Hz. Faster sampling disturbed the timing-sensitive runs Morph measures.
- **Open-file limit.** `sysinfo` raises the soft `RLIMIT_NOFILE` on its first use. `morph-exec` restores the original value, so a captured `fd_limit` does not drift during a session.

---

## 6. Experiment engine (`morph-engine`, `morph-service`)

Engine functions take trial callbacks and an event sink. `morph-service` builds the callbacks from a profile and a command: a baseline, one candidate per isolated network variable (`latency_only`, `loss_only`) and the full target (`full_treatment`).

| Mode | Function | What it does |
|---|---|---|
| Sequential isolation (default) | `sequential::run_sequential_experiment` | Paired round-robin trials. One e-process per candidate. Stops a candidate at `E >= K / alpha`. At least 3 rounds, 12 by default. |
| Batch isolation | `batch::run_experiment` | N trials per condition. One-sided Fisher with Holm across candidates. Newcombe interval. |
| Interaction | `batch::detect_interaction` | The 2x2 design with a Bayesian test for super-additivity. |
| Threshold, Bayesian (default) | `boundary::locate_boundary` | Probabilistic bisection with a credible interval and two no-boundary hypotheses. |
| Threshold, bisection | `threshold::search_threshold` | Deterministic halving with a majority vote per probe. |
| Minimal set | `minimize::ddmin` | Delta debugging over the deviating conditions. |
| Classification | `morph_stats::classify::classify_failure` | The four-way verdict. |

Before any experiment, `probe_setup` runs the command once with nothing applied. Its outcome is never evidence. It exists so an experiment stops with a setup error before spending trials on a command that cannot start.

Invalid trials are retried a few times. If every attempt is invalid the engine returns an error, never a verdict.

The maths, the flow diagrams and the references are in [how-it-works.md](./how-it-works.md).

---

## 7. API (`morph-daemon`)

`morph serve` starts an axum server on `127.0.0.1:8000`. Every route is mounted twice: under `/api/v1` and at the root. The dashboard's WebSocket URLs and a split deployment with `VITE_API_URL` use the root paths, so both stay.

Handlers are thin. The CLI and the daemon share `morph-service` and its defaults, so the same request means the same experiment however it arrives. Errors have the shape `{"detail": ...}`. `GET /openapi.json` serves the generated document. `contracts/openapi.python.json` is the contract it must keep honouring.

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/health`, `/version` | Liveness, Morph version |
| `GET` | `/parameters`, `/platform` | Control metadata for the UI, host OS and run targets |
| `POST` | `/profiles/capture` | Capture this machine |
| `POST`, `GET` | `/profiles` | Save, list |
| `GET`, `DELETE` | `/profiles/{id}` | Get, delete |
| `POST` | `/profiles/reconcile`, `/profiles/fidelity` | What this host can reproduce, per field |
| `POST` | `/run` | One run, under a profile or unconstrained |
| `POST`, `GET` | `/experiments` | Blocking experiment, list of cached results |
| `POST` | `/experiments/stream` | Start in the background, events over WebSocket |
| `GET`, `DELETE` | `/experiments/{id}` | Cached result, cancel or delete |
| `POST` | `/threshold`, `/threshold/stream` | Threshold search, blocking or streamed |
| `DELETE` | `/threshold/{id}` | Cancel |
| `POST` | `/minimize` | Minimal condition set |
| `POST` | `/export/invariant` | A shell test for a safe envelope |
| `GET`, `POST` | `/regressions` | List, save |
| `GET`, `DELETE` | `/regressions/{id}` | Get, delete |
| `POST` | `/regressions/{id}/replay` | Replay |
| `POST` | `/projects/upload`, `/projects/local`, `/projects/github` | Connect a project |
| `GET` | `/projects` | List |
| `GET`, `PUT`, `DELETE` | `/projects/{id}` | Get, update, remove |
| `POST` | `/projects/{id}/install` | Build the project's environment |
| `GET`, `POST` | `/projects/github/auth-status`, `/device-code`, `/poll-token`, `/repos` | GitHub sign-in and repository list |

The server keeps the 50 most recent experiments and threshold searches.

### 7.1 WebSocket streams (`ws.rs`)

`/ws/experiment/{id}` and `/ws/threshold/{id}` deliver one job's progress.

```mermaid
sequenceDiagram
    participant D as Dashboard
    participant API as morph-daemon
    participant J as background job
    participant L as per-job event log

    D->>API: POST /experiments/stream
    API->>J: start the job
    API-->>D: experiment_id
    J->>L: event, appended in order
    D->>API: open the WebSocket for that id
    alt unknown id
        API-->>D: close with code 4404
    else known id
        API-->>D: frame type connected
        L-->>D: replay of every event so far
        loop until the job ends
            J->>L: event
            L-->>D: frame type event
        end
        J->>L: terminal frame
        L-->>D: frame type done with the result, or type error
        API-->>D: close with code 1000
    end
```

Guarantees:

- **In order, exactly once.** Each event goes into the job's log and into every subscriber's queue under one lock. A late subscriber gets the log replayed into its queue under that same lock.
- **No sending under the lock.** Each socket drains its own queue.
- **Bounded.** At most 50 logs. stdout and stderr tails in events are cut to 2048 characters.
- **Clear endings.** `{"type": "done", "result": ...}` or `{"type": "error", "message": ...}`. An error frame also says `cancelled` or `setup_error` when that is the cause.

### 7.2 Security (`security.rs`)

The server runs commands on the machine it is started on, and it has no authentication. So:

- It binds loopback by default.
- CORS allows the dashboard's dev origins and the server's own origin. Never `*`, never with credentials. `MORPH_EXTRA_ORIGINS` and `--origin` add more.
- The `Host` header must be a loopback name, plus any in `MORPH_ALLOWED_HOSTS`. DNS rebinding cannot get around the origin list.
- Regression ids are validated and confined to the store. Uploads are limited to 50 MB, and absolute paths or `..` in a file name are refused.

### 7.3 The dashboard (`dashboard.rs`)

`morph serve` serves a built dashboard from the API's own origin: one port, no CORS. It looks in `MORPH_DASHBOARD_DIR`, then `../share/morph/dashboard` next to the binary, then `frontend/dist`. A path that is not an API route or a real file gets `index.html`, but only for a browser navigation.

---

## 8. Regression bundles (`morph-regress`)

```mermaid
flowchart LR
    subgraph v1["v1 bundle, written by the Python implementation"]
        e1["environment.json"]
        c1["command.json"]
        x1["expected.json<br/>exit_code or expected_exit_code"]
        m1["metadata.json"]
    end
    subgraph v2["v2 bundle, written by morph save"]
        b2["bundle.json<br/>format morph.bundle, version 2, writer"]
        e2["environment.json"]
        c2["command.json"]
        x2["expected.json<br/>expected_exit_code, expected_max_failure_rate"]
        m2["metadata.json<br/>regression_id, failure_signature, created_at, metadata"]
    end
    v1 --> load["bundle::load_path"]
    v2 --> load
    newer["bundle.json with a version above 2"] --> refuse["refused with a clear error"]
    load --> art["RegressionArtifact"]
    art --> replay["morph replay<br/>COMPLIANT or VIOLATION"]
    art --> export["morph export<br/>shell, pytest or GitHub Actions"]
```

- A bundle lives in `.morph/regressions/<id>/`.
- A **v2** bundle starts with `bundle.json`. A **v1** bundle has no manifest and may spell the expected keys either way. Both load. `fixtures/bundles/flagship-v1` is the test for that.
- A bundle written by a newer format is refused. It is never misread.
- A regression id is a bare name, `[A-Za-z0-9._-]+`. It is looked up in the working directory and then in every parent, the way git finds `.git`. A regression replays from anywhere inside its project.
- `morph replay <id> -n N` runs the command N times under the bundle's environment. It matches when the failure rate is within `expected_max_failure_rate`.
- `morph export <id>` writes `test_morph_<id>.sh` (default), a pytest file, or a GitHub Actions step. Each one only calls the `morph` binary, so it works whatever language the project uses.

---

## 9. CLI (`morph-cli`)

```bash
# projects
morph connect owner/repo [--branch b] [--name n] [--no-install]   # or a URL, or a local path
morph projects [--rm id]
morph reinstall <id|name>

# environments
morph capture [-o profile.json] [--json]
morph define [-t default|high-latency|constrained] [--latency ms] [--loss pct] [-o target_profile.json]

# run and experiment
morph run -c "<cmd>" [-p profile.json] [--latency ms] [--loss pct] [--cpu-quota pct] [--force-proxy] [--cloud]
morph experiment -c "<cmd>" [-p profile.json] [--mode sequential|batch] [-n trials] [--max-rounds r] [--alpha a]
morph demo [--max-rounds r] [--latency 120] [--loss 18]
morph threshold -c "<cmd>" --parameter network.latency_ms [--low 0] [--high 500] [--method bayes|bisect]
morph minimize -c "<cmd>" -p profile.json [--condition field ...] [-n runs] [--fail-rate r]
morph cloud [-p profile.json]

# regressions
morph save --id <id> -p profile.json -c "<cmd>" [--max-failure-rate r] [--signature text] [--force]
morph replay <path|id> [-n trials]
morph export <path|id> [--format sh|pytest|github] [-o file]

# interfaces and health
morph serve [-H host] [-p 8000] [--origin o] [--dashboard dir]
morph doctor [--no-network] [--json]
morph version [--json]
morph helper status|cleanup|install
```

Conventions every subcommand follows:

- `--profile/-p`, `--command/-c`, `--project`, `--cwd`, `--trials/-n`, `--timeout` and `--json` mean the same thing everywhere.
- `--project <id>` fills the command and working directory from the registry.
- With `--json`, stdout carries exactly one JSON document. Diagnostics and progress go to stderr.

| Exit code | Meaning |
|---|---|
| 0 | Success, or no effect found |
| 1 | A failure result: the run failed, an effect was found, a replay was a violation |
| 2 | Usage or setup error, or not reproducible anywhere |
| 3 | No threshold in range |
| 124 | The run timed out |
| 128 + n | The run died from signal n |

---

## 10. Configuration

`morph.yaml` holds project settings and is committed. `.env` holds secrets and per-machine values and is gitignored. Both are found by walking up from the working directory, stopping at a git root or the home directory. A value already in the environment wins over `.env`.

```yaml
version: "1.0"
default_trials: 5
significance_level: 0.05
proxy_port: 9876

adapters:
  network: proxy          # proxy or native
  cpu: native
  memory: native
  locale: native

github:
  client_id: ""           # public id of an OAuth App with the device flow enabled
  scope: repo,read:user

cloud:
  enabled: true
  provider: gcp           # provenance only: the transport is always SSH
  host: ""                # keep blank in git, MORPH_CLOUD_HOST wins
  user: "morph-worker"
  ssh_key: ~/.ssh/morph_gcp
  binary: /home/morph-worker/.cargo/bin/morph
  workdir: /home/morph-worker/morph
```

| Variable | Effect |
|---|---|
| `MORPH_CLOUD_HOST`, `MORPH_CLOUD_USER`, `MORPH_CLOUD_SSH_KEY` | The worker (`MORPH_WORKER_*` are aliases) |
| `MORPH_NO_NETWORK` | No SSH and no native shaping, ever. Set in tests and CI. |
| `MORPH_NO_NATIVE` | Never use the helper |
| `MORPH_NO_SUDO` | Never try `sudo -n` to start the helper |
| `MORPH_SEED` | Reproducible loss pattern |
| `MORPH_CGROUP_PATH` | A delegated cgroup v2 directory for CPU and memory limits without root |
| `MORPH_SHAPERD`, `MORPH_SHAPERD_SOCKET` | Where the helper binary and its service socket are |
| `MORPH_HOME`, `MORPH_STATE_DIR` | Move `~/.morph` and the user journal |
| `MORPH_DASHBOARD_DIR` | A built dashboard to serve |
| `MORPH_EXTRA_ORIGINS`, `MORPH_ALLOWED_HOSTS` | Extra browser origins and host names for `morph serve` |
| `MORPH_GITHUB_TOKEN`, `GITHUB_TOKEN`, `GH_TOKEN`, `GITHUB_CLIENT_ID` | GitHub access |
| `MORPH_ENV_FILE` | A specific `.env` file |

---

## 11. Error handling rules

1. **Fall back, and say so.** When the helper is missing or refuses, the adapter uses the proxy or a hint and records the mechanism in `fidelity`. A condition with no mechanism on this host is `unavailable`. It is never claimed as applied.
2. **Timeouts are failures.** The default is 30 s. `process.timeout_s` overrides it. The whole process tree is killed.
3. **Invalid trials are not evidence.** Exit 2, 126, 127 and launch failures are retried, then reported as a setup problem.
4. **Partial reproduction is visible.** `reconcile` before a run, `fidelity` after. A run never claims full reproduction when a condition was skipped.
5. **Native side effects survive crashes.** The helper journals every change before making it and reverts on disconnect. `morph helper cleanup` undoes what a dead helper left, and `morph doctor` undoes leftovers in the user-level journal. See [helper.md](./helper.md).
6. **Statistics stay honest under live viewing.** Only anytime-valid numbers are streamed. Fisher p-values are computed once, at the end, and labelled.
7. **No silent rerouting.** A worker is used only with `--cloud`. A worker that is down is an error, not a quiet local run.

---

## 12. Testing

`cargo test --workspace` runs unit tests in every crate and one integration suite per crate. The statistics and the engine are compared with `fixtures/golden/`. The tiers, the parity rule and the cross-platform checks are in [contributing.md](./contributing.md).

---

## 13. Security and privacy

- The profiler reads application-relevant conditions only. No browser history, documents or credentials. `env_vars` in a profile are the ones a developer typed, not a dump of the environment.
- Targets run without a shell. A command string is tokenised, never handed to `sh`.
- The proxy relays only connections made to its own port. Nothing system-wide is intercepted without the helper.
- The helper is a separate root binary with a small protocol, validated inputs and fixed tool paths. See [helper.md](./helper.md).
- A GitHub token is never put in a URL or on a command line. `git` gets it through its env-only config for one process.
- A worker gets the profile and the command over SSH in batch mode. It uses its own checkout, never the developer's files.
- `morph.yaml` is committed without a worker host or key.

---

## 14. Glossary

| Term | Definition |
|---|---|
| **Profile** | A portable JSON description of a machine's conditions, one `{value, status}` per field |
| **Capture, define** | Recording a real machine's conditions, or typing a target by hand |
| **Reproduction** | Applying a profile on another machine. Per-field fidelity says how. |
| **Adapter** | The object that applies one run's conditions and reports the fidelity |
| **Helper** | `morph-shaperd`, the root process that makes native changes |
| **User-space proxy** | A TCP relay with a delay line and a retransmission-stall loss model. Needs no privileges. |
| **Baseline** | Trials on the unconstrained host |
| **Candidate** | One condition, or the full target, applied |
| **Pair** | One baseline trial and one candidate trial from the same round |
| **E-value** | Anytime-valid evidence against "no difference". Reject at `K / alpha`. |
| **Interaction** | A failure that only occurs when two conditions are combined |
| **Boundary** | The parameter value where failures begin, reported as a credible interval |
| **Minimal set** | The 1-minimal subset of conditions that still reproduces the failure |
| **Invalid trial** | A run the app could not attempt. Retried, never counted. |
| **Fidelity** | Per-field record of the mechanism used and its status |
| **Regression bundle** | A saved, replayable record of a failure and its conditions |
