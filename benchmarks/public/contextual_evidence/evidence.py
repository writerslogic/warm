# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Select exact source evidence through a compact, query-conditioned routing index."""

from array import array
from collections import Counter, defaultdict
from dataclasses import dataclass
import math
import re
from time import perf_counter_ns

import numpy as np
import zstandard as zstd

WORD = re.compile(r"[^\W_]+")
STOP = frozenset(
    "a an and are as at be been but by did do does for from had has have how i in is it "
    "its me of on or that the their them they this to was were what when where which who "
    "whom whose will with would you your".split()
)
REFERS_BACK = re.compile(
    r"^(he|she|it|they|his|her|its|their|this|these|those|there|however|later|"
    r"previously|instead|correction|formerly|then|the former|the latter)\b",
    re.IGNORECASE,
)
QUALIFIER = re.compile(
    r"\b(?:\d+[.,:/-]?\d*|no|not|never|allegedly|denied|might|may|could|"
    r"claimed|said|reported|correction|revised|formerly|instead|according to)\b",
    re.IGNORECASE,
)
EXPLICIT_CONTEXT = re.compile(r"^(however|later|previously|instead|correction|formerly|the former|the latter)\b",
                              re.IGNORECASE)
NAME = re.compile(r"\b[A-Z][a-z]+(?: [A-Z][a-z]+)+\b")
PACK = zstd.ZstdCompressor(level=3)
UNPACK = zstd.ZstdDecompressor()


def words(text):
    return WORD.findall(text.casefold())


def terms(text):
    return Counter(word for word in words(text) if word not in STOP)


def ranks(scores):
    order = np.argsort(-scores, kind="stable")
    result = np.empty(len(scores), dtype=np.int32)
    result[order] = np.arange(1, len(scores) + 1)
    return result


def bm25_weights(counts, total):
    return {w: math.log1p((total - n + 0.5) / (n + 0.5)) for w, n in counts.items()}


def paragraph_rank(passages, query, vectors, query_vector):
    tokens = [terms(p.body) for p in passages]
    df = Counter(term for passage in tokens for term in passage)
    weights = bm25_weights({word: df[word] for word in query}, len(tokens))
    lengths = np.array([sum(p.values()) for p in tokens])
    norms = 1.2 * (0.25 + 0.75 * lengths / max(1, lengths.mean()))
    lexical = np.array([
        sum(2.2 * weights[w] * tf[w] / (tf[w] + norms[i]) for w in query if w in tf)
        for i, tf in enumerate(tokens)
    ])
    dense = vectors @ query_vector
    return {
        "ranked": np.argsort(-(30 / (60 + ranks(lexical)) + 30 / (60 + ranks(dense))), kind="stable"),
        "dense": np.argsort(-dense, kind="stable"),
        "lexical": np.argsort(-lexical, kind="stable"),
    }


@dataclass(frozen=True)
class Delivery:
    text: str
    evidence: frozenset
    tokens: int
    decoded_bytes: int
    expanded_sources: int
    selector_ns: int
    source_ns: int


@dataclass(frozen=True)
class Connection:
    """A direction and occurrence pair supplied by a producer within one immutable snapshot.

    Both ends address sentence ordinals in source documents. The source identity and revision
    are bound by the snapshot resolver. A required endpoint is an inseparable evidence unit.
    """

    origin: tuple[int, int]
    target: tuple[int, int]
    role: str
    scope: str = ""
    valid_from: int | None = None
    valid_until: int | None = None
    required: bool = False

    def applies(self, scope, at):
        return (not self.scope or self.scope == scope) and (
            (self.valid_from is None and self.valid_until is None)
            or (at is not None and (self.valid_from is None or self.valid_from <= at)
                and (self.valid_until is None or at < self.valid_until))
        )


class SourceFrames:
    """One independent compressed frame per passage with original UTF-8 sentence spans."""

    def __init__(self, passages, tokenizer):
        self.headers = tuple(p.title for p in passages)
        self.frames = []
        self.lengths = array("I")
        self.paragraph_cost = array("I")
        self.header_cost = array("I")
        self.ends = array("I", [0])
        self.spans = []
        self.cost = array("I")
        for p in passages:
            body = p.body.encode()
            self.frames.append(PACK.compress(body))
            self.lengths.append(len(body))
            self.paragraph_cost.append(len(tokenizer.encode_ordinary(p.body + "\n")))
            self.header_cost.append(len(tokenizer.encode_ordinary(p.title + "\n")))
            n = len(p.title.encode()) + 1
            for sentence in p.sentences:
                end = n + len(sentence.encode())
                self.spans.append((n, end))
                n = end + 1
                self.cost.append(len(tokenizer.encode_ordinary(sentence + "\n")))
            self.ends.append(len(self.spans))

    def read(self, doc):
        return UNPACK.decompress(self.frames[doc], max_output_size=self.lengths[doc])

    def cost_bytes(self):
        return {
            "source_frames": sum(map(len, self.frames)),
            "source_tables": 4 * (len(self.lengths) + len(self.paragraph_cost) + len(self.header_cost) + len(self.ends)
                                  + len(self.cost) + len(self.frames) + 1) + 8 * len(self.spans),
            "source_titles": sum(len(h.encode()) + 1 for h in self.headers),
        }


