#!/bin/bash
# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

# Builds the C2PA engine against the pinned c2pa-rs source plus the trust-role
# patch, and the validation clock shim, then records their hashes.
set -euo pipefail
[[ $# == 1 && ! -e $1 && ! -L $1 ]] || {
  printf '%s\n' 'Usage: build-c2pa-engine.sh <fresh-output-directory>' >&2
  exit 2
}
repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
umask 077
mkdir "$1"
output=$(cd "$1" && pwd)
completed=0
trap 'if [[ $completed == 0 ]]; then rm -rf "$output"; fi' EXIT
git init -q "$output/sdk-source"
git -C "$output/sdk-source" remote add origin https://github.com/contentauth/c2pa-rs.git
git -C "$output/sdk-source" fetch --depth 1 origin a5ce78b78a22d2ed8186b5ee3fe5f02b275822e0
git -C "$output/sdk-source" checkout -q --detach FETCH_HEAD
git -C "$output/sdk-source" apply --check "$repo_root/interop/c2pa/c2pa-validator-trust-roles.patch"
git -C "$output/sdk-source" apply "$repo_root/interop/c2pa/c2pa-validator-trust-roles.patch"
mkdir "$output/engine-source"
cp "$repo_root/interop/c2pa/engine/Cargo.toml" "$repo_root/interop/c2pa/engine/Cargo.lock" "$output/engine-source/"
cp -R "$repo_root/interop/c2pa/engine/src" "$output/engine-source/src"
manifest="$output/engine-source/Cargo.toml"
patch_config="patch.crates-io.c2pa.path=\"$output/sdk-source/sdk\""
cargo update --offline --manifest-path "$manifest" --config "$patch_config" -p c2pa
cargo build --locked --release --manifest-path "$manifest" --config "$patch_config" --message-format=json > "$output/build.jsonl"
binary=$(/opt/homebrew/bin/python3 -I -c 'import json,sys; print(next(x["executable"] for x in map(json.loads,open(sys.argv[1])) if x.get("reason")=="compiler-artifact" and x.get("executable") and x["target"]["name"]=="warm-c2pa-engine"))' "$output/build.jsonl")
cp "$binary" "$output/warm-c2pa-engine"
/usr/bin/xcrun clang -std=c11 -dynamiclib -Wall -Wextra -Werror -target arm64-apple-macosx27.0 \
  "$repo_root/interop/c2pa/validation-clock.c" -o "$output/validation-clock.dylib"
/opt/homebrew/bin/python3 -I - "$output" "$repo_root/interop/c2pa" <<'PY'
import hashlib, json, pathlib, sys
base = pathlib.Path(sys.argv[1])
sys.path.insert(0, sys.argv[2])
from generator import PRODUCT_VERSION
def pin(name):
    path = base / name
    return {"path": str(path), "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}
receipt = {"product_version": PRODUCT_VERSION, "engine": pin("warm-c2pa-engine"), "clock": pin("validation-clock.dylib")}
(base / "runtime.json").write_text(json.dumps(receipt, indent=2) + "\n")
PY
"$output/warm-c2pa-engine" --version
/usr/bin/shasum -a 256 "$output/engine-source/Cargo.lock" "$repo_root/interop/c2pa/c2pa-validator-trust-roles.patch" > "$output/source-inputs.sha256"
completed=1
