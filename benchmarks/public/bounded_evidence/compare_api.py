# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Compare the installed evidence API with the frozen native retrieval controls."""

import argparse
from collections import Counter
from hashlib import sha256
import json
import os
from pathlib import Path
from shutil import copyfile
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
from time import perf_counter_ns

import tiktoken

from cohort import AMOUNT, PACK, RESULTS, prepare
from compare import ARMS, clusters, compact, compare, flags
from experiment import (
    CONTEXT_LIMIT, RANGE_MATCHED, CitedQuery, Vectors, allocated_store_bytes, complete, costs, extension,
    in_pool, load_rows, open_store, read_index, rss, selected_sentences, sha, validate, write_rows,
)
import writerslogic_warm as warm
from writerslogic_warm.evidence import _select, _source


PUBLIC_ARMS = ("public", "public_unindexed", "public_independent")
INCUMBENTS = (*ARMS, RANGE_MATCHED)
HISTORICAL = RESULTS / "bounded_evidence_20261202"


def measure_incumbents(work, output, args, *, profile=False):
    with tarfile.open(HISTORICAL / "development-selectors.tar.gz") as archive:
        selector = archive.extractfile("v11/evidence.py").read()
    expected = (RESULTS / "evidence_assembly_20261202/incumbent.sha256").read_text().split()[0]
    if sha256(selector).hexdigest() != expected:
        raise ValueError("the frozen V11 executable differs from the incumbent manifest")
    with TemporaryDirectory(prefix="warm-frozen-selector-") as directory:
        module = Path(directory) / "writerslogic_warm"
        module.mkdir()
        (module / "__init__.py").write_text("from .writerslogic_warm import *\n", encoding="utf-8")
        (module / "evidence.py").write_bytes(selector)
        if not profile:
            copyfile(Path(warm.evidence.__file__), module / "_matched_ranges.py")
        native = extension()
        copyfile(native, module / native.name)
        env = {**os.environ, "PYTHONPATH": directory}
        command = [sys.executable, str(Path(__file__).with_name("experiment.py")), str(work), str(output),
                   "--split", "confirm"]
        command.extend(("--profile", "--arms", "planned_gap_lead") if profile else
                       ("--diagnose", "--arms", ",".join(INCUMBENTS)))
        if args.pack:
            command.extend(("--pack", str(args.pack)))
        if args.take:
            command.extend(("--take", str(args.take)))
        subprocess.run(command, env=env, check=True)
    return expected


def public_rows(work, args, *, profile=False):
    encoding = tiktoken.get_encoding("o200k_base")

    def count(text):
        return len(encoding.encode_ordinary(text))

    directory = read_index(work / "titles.zst")
    questions = load_rows(work / "confirm-queries.jsonl")
    if args.take:
        questions = questions[:args.take]
    if not questions or any(set(row) != {"id", "question"} for row in questions):
        raise ValueError("retrieval inputs must contain only question and ID")
    begin = perf_counter_ns()
    if args.pack:
        embed = warm.Embedder(str(args.pack), max_length=256, threads=2, offline=True).embed_query
    else:
        vectors = Vectors(work / "vectors")
        embed = lambda text: vectors.get(True, text).tolist()
    models_ms = (perf_counter_ns() - begin) / 1e6
    begin = perf_counter_ns()
    store = open_store(work)
    open_ms = (perf_counter_ns() - begin) / 1e6
    cases = []
    routes = (("public", directory),) if profile else (("public", directory), ("public_unindexed", None))
    with store:
        for index, row in enumerate(questions):
            question = row["question"]
            begin = perf_counter_ns()
            options = {"embedding": embed(question), "fusion": "rrf"}
            embedding_ms = (perf_counter_ns() - begin) / 1e6
            measurements = {}
            for arm, lookup in routes:
                begin = perf_counter_ns()
                acquired = warm.acquire_evidence_candidates(store, question, options=options, title_index=lookup)
                retrieved = perf_counter_ns()
                delivery = warm.select_evidence(question, acquired.hits, count_tokens=count, max_tokens=CONTEXT_LIMIT)
                assembled = perf_counter_ns()
                timers = {"retrieval_ms": (retrieved - begin) / 1e6, "embed_ms": embedding_ms}
                if profile:
                    assembly_ms = (assembled - retrieved) / 1e6
                    measurements[arm] = {
                        **timers, "assembly_ms": assembly_ms, "total_ms": sum(timers.values()) + assembly_ms,
                        "reads": acquired.materializations, "source_bytes": acquired.source_bytes,
                        "searches": acquired.searches, "embeddings": 1, "tokens": delivery.tokens,
                    }
                    continue
                if index == 0 and delivery != warm.search_evidence(store, question, count_tokens=count,
                                                                  options=options, title_index=lookup):
                    raise ValueError("public convenience and split evidence entry points differ")
                query = CitedQuery(store, question, None)
                order = tuple(query.record(hit, "documentId") for hit in acquired.hits)
                measurements[arm] = (acquired, query, order, delivery, timers, (assembled - retrieved) / 1e6)
                if arm == "public":
                    begin = perf_counter_ns()
                    independent = _select(question, tuple(_source(hit, question=question) for hit in acquired.hits),
                                          count, CONTEXT_LIMIT, None, joint=False)
                    measurements["public_independent"] = (acquired, query, order, independent, timers,
                                                          (perf_counter_ns() - begin) / 1e6)
            cases.append((row, measurements))
    return cases, {"store_open_ms": open_ms, "embedding_load_ms": models_ms, "memory": rss()}


