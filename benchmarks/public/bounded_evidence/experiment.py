# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Paired native-WARM retrieval with labels isolated from the retrieval pass."""

import argparse
from collections import Counter
import json
from pathlib import Path
import sys
from time import perf_counter_ns

import tiktoken

ADAPTIVE = Path(__file__).resolve().parents[1] / "adaptive_retrieval"
sys.path.insert(0, str(ADAPTIVE))

from dataset import load_rows, sha, write_rows
from corpus import Vectors
from native import CONTEXT_LIMIT, SEARCH_LIMIT, SOURCE_LIMIT, Query, allocated_store_bytes, deliver, open_store, oracle
from routes import Adjacency, Titles, read_index
from run import acquire, complete, extension, in_pool, percentile, rss
import writerslogic_warm as warm


CONTROLS = (
    "planned_gap_lead", "planned_gap_open_lead", "ranked", "hybrid_blend",
    "ranked_paragraphs", "postings", "titles", "adjacency_pair_lead",
    "lexical_adjacency_lead", "planned_gap_lead:continue", "ranked:continue",
    "adjacency_pair_lead:continue", "lexical_adjacency_lead:continue",
)
SELECTORS = ("joint", "independent", "joint_text_split")
RANGE_MATCHED = "joint_range_matched"


class ContinueTitles:
    def __init__(self, titles):
        self.titles = titles

    def query(self, question):
        matches, anchors, _ = self.titles.query(question)
        return matches, anchors, False

    def matches(self, text):
        return self.titles.matches(text)


def control(arm, query, titles, graph, enc):
    name, _, continuation = arm.partition(":")
    titles = ContinueTitles(titles) if continuation else titles
    begin = perf_counter_ns()
    order = acquire(name, query, titles, graph)
    acquired = perf_counter_ns()
    mode = "lead" if name.endswith("_lead") else "paragraphs" if name == "ranked_paragraphs" else "flat"
    context, selected = deliver(query, order, enc, packing=mode)
    return order, context.text, selected, acquired - begin, perf_counter_ns() - acquired


class CitedQuery(Query):
    def __init__(self, *args):
        super().__init__(*args)
        self.hits = {}

    def record(self, result, key):
        document = super().record(result, key)
        if document is not None:
            hit = result if key == "documentId" else {
                **result, "documentId": document, "startByte": 0,
                "endByte": len(result["text"].encode()),
            }
            previous = self.hits.setdefault(document, hit)
            if previous["version"] != hit["version"] or previous["text"] != hit["text"]:
                raise ValueError("source changed within the benchmark snapshot")
        return document


def selected_sentences(query, spans):
    selected = set()
    intervals = {}
    for span in spans:
        hit = query.hits[span.document_id]
        start = span.start_byte - hit["startByte"]
        end = span.end_byte - hit["startByte"]
        raw = hit["text"].encode()
        if ((span.version, span.source_uri) != (hit["version"], hit["sourceUri"])
                or not 0 <= start < end <= len(raw) or raw[start:end] != span.text.encode()):
            raise ValueError("returned citation did not recover exact retained source bytes")
        intervals.setdefault(span.document_id, []).append((start, end))
    for key, covered in intervals.items():
        passage = query.sources[key].passage
        raw = query.hits[key]["text"].encode()
        offset = len(passage.title.encode()) + 1
        for ordinal, sentence in enumerate(passage.sentences):
            end = offset + len(sentence.encode())
            position = offset
            for lo, hi in sorted(covered):
                if lo >= end:
                    break
                if position < hi and not raw[position:max(lo, position)].strip():
                    position = hi
            if position >= end:
                selected.add((key, ordinal))
            offset = end + 1
    return selected


def candidate_hits(query, order, *, range_policy=None):
    hits = [query.hits[key] for key in order[:6]]
    ranges = []
    for key in order[:6]:
        passage = query.sources[key].passage
        offset = len(passage.title.encode()) + 1
        segments = []
        for sentence in passage.sentences:
            end = offset + len(sentence.encode())
            if end > offset:
                segments.append((offset, end))
            offset = end + 1
        if range_policy is not None and len(segments) > 32:
            raw = query.hits[key]["text"].encode()
            spans = [(lo, hi, raw[lo:hi].decode()) for lo, hi in segments]
            segments = [(lo, hi) for lo, hi, _ in range_policy(spans, query.question)]
        ranges.append(segments[:32])
    return hits, ranges


