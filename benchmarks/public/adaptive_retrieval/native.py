# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""The native document backend and the common bounded evidence renderer."""

from collections import Counter, defaultdict
from dataclasses import dataclass
from pathlib import Path
from time import perf_counter_ns

import writerslogic_warm as warm

from dataset import load_rows
from corpus import Passage, Vectors
from evidence import Delivery, Router, SourceFrames, paragraphs, terms


SOURCE_LIMIT = 12
CONTEXT_LIMIT = 256
SEARCH_LIMIT = 64


@dataclass(frozen=True)
class Source:
    id: str
    passage: Passage

    @classmethod
    def from_hit(cls, record, key):
        raw = record["text"].encode()
        meta = record["metadata"]
        title = meta["title"]
        offset = len(title.encode()) + 1
        sentences = []
        for length in meta["lengths"]:
            sentences.append(raw[offset:offset + length].decode())
            offset += length + 1
        passage = Passage(title, tuple(sentences))
        if raw != passage.body.rstrip().encode():
            raise ValueError(f"source {record[key]} failed exact reconstruction")
        return cls(record[key], passage)


def open_store(work, readonly=True):
    opener = warm.Warm.open_read_only if readonly else warm.Warm
    return opener(256, str(work / "store"), embedding_dimensions=384,
                  embedding_model="granite-embedding-30m-english", embedding_revision="aq1",
                  experience_form_state=False)


def passage_metadata(passage, retain_ranges):
    lengths = [len(sentence.encode()) for sentence in passage.sentences]
    metadata = {"title": passage.title, "lengths": lengths}
    if retain_ranges:
        start = len(passage.title.encode()) + 1
        ranges = []
        for length in lengths:
            end = start + length
            if length:
                ranges.append([start, end])
            start = end + 1
        metadata["evidenceRanges"] = ranges
    return metadata


def build_store(work, *, retain_ranges=False):
    if (work / "store").exists():
        raise FileExistsError(work / "store")
    rows = load_rows(work / "inventory.jsonl")
    vectors = Vectors(work / "vectors")
    with open_store(work, readonly=False) as store:
        for start in range(0, len(rows), 128):
            inputs = []
            for row in rows[start:start + 128]:
                p = Passage(row["title"], tuple(row["sentences"]))
                inputs.append({
                    "id": row["id"], "text": p.body, "version": row["id"],
                    "sourceUri": "urn:warm:evidence:" + row["id"],
                    "metadata": passage_metadata(p, retain_ranges),
                    "chunkWords": 4096, "overlapWords": 0, "titleWeight": 2,
                    "embeddings": [vectors.get(False, p.body).tolist()],
                })
            if any(count != 1 for count in store.memorize_documents(inputs)):
                raise ValueError("expected one chunk per input passage")


class Query:
    def __init__(self, store, question, embed, maximum=SOURCE_LIMIT):
        self.store = store
        self.question = question
        self.embed = embed
        self.maximum = maximum
        self.sources = {}
        self.reads = self.source_bytes = self.searches = self.embeddings = self.embed_ns = 0
        self.trace = []
        self.pinned = set()

    @property
    def remaining(self):
        return self.maximum - self.reads

    def record(self, result, key):
        self.reads += 1
        if result is None:
            return None
        self.source_bytes += len(result["text"].encode())
        source = Source.from_hit(result, key)
        self.sources[source.id] = source
        return source.id

    def fetch(self, ids):
        resolved = []
        for key in ids:
            if key not in self.sources:
                if self.remaining == 0:
                    break
                if self.record(self.store.get_document(key), "id") is None:
                    continue
            resolved.append(key)
        return resolved

    def search(self, count, *, text=None, dense=False, ids=None, fusion="rrf"):
        count = min(count, self.remaining)
        if not count or ids is not None and not ids:
            return []
        text = self.question if text is None else text
        options = {"k": count, "candidateLimit": SEARCH_LIMIT, "fusion": fusion}
        if ids is not None:
            options["documentIds"] = ids
        if dense:
            start = perf_counter_ns()
            options["embedding"] = self.embed(text)
            self.embed_ns += perf_counter_ns() - start
            self.embeddings += 1
        else:
            options["semanticWeight"] = 0
        self.searches += 1
        rows = self.store.search_documents(text, options)
        if len(rows) > count:
            raise ValueError("native search exceeded its result limit")
        return [self.record(r, "documentId") for r in rows]


