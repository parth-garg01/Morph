# The privileged helper: `morph-shaperd`

> A small root process that shapes loopback and manages per-run cgroups. It writes every change down before making it, and undoes it when its client goes away.

## Why a separate binary

Real network shaping (`tc netem`, dummynet) and cgroup limits need root. The `morph` binary parses profiles, runs user commands, serves an HTTP API and talks to GitHub. None of that should run as root.

So the privileged part is split out:

- `morph` runs as the user and never needs root.
- `morph-shaperd` runs as root and does three things only: shape loopback, manage per-run cgroups, keep a journal.
- They talk over a small line protocol (`crates/morph-shape-proto`). The helper depends on that crate and on system crates, nothing else in the workspace.

Without the helper Morph still works. The network goes through the user-space proxy, CPU and memory travel as runtime hints, and every field says so in its fidelity record.

| Platform | Network | CPU and memory |
|---|---|---|
| Linux | `tc qdisc replace dev lo root netem` | cgroup v2 under `/sys/fs/cgroup/morph/<run>`: `cpu.max`, `memory.max`, `memory.swap.max = 0` |
| macOS | a dummynet pipe, loaded through the `pf` anchor `com.apple/morph` | none (macOS has no cgroups) |
| Windows | no helper | no helper |

## How `morph` finds it

`morph_shape::helper::discover` tries these in order and stops at the first that works:

1. Nothing, when `MORPH_NO_NATIVE` or `MORPH_NO_NETWORK` is set.
2. The service socket: `/run/morph/shaperd.sock` on Linux, `/var/run/morph/shaperd.sock` on macOS, or `MORPH_SHAPERD_SOCKET`.
3. `morph-shaperd --stdio` started directly, when `morph` itself runs as root.
4. `sudo -n morph-shaperd --stdio`. This fails at once without cached credentials, so it never hangs on a password prompt. `MORPH_NO_SUDO=1` skips this step.

The binary is looked up in `MORPH_SHAPERD`, then next to the `morph` executable, then on `PATH`.

Discovery is lazy. The controller only looks for the helper when a profile asks for network shaping or for a requested CPU quota or memory limit.

```bash
morph helper status        # is it reachable, how, and what has it applied
morph helper cleanup       # revert everything recorded, including leftovers of a dead helper
morph helper install       # print a service unit for this OS
```

## Command line

```text
morph-shaperd --stdio              serve one client on stdin and stdout
morph-shaperd --socket PATH        serve clients on a Unix socket (the service)
morph-shaperd --cleanup            revert everything in the journal and exit
morph-shaperd --status             print the journal and exit
morph-shaperd --check              print what this host supports and exit
  --state-dir DIR                  journal directory (default /run/morph)
  --dry-run                        journal and log, change nothing (no root needed)
```

The helper refuses to start unless it runs as root. `--dry-run` lifts that, because it changes nothing.

## Protocol

One JSON object per line in each direction. The client sends a request and reads one response. `PROTOCOL_VERSION` is 1, and both sides refuse a mismatch.

| Request (`op`) | Fields | Response (`status`) |
|---|---|---|
| `hello` | `version` | `hello` with `version`, `platform`, `capabilities` |
| `apply_network` | `run_id`, `network` | `applied` with `mechanism`, `detail`, or `busy`, or `error` |
| `apply_resources` | `run_id`, `resources` | `applied`, or `error` |
| `attach` | `run_id`, `pid` | `done`, or `error` |
| `revert` | `run_id` | `reverted` with `count`, `failures` |
| `status` | none | `status` with `entries` |
| `cleanup_all` | none | `reverted` with `count`, `failures` |

`hello` must be the first message on every connection.

```json
{"op":"apply_network","run_id":"run-1","network":{"latency_ms":120.0,"packet_loss_percent":18.0,"bandwidth_mbps":null,"jitter_ms":null}}
{"status":"applied","mechanism":"tc netem on lo","detail":"netem delay 60ms loss 18%"}
```

- `network.latency_ms` is a round-trip time. The helper applies half per direction.
- `resources.cpu_quota_percent` uses 100 for one full core.
- Only one run may shape the network at a time. A second one gets `busy`, and the adapter falls back to the proxy for that run.

## A session, and the journal

```mermaid
sequenceDiagram
    participant M as morph
    participant H as morph-shaperd
    participant J as journal file
    participant K as kernel

    M->>H: hello, version 1
    H-->>M: hello with platform and capabilities
    M->>H: apply_network for run-1
    H->>J: lock, then undo entries left by dead helpers
    H->>J: write the undo entry, fsync, rename
    H->>K: tc qdisc replace dev lo root netem
    H-->>M: applied with mechanism and detail
    M->>H: apply_resources for run-1
    H->>J: write the cgroup entry
    H->>K: create the cgroup, write cpu.max and memory.max
    H-->>M: applied
    M->>H: attach pid to run-1
    H->>K: write the pid to cgroup.procs
    H-->>M: done
    Note over M: the target runs
    alt the run ends normally
        M->>H: revert run-1
    else morph is killed or the connection drops
        Note over H: end of input on the connection
    end
    H->>K: undo every change of this connection
    H->>J: remove those entries
    Note over H,J: If the helper itself dies, its entries stay in the journal until the next helper, the service start or morph helper cleanup reverts them
```

