# Deployment

Morph is local-first. The API runs arbitrary commands on the machine it is started on, so the normal deployments are "on the developer's laptop", "on a CI runner" and "on a worker box you own". This page covers all three, what is committed, and what lives in the environment.

## The three places Morph runs

```mermaid
flowchart TB
    subgraph laptop["Developer laptop"]
        dash["React dashboard in the browser"]
        serve["morph serve on 127.0.0.1:8000<br/>API, WebSocket and static dashboard"]
        cli["morph CLI"]
        local["Local run: user-space proxy, or morph-shaperd when reachable"]
        dash -->|"HTTP and WebSocket, same origin"| serve
        serve --> local
        cli --> local
    end
    subgraph worker["SSH worker, Linux"]
        wmorph["morph run --json"]
        shaperd["morph-shaperd as root"]
        kernel["tc netem on lo, cgroup v2"]
        wmorph --> shaperd
        shaperd --> kernel
    end
    subgraph ci["CI runner"]
        test["Exported test: morph replay ID"]
        bundle[".morph/regressions/ID, committed with the project"]
        cirun["Run under the bundle's environment"]
        test --> bundle
        test --> cirun
    end
    cli -->|"morph run --cloud: profile on stdin over SSH"| wmorph
    wmorph -->|"RunResult as JSON"| cli
    cli -->|"morph save and morph export, then git commit"| bundle
```

| Place | What runs there | Shaping |
|---|---|---|
| Laptop | `morph`, `morph serve`, the dashboard | The proxy by default. The helper when it is installed or sudo is cached. |
| CI runner | `morph replay` from an exported test | The proxy with no setup. The helper for native shaping on Linux runners. |
| SSH worker | `morph run`, started by a laptop with `--cloud` | The helper, for conditions the laptop cannot honour |

## Installing the binaries

**From a release.** Each `v*` tag builds archives for Linux (x86_64, aarch64), macOS (aarch64, x86_64) and Windows (x86_64), with SHA-256 checksums. An archive unpacks to:

```
morph-<version>-<target>/
  bin/morph
  bin/morph-shaperd          (not on Windows)
  bin/morph-demo
  share/morph/dashboard/     the built dashboard
```

Put `bin/` on `PATH`. `morph serve` finds the dashboard at `../share/morph/dashboard` next to its own binary, so keep the layout.

**From source.** You need a stable Rust toolchain, and Node 22 for the dashboard.

```bash
cargo build --release --workspace          # target/release/morph, morph-shaperd, morph-demo
cd frontend && npm ci && npm run build     # frontend/dist
```

On Windows the default MSVC toolchain also needs the Visual Studio Build Tools linker. The `x86_64-pc-windows-gnu` toolchain works without it.

## What goes where

| Kind | File | Committed? | Examples |
|---|---|---|---|
| Project settings | `morph.yaml` | yes | trial defaults, adapters, worker provider, GitHub OAuth client id (public) |
| Secrets and per-machine values | `.env` | no (gitignored) | `MORPH_GITHUB_TOKEN`, `MORPH_CLOUD_HOST`, `MORPH_CLOUD_USER`, `MORPH_CLOUD_SSH_KEY`, `MORPH_EXTRA_ORIGINS` |
| Reference for `.env` | `.env.example` | yes | every variable Morph reads, with a comment each |
| Regression bundles | `.morph/regressions/<id>/` | yes | the profile, command and expected outcome of a known failure |

`morph` loads the nearest `.env` at startup, walking up from the working directory to the git root. Values already in the environment win, so a container or a CI runner can override the file. `MORPH_ENV_FILE=/path/to/.env` points at a specific file.

Setup for a new machine:

```bash
cp .env.example .env      # then fill in what you need; all of it is optional
morph doctor              # what this host can shape, stale changes, worker status
```

## Laptop: the dashboard in one process

