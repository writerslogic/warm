// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
//
// Copies the built adapter in the current workspace package (its dist/) to adapters/<name>/ at
// the repository root, where warm-memory exports it as the subpath warm-memory/<name>.
import { cpSync, existsSync, renameSync, rmSync } from 'node:fs'
import { basename, join, resolve } from 'node:path'

const name = basename(process.cwd())
const built = resolve('dist')
// OpenClaw reads its manifest from the package root and loads the plugin as ESM only.
const manifest = resolve('openclaw.plugin.json')
const isPlugin = existsSync(manifest)
if (!existsSync(join(built, 'index.mjs')) || (!isPlugin && !existsSync(join(built, 'index.cjs')))) {
  throw new Error(`${name}: build the adapter before staging it`)
}
const target = resolve('../../../../adapters', name)
rmSync(target, { recursive: true, force: true })
cpSync(built, target, { recursive: true })
if (isPlugin) {
  cpSync(manifest, resolve('../../../../openclaw.plugin.json'))
} else {
  // The root package is CommonJS, so the ESM declarations need the .d.mts extension to be read as ESM.
  renameSync(join(target, 'index.d.ts'), join(target, 'index.d.mts'))
}
