# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy==2.3.5", "pyarrow==23.0.1", "tiktoken==0.14.0", "zstandard==0.25.0"]
# ///
"""A separate prospective test of skipping dense retrieval for two explicit source titles."""

import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import re
from time import perf_counter_ns

import numpy as np
import tiktoken

from components import page_rank
from corpus import Case, Passage, Vectors, cases, digest, embed, read_rows, source_key
from evidence import Router, SourceFrames, paragraph_rank, paragraphs, terms
from retrieve import paired, percentile, sha

CUE = re.compile(r"\b(and|or|both|than|versus)\b")


def explicit_pair(question, titles):
    query = " " + source_key(question) + " "
    if not CUE.search(query):
        return ()
    aliases = [source_key(t) for t in titles]
    frequencies = Counter(aliases)
    matches = []
    for i, alias in enumerate(aliases):
        label = " " + alias + " "
        if not (" " in alias and frequencies[alias] == 1 and query.count(label) == 1):
            continue
        start = query.index(label) + 1
        matches.append((start, start + len(alias), i))
    longest = []
    for lo, hi, i in sorted(matches, key=lambda m: (m[0] - m[1], m[0])):
        if all(hi <= a or lo >= b for a, b, _ in longest):
            longest.append((lo, hi, i))
    if len(longest) != 2:
        return ()
    return tuple(i for _, _, i in sorted(longest))


def cohorts(hotpot, wiki):
    occupied = {source_key(p.title) for split in ("dev", "hotpot", "wiki")
                for case in cases(hotpot, wiki, split) for p in case.passages}
    batches = {}
    for name, dataset in (("hotpot", hotpot), ("wiki", wiki)):
        rows, id_col = read_rows(dataset)
        history = occupied.copy()
        baseline_eligible = 0
        query_count = 0
        chosen = []
        for row in sorted(rows, key=lambda r: digest(f"warm-direct-route-v1:{name}:" + r[id_col])):
            context = row["context"]
            aliases = {source_key(t) for t in context["title"]}
            if len(aliases) != len(context["title"]) or not history.isdisjoint(aliases):
                continue
            query_count += 1
            anchored = explicit_pair(row["question"], context["title"])
            baseline_eligible += bool(anchored)
            if not anchored or len(chosen) == 80 or not occupied.isdisjoint(aliases):
                continue
            occupied.update(aliases)
            passages = tuple(Passage(t, tuple(s.strip() for s in units))
                             for t, units in zip(context["title"], context["sentences"], strict=True))
            indices = {title: i for i, title in enumerate(context["title"])}
            labels = row["supporting_facts"]
            gold = frozenset((indices[t], i) for t, i in zip(labels["title"], labels["sent_id"], strict=True))
            if not gold or any(i < 0 or i >= len(passages[d].sentences) for d, i in gold):
                raise ValueError("invalid support address")
            chosen.append(Case(row[id_col], row["question"], row["type"], passages, gold, row["answer"]))
        if not chosen:
            raise ValueError(f"no independent routed cases in {name}")
        batches[name] = (chosen, query_count, baseline_eligible)
    return batches