def selector(arm, query, titles, enc):
    begin = perf_counter_ns()
    from writerslogic_warm.evidence import _select, _source, select_evidence

    order = acquire("planned_gap_lead", query, ContinueTitles(titles), None)
    acquired = perf_counter_ns()
    range_policy = None
    if arm == RANGE_MATCHED:
        from writerslogic_warm._matched_ranges import _focused_ranges

        range_policy = _focused_ranges
    hits, ranges = candidate_hits(query, order, range_policy=range_policy)
    count = lambda text: len(enc.encode_ordinary(text))
    if arm in ("joint", "joint_text_split", RANGE_MATCHED):
        delivery = select_evidence(query.question, hits, count_tokens=count,
                                   ranges=None if arm == "joint_text_split" else ranges)
    else:
        delivery = _select(query.question, tuple(_source(hit, spans) for hit, spans in zip(hits, ranges, strict=True)),
                           count, CONTEXT_LIMIT, None, joint=False)
    assembled = perf_counter_ns()
    query.trace.append(delivery.route)
    return (order, delivery.context, selected_sentences(query, delivery.spans),
            acquired - begin, assembled - acquired)


def validate(question, pool, order, text, selected, enc, reads, searches, embeddings):
    tokens = len(enc.encode_ordinary(text))
    if len(order) != len(set(order)) or not set(order) <= set(pool):
        raise ValueError(f"invalid source ordering for {question!r}")
    if any(key not in order[:6] for key, _ in selected):
        raise ValueError(f"delivery exceeded its source limit for {question!r}")
    if reads > SOURCE_LIMIT or searches > 5 or embeddings > 1 or tokens > CONTEXT_LIMIT:
        raise ValueError(f"budget exceeded for {question!r}")
    return tokens


def costs(group):
    result = {"first_query_ms": group[0]["total_ms"]}
    for key in ("retrieval_ms", "assembly_ms", "embed_ms", "total_ms"):
        result[key] = percentile([r[key] for r in group[1:] or group])
    for key in ("reads", "source_bytes", "searches", "embeddings", "tokens"):
        values = [r[key] for r in group]
        result[key] = {"mean": sum(values) / len(values), "max": max(values)}
    return result


def summarize(group):
    result = {
        "complete": sum(r["complete"] for r in group),
        "candidate_complete": sum(r["candidate_complete"] for r in group),
        "delivery_pool_complete": sum(r["delivery_pool_complete"] for r in group),
        "mean_annotated_recall": sum(r["recall"] for r in group) / len(group),
        "by_route": {},
        "by_category": {},
    }
    for field in ("route", "category"):
        for key in sorted({r[field] for r in group}):
            rows = [r for r in group if r[field] == key]
            result["by_" + field][key] = {
                "cases": len(rows),
                "complete": sum(r["complete"] for r in rows),
                "missing_candidates": sum(not r["candidate_complete"] for r in rows),
            }
    return {**result, **costs(group)}


def match_work(results):
    group = [results[a] for a in (*SELECTORS, RANGE_MATCHED, "planned_gap_lead:continue") if a in results]
    fields = ("pool", "order", "reads", "source_bytes", "searches", "embeddings")
    if group and any(any(arm[k] != group[0][k] for k in fields) for arm in group[1:]):
        raise ValueError("selection ablations changed upstream acquisition")


