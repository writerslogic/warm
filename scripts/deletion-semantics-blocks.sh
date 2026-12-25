#!/usr/bin/env bash
# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
#
# Linux only. What each delete call leaves in the blocks of a filesystem. One fresh ext4 image
# per case: `deletion_semantics_blocks` writes a record to delete and a record to keep, the image
# is scanned, the case's calls run, the image is unmounted and scanned again.
#
#   cargo build --release --locked --example deletion_semantics_blocks
#   scripts/deletion-semantics-blocks.sh target/release/examples/deletion_semantics_blocks [case...]
#
# Mounting needs root (through sudo). WARM_RAW_NEW, WARM_RAW_DONE, WARM_RAW_MOUNT and
# WARM_RAW_IMAGE replace how an image is made and unmounted.
#
# A case is conclusive only when the deleted text is on the image before its calls and the kept
# text is on it afterwards. `absent` where a remnant is expected can also mean that the freed
# blocks were reused. Nothing here says anything about flash translation layers, copy-on-write
# snapshots or backups; see docs/reference/deletion-semantics.md.
set -euo pipefail

exe="${1:?usage: deletion-semantics-blocks.sh <example binary> [case...]}"
shift
cases=("$@")
if [ ${#cases[@]} -eq 0 ]; then
  cases=(logical logical-compact logical-compact-scrubbing
    deferred deferred-compact deferred-compact-scrubbing deferred-reopen deferred-63 deferred-64
    deferred-background-scrubbing deferred-background-scrubbing-bulk
    synchronous compact-then-synchronous compact-then-synchronous-bulk
    checkpoint-then-synchronous reopen-then-synchronous synchronous-twice
    logical-compact+scrub deferred-background-scrubbing-bulk+scrub synchronous+scrub
    compact-then-synchronous-bulk+scrub checkpoint-then-synchronous+scrub
    reopen-then-synchronous+scrub synchronous-twice+scrub)
fi

if [ -z "${WARM_RAW_NEW:-}" ]; then
  work="$(mktemp -d)"
  export WARM_RAW_IMAGE="$work/store.img" WARM_RAW_MOUNT="$work/mnt"
  mkdir -p "$WARM_RAW_MOUNT"
  export WARM_RAW_NEW='rm -f "$WARM_RAW_IMAGE" && truncate -s 256M "$WARM_RAW_IMAGE" &&
    mkfs.ext4 -q -F "$WARM_RAW_IMAGE" && sudo mount -o loop "$WARM_RAW_IMAGE" "$WARM_RAW_MOUNT" &&
    sudo chown "$(id -u):$(id -g)" "$WARM_RAW_MOUNT"'
  export WARM_RAW_DONE='sudo umount "$WARM_RAW_MOUNT"'
  cleanup() {
    if mountpoint -q "$WARM_RAW_MOUNT"; then sudo umount "$WARM_RAW_MOUNT" || return; fi
    rm -rf "$work"
  }
  trap cleanup EXIT
fi

python3 -I - "$exe" "${cases[@]}" <<'PY'
import os, subprocess, sys

exe, cases = sys.argv[1], sys.argv[2:]
mount, image = os.environ["WARM_RAW_MOUNT"], os.environ["WARM_RAW_IMAGE"]
made, done = os.environ["WARM_RAW_NEW"], os.environ["WARM_RAW_DONE"]


def scan(case):
    with open(image, "rb") as file:
        data = file.read()
    name, _, option = case.partition("+")
    tag = name.replace("-", "") + option
    # The whole marker, its first 12 bytes (a copy partly overwritten), and all but its first 5
    # (a front-coded term dictionary drops the bytes a term shares with the one before it).
    return [
        [data.count(part.encode()) for part in (text, text[:12], text[5:])]
        for text in (f"zqrawm{tag}markerxx", f"zqrawk{tag}keepxx")
    ]


def hits(counts):
    return "/".join(map(str, counts))


print("case | before: deleted, kept | after: deleted, kept | deleted text after", flush=True)
for case in cases:
    subprocess.run(["bash", "-c", made], check=True)
    child = subprocess.Popen(
        [exe, mount, case], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
    )
    if child.stdout.readline().strip() != "seeded":
        sys.exit(f"{case}: the store was not written")
    subprocess.run(["sync", "-f", mount], check=True)
    before = scan(case)
    child.communicate("go\n", timeout=600)
    subprocess.run(["bash", "-c", done], check=True)
    after = scan(case)
    if child.returncode:
        sys.exit(f"{case}: exit {child.returncode}")
    if not sum(before[0]) or not sum(after[1]):
        verdict = "inconclusive: a control is missing"
    else:
        verdict = "present" if sum(after[0]) else "absent"
    print(
        f"{case:<40} | {hits(before[0])}, {hits(before[1])} | "
        f"{hits(after[0])}, {hits(after[1])} | {verdict}",
        flush=True,
    )
PY
