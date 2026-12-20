# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy==2.3.5", "pyarrow==23.0.1", "tiktoken==0.14.0", "zstandard==0.25.0"]
# ///
"""Measure complete annotated evidence at fixed reader-context budgets."""

import argparse
from collections import Counter, defaultdict
from hashlib import file_digest
import json
import math
from pathlib import Path
import resource
from time import perf_counter_ns

import numpy as np
import tiktoken

from components import card_hops, entity_scope, page_rank, repair_coverage
from corpus import Vectors, cases, embed
from evidence import QUALIFIER, Router, SourceFrames, paragraph_rank, paragraphs, terms

BUDGETS = (128, 256, 512)
PRIMARY = 256
RULES = (
    "ranked", "dense", "lexical", "ranked6", "flat", "qualifier", "ppr_passages",
    "entity_filter", "card_hops", "repair_coverage", "no_bridges", "no_closure",
    "always_closure", "uniform_diversity", "adaptive",
)
READER_RULES = ("ranked", "dense", "flat", "ppr_passages", "card_hops", "adaptive", "oracle")


def percentile(values):
    return {"p50": float(np.percentile(values, 50)), "p95": float(np.percentile(values, 95))}


def paired(values, incumbent):
    a = np.asarray(values, dtype=np.int8)
    b = np.asarray(incumbent, dtype=np.int8)
    delta = a - b
    gained = int(np.sum(delta > 0))
    lost = int(np.sum(delta < 0))
    changed = gained + lost
    rng = np.random.default_rng(8917)
    boots = delta[rng.integers(0, len(delta), size=(5000, len(delta)))].mean(axis=1)
    return {
        "gained": gained,
        "lost": lost,
        "delta_pp": 100 * float(delta.mean()),
        "bootstrap_95_pp": [float(v) for v in 100 * np.percentile(boots, [2.5, 97.5])],
        "exact_p": min(1.0, 2 * sum(math.comb(changed, i) for i in range(min(gained, lost) + 1)) /
                       (2 ** changed)),
    }


def oracle_stage(case, delivered, candidate_docs, full_cost, sentence_cost, budget):
    if case.gold <= delivered:
        return "delivered"
    if not {doc for doc, _ in case.gold} <= candidate_docs:
        return "missing_candidate"
    if sentence_cost > budget:
        return "sentence_oracle_over_budget"
    if full_cost > budget:
        return "paragraph_only_over_budget"
    return "selection"


