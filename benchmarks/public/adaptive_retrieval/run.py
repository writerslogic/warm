# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Measure end-to-end retrieval with the same sources, read cap and token ceiling."""

import argparse
from collections import Counter, defaultdict
from importlib.machinery import EXTENSION_SUFFIXES
import json
import math
import os
from pathlib import Path
import platform
import sys
from time import perf_counter_ns

import numpy as np
import tiktoken
import writerslogic_warm as warm

from dataset import load_rows, sha, write_rows
from corpus import Vectors
from native import (
    CONTEXT_LIMIT, SOURCE_LIMIT, Query, allocated_store_bytes, build_store, deliver, merge, open_store, oracle,
)
from planners import acquisition_v3, active, adaptive_acquisition, adaptive_plan, planned, planning_v3
from routes import Adjacency, Titles, build_indexes, read_index


BASES = ("ranked", "ranked_paragraphs", "postings", "adjacency", "hybrid_blend", "titles")
EXPERIMENTS = ("ranked_tight", "plan", "plan_unverified", "active", "active_original", "adjacency_pair",
               "lexical_adjacency", "plan_probe", "plan_probe_unverified", "acquire", "acquire_unpinned",
               "acquire_original", "gaps", "planned_gap", "planned_gap_unchecked", "planned_gap_open")
GRAPH_LIMIT = 24


def percentile(values):
    return {f"p{p}": float(np.percentile(values, p)) for p in (50, 95)}


def paired(outcomes, control):
    delta = np.asarray(outcomes, dtype=np.int8) - np.asarray(control, dtype=np.int8)
    gained, lost = int(np.count_nonzero(delta > 0)), int(np.count_nonzero(delta < 0))
    changed = gained + lost
    rng = np.random.default_rng(8917)
    boots = delta[rng.integers(0, len(delta), size=(5000, len(delta)))].mean(axis=1)
    return {
        "gained": gained, "lost": lost, "delta_pp": 100 * float(delta.mean()),
        "bootstrap_95_pp": (100 * np.percentile(boots, [2.5, 97.5])).tolist(),
        "exact_p": min(1.0, 2 * sum(math.comb(changed, i) for i in range(min(gained, lost) + 1)) / (2 ** changed)),
    }


def acquire(arm, query, titles, graph):
    arm = arm.removesuffix("_lead")
    matches, exact, direct = titles.query(query.question)
    keys = query.fetch(exact)
    if direct and len(keys) == 2:
        query.trace.append("exact_pair")
        return keys
    if arm == "titles":
        return keys
    if arm in ("adjacency", "adjacency_pair", "lexical_adjacency"):
        seeds = merge(keys, query.search(5, dense=arm != "lexical_adjacency"))
        targets = merge(*(graph.targets(seed, GRAPH_LIMIT) for seed in seeds[:4]))
        targets = tuple(key for key in targets if key not in query.sources)
        related = query.search(4, ids=list(targets)) if targets else []
        prefix = seeds[:2] if arm == "adjacency" else merge(keys, seeds[:1])
        return merge(prefix, related, seeds, query.search(query.remaining, dense=False))
    if arm in ("plan", "plan_unverified"):
        resolved = planned(query, titles, matches, keys, verify=arm == "plan")
        if resolved != keys:
            return resolved
    if arm in ("active", "active_original"):
        return active(query, titles, keys, adapt=arm == "active")
    if arm in ("acquire", "acquire_unpinned", "acquire_original"):
        return adaptive_acquisition(query, titles, keys, peer=arm != "acquire_original",
                                    pin=arm != "acquire_unpinned")
    if arm in ("plan_probe", "plan_probe_unverified"):
        resolved = adaptive_plan(query, titles, keys, verify=arm == "plan_probe")
        if resolved is not None:
            return resolved
    if arm == "gaps":
        return acquisition_v3(query, titles, keys)
    if arm in ("planned_gap", "planned_gap_unchecked", "planned_gap_open"):
        stop = {"planned_gap": "validated", "planned_gap_unchecked": "unchecked", "planned_gap_open": "never"}[arm]
        return planning_v3(query, titles, keys, stop)
    if arm == "ranked_tight":
        return merge(keys, query.search(min(query.remaining, 6), dense=True))
    return merge(keys, query.search(query.remaining, dense=arm != "postings",
                                    fusion="blend" if arm == "hybrid_blend" else "rrf"))


