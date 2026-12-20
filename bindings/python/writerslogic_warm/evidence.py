# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Choose complementary, revision-addressed evidence from bounded WARM search results."""

from __future__ import annotations

from collections import Counter
from dataclasses import dataclass, replace
from itertools import islice
import math
import re
import unicodedata


_WORD = re.compile(r"[^\W_]+")
_PUNCTUATION = re.compile(r"(?<=[.!?])[ \t]+(?=[A-Z0-9\"“‘])")
_ABBREVIATION = re.compile(
    r"\b(?:[A-Za-z]|Mr|Mrs|Ms|Dr|St|Jr|Sr|No|Vol|Ltd|Inc|vs|etc|sect|al)\.$"
)
_STOP = frozenset(
    "a an and are as at be been both but by can did do does for from had has have how i if in is it its "
    "me of on or so than that the their them then they this to was were what when where which who "
    "whom whose will with would you your".split()
)
_ANAPHOR = re.compile(r"^(?:he|she|it|they|his|her|its|their|this|these|however|there|then)\b")
_DISAMBIGUATOR = re.compile(r"\s+\([^()]+\)$")
_SUFFIX = re.compile(r"\s+(?:sr|jr|i{2,4})\.?$", re.IGNORECASE)
_WHEN = re.compile(r"\b(?:when|date|year|century|decade|earli\w*|older|younger|first|later)\b")
_WHERE = re.compile(r"\b(?:where|location|country|countries|nationality|city|state|province|capital|place)\b")
_QUANTITY = re.compile(r"\b(?:how many|how much|number of|population|length|height|tall(?:er|est)?|age|acres)\b")
_CHAIN = re.compile(r"\b(?:who|that|of the|of film|of song|of movie|whose|has the|have the)\b"
                    r"|\bs (?:father|mother|husband|wife)\b")
_COMPARISON = re.compile(r"\b(?:both|same|different|earli\w*|old(?:er|est)|younger|more|fewer)\b")
_YEAR = re.compile(r"\b(?:1[0-9]{3}|20[0-9]{2})\b")
_LIFESPAN = re.compile(r"\b\d{3,4}\s*[–—−-]\s*\d{3,4}\b|\([^()]{1,80}\d{3,4}\s*[–—−-]")
_PLACE_NAME = re.compile(r"\b(?:in|from|near|at) +[A-Z][^\W_]", re.UNICODE)
_EVENT = frozenset(("birth", "death", "burial"))
_NEGATIVE = re.compile(r"\b(?:not|no longer|never|denied|refuted|ruled out|without)\b")
_REVISION = re.compile(r"\b(?:formerly|previously|originally|correct\w*|instead|revis\w*|supersed\w*|now)\b")
_RELATIONS = {
    label: re.compile(r"\b(?:" + words + r")\b")
    for label, words in {
        "direction": r"director(?:s)?|directed|directing",
        "writing": r"writ(?:e|er|ers|ing|ten)|wrote|authors?|screenplay|novel",
        "production": r"produc(?:ed|er|ers|tion)",
        "creation": r"creat(?:ed|or|ors)|found(?:er|ers|ed|ing)|establish(?:ed|ment)",
        "performance": r"perform\w*|star(?:ring|red|s)|played|portrayed|actors?|actress\w*|cast|singers?|sang|recorded|vocals",
        "composition": r"compos(?:e|ed|er|ers|ing)|score",
        "spouse": r"spouse|wife|husband|marr\w*|widow(?:er)?",
        "parent": r"mother|father|parents?|daughter|son|child(?:ren)?|grandmother|grandfather|grandparents?",
        "sibling": r"brother|sister|siblings?",
        "birth": r"born|birth(?:place)?|native",
        "death": r"die[ds]?|dying|death|dead|passed away|killed",
        "release": r"released|premiered|published|issued|came out|aired|broadcast|launched|debut\w*",
        "education": r"graduat\w*|attend\w*|stud(?:y|ied)|educat\w*|college|university|school|degree",
        "place": r"located|based|country|nationality|city|state|county|province|capital|region",
        "succession": r"succeed\w*|successor|predecessor|preceded|replac\w*",
        "continuation": r"sequel|prequel|follow[ -]up|spin[ -]off",
        "burial": r"buried|burial|interred|cemetery|resting place",
        "design": r"design\w*|architect\w*",
        "role": r"roles?|famous|known for|became|served as|worked as|ris[eo] to prominence|rose to prominence",
    }.items()
}
_BINDINGS = tuple(_RELATIONS)[:10] + ("succession", "continuation", "design")
_MAX_SOURCES = 6
_MAX_UNITS = 32
_MAX_SOURCE_BYTES = 256 * 1024

