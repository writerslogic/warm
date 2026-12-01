# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
"""Summary table of WARM over the strongest comparator per host, dataset and recall target.

Reads the `factor-*.json` files (`ann_mechanism.py headline` output) of a directory. Every file came from one VM of one
group: WARM and that group's comparators ran there in the same rounds, so each factor is paired against the WARM row of
its own VM. The best competitor is the comparator with the smallest paired factor (grid). WARM's own median QPS in each
VM of the host x dataset is listed as the cross-VM spread: a factor inside that spread is not a result.

usage: sota_summary.py DIR > summary.md
"""

import json
import sys
from pathlib import Path

TARGETS = ("0.9", "0.95", "0.99")
HOSTS = {"c3d-genoa": "c3d Genoa", "n2-icelake": "n2 Ice Lake"}


def fmt(f):
    lo, hi = f["ci95"]
    return f"{f['factor']:.2f} [{lo:.2f}, {hi:.2f}]"


def host_of(hardware_class):
    return next(label for key, label in HOSTS.items() if key in hardware_class)


def main(directory):
    rows = {}  # (host, dataset, target) -> {"warm": [qps per VM], "comp": {system: (factor dict, interpolated dict, build)}}
    for path in sorted(Path(directory).glob("factor-*.json")):
        r = json.loads(path.read_text())
        host, dataset = host_of(r["hardware"]["class"]), r["dataset"]["name"]
        for target in TARGETS:
            t = r["targets"][target]
            cell = rows.setdefault((host, dataset, target), {"warm": [], "comp": {}, "rounds": set()})
            cell["rounds"].add(r["rounds"])
            if t["warm"]["reached"]:
                cell["warm"].append(t["warm"]["qps_median"])
            for system, entry in t.items():
                if system in ("warm", "warm_interpolated"):
                    continue
                f = entry["warm_over"]
                cell["comp"][system] = (f, entry["warm_over_interpolated"], entry["operating_point"].get("build") if entry["operating_point"]["reached"] else None,
                                        entry["operating_point"].get("qps_median"))
    out = ["| host | dataset | recall | WARM QPS (median over VMs, min-max) | best competitor | WARM / best (grid) | WARM / best (interpolated) |", "|---|---|---|---|---|---|---|"]
    for (host, dataset, target), cell in sorted(rows.items(), key=lambda kv: (kv[0][1], kv[0][0], kv[0][2])):
        reached = {s: v for s, v in cell["comp"].items() if v[0]["reached"]}
        w = sorted(cell["warm"])
        spread = f"{w[len(w) // 2]:,.0f} ({w[0]:,.0f}-{w[-1]:,.0f}, {len(w)} VMs)" if w else "not reached"
        if not reached:
            out.append(f"| {host} | {dataset} | {target} | {spread} | none reaches the target | | |")
            continue
        best = min(reached, key=lambda s: reached[s][0]["factor"])
        f, fi, build, _ = reached[best]
        out.append(f"| {host} | {dataset} | {target} | {spread} | {best} ({build}) | {fmt(f)} | {fmt(fi) if fi['reached'] else 'n/a'} |")
    out += ["", "Per comparator (grid factor WARM / comparator, `not reached` when the comparator's best sweep point stays under the target):", "",
            "| host | dataset | recall | " + " | ".join(sorted({s for c in rows.values() for s in c["comp"]})) + " |"]
    systems = sorted({s for c in rows.values() for s in c["comp"]})
    out.append("|---|---|---|" + "---|" * len(systems))
    for (host, dataset, target), cell in sorted(rows.items(), key=lambda kv: (kv[0][1], kv[0][0], kv[0][2])):
        out.append(f"| {host} | {dataset} | {target} | " + " | ".join((fmt(cell["comp"][s][0]) if cell["comp"][s][0]["reached"] else "not reached") if s in cell["comp"] else "n/a" for s in systems) + " |")
    print("\n".join(out))


if __name__ == "__main__":
    main(sys.argv[1])
