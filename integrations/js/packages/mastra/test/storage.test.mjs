// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
import assert from 'node:assert/strict'
import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { InMemoryStore, MastraCompositeStore, isRunFenceConflictError } from '@mastra/core/storage'
import { WarmStore } from 'warm-memory/core'
import { WarmStorage } from '../dist/index.mjs'

const temporary = () => mkdtempSync(join(tmpdir(), 'warm-mastra-storage-'))
const open = async (path = temporary()) => {
  const storage = new WarmStorage({ id: 'warm', path })
  return { path, storage, memory: await storage.getStore('memory') }
}
const T0 = Date.parse('2026-01-01T00:00:00Z')
const thread = (id, resourceId = 'ann', more = {}) => ({ id, resourceId, title: id, metadata: {}, createdAt: new Date(T0), updatedAt: new Date(T0), ...more })
const message = (id, text = id, more = {}) => ({
  id, threadId: 't', resourceId: 'ann', role: 'user', type: 'text', createdAt: new Date(T0),
  content: { format: 2, parts: [{ type: 'text', text }] }, ...more,
})
const ids = ({ messages }) => messages.map((m) => m.id)
/** The keys left on disk, by kind. */
const keys = async (path) => {
  const embedder = { space: { model: 'mastra-storage', revision: '1', dimensions: 2, normalization: 'l2', metric: 'cosine' } }
  const store = new WarmStore({ path, dimensions: 1024, embedder })
  const rows = await store.memory.listDocuments(null, 1000)
  await store.close()
  return rows.map((row) => row.id.split('/')[0])
}

test('threads, messages and working memory survive a restart', async () => {
  const first = await open()
  await first.memory.saveThread({ thread: thread('t', 'ann', { metadata: { topic: 'cats' } }) })
  await first.memory.saveMessages({ messages: [message('a')] })
  await first.memory.updateResource({ resourceId: 'ann', workingMemory: 'likes tea' })
  await first.storage.close()

  const { memory, storage } = await open(first.path)
  const saved = await memory.getThreadById({ threadId: 't' })
  assert.equal(saved.metadata.topic, 'cats')
  assert.ok(saved.createdAt instanceof Date && saved.updatedAt > saved.createdAt)
  const { messages } = await memory.listMessages({ threadId: 't' })
  assert.deepEqual(messages, [message('a')])
  assert.equal((await memory.getResourceById({ resourceId: 'ann' })).workingMemory, 'likes tea')
  await storage.close()
})

test('messages of the same millisecond keep the order they were saved in, across a restart and an update', async () => {
  const first = await open()
  const names = Array.from({ length: 30 }, (_, i) => `m${i}`)
  await first.memory.saveMessages({ messages: names.slice(0, 20).map((id) => message(id)) })
  await first.storage.close()
  const { memory, storage } = await open(first.path)
  await memory.saveMessages({ messages: names.slice(20).map((id) => message(id)) })
  await memory.saveMessages({ messages: [message('m3', 'edited')] })
  assert.deepEqual(ids(await memory.listMessages({ threadId: 't', perPage: false })), names)
  const newest = await memory.listMessages({ threadId: 't', perPage: 5, orderBy: { field: 'createdAt', direction: 'DESC' }, includeTotal: false })
  assert.deepEqual(ids(newest), names.slice(-5).reverse())
  assert.equal(newest.hasMore, true)
  await storage.close()
})

test('neighbours of an included message are found in a long thread, in both directions', async () => {
  const { memory, storage } = await open()
  const names = Array.from({ length: 400 }, (_, i) => `m${String(i).padStart(3, '0')}`)
  await memory.saveMessages({ messages: names.map((id, i) => message(id, id, { createdAt: new Date(T0 + i * i * 1000) })) })
  for (const at of [0, 1, 7, 200, 398, 399]) {
    const got = await memory.listMessages({ threadId: 't', perPage: 0, include: [{ id: names[at], withPreviousMessages: 2, withNextMessages: 3 }] })
    assert.deepEqual(ids(got), names.slice(Math.max(0, at - 2), at + 4))
  }
  await storage.close()
})

test('a message moves between threads, resources and times without leaving a trace', async () => {
  const { memory, storage, path } = await open()
  await memory.saveThread({ thread: thread('t') })
  await memory.saveThread({ thread: thread('u', 'bob') })
  await memory.saveMessages({ messages: [message('a'), message('b')] })
  await memory.updateMessages({ messages: [{ id: 'a', threadId: 'u', resourceId: 'bob' }] })
  await memory.saveMessages({ messages: [message('b', 'b', { createdAt: new Date(T0 + 5) })] })
  assert.deepEqual(ids(await memory.listMessages({ threadId: 't' })), ['b'])
  assert.deepEqual(ids(await memory.listMessages({ threadId: 'u' })), ['a'])
  assert.deepEqual(ids(await memory.listMessagesByResourceId({ resourceId: 'ann' })), ['b'])
  assert.deepEqual(ids(await memory.listMessagesByResourceId({ resourceId: 'bob' })), ['a'])
  await memory.saveThread({ thread: thread('u', 'cat') })
  assert.equal((await memory.listThreads({ filter: { resourceId: 'bob' } })).total, 0)
  assert.equal((await memory.listThreads({ filter: { resourceId: 'cat' } })).total, 1)
  await storage.close()
  assert.deepEqual(await keys(path), ['mi', 'mi', 'mr', 'mr', 'ms', 'ms', 'th', 'th', 'tr', 'tr'])
})