def measure(args):
    work = args.work
    queries_path = work / f"{args.split}-queries.jsonl"
    questions = load_rows(queries_path)
    if args.take:
        questions = questions[:args.take]
    if not questions or any(set(row) != {"question", "id"} for row in questions):
        raise ValueError("retrieval inputs must be question/ID rows")
    names = args.arms.split(",")
    if set(names) - set((*CONTROLS, *SELECTORS, RANGE_MATCHED)):
        raise ValueError(f"unrecognized retrieval arms {names}")
    if len(names) != len(set(names)):
        raise ValueError("duplicate retrieval arms")
    if args.profile and (not args.pack or len(names) != 1 or args.diagnose):
        raise ValueError("an isolated profile requires one arm and a live embedding pack")
    if args.candidate_src:
        warm.__path__.append(str(args.candidate_src.resolve()))
    heap_before = rss()
    start = perf_counter_ns()
    enc = tiktoken.get_encoding("o200k_base")
    titles = Titles(read_index(work / "titles.zst"))
    graph = Adjacency(read_index(work / "adjacency.zst")) if any("adjacency" in arm for arm in names) else None
    store = open_store(work)
    open_ms = (perf_counter_ns() - start) / 1e6
    start = perf_counter_ns()
    if args.pack:
        embedder = warm.Embedder(str(args.pack), max_length=256, threads=2, offline=True)
        embed = embedder.embed_query
    else:
        vectors = Vectors(work / "vectors")
        embed = lambda text: vectors.get(True, text).tolist()
    load_ms = (perf_counter_ns() - start) / 1e6
    measurements = []
    diagnostic_work = Counter()
    with store:
        for index, case in enumerate(questions):
            question = case["question"]
            results = {}
            title_matches, anchors, direct = titles.query(question) if not args.profile else ((), (), False)
            offset = index % len(names)
            for arm in names[offset:] + names[:offset]:
                if arm in (*SELECTORS, RANGE_MATCHED):
                    query = CitedQuery(store, question, embed)
                    order, context, selected, retrieval_ns, assembly_ns = selector(arm, query, titles, enc)
                else:
                    query = Query(store, question, embed)
                    order, context, selected, retrieval_ns, assembly_ns = control(arm, query, titles, graph, enc)
                tokens = validate(question, query.sources, order, context, selected, enc, query.reads,
                                  query.searches, query.embeddings)
                results[arm] = {
                    "pool": tuple(query.sources), "order": order[:6], "selected": selected,
                    "text": context, "tokens": tokens, "reads": query.reads, "source_bytes": query.source_bytes,
                    "searches": query.searches, "embeddings": query.embeddings, "embed_ms": query.embed_ns / 1e6,
                    "retrieval_ms": retrieval_ns / 1e6, "assembly_ms": assembly_ns / 1e6,
                    "total_ms": (retrieval_ns + assembly_ns) / 1e6,
                    "route": "+".join(query.trace) or "hybrid",
                }
                if args.profile:
                    for key in ("pool", "order", "selected", "text"):
                        del results[arm][key]
            if not args.profile:
                match_work(results)
                results["routing"] = {"pair": direct, "anchors": anchors,
                                      "ambiguous": any(len(ids) > 1 for _, ids in title_matches)}
            if args.diagnose:
                deep = Query(store, question, embed, maximum=SEARCH_LIMIT)
                _, anchors, _ = titles.query(question)
                deep.search(SEARCH_LIMIT, dense=True)
                results["diagnostic_pool"] = {*anchors, *deep.sources}
                diagnostic_work.update({"searches": deep.searches, "reads": deep.reads,
                                        "source_bytes": deep.source_bytes, "embeddings": deep.embeddings})
            measurements.append(results)
        heap_after = rss()

    summary = {
        "input": json.loads((work / "inputs.json").read_text()),
        "query_sha256": sha(queries_path), "cases": len(questions),
        "query_embeddings": "live" if args.pack else "cached", "open_ms": open_ms, "embedding_load_ms": load_ms,
        "rss_before": heap_before, "rss_after": heap_after,
        "native_extension_sha256": sha(extension()),
    }
    if args.diagnose:
        summary["candidate_ceiling_work"] = diagnostic_work
    if args.profile:
        name = names[0]
        storage = allocated_store_bytes(work / "store")
        storage["title_index_bytes"] = (work / "titles.zst").stat().st_size
        storage["adjacency_index_bytes"] = (work / "adjacency.zst").stat().st_size if graph else 0
        storage["embedding_pack_bytes"] = args.pack.stat().st_size
        if name in SELECTORS:
            from writerslogic_warm import evidence as selector_module

            storage["selector_bytes"] = Path(selector_module.__file__).stat().st_size
        else:
            storage["selector_bytes"] = 0
        storage["total_bytes"] = sum(storage[key] for key in (
            "allocated_bytes", "title_index_bytes", "adjacency_index_bytes", "embedding_pack_bytes", "selector_bytes",
        ))
        summary["storage"] = storage
        summary["arms"] = {name: costs([r[name] for r in measurements])}
        args.out.mkdir(parents=True, exist_ok=True)
        (args.out / "retrieval.json").write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
        return

    labels = {row["id"]: row for row in load_rows(work / f"{args.split}-labels.jsonl")}
    inventory = {row["id"]: row for row in load_rows(work / "inventory.jsonl")} if args.diagnose else {}
    diagnostics = {name: Counter() for name in names}
    contexts, pairs = [], []
    for case, results in zip(questions, measurements, strict=True):
        label = labels[case["id"]]
        evidence = label["gold"]
        if not evidence:
            raise ValueError(f"missing annotations for {case['id']}")
        context = {**case, "answer": label["answer"], "category": label["category"],
                   "contexts": {}, "context_tokens": {}, "complete": {}}
        routing = results.pop("routing")
        pair = {"id": case["id"], "arms": {}, "category": label["category"], "routing": routing}
        routing["pair_missing_support"] = routing["pair"] and not in_pool(evidence, routing["anchors"])
        pair["negative_answer"] = label["answer"].strip().casefold() == "no"
        if args.diagnose:
            gold_text, gold_tokens, full_tokens = oracle(evidence, inventory, enc)
            oracle_fits = gold_tokens <= CONTEXT_LIMIT
            context["oracle_fits"] = oracle_fits
            context["full_gold_paragraph_tokens"] = full_tokens
            if oracle_fits:
                context["contexts"]["oracle"] = gold_text
                context["context_tokens"]["oracle"] = gold_tokens
                context["complete"]["oracle"] = True
            pair["oracle"] = {"top64_complete": in_pool(evidence, results["diagnostic_pool"]),
                              "fits": oracle_fits, "tokens": gold_tokens, "paragraph_tokens": full_tokens}
        for name in names:
            row = results[name]
            selected = row.pop("selected")
            row["category"] = label["category"]
            found = sum(any(tuple(ref) in selected for ref in group) for group in evidence)
            row["complete"] = complete(evidence, selected)
            row["recall"] = found / len(evidence)
            row["candidate_complete"] = in_pool(evidence, row["pool"])
            row["delivery_pool_complete"] = in_pool(evidence, row["order"])
            context["contexts"][name] = row.pop("text")
            context["context_tokens"][name] = row["tokens"]
            context["complete"][name] = row["complete"]
            if args.diagnose:
                if row["complete"]:
                    loss = "delivered"
                elif not row["candidate_complete"]:
                    loss = "missing_in_reads"
                elif not oracle_fits:
                    loss = "oracle_exceeds_token_ceiling"
                elif not row["delivery_pool_complete"]:
                    loss = "below_delivery_pool"
                else:
                    loss = "sentence_selection"
                diagnostics[name][loss] += 1
                row["first_loss"] = loss
                row["missed_sources"] = [
                    [inventory[key]["title"] for key, _ in group]
                    for group in evidence if not any(key in row["pool"] for key, _ in group)
                ]
            pair["arms"][name] = row
        contexts.append(context)
        pairs.append(pair)
    summary["arms"] = {name: summarize([p["arms"][name] for p in pairs]) for name in names}
    if args.diagnose:
        summary["diagnosis"] = {
            "top64_candidate_complete": sum(p["oracle"]["top64_complete"] for p in pairs),
            "exact_annotated_context_fits": sum(p["oracle"]["fits"] for p in pairs),
            "full_annotated_paragraphs_fit": sum(p["oracle"]["paragraph_tokens"] <= CONTEXT_LIMIT for p in pairs),
            "first_loss": diagnostics,
        }
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / "retrieval.json").write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
    write_rows(args.out / "contexts.jsonl", contexts)
    write_rows(args.out / "pairs.jsonl", pairs)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--split", choices=("dev", "confirm"), default="dev")
    parser.add_argument("--take", type=int)
    parser.add_argument("--pack", type=Path)
    parser.add_argument("--arms", default=",".join(CONTROLS))
    parser.add_argument("--diagnose", action="store_true")
    parser.add_argument("--profile", action="store_true")
    parser.add_argument("--candidate-src", type=Path)
    measure(parser.parse_args())
