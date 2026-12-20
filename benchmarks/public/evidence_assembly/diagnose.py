# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Separate evidence coverage from presentation on a previously scored cohort."""

import argparse
from collections import Counter, defaultdict
import cProfile
from hashlib import sha256
import json
from pathlib import Path
import pstats
import sys

import tiktoken

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bounded_evidence"))

from compare import compare, flags
from experiment import CitedQuery, candidate_hits, load_rows, open_store, oracle, sha, write_rows
from writerslogic_warm import evidence
from writerslogic_warm.evidence import _Selector, _source


def verify_incumbent():
    manifest = Path(__file__).resolve().parents[2] / "results/evidence_assembly_20261202/incumbent.sha256"
    expected = manifest.read_text().splitlines()[0].split()[0]
    if sha(Path(evidence.__file__)) != expected:
        raise ValueError("load the frozen V11 evidence module before replaying")
    return expected


def blocks(sources, spans):
    by_id = {s.units[0].document_id: s.title for s in sources}
    grouped = defaultdict(list)
    for span in spans:
        grouped[span.document_id].append(span.text)
    return by_id, grouped


def compact(titles, grouped, order):
    paragraphs = []
    for doc in order:
        title, excerpts = titles[doc], grouped[doc]
        after_title = excerpts[0][len(title):len(title) + 1]
        lead_names_source = excerpts[0].startswith(title) and after_title in (" ", ",", ".", ":")
        prefix = "" if lead_names_source else title + ": "
        paragraphs.append(prefix + " ".join(excerpts))
    return "\n\n".join(paragraphs) + "\n" if paragraphs else ""


def render(selector, order, delivered, count, budget):
    titles, grouped = blocks(selector.sources, delivered.spans)
    compacted = compact(titles, grouped, grouped)
    preferred = sorted(grouped, key=lambda key: key in order)
    focused = compact(titles, grouped, preferred)
    return {
        "compact": compacted if count(compacted) <= budget else delivered.context,
        "focused": focused if count(focused) <= budget else delivered.context,
    }