def profile_public(work, output, args):
    cases, process = public_rows(work, args, profile=True)
    storage = allocated_store_bytes(work / "store")
    module = Path(warm.__file__).parent
    storage.update({
        "title_index_bytes": (work / "titles.zst").stat().st_size,
        "embedding_pack_bytes": args.pack.stat().st_size,
        "python_pipeline_bytes": sum((module / name).stat().st_size for name in ("_acquisition.py", "evidence.py")),
    })
    storage["total_bytes"] = sum(storage[key] for key in (
        "allocated_bytes", "title_index_bytes", "embedding_pack_bytes", "python_pipeline_bytes",
    ))
    output.write_text(json.dumps({"process": process, "storage": storage,
                                  "costs": costs([row["public"] for _, row in cases])}, indent=2) + "\n")


def isolate_profiles(work, output, args):
    measure_incumbents(work, output / "reference-before", args, profile=True)
    result = output / "public-profile.json"
    subprocess.run([sys.executable, __file__, str(work), str(result), "--flan", str(args.flan),
                    "--pack", str(args.pack), "--profile-public"], check=True)
    measure_incumbents(work, output / "reference-after", args, profile=True)
    return {"public": json.loads(result.read_text()), **{
        name: json.loads((output / name / "retrieval.json").read_text())
        for name in ("reference-before", "reference-after")
    }}


def resource_gates(family, profiles):
    frozen = json.loads((RESULTS / "evidence_assembly_20261202/live-profiles.json").read_text())
    original = frozen["families"][family]["planner"]
    public = profiles["public"]
    references = [original, profiles["reference-before"], profiles["reference-after"]]
    baseline_p95 = [ref["arms"]["planned_gap_lead"]["total_ms"]["p95"] for ref in references]
    return {
        "original_latency_p95_ms": baseline_p95[0],
        "bracket_latency_p95_ms": baseline_p95[1:],
        "passed": {
            "latency": public["costs"]["total_ms"]["p95"] <= baseline_p95[0] + 5.0,
            "rss": public["process"]["memory"]["VmHWM_kib"] <= original["rss_after"]["VmHWM_kib"] + 32 * 1024,
            "storage": public["storage"]["total_bytes"] <= original["storage"]["total_bytes"] + 1024 * 1024,
        },
    }


def strata(pairs, outcomes, public_arms):
    groups = {
        "original_title_pair": [i for i, p in enumerate(pairs) if p["routing"]["pair"]],
        "incorrect_title_pair": [i for i, p in enumerate(pairs) if p["routing"]["pair_missing_support"]],
        "ambiguous_title": [i for i, p in enumerate(pairs) if p["routing"]["ambiguous"]],
        "negative_answer": [i for i, p in enumerate(pairs) if p["negative_answer"]],
    }
    for i, pair in enumerate(pairs):
        groups.setdefault("category:" + pair["category"], []).append(i)
        actual = pair["arms"]["public"]
        if actual["title_anchors"]:
            groups.setdefault("public_exact_title", []).append(i)
        if actual["closed_by_bridge"]:
            group = "public_bridge_close_complete" if actual["delivery_pool_complete"] else "incorrect_public_bridge_close"
            groups.setdefault(group, []).append(i)
        for arm in public_arms:
            groups.setdefault(arm + ":" + pair["arms"][arm]["route"], []).append(i)
    return {name: {"cases": len(indices), "arms": {
        arm: {
            "evidence": int(sum(outcomes["evidence"][arm][i] for i in indices)),
            "answer": int(sum(outcomes["answer"][arm][i] for i in indices)),
            "complete_candidates": sum(pairs[i]["arms"][arm]["candidate_complete"] for i in indices),
        }
        for arm in outcomes["evidence"]
    }} for name, indices in groups.items()}