class Router:
    def __init__(self, passages, sources, connections=()):
        self.sources = sources
        self.docs = array("I")
        self.previous = array("i")
        self.ambiguous = bytearray()
        self.qualifier = bytearray()
        self.lengths = array("I")
        self.links = defaultdict(list)
        self.connections = defaultdict(list)
        aliases = defaultdict(list)
        for i, passage in enumerate(passages):
            title = tuple(words(passage.title))
            if title and (len(title) > 1 or title[0] not in STOP):
                aliases[title].append(i)
        # Literal title mentions only. A collision or a stop word provides no edge.
        by_first = defaultdict(list)
        for title, docs in aliases.items():
            if len(docs) == 1:
                by_first[title[0]].append((title, docs[0]))
        postings = defaultdict(list)
        for doc, passage in enumerate(passages):
            for ordinal, sentence in enumerate(passage.sentences):
                i = len(self.docs)
                self.docs.append(doc)
                self.previous.append(i - 1 if ordinal and REFERS_BACK.match(sentence) else -1)
                prior_names = NAME.findall(passage.sentences[ordinal - 1]) if self.previous[i] >= 0 else ()
                title = passage.title.casefold()
                self.ambiguous.append(self.previous[i] >= 0 and
                                      (bool(EXPLICIT_CONTEXT.match(sentence)) or
                                       any(name.casefold() not in title for name in prior_names)))
                self.qualifier.append(bool(QUALIFIER.search(sentence)))
                seq = words(sentence)
                tf = Counter(w for w in seq if w not in STOP)
                self.lengths.append(sum(tf.values()))
                for word, count in tf.items():
                    postings[word].append((i, count))
                targets = {
                    other for n, word in enumerate(seq) for title, other in by_first.get(word, ())
                    if other != doc and tuple(seq[n:n + len(title)]) == title
                }
                if targets:
                    self.links[i] = sorted(targets)
        self.dictionary = {}
        self.rows = array("I")
        self.counts = array("I")
        for word, postings_for_term in sorted(postings.items()):
            start = len(self.rows)
            for i, count in postings_for_term:
                self.rows.append(i)
                self.counts.append(count)
            self.dictionary[word] = (start, len(self.rows))
        self.norm = 1.2 * (0.25 + 0.75 * np.array(self.lengths) / max(1, np.mean(self.lengths)))
        for link in connections:
            if not link.role or (link.valid_from is not None and link.valid_until is not None
                                 and link.valid_from >= link.valid_until):
                raise ValueError("invalid connection role or applicability")
            origin = self.index(link.origin)
            target = self.index(link.target)
            self.connections[origin].append((target, link))

    def index(self, address):
        doc, offset = address
        if doc < 0 or doc + 1 >= len(self.sources.ends) or offset < 0:
            raise ValueError("source address out of range")
        lo, hi = self.sources.ends[doc:doc + 2]
        if lo + offset >= hi:
            raise ValueError("source address out of range")
        return lo + offset

    def cost_bytes(self):
        # Logical serialized footprint, including offsets, keys, and counts.
        return {
            "term_dictionary": sum(len(w.encode()) + 9 for w in self.dictionary),
            "term_postings": self.rows.itemsize * (len(self.rows) + len(self.counts)),
            "sentence_routing": 14 * len(self.docs),
            "title_adjacency": 4 * (len(self.docs) + 1 + sum(map(len, self.links.values()))),
        }

    def score(self, query):
        lex = np.zeros(len(self.docs))
        masks = [0] * len(self.docs)
        weights = []
        for w in query:
            lo, hi = self.dictionary.get(w, (0, 0))
            if lo == hi:
                continue
            bit = 1 << len(weights)
            idf = math.log1p((len(self.docs) - (hi - lo) + 0.5) / (hi - lo + 0.5))
            weights.append(idf)
            for at in range(lo, hi):
                i = self.rows[at]
                count = self.counts[at]
                lex[i] += 2.2 * idf * count / (count + self.norm[i])
                masks[i] |= bit
        lex /= max(1.0, sum(weights))
        return lex, masks

    def select(self, query, order, budget, tokenizer, rule="adaptive", *, scope="", at=None,
               stop=lambda: False):
        if stop():
            raise InterruptedError("selection cancelled")
        start = perf_counter_ns()
        src = self.sources
        lex, masks = self.score(query)
        parent = {doc: 1 / (1 + rank / 4) for rank, doc in enumerate(order)}
        limit = min(len(order), 6)
        seed_docs = set(order[:limit])
        flat = rule in ("flat", "qualifier")
        use_links = rule in ("adaptive", "no_closure", "uniform_diversity", "always_closure")
        use_closure = not flat and rule != "no_closure"
        groups = {}
        for i, doc in enumerate(self.docs):
            if not src.spans[i][0] < src.spans[i][1]:
                continue
            closure = [i]
            if use_closure and self.previous[i] >= 0 and (rule == "always_closure" or self.ambiguous[i]):
                closure.append(self.previous[i])
            # Required relations form a set closure. Skip an oversized group as a whole.
            seen = set(closure)
            for member in closure:
                for target, link in self.connections.get(member, ()):
                    if link.required and target not in seen and link.applies(scope, at):
                        seen.add(target)
                        closure.append(target)
                if len(closure) > 12:
                    break
            if len(closure) <= 12:
                groups[i] = tuple(sorted(closure))
        remaining = budget
        selected = set()
        selected_docs = Counter()
        expanded = seed_docs.copy()
        linked = set()
        used_mask = 0
        ordered = []
        while remaining > 0:
            if stop():
                raise InterruptedError("selection cancelled")
            best = None
            best_value = 0.0
            for i, closure in groups.items():
                doc = self.docs[i]
                if i in selected or doc not in expanded:
                    continue
                additional = tuple(s for s in closure if s not in selected)
                new_docs = {self.docs[s] for s in additional if not selected_docs[self.docs[s]]}
                cost = sum(src.cost[s] for s in additional) + sum(src.header_cost[d] for d in new_docs)
                if cost > remaining:
                    continue
                prior = parent.get(doc, 0.0)
                value = lex[i] + 0.30 * prior
                if flat:
                    value += 0.10 * self.qualifier[i] if rule == "qualifier" else 0
                else:
                    uncovered = (masks[i] & ~used_mask).bit_count()
                    value += 0.14 * uncovered / max(1, masks[i].bit_count())
                    if rule == "uniform_diversity":
                        value += 0.24 * prior / (1 + selected_docs[doc])
                    if doc in linked and not selected_docs[doc]:
                        value += 0.12
                    value /= (max(1, cost) / 32) ** 0.30
                if value > best_value:
                    best, best_value = (i, additional, cost), value
            if best is None:
                break
            i, additional, cost = best
            ordered.append(additional)
            selected.update(additional)
            for s in additional:
                used_mask |= masks[s]
                selected_docs[self.docs[s]] += 1
            remaining -= cost
            if use_links and self.docs[i] in seed_docs and (masks[i] or self.docs[i] == order[0]):
                targets = set(self.links.get(i, ()))
                targets.update(self.docs[target] for target, link in self.connections.get(i, ())
                               if not link.required and link.applies(scope, at))
                linked.update(sorted(targets, key=lambda d: (-parent.get(d, 0.0), d))[:4])
                expanded.update(linked)
        return self.deliver(ordered, tokenizer, budget, perf_counter_ns() - start, stop)

    def deliver(self, groups, tokenizer, budget, selector_ns, stop=lambda: False):
        src = self.sources
        start = perf_counter_ns()
        frames = {}
        groups = list(groups)
        while True:
            by_doc = defaultdict(set)
            for group in groups:
                for i in group:
                    by_doc[self.docs[i]].add(i)
            blocks = []
            delivered = set()
            for doc, indices in by_doc.items():
                if stop():
                    raise InterruptedError("source expansion cancelled")
                if doc not in frames:
                    frames[doc] = src.read(doc)
                blocks.append(src.headers[doc] + "\n")
                for i in sorted(indices):
                    lo, hi = src.spans[i]
                    blocks.append(frames[doc][lo:hi].decode() + "\n")
                    delivered.add((doc, i - src.ends[doc]))
            context = "".join(blocks)
            n = len(tokenizer.encode_ordinary(context))
            if n <= budget:
                break
            # An exact ceiling applies to the joined input. Drop entire dependent groups.
            groups.pop()
        if stop():
            raise InterruptedError("source expansion cancelled")
        return Delivery(context, frozenset(delivered), n, sum(map(len, frames.values())), len(frames),
                        selector_ns, perf_counter_ns() - start)


def paragraphs(src, order, budget, tokenizer):
    start = perf_counter_ns()
    remaining = budget
    chosen = []
    for doc in order:
        cost = src.paragraph_cost[doc]
        if cost <= remaining:
            chosen.append(doc)
            remaining -= cost
    selected = perf_counter_ns()
    texts = [src.read(doc).decode() + "\n" for doc in chosen]
    decoded = sum(src.lengths[i] for i in chosen)
    expanded = len(chosen)
    context = "".join(texts)
    n = len(tokenizer.encode_ordinary(context))
    while n > budget:
        chosen.pop()
        texts.pop()
        context = "".join(texts)
        n = len(tokenizer.encode_ordinary(context))
    delivered = frozenset((i, s) for i in chosen for s in range(src.ends[i + 1] - src.ends[i]))
    return Delivery(context, delivered, n, decoded, expanded, selected - start,
                    perf_counter_ns() - selected)
