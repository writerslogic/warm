# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Apply the span reservation to the sources already represented in the delivery."""

from budgeted_fill import reserve, source_options


def select(selector):
    route = selector.start(joint=True)
    seed = {doc: set(ordinals) for doc, ordinals in selector.groups.items()}
    baseline = selector.finish(route)
    if not baseline.spans or selector.revision or selector.ambiguous or selector.observations:
        return baseline

    delivered = selector.groups
    selector.groups, selector.used, selector.cost = {}, set(), 0
    for doc, ordinals in delivered.items():
        kept = seed.get(doc, {min(ordinals)})
        selector.add(tuple(selector.units[doc][ordinal] for ordinal in sorted(kept)))

    remaining = selector.budget - selector.cost
    choices = (source_options(selector, doc, remaining) for doc in delivered)
    reserved = reserve(choices, remaining)
    if not reserved:
        return baseline

    selector.add(reserved)
    units = selector.units
    selector.units = [block if doc in delivered else [] for doc, block in enumerate(units)]
    try:
        result = selector.finish(route)
    finally:
        selector.units = units
    return baseline if result.route == "unfit" else result
