# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Matched retrieval components using the same passage pool, lexical index, and budget."""

import re
from time import perf_counter_ns

import numpy as np

from evidence import NAME, QUALIFIER, terms, words


def page_rank(order, router):
    n = len(order)
    graph = np.eye(n)
    for i, targets in router.links.items():
        for t in targets:
            graph[router.docs[i], t] += 1
    graph /= graph.sum(axis=1, keepdims=True)
    seed = np.zeros(n)
    seed[order[:3]] = 1 / np.arange(1, min(n, 3) + 1)
    seed /= seed.sum()
    reach = seed.copy()
    for _ in range(20):
        reach = 0.5 * seed + 0.5 * reach @ graph
    return np.argsort(-reach, kind="stable")


def entity_scope(question, order, titles):
    query = " " + " ".join(words(question)) + " "
    focused = [i for i in order if " " + " ".join(words(titles[i])) + " " in query]
    return focused or order


def fit_groups(groups, router, budget, enc, started):
    src = router.sources
    used_docs, selected, chosen = set(), set(), []
    remaining = budget
    for group in groups:
        new = set(group) - selected
        docs = {router.docs[i] for i in new}
        cost = sum(src.cost[i] for i in new) + sum(src.header_cost[d] for d in docs - used_docs)
        if new and cost <= remaining:
            chosen.append(tuple(sorted(new)))
            selected.update(new)
            used_docs.update(docs)
            remaining -= cost
    return router.deliver(chosen, enc, budget, perf_counter_ns() - started)


def card_hops(case, query, router, order, budget, enc):
    """Algorithm 1 card ordering and hydration, with shared lexical scores in place of cosine."""
    started = perf_counter_ns()
    src = router.sources
    k = 5
    questions_anchors = {name.casefold() for name in NAME.findall(case.question)}
    anchor_rows = [tuple(dict.fromkeys(NAME.findall(sentence)))
                   for p in case.passages for sentence in p.sentences]
    lex, _ = router.score(query)
    ranked = sorted(range(len(lex)), key=lambda i: (-lex[i], i))[:2 * k]
    wh = re.search(r"\b(when|where|who|how many)\b", case.question, re.IGNORECASE)
    wants_named = bool(wh and wh.group().casefold() in ("where", "who"))
    seeds = sorted(ranked, key=lambda i: (
        -(lex[i] + 0.10 * len(questions_anchors & {n.casefold() for n in anchor_rows[i]})
          + 0.05 * (bool(anchor_rows[i]) if wants_named else bool(wh and router.qualifier[i]))), i))[:k]
    anchors = list(dict.fromkeys(
        value for i in seeds[:3] for value in (*anchor_rows[i], src.headers[router.docs[i]])
    ))[:8]
    extended = sorted(set(query) | terms(" ".join(anchors)).keys())
    hop, _ = router.score(extended)
    second = [i for i in sorted(range(len(hop)), key=lambda i: (-hop[i], i))[:2 * k] if i not in seeds][:k]
    cards = (seeds[:max(2, k - len(second))] + second)[:k + 2]
    windows = [
        range(max(i - 1, src.ends[router.docs[i]]), min(i + 2, src.ends[router.docs[i] + 1]))
        for i in cards
    ]
    return fit_groups(windows, router, budget, enc, started)


def repair_coverage(case, query, router, order, budget, enc):
    """Repair component with a lexical coverage matrix and no learned verifier."""
    started = perf_counter_ns()
    _, masks = router.score(query)
    cover = []
    for doc in range(len(order)):
        mask = 0
        for i in range(router.sources.ends[doc], router.sources.ends[doc + 1]):
            mask |= masks[i]
        cover.append(mask)
    chosen = list(order[:4])
    covered = 0
    for d in chosen:
        covered |= cover[d]
    candidates = [d for d in order if d not in chosen]
    while candidates:
        doc = max(candidates, key=lambda d: (cover[d] & ~covered).bit_count())
        if not cover[doc] & ~covered:
            break
        chosen.append(doc)
        covered |= cover[doc]
        candidates.remove(doc)
    source = router.sources
    groups = (range(source.ends[d], source.ends[d + 1]) for d in chosen)
    return fit_groups(groups, router, budget, enc, started)
