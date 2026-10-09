# Cloud execution

> When this machine cannot honour a profile, hand the run to one that can. Only when you ask.

## Why it exists

Morph never fakes hardware equivalence.

```
Requested: 16 GB RAM
Local:      8 GB RAM
Result:    NOT_REPRODUCIBLE_LOCALLY
```

A laptop with 8 GB does not pretend to be a 16 GB machine. When a profile exceeds the host there are two honest outcomes: run it somewhere that fits, or say plainly that it cannot be reproduced. This feature is the first of those.

Cloud is a **fallback, not a default**. A run leaves the machine only when both hold: you passed `--cloud`, and staying would mean lying about the environment. A configured worker never changes a plain `morph run`.

The worker is any SSH-reachable Linux box: a GCP instance, a Raspberry Pi, a spare laptop. There is no provider API. `cloud.provider` in `morph.yaml` is a label for provenance only.

## How it works

The worker runs **the same `morph run`** against **the same profile JSON**:

```mermaid
flowchart TD
    start(["morph run --cloud -p profile.json -c command"]) --> assess["assess_locally: compare the profile with this host"]
    assess --> fits{"Any shortfall?"}
    fits -->|no| local["Run here with the local Controller"]
    fits -->|yes| conf{"Worker configured, and MORPH_NO_NETWORK unset?"}
    conf -->|no| refuse["NOT_REPRODUCIBLE_LOCALLY, exit code 2"]
    conf -->|yes| ssh["ssh worker: morph run --profile FILE --command CMD --json<br/>the profile travels on stdin"]
    ssh -->|a RunResult comes back| remote["Result with the worker's fingerprint, adapter and fidelity"]
    ssh -->|no answer, refusal, or no result| refuse
```

There is no second execution engine. A fix to the adapters or to process execution reaches cloud runs the moment the worker's binary is updated. A cloud result is directly comparable with a local one because the same code produced both: the returned `RunResult` carries the worker's `host_fingerprint`, `adapter`, `fidelity` map and `morph_version`, so a mismatch is visible.

A worker that is down is an error. It never degrades into a quiet local run: evidence about the wrong environment is worse than none.

| Module | Job |
|---|---|
| `crates/morph-remote/src/capability.rs` | Does the profile exceed this host, and would another machine fix it? |
| `crates/morph-remote/src/worker.rs` | SSH transport: probe the worker, run a profile on it |
| `crates/morph-remote/src/lib.rs` | `run_anywhere`: local, remote, or an honest refusal |

### What counts as needing a worker

Only shortfalls a **different machine** would fix:

| Field | Shortfall when |
|---|---|
| `memory.total_mb` | more than this host's RAM (2 % tolerance for rounding) |
| `cpu.cores` | more than this host's logical cores |
| `cpu.quota_percent` | below 100 on a host that is not Linux (quota throttling needs cgroups) |
| `cpu.architecture` | not this host's architecture |
| `os.family` | not this host's OS |

Locale, timezone, process limits and network shaping are **not** shortfalls. They are the adapter's business, and every field reports what was done (`reproduced`, `approximated`, `unavailable`). Treating them as shortfalls would send every shaped run to a worker.

### What travels over SSH

- The connection uses `BatchMode=yes`, a connect timeout and `StrictHostKeyChecking=accept-new`. It never prompts.
- The profile is written to the remote command's stdin and saved to a temporary file there. The file is removed when the run ends.
- The remote command is `cd <workdir>; <binary> run --profile <file> --command '<cmd>' --timeout <s> --json`. It has no `--cloud`, so a worker never forwards a run again.
- The answer is the last JSON object on stdout. Anything token-shaped is scrubbed from error text before it is shown.

## Configuration

Nothing is required until a worker exists. One `cloud:` block in `morph.yaml`. Keep `host` blank in git:

```yaml
cloud:
  enabled: true
  provider: gcp                                  # provenance only
  host: ""                                       # set from the environment, below
  user: "morph-worker"
  ssh_key: ~/.ssh/morph_gcp
  binary: /home/morph-worker/.cargo/bin/morph    # the morph binary on the worker
  workdir: /home/morph-worker/morph              # where commands run on the worker
```

`cloud.binary` may be a bare `morph` when it is on the worker's non-interactive `PATH`. The old key `cloud.python` is still read as an alias, so an older `morph.yaml` keeps loading.

Point Morph at a worker from the environment or from `.env`. The environment wins over the file, so credentials never land in git:

```bash
export MORPH_CLOUD_HOST=34.10.20.30      # or rbpi.local
export MORPH_CLOUD_USER=morph-worker
export MORPH_CLOUD_SSH_KEY=~/.ssh/morph_gcp   # optional
```