def compare_family(work, output, args):
    manifest = json.loads((work / "inputs.json").read_text())
    for name, field in (("confirm-queries.jsonl", "questions_sha256"), ("confirm-labels.jsonl", "labels_sha256"),
                        ("inventory.jsonl", "inventory_sha256")):
        if sha(work / name) != manifest[field]:
            raise ValueError(f"{work.name} {name} differs from its input manifest")
    if json.loads((work / "vectors/cost.json").read_text())["pack_sha256"] != PACK:
        raise ValueError("cached vectors do not identify the frozen embedding pack")
    cases, process = public_rows(work, args)
    names = (*INCUMBENTS, *PUBLIC_ARMS)
    incumbent = output / "incumbents"
    selector_digest = measure_incumbents(work, incumbent, args)
    contexts = load_rows(incumbent / "contexts.jsonl")
    pairs = load_rows(incumbent / "pairs.jsonl")
    labels = load_rows(work / "confirm-labels.jsonl")[:len(cases)]
    encoding = tiktoken.get_encoding("o200k_base")
    for (query, records), context, pair, label in zip(cases, contexts, pairs, labels, strict=True):
        if not query["id"] == context["id"] == pair["id"] == label["id"]:
            raise ValueError("the paired order differs across arms")
        for arm, (result, cited, order, delivery, timers, assembly_ms) in records.items():
            selected = selected_sentences(cited, delivery.spans)
            tokens = validate(query["question"], result.materialized_ids, order, delivery.context, selected,
                              encoding, result.materializations, result.searches, 1)
            gold = label["gold"]
            if tokens != delivery.tokens:
                raise ValueError("delivery reported a different context token count")
            match = complete(gold, selected)
            context["contexts"][arm] = delivery.context
            context["context_tokens"][arm] = tokens
            context["complete"][arm] = match
            pair["arms"][arm] = {
                "complete": match, "candidate_complete": in_pool(gold, result.materialized_ids),
                "delivery_pool_complete": in_pool(gold, order),
                "pool": result.materialized_ids, "order": order, "route": delivery.route,
                "reads": result.materializations, "source_bytes": result.source_bytes, "searches": result.searches,
                "verified_bridges": result.verified_bridges, "tokens": tokens, "embeddings": 1,
                "title_anchors": result.title_anchors, "closed_by_bridge": result.closed_by_bridge,
                "model_calls": int(args.pack is not None),
                **timers, "assembly_ms": assembly_ms, "total_ms": sum(timers.values()) + assembly_ms,
            }
    write_rows(output / "contexts.jsonl", contexts)
    write_rows(output / "pairs.jsonl", pairs)
    from reader import read

    reader = read(output / "contexts.jsonl", output / "reader.json", args.flan, names, args.reader_threads)
    groups = clusters(labels)
    outcomes = {
        "evidence": {arm: [p["arms"][arm]["complete"] for p in pairs] for arm in names},
        "answer": {arm: flags(reader["arms"][arm], len(pairs)) for arm in names},
    }
    module = Path(warm.__file__).parent
    summary = {"input": manifest, "process": process, "native_sha256": sha(extension()),
               "incumbent_selector_sha256": selector_digest, "query_pack_sha256": PACK,
               "public_code_sha256": {name: sha(module / name) for name in ("evidence.py", "_acquisition.py")},
               "query_embedding_mode": "live" if args.pack else "cached",
               "cases": [p["id"] for p in pairs], "comparisons": {}, "public_costs": {}, "primary": {}}
    summary["public_shared_live_embedding_calls"] = len(pairs) if args.pack else 0
    summary["candidate_ceiling_work"] = json.loads((incumbent / "retrieval.json").read_text())["candidate_ceiling_work"]
    summary["strata"] = strata(pairs, outcomes, PUBLIC_ARMS)
    for metric, arms in outcomes.items():
        against = {arm: compare(arms["public"], values, groups) for arm, values in arms.items() if arm != "public"}
        reference = max(INCUMBENTS, key=lambda arm: (sum(arms[arm]), -against[arm]["bootstrap_95_pp"][0]))
        incumbent_count, public_count = int(sum(arms[reference])), int(sum(arms["public"]))
        summary["primary"][metric] = {"arm": reference, "incumbent": incumbent_count, "public": public_count,
                                      **against[reference]}
        summary["comparisons"][metric] = {
            "outcomes": {arm: {"count": int(sum(values)), "bits": compact(values)} for arm, values in arms.items()},
            "public_vs": against,
        }
    evidence = summary["primary"]["evidence"]
    failures = len(pairs) - evidence["incumbent"]
    if failures:
        evidence["relative_failure_reduction"] = (evidence["public"] - evidence["incumbent"]) / failures
    original = json.loads((HISTORICAL / f"{work.name}-comparison.json").read_text())
    previously_scored = set(original["case_ids"]) & set(summary["cases"])
    gates = {
        "unused_cases": args.partition_verified and not previously_scored and len(pairs) == AMOUNT,
        "failure_reduction": evidence.get("relative_failure_reduction", 0.0) >= 0.25,
        "answer_delta": summary["primary"]["answer"]["delta_pp"] >= 5.0,
        "paired_intervals": all(result["bootstrap_95_pp"][0] > 0 for result in summary["primary"].values()),
    }
    summary["previously_scored_cases"] = len(previously_scored)
    for arm in PUBLIC_ARMS:
        records = [p["arms"][arm] for p in pairs]
        summary["public_costs"][arm] = {**costs(records), "routes": Counter(r["route"] for r in records)}
    if args.profiles:
        summary["isolated_profiles"] = isolate_profiles(work, output, args)
        summary["resource_reference"] = resource_gates(work.name, summary["isolated_profiles"])
        gates.update(summary["resource_reference"]["passed"])
    else:
        gates["isolated_profiles"] = False
    summary["gates"] = gates
    summary["passed"] = all(gates.values())
    (output / "comparison.json").write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")