__all__ = ["Evidence", "EvidenceCandidates", "EvidenceSpan", "ObservationConflict",
           "acquire_evidence_candidates", "search_evidence", "select_evidence"]


@dataclass(frozen=True)
class EvidenceSpan:
    """One exact slice of a retained WARM document revision."""

    document_id: str
    version: str
    source_uri: str | None
    start_byte: int
    end_byte: int
    text: str


@dataclass(frozen=True)
class ObservationConflict:
    """Delivered observations with opposing polarity or an explicit correction."""

    first: EvidenceSpan
    second: EvidenceSpan


@dataclass(frozen=True)
class Evidence:
    """Grouped source text and the exact slices used to produce it."""

    context: str
    tokens: int
    spans: tuple[EvidenceSpan, ...]
    route: str
    conflicts: tuple[ObservationConflict, ...] = ()


@dataclass(frozen=True)
class EvidenceCandidates:
    """Ranked WARM hits at one store revision and the acquisition charges."""

    hits: tuple[dict, ...]
    revision: str
    materializations: int
    source_bytes: int
    searches: int
    verified_bridges: int
    materialized_ids: tuple[str, ...] = ()
    title_anchors: tuple[str, ...] = ()
    closed_by_bridge: bool = False


@dataclass(frozen=True)
class _Source:
    title: str
    units: tuple[EvidenceSpan, ...]
    valid_from: int | None
    valid_until: int | None
    observation_key: str | None
    grouped: bool = False


@dataclass
class _Unit:
    source: int
    ordinal: int
    span: EvidenceSpan
    words: tuple[str, ...]
    normalized: str
    terms: frozenset[str]
    roles: frozenset[str]
    cost: int
    affinity: float
    negative: bool
    revised: bool
    terminal_score: float | None = None
    conflict_roles: frozenset[str] | None = None

    def all_roles(self):
        if self.conflict_roles is None:
            self.conflict_roles = _roles(self.normalized)
        return self.conflict_roles


def _words(text):
    return tuple(_WORD.findall(unicodedata.normalize("NFKC", text).casefold()))


def _terms(words):
    return frozenset(_term(word) for word in words if word not in _STOP)


def _term(word):
    return word[:-1] if len(word) > 4 and word.endswith("s") else word


def _roles(normalized, patterns=_RELATIONS.items()):
    return frozenset(name for name, pattern in patterns if pattern.search(normalized))


def _aliases(title):
    base = _DISAMBIGUATOR.sub("", title)
    variants = [title, base, _SUFFIX.sub("", base)]
    stem = base.split(",", 1)[0]
    if stem != base and len(_words(stem)) >= 2:
        variants.append(stem)
    return tuple(dict.fromkeys(" " + " ".join(_words(s)) + " " for s in variants))


def _contains(unit, aliases):
    return any(alias != "  " and alias in unit.normalized for alias in aliases)


def _span_ranges(text):
    begin = 0
    offset = 0
    for line in text.splitlines(keepends=True):
        for separator in _PUNCTUATION.finditer(line, begin):
            if _ABBREVIATION.search(line, max(begin, separator.start() - 7), separator.start()):
                continue
            yield from _trim(line[begin:separator.start()], offset)
            offset += len(line[begin:separator.end()].encode())
            begin = separator.end()
        yield from _trim(line[begin:], offset)
        offset += len(line[begin:].encode())
        begin = 0


