# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Replay final span selection on the retired public API confirmation cases."""

import argparse
from collections import Counter
from dataclasses import dataclass
import json
from pathlib import Path
from time import perf_counter_ns

import tiktoken

from replay import keyed_rows
from compare import clusters, compact, compare, flags
from experiment import CONTEXT_LIMIT, CitedQuery, complete, open_store, percentile, selected_sentences, sha
from writerslogic_warm import evidence as warm

from budgeted_fill import select


@dataclass
class Case:
    query: CitedQuery
    selector: warm._Selector
    seed: warm.Evidence
    seed_documents: set
    restricted: bool
    delivery: warm.Evidence
    selected: set
    label: dict
    pair: dict
    cached: dict


def replay(work, scored, count):
    manifest = json.loads((work / "inputs.json").read_text())
    for file, field in (("confirm-queries.jsonl", "questions_sha256"), ("confirm-labels.jsonl", "labels_sha256")):
        if sha(work / file) != manifest[field]:
            raise ValueError(f"{work.name} {file} differs from the frozen input")
    queries = keyed_rows(work / "confirm-queries.jsonl")
    labels = keyed_rows(work / "confirm-labels.jsonl")
    pairs = keyed_rows(scored / "pairs.jsonl")
    contexts = keyed_rows(scored / "contexts.jsonl")
    frozen = json.loads((scored / "comparison.json").read_text())
    if (list(queries) != frozen["cases"] or list(queries) != list(pairs)
            or list(queries) != list(contexts) or queries.keys() != labels.keys()):
        raise ValueError(f"{work.name} frozen case order differs")

    with open_store(work) as store:
        for case_id, row in queries.items():
            question = row["question"]
            pair = pairs[case_id]["arms"]["public"]
            cached = contexts[case_id]
            if question != cached["question"] or set(row) != {"id", "question"}:
                raise ValueError(f"{case_id} frozen question differs")
            query = CitedQuery(store, question, None)
            order = pair["order"]
            if len(order) > 6 or query.fetch(order) != order:
                raise ValueError(f"{case_id} missing frozen candidate")
            hits = tuple(query.hits[doc] for doc in order)
            if any((hit["version"], hit["sourceUri"]) != (doc, f"urn:warm:evidence:{doc}")
                   for doc, hit in zip(order, hits, strict=True)):
                raise ValueError(f"{case_id} frozen source revision differs")
            offered = (warm._source(hit, question=question) for hit in hits)
            sources = tuple(warm._group_documents(source for source in offered if source and source.units))
            selector = warm._Selector(question, sources, count, CONTEXT_LIMIT)
            route = selector.start(joint=True)
            seed = selector.render(route)
            seed_documents = set(selector.groups)
            restricted = bool((selector.compare and not selector.nested or selector.bound)
                              and not (selector.revision or selector.ambiguous or selector.observations))
            delivery = selector.finish(route)
            gold = labels[case_id]["gold"]
            selected = selected_sentences(query, delivery.spans)
            if (delivery.context != cached["contexts"]["public"] or delivery.route != pair["route"]
                    or delivery.tokens != pair["tokens"] or complete(gold, selected) != pair["complete"]):
                raise ValueError(f"{case_id} exact public baseline replay differs")
            yield Case(query, selector, seed, seed_documents, restricted, delivery, selected,
                       labels[case_id], pair, cached)


