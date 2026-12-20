# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Build one shared passage inventory per corpus and isolate grading labels."""

import argparse
from hashlib import file_digest
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from time import perf_counter

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "contextual_evidence"))

from corpus import Passage, digest, embedding_key, read_rows, source_key


def sha(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def write_rows(path, rows):
    with path.open("w", encoding="utf-8") as stream:
        for row in rows:
            stream.write(json.dumps(row, ensure_ascii=False) + "\n")


def load_rows(path):
    with path.open(encoding="utf-8") as stream:
        return [json.loads(line) for line in stream]


def previous_ids(results, name):
    artifact = results / "contextual_evidence_20261201"
    previous = json.loads((artifact / f"{name}-selection.json").read_text())
    direct = json.loads((artifact / "direct-route.json").read_text())
    return set(previous["inputs"]["case_ids"]) | set(direct[name]["case_ids"])


def make_vectors(work, documents, questions, executable, pack, threads):
    output = work / "vectors"
    output.mkdir(exist_ok=True)
    cost = {"pack_sha256": sha(pack), "pack_bytes": pack.stat().st_size, "threads": threads}
    inputs = output / "batch.jsonl"
    batch = output / "batch.f32"
    for query, kind, texts in ((False, "passages", documents), (True, "queries", questions)):
        texts = list(dict.fromkeys(texts))
        start = perf_counter()
        with (output / f"{kind}.f32").open("wb") as joined:
            for offset in range(0, len(texts), 2048):
                rows = texts[offset:offset + 2048]
                write_rows(inputs, rows)
                command = [str(executable), "embed", "--input", str(inputs), "--json-lines",
                           "--threads", str(threads), "--max-length", "256", "--raw-out", str(batch), "--timings"]
                if query:
                    command.append("--query")
                subprocess.run(command, check=True, env={**os.environ, "WARM_EMBED_PACK": str(pack)})
                if batch.stat().st_size != len(rows) * 384 * 4:
                    raise ValueError("unexpected embedding output size")
                with batch.open("rb") as stream:
                    shutil.copyfileobj(stream, joined)
        (output / f"{kind}.keys").write_text("".join(embedding_key(query, t) + "\n" for t in texts))
        cost[kind] = {"rows": len(texts), "elapsed_s": perf_counter() - start}
    inputs.unlink()
    batch.unlink()
    (output / "cost.json").write_text(json.dumps(cost, indent=2) + "\n")


def prepare(args):
    rows, id_col = read_rows(args.data)
    retired = previous_ids(args.results, args.corpus)
    dev = []
    if args.corpus == "hotpot":
        dev = sorted(rows, key=lambda r: digest("warm-evidence-v1:" + r[id_col]))[:240]
        retired.update(r[id_col] for r in dev)
    seen_questions = {source_key(r["question"]) for r in rows if r[id_col] in retired}
    ordered = sorted(rows, key=lambda r: digest(f"warm-adaptive-aq1:{args.corpus}:" + r[id_col]))
    confirm = []
    for row in ordered:
        normalized = source_key(row["question"])
        if row[id_col] in retired or normalized in seen_questions:
            continue
        confirm.append(row)
        seen_questions.add(normalized)
        if len(confirm) == 320:
            break
    if len(confirm) != 320:
        raise ValueError("confirmation sample is incomplete")
    sampled = retired | {r[id_col] for r in confirm}
    background = [r for r in ordered if r[id_col] not in sampled][:320]

    documents = {}
    questions = {"dev": [], "confirm": []}
    labels = {"dev": [], "confirm": []}
    for split, group in (("dev", dev), ("confirm", confirm), ("background", background)):
        for row in group:
            by_title = {}
            context = row["context"]
            for title, parts in zip(context["title"], context["sentences"], strict=True):
                sentences = tuple(s.strip() for s in parts)
                passage = Passage(title, sentences)
                document_id = digest(json.dumps([title, sentences], ensure_ascii=False))[:24]
                documents.setdefault(document_id, passage)
                by_title.setdefault(title, {})[document_id] = sentences
            if split == "background":
                continue
            facts = row["supporting_facts"]
            evidence = []
            for title, number in zip(facts["title"], facts["sent_id"], strict=True):
                evidence.append(sorted(
                    (key, number) for key, sentences in by_title.get(title, {}).items()
                    if 0 <= number < len(sentences) and sentences[number]
                ))
            if not evidence or any(not choices for choices in evidence):
                raise ValueError(f"invalid evidence address in {row[id_col]}")
            questions[split].append({"id": row[id_col], "question": row["question"]})
            labels[split].append({
                "id": row[id_col], "category": row["type"], "answer": row["answer"], "gold": evidence,
            })
    args.work.mkdir(parents=True, exist_ok=True)
    inventory = sorted(documents.items())
    out = args.work / "inventory.jsonl"
    write_rows(out, ({"id": key, "title": p.title, "sentences": p.sentences} for key, p in inventory))
    for split in questions:
        if questions[split]:
            write_rows(args.work / f"{split}-queries.jsonl", questions[split])
            write_rows(args.work / f"{split}-labels.jsonl", labels[split])
    (args.work / "inputs.json").write_text(json.dumps({
        "source_sha256": sha(args.data), "inventory_sha256": sha(out), "documents": len(documents),
        "normalized_titles": len({source_key(p.title) for p in documents.values()}),
        "background_rows": len(background), "sampler": "warm-adaptive-aq1",
        "cases": {k: len(v) for k, v in questions.items()},
    }, indent=2) + "\n")

    all_queries = questions["dev"] + questions["confirm"]
    make_vectors(args.work, (p.body for _, p in inventory), (r["question"] for r in all_queries),
                 args.warm_embed, args.pack, args.threads)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("corpus", choices=("hotpot", "wiki"))
    parser.add_argument("data", type=Path)
    parser.add_argument("work", type=Path)
    parser.add_argument("--results", type=Path, default=Path("benchmarks/results"))
    parser.add_argument("--warm-embed", type=Path, required=True)
    parser.add_argument("--pack", type=Path, required=True)
    parser.add_argument("--threads", type=int, default=4)
    prepare(parser.parse_args())
