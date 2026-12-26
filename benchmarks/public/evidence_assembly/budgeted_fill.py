# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Reserve grounded additions together before the existing greedy fill."""


def reserve(options, budget):
    """Choose at most one grounded addition per source within the shared budget."""
    plans = {0: (0.0, ())}
    for choices in options:
        expanded = plans.copy()
        for used, (affinity, selected) in plans.items():
            for cost, gain, closure in choices:
                total = used + cost
                score = affinity + gain
                if total <= budget and (total not in expanded or score > expanded[total][0]):
                    expanded[total] = score, selected + closure

        plans = {}
        best = -1.0
        for cost, plan in sorted(expanded.items()):
            if plan[0] > best:
                plans[cost] = plan
                best = plan[0]
    _, selected = max(plans.values(), key=lambda plan: plan[0])
    return selected


def source_options(selector, doc, remaining):
    selected = selector.groups.get(doc, ())
    peers = tuple(selector.units[doc][i] for i in selected)
    choices = []
    for unit in selector.units[doc]:
        if unit.ordinal in selected:
            continue
        closure = tuple(part for part in selector.grounding(unit) if part.ordinal not in selected)
        cost = selector.price(closure)
        if cost > remaining:
            continue
        if any(part.span.start_byte < peer.span.end_byte and peer.span.start_byte < part.span.end_byte
               for part in closure for peer in peers):
            continue
        if any(len(unit.terms & peer.terms) >= 0.8 * max(len(unit.terms), len(peer.terms), 1)
               and (unit.negative, unit.revised) == (peer.negative, peer.revised) for peer in peers):
            continue
        choices.append((cost, unit.affinity, closure))
    return choices


def select(selector):
    route = selector.start(joint=True)
    if selector.revision or selector.ambiguous or selector.observations:
        return selector.finish(route)

    restricted = selector.compare and not selector.nested or selector.bound
    if restricted and not selector.groups:
        return selector.finish(route)
    docs = selector.groups if restricted else range(len(selector.sources))
    remaining = selector.budget - selector.cost
    choices = (source_options(selector, doc, remaining) for doc in docs)
    reserved = reserve(choices, remaining)
    if not reserved:
        return selector.finish(route)

    groups = {doc: set(ordinals) for doc, ordinals in selector.groups.items()}
    used, cost = selector.used.copy(), selector.cost
    selector.add(reserved)
    delivery = selector.finish(route)
    if delivery.route == "unfit":
        selector.groups, selector.used, selector.cost = groups, used, cost
        return selector.finish(route)
    return delivery
