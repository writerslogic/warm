# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Label-blind planning and acquisition over source-grounded title mentions."""

from collections import defaultdict
from dataclasses import dataclass
import re

from corpus import source_key
from evidence import NAME, terms
from native import merge


RELATIONS = {name: re.compile(r"\b(?:" + forms + r")\b") for name, forms in {
    "birth": r"born|birth|birthplace",
    "death": r"die|died|dead|death",
    "direction": r"direct|directed|directing|director|directors",
    "writing": r"wrote|write|written|author|authors|writing|screenplay",
    "production": r"produce|produced|producer|producers",
    "creation": r"created|create|creator|founded|founder|founded",
    "performance": r"starring|starred|stars|played|portrayed|actor|actress|cast",
    "composition": r"composed|composer|composers",
    "spouse": r"married|spouse|wife|husband",
    "parent": r"father|mother|parents?|daughter|son",
    "place": r"located|country|nationality|city|state|county|province|capital",
    "date": r"released|premiered|published|year",
    "education": r"graduated|attended|studied|educated|college|university|school",
}.items()}
REVISIONS = re.compile(r"\b(not|never|except|previously|originally|corrected|denied|disputed|revised|instead|formerly)\b")
MAX_SEED_SENTENCES = 8
MAX_TARGETS = 24


def relations(text):
    return {name for name, pattern in RELATIONS.items() if pattern.search(text)}


@dataclass(frozen=True)
class Witness:
    source: str
    ordinal: int
    target: str
    alias: tuple
    identity_count: int
    text: str


def witnesses(source, titles, sentences=MAX_SEED_SENTENCES):
    for ordinal, text in enumerate(source.passage.sentences[:sentences]):
        for alias, keys in titles.matches(text):
            if len(keys) <= 4:
                for key in keys:
                    if key != source.id:
                        yield Witness(source.id, ordinal, key, alias, len(keys), text)


def plausible_binding(text, family, alias):
    canonical = source_key(text)
    for match in RELATIONS[family].finditer(canonical):
        tail = " " + " ".join(canonical[match.end():].split()[:10]) + " "
        if " " + " ".join(alias) + " " in tail:
            return True
    return False


def planned(query, titles, matches, anchors, *, verify=True):
    if len(matches) != 1 or len(anchors) != 1 or len(matches[0][0]) < 2:
        return anchors
    requested = relations(source_key(query.question))
    if len(requested) != 2:
        return anchors
    source = query.sources[anchors[0]]
    bindings = defaultdict(set)
    for witness in witnesses(source, titles, sentences=4):
        if REVISIONS.search(source_key(witness.text)):
            continue
        for family in requested:
            if plausible_binding(witness.text, family, witness.alias):
                bindings[witness.target, family].add(witness.identity_count)
    if len(bindings) != 1:
        return anchors
    (target, family), ambiguity = next(iter(bindings.items()))
    if ambiguity != {1}:
        return anchors
    if not query.fetch([target]):
        query.trace.append("missing_binding")
        return anchors
    query.trace.append("binding_probe")
    terminal = next(iter(requested - {family}))
    text = source_key(" ".join(query.sources[target].passage.sentences[:4]))
    if verify and (terminal not in relations(text) or REVISIONS.search(text)):
        return anchors
    query.trace.append("closed_binding")
    return [source.id, target]


def acquisition_frontier(query, titles, seeds):
    requested = set(terms(query.question))
    roles = relations(source_key(query.question))
    asks_revision = REVISIONS.search(source_key(query.question))
    best = {}
    for rank, key in enumerate(seeds[:4]):
        source = query.sources[key]
        residual = requested - terms(source.passage.title).keys()
        for link in witnesses(source, titles):
            if link.target in query.sources:
                continue
            cue = source_key(link.text)
            local_terms = set(terms(cue))
            value = (0.8 / (1 + rank) + 0.3 / (1 + link.ordinal)
                     + 0.22 * len(residual & local_terms)
                     + 0.4 * len(roles & relations(cue))
                     + 0.08 * min(len(link.alias), 4)
                     - 0.15 * (link.identity_count - 1))
            if asks_revision and REVISIONS.search(cue):
                value += 0.8
            if link.target not in best or value > best[link.target][0]:
                best[link.target] = (value, link)
    return dict(sorted(best.items(), key=lambda item: (-item[1][0], item[0]))[:MAX_TARGETS])


def active(query, titles, anchors, *, adapt=True):
    seeds = merge(anchors, query.search(5, dense=True))
    frontier = acquisition_frontier(query, titles, seeds)
    if not frontier:
        query.trace.append("no_bridge")
        return merge(seeds, query.search(query.remaining))
    first = next(iter(frontier.values()))[1]
    residual = terms(query.question).keys() - terms(query.sources[first.source].passage.title).keys()
    probe = " ".join(sorted(residual)) if adapt else query.question
    found = query.search(4, text=probe or query.question, ids=list(frontier))
    if not found:
        found = query.fetch(list(frontier)[:2])
        query.trace.append("literal_probe")
    else:
        query.trace.append("scoped_probe")
    if not found:
        return merge(seeds, query.search(query.remaining))
    values = {key: frontier[key][0] + 0.8 / (1 + rank) for rank, key in enumerate(found)}
    found.sort(key=lambda key: -values[key])
    best = frontier[found[0]][1]
    # Carry the source of the most promising bridge into the delivery pool with its endpoint.
    return merge(anchors, seeds[:1], [best.source, found[0]], seeds[1:3], found[1:], seeds,
                 query.search(query.remaining))


