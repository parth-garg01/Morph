"""Record golden fixtures from the Python implementation (tag `python-final`).

The Rust port is tested against these files. Run once, from the repository
root, with the Python package importable:

    PYTHONPATH=. python tools/record_golden.py

Every output lands in fixtures/golden/ and contracts/. Durations and other
clock-dependent fields are stripped from event streams.
"""

from __future__ import annotations

import json
import math
from pathlib import Path

from morph.api.app import create_app
from morph.engine import anytime, comparison
from morph.engine.boundary import locate_boundary
from morph.engine.classifier import classify_failure
from morph.engine.experiment import detect_interaction, interaction_probability, run_experiment
from morph.engine.minimize import ddmin
from morph.engine.sequential import run_sequential_experiment
from morph.engine.threshold import search_threshold
from morph.schema.parameters import PARAMETER_CATALOG
from morph.schema.trials import TrialBatch

ROOT = Path(__file__).resolve().parent.parent
GOLDEN = ROOT / "fixtures" / "golden"
CONTRACTS = ROOT / "contracts"


def clean(obj):
    """JSON-safe: inf/nan become strings, tuples become lists."""
    if isinstance(obj, float):
        if math.isinf(obj):
            return "inf" if obj > 0 else "-inf"
        if math.isnan(obj):
            return "nan"
        return obj
    if isinstance(obj, dict):
        return {k: clean(v) for k, v in obj.items()}
    if isinstance(obj, (list, tuple)):
        return [clean(v) for v in obj]
    return obj


def write(name: str, data) -> None:
    GOLDEN.mkdir(parents=True, exist_ok=True)
    (GOLDEN / name).write_text(json.dumps(clean(data), indent=1, sort_keys=True) + "\n", encoding="utf-8")


def strip_event(ev: dict) -> dict:
    ev = dict(ev)
    ev.pop("duration_ms", None)
    return ev


# --------------------------------------------------------------- statistics


def record_anytime() -> None:
    rows = []
    for prior in ((1.0, 1.0), (2.0, 3.0), (0.5, 0.5)):
        for one_sided in (True, False):
            for m in range(0, 41):
                for k in range(0, m + 1):
                    rows.append({
                        "k": k, "m": m, "one_sided": one_sided, "prior": list(prior),
                        "log_e": anytime.log_e_value(k, m, one_sided=one_sided, prior=prior),
                    })
    write("anytime_log_e.json", rows)


def record_comparison() -> None:
    wilson = []
    for total in range(0, 31):
        for failures in range(0, total + 1):
            for conf in (0.9, 0.95, 0.99):
                wilson.append({"failures": failures, "total": total, "confidence": conf,
                               "interval": list(comparison.wilson_interval(failures, total, conf))})
    write("wilson.json", wilson)

    rows = []
    for bt in (0, 1, 3, 5, 8, 12):
        for tt in (0, 1, 3, 5, 8, 12):
            for bf in range(0, bt + 1):
                for tf in range(0, tt + 1):
                    for alpha in (0.05, 0.01):
                        c = comparison.compare_failure_rates("c", bf, bt, tf, tt, alpha=alpha)
                        rows.append({"bf": bf, "bt": bt, "tf": tf, "tt": tt, "alpha": alpha,
                                     "result": c.model_dump(mode="json")})
    write("compare_failure_rates.json", rows)

    holm_cases = [[], [0.01], [0.01, 0.04], [0.03, 0.01, 0.2, 0.04], [0.5, 0.5, 0.5],
                  [0.001, 0.02, 0.03, 0.04, 0.05], [1.0, 0.0, 0.3]]
    write("holm.json", [{"p": p, "adjusted": comparison.holm_adjust(p)} for p in holm_cases])

    write("min_trials.json", [
        {"alpha": a, "hypotheses": h, "one_sided": s,
         "n": comparison.minimum_trials_for_significance(a, h, one_sided=s)}
        for a in (0.05, 0.01, 0.1) for h in (1, 2, 3, 5) for s in (True, False)
    ])

    cases = []
    for bt, bf, tt, tf, sig in [(10, 0, 10, 9, True), (10, 1, 10, 8, True), (10, 5, 10, 9, True),
                                (5, 1, 5, 5, True), (10, 0, 10, 2, False), (10, 3, 10, 3, True),
                                (20, 4, 20, 18, True), (0, 0, 0, 0, False)]:
        b = TrialBatch(condition_label="baseline", total_runs=bt, failures=bf)
        t = TrialBatch(condition_label="t", total_runs=tt, failures=tf)
        cases.append({"bt": bt, "bf": bf, "tt": tt, "tf": tf, "significant": sig,
                      "verdict": classify_failure(b, t, sig)})
    write("classify.json", cases)


# --------------------------------------------------------------- engine


def scripted(pattern: str):
    """A run_fn returning True for '.' and False for 'x', cycling."""
    state = {"i": 0}

    def run() -> bool:
        ch = pattern[state["i"] % len(pattern)]
        state["i"] += 1
        return ch == "."

    return run


SEQUENTIAL_CASES = {
    "flagship": {"baseline": ".", "candidates": {"latency_only": ".", "loss_only": ".", "full_treatment": "x"}},
    "flaky_baseline": {"baseline": ".x..", "candidates": {"a": "xx.x", "b": "...."}},
    "nothing": {"baseline": ".", "candidates": {"a": ".", "b": "....x"}},
    "internal": {"baseline": "x.x", "candidates": {"a": "xxx."}},
    "single": {"baseline": "..x....", "candidates": {"only": "xx.xx"}},
}