def _trim(raw, offset):
    selected = raw.strip()
    if selected:
        start = offset + len(raw[:len(raw) - len(raw.lstrip())].encode())
        yield start, start + len(selected.encode()), selected


def _supplied_ranges(raw, ranges):
    if len(ranges) > _MAX_UNITS:
        raise ValueError("each candidate takes up to 32 ordered evidence ranges")
    last = 0
    for start, end in ranges:
        if type(start) is not int or type(end) is not int or not last <= start < end <= len(raw):
            raise ValueError("evidence ranges must be nonoverlapping UTF-8 byte ranges in the chunk")
        try:
            text = raw[start:end].decode()
        except UnicodeDecodeError as error:
            raise ValueError("evidence range splits a UTF-8 codepoint") from error
        yield start, end, text
        last = end


def _retained_ranges(raw, ranges, start_byte):
    if not isinstance(ranges, (list, tuple)) or len(ranges) > 4096:
        raise ValueError("evidenceRanges must contain up to 4096 ordered byte ranges")
    last = 0
    end_byte = start_byte + len(raw)
    for entry in ranges:
        if not isinstance(entry, (list, tuple)) or len(entry) != 2:
            raise ValueError("evidenceRanges must contain byte range pairs")
        start, end = entry
        if type(start) is not int or type(end) is not int or not last <= start < end <= 0xFFFF_FFFF:
            raise ValueError("evidenceRanges must be ordered, nonoverlapping absolute byte ranges")
        last = end
        if start < start_byte or end > end_byte:
            continue
        lo, hi = start - start_byte, end - start_byte
        try:
            yield lo, hi, raw[lo:hi].decode()
        except UnicodeDecodeError as error:
            raise ValueError("evidence range splits a UTF-8 codepoint") from error


def _focused_ranges(spans, question):
    spans = list(spans)
    if len(spans) <= _MAX_UNITS:
        return spans
    words = _terms(_words(question))
    patterns = tuple((name, pattern) for name, pattern in _RELATIONS.items() if pattern.search(question.casefold()))
    scores = []
    for ordinal, (_, _, text) in enumerate(spans[2:], 2):
        tokens = _words(text)
        overlap = len(words & _terms(tokens))
        relations = len(_roles(" ".join(tokens), patterns))
        scores.append((-(overlap + relations), ordinal))
    selected = sorted(ordinal for _, ordinal in sorted(scores)[:_MAX_UNITS - 2])
    return [*spans[:2], *(spans[ordinal] for ordinal in selected)]


def _source(hit, ranges=None, *, question=None):
    text = hit["text"]
    if text is None:
        return None
    raw = text.encode()
    if len(raw) > _MAX_SOURCE_BYTES:
        raise ValueError("evidence candidates must be chunks of at most 256 KiB")
    meta = hit.get("metadata") or {}
    if not isinstance(meta, dict):
        meta = {}
    observation_key = meta.get("observationKey")
    if observation_key is not None and (
        not isinstance(observation_key, str) or not observation_key.strip() or len(observation_key.encode()) > 256
    ):
        raise ValueError("observationKey must contain 1..=256 UTF-8 bytes")
    title = meta.get("title")
    if not isinstance(title, str) or not title.strip():
        title = hit["documentId"]
    title = " ".join(title.split())[:256]
    start_byte = hit["startByte"]
    if start_byte < 0 or hit["endByte"] != start_byte + len(raw):
        raise ValueError("search hit does not address its retained UTF-8 text")
    units = []
    retained = meta.get("evidenceRanges") if ranges is None else None
    if ranges is not None:
        spans = _supplied_ranges(raw, ranges)
    elif retained is not None:
        spans = _retained_ranges(raw, retained, start_byte)
    else:
        spans = (span for span in _span_ranges(text)
                 if not (span[0] == 0 and span[2] == title and "\n" in text))
        spans = islice(spans, 256)
    if question is not None and ranges is None:
        spans = _focused_ranges(spans, question)
    for start, end, line in spans:
        units.append(EvidenceSpan(hit["documentId"], hit["version"], hit["sourceUri"],
                                  start_byte + start, start_byte + end, line))
        if len(units) == _MAX_UNITS:
            break
    return _Source(title, tuple(units), *_validity(meta), observation_key)