def choose_probe(query, titles, seeds, *, peer=True):
    frontier = acquisition_frontier(query, titles, seeds)
    if not frontier:
        return None
    found = query.search(3, ids=list(frontier))
    if not found:
        found = query.fetch(list(frontier)[:1])
    if not found:
        return None
    question = set(terms(query.question))
    roles = relations(source_key(query.question))

    def strength(key):
        value, path = frontier[key]
        origin = set(terms(query.sources[path.source].passage.title + " " + path.text))
        target = query.sources[key].passage
        lead = source_key(" ".join(target.sentences[:3]))
        new_terms = (question - origin) & terms(lead).keys()
        cue_roles = relations(source_key(path.text))
        return value + 0.3 * len(new_terms) + 0.45 * len((roles - cue_roles) & relations(lead))

    if peer:
        found.sort(key=strength, reverse=True)
    link = frontier[found[0]][1]
    return link, found


def adaptive_acquisition(query, titles, anchors, *, peer=True, pin=True):
    seeds = merge(anchors, query.search(5, dense=True))
    result = choose_probe(query, titles, seeds, peer=peer)
    if result is None:
        query.trace.append("no_bridge")
        return merge(seeds, query.search(query.remaining))
    best, related = result
    query.trace.append("scoped_probe")
    if pin:
        query.pinned.add((best.source, best.ordinal))
    pair = [best.source, best.target]
    return merge(anchors, pair, seeds[:3], related, seeds, query.search(query.remaining))


def adaptive_plan(query, titles, anchors, *, verify=True):
    if len(anchors) != 1:
        return None
    probe = choose_probe(query, titles, anchors)
    if probe is None:
        return None
    link, related = probe
    query.trace.append("binding_probe")
    requested = set(terms(query.question))
    origin = set(terms(query.sources[link.source].passage.title + " " + link.text))
    target = query.sources[link.target].passage
    lead = source_key(" ".join(target.sentences[:3]))
    terminal = requested - origin
    support = terminal & terms(lead).keys()
    alternative_roles = relations(source_key(query.question)) - relations(source_key(link.text))
    verified = (link.identity_count == 1 and len(link.alias) >= 2 and link.ordinal < 3
                and bool(support or alternative_roles & relations(lead))
                and not REVISIONS.search(source_key(link.text + " " + lead)))
    if verify and not verified:
        return None
    query.trace.append("closed_binding")
    query.pinned.add((link.source, link.ordinal))
    return merge(anchors, [link.target], related)


def lexical_gap(query, titles, seeds):
    """Probe a name without a title binding, or look for a competing revision."""
    if not seeds or query.remaining < 2:
        return []
    asked = source_key(query.question)
    q_terms = set(terms(asked))
    seed = query.sources[seeds[0]].passage
    if REVISIONS.search(asked):
        hint = seed.title
        targets = query.search(2, text=hint + " correction corrected revised instead previously exception")
        query.trace.append("revision_probe")
    else:
        cues = []
        for ordinal, text in enumerate(seed.sentences[:4]):
            support = len(q_terms & terms(text).keys())
            if not support or ordinal > 1 and support < 2:
                continue
            for name in NAME.findall(text):
                key = source_key(name)
                if key in asked or key in source_key(seed.title) or len(key.split()) > 5:
                    continue
                if any(len(ids) == 1 for _, ids in titles.matches(name)):
                    continue
                cues.append((support, -ordinal, key))
        if not cues:
            return []
        hint = max(cues)[2]
        terminal = q_terms - terms(seed.title).keys()
        targets = query.search(2, text=hint + " " + " ".join(sorted(terminal)))
        query.trace.append("unbound_name_probe")
    return [d for d in targets if d not in seeds and " " + hint.casefold() + " " in
            " " + source_key(query.sources[d].passage.body) + " "]


def acquisition_v3(query, titles, anchors, *, gaps=True):
    seeds = merge(anchors, query.search(5, dense=True))
    probe = choose_probe(query, titles, seeds, peer=False)
    if probe is None:
        query.trace.append("no_bridge")
        gap = lexical_gap(query, titles, seeds) if gaps else []
        return merge(seeds[:2], gap, seeds, query.search(query.remaining))
    link, related = probe
    query.trace.append("scoped_probe")
    query.pinned.add((link.source, link.ordinal))
    peers = lexical_gap(query, titles, seeds) if gaps and REVISIONS.search(source_key(query.question)) else []
    return merge(anchors, [link.source, link.target], seeds[:2], peers, seeds[2:3], related, seeds,
                 query.search(query.remaining))


def planning_v3(query, titles, anchors, stop):
    if len(anchors) != 1:
        return acquisition_v3(query, titles, anchors)
    probe = choose_probe(query, titles, anchors)
    if probe is None:
        return acquisition_v3(query, titles, anchors)
    link, related = probe
    query.trace.append("binding_probe")
    query.pinned.add((link.source, link.ordinal))
    prefix = merge(anchors, [link.target], related)
    question = source_key(query.question)
    lead = source_key(" ".join(query.sources[link.target].passage.sentences[:3]))
    witness = source_key(link.text)
    origin = terms(query.sources[link.source].passage.title + " " + witness)
    uncovered = terms(question).keys() - origin.keys()
    roles = relations(question) - relations(witness)
    safe_to_close = (len(link.alias) >= 2 and link.identity_count == 1 and link.ordinal < 3
                     and bool(uncovered & terms(lead).keys() or roles & relations(lead))
                     and not REVISIONS.search(question + " " + witness + " " + lead))
    if stop == "unchecked" or stop == "validated" and safe_to_close:
        query.trace.append("closed_binding")
        return prefix
    suffix = query.search(4, dense=True)
    query.trace.append("reopened_binding")
    gaps = lexical_gap(query, titles, merge(anchors, suffix)) if REVISIONS.search(question) else []
    return merge(prefix[:2], suffix[:2], gaps, prefix[2:], suffix, query.search(query.remaining))
