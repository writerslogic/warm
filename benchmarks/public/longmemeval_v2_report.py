# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.10"
# dependencies = []
# ///
"""Accuracy, memory.query latency and LAFS gain for LongMemEval-V2 small-tier runs.

Reads the upstream harness's per_question.jsonl for each operating point's web and enterprise run
and scores LAFS with the upstream leaderboard/compute_lafs.py. Accuracy is the mean score over all
questions of both domains (the leaderboard's overall_full_set x 100), with a seeded percentile
bootstrap 95% interval over questions; latency is the harness-recorded
memory_query_duration_seconds, mean over the same questions.

  uv run --no-project --script benchmarks/public/longmemeval_v2_report.py --upstream UPSTREAM \
    --point op2=RUNS/op2_web,RUNS/op2_enterprise --point op1b=... --out summary.json
"""

import argparse
import hashlib
import importlib.util
import json
import random
import statistics
from pathlib import Path

QUESTIONS = {"web": 240, "enterprise": 211}


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def load_lafs(upstream: Path):
    path = upstream / "leaderboard/compute_lafs.py"
    spec = importlib.util.spec_from_file_location("compute_lafs", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module, sha256(path)


def read_point(dirs):
    rows, files = [], {}
    for domain, d in zip(QUESTIONS, dirs):
        path = Path(d) / "per_question.jsonl"
        sel = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
        ids = {r["question_id"] for r in sel}
        if len(sel) != QUESTIONS[domain] or len(ids) != len(sel):
            raise SystemExit(f"{path}: {len(sel)} rows, {len(ids)} ids, expected {QUESTIONS[domain]}")
        if any(r.get("memory_query_duration_seconds") is None or r.get("score") is None for r in sel):
            raise SystemExit(f"{path}: a row has no score or no memory.query duration")
        files[domain] = {"path": str(path), "sha256": sha256(path)}
        rows += [{**r, "domain": domain} for r in sel]
    return rows, files


def bootstrap_ci(scores, draws=10000, seed=20261129):
    rng, n = random.Random(seed), len(scores)
    means = sorted(sum(rng.choices(scores, k=n)) / n for _ in range(draws))
    return [round(100 * means[int(0.025 * draws)], 1), round(100 * means[int(0.975 * draws) - 1], 1)]


def summarize(rows):
    secs = [r["memory_query_duration_seconds"] for r in rows]
    qs = statistics.quantiles(secs, n=20)
    scores = [float(r["score"]) for r in rows]
    return {"n": len(rows), "accuracy": round(100 * sum(scores) / len(rows), 2),
            "accuracy_ci95_bootstrap": bootstrap_ci(scores),
            "memory_query_seconds": {"mean": round(statistics.fmean(secs), 2),
                                     "median": round(statistics.median(secs), 2),
                                     "p95": round(qs[18], 2), "max": round(max(secs), 2)}}


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--upstream", type=Path, required=True, help="clone of xiaowu0162/longmemeval-v2")
    p.add_argument("--point", action="append", required=True, help="NAME=WEB_DIR,ENTERPRISE_DIR")
    p.add_argument("--name-prefix", default="WARM G1 ")
    p.add_argument("--out", type=Path, required=True)
    args = p.parse_args()
    lafs, lafs_sha = load_lafs(args.upstream)
    points, out_points = [], {}
    for spec in args.point:
        name, _, dirs = spec.partition("=")
        rows, files = read_point(dirs.split(","))
        s = {"all": summarize(rows), **{d: summarize([r for r in rows if r["domain"] == d]) for d in QUESTIONS}}
        mean = statistics.fmean(r["memory_query_duration_seconds"] for r in rows)
        acc = 100 * sum(float(r["score"]) for r in rows) / len(rows)
        alone = lafs.lafs_gain_for_submission(lafs.fixed_frontier_points["small"],
                                              [lafs.Point(args.name_prefix + name, acc, mean)])
        out_points[name] = {**s, "lafs_gain_alone": round(alone, 3), "files": files}
        points.append(lafs.Point(args.name_prefix + name, acc, mean))
    summary = lafs.lafs_summary_for_submission("small", points)
    out = {"schema_version": "1", "tier": "small",
           "compute_lafs_sha256": lafs_sha,
           "reference_best": {"name": "AgentRunbook-C", "accuracy": 74.9, "latency_seconds": 108.3},
           "points": out_points, "lafs_all_points": summary}
    args.out.write_text(json.dumps(out, indent=1) + "\n")
    for name, r in out_points.items():
        print(name, r["all"]["accuracy"], r["all"]["memory_query_seconds"]["mean"], r["lafs_gain_alone"])
    print("lafs_gain", round(summary["lafs_gain"], 3))


if __name__ == "__main__":
    main()
