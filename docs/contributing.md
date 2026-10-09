# Contributing

> How the workspace is laid out, how it is tested, and the rules a change has to keep.

## Getting started

You need a stable Rust toolchain (1.85 or newer) and, for the dashboard, Node 22.

```bash
cargo build --workspace                    # every crate and binary
cargo test --workspace --locked            # set MORPH_NO_SUDO=1 to avoid sudo prompts
cd frontend && npm ci && npm run lint && npm run build
```

On Windows the default MSVC toolchain needs the Visual Studio Build Tools linker. Without it, install the GNU toolchain and prefix the commands: `cargo +stable-x86_64-pc-windows-gnu test --workspace`.

## Workspace layout

Sixteen crates under `crates/`. The map, the dependency rules and what each crate holds are in [architecture.md](./architecture.md), section 2. The short version:

| Layer | Crates | Rule |
|---|---|---|
| Contract | `morph-types` | Every JSON shape. No logic that needs IO. |
| Pure logic | `morph-stats`, `morph-engine` | No IO, no clock. Same inputs, same result. |
| Host access | `morph-profile`, `morph-exec`, `morph-shape`, `morph-shape-proto`, `morph-shaperd` | Each talks to one part of the OS |
| Composition | `morph-runtime` | The only crate that joins shaping and execution |
| Features | `morph-regress`, `morph-projects`, `morph-remote` | Built on the runtime |
| Orchestration | `morph-service` | The one path shared by the CLI and the daemon |
| Surfaces | `morph-cli`, `morph-daemon` | Parsing and presentation only |
| Fixtures | `morph-corpus` | Demo apps and test binaries. A dev-dependency for the others. |

Shared dependency versions live in the root `Cargo.toml` under `[workspace.dependencies]`. A crate asks for one with `name.workspace = true`.

Think twice before adding a dependency. `cargo deny` checks licences, advisories and bans on every pull request (`deny.toml`). Crates with a C build step (`ring`, `aws-lc`) are avoided on purpose, because they break cross-checking. That is why GitHub calls go through the system `curl`.

## Before every pull request

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

