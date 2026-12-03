# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Prepare fresh question cohorts and separate shared source inventories."""

import argparse
from collections import defaultdict
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "adaptive_retrieval"))

from dataset import make_vectors, sha, write_rows
from corpus import Passage, digest, read_rows, source_key
from native import build_store, open_store, passage_metadata
from routes import build_indexes, read_index


AMOUNT = 320
FILES = {
    "hotpot": "c20b638ca82b21d04fe12e14ff417ad05153d4d215a65de54497fca4e972f7c6",
    "wiki": "408e2dbb28edc6c8b9ca3ba0c94d4fc7bf17ffb923766593a3a7f546ab4cba59",
}
PACK = "6a1cc24734a57e4524ecdab1466b2c14535a059b393c76c418ca458ec29602dd"
RESULTS = Path(__file__).resolve().parents[2] / "results"


def retired_ids(family):
    contextual = RESULTS / "contextual_evidence_20261201"
    adaptive = RESULTS / "adaptive_retrieval_20261201"
    def load(path):
        return json.loads(path.read_text())

    ids = set(load(contextual / f"{family}-selection.json")["inputs"]["case_ids"])
    ids.update(load(contextual / "direct-route.json")[family]["case_ids"])
    ids.update(load(adaptive / f"{family}-confirmation.json")["case_ids"])
    if family == "hotpot":
        ids.update(load(adaptive / "diagnosis.json")["case_ids"])
    return ids


def support_titles(rows):
    return {source_key(title) for row in rows for title in row["supporting_facts"]["title"]}


def choose(family, table, id_col, retired, seen, partition):
    choices = []
    background = []
    salt = f"warm-bounded-evidence-{partition}:{family}:"
    for row in sorted(table, key=lambda r: digest(salt + r[id_col])):
        key = source_key(row["question"])
        if row[id_col] in retired or key in seen:
            continue
        seen.add(key)
        collection = choices if len(choices) < AMOUNT else background
        collection.append(row)
        if len(background) == AMOUNT:
            break
    if (len(choices), len(background)) != (AMOUNT, AMOUNT):
        raise ValueError(f"insufficient fresh rows for {family}")
    return choices, background


def write(family, file, work, id_col, chosen, background, retired, own_overlap, cross_overlap, partition):
    inventory, questions, labels = {}, [], []
    for is_query, group in ((True, chosen), (False, background)):
        for row in group:
            ids_by_title = defaultdict(dict)
            context = row["context"]
            for title, lines in zip(context["title"], context["sentences"], strict=True):
                p = Passage(title, tuple(s.strip() for s in lines))
                key = digest(json.dumps([p.title, p.sentences], ensure_ascii=False))[:24]
                inventory.setdefault(key, p)
                if is_query:
                    ids_by_title[title][key] = p
            if not is_query:
                continue
            evidence = []
            facts = row["supporting_facts"]
            for title, ordinal in zip(facts["title"], facts["sent_id"], strict=True):
                choices = sorted((key, ordinal) for key, p in ids_by_title[title].items()
                                 if 0 <= ordinal < len(p.sentences) and p.sentences[ordinal])
                if not choices:
                    raise ValueError(f"invalid evidence address in {row[id_col]}")
                evidence.append(choices)
            if not evidence:
                raise ValueError(f"no annotated positive evidence in {row[id_col]}")
            questions.append({"id": row[id_col], "question": row["question"]})
            labels.append({
                "id": row[id_col], "category": row["type"], "answer": row["answer"], "gold": evidence,
                "support_titles": sorted({source_key(title) for title in facts["title"]}),
            })
    work.mkdir(parents=True)
    inv = work / "inventory.jsonl"
    items = sorted(inventory.items())
    write_rows(inv, ({"id": key, "title": p.title, "sentences": p.sentences} for key, p in items))
    write_rows(work / "confirm-queries.jsonl", questions)
    write_rows(work / "confirm-labels.jsonl", labels)
    input_manifest = {
        "family": family, "input_sha256": sha(file), "inventory_sha256": sha(inv),
        "questions_sha256": sha(work / "confirm-queries.jsonl"),
        "labels_sha256": sha(work / "confirm-labels.jsonl"), "documents": len(inventory),
        "queries": len(questions), "background_rows": len(background), "retired_case_ids": len(retired),
        "supporting_titles": len(support_titles(chosen)),
        "shared_supporting_titles_with_retired": own_overlap,
        "shared_supporting_titles_with_other_confirmation": cross_overlap,
    }
    if partition != "confirm-v1":
        input_manifest["partition"] = partition
        input_manifest["retained_source_ranges"] = True
    (work / "inputs.json").write_text(json.dumps(input_manifest, sort_keys=True, indent=2) + "\n")
    return questions, items


