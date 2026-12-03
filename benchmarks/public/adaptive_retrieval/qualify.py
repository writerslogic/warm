# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Check the native evidence API and profile the deployment without dense storage."""

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys
from time import perf_counter

from api import search_evidence
from corpus import Passage, Vectors
from dataset import load_rows, sha
from native import open_store
from routes import Titles, read_index


def lexical_store(source, target):
    target.mkdir()
    for name in ("inputs.json", "confirm-queries.jsonl", "confirm-labels.jsonl", "titles.zst", "adjacency.zst"):
        shutil.copyfile(source / name, target / name)
    (target / "vectors").mkdir()
    for path in (source / "vectors").iterdir():
        (target / "vectors" / path.name).symlink_to(path.resolve())
    rows = load_rows(source / "inventory.jsonl")
    start = perf_counter()
    with open_store(target, readonly=False) as store:
        for first in range(0, len(rows), 128):
            documents = []
            for row in rows[first:first + 128]:
                passage = Passage(row["title"], tuple(row["sentences"]))
                documents.append({
                    "id": row["id"], "text": passage.body, "version": row["id"],
                    "sourceUri": "urn:warm:evidence:" + row["id"], "chunkWords": 4096,
                    "overlapWords": 0, "titleWeight": 2,
                    "metadata": {"title": passage.title, "lengths": [len(s.encode()) for s in passage.sentences]},
                })
            if any(count != 1 for count in store.memorize_documents(documents)):
                raise ValueError("expected one chunk per source")
    return perf_counter() - start


def verify_api(work, contexts):
    expected = load_rows(contexts)
    aliases = Titles(read_index(work / "titles.zst"))
    vectors = Vectors(work / "vectors")
    checked = 0
    with open_store(work) as reader:
        for row in expected:
            result = search_evidence(reader, aliases, row["question"],
                                     lambda text: vectors.get(True, text).tolist())
            if result.context != row["contexts"]["planned_gap_lead"]:
                raise ValueError(f"API context differs on {row['id']}")
            sources = {key: reader.get_document(key) for key in {s.document_id for s in result.spans}}
            for span in result.spans:
                doc = sources[span.document_id]
                raw = doc["text"].encode()
                if not (span.version == doc["version"] and span.source_uri == doc["sourceUri"]
                        and span.text.encode() == raw[span.start_byte:span.end_byte]):
                    raise ValueError(f"API citation differs on {row['id']}")
                checked += 1
    return {"queries": len(expected), "verified_spans": checked, "context_cache_sha256": sha(contexts)}


def measure_lexical(work, build_seconds):
    output = work / "profile.json"
    runner = Path(__file__).with_name("run.py")
    subprocess.run([sys.executable, str(runner), "score", str(work), "--split", "confirm",
                    "--arms", "lexical_adjacency_lead", "--evict", "--out", str(output)], check=True)
    report = json.loads(output.read_text())
    report["build_seconds"] = build_seconds
    report["storage"]["query_model_bytes"] = 0
    report["storage"]["total_allocated_store_plus_index_and_model_bytes"] -= report["embedding"]["pack_bytes"]
    report["query_embeddings"] = "unused"
    output.write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True, dest="command")
    lexical = commands.add_parser("lexical")
    lexical.add_argument("source", type=Path)
    lexical.add_argument("target", type=Path)
    audit = commands.add_parser("citations")
    audit.add_argument("work", type=Path)
    audit.add_argument("contexts", type=Path)
    args = parser.parse_args()
    if args.command == "lexical":
        measure_lexical(args.target, lexical_store(args.source, args.target))
    else:
        print(json.dumps(verify_api(args.work, args.contexts), sort_keys=True))
