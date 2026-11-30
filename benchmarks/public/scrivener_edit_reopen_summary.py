# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.10"
# dependencies = []
# ///
"""Summarize scrivener-mcp passage edit-and-reopen reports (scripts/benchmark-passage-scale.ts).

Per passage count and phase, over the samples: median and range of the search call's elapsed time
(the first search after an edit or a reopen, which refreshes the index before answering), raw
document reads, changed documents, verified citations, and the footprint after the phase (WARM store
used and allocated bytes, SQLite catalog bytes, whole project directory). The benchmark checks every
returned quote, context and revision against the current saved text and asserts that the replaced
marker returns no hit, so a run with no correctness failure returned no stale quote.

  uv run --no-project --script benchmarks/public/scrivener_edit_reopen_summary.py REPORT.json... --out OUT.json
"""

import argparse
import hashlib
import json
import statistics
from pathlib import Path

PHASES = ("cold", "warm", "same-size-edit", "reopen")
BUDGET_METRICS = {"elapsedMs", "eventLoopLagMs", "rssGrowthBytes", "processTreeRssPeakBytes"}


def spread(values):
    return {"median": round(statistics.median(values), 2), "min": round(min(values), 2),
            "max": round(max(values), 2)}


def summarize(path):
    report = json.loads(Path(path).read_text())
    rows = report["measurements"]
    passages = next(r["index"]["passages"] for r in rows if r.get("phase") == "cold")
    correctness = [f for f in report["failures"] if f.get("metric") not in BUDGET_METRICS]
    out = {"file": Path(path).name, "sha256": hashlib.sha256(Path(path).read_bytes()).hexdigest(),
           "status": report["status"], "revision": report["revision"], "passages": passages,
           "samples": len({r["sample"] for r in rows}), "correctness_failures": correctness,
           "budget_failures": sorted({(f["phase"], f["metric"]) for f in report["failures"]
                                      if f.get("metric") in BUDGET_METRICS}),
           "budgets": report["budgets"], "phases": {}}
    for phase in PHASES:
        sel = [r for r in rows if r.get("phase") == phase]
        storage = [r["engine"]["storage"] for r in sel]
        out["phases"][phase] = {
            "n": len(sel), "search_ms": spread([r["elapsedMs"] for r in sel]),
            "event_loop_lag_ms": spread([r["eventLoopLagMs"] for r in sel]),
            "raw_reads": spread([r["rawReads"] for r in sel]),
            "changed_documents": sorted({r["index"]["changedDocuments"] for r in sel}),
            "citations_verified": sum(r["citationsVerified"] for r in sel),
            "warm_store_used_bytes": spread([s["usedBytes"] for s in storage]),
            "warm_store_capacity_bytes": spread([s["capacityBytes"] for s in storage]),
            "catalog_bytes": spread([r["catalog"]["bytes"] for r in sel]),
            "project_dir_allocated_bytes": spread([r["disk"]["allocatedBytes"] for r in sel])}
    out["engine"] = next(r["engine"]["engine"] for r in rows if r.get("phase") == "reopen")
    return out


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("reports", nargs="+", type=Path)
    p.add_argument("--out", type=Path, required=True)
    args = p.parse_args()
    out = {"schema_version": "1", "cohorts": [summarize(r) for r in args.reports]}
    args.out.write_text(json.dumps(out, indent=1) + "\n")
    for c in out["cohorts"]:
        ph = c["phases"]
        print(c["passages"], c["status"], len(c["correctness_failures"]),
              *(f"{k}={ph[k]['search_ms']['median']}" for k in PHASES))


if __name__ == "__main__":
    main()
