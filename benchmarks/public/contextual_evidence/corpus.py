# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Source-disjoint sampling and model cache for the evidence experiments."""

from dataclasses import dataclass
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import subprocess
from time import perf_counter
import unicodedata

import numpy as np
import pyarrow.parquet as pq


@dataclass(frozen=True)
class Passage:
    title: str
    sentences: tuple[str, ...]

    @property
    def body(self):
        return self.title + "\n" + " ".join(self.sentences)


@dataclass(frozen=True)
class Case:
    id: str
    question: str
    category: str
    passages: tuple[Passage, ...]
    gold: frozenset[tuple[int, int]]
    answer: str


def digest(text):
    return sha256(text.encode()).hexdigest()


def source_key(title):
    title = unicodedata.normalize("NFKC", title).casefold()
    return " ".join(re.findall(r"[^\W_]+", title))


def read_rows(path):
    table = pq.read_table(path)
    id_col = "_id" if "_id" in table.column_names else "id"
    return table.to_pylist(), id_col


def choose(rows, id_col, used, amount, salt):
    selected = []
    for row in sorted(rows, key=lambda r: digest(salt + r[id_col])):
        titles = {source_key(title) for title in row["context"]["title"]}
        if len(titles) == len(row["context"]["title"]) and used.isdisjoint(titles):
            used.update(titles)
            selected.append(row)
            if len(selected) == amount:
                return selected
    raise ValueError(f"only {len(selected)} eligible cases for {salt}")


def cases(hotpot, wiki, split):
    rows, id_col = read_rows(hotpot)
    old = sorted(rows, key=lambda r: digest("warm-evidence-v1:" + r[id_col]))[:240]
    chosen = old
    if split != "dev":
        # The earlier development set may share articles internally. All articles,
        # including distractors, are excluded from both confirmation cohorts.
        used = {source_key(title) for row in old for title in row["context"]["title"]}
        chosen = choose(rows, id_col, used, 240, "warm-contextual-v1:hotpot:")
        if split == "wiki":
            rows, id_col = read_rows(wiki)
            chosen = choose(rows, id_col, used, 240, "warm-contextual-v1:2wiki:")
    for row in chosen:
        ctx = row["context"]
        passages = tuple(
            Passage(title, tuple(s.strip() for s in parts))
            for title, parts in zip(ctx["title"], ctx["sentences"], strict=True)
        )
        facts = row["supporting_facts"]
        ids = {p.title: i for i, p in enumerate(passages)}
        if len(ids) != len(passages):
            raise ValueError(f"ambiguous source title in {row[id_col]}")
        gold = frozenset(
            (ids[title], n) for title, n in zip(facts["title"], facts["sent_id"], strict=True)
        )
        if not gold or any(n < 0 or n >= len(passages[i].sentences) for i, n in gold):
            raise ValueError(f"invalid evidence address in {row[id_col]}")
        yield Case(row[id_col], row["question"], row["type"], passages, gold, row["answer"])


def embedding_key(query, text):
    return digest(("query" if query else "passage") + "\0" + text)


class Vectors:
    def __init__(self, directory):
        self.keys = {}
        self.arrays = []
        self.bytes = 0
        for kind in ("passages", "queries"):
            ids = directory / f"{kind}.keys"
            data = directory / f"{kind}.f32"
            keys = ids.read_text().splitlines()
            matrix = np.memmap(data, dtype="<f4", mode="r").reshape(len(keys), -1)
            self.keys.update(zip(keys, ((len(self.arrays), i) for i in range(len(keys))), strict=True))
            self.arrays.append(matrix)
            self.bytes += ids.stat().st_size + data.stat().st_size

    def get(self, query, text):
        table, index = self.keys[embedding_key(query, text)]
        return self.arrays[table][index]


def embed(rows, output, executable, pack, threads, legacy=None):
    output.mkdir(parents=True, exist_ok=True)
    previous = {}
    if legacy:
        with legacy.open() as file:
            for line in file:
                row = json.loads(line)
                previous[row["key"]] = row["embedding"]
    vectors = {}
    for query, kind in ((False, "passages"), (True, "queries")):
        lines = {}
        for case in rows:
            for value in ([case.question] if query else [p.body for p in case.passages]):
                lines.setdefault(embedding_key(query, value), value)
        keys = list(lines)
        ids = output / f"{kind}.keys"
        raw = output / f"{kind}.f32"
        started = perf_counter()
        if legacy:
            np.asarray([previous[k] for k in keys], dtype="<f4").tofile(raw)
        else:
            input_path = output / f"{kind}.inputs.jsonl"
            try:
                input_path.write_text("".join(json.dumps(s) + "\n" for s in lines.values()))
                command = [
                    str(executable), "embed", "--input", str(input_path), "--json-lines",
                    "--threads", str(threads), "--max-length", "256", "--raw-out", str(raw),
                    "--timings",
                ]
                if query:
                    command.append("--query")
                subprocess.run(command, check=True, env={**os.environ, "WARM_EMBED_PACK": str(pack)})
            finally:
                input_path.unlink(missing_ok=True)
        if raw.stat().st_size != len(keys) * 384 * 4:
            raise ValueError("unexpected embedding cache size")
        ids.write_text("\n".join(keys) + "\n")
        vectors[kind] = {"rows": len(keys), "elapsed_s": perf_counter() - started}
    vectors["pack_bytes"] = pack.stat().st_size
    vectors["pack_sha256"] = sha256(pack.read_bytes()).hexdigest()
    vectors["legacy"] = bool(legacy)
    (output / "cost.json").write_text(json.dumps(vectors, indent=2) + "\n")
