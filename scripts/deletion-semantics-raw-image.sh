#!/usr/bin/env bash
# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
#
# Linux only. Writes the stores of `deletion_semantics raw` to file-backed ext4 images, unmounts,
# and scans each raw image file for the deleted text after a logical delete, a logical delete
# plus compact(), and a synchronous purge. Each store gets an image of its own. A last image
# holds all three, which shows a later store overwriting blocks an earlier one freed. Needs root
# for mount (through sudo); cargo runs as the caller.
#
# This covers the filesystem's blocks, journal included, on ext4 loop images. It does not show
# anything about flash translation layers, copy-on-write snapshots or backups; see
# docs/reference/deletion-semantics.md.
set -euo pipefail

if [ "$(uname -s)" != Linux ]; then
  echo "needs Linux: mounts ext4 loop images" >&2
  exit 2
fi
cd "$(dirname "$0")/.."

work="$(mktemp -d)"
image="$work/store.img"
mount_point="$work/mnt"
mkdir -p "$mount_point"
cleanup() {
  if mountpoint -q "$mount_point"; then sudo umount "$mount_point" || return; fi
  rm -rf "$work"
}
trap cleanup EXIT

for stores in logical compacted purged all; do
  echo "== image: $stores"
  rm -f "$image"
  truncate -s 256M "$image"
  mkfs.ext4 -q -F "$image"
  sudo mount -o loop "$image" "$mount_point"
  sudo chown "$(id -u):$(id -g)" "$mount_point"

  only=("$stores")
  if [ "$stores" = all ]; then only=(); fi
  cargo run --quiet --release --locked --example deletion_semantics -- raw "$mount_point" "${only[@]}"

  sync
  sudo umount "$mount_point"
  python3 -I - "$image" "$stores" <<'PY'
import sys
image, stores = open(sys.argv[1], "rb").read(), sys.argv[2]
missing = False
for store, marker, survivor in [
    ("logical", "zqrawlogicalmarkeronexx", "zqrawkeeponexx"),
    ("compacted", "zqrawcompactmarkertwoxx", "zqrawkeeptwoxx"),
    ("purged", "zqrawpurgedmarkerthreexx", "zqrawkeepthreexx"),
]:
    if stores not in (store, "all"):
        continue
    # The head finds a copy whose end was overwritten; the tail finds one in a front-coded term
    # dictionary, which drops the bytes a term shares with the one before it (here `zqraw`).
    for kind, text in (("deleted", marker), ("survivor", survivor)):
        whole, head, tail = (image.count(n.encode()) for n in (text, text[:12], text[5:]))
        print(f"RAW IMAGE {store:<9} {kind:<8}: {whole} hits, {head} for the first 12 bytes, {tail} without the first 5")
    # A survivor proves the scan sees live text on the image.
    missing |= image.count(survivor.encode()) == 0
if missing:
    print("scan control failed: a record that must be present was not found")
sys.exit(1 if missing else 0)
PY
done
