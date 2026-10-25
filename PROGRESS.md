# Morph build progress

> Living status file. Update it after any work on this codebase, so a new
> session can pick up with full context.

## Where things stand (2026-10-09, `main`)

Morph is a Rust workspace. The port from Python is complete and the Python
implementation is removed from `main`. The baseline is the tag `python-final`
(`ea9d9f4`). Read the old source with `git show python-final:morph/...`.

| Part | State |
|---|---|
| Rust workspace | 16 crates under `crates/`, three binaries: `morph`, `morph-shaperd`, `morph-demo` |
| Dashboard | `frontend/` (React, TypeScript, Vite), served by `morph serve` |
| Python | none: `git ls-files '*.py'` is empty |
| CI | `rust.yml` and `release.yml` are in place. Runs are blocked by org billing (see Known gaps). |
| Docs | rewritten for Rust, with diagrams, in `docs/` |

House rules: commit with your own verified GitHub account, no AI attribution
trailers, no em dashes in docs, UI copy or comments.

## How it was built

Branches are numbered in the order they merged.

| Branch | What it added |
|---|---|
| 01 | fixtures, contracts, the workspace, the ADR |
| 02 to 05 | `morph-types`, `morph-stats`, `morph-engine`, `morph-profile` |
| 06 to 09 | `morph-exec`, `morph-shape-proto`, `morph-shape`, `morph-shaperd`, `morph-runtime` |
| 10 to 13 | `morph-regress`, `morph-projects`, `morph-remote`, `morph-service` |
| 14 to 16 | `morph-daemon`, `morph-cli`, `morph-corpus` |
| 17 | build fixes: the workspace compiles and formats on Windows, the open-file limit no longer drifts (#17, #19, #20, #21, #22) |
| 18 | contract tests for the six demo apps, and the end-to-end flagship test |
| 19 | capture and export fixes: Windows locale, link type on every OS, interpreter detection, exports that work from any folder (#18, #23, #24, #25, #26) |
| 20 | the integration tests run on Windows, through the `morph-probe` test binary (#27) |
| 21 | the Python implementation removed; README rewritten; dashboard checked against `morph serve` |
| 22 | CI jobs for the dashboard, `cargo deny` and a smoke test; the release workflow; Dependabot, CODEOWNERS, templates |
| 23 | the docs rewritten for Rust, with mermaid diagrams |
| 24 | the project workspace: results saved per project on disk, file import with kind detection, one Analyze job (probe, isolate, minimize, threshold), and a Workspace screen with a project tree, tabs, details and tasks |

Issues #17 to #27 are closed. The design record and every decision made on
the way are in [docs/adr/0001-rust-port.md](docs/adr/0001-rust-port.md).

## Verified state

Checked on this tree before the last merge:

| Check | Linux (WSL2, Ubuntu 24.04) | Windows 11 (GNU toolchain) | macOS |
|---|---|---|---|
| `cargo fmt --all --check` | clean | clean | not run |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean | clean | type-checked by cross clippy for `aarch64-apple-darwin` |
| `cargo test --workspace` | 130 passed, 2 ignored | 110 passed, 2 ignored | not run since branch 16 |
| the ignored flagship test | passes | passes | not run since branch 16 |
| `cargo deny check` | passes | not run | not run |
| dashboard against `morph serve` | not run | every screen, no console errors | not run |

The flagship experiment (`morph experiment` on `morph-demo pool_retry test`)
reaches `environment_caused` with `full_treatment` decisive after 9 pairs,
`E = 102`. Those are the Python numbers.

The Windows count is lower because some tests are POSIX-only: the helper,
descriptor limits, and running an exported shell script.

## Known gaps

- **GitHub Actions does not run.** Every job fails within seconds with "recent
  account payments have failed or your spending limit needs to be increased".
  That is an organisation billing setting, not a code problem. Until it is
  fixed, the checks above are the local ones.
- **Root shaping is untested since the port.** `tc netem`, cgroup limits and
  crash recovery are covered by `crates/morph-shaperd/tests/root_linux.rs`,
  which needs root and has only run in the dry-run form locally.
- **macOS has not run the tree since branch 16.** Later branches were only
  type-checked for it. The macOS link detection added in branch 19 is covered
  by parser tests on sample output, not by a real Mac.
- **The Windows MSVC target is unbuilt locally.** Windows was built with the
  GNU toolchain. The release workflow targets MSVC.
- **`release.yml` has never executed**, for the billing reason above.
- **`scripts/setup_gcp_worker.sh` has not been run on a real worker** since it
  was rewritten for the Rust binaries.
- **The worker probe checks `sudo tc`, the runtime uses the helper.** On a
  worker where the user may run `tc` but not `morph-shaperd` under sudo, the
  probe reports the worker as able to shape while runs fall back to the proxy
  (and say so in their fidelity). See [docs/cloud.md](docs/cloud.md).
- **CPU and memory limits are enforced on Linux only.** Elsewhere they travel
  as runtime hints and are reported `approximated`. The `race` app uses a
  yield knob off Linux.
- **Not ported, on purpose:** the Textual TUI, and the 2D surface and blame
  endpoints, which no dashboard screen called.
- **`Website/`** (the landing page) is still in this repository. Moving it out
  is the owner's call.
- **`graphify-out/`** is no longer tracked. Regenerate it locally when needed.

## Resuming

1. `git log --oneline` on `main` is authoritative.
2. Read [docs/contributing.md](docs/contributing.md) for the checks to run
   before a pull request.
3. Run `morph doctor`, then `morph demo`, then `cargo test --workspace` before
   trusting a change.
4. Keep the honesty rules: no invented numbers, invalid trials are not
   failures, every field carries its fidelity.
5. Keep the parity rule: `fixtures/golden/` is the oracle. Never widen a
   tolerance to make a test pass.
