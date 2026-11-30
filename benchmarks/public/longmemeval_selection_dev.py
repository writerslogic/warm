# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.10"
# dependencies = ["tiktoken==0.14.0"]
# ///
"""Label-blind context selection over the frozen top-50 rankings, scored on the dev split only.

Offline, no model calls. Each rule picks reader rounds from the exported 0.7.7 ranking. The score is
the number of dev questions whose annotated evidence is all delivered, how many of the frozen k=10
selection's fully delivered questions the rule loses, and mean round tokens (the history JSON the
official prompt builder emits, plus a fixed 20-token session header). Held-out rows are never read.

  uv run --no-project --script benchmarks/public/longmemeval_selection_dev.py --data longmemeval_s_cleaned.json \
    --out benchmarks/results/longmemeval_selection_dev_v077/selection.json
"""

import argparse
import hashlib
import json
from collections import Counter
from pathlib import Path

import tiktoken

ROOT = Path(__file__).resolve().parents[2]
RANKINGS = ROOT / "benchmarks/results/longmemeval_evidence_trace_v077/lme500.rankings.json"
SPLIT = ROOT / "benchmarks/public/longmemeval_split.json"
DATA_SHA256 = "d6f21ea9d60a0d56f34a05b609c79c88a451d2ae03597821ea3d5a9678c3a442"
RANKINGS_SHA256 = "edba139e7086ec44ebaa393bd948cf6f1c84de10c1b64a9e87964d2e576fbe66"
ENC = tiktoken.get_encoding("o200k_base")
HEADER_TOKENS = 20


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def parse(corpus_id):
    sid, _, num = corpus_id.replace("noans_", "answer_").rpartition("_")
    return sid, int(num)


def evidence(entry):
    return {(sid, i) for sid, session in zip(entry["haystack_session_ids"], entry["haystack_sessions"])
            for i, turn in enumerate(session) if turn.get("has_answer")}


def delivered(ids):
    out = set()
    for corpus_id in ids:
        sid, num = parse(corpus_id)
        out.update({(sid, num - 1), (sid, num)})
    return out


def round_tokens(sessions, corpus_id):
    sid, num = parse(corpus_id)
    turns = [{k: v for k, v in t.items() if k != "has_answer"} for t in sessions[sid][num - 1:num + 1]]
    return len(ENC.encode(json.dumps(turns))) + HEADER_TOKENS


def top(k):
    return lambda ranked, cost: ranked[:k]


def session_cap(cap, k=10):
    def pick(ranked, cost):
        out, seen = [], Counter()
        for c in ranked:
            sid = parse(c)[0]
            if seen[sid] < cap:
                out.append(c)
                seen[sid] += 1
            if len(out) == k:
                break
        return out
    return pick


def budget(tokens):
    def pick(ranked, cost):
        out, used = [], 0
        for c in ranked:
            if out and used + cost(c) > tokens:
                break
            out.append(c)
            used += cost(c)
        return out
    return pick


RULES = {"top10 (frozen)": top(10), "top12": top(12), "top15": top(15), "top20": top(20),
         "session_cap1": session_cap(1), "session_cap2": session_cap(2), "session_cap3": session_cap(3),
         "budget4000": budget(4000), "budget5000": budget(5000), "budget6000": budget(6000),
         "budget8000": budget(8000)}


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--data", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    args = p.parse_args()
    if sha256(args.data) != DATA_SHA256 or sha256(RANKINGS) != RANKINGS_SHA256:
        raise SystemExit("dataset or rankings differ from the pinned files")
    dev = set(json.loads(SPLIT.read_text())["dev"])
    entries = [e for e in json.loads(args.data.read_text()) if e["question_id"] in dev and "_abs" not in e["question_id"]]
    ranked = json.loads(RANKINGS.read_text())
    base = {e["question_id"]: evidence(e) <= delivered(ranked[e["question_id"]][:10]) for e in entries}
    rules = {}
    for name, rule in RULES.items():
        full = gained = lost = tokens = 0
        changed = []
        for e in entries:
            q = e["question_id"]
            sessions = dict(zip(e["haystack_session_ids"], e["haystack_sessions"]))
            ids = rule(ranked[q], lambda c: round_tokens(sessions, c))
            ok = evidence(e) <= delivered(ids)
            full += ok
            gained += ok and not base[q]
            lost += base[q] and not ok
            tokens += sum(round_tokens(sessions, c) for c in ids)
            if ok != base[q]:
                changed.append({"qid": q, "qtype": e["question_type"], "all_evidence": ok})
        rules[name] = {"all_evidence_delivered": full, "gained_vs_frozen": gained, "lost_vs_frozen": lost,
                       "mean_round_tokens": round(tokens / len(entries)), "changed": changed}
    pool = sum(evidence(e) <= delivered(ranked[e["question_id"]]) for e in entries)
    out = {"schema_version": "1",
           "inputs": {"data_sha256": DATA_SHA256, "rankings_sha256": RANKINGS_SHA256, "split": "dev",
                      "questions_with_evidence": len(entries), "all_evidence_in_top50": pool},
           "rules": rules}
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(out, indent=1) + "\n")
    for name, r in rules.items():
        print(f"{name:16s} {r['all_evidence_delivered']:3d} +{r['gained_vs_frozen']} -{r['lost_vs_frozen']} "
              f"{r['mean_round_tokens']}")


if __name__ == "__main__":
    main()
