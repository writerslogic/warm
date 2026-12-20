#!/usr/bin/env bash
# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
#
# Publishes the warm-memory tarballs in a directory: the platform packages first, then the
# JavaScript package that selects them. A version the registry already has is skipped only when
# its bytes are this tarball's, so a rerun after a partial publish is safe. Authentication is npm
# trusted publishing: the job needs `id-token: write` and npm 11.5.1 or newer, and no token.
#
# usage: publish-npm-tarballs.sh <dir>
set -euo pipefail
shopt -s nullglob
cd "${1:?usage: publish-npm-tarballs.sh <dir>}"

publish_tarball() {
  local tarball="$1" package version integrity existing
  package=$(tar -xzOf "$tarball" package/package.json | jq -r .name)
  version=$(tar -xzOf "$tarball" package/package.json | jq -r .version)
  integrity="sha512-$(openssl dgst -sha512 -binary "$tarball" | openssl base64 -A)"
  if existing=$(npm view "${package}@${version}" dist.integrity 2>/dev/null) && [ -n "$existing" ]; then
    [ "$existing" = "$integrity" ] || { echo "::error::Published ${package}@${version} differs from ${tarball}"; exit 1; }
    echo "Already published matching ${package}@${version}"
  else
    npm publish "$tarball" --provenance --access public
  fi
}

roots=(warm-memory-[0-9]*.tgz)
[ "${#roots[@]}" -eq 1 ] || { echo "::error::expected one warm-memory tarball, found ${#roots[@]}"; exit 1; }
for tarball in warm-memory-{darwin,linux,win32}-*.tgz; do
  publish_tarball "$tarball"
done
publish_tarball "${roots[0]}"
