# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Bounded source acquisition over a single WARM revision."""

from collections.abc import Mapping
from dataclasses import dataclass
import re
import unicodedata

from .evidence import (
    _BINDINGS, _CHAIN, _MAX_SOURCES, _NEGATIVE, _RELATIONS, _REVISION, _STOP, _WHEN, _WHERE, _WORD,
    EvidenceCandidates, _aliases, _roles, _source, _terms, _validity, _words,
)


_MAX_READS = 12
_MAX_SEARCHES = 5
_MAX_RANKED = 64
_NAME = re.compile(r"\b[A-Z][^\W_]+(?:[-'’][^\W_]+)*(?: (?:[A-Z][^\W_]+|of|the|and)){0,7}")
_TITLE_WORDS = 12


def _metadata(hit):
    value = hit.get("metadata")
    return value if isinstance(value, dict) else {}


def _title(hit):
    value = _metadata(hit).get("title")
    return value if isinstance(value, str) else hit["documentId"]


def _mentions(text, index):
    raw = _WORD.findall(unicodedata.normalize("NFKC", text))
    tokens = tuple(word.casefold() for word in raw)
    start = 0
    while start < len(tokens):
        for count in range(min(_TITLE_WORDS, len(tokens) - start), 0, -1):
            if count == 1 and (tokens[start] in _STOP or not raw[start][0].isupper()):
                continue
            name = " ".join(tokens[start:start + count])
            if name in index:
                yield name, index[name]
                start += count
                break
        else:
            start += 1


def _matches(hit, name):
    return name in (alias.strip() for alias in _aliases(_title(hit)))


def _keeps(hit, as_of):
    if hit.get("text") is None:
        return False
    start, end = _validity(_metadata(hit))
    return as_of is None or ((start is None or start <= as_of) and (end is None or as_of < end))


class _Request:
    def __init__(self, store, question, options, as_of):
        self.store = store
        self.question = question
        self.options = options
        self.as_of = as_of
        self.scoped = any(options.get(key) is not None for key in ("documentIds", "filter", "sourceUri"))
        self.title_searches = 0
        self.materializations = 0
        self.source_bytes = 0
        self.searches = 0
        self.by_id = {}
        self.parsed = {}
        self.chunk_counts = {}
        self.title_anchors = ()
        self.closed_by_bridge = False

    @property
    def remaining(self):
        return _MAX_READS - self.materializations

    def record(self, hit):
        self.materializations += 1
        if hit is None:
            return None
        self.source_bytes += len((hit.get("text") or "").encode())
        if _keeps(hit, self.as_of):
            self.by_id.setdefault(hit["documentId"], hit)
            return hit
        return None

    def restrict_ids(self, ids):
        allowed = self.options.get("documentIds")
        return ids if allowed is None else [doc for doc in ids if doc in allowed]

    def search(self, text, count, *, lexical=False, ids=None):
        if ids is not None:
            ids = self.restrict_ids(ids)
        count = min(count, self.remaining, self.options["candidateLimit"])
        if count == 0 or self.searches == _MAX_SEARCHES or ids == []:
            return []
        options = {**self.options, "k": count}
        if ids is not None:
            options["documentIds"] = ids
        if lexical:
            options.pop("embedding", None)
            options.update(lexicalWeight=1.0, semanticWeight=0.0)
        self.searches += 1
        hits = self.store.search_documents(text, options)
        if len(hits) > count:
            raise ValueError("store returned more evidence hits than requested")
        return [record for hit in hits if (record := self.record(hit)) is not None]

    def source(self, hit, *, question=None):
        key = hit["documentId"], hit["startByte"], hit["endByte"], question is not None
        if key not in self.parsed:
            self.parsed[key] = _source(hit, question=question)
        return self.parsed[key]

    def lookup(self, name, ids):
        if not isinstance(ids, (tuple, list)):
            raise ValueError("title index values must be sequences of document IDs")
        ids = self.restrict_ids(ids)
        if len(ids) != 1 or not self.remaining:
            return None
        document_id = ids[0]
        if document_id in self.by_id:
            hit = self.by_id[document_id]
        elif self.scoped:
            if self.title_searches == 2:
                return None
            self.title_searches += 1
            hits = self.search(self.question, 1, lexical=True, ids=ids)
            hit = hits[0] if hits else None
        else:
            chunk = self.store.read_document_chunk(document_id, 0)
            if chunk is None:
                self.record(None)
                return None
            document = chunk["document"]
            self.chunk_counts[document["id"]] = document["chunkCount"]
            hit = self.record({
                "documentId": document["id"], "version": document["version"],
                "sourceUri": document["sourceUri"], "metadata": document["metadata"],
                "startByte": chunk["startByte"], "endByte": chunk["endByte"], "text": chunk["text"],
            })
        return hit if hit is not None and _matches(hit, name) else None


