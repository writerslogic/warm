// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

const assert = require('node:assert/strict')
const { test } = require('node:test')
const warm = require('../../index.js')
const contract = require('../fixtures/native_api_contract_v1.json')

test('the package provides every declared stable Node operation', () => {
  const Engine = warm[contract.constructors.node]
  assert.equal(typeof Engine, 'function')
  for (const { operation, node } of contract.operations) {
    if (node !== null) assert.equal(typeof Engine.prototype[node], 'function', operation)
  }
})