def _validity(meta):
    start, end = meta.get("validFrom"), meta.get("validUntil")
    if any(value is not None and type(value) is not int for value in (start, end)):
        raise ValueError("evidence validity bounds must be integer Unix seconds")
    if start is not None and end is not None and start >= end:
        raise ValueError("an evidence validity interval must be increasing")
    return start, end


def _active(source, as_of):
    return as_of is None or ((source.valid_from is None or source.valid_from <= as_of)
                            and (source.valid_until is None or as_of < source.valid_until))


class _Selector:
    def __init__(self, question, sources, count_tokens, budget):
        self.sources = sources
        self.count = count_tokens
        self.budget = budget
        self.aliases = [_aliases(source.title) for source in sources]
        self.asked = " " + " ".join(_words(question)) + " "
        matches = self.find_anchors(question)
        self.anchors = [doc for _, _, doc in matches]
        end = 0
        residual = []
        for start, stop, _ in matches:
            residual.append(self.asked[end:start])
            end = stop
        residual.append(self.asked[end:])
        self.residual = " " + " ".join(residual) + " "
        self.focus = _terms(self.residual.split())
        self.requested = _roles(self.residual)
        self.time = bool(_WHEN.search(self.residual))
        self.place = bool(_WHERE.search(self.residual))
        self.quantity = bool(_QUANTITY.search(self.residual))
        between = self.asked[matches[0][1]-1:matches[1][0]+1].strip() if len(matches) == 2 else ""
        self.compare = (between in ("or", "versus")
                        or between == "and" and bool(_COMPARISON.search(self.residual) or " between " in self.residual))
        self.revision = bool(_REVISION.search(self.residual) or _NEGATIVE.search(self.residual))
        self.parent = "grandmother" in self.residual or "grandfather" in self.residual
        relevant = self.requested | ({"place"} if self.place else set()) | ({"parent"} if self.parent else set())
        self.role_patterns = tuple((name, pattern) for name, pattern in _RELATIONS.items() if name in relevant)
        self.bridge = next((r for r in _BINDINGS if r in self.requested), None)
        self.nested = self.bridge is not None and (
            self.parent or bool(self.requested - {self.bridge}) or self.place
            or (self.time and self.bridge not in {"creation", "succession"})
        ) and bool(self.parent or not self.compare or _CHAIN.search(self.residual))
        self.groups = {}
        self.used = set()
        self.cost = 0
        self.title_costs = [self.count(source.title + "\n") for source in sources]
        self.units = self.make_units()
        self.bound = set()
        self.observations = any(source.observation_key is not None for source in sources)
        self.ambiguous = any(sum(alias in variants for variants in self.aliases) > 1
                             for doc in self.anchors for alias in self.aliases[doc])

    def find_anchors(self, question):
        raw_words = _WORD.findall(unicodedata.normalize("NFKC", question))
        matches = []
        for doc, aliases in enumerate(self.aliases):
            for alias_index, alias in enumerate(aliases):
                pos = self.asked.find(alias)
                if pos >= 0 and alias != "  " and alias.strip() not in _STOP:
                    first = len(self.asked[:pos].split())
                    size = len(alias.split())
                    surface = raw_words[first:first + size]
                    if _roles(alias) and len(surface) == size and all(s.islower() for s in surface):
                        continue
                    matches.append((pos, -len(alias), alias_index, doc))
                    break
        occupied = -1
        out = []
        for pos, length, _, doc in sorted(matches):
            if pos < occupied:
                continue
            stop = pos - length
            out.append((pos, stop, doc))
            occupied = stop - 1
        return out[:2]

    def make_units(self):
        question = _terms(tuple(self.asked.split()))
        by_source = []
        counts = Counter()
        total = 0
        for source in self.sources:
            words = [_words(span.text) for span in source.units]
            values = [_terms(w) for w in words]
            counts.update(word for terms in values for word in terms & question)
            total += len(values)
            by_source.append(zip(words, values))
        weights = {word: math.log1p(total / (1 + df)) for word, df in counts.items()}
        normalizer = max(2.0, sum(weights.get(w, 0) for w in sorted(self.focus)) ** 0.6)
        for doc, records in enumerate(by_source):
            by_source[doc] = [
                self.make_unit(doc, ordinal, words, terms, weights, normalizer)
                for ordinal, (words, terms) in enumerate(records)
            ]
        return by_source

    def make_unit(self, doc, ordinal, words, terms, weights, normalizer):
        span = self.sources[doc].units[ordinal]
        normalized = " " + " ".join(words) + " "
        roles = _roles(normalized, self.role_patterns)
        match = sum(weights[w] * (1.0 if w in self.focus else 0.4) for w in sorted(terms & weights.keys()))
        match /= normalizer
        affinity = (match + 0.25 * len(roles & self.requested)
                    + 0.40 / (1 + ordinal * 1.3) + 0.62 / (1 + doc * 0.5))
        if self.time and _YEAR.search(span.text):
            affinity += 0.42
        if self.time and roles & self.requested & _EVENT:
            affinity += 0.30
        if self.time and self.requested & _EVENT and _LIFESPAN.search(span.text):
            affinity += 0.36
        if self.quantity and any(word.isdecimal() for word in words):
            affinity += 0.40
        negative = bool(_NEGATIVE.search(normalized))
        revised = bool(_REVISION.search(normalized))
        if self.revision and (negative or revised):
            affinity += 0.28
        return _Unit(doc, ordinal, span, words, normalized, terms, roles, self.count(span.text + "\n"),
                     affinity, negative, revised)

    def terminal(self, unit):
        if unit.terminal_score is None:
            requested = (self.requested - {self.bridge}) if not self.parent else {"parent"}
            roles = unit.roles & requested
            date = bool(self.time and _YEAR.search(unit.span.text))
            life = bool(requested & {"birth", "death"} and _LIFESPAN.search(unit.span.text))
            geographic = bool(self.place and _PLACE_NAME.search(unit.span.text))
            unit.terminal_score = (
                (1.0 if roles else 0.0) + (0.52 if life and not self.place else 0.0)
                + (0.44 if date else 0.0) + (0.35 if geographic else 0.0)
                + (0.45 if geographic and roles & _EVENT else 0.0)
                + (0.28 if self.place and ("place" in unit.roles or unit.ordinal == 0) else 0.0)
            )
        return unit.terminal_score

    def grounding(self, unit):
        blocks = self.units[unit.source]
        if unit.ordinal == 0:
            return (unit,)
        prior = blocks[unit.ordinal - 1]
        if self.sources[unit.source].grouped and not 0 <= unit.span.start_byte - prior.span.end_byte <= 2:
            return (unit,)
        if (not prior.span.text.endswith((".", "!", "?"))
                or _ANAPHOR.match(unit.normalized.strip()) and len(unit.words) <= 9):
            return prior, unit
        return (unit,)

    def binding(self, unit, doc):
        if not _contains(unit, self.aliases[doc]):
            return 0
        if not self.nested:
            if not any(len(alias.split()) > 1 and alias in unit.normalized for alias in self.aliases[doc]):
                return 0.25 if self.aliases[doc][0] in unit.normalized else 0.0
            return 0.68 if unit.source in self.anchors or unit.ordinal == 0 else 0.28
        if self.bridge not in unit.roles:
            return 0
        score = 0
        for match in _RELATIONS[self.bridge].finditer(unit.normalized):
            tail = unit.normalized[match.end():]
            for alias in self.aliases[doc]:
                position = tail.find(alias)
                if position < 0:
                    continue
                intervening = tail[:position]
                distance = len(intervening.split())
                if distance > 8:
                    continue
                strength = 1.06 - distance * 0.045
                if self.bridge == "parent":
                    mother = "maternal" in self.asked or " mother " in self.residual
                    if (" and " in intervening) == mother or ("mother" if mother else "father") in match[0]:
                        strength += 0.30
                score = max(score, strength)
        return score

    def alternatives(self, doc, joint):
        direct = [(unit.affinity, self.grounding(unit)) for unit in self.units[doc]]
        paths = []
        if joint and (not self.compare or self.nested):
            targets = {}
            for unit in self.units[doc]:
                for other, candidates in enumerate(self.units):
                    if doc == other or (self.compare and other in self.anchors):
                        continue
                    if self.sources[doc].title == self.sources[other].title:
                        continue
                    binding = self.binding(unit, other)
                    if not binding:
                        continue
                    if other not in targets:
                        targets[other] = sorted(candidates, key=lambda u: -(self.terminal(u) + u.affinity))[:2]
                    for target in targets[other]:
                        terminal = self.terminal(target)
                        if target.span.text == unit.span.text:
                            continue
                        new_terms = len((target.terms - unit.terms) & self.focus)
                        paths.append((unit.affinity + target.affinity * 0.35 + terminal * 0.48
                                      + binding + 0.08 * new_terms, self.grounding(unit) + self.grounding(target)))
        return sorted(direct + paths, key=lambda row: -row[0])[:10]

    def price(self, units):
        sources = {unit.source for unit in units if unit.source not in self.groups}
        new = {(unit.source, unit.ordinal): unit.cost for unit in units
               if (unit.source, unit.ordinal) not in self.used}
        return sum(self.title_costs[source] for source in sources) + sum(new.values())

    def add(self, units):
        self.cost += self.price(units)
        for unit in units:
            self.groups.setdefault(unit.source, set()).add(unit.ordinal)
            self.used.add((unit.source, unit.ordinal))

    def start(self, joint):
        roots = self.anchors
        if not roots:
            roots = list(range(min(3, len(self.sources))))
        alternatives = [self.alternatives(root, joint) for root in roots]
        best = None
        if self.compare and len(self.anchors) == 2:
            for va, a in alternatives[0]:
                for vb, b in alternatives[1]:
                    if a[-1].source == b[-1].source:
                        continue
                    units = a + b
                    if self.price(units) <= self.budget and (best is None or va + vb > best[0]):
                        best = va + vb, units
        else:
            for options in alternatives:
                for score, units in options:
                    if self.price(units) <= self.budget and (best is None or score > best[0]):
                        best = score, units
        if best is None:
            return "ranked"
        self.add(best[1])
        if len(self.groups) > (2 if self.compare else 1):
            if self.nested and self.anchors and not self.ambiguous and len(self.groups) == 2 * len(self.anchors):
                self.bound.update(self.groups)
            return "joint_comparison" if self.compare else "joint"
        return "direct_comparison" if self.compare else "direct"

    def competes(self, first, second):
        if first.negative == second.negative and first.revised == second.revised:
            return False
        if first.source == second.source:
            return bool(first.all_roles() & second.all_roles())
        key = self.sources[first.source].observation_key
        return key is not None and key == self.sources[second.source].observation_key

    def fill(self):
        restrict = ((self.compare and not self.nested or self.bound)
                    and not (self.revision or self.ambiguous or self.observations))
        chosen = [self.units[doc][ordinal] for doc, ordinal in sorted(self.used)]
        covered = set().union(*(unit.terms & self.focus for unit in chosen))
        sources_by_text = {}
        for unit in chosen:
            sources_by_text.setdefault(unit.span.text, set()).add(unit.source)
        eligible = [
            [(unit, self.grounding(unit), unit.terms & self.focus) for unit in blocks]
            for blocks in self.units
        ]
        while self.cost < self.budget:
            best = None
            remaining = self.budget - self.cost
            for doc, candidates in enumerate(eligible):
                if restrict and self.groups and doc not in self.groups:
                    continue
                selected = self.groups.get(doc, ())
                peers = [self.units[doc][i] for i in selected]
                title = 0 if selected else self.title_costs[doc]
                for unit, closure, terms in candidates:
                    if unit.ordinal in selected:
                        continue
                    group = tuple(u for u in closure if u.ordinal not in selected)
                    if self.sources[doc].grouped and any(
                        u.span.start_byte < peer.span.end_byte and peer.span.start_byte < u.span.end_byte
                        for u in group for peer in peers
                    ):
                        continue
                    price = title + sum(u.cost for u in group)
                    if price > remaining:
                        continue
                    if any(len(unit.terms & p.terms) >= 0.8 * max(len(unit.terms), len(p.terms), 1)
                           and unit.negative == p.negative and unit.revised == p.revised for p in peers):
                        continue
                    conflict = any(self.competes(unit, p) for p in (chosen if self.observations else peers))
                    recorded = sources_by_text.get(unit.span.text)
                    copies = bool(recorded and (doc not in recorded or len(recorded) > 1))
                    related = self.terminal(unit) if self.nested and selected else 0
                    adjacent = unit.ordinal - 1 in selected or unit.ordinal + 1 in selected
                    intro = unit.ordinal == 0 and bool(selected)
                    affinity = (unit.affinity + 0.36 * bool(selected) + 0.72 * intro + 0.20 * adjacent
                                + 0.30 * related + 0.35 * conflict - 0.16 * len(selected)
                                + 0.22 * len(terms - covered) - 0.70 * copies)
                    score = affinity / (max(1, price) / 24) ** 0.30
                    if best is None or score > best[0]:
                        best = score, group
            if best is None:
                break
            group = best[1]
            self.add(group)
            for unit in group:
                chosen.append(unit)
                covered.update(unit.terms & self.focus)
                sources_by_text.setdefault(unit.span.text, set()).add(unit.source)
            yield group

    def render(self, route):
        context = []
        units = []
        core_sources = self.bound
        sources = (sorted(self.groups, key=lambda doc: doc in core_sources)
                   if core_sources and not (self.compare or self.revision or self.observations) else self.groups)
        for doc in sources:
            ordinals = self.groups[doc]
            context.append(self.sources[doc].title)
            for ordinal in sorted(ordinals):
                unit = self.units[doc][ordinal]
                context.append(unit.span.text)
                units.append(unit)
        joined = "\n".join(context) + "\n" if context else ""
        conflicts = tuple(ObservationConflict(peer.span, unit.span)
                          for i, unit in enumerate(units) for peer in units[:i] if self.competes(peer, unit))
        return Evidence(joined, self.count(joined), tuple(unit.span for unit in units), route, conflicts)

    def finish(self, route):
        added = list(self.fill())
        delivery = self.render(route)
        while delivery.tokens > self.budget and added:
            for unit in added.pop():
                selected = self.groups[unit.source]
                selected.remove(unit.ordinal)
                if not selected:
                    del self.groups[unit.source]
            delivery = self.render(route)
        if delivery.tokens > self.budget:
            return Evidence("", self.count(""), (), "unfit")
        return delivery

    def select(self, joint=True):
        return self.finish(self.start(joint))