```bash
cd frontend && npm ci && npm run build && cd ..
morph serve                # http://127.0.0.1:8000 serves the API and the built dashboard
```

`morph serve` looks for a built dashboard in `MORPH_DASHBOARD_DIR`, then in `share/morph/dashboard` next to the binary, then in `frontend/dist`. It serves it from the same origin as the API: one port, no CORS configuration, and the dashboard's client-side routes survive a reload.

For frontend development keep using `npm run dev` on port 5173. Vite proxies `/api` and `/ws` to `127.0.0.1:8000`.

Native shaping on a laptop is optional. `morph helper install` prints a service unit for the helper. See [helper.md](./helper.md).

## CI runner: replaying a regression

A regression found on a laptop becomes a check that runs on every push.

```bash
morph save --id checkout-lease -p target.json -c "./run-tests.sh"   # writes .morph/regressions/checkout-lease
morph export checkout-lease --format github                          # a workflow step
git add .morph/regressions/checkout-lease
```

The exported test calls `morph replay checkout-lease`. It finds the bundle by walking up from its own directory, so it works from any folder of the project. The runner needs the `morph` binary on `PATH` and nothing else. The proxy needs no privileges.

For native shaping on a Linux runner, install the helper service on the runner, or let `sudo -n` start it (GitHub-hosted runners have passwordless sudo).

Set `MORPH_NO_NETWORK=1` in CI unless a job is meant to reach a worker. It also turns native shaping off.

## Worker: a box you own

A worker is any SSH-reachable Linux machine with the Morph binaries installed (`scripts/setup_gcp_worker.sh`). Point at it from `.env` (`MORPH_CLOUD_HOST`, `MORPH_CLOUD_USER`, `MORPH_CLOUD_SSH_KEY`), check it with `morph cloud`, and dispatch explicitly with `morph run --cloud`. Details are in [cloud.md](./cloud.md).

## Hosting the dashboard for a demo

The API has no authentication by design, because it is a local tool. So:

1. Run it on a private network, or behind a reverse proxy that authenticates (Tailscale, Cloudflare Access, an nginx basic-auth block, an SSH tunnel).
2. `morph serve -H 0.0.0.0 -p 8000` prints a warning for exactly this reason. Set `MORPH_ALLOWED_HOSTS=demo.example.com` so the server only accepts your host name.
3. If the dashboard is served from a different origin than the API, add that origin: `MORPH_EXTRA_ORIGINS=https://demo.example.com`. Serving the built dashboard from `morph serve` avoids this.
4. GitHub sign-in on a hosted dashboard needs the OAuth App's client id (`github.client_id` in `morph.yaml`, or `GITHUB_CLIENT_ID`). It is a device flow, so there is no callback URL to register per deployment.

A minimal systemd unit for the API:

```ini
[Service]
WorkingDirectory=/opt/morph
EnvironmentFile=/opt/morph/.env
ExecStart=/opt/morph/bin/morph serve -H 127.0.0.1 -p 8000
Restart=on-failure
```

with nginx, or any authenticating proxy, in front of `127.0.0.1:8000`.

## This repository's own CI

`.github/workflows/rust.yml` runs on every push to `main` and on every pull request:

| Job | Checks |
|---|---|
| `rustfmt`, `clippy` | formatting, and lints with warnings as errors |
| `test` | `cargo test --workspace` on Linux, macOS and Windows |
| `native shaping (Linux, root)` | the helper against a real kernel: `tc netem`, cgroups, crash recovery |
| `dashboard` | `npm ci`, lint and build of `frontend/` |
| `cargo deny` | licences, advisories and banned crates (`deny.toml`) |
| `smoke` | release binaries: `morph version`, `morph doctor`, a demo app, one short experiment |

`.github/workflows/release.yml` builds and publishes the archives above when a `v*` tag is pushed. Dependabot opens weekly updates for Cargo, npm and GitHub Actions. Nothing in CI needs a secret.
