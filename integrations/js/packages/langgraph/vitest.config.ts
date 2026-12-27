// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
import { defineConfig } from 'vitest/config'

// The validation suite uses vitest's globals. Tests load the built adapter, as an application does.
export default defineConfig({ test: { globals: true, include: ['test/*.test.mjs'], testTimeout: 30_000 } })