def _binding_seeds(root, roles):
    source = _source(root)
    for span in source.units[:8]:
        text = " ".join(_words(span.text))
        if _NEGATIVE.search(text) or _REVISION.search(text):
            continue
        for role in roles:
            for cue in _RELATIONS[role].finditer(text):
                nearby = " ".join(text[cue.end():].split()[:_TITLE_WORDS + 2])
                for match in _NAME.findall(span.text):
                    name = re.sub(r" (?:of|the|and)$", "", " ".join(_words(match)))
                    if " " + name + " " in " " + nearby + " ":
                        yield name


@dataclass(frozen=True)
class _Witness:
    origin: dict
    ordinal: int
    name: str
    identities: int
    text: str
    affinity: float


def _frontier(request, question, seeds, directory):
    words = _words(question)
    asked = _terms(words)
    normalized = " " + " ".join(words) + " "
    roles = _roles(normalized)
    bindings = roles.intersection(_BINDINGS)
    found = {}

    def collect(rank, hit, source, spans, start):
        residual = asked - _terms(_words(source.title))
        for ordinal, span in enumerate(spans, start):
            words = _words(span.text)
            terms = _terms(words)
            origin_roles = _roles(" ".join(words))
            if start and not (bindings & origin_roles):
                continue
            base = 0.8 / (1 + rank) + 0.3 / (1 + ordinal)
            base += 0.22 * len(residual & terms) + 0.4 * len(roles & origin_roles)
            for name, ids in _mentions(span.text, directory):
                if not isinstance(ids, (list, tuple)) or not 1 <= len(ids) <= 4:
                    continue
                value = base + 0.08 * min(len(name.split()), 4) - 0.15 * (len(ids) - 1)
                for document_id in ids:
                    if document_id in request.by_id:
                        continue
                    if document_id not in found or value > found[document_id].affinity:
                        found[document_id] = _Witness(hit, ordinal, name, len(ids), span.text, value)

    for rank, hit in enumerate(seeds[:4]):
        source = request.source(hit)
        collect(rank, hit, source, source.units[:8], 0)
    if not found and bindings:
        for rank, hit in enumerate(seeds[:4]):
            source = request.source(hit)
            if len(source.units) <= 8 or not any(alias in normalized for alias in _aliases(source.title)):
                continue
            end = source.units[7].end_byte
            focused = request.source(hit, question=question)
            collect(rank, hit, source, (span for span in focused.units if span.start_byte >= end), 8)
    ordered = sorted(found, key=lambda doc: (-found[doc].affinity, doc))[:24]
    return {doc: found[doc] for doc in ordered}