The journal is what makes this safe:

- **Written before the change.** An entry holds the run id, a description, the owning helper's pid and how to undo it (`tc qdisc del`, flush the anchor and delete the pipe, or kill and remove the cgroup). It is on disk before the kernel is touched. If the change then fails, the entry is undone and removed.
- **Durable.** Each write goes to a temporary file, is fsynced, is renamed into place, and the directory is fsynced.
- **Exclusive.** Every read-modify-write holds a file lock, so two helpers never interleave. The "is the network already shaped" check and the write share that lock.
- **Self-clearing.** The file lives in `/run/morph` (Linux) or `/var/run/morph` (macOS). A reboot clears it, and a reboot also clears every qdisc, pf rule and cgroup it could describe.

Three things revert changes:

1. **`revert`** from the client, at the end of a run.
2. **Disconnect.** When the connection ends for any reason, the session reverts everything that connection applied. A `morph` that was killed with SIGKILL leaves nothing behind.
3. **Stale cleanup.** An entry whose owner pid is no longer alive belongs to a dead helper. It is reverted before the next `apply_network`, when a helper starts (the service unit also runs `--cleanup` first), and by `morph helper cleanup`.

There is a second, user-level journal at `~/.morph/state/shaping.json`. It covers the one native change `morph` makes without the helper: writes into a delegated cgroup (`MORPH_CGROUP_PATH`). It works the same way: record first, remove after the revert. `morph doctor` and `morph helper cleanup` undo leftovers.

## Installing it as a service

`sudo -n` works on a developer laptop only while sudo credentials are cached. For CI runners and workers, install the helper as a service. `morph helper install` prints the unit for the current OS, with the real path of the binary filled in.

**Linux (systemd).** Save the output as `/etc/systemd/system/morph-shaperd.service`:

```ini
[Unit]
Description=Morph privileged shaping helper

[Service]
ExecStartPre=/usr/local/bin/morph-shaperd --cleanup
ExecStart=/usr/local/bin/morph-shaperd --socket /run/morph/shaperd.sock
Restart=on-failure
NoNewPrivileges=yes
ProtectHome=yes
PrivateTmp=yes

[Install]
WantedBy=multi-user.target
```

```bash
sudo groupadd morph
sudo usermod -aG morph "$USER"          # log in again for the group to apply
sudo systemctl enable --now morph-shaperd
morph helper status
```

The socket is created with mode `0660` and group `morph`. Root and members of that group may connect.

**macOS (launchd).** Save the output as `/Library/LaunchDaemons/dev.morph.shaperd.plist`, then:

```bash
sudo launchctl load -w /Library/LaunchDaemons/dev.morph.shaperd.plist
morph helper status
```

The plist runs `morph-shaperd --socket /var/run/morph/shaperd.sock` with `RunAtLoad` and `KeepAlive`.

## Security model

The helper is the only part of Morph that runs as root, so its surface is kept small.

| Threat | What the helper does |
|---|---|
| A client asks for an extreme value | Hard limits on every request: latency up to 60 000 ms, jitter up to 10 000 ms, bandwidth up to 100 000 Mbit/s, memory at least 16 MB |
| A crafted run id escapes the cgroup directory | A run id is `[A-Za-z0-9-]`, at most 48 characters. It is the only client text that reaches a path. |
| Shell or argument injection | No shell is ever used. Tools run from absolute paths, with a cleared environment and a fixed `PATH`. Arguments are built from validated numbers only. |
| A user moves someone else's process into a cgroup | `attach` checks that the pid belongs to the caller. The caller is the socket peer's uid, or `SUDO_UID` under sudo. |
| A client attaches to a run it did not create | `attach` only works for a run applied on the same connection |
| Anyone on the machine connects | The socket is `0660`, owned by root and the `morph` group |
| A crash leaves the machine shaped | The journal, revert on disconnect, and stale cleanup described above |
| Editing the system firewall on macOS | Rules load under the anchor `com.apple/morph`, which the stock `/etc/pf.conf` already evaluates. The main ruleset is not edited. `pfctl -E` takes one reference on pf being enabled, and the revert releases exactly that reference. |

What the helper can do, at most: delay or drop traffic on loopback, and limit the CPU and memory of processes the caller already owns. It cannot run a command, read a file for a client, or touch another interface.

## Testing without root

The protocol, the journal and the revert rules are tested without root through the dry-run backend. It journals and logs every step and changes nothing.

```bash
morph-shaperd --stdio --dry-run --state-dir /tmp/morph-dry      # by hand
MORPH_SHAPERD_DRY_RUN_DIR=/tmp/morph-dry morph run ...          # through the client
cargo test -p morph-shaperd --test helper                       # the session tests
```

The real kernel paths are covered by `crates/morph-shaperd/tests/root_linux.rs`. Those tests only run as root with `MORPH_ROOT_TESTS=1`, in the `linux-root` CI job:

```bash
sudo -E env MORPH_ROOT_TESTS=1 cargo test -p morph-shaperd --test root_linux -- --test-threads=1
```