def diagnose(work, scored, count):
    totals = Counter()
    cases = []
    for case in replay(work, scored, count):
        case_id, gold = case.label["id"], case.label["gold"]
        totals["cases"] += 1
        if case.pair["complete"]:
            totals["complete"] += 1
            continue
        if not case.pair["delivery_pool_complete"]:
            totals["source_missing_from_delivery_pool"] += 1
            continue
        totals["final_selection_misses"] += 1
        offered_spans = tuple(unit.span for blocks in case.selector.units for unit in blocks)
        offered = selected_sentences(case.query, offered_spans)
        if not complete(gold, offered):
            totals["required_span_unavailable"] += 1
            cases.append({"id": case_id, "stage": "required_span_unavailable"})
            continue

        totals["all_required_spans_offered"] += 1
        eligible = offered
        if case.restricted and case.seed_documents:
            spans = tuple(unit.span for doc in case.seed_documents for unit in case.selector.units[doc])
            eligible = selected_sentences(case.query, spans)
        seed_support = selected_sentences(case.query, case.seed.spans)
        required = [set(map(tuple, group)) for group in gold]
        missing = [group for group in required if not group & case.selected]
        delivered_docs = {span.document_id for span in case.delivery.spans}
        allowed = all(group & eligible for group in missing)
        represented = all(any(doc in delivered_docs for doc, _ in offered & group) for group in missing)
        totals["fill_restricted_out_missing_source"] += not allowed
        totals["all_missing_spans_in_delivered_documents"] += represented
        totals["seed_supplied_some_support"] += any(group & seed_support for group in required)
        totals["seed_supplied_no_support"] += not any(group & seed_support for group in required)
        cases.append({"id": case_id, "stage": "offered", "route": case.delivery.route, "tokens": case.delivery.tokens,
                      "seed_support_groups": sum(bool(group & seed_support) for group in required),
                      "missing_groups": len(missing), "missing_spans_allowed_by_fill": allowed,
                      "missing_spans_in_delivered_documents": represented})
    return {"counts": dict(totals), "misses": cases}


def comparisons(metric, outcomes, frozen, labels):
    groups = clusters(labels)
    references = frozen["comparisons"][metric]["outcomes"]
    return {
        "count": int(sum(outcomes)),
        "bits": compact(outcomes),
        "against": {name: {"reference": row["count"], **compare(outcomes, flags({
            "answer_exact_bits_little_endian": row["bits"], "exact": row["count"],
        }, len(outcomes)), groups)} for name, row in references.items()},
    }


def evaluate(work, scored, output, count):
    frozen = json.loads((scored / "comparison.json").read_text())
    outcomes, tokens, timing, labels = [], [], [], []
    changes = 0
    output.mkdir()
    with (output / "contexts.jsonl").open("x", encoding="utf-8") as stream:
        for case in replay(work, scored, count):
            tick = perf_counter_ns()
            selector = warm._Selector(case.query.question, case.selector.sources, count, CONTEXT_LIMIT)
            delivery = select(selector)
            timing.append((perf_counter_ns() - tick) / 1e6)
            offered = {unit.span for block in selector.units for unit in block}
            if (delivery.tokens != count(delivery.context) or delivery.tokens > CONTEXT_LIMIT
                    or not set(delivery.spans) <= offered or not set(case.seed.spans) <= set(delivery.spans)):
                raise ValueError(f"{case.label['id']} allocation violated the exact span or token contract")
            selected = selected_sentences(case.query, delivery.spans)
            outcomes.append(complete(case.label["gold"], selected))
            tokens.append(delivery.tokens)
            labels.append(case.label)
            changes += delivery.context != case.delivery.context
            row = {"id": case.label["id"], "question": case.query.question, "answer": case.label["answer"],
                   "category": case.label["category"], "contexts": {"allocation": delivery.context},
                   "context_tokens": {"allocation": delivery.tokens}, "complete": {"allocation": outcomes[-1]}}
            stream.write(json.dumps(row) + "\n")
    result = comparisons("evidence", outcomes, frozen, labels)
    result.update({"changed_contexts": changes, "max_context_tokens": max(tokens),
                   "mean_context_tokens": sum(tokens) / len(tokens), "assembly_ms": percentile(timing)})
    (output / "evidence.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--scored", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--allocate", action="store_true", help="evaluate the reservation on the same sources")
    args = parser.parse_args()
    encoding = tiktoken.get_encoding("o200k_base")

    def count(text):
        return len(encoding.encode_ordinary(text))

    if args.allocate:
        args.out.mkdir()
        for family in ("hotpot", "wiki"):
            result = evaluate(args.work / family, args.scored / family, args.out / family, count)
            print(family, result["count"], result["changed_contexts"], flush=True)
    else:
        results = {family: diagnose(args.work / family, args.scored / family, count) for family in ("hotpot", "wiki")}
        with args.out.open("x", encoding="utf-8") as stream:
            json.dump(results, stream, indent=2)
            stream.write("\n")
