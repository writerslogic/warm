// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
'use strict'

const assert = require('node:assert/strict')
const { execFileSync } = require('node:child_process')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { performance } = require('node:perf_hooks')

const ROWS = 37000
const DIMENSIONS = 384
const config = {
  embeddingModel: 'lifecycle-fixture', embeddingRevision: '1',
  embeddingDimensions: DIMENSIONS, encryptionEnabled: false,
}

function embedding(index) {
  let state = index + 1024
  return Array.from({ length: DIMENSIONS }, () => {
    state ^= state << 13
    state ^= state >>> 17
    state ^= state << 5
    return (state >>> 0) / 2 ** 31 - 1
  })
}

const id = index => 'item-' + String(index).padStart(6, '0')
const terms = Array.from({ length: 65 }, (_, index) =>
  'topic' + String.fromCharCode(97 + Math.floor(index / 26), 97 + index % 26)).join(' ')

async function seed(store) {
  for (let start = 0; start < ROWS; start += 512) {
    const inputs = Array.from({ length: Math.min(512, ROWS - start) }, (_, offset) => {
      const index = start + offset
      return { id: id(index), text: 'Retained source ' + index + ' ' + terms, embeddings: [embedding(index)] }
    })
    await store.memorizeDocuments(inputs)
  }
  await store.compact()
  store.close()
}

async function sample(binding, directory, build) {
  const { WarmMemorySystem } = require(binding)
  let started = performance.now()
  const store = new WarmMemorySystem(1024, directory, config)
  const result = { open_ms: performance.now() - started, writes_ms: [] }
  if (build) {
    await seed(store)
    return
  }
  for (const [index, phase] of [[1120, 'first_query_ms'], [6371, 'warm_query_ms']]) {
    const query = embedding(index)
    started = performance.now()
    const hits = await store.searchVectors(query, 10)
    result[phase] = performance.now() - started
    assert.ok(hits.some(hit => hit.documentId === id(index)))
  }
  for (let trial = 0; trial < 3; trial++) {
    const newId = id(ROWS + trial)
    const document = {
      id: newId, version: 'added', text: 'A retained two chunk document with the caption and quote kept under one revision per batch.',
      chunkWords: 8, overlapWords: 0, embeddings: [embedding(ROWS + trial), embedding(ROWS + trial + 3)],
    }
    started = performance.now()
    const outcomes = await store.writeBatch([{ op: 'memorize', document }])
    result.writes_ms.push(performance.now() - started)
    assert.deepEqual(outcomes, [{ op: 'memorize', chunks: 2 }])
  }
  started = performance.now()
  store.close()
  result.close_ms = performance.now() - started
  result.peak_rss_kib = process.resourceUsage().maxRSS
  const reader = WarmMemorySystem.openReadOnly(1024, directory, config)
  for (let index = ROWS; index < ROWS + 3; index++) {
    const document = await reader.getDocumentInfo(id(index))
    assert.equal(document.version, 'added')
    assert.equal(document.chunkCount, 2)
  }
  reader.close()
  console.log(JSON.stringify(result))
}

function compare() {
  const [incumbent, candidate, output, roundsText = '3'] = process.argv.slice(2)
  const rounds = Number(roundsText)
  assert.ok(incumbent && candidate && output && Number.isSafeInteger(rounds) && rounds > 0,
    'usage: node store_lifecycle.cjs <incumbent.node> <candidate.node> <output.json> [rounds]')
  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'warm-lifecycle-'))
  const run = (binding, directory, phase) => execFileSync(
    process.execPath, [__filename, '--child', path.resolve(binding), directory, phase],
    { encoding: 'utf8', timeout: 240000, env: { ...process.env, WARM_ENCRYPTION: 'off' } },
  )
  try {
    const source = path.join(work, 'source')
    run(candidate, source, 'seed')
    const arms = { incumbent, candidate }
    const samples = []
    for (let round = 0; round < rounds; round++) {
      const order = round % 2 ? ['candidate', 'incumbent'] : ['incumbent', 'candidate']
      for (const arm of order) {
        const directory = path.join(work, arm + '-' + round)
        fs.cpSync(source, directory, { recursive: true })
        samples.push({ round, arm, ...JSON.parse(run(arms[arm], directory, 'sample')) })
        fs.rmSync(directory, { recursive: true })
      }
    }
    fs.writeFileSync(output, JSON.stringify({
      chunks: ROWS, dimensions: DIMENSIONS, platform: process.platform, arch: process.arch,
      node: process.version, rounds, samples,
    }, null, 2) + '\n')
  } finally {
    fs.rmSync(work, { recursive: true, force: true })
  }
}

if (process.argv[2] === '--child') {
  sample(process.argv[3], process.argv[4], process.argv[5] === 'seed')
    .catch(error => { console.error(error); process.exitCode = 1 })
} else {
  compare()
}
