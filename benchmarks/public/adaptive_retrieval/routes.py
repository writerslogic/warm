# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Shared exact title lookup and a compressed, directed adjacency control."""

from collections import defaultdict
import json
import re
from time import perf_counter_ns

from dataset import load_rows
from corpus import source_key
from evidence import PACK, STOP, UNPACK, WORD


TITLE_WORDS = 12
MAX_ANCHORS = 2
PAIR_CUE = re.compile(r"\b(and|both|or|than|versus|older|earlier|later)\b", re.IGNORECASE)
DISAMBIGUATOR = re.compile(r"\s+\([^()]+\)$")


def write_index(path, payload):
    path.write_bytes(PACK.compress(json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode()))


def read_index(path):
    return json.loads(UNPACK.decompress(path.read_bytes()))


class Titles:
    def __init__(self, aliases):
        self.aliases = {tuple(k.split()): tuple(v) for k, v in aliases.items()}
        self.lengths = sorted({len(k) for k in self.aliases}, reverse=True)

    def matches(self, text):
        """All exact, maximal, non-overlapping spans, including ambiguous aliases."""
        raw = [match[0] for match in WORD.finditer(text)]
        words = tuple(part for w in raw for part in source_key(w).split())
        if len(raw) != len(words):
            raw = words
        out = []
        offset = 0
        while offset < len(words):
            for size in self.lengths:
                key = words[offset:offset + size]
                if len(key) != size or (size == 1 and (key[0] in STOP or not raw[offset][0].isupper())):
                    continue
                ids = self.aliases.get(key)
                if ids:
                    out.append((key, ids))
                    offset += size
                    break
            else:
                offset += 1
        return out

    def query(self, text):
        matches = self.matches(text)
        exact = list(dict.fromkeys(ids[0] for _, ids in matches if len(ids) == 1))
        direct = len(exact) == 2 and all(len(alias) >= 2 and len(ids) == 1 for alias, ids in matches)
        return matches, exact[:MAX_ANCHORS], bool(direct and PAIR_CUE.search(text))


def build_indexes(work):
    rows = load_rows(work / "inventory.jsonl")
    clock = perf_counter_ns()
    candidate_aliases = defaultdict(set)
    for row in rows:
        for alias in {row["title"], DISAMBIGUATOR.sub("", row["title"])}:
            normalized = source_key(alias)
            if 0 < len(normalized.split()) <= TITLE_WORDS:
                candidate_aliases[normalized].add(row["id"])
    aliases = {alias: sorted(ids) for alias, ids in sorted(candidate_aliases.items())}
    titles = Titles(aliases)
    write_index(work / "titles.zst", aliases)
    title_ns = perf_counter_ns() - clock
    clock = perf_counter_ns()
    ordinal = {r["id"]: i for i, r in enumerate(rows)}
    adjacency = [[] for _ in rows]
    total_edges = 0
    for r in rows:
        source = ordinal[r["id"]]
        seen = set()
        for sentence in r["sentences"]:
            for _, ids in titles.matches(sentence):
                if len(ids) == 1 and ids[0] != r["id"]:
                    seen.add(ordinal[ids[0]])
        for target in sorted(seen):
            adjacency[source].append(target)
        total_edges += len(seen)
    write_index(work / "adjacency.zst", {"ids": list(ordinal), "rows": adjacency})
    (work / "index.json").write_text(json.dumps({
        "title_build_ms": title_ns / 1e6, "adjacency_build_ms": (perf_counter_ns() - clock) / 1e6,
        "unique_aliases": sum(len(v) == 1 for v in aliases.values()),
        "ambiguous_aliases": sum(len(v) > 1 for v in aliases.values()), "edges": total_edges,
    }, indent=2) + "\n")


class Adjacency:
    def __init__(self, records):
        self.ids = records["ids"]
        self.ordinal = {key: n for n, key in enumerate(self.ids)}
        self.rows = records["rows"]

    def targets(self, source, limit):
        return (self.ids[n] for n in self.rows[self.ordinal[source]][:limit])