test('content of any size and script is kept, replaced and deleted with its parts', async () => {
  const { memory, storage, path } = await open()
  const texts = { cjk: '漢字'.repeat(60_000), quotes: '"\\\n'.repeat(60_000), emoji: `x${'😀'.repeat(60_000)}` }
  await memory.saveThread({ thread: thread('t') })
  await memory.saveMessages({ messages: Object.entries(texts).map(([id, text]) => message(id, text)) })
  // Equal content under another id must not share what the first deletes.
  await memory.saveMessages({ messages: [message('twin', texts.cjk)] })
  await memory.saveMessages({ messages: [message('emoji', 'short')] })
  await memory.deleteMessages(['cjk'])
  const { messages } = await memory.listMessages({ threadId: 't' })
  assert.deepEqual(messages.map((m) => [m.id, m.content.parts[0].text]), [['quotes', texts.quotes], ['emoji', 'short'], ['twin', texts.cjk]])
  await memory.updateResource({ resourceId: 'ann', workingMemory: texts.cjk })
  assert.equal((await memory.getResourceById({ resourceId: 'ann' })).workingMemory, texts.cjk)
  await memory.updateResource({ resourceId: 'ann', workingMemory: '' })
  assert.equal((await memory.getResourceById({ resourceId: 'ann' })).workingMemory, '')
  await memory.deleteThread({ threadId: 't' })
  await storage.close()
  assert.deepEqual(await keys(path), ['rs'])
})

test('concurrent updates are all kept', async () => {
  const { memory, storage } = await open()
  await memory.saveThread({ thread: thread('t') })
  const n = Array.from({ length: 25 }, (_, i) => i)
  await Promise.all(n.flatMap((i) => [
    memory.updateThread({ id: 't', metadata: { [`k${i}`]: i } }),
    memory.saveMessages({ messages: [message(`m${i}`)] }),
    memory.mergeResourceWorkingMemory({ resourceId: 'ann', merge: (old) => `${old ?? ''}${i};` }),
  ]))
  assert.equal(Object.keys((await memory.getThreadById({ threadId: 't' })).metadata).length, n.length)
  assert.equal((await memory.listMessages({ threadId: 't', perPage: 1 })).total, n.length)
  assert.equal((await memory.getResourceById({ resourceId: 'ann' })).workingMemory, n.map((i) => `${i};`).join(''))
  await storage.close()
})

test('a message without a thread or resource is refused before anything is stored', async () => {
  const { memory, storage, path } = await open()
  for (const bad of [{ threadId: undefined }, { resourceId: undefined }, { createdAt: new Date(NaN) }]) {
    await assert.rejects(memory.saveMessages({ messages: [message('a'), message('b', 'b', bad)] }))
  }
  await storage.close()
  assert.deepEqual(await keys(path), [])
})

test('a composite store uses the memory domain and closes it', async () => {
  const { memory, path } = await open()
  const app = new MastraCompositeStore({ id: 'app', default: new InMemoryStore(), domains: { memory } })
  assert.ok(await app.getStore('workflows'))
  await (await app.getStore('memory')).saveThread({ thread: thread('t') })
  await app.close()
  await app.close()
  const { memory: again, storage } = await open(path)
  assert.ok(await again.getThreadById({ threadId: 't' }))
  await storage.close()
})

test('observational memory and run fences survive a restart, and deleting a thread deletes its observations', async () => {
  const first = await open()
  await first.memory.saveThread({ thread: thread('t') })
  const record = await first.memory.initializeObservationalMemory({ threadId: 't', resourceId: 'ann', scope: 'thread', config: {} })
  const seen = new Date(T0)
  await first.memory.updateActiveObservations({ id: record.id, observations: '漢'.repeat(80_000), tokenCount: 9, lastObservedAt: seen })
  const current = await first.memory.getObservationalMemory('t', 'ann')
  await first.memory.createReflectionGeneration({ currentRecord: current, reflection: 'likes tea', tokenCount: 2 })
  assert.equal(await first.memory.raiseRunFence({ runId: 'r', generation: 2, ownerId: 'b' }), true)
  await first.storage.close()

  const { memory, storage, path } = await open(first.path)
  const head = await memory.getObservationalMemory('t', 'ann')
  assert.equal(head.activeObservations, 'likes tea')
  assert.deepEqual([head.generationCount, head.lastObservedAt], [1, seen])
  const history = await memory.getObservationalMemoryHistory('t', 'ann')
  assert.deepEqual(history.map((r) => [r.generationCount, r.activeObservations.length]), [[1, 9], [0, 80_000]])
  const stale = { runId: 'r', generation: 1, ownerId: 'a' }
  await assert.rejects(memory.saveMessages({ messages: [message('a')], fence: stale }), isRunFenceConflictError)
  await memory.deleteThread({ threadId: 't' })
  await storage.close()
  assert.deepEqual(await keys(path), ['rf'])
})