def record_sequential() -> None:
    out = {}
    for name, case in SEQUENTIAL_CASES.items():
        for max_rounds in (3, 12):
            events: list[dict] = []
            res = run_sequential_experiment(
                scripted(case["baseline"]),
                {k: scripted(v) for k, v in case["candidates"].items()},
                max_rounds=max_rounds,
                on_event=lambda e: events.append(strip_event(e.model_dump(mode="json"))),
            )
            out[f"{name}/{max_rounds}"] = {"case": case, "max_rounds": max_rounds,
                                           "result": res.model_dump(mode="json"), "events": events}
    write("sequential.json", out)


def record_batch() -> None:
    out = {}
    for name, case in SEQUENTIAL_CASES.items():
        for n in (3, 5, 10):
            events: list[dict] = []
            res = run_experiment(
                scripted(case["baseline"]),
                {k: scripted(v) for k, v in case["candidates"].items()},
                n,
                on_event=lambda e: events.append(strip_event(e.model_dump(mode="json"))),
            )
            out[f"{name}/{n}"] = {"case": case, "n": n, "result": res.model_dump(mode="json"), "events": events}
    write("batch.json", out)

    inter = []
    for cells in (("....", "....", "....", "xxxx"), ("....", ".x..", "..x.", "xxxx"),
                  (".", "x.", "x.", "xxx."), ("....", "....", "....", "....")):
        r = detect_interaction(*(scripted(c) for c in cells), "A", "B", n=8)
        inter.append({"cells": list(cells), "n": 8,
                      "interaction_confirmed": r["interaction_confirmed"],
                      "interaction_probability": r["interaction_probability"],
                      "excess_failure_rate": r["excess_failure_rate"]})
    probs = []
    for f in ((0, 0, 0, 10), (0, 4, 4, 8), (2, 3, 3, 9), (5, 5, 5, 5), (0, 0, 0, 0)):
        batches = [TrialBatch(condition_label=str(i), total_runs=10, failures=x) for i, x in enumerate(f)]
        probs.append({"failures": list(f), "total": 10, "probability": interaction_probability(*batches)})
    write("interaction.json", {"detect": inter, "probability": probs})


def boundary_oracle(kind: str):
    """Deterministic oracles over x: a sharp step, a noisy step, never, always."""
    state = {"i": 0}

    def run_at(x: float) -> bool:
        state["i"] += 1
        i = state["i"]
        if kind == "step":
            return x < 137.0
        if kind == "noisy":
            # fails above 200 except every 5th probe; passes below except every 7th
            return (x < 200.0) != (i % 5 == 0 if x >= 200.0 else i % 7 == 0)
        if kind == "never":
            return True
        if kind == "always":
            return False
        if kind == "decreasing":  # a limit: failures BELOW 100
            return x >= 100.0
        raise ValueError(kind)

    return run_at


def record_boundary() -> None:
    out = {}
    for kind, low, high, increasing in (("step", 0.0, 500.0, True), ("noisy", 0.0, 500.0, True),
                                         ("never", 0.0, 500.0, True), ("always", 0.0, 500.0, True),
                                         ("decreasing", 8.0, 1024.0, False)):
        for max_trials in (12, 30):
            events: list[dict] = []
            res = locate_boundary("network.latency_ms", boundary_oracle(kind), low, high,
                                  max_trials=max_trials, increasing=increasing,
                                  on_event=lambda e: events.append(strip_event(e.model_dump(mode="json"))))
            out[f"{kind}/{max_trials}"] = {"kind": kind, "low": low, "high": high, "increasing": increasing,
                                           "max_trials": max_trials, "result": res.model_dump(mode="json"),
                                           "events": events}
    write("boundary.json", out)

    bis = {}
    for kind in ("step", "never", "always"):
        events = []
        res = search_threshold("network.latency_ms", boundary_oracle(kind), 0.0, 500.0, trials=3,
                               on_event=lambda e: events.append(strip_event(e.model_dump(mode="json"))))
        bis[kind] = {"result": res.model_dump(mode="json"), "events": events}
    write("bisection.json", bis)


def record_ddmin() -> None:
    cases = []
    universe = ["latency_ms", "packet_loss_percent", "locale", "timezone", "fd_limit", "cpu_quota"]
    for needed in ([["latency_ms", "packet_loss_percent"]], [["fd_limit"]], [["locale", "timezone", "cpu_quota"]],
                   [[]], [["latency_ms"], ["fd_limit"]], [universe]):
        def fails(s, needed=needed):
            return any(set(group) <= s for group in needed) and bool(s) if needed != [[]] else False
        r = ddmin(universe, fails)
        cases.append({"needed": needed, "minimal": sorted(r.minimal), "reproduced": r.reproduced,
                      "oracle_calls": r.oracle_calls,
                      "history": [[sorted(s), f] for s, f in r.history]})
    write("ddmin.json", cases)


# --------------------------------------------------------------- contracts


def record_contracts() -> None:
    CONTRACTS.mkdir(parents=True, exist_ok=True)
    app = create_app()
    (CONTRACTS / "openapi.python.json").write_text(json.dumps(app.openapi(), indent=1, sort_keys=True) + "\n")
    catalog = {k: v.model_dump(mode="json") for k, v in PARAMETER_CATALOG.items()}
    (CONTRACTS / "parameters.json").write_text(json.dumps(catalog, indent=1) + "\n")


if __name__ == "__main__":
    record_anytime()
    record_comparison()
    record_sequential()
    record_batch()
    record_boundary()
    record_ddmin()
    record_contracts()
    print("golden fixtures written to", GOLDEN)