def _probe(request, question, seeds, directory, *, rerank):
    candidates = _frontier(request, question, seeds, directory)
    if not candidates or not request.remaining:
        return None, [], False
    found = [hit for hit in request.search(question, 3, lexical=True, ids=list(candidates))
             if _matches(hit, candidates[hit["documentId"]].name)]
    if not found:
        doc, witness = next(iter(candidates.items()))
        fallback = request.lookup(witness.name, [doc]) if witness.identities == 1 else None
        if fallback is None:
            return None, [], False
        found = [fallback]
    asked = _terms(_words(question))
    roles = _roles(" ".join(_words(question)))

    def terminal(hit):
        witness = candidates[hit["documentId"]]
        lead = " ".join(_words(" ".join(span.text for span in request.source(hit).units[:3])))
        origin = _terms(_words(_title(witness.origin) + " " + witness.text))
        wanted = roles - _roles(" ".join(_words(witness.text)))
        return (_terms(_words(lead)) & (asked - origin), wanted & _roles(lead), lead)

    if rerank:
        def strength(hit):
            terms, cues, _ = terminal(hit)
            return candidates[hit["documentId"]].affinity + 0.3 * len(terms) + 0.45 * len(cues)
        found.sort(key=strength, reverse=True)
    witness = candidates[found[0]["documentId"]]
    terms, cues, lead = terminal(found[0])
    assertion = " ".join(_words(witness.text)) + " " + lead
    supported = (witness.identities == 1 and len(witness.name.split()) >= 2 and witness.ordinal < 3
                 and bool(terms or cues) and not (_NEGATIVE.search(assertion) or _REVISION.search(assertion)))
    return witness.origin, found, supported


def _lexical_gap(request, question, seed, directory):
    asked = " ".join(_words(question))
    source = request.source(seed)
    if _NEGATIVE.search(asked) or _REVISION.search(asked):
        name = " ".join(_words(source.title))
        targets = request.search(name + " corrected revised instead previously exception", 2, lexical=True)
        return [hit for hit in targets if " " + name + " " in " " + " ".join(_words(hit["text"])) + " "]
    cues = []
    terms = _terms(_words(question))
    for ordinal, span in enumerate(source.units[:4]):
        overlap = len(terms & _terms(_words(span.text)))
        if overlap < (1 if ordinal <= 1 else 2):
            continue
        for match in _NAME.findall(span.text):
            name = " ".join(_words(match))
            if len(name.split()) >= 2 and name not in asked and name not in " ".join(_words(source.title)):
                if not any(len(ids) == 1 for _, ids in _mentions(match, directory)):
                    cues.append((overlap, -ordinal, name))
    if not cues:
        return []
    name = max(cues)[2]
    targets = request.search(name + " " + " ".join(sorted(terms - _terms(_words(source.title)))), 2, lexical=True)
    return [hit for hit in targets if " " + name + " " in " " + " ".join(_words(hit["text"])) + " "]


def _plan_indexed(request, question, title_index, limit):
    anchors = []
    supporting_chunks = []
    asked = _terms(_words(question))
    for name, ids in _mentions(question, title_index):
        hit = request.lookup(name, ids)
        if hit is not None and all(other["documentId"] != hit["documentId"] for other in anchors):
            doc = hit["documentId"]
            if request.chunk_counts.get(doc, 0) > 1 and request.remaining >= 3:
                focused = request.search(question, 1, lexical=True, ids=[doc])
                if focused:
                    if asked & (_terms(_words(hit["text"])) - _terms(_words(focused[0]["text"]))):
                        supporting_chunks.append(hit)
                    hit = focused[0]
            anchors.append(hit)
            if len(anchors) == 2:
                break
    request.title_anchors = tuple(hit["documentId"] for hit in anchors)
    if len(anchors) == 1:
        origin, targets, verified = _probe(request, question, anchors, title_index, rerank=True)
        if origin is not None:
            adverse = _NEGATIVE.search(question.casefold()) or _REVISION.search(question.casefold())
            if verified and not adverse:
                request.closed_by_bridge = True
                return _ordered_hits([*anchors, targets[0], *supporting_chunks, *targets[1:]], limit, chunks=True), 1
            initial = request.search(question, 4)
            gap = _lexical_gap(request, question, anchors[0], title_index) if adverse else []
            rest = request.search(question, request.remaining, lexical=True)
            order = [*anchors, targets[0], *supporting_chunks, *initial[:2], *gap, *targets[1:], *initial, *rest]
            return _ordered_hits(order, limit, chunks=True), int(verified)
    seeds = list(_ordered_hits([*anchors, *request.search(question, 5)], _MAX_READS, chunks=True))
    origin, targets, verified = _probe(request, question, seeds, title_index, rerank=False)
    if origin is None:
        gap = _lexical_gap(request, question, seeds[0], title_index) if seeds and request.remaining >= 2 else []
        order = [*seeds[:2], *supporting_chunks, *gap, *seeds[2:]]
    else:
        order = [*anchors, origin, targets[0], *supporting_chunks, *seeds[:3], *targets[1:], *seeds[3:]]
    order += request.search(question, request.remaining, lexical=True)
    return _ordered_hits(order, limit, chunks=True), int(verified)