def probe(args):
    from reader import read

    verify_incumbent()
    inputs = args.work / "fresh-confirm" / args.family
    results = args.work / "confirmation" / args.family
    cases = load_rows(results / "score/contexts.jsonl")
    pairs = load_rows(results / "score/pairs.jsonl")
    original_reader = json.loads((results / "reader.json").read_text())
    exact = dict(zip(original_reader["case_ids"], flags(original_reader["arms"]["joint"], len(cases)), strict=True))
    ids = sorted(exact, key=lambda ident: sha256(("warm-assembly-diagnosis:" + ident).encode()).digest())[:args.take]
    selected = set(ids)
    args.out.mkdir(parents=True, exist_ok=False)
    enc = tiktoken.get_encoding("o200k_base")
    count = lambda text: len(enc.encode_ordinary(text))
    profile = cProfile.Profile()
    rows = []
    attempted = Counter()
    before = {}
    with open_store(inputs) as store:
        for row, pair in zip(cases, pairs, strict=True):
            if row["id"] != pair["id"]:
                raise ValueError("cached inputs disagree")
            if row["id"] not in selected:
                continue
            order = pair["arms"]["joint"]["order"]
            query = CitedQuery(store, row["question"], None)
            query.fetch(order)
            hits, ranges = candidate_hits(query, order)
            sources = tuple(_source(hit, segments) for hit, segments in zip(hits, ranges, strict=True) if segments)
            profile.enable()
            selector = _Selector(row["question"], sources, count, 256)
            route = selector.start(True)
            seed_docs = {selector.sources[doc].units[0].document_id for doc in selector.groups}
            added = list(selector.fill())
            output = selector.render(route)
            while output.tokens > 256 and added:
                for unit in added.pop():
                    ordinals = selector.groups[unit.source]
                    ordinals.remove(unit.ordinal)
                    if not ordinals:
                        del selector.groups[unit.source]
                output = selector.render(route)
            profile.disable()
            context = row["contexts"]["joint"]
            if output.context != context:
                raise ValueError(f"cached joint output differs for {row['id']}")
            plain = render(selector, seed_docs, output, count, 256)
            observed = {"joint": context, **plain}
            for name, text in plain.items():
                attempted[name] += (text != context)
            before[row["id"]] = pair["arms"]["joint"]
            rows.append({"id": row["id"], "question": row["question"], "contexts": observed,
                         "complete": {name: row["complete"]["joint"] for name in observed},
                         "context_tokens": {name: count(value) for name, value in observed.items()}})
    profile.dump_stats(str(args.out / "assembly.prof"))
    with (args.out / "profile.txt").open("w", encoding="utf-8") as profile_report:
        pstats.Stats(profile, stream=profile_report).strip_dirs().sort_stats("cumulative").print_stats(25)
    labels = {row["id"]: row for row in load_rows(inputs / "confirm-labels.jsonl")}
    inventory = {r["id"]: r for r in load_rows(inputs / "inventory.jsonl")}
    loss = Counter()
    for row in rows:
        label = labels[row["id"]]
        trace = before[row["id"]]
        row["answer"], row["category"] = label["answer"], label["category"]
        gold, tokens, _ = oracle(label["gold"], inventory, enc)
        fits = tokens <= 256
        complete = row["complete"]["joint"]
        row["contexts"]["gold"] = gold if fits else row["contexts"]["joint"]
        row["context_tokens"]["gold"] = tokens if fits else row["context_tokens"]["joint"]
        row["complete"]["gold"] = fits or complete
        row["gold_fits"] = fits
        row["all_sources_available"] = trace["delivery_pool_complete"]
        loss["exact_support_fits"] += fits
        if complete:
            loss["complete_and_reader_missed"] += not exact[row["id"]]
        elif not trace["candidate_complete"]:
            loss["missing_required_read"] += 1
        elif not trace["delivery_pool_complete"]:
            loss["missing_required_candidate"] += 1
        elif fits:
            loss["feasible_support_left_out"] += 1
        else:
            loss["oversized_gold"] += 1
    write_rows(args.out / "contexts.jsonl", rows)
    print(args.family, "prepared", len(rows), dict(loss), flush=True)
    result = read(args.out / "contexts.jsonl", args.out / "reader.json", args.flan,
                  ("joint", "compact", "focused", "gold"), args.threads)
    groups = tuple([i] for i in range(len(rows)))
    base = flags(result["arms"]["joint"], len(rows))
    if list(base) != [exact[row["id"]] for row in rows]:
        raise ValueError("diagnostic replay changed the frozen reader")
    summary = {
        "cases": len(rows), "case_ids": [row["id"] for row in rows], "diagnosis": loss,
        "arms": {name: {"exact": arm["exact"], "f1": arm["mean_f1"],
                        "tokens": arm["mean_evidence_tokens"],
                        **compare(flags(arm, len(rows)), base, groups)}
                 for name, arm in result["arms"].items()},
        "rewritten_contexts": attempted,
        "gold_reading": gold_reading(rows, base, flags(result["arms"]["gold"], len(rows))),
    }
    (args.out / "diagnosis.json").write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
    print(args.family, {a: v["exact"] for a, v in summary["arms"].items()}, flush=True)


def gold_reading(rows, base, gold):
    groups = defaultdict(Counter)
    for row, prior, oracle_correct in zip(rows, base, gold, strict=True):
        if not row["gold_fits"]:
            continue
        stage = ("complete" if row["complete"]["joint"] else
                 "incomplete_with_sources" if row["all_sources_available"] else "source_missing")
        group = groups[stage]
        group["cases"] += 1
        group["prior_correct"] += int(prior)
        group["gold_correct"] += int(oracle_correct)
        group["corrected"] += int(oracle_correct and not prior)
        group["lost"] += int(prior and not oracle_correct)
    return groups


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("family", choices=("hotpot", "wiki"))
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--flan", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--take", type=int, default=96)
    parser.add_argument("--threads", type=int, default=4)
    probe(parser.parse_args())