def _validate_request(question, count_tokens, max_tokens, as_of):
    if not isinstance(question, str) or not question.strip() or len(question.encode()) > 4096:
        raise ValueError("question must contain 1..=4096 UTF-8 bytes")
    if type(max_tokens) is not int or not 1 <= max_tokens <= 4096:
        raise ValueError("max_tokens must be in 1..=4096")
    if as_of is not None and type(as_of) is not int:
        raise ValueError("as_of must be integer Unix seconds")
    if not callable(count_tokens):
        raise TypeError("count_tokens must be a callable")


def _group_documents(sources):
    groups = {}
    for source in sources:
        first = source.units[0]
        chunks = groups.setdefault(first.document_id, [])
        if chunks and (first.version, first.source_uri) != (chunks[0].units[0].version, chunks[0].units[0].source_uri):
            raise ValueError("candidate chunks mix revisions of one document")
        chunks.append(source)
    for head, *tail in groups.values():
        if not tail:
            yield head
            continue
        metadata = head.title, head.valid_from, head.valid_until, head.observation_key
        if any((chunk.title, chunk.valid_from, chunk.valid_until, chunk.observation_key) != metadata for chunk in tail):
            raise ValueError("candidate chunks mix evidence metadata for one document revision")
        units = {}
        for chunk in (head, *tail):
            for unit in chunk.units:
                offset = unit.start_byte, unit.end_byte
                if units.setdefault(offset, unit) != unit:
                    raise ValueError("candidate chunks disagree on retained evidence text")
        ordered = tuple(units[offset] for offset in sorted(units))
        widest = ordered[0]
        for unit in ordered[1:]:
            overlap = min(unit.end_byte, widest.end_byte) - unit.start_byte
            if overlap > 0:
                start = unit.start_byte - widest.start_byte
                if widest.text.encode()[start:start + overlap] != unit.text.encode()[:overlap]:
                    raise ValueError("candidate chunks disagree on retained evidence text")
            if unit.end_byte > widest.end_byte:
                widest = unit
        yield replace(head, units=ordered, grouped=True)


