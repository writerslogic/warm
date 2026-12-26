#!/usr/bin/env python3
# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
"""Check that every declared operation exists in each binding, and write the parity table.

`bindings/parity.json` names each stable operation and how each binding spells it. A binding that
leaves one out on purpose says why. Run without arguments to update docs/reference/bindings.md,
`--check` to fail when an operation is gone or the page is stale.
"""
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PAGE = ROOT / "docs/reference/bindings.md"
START, END = "<!-- parity:start -->", "<!-- parity:end -->"


def declared(spec: dict) -> set[str]:
    names: set[str] = set()
    for source in spec["sources"]:
        text = (ROOT / source).read_text()
        if scope := spec.get("scope"):
            match = re.search(scope, text, re.S | re.M)
            if not match:
                sys.exit(f"{source}: nothing matches the scope {scope!r}")
            text = match.group(0)
        names.update(re.findall(spec["pattern"], text, re.M))
    return names


def main() -> int:
    manifest = json.loads((ROOT / "bindings/parity.json").read_text())
    bindings = manifest["bindings"]
    found = {key: declared(spec) for key, spec in bindings.items()}
    errors, rows, notes = [], [], []
    for operation, names in manifest["operations"].items():
        if unknown := names.keys() - bindings.keys():
            errors.append(f"{operation}: unknown bindings {sorted(unknown)}")
        cells = []
        for key, spec in bindings.items():
            entry = names.get(key)
            if entry is None:
                errors.append(f"{operation}: {spec['title']} is neither named nor excluded")
                cells.append("?")
            elif isinstance(entry, dict):
                if entry["absent"] not in notes:
                    notes.append(entry["absent"])
                cells.append(f"no ({notes.index(entry['absent']) + 1})")
            else:
                if entry not in found[key]:
                    errors.append(f"{operation}: {spec['title']} no longer has `{entry}`")
                cells.append(f"`{entry}`")
        rows.append(f"| {operation} | " + " | ".join(cells) + " |")
    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1

    header = ["Operation"] + [spec["title"] for spec in bindings.values()]
    table = ["| " + " | ".join(header) + " |", "|" + "---|" * len(header), *rows, ""]
    table += [f"{number}. {note}" for number, note in enumerate(notes, 1)]
    text = PAGE.read_text()
    head, rest = text.split(START)
    tail = rest.split(END)[1]
    updated = head + START + "\n" + "\n".join(table) + "\n" + END + tail
    if "--check" in sys.argv[1:]:
        if updated != text:
            print("docs/reference/bindings.md is stale: run scripts/ci/binding-parity.py", file=sys.stderr)
            return 1
    else:
        PAGE.write_text(updated)
    print(f"{len(rows)} operations agree in {len(bindings)} bindings")
    return 0


if __name__ == "__main__":
    sys.exit(main())