def verify_store(work, expected, inventory):
    build_indexes(expected)
    for name in ("titles.zst", "adjacency.zst"):
        if read_index(work / name) != read_index(expected / name):
            raise ValueError(f"{work.name}/{name} differs from the verified source inventory")
    with open_store(work) as store:
        for ident, passage in inventory:
            hit = store.read_document_chunk(ident, 0)
            if hit is None:
                raise ValueError(f"verified source {ident} is missing from {work.name}")
            doc = hit["document"]
            text = passage.body.rstrip()
            if (doc["id"], doc["version"], doc["sourceUri"], doc["chunkCount"], doc["metadata"],
                    hit["startByte"], hit["endByte"], hit["text"]) != (
                ident, ident, "urn:warm:evidence:" + ident, 1, passage_metadata(passage, True),
                0, len(text.encode()), text,
            ):
                raise ValueError(f"retained source {ident} differs from the verified inventory")


def prepare(args, *, verify=False):
    if sha(args.pack) != PACK:
        raise ValueError("Granite pack does not match the frozen pack")
    tables, id_cols, prior, retired, seen = {}, {}, {}, {}, set()
    for family in FILES:
        file = getattr(args, family)
        if sha(file) != FILES[family]:
            raise ValueError(f"{family} corpus does not match its frozen digest")
        tables[family], id_cols[family] = read_rows(file)
        retired[family] = retired_ids(family)
        if args.partition != "confirm-v1":
            bounded = RESULTS / "bounded_evidence_20261202"
            scored = json.loads((bounded / f"{family}-comparison.json").read_text())
            development = json.loads((bounded / "development.json").read_text())[family]
            retired[family].update(scored["case_ids"])
            retired[family].update(development["reader_ceiling"]["case_ids"])
        prior[family] = [row for row in tables[family] if row[id_cols[family]] in retired[family]]
        seen.update(source_key(row["question"]) for row in prior[family])
    cohorts = {
        family: choose(family, tables[family], id_cols[family], retired[family], seen, args.partition)
        for family in FILES
    }
    cross_overlap = len(set.intersection(*(support_titles(chosen) for chosen, _ in cohorts.values())))
    for family, (chosen, background) in cohorts.items():
        work = args.work / family
        own_overlap = len(support_titles(chosen) & support_titles(prior[family]))
        if verify:
            with TemporaryDirectory() as directory:
                expected = Path(directory) / family
                _, inventory = write(family, getattr(args, family), expected, id_cols[family], chosen, background,
                                     retired[family], own_overlap, cross_overlap, args.partition)
                for name in ("inputs.json", "inventory.jsonl", "confirm-queries.jsonl", "confirm-labels.jsonl"):
                    if sha(work / name) != sha(expected / name):
                        raise ValueError(f"{family}/{name} does not match the frozen cohort")
                vector_cost = json.loads((work / "vectors/cost.json").read_text())
                if vector_cost["pack_sha256"] != PACK:
                    raise ValueError(f"{family} was prepared with a different embedding checkpoint")
                if args.partition != "confirm-v1":
                    verify_store(work, expected, inventory)
            continue
        questions, inventory = write(family, getattr(args, family), work, id_cols[family], chosen, background,
                                     retired[family], own_overlap, cross_overlap, args.partition)
        make_vectors(work, (p.body for _, p in inventory), (q["question"] for q in questions),
                     args.warm_embed, args.pack, args.threads)
        build_indexes(work)
        build_store(work, retain_ranges=args.partition != "confirm-v1")


def arguments(parser):
    parser.add_argument("--hotpot", type=Path, required=True)
    parser.add_argument("--wiki", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--pack", type=Path, required=True)
    parser.add_argument("--warm-embed", type=Path, required=True)
    parser.add_argument("--threads", type=int, default=8)
    parser.add_argument("--partition", choices=("confirm-v1", "public-api-v1"), default="confirm-v1")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    arguments(parser)
    prepare(parser.parse_args())