def evaluate(rows, vectors, budget=256, contexts=None):
    enc = tiktoken.get_encoding("o200k_base")
    outcomes, timings = defaultdict(list), defaultdict(list)
    route_elapsed, dense_elapsed = [], []
    full_sources_fit = 0
    direct_candidates = 0
    source_bytes = Counter()
    for case in rows:
        q = sorted(terms(case.question))
        start = perf_counter_ns()
        focused = explicit_pair(case.question, [p.title for p in case.passages])
        assert len(focused) == 2
        relevant = tuple(case.passages[i] for i in focused)
        narrow = SourceFrames(relevant, enc)
        if sum(narrow.paragraph_cost) <= budget:
            result = paragraphs(narrow, (0, 1), budget, enc)
            full_sources_fit += 1
        else:
            result = Router(relevant, narrow).select(q, (0, 1), budget, enc)
        route_elapsed.append((perf_counter_ns() - start) / 1e6)
        outcomes["direct"].append(case.gold <= {(focused[i], s) for i, s in result.evidence})
        direct_candidates += {i for i, _ in case.gold} <= set(focused)
        source_bytes["direct_original_bytes_built"] += sum(narrow.lengths)
        source_bytes["direct_source_bytes_decoded"] += result.decoded_bytes
        start = perf_counter_ns()
        document_vectors = np.stack([vectors.get(False, p.body) for p in case.passages])
        query_vector = vectors.get(True, case.question)
        order = paragraph_rank(case.passages, q, document_vectors, query_vector)["ranked"]
        wide = SourceFrames(case.passages, enc)
        ranked = paragraphs(wide, order, budget, enc)
        dense_elapsed.append((perf_counter_ns() - start) / 1e6)
        outcomes["ranked"].append(case.gold <= ranked.evidence)
        source_bytes["ranked_original_bytes_built"] += sum(wide.lengths)
        source_bytes["ranked_source_bytes_decoded"] += ranked.decoded_bytes
        source_bytes["ranked_dense_bytes_read"] += document_vectors.nbytes + query_vector.nbytes
        router = Router(case.passages, wide)
        controls = {
            "ranked": ranked,
            "ppr_passages": paragraphs(wide, page_rank(order, router), budget, enc),
            "flat": router.select(q, order, budget, enc, "flat"),
            "adaptive": router.select(q, order, budget, enc),
            "pair_paragraphs": paragraphs(wide, focused, budget, enc),
        }
        for method, delivery in controls.items():
            if method != "ranked":
                outcomes[method].append(case.gold <= delivery.evidence)
        start = perf_counter_ns()
        _ = explicit_pair(case.question, wide.headers)
        if sum(narrow.paragraph_cost) <= budget:
            warmed = paragraphs(wide, focused, budget, enc)
            assert warmed.text == result.text
        else:
            warmed = Router(relevant, narrow).select(q, (0, 1), budget, enc)
            assert warmed.text == result.text
        timings["prebuilt_frames_direct_ms"].append((perf_counter_ns() - start) / 1e6)
        timings["prebuilt_frames_ranked_source_ms"].append((ranked.source_ns + ranked.selector_ns) / 1e6)
        if contexts is not None:
            oracle = router.deliver([(router.index(a),) for a in sorted(case.gold)], enc, 16384, 0)
            arms = {**controls, "direct": result, "oracle": oracle}
            contexts.write(json.dumps({
                "id": case.id, "question": case.question, "answer": case.answer, "category": case.category,
                "contexts": {key: v.text for key, v in arms.items()},
                "context_tokens": {key: v.tokens for key, v in arms.items()},
                "complete": {key: (True if key == "oracle" else outcomes[key][-1]) for key in arms},
            }, ensure_ascii=False) + "\n")
    return {
        "cases": len(rows), "complete": {name: sum(outcome) for name, outcome in outcomes.items()},
        "all_evidence_in_title_pair": direct_candidates, "full_source_pair_fit": full_sources_fit,
        "paired": {name: paired(outcomes["direct"], outcome) for name, outcome in outcomes.items() if name != "direct"},
        "direct_query_ms": percentile(route_elapsed),
        "ranked_query_ms_without_embedding_inference": percentile(dense_elapsed),
        "cached_stage_ms": {name: percentile(values) for name, values in timings.items()},
        "bytes": source_bytes, "case_ids": [case.id for case in rows],
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("mode", choices=("embed", "score"))
    p.add_argument("--hotpot", type=Path, required=True)
    p.add_argument("--wiki", type=Path, required=True)
    p.add_argument("--cache", type=Path, required=True)
    p.add_argument("--warm-embed", type=Path)
    p.add_argument("--pack", type=Path)
    p.add_argument("--out", type=Path)
    args = p.parse_args()
    result = {}
    for name, (rows, total, qualified) in cohorts(args.hotpot, args.wiki).items():
        directory = args.cache / f"direct-{name}"
        if args.mode == "embed":
            embed(rows, directory, args.warm_embed, args.pack, 4)
        else:
            with (directory / "read-contexts.jsonl").open("w") as stream:
                report = evaluate(rows, Vectors(directory), contexts=stream)
            report["reader_cache_bytes"] = (directory / "read-contexts.jsonl").stat().st_size
            report.update(pool_queries=total, pool_eligible=qualified)
            result[name] = report
    if args.mode == "score":
        result["inputs"] = {"hotpot": sha(args.hotpot), "wiki": sha(args.wiki)}
        args.out.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
