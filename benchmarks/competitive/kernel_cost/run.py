#!/usr/bin/env python3
"""Runs the kernel-cost microbenchmarks in rotating rounds and writes one result JSON.

usage: run.py <work-dir> <out.json> [--rounds N] [--cpu C]
<work-dir> holds sift_train.f32, sift_test.f32 (float32 little-endian rows of the SIFT-1M train and test
sets), icount, kcost (hnswlib + FAISS) and target/release/kcost-warm. Every observation is a fresh process of 200 trials of about 3 ms (short, so the low quantiles are uncontended windows on a shared host)
pinned with taskset; the order of the configurations rotates every round. There is no PMU on the host (Hyper-V
guest): ns is wall clock, cycles = ns x the core clock calibrated before and after each trial with a chain of
dependent register adds, instructions are single-stepped (ptrace) retired-instruction counts between two
markers, differenced between two batch counts so the harness setup cancels.
"""
import json
import os
import statistics as st
import subprocess
import sys
import time
from pathlib import Path

W = Path(sys.argv[1]).resolve()
OUT = sys.argv[2]
ROUNDS = int(sys.argv[sys.argv.index("--rounds") + 1]) if "--rounds" in sys.argv else 5
CPU = sys.argv[sys.argv.index("--cpu") + 1] if "--cpu" in sys.argv else "4"
DATA = [str(W / "sift_train.f32"), str(W / "sift_test.f32")]
WARM = str(W / "target/release/kcost-warm")
KC = str(W / "kcost")

# name -> (argv builder given regime, env)
CONFIGS = {}


def add(name, system, kernel, pf, env=None):
    CONFIGS[name] = (system, kernel, pf, env or {})


add("warm.est.own", "warm", "est", "own")
add("warm.est.none", "warm", "est", "none")
add("warm.dot.own", "warm", "dot", "own")
add("warm.est4.own", "warm", "est4", "own")
add("warm.est.own.avx2", "warm", "est", "own", {"WARM_QGRAPH_KERNEL": "avx2"})
add("warm.est.own.scalar", "warm", "est", "own", {"WARM_QGRAPH_KERNEL": "scalar"})
add("hnswlib.single.own", "hnswlib", "single", "own")
add("hnswlib.single.none", "hnswlib", "single", "none")
add("hnswlib.single.all", "hnswlib", "single", "all")
add("faiss.single.none", "faiss", "single", "none")
add("faiss.single.all", "faiss", "single", "all")
add("faiss.batch4.none", "faiss", "batch4", "none")
add("faiss.batch4.all", "faiss", "batch4", "all")
REGIMES = ["hot1", "hot2", "cold"]


def argv(cfg, regime, extra=()):
    system, kernel, pf, env = CONFIGS[cfg]
    if system == "warm":
        a = [WARM, *DATA, regime, kernel, pf]
    else:
        a = [KC, system, *DATA, regime, kernel, pf]
    return a + list(extra), env


def busy_cores(window=1.0):
    """Cores' worth of non-idle time over `window` seconds, from /proc/stat (all CPUs, this host's other tenants included)."""
    def snap():
        with open("/proc/stat") as fh:
            f = fh.readline().split()[1:]
        v = list(map(int, f))
        return sum(v) - v[3] - v[4], sum(v)  # busy = total - idle - iowait
    b0, t0 = snap()
    time.sleep(window)
    b1, t1 = snap()
    return (b1 - b0) / max(t1 - t0, 1) * os.cpu_count()


QUIET = 1.5  # cores of foreign load tolerated around one observation (the observation itself is one core)
MAX_WAIT = 0  # the host is shared with other sessions' jobs: observations are annotated, not delayed; the low-quantile trials are the estimator


def run(cfg, regime, wrap=(), extra=(), gated=False):
    a, env = argv(cfg, regime, extra)
    e = dict(os.environ, **env)
    waited = time.time()
    while True:
        if gated:
            while busy_cores() > QUIET and time.time() - waited < MAX_WAIT:
                time.sleep(3)
        r = subprocess.run([*wrap, *a], capture_output=True, text=True, env=e, timeout=900)
        if r.returncode:
            raise RuntimeError(f"{cfg} {regime}: {r.stderr[-400:]}")
        if not gated:
            return r.stdout
        after = busy_cores(0.5)
        d = json.loads(r.stdout)
        d["foreign_busy_cores_after"] = after
        if after <= QUIET + 1.0 or time.time() - waited >= MAX_WAIT:
            d["contended"] = after > QUIET + 1.0
            return json.dumps(d)


def main():
    names = list(CONFIGS)
    obs = {(c, r): [] for c in names for r in REGIMES}
    t0 = time.time()
    for rnd in range(ROUNDS):
        order = names[rnd % len(names):] + names[: rnd % len(names)]
        for regime in REGIMES:
            for cfg in order:
                out = run(cfg, regime, wrap=["taskset", "-c", CPU], gated=True)
                d = json.loads(out)
                obs[(cfg, regime)].append(d)
        print(f"round {rnd} done {time.time() - t0:.0f}s", file=sys.stderr, flush=True)

    # instruction counts (static data size irrelevant: hot1)
    icount = {}
    for cfg in names:
        n = {}
        for batches in (10, 40):
            out = run(cfg, "hot1", wrap=[str(W / "icount")], extra=["--icount", str(batches)])
            n[batches] = int(out.strip())
        icount[cfg] = (n[40] - n[10]) / (30 * 32)

    rows = []
    for (cfg, regime), runs in obs.items():
        trial_ns, trial_cyc, ghz_all = [], [], []
        per_round_ns = []
        for d in runs:
            ts = d["trials_ns_ghz0_ghz1"]
            ns = [t[0] for t in ts]
            cyc = [t[0] * (t[1] + t[2]) / 2 for t in ts]
            trial_ns += ns
            trial_cyc += cyc
            ghz_all += [(t[1] + t[2]) / 2 for t in ts]
            per_round_ns.append(st.median(ns))
        d0 = runs[0]
        clean = sum(1 for d in runs if not d.get("contended"))
        rows.append(
            {
                "config": cfg,
                "regime": regime,
                "rows": d0["rows"],
                "ns_median": st.median(trial_ns),
                "ns_p10": st.quantiles(trial_ns, n=10)[0],
                "ns_p25": st.quantiles(trial_ns, n=4)[0],
                "ns_min": min(trial_ns),
                "cycles_median": st.median(trial_cyc),
                "cycles_p10": st.quantiles(trial_cyc, n=10)[0],
                "cycles_p25": st.quantiles(trial_cyc, n=4)[0],
                "ghz_median": st.median(ghz_all),
                "ghz_p10": st.quantiles(ghz_all, n=10)[0],
                "ghz_p90": st.quantiles(ghz_all, n=10)[8],
                "instructions_per_est": icount[cfg],
                "lines_per_est": d0["lines_per_est"],
                "payload_bytes_per_est": d0["payload_bytes_per_est"],
                "shared_bytes": d0.get("shared_bytes", 0),
                "per_round_ns_median": per_round_ns,
                "n_trials": len(trial_ns),
                "observations": len(runs),
                "observations_uncontended": clean,
            }
        )
    with open(OUT, "w") as fh:
        json.dump(
            {"rounds": rounds_meta(), "rows": rows, "raw": {f"{c}|{r}": v for (c, r), v in obs.items()}},
            fh,
            indent=1,
        )


def rounds_meta():
    return {"rounds": ROUNDS, "cpu": CPU, "regimes": REGIMES, "configs": list(CONFIGS)}


main()
