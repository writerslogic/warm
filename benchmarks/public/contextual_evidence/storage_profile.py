# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy==2.3.5", "pyarrow==23.0.1", "tiktoken==0.14.0", "zstandard==0.25.0"]
# ///
"""Prepare the WARM footprint probe and measure revision-archive updates."""

import argparse
import json
from pathlib import Path
import resource
from time import perf_counter_ns

import tiktoken

from archive import Change, RevisionArchive
from corpus import Passage, Vectors, cases, digest
from retrieve import percentile


def prepare(data, vectors, workspace):
    rows = list(cases(data, None, "dev"))
    workspace.mkdir(parents=True, exist_ok=True)
    with (workspace / "documents.jsonl").open("w") as stream:
        seen = set()
        for case in rows:
            for passage in case.passages:
                text = passage.body
                identity = digest(text)
                if identity in seen:
                    continue
                seen.add(identity)
                stream.write(json.dumps({"id": identity, "text": text,
                                         "embeddings": [vectors.get(False, text).tolist()]}) + "\n")
    with (workspace / "queries.jsonl").open("w") as stream:
        for case in rows:
            stream.write(json.dumps([case.question, vectors.get(True, case.question).tolist()]) + "\n")


def updates(data, path):
    rows = list(cases(data, None, "dev"))
    passages = {digest(p.body): p for case in rows for p in case.passages}
    source = list(passages.items())[:512]
    enc = tiktoken.get_encoding("o200k_base")
    database = RevisionArchive(path)
    start = perf_counter_ns()
    directory = database.write([Change(key, None, p) for key, p in source])
    ingested = (perf_counter_ns() - start) / 1e6
    update, delete, reopen = [], [], []
    for key, p in source[:32]:
        corrected = Passage(p.title, p.sentences + ("Correction: the report contains an unverified date.",))
        start = perf_counter_ns()
        directory[key] = database.write([Change(key, directory[key], corrected)])[key]
        update.append((perf_counter_ns() - start) / 1e6)
    for key, _ in source[32:64]:
        start = perf_counter_ns()
        database.write([Change(key, directory[key], None)])
        delete.append((perf_counter_ns() - start) / 1e6)
    for _ in range(3):
        start = perf_counter_ns()
        view = RevisionArchive(path).snapshot(enc)
        reopen.append((perf_counter_ns() - start) / 1e6)
        assert len(view.identity) == 480
    return {
        "documents_ingested": len(source), "ingest_ms": ingested,
        "persistent_bytes": path.stat().st_size, "update_ms": percentile(update),
        "delete_ms": percentile(delete), "reopen_and_build_ms": percentile(reopen),
        "peak_rss_kib": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("prepare", "archive"))
    parser.add_argument("--hotpot", type=Path, required=True)
    parser.add_argument("--vectors", type=Path)
    parser.add_argument("--dir", type=Path, required=True)
    opts = parser.parse_args()
    opts.dir.mkdir(parents=True, exist_ok=True)
    if opts.mode == "prepare":
        prepare(opts.hotpot, Vectors(opts.vectors), opts.dir)
    else:
        report = updates(opts.hotpot, opts.dir / "revisions.sqlite")
        (opts.dir / "archive-profile.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