`MORPH_WORKER_HOST`, `MORPH_WORKER_USER` and `MORPH_WORKER_SSH_KEY` are accepted as aliases.

`MORPH_NO_NETWORK=1` is the guard for tests and air-gapped demos. Every SSH attempt fails fast, `morph cloud` refuses to probe, and `morph doctor` skips the worker check.

## Using it

```bash
# Does this host fall short of the profile, and is a worker ready?
morph cloud --profile target.json

# Run, routing to the worker ONLY if this host cannot satisfy the profile
morph run --profile target.json --command "cargo test --quiet" --cloud

# Host health, including the worker probe (skipped under MORPH_NO_NETWORK)
morph doctor
```

`morph cloud` probes three things, in the order they break a demo:

1. The box answers over SSH.
2. Morph is installed there: `<binary> version --json` returns a version.
3. The account can use `tc` without a password: `sudo -n tc qdisc show dev lo`.

Exit codes for `morph run --cloud`: `0` passed, `1` the run failed, `2` `NOT_REPRODUCIBLE_LOCALLY` (the host fell short and no worker could take it).

## Setting up a worker

Use Linux with 2 to 4 vCPUs, 8 to 16 GB RAM and 30 to 50 GB of disk. It must be a real VM or a real board, because native shaping needs root. Serverless and PaaS hosts do not work.

### GCP

```bash
gcloud compute instances create morph-worker \
  --machine-type=e2-standard-4 \
  --image-family=ubuntu-2404-lts-amd64 --image-project=ubuntu-os-cloud \
  --boot-disk-size=50GB

# from your machine: bootstrap it over SSH, nothing to copy first
ssh -i ~/.ssh/morph_gcp morph-worker@<ip> 'bash -s' < scripts/setup_gcp_worker.sh
```

The script is safe to re-run. It does four things in the order that matters:

1. **System packages**, including `iproute2` (`tc`) and a linker.
2. **The binaries** `morph`, `morph-shaperd` and `morph-demo`. With `MORPH_RELEASE_URL` set to a release tarball it installs from that. Otherwise it installs Rust and builds from source. The repository is private, so a source build needs credentials on the worker.
3. **Privileges.** Passwordless `sudo tc`, and an opt-in delegated cgroup: it creates `/sys/fs/cgroup/morph`, hands it to the worker user and enables the `cpu` and `memory` controllers.
4. **A self-check.** It applies and removes a `netem` delay on `lo`, then runs `morph version --json`, `morph doctor` and `morph helper status`.

The script has not been run on a real worker since the Rust port. Treat its first run as a test.

### How shaping is reached on the worker

`morph run` on the worker picks its mechanism the same way it does on a laptop:

| On the worker | Network | CPU and memory |
|---|---|---|
| The helper is reachable | `tc netem` on `lo`, `reproduced` | a per-run cgroup, `reproduced` |
| No helper, `MORPH_CGROUP_PATH` set | user-space proxy | the delegated cgroup, `reproduced` |
| Neither | user-space proxy | runtime hints, `approximated` |

The helper is reachable when the worker user may run `sudo -n morph-shaperd` (the default on a GCP VM, where the login user has passwordless sudo), or when the helper is installed as a service. For a locked-down box install the service: see [helper.md](./helper.md). `morph helper status` on the worker tells you which case you are in.

To use the delegated cgroup without the helper, export `MORPH_CGROUP_PATH=/sys/fs/cgroup/morph` in the worker's environment.

Two choices worth making on purpose:

- **Pick a machine larger than the laptop.** The motivating case is "requested 16 GB, local 8 GB". A worker with less RAM than the laptop makes the fallback pointless.
- **Pick the architecture your targets need.** The profile carries `cpu.architecture`. An x86_64 target on an ARM worker is exactly the case that is marked `unavailable`.

### Raspberry Pi

The same script works on Raspberry Pi OS. The Lite image needs two extras for the demo corpus: generate the locales (`de_DE.UTF-8`, `en_US.UTF-8`) and install `tzdata`. The Pi is a good host for the `race` app under a real cgroup CPU quota, which macOS and Windows cannot supply. Point `MORPH_CLOUD_HOST=rbpi.local` at it and run with `--cloud` and a profile whose `cpu.quota_percent` the laptop cannot honour.

Check the one thing that sinks a demo before building on it:

```bash
ssh morph-worker@<ip> 'sudo -n tc qdisc add dev lo root netem delay 100ms && \
                       sudo -n tc qdisc del dev lo root && echo SHAPING_OK'
```
