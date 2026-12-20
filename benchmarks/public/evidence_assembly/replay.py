# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Replay identical acquired sources through the frozen and revised selectors."""

import argparse
from collections import Counter
from copy import deepcopy
from dataclasses import asdict, dataclass
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import sys
from time import perf_counter_ns

import numpy as np
import tiktoken

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bounded_evidence"))

from experiment import CONTEXT_LIMIT, CitedQuery, candidate_hits, complete, load_rows, open_store, selected_sentences, sha
from writerslogic_warm import evidence as incumbent
from diagnose import compact, verify_incumbent

COMPARISONS = Path(__file__).resolve().parents[2] / "results/bounded_evidence_20261202"


@dataclass
class ReplayCase:
    id: str
    query: CitedQuery
    hits: list
    ranges: list
    context: str
    tokens: int
    support: list
    complete: bool


def load_candidate(path):
    source = path.read_bytes()
    spec = spec_from_file_location("warm_evidence_candidate", path)
    module = module_from_spec(spec)
    sys.modules[spec.name] = module
    exec(compile(source, str(path), "exec"), module.__dict__)
    return module, sha256(source).hexdigest()


def keyed_rows(path):
    rows = load_rows(path)
    indexed = {row["id"]: row for row in rows}
    if not rows or len(rows) != len(indexed) or any(not isinstance(key, str) or not key for key in indexed):
        raise ValueError(f"{path} must contain nonempty, unique case IDs")
    return indexed


def input_rows(native, score):
    cases = keyed_rows(native / "confirm-queries.jsonl")
    pairs = keyed_rows(score / "pairs.jsonl")
    cached = keyed_rows(score / "contexts.jsonl")
    labels = keyed_rows(native / "confirm-labels.jsonl")
    if list(cases) != list(pairs) or list(cases) != list(cached) or cases.keys() != labels.keys():
        raise ValueError(f"cases, pairs, contexts and labels disagree for {native.name}")
    return [
        (case, pairs[key]["arms"]["joint"], cached[key], labels[key]["gold"])
        for key, case in cases.items()
    ]


def inputs(work, family):
    native = work / "fresh-confirm" / family
    frozen = json.loads((COMPARISONS / f"{family}-comparison.json").read_text(encoding="utf-8"))
    for filename, digest in (
        ("confirm-queries.jsonl", "questions_sha256"),
        ("confirm-labels.jsonl", "labels_sha256"),
        ("inventory.jsonl", "inventory_sha256"),
    ):
        if sha(native / filename) != frozen["input"][digest]:
            raise ValueError(f"{family} {filename} differs from the frozen confirmation")
    trace = input_rows(native, work / "confirmation" / family / "score")
    if [case["id"] for case, *_ in trace] != frozen["case_ids"]:
        raise ValueError(f"{family} case order differs from the frozen confirmation")
    inventory = keyed_rows(native / "inventory.jsonl")
    requests = []
    with open_store(native) as store:
        for row, pair, cached, support in trace:
            key = row["id"]
            if row["question"] != cached["question"] or not support:
                raise ValueError(f"question or support changed for {key}")
            if (pair["tokens"], pair["complete"]) != (cached["context_tokens"]["joint"], cached["complete"]["joint"]):
                raise ValueError(f"cached context and paired result disagree for {key}")
            query = CitedQuery(store, row["question"], None)
            order = pair["order"]
            if len(order) != len(set(order)):
                raise ValueError(f"candidate order repeats a source for {key}")
            offered = order[:6]
            recovered = query.fetch(offered)
            if recovered != offered:
                raise ValueError(f"missing retained sources for {key}: {sorted(set(offered) - set(recovered))}")
            hits, ranges = candidate_hits(query, order)
            for hit in hits:
                doc = hit["documentId"]
                original = inventory[doc]
                passage = query.sources[doc].passage
                if (hit["version"], hit["sourceUri"], passage.title, tuple(passage.sentences)) != (
                    doc, f"urn:warm:evidence:{doc}", original["title"], tuple(original["sentences"]),
                ):
                    raise ValueError(f"retained source {doc} differs from the frozen inventory for {key}")
            requests.append(ReplayCase(
                key, query, hits, ranges, cached["contexts"]["joint"], pair["tokens"], support, pair["complete"],
            ))
    return requests