All three must be clean on your own platform. Then check the platforms you are not on (see [Cross-checks](#cross-checks)).

If you touched `frontend/`: `npm run lint && npm run build`.

If you touched `.github/workflows/`: run `actionlint`.

## Test tiers

| Tier | Where | Command | Notes |
|---|---|---|---|
| Unit | `#[cfg(test)]` modules in each crate | `cargo test --workspace` | Fast, no processes |
| Golden parity | `morph-stats/tests/golden.rs`, `morph-engine/tests/golden.rs` | same | Compared with `fixtures/golden/` |
| Integration | one `tests/` suite per crate | same | Start real processes: the `morph` binary, the daemon, the helper in dry-run |
| Corpus contract | `morph-corpus/tests/contract.rs` | `cargo test -p morph-corpus` | Each demo app: baseline passes, condition fails, `--fixed` passes |
| Flagship, end to end | the ignored test in the same file | `cargo test --workspace -- --ignored flagship` | About 90 seconds. `morph experiment` must blame the combination. |
| Root, Linux only | `morph-shaperd/tests/root_linux.rs` | see below | Real `tc netem`, cgroups and crash recovery |
| Dashboard | `frontend/` | `npm run lint && npm run build` | Then exercise the screens against `morph serve` |

The root tier needs root and is skipped unless asked for:

```bash
sudo -E env MORPH_ROOT_TESTS=1 cargo test -p morph-shaperd --test root_linux --locked -- --test-threads=1
```

It runs in the `native shaping (Linux, root)` CI job. Everything else runs unprivileged.

### Keeping tests isolated

| Variable | Use it to |
|---|---|
| `MORPH_HOME=<tmpdir>` | keep the project registry out of `~/.morph` |
| `MORPH_STATE_DIR=<tmpdir>` | keep the user journal out of `~/.morph/state` |
| `MORPH_NO_SUDO=1` | stop helper discovery from calling `sudo -n` |
| `MORPH_NO_NETWORK=1` | forbid SSH and native shaping |
| `MORPH_SHAPERD_DRY_RUN_DIR=<tmpdir>` | make the client start a dry-run helper, so the helper path is tested without root |

### `morph-probe`: a target for tests

Integration tests need a command that passes or fails on demand. A shell one-liner would not run on Windows, so the workspace ships a tiny binary instead, `morph-probe` (`crates/morph-corpus/src/bin/morph-probe.rs`):

```text
morph-probe exit <code>                 exit with that code
morph-probe echo-env <VAR>...           print the values on one line, unset ones left out
morph-probe sleep <seconds>             sleep, for timeout tests
morph-probe pid                         print its own pid
morph-probe fail-if-all <cond>...       exit 1 when every condition holds, else 0
```

A condition is `VAR` (set and not empty), `VAR:gt:<n>` or `VAR:eq:<text>`. The flagship shape for tests is:

```rust
let command = morph_corpus::probe("fail-if-all MORPH_NET_LATENCY_MS:gt:0 MORPH_NET_PACKET_LOSS_PCT:gt:0");
```

It fails only when latency and loss are both applied, with no real network and no timing. `morph_corpus::probe` returns a quoted command line for the built binary. If the binary is missing it tells you to run `cargo build --workspace` first.

Write new tests so they run on Linux, macOS and Windows. Gate only the piece that is truly POSIX-only (a descriptor limit, the helper, running an exported shell script) with `#[cfg(unix)]`, not the whole file.

## Golden fixtures and the parity rule

`fixtures/golden/*.json` holds the exact outputs of the original Python engine, recorded once from the tag `python-final`. The Rust tests compare against them. They are the oracle for the statistics and for every decision the engine makes.

| Quantity | Tolerance |
|---|---|
| Special functions, p-values | relative 1e-9 |
| e-values | absolute 1e-9 in log space |
| Posterior densities | relative 1e-9 |
| Decisions: stop round, verdict, outcome, ddmin set | exact |
| Interaction probability (Monte Carlo) | within 0.02 |

The rules:

1. **Never widen a tolerance to make a test pass.** A different decision is a bug.
2. **Keep the fixtures forever.** The recorder script was removed with the Python code, so they cannot be regenerated here. To read the original source: `git show python-final:morph/engine/sequential.py`.
3. **Candidate order matters.** The fixture files have sorted keys, so the order of candidates comes from `result.comparisons`.
4. **Text is part of the contract.** Summaries are shown as they are in the dashboard. `morph_types::pyfmt` reproduces Python's number formatting for that reason.

Three more files are contracts and are protected by `CODEOWNERS`:

- `contracts/openapi.python.json`: the API the dashboard was built against. The daemon must keep honouring it.
- `contracts/parameters.json`: the parameter catalog. A copy lives in `crates/morph-types/catalog/`.
- `fixtures/bundles/flagship-v1`: a v1 regression bundle. It must keep loading.

A deliberate change of behaviour needs a note in [adr/0001-rust-port.md](./adr/0001-rust-port.md), not a quiet edit to a fixture.

## Cross-checks

A change has to build on all three platforms. `cargo clippy --target <triple>` type-checks a platform you are not on. It does not run anything.

```bash
rustup target add x86_64-pc-windows-msvc x86_64-unknown-linux-gnu aarch64-apple-darwin
CARGO_TARGET_DIR=target/cross cargo clippy --workspace --all-targets --locked --target aarch64-apple-darwin -- -D warnings
rm -rf target/cross
```

Real runs on the other platforms come from CI (`test` on Linux, macOS and Windows) or from a second machine. On Windows, WSL is a quick way to run the Linux suite.

Platform-specific code lives behind `cfg` in a few known places:

| Area | Files |
|---|---|
| Process control | `morph-exec/src/unix.rs`, `morph-exec/src/windows.rs` |
| Host capture | `morph-profile/src/collectors.rs` (locale, link type, limits) |
| Native shaping | `morph-shaperd/src/backend.rs` (Linux, macOS, dry-run) |
| Timezone and locale export | `morph-shape/src/adapter.rs`, `morph-shape/src/locale.rs` |

## Things that bite

- **Disk.** A debug build of the workspace is large. `CARGO_INCREMENTAL=0` and `CARGO_PROFILE_DEV_DEBUG=0` make it much smaller. Delete `target/cross` after a cross-check.
- **Stale binaries.** Integration tests run the built `morph`, `morph-shaperd`, `morph-demo` and `morph-probe`. After editing one, rebuild before trusting a test of another crate.
- **Spawn blocks until `exec`.** In `morph-exec`, anything that holds the child before `exec` must be released from another thread. The start gate does this.
- **`sysinfo` and the open-file limit.** Its first use raises the soft `RLIMIT_NOFILE`. `morph-exec` restores it. Do not call `sysinfo` process APIs from a new place without doing the same.
- **Process CPU needs two samples.** A CPU value of `null` for a very short run is expected.
- **Statistics facts for tests.** With three candidates the e-value bar is 60, and perfect separation needs 9 pairs, so a sequential test needs `max_rounds` of at least 9. A batch with n = 3 and three candidates triggers the small-sample warning. n = 4 does not.
- **Routes.** Keep every route at both `/` and `/api/v1`. The dashboard opens WebSockets at the root.
- **The `race` app.** It relies on the lock in `race.rs` to model interpreter scheduling. Plain threads race at baseline.

## Pull requests and commits

- Branch from `main`. Branches are numbered in order of merge: `NN-short-name`.
- A pull request title is `NN: what changed`. The body says what it replaces, the decisions made, how it was tested, and `Fixes #N` for each issue it closes.
- No em dashes in documentation, UI copy or comments. Use commas, colons or parentheses. Write short, plain sentences.
- Never commit secrets. `.env` is gitignored. `morph.yaml` is committed without a worker host or key.
- Delete a branch once it is merged.

## Where to read next

- [architecture.md](./architecture.md): crates, contracts, the run sequence, the API.
- [how-it-works.md](./how-it-works.md): the pipeline and the maths.
- [helper.md](./helper.md): the privileged helper.
- [faultyapps.md](./faultyapps.md): the demo corpus and its contract.