def main(args):
    if args.take is not None and args.take <= 0:
        raise ValueError("the development prefix must contain at least one query")
    if (args.profiles or args.profile_public) and (args.pack is None or args.take is not None):
        raise ValueError("isolated profiles require a live embedding pack and a full cohort")
    if args.pack is not None and sha(args.pack) != PACK:
        raise ValueError("embedding pack differs from the frozen model")
    if args.profile_public:
        profile_public(args.work, args.out, args)
        return
    args.partition_verified = False
    if args.source_hotpot or args.source_wiki:
        if not (args.source_hotpot and args.source_wiki and args.pack) or args.take is not None:
            raise ValueError("partition verification needs both source corpora, the embedding pack and all queries")
        prepare(argparse.Namespace(work=args.work, hotpot=args.source_hotpot, wiki=args.source_wiki,
                                   pack=args.pack, partition="public-api-v1"), verify=True)
        args.partition_verified = True
    manifest = RESULTS / "adaptive_retrieval_20261201/hotpot-reader.json"
    model = json.loads(manifest.read_text())["model"]["files"]
    if set(model) != {p.name for p in args.flan.iterdir() if p.is_file()}:
        raise ValueError("unexpected files in the fixed reader checkpoint")
    if any(sha(args.flan / filename) != entry["sha256"] for filename, entry in model.items()):
        raise ValueError("reader checkpoint differs from the frozen model")
    args.out.mkdir(parents=True)
    for family in ("hotpot", "wiki"):
        compare_family(args.work / family, args.out / family, args)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path, help="directory of prepared HotpotQA and 2Wiki inventories")
    parser.add_argument("out", type=Path)
    parser.add_argument("--flan", type=Path, required=True)
    parser.add_argument("--pack", type=Path, help="compute and charge live Granite embeddings")
    parser.add_argument("--source-hotpot", type=Path, help="verify the held-out partition against the pinned HotpotQA corpus")
    parser.add_argument("--source-wiki", type=Path, help="verify the held-out partition against the pinned 2Wiki corpus")
    parser.add_argument("--take", type=int, help="development smoke prefix with no quality claim")
    parser.add_argument("--profiles", action="store_true", help="measure live resource costs in isolated processes")
    parser.add_argument("--profile-public", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--reader-threads", type=int, default=2)
    main(parser.parse_args())
