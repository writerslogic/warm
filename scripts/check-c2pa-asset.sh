#!/bin/bash
# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

# Runs the C2PA generator, signer and validation tests against a built engine.
# Usage: check-c2pa-asset.sh <directory from build-c2pa-engine.sh>
set -euo pipefail
[[ $# == 1 && -x $1/warm-c2pa-engine && -f $1/runtime.json ]] || {
  printf '%s\n' 'Usage: check-c2pa-asset.sh <directory from build-c2pa-engine.sh>' >&2
  exit 2
}
command -v jq >/dev/null
repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
runtime=$(cd "$1" && pwd)
WARM_C2PA_ENGINE="$runtime/warm-c2pa-engine" WARM_C2PA_VALIDATION_RUNTIME="$runtime/runtime.json" \
  /opt/homebrew/bin/python3 -I -S -m unittest discover -s "$repo_root/interop/c2pa" -p 'test_*.py'
"$runtime/warm-c2pa-engine" --version
