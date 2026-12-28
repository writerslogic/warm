// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
//
// Writes the OpenClaw plugin as a small ClawHub package. warm-memory, which also contains the
// plugin, is over ClawHub's 64 MB limit, so this one depends on it from npm.
//
// Usage: npm run build --prefix integrations/js && node scripts/pack-clawhub.mjs <new directory>
import { cpSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const [out] = process.argv.slice(2)
if (!out) throw new Error('usage: node scripts/pack-clawhub.mjs <new directory>')
const root = fileURLToPath(new URL('../', import.meta.url))
const plugin = join(root, 'integrations/js/packages/openclaw')
const { version, license, engines, openclaw } = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'))
const target = resolve(out)
mkdirSync(target)
mkdirSync(join(target, 'assets'))
cpSync(join(plugin, 'dist'), join(target, 'dist'), { recursive: true })
for (const file of ['openclaw.plugin.json', 'README.md', 'LICENSE']) cpSync(join(plugin, file), join(target, file))
cpSync(join(root, 'assets/logo/warm-logo.png'), join(target, 'assets/icon.png'))
writeFileSync(
  join(target, 'package.json'),
  JSON.stringify(
    {
      name: 'openclaw-warm',
      version,
      description: 'Long-term memory for OpenClaw in an encrypted local WARM store',
      license,
      type: 'module',
      repository: { type: 'git', url: 'git+https://github.com/writerslogic/warm.git', directory: 'integrations/js/packages/openclaw' },
      engines,
      files: ['dist', 'assets', 'openclaw.plugin.json'],
      dependencies: { 'warm-memory': version },
      openclaw: {
        extensions: ['./dist/index.mjs'],
        install: { minHostVersion: openclaw.install.minHostVersion },
        compat: openclaw.compat,
        build: { openclawVersion: openclaw.compat.minGatewayVersion },
      },
    },
    null,
    2,
  ) + '\n',
)