def complete(evidence, selected):
    return all(any(tuple(ref) in selected for ref in variants) for variants in evidence)


def in_pool(evidence, keys):
    return all(any(key in keys for key, _ in variants) for variants in evidence)


def result(query, order, enc, evidence, arm):
    packing = "lead" if arm.endswith("_lead") else "paragraphs" if arm == "ranked_paragraphs" else "flat"
    context, selected = deliver(query, order, enc, packing=packing)
    return {
        "complete": complete(evidence, selected),
        "candidate_complete": in_pool(evidence, query.sources),
        "delivery_pool_complete": in_pool(evidence, set(order[:6])),
        "recall": sum(any(tuple(ref) in selected for ref in group) for group in evidence) / len(evidence),
        "reads": query.reads, "bytes": query.source_bytes, "searches": query.searches,
        "embeddings": query.embeddings, "embed_ms": query.embed_ns / 1e6, "tokens": context.tokens,
        "route": "+".join(query.trace) or "hybrid", "text": context.text,
        "pool": frozenset(query.sources),
    }


def rss():
    if sys.platform.startswith("linux"):
        with open("/proc/self/status", encoding="ascii") as stream:
            return {line.split(":")[0] + "_kib": int(line.split()[1]) for line in stream
                    if line.startswith(("VmRSS:", "VmHWM:", "RssAnon:"))}
    if sys.platform == "win32":
        import ctypes
        from ctypes import wintypes

        class Counters(ctypes.Structure):
            _fields_ = [("size", wintypes.DWORD), ("faults", wintypes.DWORD),
                        *((key, ctypes.c_size_t) for key in ("peak", "working", "quota_peak_paged", "quota_paged",
                                                             "quota_peak_nonpaged", "quota_nonpaged",
                                                             "pagefile", "peak_pagefile"))]
        values = Counters()
        values.size = ctypes.sizeof(values)
        current_process = ctypes.windll.kernel32.GetCurrentProcess
        current_process.restype = wintypes.HANDLE
        memory_info = ctypes.windll.psapi.GetProcessMemoryInfo
        memory_info.argtypes = (wintypes.HANDLE, ctypes.POINTER(Counters), wintypes.DWORD)
        memory_info.restype = wintypes.BOOL
        if not memory_info(current_process(), ctypes.byref(values), values.size):
            raise ctypes.WinError()
        return {"VmRSS_kib": values.working // 1024, "VmHWM_kib": values.peak // 1024}
    import resource

    return {"VmHWM_kib": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss // (1024 if sys.platform == "darwin" else 1)}


def drop_file_cache(work, pack, graph):
    if not hasattr(os, "posix_fadvise"):
        return None
    files = list((work / "store").rglob("*")) + [work / "titles.zst"]
    if graph:
        files.append(work / "adjacency.zst")
    if pack:
        files.append(pack)
    advised = 0
    for path in files:
        if path.is_file():
            with path.open("rb") as stream:
                os.posix_fadvise(stream.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
            advised += 1
    return advised


def extension():
    path = Path(warm.__file__)
    if any(path.name.endswith(suffix) for suffix in EXTENSION_SUFFIXES):
        return path
    return next(path.parent / ("writerslogic_warm" + suffix) for suffix in EXTENSION_SUFFIXES
                if (path.parent / ("writerslogic_warm" + suffix)).is_file())


def evaluate(args):
    work = args.work
    questions = load_rows(work / f"{args.split}-queries.jsonl")
    labels = load_rows(work / f"{args.split}-labels.jsonl")
    if args.take:
        questions, labels = questions[:args.take], labels[:args.take]
    inventory = {r["id"]: r for r in load_rows(work / "inventory.jsonl")} if args.diagnose else None
    arms = args.arms.split(",")
    if {arm.removesuffix("_lead") for arm in arms} - set(BASES + EXPERIMENTS):
        raise ValueError(f"unknown arms: {arms}")
    if args.diagnose and "ranked" not in arms:
        raise ValueError("diagnosis needs the ranked control")
    enc = tiktoken.get_encoding("o200k_base")
    use_graph = any("adjacency" in arm for arm in arms)
    advised = drop_file_cache(work, args.pack, use_graph) if args.evict else None
    heap_before = rss()
    start = perf_counter_ns()
    titles = Titles(read_index(work / "titles.zst"))
    graph = Adjacency(read_index(work / "adjacency.zst")) if use_graph else None
    store = open_store(work)
    open_ms = (perf_counter_ns() - start) / 1e6
    if args.pack:
        start = perf_counter_ns()
        model = warm.Embedder(str(args.pack), max_length=256, threads=args.threads, offline=True)
        embed = model.embed_query
        model_load_ms = (perf_counter_ns() - start) / 1e6
    else:
        vectors = Vectors(work / "vectors")
        embed = lambda text: vectors.get(True, text).tolist()
        model_load_ms = None
    heap_open = rss()
    labels_by_id = {r["id"]: r for r in labels}
    if len(labels_by_id) != len(questions):
        raise ValueError("benchmark labels and questions do not agree")
    measurements, diagnostics, rows = defaultdict(list), Counter(), []
    for i, case in enumerate(questions):
        label = labels_by_id[case["id"]]
        question, evidence, category = case["question"], label["gold"], label["category"]
        contexts = {}
        turns = arms[i % len(arms):] + arms[:i % len(arms)]
        for arm in turns:
            start = perf_counter_ns()
            query = Query(store, question, embed)
            order = acquire(arm, query, titles, graph)
            row = result(query, order, enc, evidence, arm)
            row["ms"] = (perf_counter_ns() - start) / 1e6
            contexts[arm] = row.pop("text")
            measurements[arm].append({**row, "category": category})
        if args.diagnose:
            text, tokens, paragraph_tokens = oracle(evidence, inventory, enc)
            ranked = measurements["ranked"][-1]
            deep = Query(store, question, embed, maximum=64)
            deep.search(64, dense=True)
            diagnostics["complete_top64_hybrid"] += in_pool(evidence, deep.sources)
            diagnostics["exact_oracle_over_budget"] += tokens > CONTEXT_LIMIT
            diagnostics["full_gold_paragraphs_over_budget"] += paragraph_tokens > CONTEXT_LIMIT
            if ranked["complete"]:
                diagnostics["delivered"] += 1
            elif not in_pool(evidence, inventory):
                diagnostics["absent_from_corpus"] += 1
            elif not ranked["candidate_complete"]:
                diagnostics["missing_from_read_pool"] += 1
            elif tokens > CONTEXT_LIMIT:
                diagnostics["evidence_over_budget"] += 1
            elif not ranked["delivery_pool_complete"]:
                diagnostics["ranked_below_delivery_pool"] += 1
            else:
                diagnostics["selection"] += 1
            contexts["oracle"] = text
        if args.contexts:
            row = {
                "id": case["id"], "question": question, "category": category, "answer": label["answer"],
                "contexts": contexts,
                "complete": {a: measurements[a][-1]["complete"] for a in arms},
                "context_tokens": {a: measurements[a][-1]["tokens"] for a in arms},
            }
            if args.diagnose:
                row["complete"]["oracle"] = True
                row["context_tokens"]["oracle"] = tokens
            rows.append(row)
    heap_after = rss()
    store.close()
    cost = json.loads((work / "vectors/cost.json").read_text())
    index = allocated_store_bytes(work / "store")
    index["title_index_bytes"] = (work / "titles.zst").stat().st_size
    if graph is not None:
        index["adjacency_index_bytes"] = (work / "adjacency.zst").stat().st_size
    index["query_model_bytes"] = cost["pack_bytes"]
    extras = index["title_index_bytes"] + index.get("adjacency_index_bytes", 0) + index["query_model_bytes"]
    index["total_allocated_store_plus_index_and_model_bytes"] = index["allocated_bytes"] + extras
    report = {
        "input": json.loads((work / "inputs.json").read_text()), "embedding": cost,
        "inventory_manifest_sha256": sha(work / "inputs.json"), "query_sha256": sha(work / f"{args.split}-queries.jsonl"),
        "case_ids": [r["id"] for r in questions], "split": args.split, "source_read_limit": SOURCE_LIMIT,
        "context_token_limit": CONTEXT_LIMIT, "open_wall_ms": open_ms, "model_load_wall_ms": model_load_ms,
        "platform": platform.platform(), "python": platform.python_version(),
        "native_extension_sha256": sha(extension()), "query_embeddings": "live" if args.pack else "cached",
        "file_cache_eviction_advice": advised,
        "storage": index, "rss_before": heap_before, "rss_open": heap_open, "rss_after": heap_after, "arms": {},
    }
    if args.diagnose:
        report["diagnosis"] = diagnostics
    for arm, group in measurements.items():
        outcomes = [r["complete"] for r in group]
        categories = sorted({r["category"] for r in group})
        routes = sorted({r["route"] for r in group})
        route_rows = {route: [r for r in group if r["route"] == route] for route in routes}
        routed = {}
        for route, members in route_rows.items():
            before = measurements.get("ranked")
            routed[route] = {"n": len(members), "complete": sum(r["complete"] for r in members),
                             "incomplete_candidate": sum(not r["candidate_complete"] for r in members)}
            if before:
                routed[route]["lost_vs_ranked"] = sum(
                    r["route"] == route and b["complete"] and not r["complete"]
                    for r, b in zip(group, before, strict=True))
        recovery = {}
        for key, other in measurements.items():
            if arm == key:
                continue
            locations = [r["candidate_complete"] for r in other]
            recovery[key] = {
                "complete_delivery_with_evidence_outside_control_pool": sum(
                    r["complete"] and not in_pool(labels_by_id[case["id"]]["gold"], b["pool"])
                    for case, r, b in zip(questions, group, other, strict=True)),
                "candidate_complete": paired([r["candidate_complete"] for r in group], locations),
            }
        report["arms"][arm] = {
            "complete": sum(outcomes), "complete_bits_little_endian": np.packbits(outcomes, bitorder="little").tobytes().hex(),
            "candidate_complete": sum(r["candidate_complete"] for r in group),
            "delivery_pool_complete": sum(r["delivery_pool_complete"] for r in group),
            "by_category": {c: [sum(r["complete"] for r in group if r["category"] == c),
                                sum(r["category"] == c for r in group)] for c in categories},
            "routes": routed, "novel_evidence": recovery,
            "paired": {key: paired(outcomes, [r["complete"] for r in other])
                       for key, other in measurements.items() if arm != key},
            "first_query_ms": group[0]["ms"], "warm_query_ms": percentile([r["ms"] for r in group[1:] or group]),
            **{f"mean_{k}": float(np.mean([r[k] for r in group]))
               for k in ("reads", "bytes", "searches", "embeddings", "embed_ms", "tokens", "recall")},
        }
    args.out.write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")
    if args.contexts:
        write_rows(args.contexts, rows)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("mode", choices=("index", "build", "score"))
    cli.add_argument("work", type=Path)
    cli.add_argument("--split", choices=("dev", "confirm"), default="dev")
    cli.add_argument("--arms", default=",".join(BASES))
    cli.add_argument("--diagnose", action="store_true")
    cli.add_argument("--take", type=int)
    cli.add_argument("--pack", type=Path, help="Run local query inference in each arm instead of using cached embeddings")
    cli.add_argument("--evict", action="store_true", help="Advise the OS to evict WARM files before opening")
    cli.add_argument("--threads", type=int, default=2)
    cli.add_argument("--out", type=Path)
    cli.add_argument("--contexts", type=Path)
    cfg = cli.parse_args()
    if cfg.mode == "index":
        build_indexes(cfg.work)
    elif cfg.mode == "build":
        build_store(cfg.work)
    else:
        if not cfg.out:
            cli.error("scoring requires --out")
        evaluate(cfg)