def offered_sentences(case):
    offered = set()
    for hit, ranges in zip(case.hits, case.ranges, strict=True):
        doc = hit["documentId"]
        passage = case.query.sources[doc].passage
        allowed = set(ranges)
        offset = len(passage.title.encode()) + 1
        for ordinal, sentence in enumerate(passage.sentences):
            end = offset + len(sentence.encode())
            if (offset, end) in allowed:
                offered.add((doc, ordinal))
            offset = end + 1
    return offered


def selected_budget_headroom(case, evidence, count):
    selected = selected_sentences(case.query, evidence.spans)
    if complete(case.support, selected) != case.complete:
        raise ValueError(f"replay changed evidence coverage for {case.id}")
    if case.complete:
        return {"complete": 1}
    offered = offered_sentences(case)
    selected &= offered
    documents = {hit["documentId"] for hit in case.hits}
    outside_ranges = False
    for group in case.support:
        if any(tuple(ref) in selected for ref in group):
            continue
        missing = next((tuple(ref) for ref in group if tuple(ref) in offered), None)
        if missing is None:
            if all(doc not in documents for doc, _ in group):
                return {"source_missing_from_delivery_pool": 1}
            outside_ranges = True
        else:
            selected.add(missing)
    if outside_ranges:
        return {"gold_sentence_not_offered": 1}
    grouped = {}
    titles = {}
    for doc, ordinal in sorted(selected):
        passage = case.query.sources[doc].passage
        titles[doc] = passage.title
        grouped.setdefault(doc, []).append(passage.sentences[ordinal])
    return {
        "incomplete_with_all_sources": 1,
        "fits_after_inserting_gold_into_incumbent": int(count(compact(titles, grouped, grouped)) <= CONTEXT_LIMIT),
    }


def measure(args):
    if args.rounds < 1:
        raise ValueError("rounds must be positive")
    incumbent_sha256 = verify_incumbent()
    candidate, candidate_sha256 = load_candidate(args.candidate)
    encoding = tiktoken.get_encoding("o200k_base")

    def count(text):
        return len(encoding.encode_ordinary(text))

    result = {
        "incumbent_sha256": incumbent_sha256,
        "candidate_sha256": candidate_sha256,
        "rounds": args.rounds,
        "max_tokens": CONTEXT_LIMIT,
        "families": {},
    }
    modules = (incumbent, candidate)
    implementations = ("incumbent", "candidate")
    for family in ("hotpot", "wiki"):
        cases = inputs(args.work, family)
        times = np.empty((2, args.rounds, len(cases)))
        headroom = Counter()
        for trial in range(args.rounds):
            for index, case in enumerate(cases):
                pair = {}
                order = (0, 1) if (index + trial) % 2 else (1, 0)
                for which in order:
                    hits, ranges = deepcopy((case.hits, case.ranges))
                    start = perf_counter_ns()
                    delivered = modules[which].select_evidence(
                        case.query.question, hits, count_tokens=count, ranges=ranges, max_tokens=CONTEXT_LIMIT,
                    )
                    times[which, trial, index] = (perf_counter_ns() - start) / 1e6
                    pair[which] = delivered
                if pair[0].context != case.context or asdict(pair[0]) != asdict(pair[1]):
                    raise ValueError(f"replay output changed for {case.id}")
                if trial == 0:
                    if pair[0].tokens != case.tokens or count(case.context) != case.tokens or case.tokens > CONTEXT_LIMIT:
                        raise ValueError(f"replay changed the token count or exceeded the budget for {case.id}")
                    headroom.update(selected_budget_headroom(case, pair[0], count))
        medians = np.median(times, axis=1)
        paired_delta = medians[0] - medians[1]
        result["families"][family] = {
            "cases": len(cases),
            "identical": times[0].size,
            "assembly_ms": {
                name: {"p50": float(np.percentile(values, 50)), "p95": float(np.percentile(values, 95))}
                for name, values in zip(implementations, times, strict=True)
            },
            "assembly_calls_per_second": {
                name: float(1000 * values.size / values.sum())
                for name, values in zip(implementations, times, strict=True)
            },
            "paired_assembly_ms_saved": {
                "p05": float(np.percentile(paired_delta, 5)),
                "p50": float(np.percentile(paired_delta, 50)),
                "p95": float(np.percentile(paired_delta, 95)),
                "faster_cases": int(np.count_nonzero(paired_delta > 0)),
            },
            "oracle_append_only_headroom": headroom,
        }
    args.out.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def positive_rounds(value):
    rounds = int(value)
    if rounds < 1:
        raise argparse.ArgumentTypeError("rounds must be positive")
    return rounds


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--rounds", type=positive_rounds, default=5)
    measure(parser.parse_args())
