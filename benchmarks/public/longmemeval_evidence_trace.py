# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.10"
# dependencies = []
# ///
"""Trace where annotated LongMemEval-S evidence is lost: exported ranking, reader context, reader.

Offline: reads the dataset, the frozen run's label-blind rankings and its judged rows; no model calls.

  uv run --no-project python benchmarks/public/longmemeval_evidence_trace.py \
    --data longmemeval_s_cleaned.json --rankings lme500.rankings.json \
    --rows benchmarks/results/longmemeval_500_official_v077.json --out OUT.json

A round is a ranked user turn plus the turn after it, as the reader prompt builds it, so an evidence
turn at 0-based index i is delivered by the ranked 1-based ids i and i + 1.
"""

import argparse
import hashlib
import json
from collections import Counter, defaultdict
from pathlib import Path

DATA_SHA256 = "d6f21ea9d60a0d56f34a05b609c79c88a451d2ae03597821ea3d5a9678c3a442"
RANKINGS_SHA256 = "edba139e7086ec44ebaa393bd948cf6f1c84de10c1b64a9e87964d2e576fbe66"
STAGES = ("pool_missing", "context_missing", "reader_wrong", "correct")


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def parse_id(corpus_id):
    sid, _, num = corpus_id.replace("noans_", "answer_").rpartition("_")
    return sid, int(num)


def evidence_turns(entry):
    return {(sid, i) for sid, session in zip(entry["haystack_session_ids"], entry["haystack_sessions"])
            for i, turn in enumerate(session) if turn.get("has_answer")}


def covered(evidence, ranked):
    delivered = set()
    for corpus_id in ranked:
        sid, num = parse_id(corpus_id)
        delivered.update({(sid, num - 1), (sid, num)})
    return evidence & delivered


def trace(entry, ranked, k, correct):
    ev = evidence_turns(entry)
    pool, ctx = covered(ev, ranked), covered(ev, ranked[:k])
    if len(pool) < len(ev):
        stage = "pool_missing"
    elif len(ctx) < len(ev):
        stage = "context_missing"
    else:
        stage = "correct" if correct else "reader_wrong"
    return {"qid": entry["question_id"], "qtype": entry["question_type"], "n_evidence": len(ev),
            "pool_found": len(pool), "context_found": len(ctx), "context_any": bool(ctx),
            "correct": correct, "stage": stage}


def summarize(rows):
    def block(sel):
        stages = Counter(r["stage"] for r in sel)
        wrong = [r for r in sel if not r["correct"]]
        return {"n": len(sel), "correct": sum(r["correct"] for r in sel),
                "all_evidence_in_pool": sum(r["pool_found"] == r["n_evidence"] for r in sel),
                "all_evidence_in_context": sum(r["context_found"] == r["n_evidence"] for r in sel),
                "any_evidence_in_context": sum(r["context_any"] for r in sel),
                "mean_evidence_fraction_in_context": round(
                    sum(r["context_found"] / r["n_evidence"] for r in sel) / len(sel), 4) if sel else None,
                "stage": {s: stages.get(s, 0) for s in STAGES},
                "wrong_with_all_evidence_in_context": sum(r["context_found"] == r["n_evidence"] for r in wrong),
                "wrong_with_evidence_missing": sum(r["context_found"] < r["n_evidence"] for r in wrong)}

    by_type = defaultdict(list)
    for r in rows:
        by_type[r["qtype"]].append(r)
    return {"all": block(rows), "by_type": {t: block(v) for t, v in sorted(by_type.items())}}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--data", required=True)
    ap.add_argument("--rankings", required=True)
    ap.add_argument("--rows", required=True)
    ap.add_argument("--judge", default="gpt-4o")
    ap.add_argument("--k", type=int, default=10)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    for path, want in ((args.data, DATA_SHA256), (args.rankings, RANKINGS_SHA256)):
        if sha256(path) != want:
            raise SystemExit(f"{path}: sha256 does not match the frozen run")

    entries = {e["question_id"]: e for e in json.loads(Path(args.data).read_text())}
    ranked = json.loads(Path(args.rankings).read_text())
    judged = {r["qid"]: r for r in json.loads(Path(args.rows).read_text())["rows"]}
    if set(ranked) != set(entries) or set(judged) != set(entries):
        raise SystemExit("rankings, rows and dataset cover different questions")

    per = []
    for qid, e in entries.items():
        if "_abs" in qid:
            continue
        if not evidence_turns(e):
            raise SystemExit(f"{qid}: no annotated evidence turn")
        r = trace(e, ranked[qid], args.k, judged[qid]["judges"][args.judge]["correct"])
        r["split"] = judged[qid]["split"]
        per.append(r)

    out = {"schema_version": "1",
           "inputs": {"data_sha256": DATA_SHA256, "rankings_sha256": RANKINGS_SHA256,
                      "rows": args.rows, "rows_sha256": sha256(args.rows), "judge": args.judge,
                      "reader_k": args.k, "pool_depth": max(len(v) for v in ranked.values())},
           "definitions": {
               "pool": "the exported label-blind ranking (top 50 turns), not the fusion stage's internal candidate set",
               "context": "the top reader_k rounds the reader received",
               "stage": "first loss: pool_missing (some evidence turn absent from the pool), context_missing "
                        "(all in pool, some absent from context), reader_wrong (all in context, judged wrong)",
               "excluded": "30 abstention questions (_abs), which have no evidence to deliver"},
           "splits": {s: summarize([r for r in per if r["split"] == s]) for s in ("dev", "heldout")},
           "rows": per}
    Path(args.out).write_text(json.dumps(out, indent=1) + "\n")
    h = out["splits"]["heldout"]["all"]
    print(json.dumps(h))


if __name__ == "__main__":
    main()
