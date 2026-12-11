#!/bin/bash
# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

set -euo pipefail
compile_options=(-O -warnings-as-errors -target arm64-apple-macosx27.0)
if [[ ${1:-} == --test-only ]]; then
  compile_options+=(-D HMS_C2PA_TEST_ONLY)
  shift
fi
[[ $# == 1 && ! -e $1 && ! -L $1 ]] || {
  printf '%s\n' 'Usage: build-c2pa-keychain-signer.sh [--test-only] <fresh-output-path>' >&2
  exit 2
}
repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
umask 077
stage=$(mktemp -d "$(dirname "$1")/.hms-signer-build-XXXXXX")
trap 'rm -rf "$stage"' EXIT
/usr/bin/xcrun swiftc "${compile_options[@]}" \
  "$repo_root/interop/c2pa/keychain-signer.swift" -o "$stage/keychain-signer"
ln "$stage/keychain-signer" "$1"
