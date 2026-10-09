# Morph: the faulty demo apps

> The deliberately faulty apps Morph reproduces failures in: what they are, the contract they follow, how each one is driven, and how they are checked.

The apps live in one crate, `crates/morph-corpus`, and ship as one binary, `morph-demo`. Read this before changing anything there. The module comment at the top of each source file carries the details; this page is the map.

---

## Contents

1. [What these apps are](#1-what-these-apps-are)
2. [The interface contract](#2-the-interface-contract)
3. [Design rules every app must follow](#3-design-rules-every-app-must-follow)
4. [Crate layout](#4-crate-layout)
5. [The six apps](#5-the-six-apps)
6. [How a condition reaches an app](#6-how-a-condition-reaches-an-app)
7. [Verification](#7-verification)
8. [Real bugs worth adding](#8-real-bugs-worth-adding)
9. [Pitfalls](#9-pitfalls)

---

## 1. What these apps are

They are **controlled failure fixtures**, not randomly buggy programs. Each app is the smallest program where **one environment knob moves the failure rate from about 0 % to about 100 %**, reliably, on demand.

Each one is built with:

- a known **trigger** (which condition causes it),
- a known **threshold** (the value at which it flips),
- a **clean baseline** (near-zero failures when the condition is absent),
- a **one-line fix** behind `--fixed`, so the fix, replay, PASS step of the demo is obvious on screen.

An app that fails unpredictably at baseline is useless. The engine's baseline against treatment comparison has nothing to measure against, and the live demo becomes a coin flip.

---

## 2. The interface contract

Every app exposes the **same** command line, so Morph never needs per-app special cases.

```
morph-demo <app> run             run once, human-readable, exit 0, 1 or 2
morph-demo <app> test            the same in machine mode: the last stdout line is a JSON object
morph-demo <app> run --fixed     the FIXED variant (flags are accepted in any order)
```

`<app>` is one of `timeout`, `pool_retry`, `race`, `locale_parse`, `fd_limit`, `tz_dst`.

The `test` JSON line is one line, the last line of stdout:

```json
{"result": "fail", "signal": "TimeoutException", "duration_ms": 253, "detail": "deadline 250ms exceeded"}
```

`result` is `pass`, `fail` or `error`.

Rules:

- **The exit code is the source of truth.** `0` passed. `1` the engineered failure occurred. `2` an *invalid trial*: the app could not attempt the test (a locale that is not installed, an unknown timezone, a descriptor limit too low to even start). Morph marks a run invalid on exit 2 (and on 126, 127 and launch failures). The engine retries an invalid trial and never counts it as a pass or a failure. So exit 2 is reserved for trials that are truly invalid. A bad command line is also exit 2.
- **Fail only through the app's own contract.** Under Morph's proxy, packet loss is delivered as *delay* (a retransmission stall), never as corrupted bytes. A network fixture therefore fails through its deadline. A protocol error is a setup error, not a failure.
- **Single process.** The app starts its own server on a background thread and tears it down. Morph runs one command. It does not orchestrate a client and a server.
- **Fast.** A baseline `test` run finishes in well under a second. The failing legs of the flagship take up to about 3.3 s: its deadline plus one read timeout. That is the ceiling.
- **Deterministic teardown.** Bind port 0 and release everything before exit. A leaked server on trial 7 poisons trials 8 to 100.
- **Clean stderr.** Morph parses stderr for the failure signal. Expected client disconnects must not print anything.
- **No network egress.** Everything is localhost. The demo runs offline.

---

## 3. Design rules every app must follow

| Rule | Why |
|---|---|
| Baseline failure rate below 5 % | Otherwise the engine cannot tell "the condition caused it" from "the app is flaky" |
| Sharp threshold (flips inside a narrow band) | Gives probabilistic bisection ([how-it-works, section 6](./how-it-works.md)) a real edge to find |
| A distinct failure signal: one name plus a one-line detail | Feeds the four-way classification |
| The fix is a one-line change behind `--fixed` | The demo shows the fix passing under the *same* environment |
| Tuning knobs are environment variables read at the top of `main` | Re-tuning must not need a code change |
| A contract test per app | Baseline passes, condition fails with the right signal, `--fixed` passes |

---

## 4. Crate layout

```
crates/morph-corpus/
  src/
    main.rs            morph-demo: dispatch to one app
    common.rs          the contract (Args, Outcome, exit codes) and the MORPH_NET_* hand-off
    http.rs            a tiny HTTP/1.0 server and client, one request per connection
    timeout.rs         Failure A   latency against a fixed client timeout
    pool_retry.rs      Failure B   latency and loss together (the flagship)
    race.rs            Failure C   a race exposed by CPU pressure
    locale_parse.rs    Failure D   a comma-decimal locale corrupts a number
    fd_limit.rs        Failure E   a descriptor leak under a low limit
    tz_dst.rs          Failure F   "24 hours later" across a DST transition
    bin/morph-probe.rs a deterministic stand-in app for the tests of other crates
    lib.rs             finds the built binaries for those tests
  tests/contract.rs    the contract tests, and the end-to-end flagship experiment
profiles/              one EnvironmentProfile per demo condition (flagship.json and five more)
```

The apps depend on `morph-shape` for one thing only: the proxy they put in front of their own server. Morph never links an app. It runs `morph-demo` as a separate process, like any other target.

---

## 5. The six apps

| App | Trigger | Signal | `--fixed` | Classification |
|---|---|---|---|---|
| A `timeout` | latency (a round trip) | `TimeoutException` | waits 1 s | environment-caused |
| B `pool_retry` | latency **and** loss | `DeadlineExceeded` | pool sized to the batch | environment-caused, **interaction** |
| C `race` | CPU quota, or the root-free knob `MORPH_C_YIELD_EVERY` | `RaceDetected` | takes the lock | environment-**exposed** |
| D `locale_parse` | a comma-decimal locale such as `de_DE` | `LocaleParseMismatch` | parses the documented format | environment-caused |
| E `fd_limit` | `process.fd_limit` (`RLIMIT_NOFILE`) | `EMFILE` | reuses the idle connection | environment-caused |
| F `tz_dst` | `TZ` (America/Sao_Paulo) | `ScheduleDrift` | adds one calendar day | environment-caused |

### A. `timeout`: a deadline under latency

A client with a 250 ms timeout calls a local server that answers in 200 ms. On a calm network that passes. Add a 120 ms round trip and the response arrives after 320 ms: `TimeoutException`. Through the proxy it flips at about 42 ms of round-trip latency, since the proxy adds half per direction.

Under loss alone it also fails some of the time, because a 200 ms retransmission stall is far larger than the 50 ms of headroom. That is the correct behaviour of a tight deadline, not a defect. It is why `pool_retry`, not `timeout`, is the fixture that is clean in each single variable.

Knobs: `MORPH_A_RESP_DELAY_S`, `MORPH_A_TIMEOUT`, `MORPH_A_FIXED_TIMEOUT`.

### B. `pool_retry`: the interaction (flagship)

Sixteen requests share a two-slot connection pool. Each has a 0.5 s read timeout and five retries, all inside one 2.8 s deadline. The server answers in 80 ms. The interaction is in how loss costs time on TCP: a stall is `max(200 ms, 3 x RTT)`.

- **Latency alone** (120 ms round trip): each request costs 200 ms. Slower, still fine. PASS.
- **Loss alone** (18 %): a stall is 200 ms, and 80 + 200 fits inside the 500 ms read timeout. PASS.
- **Both:** the stall is 360 ms, and 200 + 360 is past the read timeout. Every loss burns a full read timeout and holds a slot, the retry re-queues, and the queue cascades past the deadline. FAIL.

`--fixed` sizes the pool to the batch, so no request queues behind a stalled one. `profiles/flagship.json` and `morph demo` carry the operating point.

Knobs: `MORPH_B_DEADLINE`, `MORPH_B_N`, `MORPH_B_POOL`, `MORPH_B_REQ_TIMEOUT`, `MORPH_B_RETRIES`, `MORPH_B_SERVER_DELAY`.

### C. `race`: environment-exposed

Eight threads meet at a barrier and run an unlocked check-then-act on a shared cache. Exactly one should populate it.

The original Python fixture relied on the interpreter lock: a thread is only switched out when another has waited a full switch interval (5 ms) or when it blocks, so on a calm CPU each thread finishes the tiny window first. The Rust port keeps that scheduling model with an explicit lock (`Gil` in `race.rs`), so the fixture behaves the same. Do not replace it with plain threads. The baseline would race, and the verdict would become `application_internal`.

- **Calm CPU:** no switch lands in the window. The double-call rate is about 0.
- **A cgroup CPU quota** (Linux, through the helper): the process freezes mid-window, the waiters' switch interval expires, and the holder yields inside the window.
- **`MORPH_C_YIELD_EVERY=N`** (root-free): a sleep inside the window on every Nth iteration hands the lock over, exactly as a preemption would.

macOS and Windows have no cgroups, so the yield knob is the stand-in there. Say so in a demo: it is a stand-in, not a reproduced quota. `profiles/race_yield.json` passes it through the profile's `env_vars`. The correct verdict is *exposed*, not *caused*: the bug is in the app.

Knobs: `MORPH_C_ITERS`, `MORPH_C_THREADS`, `MORPH_C_SPIN`, `MORPH_C_MAX_RATE`, `MORPH_C_YIELD_EVERY`, `MORPH_C_SWITCH_INTERVAL`.

### D. `locale_parse`: silent data corruption

A config value `"1.5"` is documented as period-decimal. The buggy parser trusts the process locale (the C `localeconv`). Under `de_DE` the period is a thousands separator, so it reads **15**, with no error.

The baseline is a neutral locale. The condition is `LC_ALL=de_DE.UTF-8`, exactly what the adapter exports for `locale.locale`. The app sets the locale for real (`setlocale`) and verifies that it took effect. A requested locale that is not installed is an invalid trial (exit 2), never a failure. That guard stops a missing locale from looking like a pass.

Knobs: `MORPH_D_RAW`, `MORPH_D_EXPECTED`, `MORPH_D_LOCALE`, and the flag `--locale NAME`.

### E. `fd_limit`: descriptor exhaustion, no root

The client opens a new keep-alive connection for every request and keeps them all. That is the leak. 48 requests need about 100 descriptors, counting the server's side. `profiles/fd_limit.json` requests `process.fd_limit = 64`. Morph applies it with `setrlimit(RLIMIT_NOFILE)` in the child, and `accept` or `connect` hits `EMFILE`.

Below 16 descriptors the app cannot start at all and exits 2. This is the non-network knob Morph can apply on a laptop with no privileges. It needs a POSIX host: Windows has no descriptor limit to lower.

Knobs: `MORPH_E_REQUESTS`, `MORPH_E_TIMEOUT_S`, `MORPH_E_MIN_FDS`.

### F. `tz_dst`: "same time tomorrow"

A scheduler computes the next nightly run as the last run plus 86 400 s. Under `TZ=America/Sao_Paulo` the anchor night (2018-11-03 23:30) has a DST jump at midnight. The day is 23 hours long, so the next run lands at 00:30 on the 5th instead of 23:30 on the 4th: a whole day skipped. UTC passes.

The fix adds one calendar day of wall-clock time. A `TZ` that names an unknown zone is an invalid trial (exit 2).

Knobs: `MORPH_F_ANCHOR`, `MORPH_F_TZ`, and the flag `--tz ZONE`.

---

## 6. How a condition reaches an app

Nothing here needs root. This is the path `morph run`, `morph experiment` and `morph threshold` use on a laptop.

| Condition | Profile field | What the adapter exports or applies | Which apps |
|---|---|---|---|
| latency, loss | `network.latency_ms` (a round trip), `network.packet_loss_percent` | `MORPH_NET_LATENCY_MS`, `MORPH_NET_PACKET_LOSS_PCT` and `MORPH_SEED`. The app puts Morph's proxy in front of its own server (`common::shaped_port`). | timeout, pool_retry |
| locale | `locale.locale` | `LC_ALL`, `LANG` | locale_parse |
| timezone | `locale.timezone` | `TZ` | tz_dst |
| descriptor limit | `process.fd_limit` | `setrlimit(RLIMIT_NOFILE)` before `exec` | fd_limit |
| CPU quota | `cpu.quota_percent` | cgroup `cpu.max` through the helper on Linux. Elsewhere the `MORPH_CPU_QUOTA_PERCENT` hint only. | race |
| anything | `env_vars` | exported as written | race (`MORPH_C_YIELD_EVERY`) |

With the helper reachable, Linux shapes `lo` with `tc netem` and macOS uses dummynet through `pf`. The `MORPH_NET_*` variables are then absent and the in-app proxy does nothing. Latency is a round trip on both paths: the proxy adds half per direction, and the helper halves the value for its per-direction delay.

Manual equivalents, for checking an app without Morph:

```bash
MORPH_NET_LATENCY_MS=120 morph-demo timeout test
MORPH_NET_LATENCY_MS=120 MORPH_NET_PACKET_LOSS_PCT=18 morph-demo pool_retry test
LC_ALL=de_DE.UTF-8 LANG=de_DE.UTF-8 morph-demo locale_parse test
TZ=America/Sao_Paulo morph-demo tz_dst test
MORPH_C_YIELD_EVERY=2 morph-demo race test
sh -c 'ulimit -n 64; exec morph-demo fd_limit test'

# Linux, root: the native path
sudo tc qdisc add dev lo root netem delay 60ms loss 18%     # 60 ms per direction = a 120 ms round trip
sudo tc qdisc del dev lo root                               # ALWAYS remove between conditions
systemd-run --scope -p CPUQuota=10% morph-demo race test
```

Locales must be generated. Check with `locale -a`. On Debian and Ubuntu: `sudo locale-gen de_DE.UTF-8`. GitHub's `ubuntu-latest` image ships only `C` and `en_US`, and the contract test skips the `de_DE` leg when the locale is missing. Timezones come from the zone database built into the binary, so `tz_dst` needs nothing from the host.

---

## 7. Verification

The contract tests are in `crates/morph-corpus/tests/contract.rs`. They run the real `morph-demo` binary, one at a time, with the developer's own locale, timezone and the `MORPH_*` condition variables removed first.

```bash
cargo test -p morph-corpus                              # the contract tests, a few seconds
cargo test --workspace -- --ignored flagship            # the end-to-end experiment, about 90 seconds
```

| Test | Asserts |
|---|---|
| `bad_arguments_are_a_usage_error` | a bad command line exits 2 |
| `the_json_line_has_the_documented_shape` | the last stdout line of `test` is the JSON object above |
| `timeout_fails_under_latency` | baseline passes, 120 ms fails with `TimeoutException`, `--fixed` passes |
| `pool_retry_fails_only_on_the_combination` | the baseline passes; the pair fails in at least 2 of 3 seeded runs with `DeadlineExceeded`; `--fixed` passes in at least 2 of 3. The single-variable legs are judged by the flagship experiment below. |
| `race_appears_when_threads_are_preempted` | baseline passes, `MORPH_C_YIELD_EVERY=1` fails with `RaceDetected`, `--fixed` passes |
| `locale_parse_misreads_the_decimal_point` | an unknown locale exits 2; `de_DE` fails with `LocaleParseMismatch` and `--fixed` passes; the `de_DE` leg is skipped when the locale is not installed |
| `tz_dst_skips_a_day_across_the_transition` | UTC and Asia/Kolkata pass, America/Sao_Paulo fails with `ScheduleDrift`, `--fixed` passes, an unknown zone exits 2 |
| `fd_limit_passes_with_room_to_spare` | the baseline passes |
| `fd_limit_leaks_descriptors_under_a_low_limit` | a limit of 256 passes, 64 fails with `EMFILE`, `--fixed` passes at 64, a limit too low to start exits 2 (POSIX only) |
| `flagship_experiment_blames_the_combination` (ignored by default) | `morph experiment` on `pool_retry` returns `environment_caused` with strongest condition `full_treatment` |

`pool_retry` is statistical, so its test asserts a majority, not every run. Never assert zero failures over a handful of trials of a stochastic fixture.

The flagship test is the one that counts for the demo. On a successful run the combined condition is decisive after 9 pairs with `E = 102`, the same numbers the Python implementation produced. It has been run on Linux and on Windows during the port, and on macOS by the original port.

Then prove it through the CLI:

```bash
morph run -p profiles/flagship.json -c "morph-demo pool_retry test"        # exit 1
morph run -c "morph-demo pool_retry test"                                   # exit 0
morph demo                                                                  # the sequential 2x2, live
morph threshold -c "morph-demo timeout test" --parameter network.latency_ms --low 0 --high 120
```

If the numbers go mushy: **tune the app, never tune Morph around a flaky app.**

---

## 8. Real bugs worth adding

The synthetic apps are the reliable backbone. `tz_dst` is already the minimal form of a documented real bug (moment-timezone #672, #728, #967; pytz #56). Three more capstones are worth adding **only after** the synthetic pipeline runs end to end. None of them exists in the repository today.

### 8.1 Turkish locale `toLowerCase` (JVM)

A minimal Java reproduction: `"ID".toLowerCase()` gives a dotless `ıd` under `-Duser.language=tr`. It cites Akka #15828, Gradle #1506, ONLYOFFICE DocumentServer #3402 and i18next #157. The knob is `LANG=tr_TR.UTF-8` or the JVM flag. The fix is `toLowerCase(Locale.ROOT)`. It needs a JDK on the runner.

### 8.2 An HTTP client with no default timeout (maps to Failure A)

psf/requests #3070: a request with no timeout against a slow server hangs forever. Wrap it in a watchdog to turn the hang into a measurable FAIL. The fix is an explicit connect and read timeout.

### 8.3 Filesystem case sensitivity

`import Button from './components/button'` where the file is `Button.tsx` passes on macOS and fails on Linux. It needs a JS toolchain and a case-sensitive disk image on macOS. Morph's profiler captures `filesystem.case_sensitive`, but no adapter mounts an image yet.

---

## 9. Pitfalls

- **`tc netem` on `eth0` does nothing to `127.0.0.1`.** Shape `dev lo`. The netem delay is per direction: use half the round trip you mean.
- **Latency is a round trip everywhere.** The profile value, `MORPH_NET_LATENCY_MS` and a threshold Morph reports are all round-trip figures.
- **Loss is delay, not corruption.** An app that "fails" under loss with a parse error is broken. Make it fail through its deadline.
- **Exit 2 is discarded, not counted.** Use it only for a trial the app could not attempt. Using it for a real failure hides evidence. Using exit 1 for a setup error invents evidence.
- **Tests strip the developer's environment.** The contract tests remove `LC_ALL`, `LC_NUMERIC`, `LANG`, `TZ` and the `MORPH_*` condition variables before every run, so a German shell or a Sao Paulo laptop cannot turn a baseline into a treatment.
- **CPU pinning is not quota throttling.** Pinning with `taskset` can *reduce* the race. Use the quota. On macOS and Windows use the yield knob, and say so.
- **Keep the interpreter-lock model in `race`.** Plain threads race at baseline.
- **Leaked servers poison the batch.** Bind port 0 and shut the server down on every path.
- **Threshold search assumes failure grows with the parameter.** `process.fd_limit` is the inverse: low values fail. Morph searches such parameters on the negated axis, so read `--low` and `--high` with that in mind.
- **Do not build the demo around a real bug you have not reproduced yet.** Synthetic apps first, a real capstone second.