def evaluate(rows, vectors, encoded_context=None):
    enc = tiktoken.get_encoding("o200k_base")
    cost = defaultdict(list)
    timing = defaultdict(list)
    diagnostics = defaultdict(Counter)
    results = defaultdict(list)
    for case in rows:
        start = perf_counter_ns()
        source = SourceFrames(case.passages, enc)
        timing["source_build_ms"].append((perf_counter_ns() - start) / 1e6)
        start = perf_counter_ns()
        router = Router(case.passages, source)
        timing["router_build_ms"].append((perf_counter_ns() - start) / 1e6)
        for component, size in {**source.cost_bytes(), **router.cost_bytes()}.items():
            cost[component].append(size)
        cost["exact_source_uncompressed"].append(sum(source.lengths))
        cost["dense_passage_vectors"].append(sum(vectors.get(False, p.body).nbytes for p in case.passages))
        q = sorted(terms(case.question))
        start = perf_counter_ns()
        orders = paragraph_rank(case.passages, q, np.stack([vectors.get(False, p.body) for p in case.passages]),
                                vectors.get(True, case.question))
        timing["paragraph_search_ms"].append((perf_counter_ns() - start) / 1e6)
        start = perf_counter_ns()
        ppr = page_rank(orders["ranked"], router)
        timing["ppr_extra_ms"].append((perf_counter_ns() - start) / 1e6)
        order = orders["ranked"]
        gold_docs = {doc for doc, _ in case.gold}
        qualifies = {(d, i) for d, i in case.gold if QUALIFIER.search(case.passages[d].sentences[i])}
        indices = sorted(router.index(a) for a in case.gold)
        oracle = router.deliver([(i,) for i in indices], enc, 16384, 0)
        full_cost = sum(source.paragraph_cost[i] for i in gold_docs)
        diagnostics["candidate_pool"]["complete_top3"] += gold_docs <= set(order[:3])
        diagnostics["candidate_pool"]["complete_top6"] += gold_docs <= set(order[:6])
        diagnostics["candidate_pool"]["complete_top10"] += gold_docs <= set(order[:10])
        if encoded_context is not None:
            contexts = {"oracle": oracle.text}
            complete = {"oracle": True}
            context_tokens = {"oracle": oracle.tokens}
        for budget in BUDGETS:
            for rule in RULES:
                if rule in orders:
                    delivery = paragraphs(source, orders[rule], budget, enc)
                elif rule == "ranked6":
                    delivery = paragraphs(source, order[:6], budget, enc)
                elif rule == "ppr_passages":
                    delivery = paragraphs(source, ppr, budget, enc)
                elif rule == "entity_filter":
                    delivery = paragraphs(source, entity_scope(case.question, order, source.headers), budget, enc)
                elif rule == "card_hops":
                    delivery = card_hops(case, q, router, order, budget, enc)
                elif rule == "repair_coverage":
                    delivery = repair_coverage(case, q, router, order, budget, enc)
                else:
                    delivery = router.select(q, order, budget, enc, rule)
                eval_row = {
                    "complete": case.gold <= delivery.evidence,
                    "evidence_recall": len(case.gold & delivery.evidence) / len(case.gold),
                    "qualifier_completion": qualifies <= delivery.evidence if qualifies else None,
                    "tokens": delivery.tokens, "decoded_source_bytes": delivery.decoded_bytes,
                    "expanded_sources": delivery.expanded_sources,
                    "selector_ms": delivery.selector_ns / 1e6, "source_ms": delivery.source_ns / 1e6,
                    "category": case.category,
                }
                results[budget, rule].append(eval_row)
                if rule == "ranked":
                    stage = oracle_stage(case, delivery.evidence, set(order), full_cost, oracle.tokens, budget)
                    diagnostics[str(budget)][stage] += 1
                if budget == PRIMARY and encoded_context is not None and rule in READER_RULES:
                    contexts[rule] = delivery.text
                    complete[rule] = eval_row["complete"]
                    context_tokens[rule] = delivery.tokens
                if budget == 512 and encoded_context is not None and rule == "ranked":
                    contexts["ranked512"] = delivery.text
                    complete["ranked512"] = eval_row["complete"]
                    context_tokens["ranked512"] = delivery.tokens
        if encoded_context is not None:
            row = {
                "id": case.id, "category": case.category, "question": case.question, "answer": case.answer,
                "contexts": contexts, "complete": complete, "context_tokens": context_tokens,
                "ranked_sources": [{"title": case.passages[i].title, "s": case.passages[i].sentences}
                                   for i in order[:6]],
                "gold": [(case.passages[i].title, case.passages[i].sentences[s]) for i, s in sorted(case.gold)],
            }
            encoded_context.write(json.dumps(row, ensure_ascii=False) + "\n")
    report = {
        "cases": len(rows), "primary_budget": PRIMARY, "tokenizer": "o200k_base",
        "cost": {k: {"total_bytes": int(sum(v)), "mean_bytes_per_case": float(np.mean(v))}
                 for k, v in cost.items()},
        "timing_ms": {k: percentile(v) for k, v in timing.items()},
        "process_peak_rss_kib": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss,
        "diagnostics": diagnostics, "results": {},
    }
    for budget in BUDGETS:
        arms = report["results"][str(budget)] = {}
        for rule in RULES:
            group = results[budget, rule]
            counts = Counter(x["category"] for x in group)
            complete = [x["complete"] for x in group]
            qualifiers = [x["qualifier_completion"] for x in group if x["qualifier_completion"] is not None]
            arms[rule] = {
                "complete": sum(complete),
                "complete_bits_little_endian": np.packbits(complete, bitorder="little").tobytes().hex(),
                "complete_by_category": {c: {"n": n, "complete": sum(x["complete"] for x in group
                                                                     if x["category"] == c)}
                                         for c, n in counts.items()},
                "qualified_evidence_cases": len(qualifiers),
                "qualified_evidence_complete": sum(qualifiers),
                **{f"mean_{k}": float(np.mean([x[k] for x in group])) for k in
                   ("evidence_recall", "tokens", "decoded_source_bytes", "expanded_sources")},
                **{k: percentile([x[k] for x in group]) for k in ("selector_ms", "source_ms")},
                "paired": {
                    a: paired(complete, [x["complete"] for x in results[budget, a]])
                    for a in ("ranked", "dense", "flat")
                },
            }
    return report


def sha(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("embed", "score"))
    parser.add_argument("split", choices=("dev", "hotpot", "wiki"))
    parser.add_argument("--hotpot", type=Path, required=True)
    parser.add_argument("--wiki", type=Path)
    parser.add_argument("--vectors", type=Path, required=True)
    parser.add_argument("--warm-embed", type=Path)
    parser.add_argument("--pack", type=Path)
    parser.add_argument("--legacy-features", type=Path)
    parser.add_argument("--threads", type=int, default=4)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--contexts", type=Path)
    args = parser.parse_args()
    rows = list(cases(args.hotpot, args.wiki, args.split))
    if args.mode == "embed":
        if not args.pack or not (args.warm_embed or args.legacy_features):
            parser.error("embedding requires --pack and --warm-embed or --legacy-features")
        embed(rows, args.vectors, args.warm_embed, args.pack, args.threads, args.legacy_features)
        return
    if not args.out:
        parser.error("scoring requires --out")
    if args.contexts:
        with args.contexts.open("w") as stream:
            report = evaluate(rows, Vectors(args.vectors), stream)
    else:
        report = evaluate(rows, Vectors(args.vectors))
    report["inputs"] = {
        "split": args.split, "hotpot_sha256": sha(args.hotpot),
        "wiki_sha256": sha(args.wiki) if args.split == "wiki" else None,
        "vectors": json.loads((args.vectors / "cost.json").read_text()),
        "case_ids": [row.id for row in rows],
        "case_order_sha256": sha256_ids(rows),
    }
    if args.contexts:
        report["context_cache_bytes"] = args.contexts.stat().st_size
        report["context_cache_sha256"] = sha(args.contexts)
    args.out.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")


def sha256_ids(rows):
    from corpus import digest

    return digest("\n".join(x.id for x in rows))


if __name__ == "__main__":
    main()
