#!/usr/bin/env python3
"""Fail when the public Rust API needs a larger version bump than Cargo.toml has.

`cargo semver-checks` compares it with the last published release. Until the version is bumped, a
break is accepted when the "Upgrading from X.Y:" note under [Unreleased] in CHANGELOG.md names it.
"""

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# Every feature with a public Rust surface; `experimental*` is not covered by the policy.
FEATURES = (
    "cli,conversation-memory,experience,keychain,local-models,private-search,provenance-scitt,"
    "security,server"
)


def broken_items(report: str) -> list[str]:
    """The name of each item under a "Failed in:" heading, such as `field Recalled.aliases in ...`."""
    items, listing = [], False
    for line in report.splitlines():
        if line.strip() == "Failed in:":
            listing = True
        elif listing and line.startswith("  "):
            words = line.split()
            path = words[1] if re.fullmatch(r"[a-z]+", words[0]) and len(words) > 1 else words[0]
            items.append(re.findall(r"\w+", path)[-1])
        else:
            listing = False
    return items


def verdict(report: str, changelog: str) -> str | None:
    """Why a failed check stands, or None when the changelog accounts for every break."""
    versions = re.search(r"Checking warm-rust v(\S+) -> v(\S+) ", report)
    if "Summary semver requires new" not in report or not versions:
        return "cargo semver-checks did not finish"
    published, current = versions.groups()
    if current != published:
        return f"version {current} is too small a bump from {published} for these changes"
    items = broken_items(report)
    if not items:
        return "no broken item could be read from the report"
    heading = f"Upgrading from {published.rpartition('.')[0]}:"
    unreleased = changelog.partition("## [Unreleased]")[2].partition("\n## [")[0]
    note = unreleased.partition(f"\n{heading}\n")[2].partition("\n### ")[0]
    missing = sorted({item for item in items if f"`{item}`" not in note})
    if missing:
        return f'name these under "{heading}" in [Unreleased] in CHANGELOG.md: {", ".join(missing)}'
    return None


def main() -> int:
    command = ["cargo", "semver-checks", "--package", "warm-rust", "--color", "never"]
    command += ["--only-explicit-features", "--features", FEATURES]
    check = subprocess.run(
        command, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True
    )
    print(check.stdout)
    if check.returncode == 0:
        return 0
    reason = verdict(check.stdout, (ROOT / "CHANGELOG.md").read_text(encoding="utf-8"))
    if reason:
        print(f"error: {reason}", file=sys.stderr)
        return 1
    print("The API breaks are unreleased, and CHANGELOG.md says how to upgrade.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
