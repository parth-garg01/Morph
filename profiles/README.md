# Demo profiles

One `EnvironmentProfile` per demo condition. Each requests exactly one thing
(status `requested`); everything else is a captured host value from the Mac
the corpus was measured on, with locale and timezone neutralised to `C.UTF-8`
and `UTC` so a profile never carries the demo machine's own locale into a trial.

| Profile | Requests | App it breaks | Command |
|---|---|---|---|
| `flagship.json` | `network.latency_ms` 120 (RTT) **and** `network.packet_loss_percent` 18 | `pool_retry` | `morph run -p profiles/flagship.json -c "morph-demo pool_retry test"` |
| `high_latency.json` | `network.latency_ms` 120 | `timeout` | `... -c "morph-demo timeout test"` |
| `locale_de.json` | `locale.locale` de_DE.UTF-8 | `locale_parse` | `... -c "morph-demo locale_parse test"` |
| `tz_dst.json` | `locale.timezone` America/Sao_Paulo | `tz_dst` | `... -c "morph-demo tz_dst test"` |
| `fd_limit.json` | `process.fd_limit` 64 | `fd_limit` | `... -c "morph-demo fd_limit test"` |
| `race_yield.json` | `env_vars.MORPH_C_YIELD_EVERY` 2 | `race` | `... -c "morph-demo race test"` |

Every one of these exits 1 through `morph run` on a laptop with no root, and
the same command without `-p` exits 0. Two need something from the host:
`locale_de.json` needs the `de_DE.UTF-8` locale installed (without it the run is
an invalid trial, exit 2), and `fd_limit.json` needs a POSIX host, since Windows
has no descriptor limit to lower. `morph demo` runs the flagship 2x2 in
sequential mode without needing the file.

`morph-demo` is built with the workspace (`cargo build --workspace`) and must be
on `PATH`, or beside `morph`, for these commands.

The `os`, `cpu` and `memory` sections are that Mac's (`darwin`, arm64, 8 cores,
16 GB). On another host they reconcile to `unavailable` for the OS family,
which is honest and harmless for a local run; with a worker configured and
`--cloud`, an OS mismatch is a shortfall and the run would be routed. To
regenerate for your own host:

```bash
morph define -t high-latency -o profiles/flagship.json     # captures your host + 120 ms / 18 %
```

or, for the others, capture with `morph capture -o base.json` and set the one
`requested` field by hand.