def _select(question, candidates, count_tokens, max_tokens, as_of, *, joint=True):
    _validate_request(question, count_tokens, max_tokens, as_of)
    sources = tuple(source for source in candidates if source and source.units and _active(source, as_of))
    if len(sources) > _MAX_SOURCES:
        raise ValueError("evidence selection takes up to six candidate chunks")
    sources = tuple(_group_documents(sources))

    def count(text):
        tokens = count_tokens(text)
        if type(tokens) is not int or tokens < 0 or (not text and tokens):
            raise ValueError("count_tokens must return a nonnegative count, with zero for empty text")
        return tokens

    return _Selector(question, sources, count, max_tokens).select(joint)


def select_evidence(question, hits, *, count_tokens, max_tokens=256, as_of=None, ranges=None):
    """Select exact spans from up to six ranked WARM document search hits.

    The application supplies its context tokenizer. Headings use the source's
    title metadata or document ID. Optional validFrom/validUntil metadata
    expresses an inclusive/exclusive interval in Unix seconds. Set as_of to
    constrain active observations. The version and range always refer to the
    text in the supplied hit. To use an application's original passage layout,
    pass one sequence of chunk-relative UTF-8 byte ranges per hit.
    Sources with the same optional observationKey can report opposing claims.
    """
    _validate_request(question, count_tokens, max_tokens, as_of)
    if len(hits) > _MAX_SOURCES:
        raise ValueError("evidence selection takes up to six candidate chunks")
    if ranges is None:
        ranges = (None,) * len(hits)
    if len(ranges) != len(hits):
        raise ValueError("evidence ranges must be parallel to candidate hits")
    return _select(question, tuple(_source(hit, spans, question=question) for hit, spans in zip(hits, ranges)),
                   count_tokens, max_tokens, as_of)


def acquire_evidence_candidates(store, question, *, as_of=None, options=None, title_index=None):
    """Acquire up to six candidates with WARM search and verified follow-up reads.

    Optional title_index maps lowercase Unicode words joined with spaces to lists or
    tuples of document IDs. A unique alias must also match the current retained title.
    With caller scope, title lookup uses filtered searches within the allowed document IDs.
    """
    from ._acquisition import acquire

    _validate_request(question, len, 256, as_of)
    return acquire(store, question, options, as_of, title_index)


def search_evidence(store, question, *, count_tokens, max_tokens=256, as_of=None, options=None,
                    title_index=None):
    """Acquire candidates at one WARM revision and select exact supporting spans."""
    _validate_request(question, count_tokens, max_tokens, as_of)
    candidates = acquire_evidence_candidates(store, question, as_of=as_of, options=options, title_index=title_index)
    return select_evidence(question, candidates.hits, count_tokens=count_tokens,
                           max_tokens=max_tokens, as_of=as_of)
