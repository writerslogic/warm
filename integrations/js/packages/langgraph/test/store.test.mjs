// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { Annotation, START, StateGraph } from '@langchain/langgraph'
import { InMemoryStore } from '@langchain/langgraph-checkpoint'
import { afterAll, describe, expect, it } from 'vitest'
import { WarmLangGraphStore, WarmSaver, WarmStore } from '../dist/index.mjs'

const dirs = []
const temporary = () => {
  dirs.push(mkdtempSync(join(tmpdir(), 'warm-lg-store-')))
  return dirs.at(-1)
}
const open = (path = temporary(), collection = undefined) => new WarmStore({ path, dimensions: 1024, collection })
const make = (options = {}) => new WarmLangGraphStore({ store: open(), ...options })
const keys = (items) => items.map((item) => item.key).sort()
const listed = async (store) => (await store.memory.listDocuments(null, 1000)).map((row) => row.id.split('/')[0]).sort()

afterAll(() => dirs.forEach((dir) => rmSync(dir, { recursive: true, force: true })))

describe('WarmLangGraphStore', () => {
  it('agrees with LangGraph\'s in-memory store on random operations', async () => {
    const ours = make()
    const theirs = new InMemoryStore()
    let seed = 7
    const pick = (list) => list[(seed = (seed * 48271) % 2147483647) % list.length]
    const labels = ['a', 'b', 'users', 'x*']
    const namespace = () => Array.from({ length: 1 + pick([0, 1, 2, 9]) }, () => pick(labels))
    const plain = (items) => items.map(({ namespace, key, value }) => JSON.stringify([namespace, key, value])).sort()
    for (let round = 0; round < 60; round++) {
      const writes = Array.from({ length: 5 }, () => ({
        namespace: namespace(), key: pick(['k', 'l', 'm']),
        value: pick([null, { n: pick([1, 2, 3]), s: pick(['p', 'q']), deep: { tags: [pick([1, 2])], on: pick([true, null]) } }]),
      }))
      const reads = [
        { namespace: writes[0].namespace, key: writes[0].key },
        { namespacePrefix: pick([[], ['a'], ['a', 'b'], ['users']]), limit: 1000, filter: pick([undefined, { n: 2 }, { n: { $gte: 2 }, s: 'p' }, { s: { $ne: 'p' } }, { n: { $in: [1, 3] } }, { s: { $nin: ['q'] } }]) },
        {
          matchConditions: pick([undefined, [{ matchType: 'prefix', path: ['*', 'b'] }], [{ matchType: 'suffix', path: ['a'] }]]),
          maxDepth: pick([undefined, 1, 2]), limit: 1000, offset: 0,
        },
      ]
      for (const store of [ours, theirs]) await store.batch(writes)
      const [a, b] = [await ours.batch(reads), await theirs.batch(reads)]
      expect(a[0]?.value).toEqual(b[0]?.value)
      expect(plain(a[1])).toEqual(plain(b[1]))
      // The in-memory store keeps a namespace whose last item was deleted.
      const live = new Set((await theirs.search([], { limit: 1000 })).map((i) => JSON.stringify(i.namespace)))
      if (round === 59) {
        const all = await ours.listNamespaces({ limit: 1000 })
        expect(all.map((n) => JSON.stringify(n)).sort()).toEqual([...live].sort())
      }
      const names = new Set(b[2].map((n) => JSON.stringify(n)))
      expect(a[2].every((n) => names.has(JSON.stringify(n)))).toBe(true)
    }
  })

  it('reads the state before the writes of the same batch, and applies the last write', async () => {
    const store = make()
    await store.put(['n'], 'k', { v: 1 })
    const [before] = await store.batch([{ namespace: ['n'], key: 'k' }, { namespace: ['n'], key: 'k', value: { v: 2 } }, { namespace: ['n'], key: 'k', value: { v: 3 } }])
    expect(before.value).toEqual({ v: 1 })
    expect((await store.get(['n'], 'k')).value).toEqual({ v: 3 })
  })

  it('ranks by words and embeddings within a namespace and a filter', async () => {
    const store = make()
    await store.put(['ann', 'memories'], 'seat', { text: 'always books aisle seats', kind: 'travel' })
    await store.put(['ann', 'memories'], 'cat', { text: 'has a cat called Biscuit', kind: 'home' })
    await store.put(['bob', 'memories'], 'seat', { text: 'always books window seats', kind: 'travel' })
    await store.put(['ann', 'memories'], 'hidden', { text: 'aisle seats, not searchable' }, false)
    const [first, ...rest] = await store.search(['ann'], { query: 'which aisle seats' })
    expect(first).toMatchObject({ key: 'seat', namespace: ['ann', 'memories'], value: { kind: 'travel' } })
    expect(first.score).toBeGreaterThan(0)
    expect(keys(rest)).toEqual(['cat'])
    expect(keys(await store.search(['ann'], { query: 'aisle seats', filter: { kind: 'home' } }))).toEqual(['cat'])
    expect(keys(await store.search([], { query: 'seats', limit: 1, offset: 1 }))).toHaveLength(1)
    await store.put(['x'], 'nested', { at: { city: 'Oslo', tags: ['a', 'b'] } })
    expect(keys(await store.search([], { filter: { at: { city: 'Oslo' } } }))).toEqual(['nested'])
    expect(keys(await store.search([], { filter: { at: { tags: ['a', 'b'] } } }))).toEqual(['nested'])
    expect(await store.search([], { filter: { at: { tags: ['a'] } } })).toEqual([])
    await expect(store.search([], { filter: { at: { $near: 1 } } })).rejects.toThrow(/Unsupported/)
    expect(await store.search(['ann', 'none'], { query: 'seats' })).toEqual([])
  })

  it('finds a match that ranks below a thousand others', async () => {
    const store = make()
    await store.batch(Array.from({ length: 1200 }, (_, i) => ({ namespace: ['n'], key: `k${i}`, value: { text: `apple apple ${i}`, rare: false } })))
    await store.put(['n'], 'last', { text: 'one apple among many other words about pears and plums', rare: true })
    expect(keys(await store.search(['n'], { query: 'apple', filter: { rare: true } }))).toEqual(['last'])
    await expect(store.search(['n'], { query: 'apple', filter: { rare: { $ne: 'x' }, text: { $ne: 'x' } }, limit: 1001 })).rejects.toThrow(/exceeds 1000/)
  })

  it('searches only the fields asked for', async () => {
    const store = make({ fields: ['text', 'tags[*]', 'parts[-1].body'] })
    await store.put(['n'], 'a', { text: 'zebra', tags: ['stripes'], parts: [{ body: 'hoof' }, { body: 'mane' }], note: 'quokka' })
    await store.put(['n'], 'b', { note: 'quokka' })
    await store.put(['n'], 'c', { note: 'quokka' }, ['note'])
    expect(keys(await store.search(['n'], { query: 'quokka' }))).toEqual(['a', 'c'])
    expect((await store.search(['n'], { query: 'quokka' }))[0].key).toBe('c')
    for (const query of ['stripes', 'mane']) expect((await store.search(['n'], { query }))[0].key).toBe('a')
  })

  it('keeps values of any size and leaves nothing behind when they are deleted', async () => {
    const warm = open()
    const store = new WarmLangGraphStore({ store: warm })
    const value = { text: '漢字 "quoted" 😀 '.repeat(20_000) }
    await store.put(['n'], 'big', value)
    const created = (await store.get(['n'], 'big')).createdAt
    expect((await store.get(['n'], 'big')).value).toEqual(value)
    expect((await store.search(['n'], { query: 'quoted' }))[0].value).toEqual(value)
    await store.put(['n'], 'big', { text: 'small' })
    const item = await store.get(['n'], 'big')
    expect(item.value).toEqual({ text: 'small' })
    expect(item.createdAt).toEqual(created)
    expect(await listed(warm)).toEqual(['in', 'it'])
    await store.delete(['n'], 'big')
    expect(await listed(warm)).toEqual([])
  }, 60_000)

  it('shares one store with a checkpointer and with other collections', async () => {
    const one = open(temporary(), 'one')
    const two = new WarmStore({ memory: one.memory, embedder: one.embedder, collection: 'two' })
    const store = new WarmLangGraphStore({ store: one })
    const State = Annotation.Root({ text: Annotation(), seen: Annotation() })
    const graph = new StateGraph(State)
      .addNode('remember', async ({ text }, config) => {
        const seen = await config.store.search(['ann'], { query: text })
        await config.store.put(['ann'], text, { text })
        return { seen: keys(seen) }
      })
      .addEdge(START, 'remember')
      .compile({ checkpointer: new WarmSaver({ store: one }), store })
    const say = (text, thread_id) => graph.invoke({ text }, { configurable: { thread_id } })
    expect((await say('likes tea', '1')).seen).toEqual([])
    expect((await say('likes coffee', '2')).seen).toEqual(['likes tea'])
    expect(await new WarmLangGraphStore({ store: two }).search([], { query: 'likes' })).toEqual([])
    expect(await one.recall('likes tea')).toEqual([])
  })
})
