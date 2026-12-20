# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Check exact dictionary-compressed lexical storage on the confirmation inventories."""

import argparse
from collections import Counter
import json
from pathlib import Path
import subprocess

from experiment import load_rows, sha, warm, write_rows


def search(work, style, queries, titles):
    with warm.Warm.open_read_only(1024, str(work / style)) as store:
        for question in queries:
            rows = store.search_documents(question, {"k": 12, "candidateLimit": 64, "semanticWeight": 0})
            for hit in rows:
                assert hit["documentId"] in titles
            yield rows


def main(args):
    from cohort import FILES

    args.out.mkdir(parents=True, exist_ok=False)
    for family in FILES:
        corpus = args.work / family
        folder = args.out / family
        folder.mkdir()
        rows = load_rows(corpus / "inventory.jsonl")
        queries = [row["question"] for row in load_rows(corpus / "confirm-queries.jsonl")]
        corpus_file, queries_file = folder / "documents.jsonl", folder / "queries.jsonl"
        write_rows(corpus_file, ({
            "id": row["id"], "version": row["id"], "sourceUri": "urn:warm:evidence:" + row["id"],
            "text": row["title"] + "\n" + " ".join(row["sentences"]), "titleWeight": 2,
            "metadata": {"title": row["title"], "lengths": [len(s.encode()) for s in row["sentences"]]},
        } for row in rows))
        write_rows(queries_file, ((query, []) for query in queries))
        profiles = {}
        for style in ("plain", "lz4"):
            data = subprocess.check_output([str(args.profiler), str(corpus_file), str(queries_file),
                                            str(folder / style), style], text=True)
            values = json.loads(data)
            values["allocated_store_bytes"] = sum(pair[1] for pair in values["after_compaction"].values())
            profiles[style] = values
        keys = {r["id"] for r in rows}
        same = Counter(a == b for a, b in zip(search(folder, "plain", queries, keys),
                                              search(folder, "lz4", queries, keys), strict=True))
        if same[False]:
            raise ValueError(f"{family} compression changed {same[False]} exact lexical rankings")
        result = {
            "exact_rankings": same[True], "case_count": len(queries), "profiler_sha256": sha(args.profiler),
            "source_inventory_sha256": sha(corpus / "inventory.jsonl"),
            "title_index_bytes": (corpus / "titles.zst").stat().st_size,
            "adjacency_index_bytes": (corpus / "adjacency.zst").stat().st_size,
            "profiles": profiles,
        }
        (folder / "storage.json").write_text(json.dumps(result, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--profiler", type=Path, required=True)
    main(parser.parse_args())