def _ordered_hits(hits, limit, *, chunks=False):
    unique = {}
    for hit in hits:
        key = hit["documentId"]
        if chunks:
            key = key, hit["startByte"], hit["endByte"]
        unique.setdefault(key, hit)
        if len(unique) == limit:
            break
    return tuple(unique.values())


def _plan_unindexed(request, question, limit):
    normalized = " " + " ".join(_words(question)) + " "
    roles = _roles(normalized)
    bindings = tuple(role for role in _BINDINGS if role in roles)
    follow = (limit > 1 and bindings and request.options.get("minSemanticScore") is None
              and (len(roles) > 1 or _CHAIN.search(normalized) or _WHERE.search(normalized) or _WHEN.search(normalized)))
    initial = limit if request.as_of is None else (_MAX_READS - 3 if follow else _MAX_READS)
    ranked_hits = request.search(question, initial)
    if not follow:
        return _ordered_hits(ranked_hits, limit, chunks=True), 0
    roots = [hit for hit in ranked_hits if any(alias in normalized for alias in _aliases(_title(hit)))]
    roots = _ordered_hits([*roots, *ranked_hits], 2)
    verified = []
    tried = set()
    for root in roots:
        for name in _binding_seeds(root, bindings):
            if not name or name in tried or _matches(root, name):
                continue
            if len(tried) >= 2 or not request.remaining:
                break
            tried.add(name)
            targets = _ordered_hits(
                (hit for hit in request.search(name, 3, lexical=True)
                 if hit["documentId"] != root["documentId"] and _matches(hit, name)), 3,
            )
            if len(targets) > 1:
                targets = tuple(hit for hit in targets if any(
                    alias in " " + " ".join(_words(hit["text"])) + " " for alias in _aliases(_title(root))
                ))
            if len(targets) == 1:
                verified.extend((root, targets[0]))
                break
    return _ordered_hits([*verified, *ranked_hits], limit, chunks=True), len(verified) // 2


def acquire(store, question, options, as_of, title_index):
    if title_index is not None and not isinstance(title_index, Mapping):
        raise TypeError("title_index must map aliases to document IDs")
    options = {} if options is None else dict(options)
    limit = options.get("k", _MAX_SOURCES)
    if type(limit) is not int or not 1 <= limit <= _MAX_SOURCES:
        raise ValueError("evidence search k must be between one and six")
    ranked = options.get("candidateLimit")
    if ranked is not None and (type(ranked) is not int or ranked < limit):
        raise ValueError("evidence candidateLimit must be an integer at least k")
    options["candidateLimit"] = min(ranked or _MAX_RANKED, _MAX_RANKED)
    request = _Request(store, question, options, as_of)
    revision = store.revision()
    ids = options.get("documentIds")
    index_scope = ids is None or (isinstance(ids, (list, tuple)) and all(isinstance(doc, str) for doc in ids))
    if title_index is not None and options.get("minSemanticScore") is None and index_scope:
        hits, verified = _plan_indexed(request, question, title_index, limit)
    else:
        hits, verified = _plan_unindexed(request, question, limit)
    if store.revision() != revision:
        raise RuntimeError("[concurrent_mutation] WARM store revision changed while acquiring evidence")
    return EvidenceCandidates(hits, revision, request.materializations, request.source_bytes, request.searches, verified,
                              tuple(request.by_id), request.title_anchors, request.closed_by_bridge)