def merge(*orders):
    return list(dict.fromkeys(key for order in orders for key in order))


def deliver(query, order, enc, budget=CONTEXT_LIMIT, packing="flat"):
    # All candidates use the same localization and exact joined-token ceiling.
    if not order:
        return Delivery("", frozenset(), 0, 0, 0, 0, 0), set()
    passages = tuple(query.sources[key].passage for key in order[:6])
    source = SourceFrames(passages, enc)
    ranks = tuple(range(len(passages)))
    if packing == "paragraphs":
        outcome = paragraphs(source, ranks, budget, enc)
    else:
        router = Router(passages, source)
        question = sorted(terms(query.question))
        if packing == "lead":
            outcome = pack_leads(router, question, order, query.pinned, enc, budget)
        else:
            outcome = router.select(question, ranks, budget, enc, packing)
    return outcome, {(order[doc], sentence) for doc, sentence in outcome.evidence}


def pack_leads(router, question, keys, pinned, enc, budget):
    start = perf_counter_ns()
    source = router.sources
    scores, masks = router.score(question)
    used = Counter()
    selected = set()
    groups = []
    covered = 0
    remaining = budget
    options = []
    for i, doc in enumerate(router.docs):
        if source.spans[i][0] == source.spans[i][1]:
            continue
        ordinal = i - source.ends[doc]
        prev = router.previous[i]
        closure = (prev, i) if prev >= 0 and router.ambiguous[i] else (i,)
        affinity = scores[i] + 0.55 / (1 + doc * 0.6) + 0.24 / (1 + ordinal)
        affinity += 0.24 * ((keys[doc], ordinal) in pinned)
        options.append((i, doc, closure, affinity))
    while remaining > 0:
        best_score = 0.0
        best = None
        for i, doc, closure, affinity in options:
            if i in selected:
                continue
            fresh = tuple(x for x in closure if x not in selected)
            cost = sum(source.cost[x] for x in fresh) + (0 if used[doc] else source.header_cost[doc])
            if cost > remaining:
                continue
            gain = (affinity + 0.12 * (masks[i] & ~covered).bit_count()
                    + 0.18 / (1 + used[doc])) / (max(1, cost) / 24) ** 0.18
            if gain > best_score:
                best_score, best = gain, (doc, fresh, cost)
        if best is None:
            break
        doc, fresh, cost = best
        groups.append(fresh)
        selected.update(fresh)
        used[doc] += len(fresh)
        for x in fresh:
            covered |= masks[x]
        remaining -= cost
    return router.deliver(groups, enc, budget, perf_counter_ns() - start)


def oracle(evidence, inventory, enc):
    groups = defaultdict(set)
    for variants in evidence:
        document, ordinal = variants[0]
        groups[document].add(ordinal)
    exact, paragraphs_text = [], []
    for key, numbers in groups.items():
        row = inventory[key]
        exact += [row["title"], *(row["sentences"][i] for i in sorted(numbers))]
        paragraphs_text += [row["title"], *row["sentences"]]
    context = "\n".join(exact) + "\n"
    return context, len(enc.encode_ordinary(context)), len(enc.encode_ordinary("\n".join(paragraphs_text) + "\n"))


def allocated_store_bytes(directory):
    files = [p.stat() for p in Path(directory).rglob("*") if p.is_file()]
    return {
        "logical_bytes": sum(x.st_size for x in files),
        "allocated_bytes": sum(x.st_blocks * 512 if hasattr(x, "st_blocks") else x.st_size for x in files),
    }
