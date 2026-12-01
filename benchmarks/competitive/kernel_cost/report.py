#!/usr/bin/env python3
"""Renders result.json (from run.py) as markdown tables and paired per-round ratios. usage: report.py result.json"""
import json
import statistics as st
import sys

with open(sys.argv[1]) as fh:
    d = json.load(fh)
rows = {(r["config"], r["regime"]): r for r in d["rows"]}
raw = d["raw"]
REG = ["hot1", "hot2", "cold"]
print("| config | regime | ns p10 | ns median | cycles p10 | cycles median | GHz median | instr/est | lines/est | payload B/est | clean obs |")
print("|---|---|---|---|---|---|---|---|---|---|---|")
for (c, g), r in rows.items():
    print(
        f"| {c} | {g} | {r['ns_p10']:.2f} | {r['ns_median']:.2f} | {r['cycles_p10']:.1f} | {r['cycles_median']:.1f} | "
        f"{r['ghz_median']:.2f} | {r['instructions_per_est']:.0f} | {r['lines_per_est']:.2f} | {r['payload_bytes_per_est']:.0f}"
        f"{'+' + str(int(r['shared_bytes'])) + ' shared' if r['shared_bytes'] else ''} | {r['observations_uncontended']}/{r['observations']} |"
    )


def per_round(cfg, regime, key="p10"):
    out = []
    for o in raw[f"{cfg}|{regime}"]:
        ns = sorted(t[0] for t in o["trials_ns_ghz0_ghz1"])
        cy = sorted(t[0] * (t[1] + t[2]) / 2 for t in o["trials_ns_ghz0_ghz1"])
        out.append((ns[len(ns) // 10], cy[len(cy) // 10]))
    return out


print("\nPaired per-round ratios of the p10 trial (numerator / denominator), median and range over rounds: ns | cycles")
pairs = [
    ("hnswlib.single.own", "warm.est.own"),
    ("hnswlib.single.own", "warm.dot.own"),
    ("faiss.single.none", "warm.est.own"),
    ("faiss.batch4.none", "warm.est.own"),
    ("faiss.single.none", "hnswlib.single.own"),
    ("warm.est.own.avx2", "warm.est.own"),
    ("warm.est.own.scalar", "warm.est.own"),
    ("faiss.single.all", "warm.est.own"),
    ("hnswlib.single.all", "warm.est.own"),
    ("faiss.batch4.all", "warm.est.own"),
]
for num, den in pairs:
    for g in REG:
        a, b = per_round(num, g), per_round(den, g)
        rn = [x[0] / y[0] for x, y in zip(a, b)]
        rc = [x[1] / y[1] for x, y in zip(a, b)]
        print(
            f"{num} / {den} [{g}]: ns {st.median(rn):.2f} ({min(rn):.2f}-{max(rn):.2f}) | cycles {st.median(rc):.2f} ({min(rc):.2f}-{max(rc):.2f})"
        )
