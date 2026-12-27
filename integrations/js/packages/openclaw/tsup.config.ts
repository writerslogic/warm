// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
import { defineConfig } from 'tsup'

// No declarations: only OpenClaw loads this, and its types are not installed here.
export default defineConfig({
  entry: ['src/index.ts', 'src/relevance.ts', 'src/store.ts'],
  format: ['esm'],
  target: 'node24',
  clean: true,
  outExtension: () => ({ js: '.mjs' }),
  external: [/^openclaw\//, 'warm-memory'],
})
