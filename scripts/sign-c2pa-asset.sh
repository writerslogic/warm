#!/bin/bash
# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
if [[ ${1:-} == --development ]]; then
  exec python3 -I -S "$repo_root/interop/c2pa/generator.py" "$@"
fi
exec /opt/homebrew/bin/python3 -I -S "$repo_root/interop/c2pa/generator.py" "$@"
