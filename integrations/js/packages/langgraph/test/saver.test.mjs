// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { Annotation, Command, END, START, StateGraph, interrupt } from '@langchain/langgraph'
import { emptyCheckpoint, uuid6 } from '@langchain/langgraph-checkpoint'
import { validate } from '@langchain/langgraph-checkpoint-validation'
import { WarmSaver, WarmStore } from '../dist/index.mjs'

const dirs = []
const open = (path, collection) => new WarmStore({ path, dimensions: 1024, collection })
function temporary() {
  dirs.push(mkdtempSync(join(tmpdir(), 'warm-lg-')))
  return dirs.at(-1)
}
afterAll(() => dirs.forEach((dir) => rmSync(dir, { recursive: true, force: true })))

validate({ checkpointerName: 'WarmSaver', createCheckpointer: () => new WarmSaver({ store: open(temporary()) }) })

const at = (thread_id, checkpoint_id, checkpoint_ns = '') => ({ configurable: { thread_id, checkpoint_ns, checkpoint_id } })
const checkpoint = (id, channel_values = {}) => ({ ...emptyCheckpoint(), id, channel_values })
const meta = { source: 'loop', step: 1, parents: {} }
async function ids(saver, config, options) {
  const out = []
  for await (const tuple of saver.list(config, options)) out.push(tuple.checkpoint.id)
  return out
}

describe('WarmSaver', () => {
  it('resumes an interrupted graph from a store closed and opened again', async () => {
    const path = temporary()
    const State = Annotation.Root({ log: Annotation({ reducer: (a, b) => a.concat(b), default: () => [] }) })
    const build = (store) =>
      new StateGraph(State)
        .addNode('ask', () => ({ log: [`got ${interrupt('name?')}`] }))
        .addEdge(START, 'ask')
        .addEdge('ask', END)
        .compile({ checkpointer: new WarmSaver({ store }) })
    const config = { configurable: { thread_id: 't' } }
    const first = open(path)
    expect((await build(first).invoke({ log: ['start'] }, config)).__interrupt__).toHaveLength(1)
    await first.close()
    // One process may hold a store open once, so the second graph shares the native handle.
    const store = new WarmStore({ memory: first.memory, embedder: first.embedder })
    expect(await build(store).invoke(new Command({ resume: 'Ann' }), config)).toEqual({ log: ['start', 'got Ann'] })
  })

  it('orders by id, newest first, with ids of any length', async () => {
    const saver = new WarmSaver({ store: open(temporary()) })
    const sorted = ['a', 'ab', 'abc', 'b', 'é']
    for (const id of ['ab', 'é', 'a', 'b', 'abc']) await saver.put(at('t'), checkpoint(id), meta, {})
    expect(await ids(saver, at('t'))).toEqual([...sorted].reverse())
    expect((await saver.getTuple(at('t'))).checkpoint.id).toBe('é')
    expect(await ids(saver, at('t'), { before: at('t', 'abc') })).toEqual(['ab', 'a'])
    await expect(saver.put(at('t'), checkpoint('x'.repeat(97)), meta, {})).rejects.toThrow(RangeError)
    await saver.put(at('t', undefined, 'n'.repeat(500)), checkpoint('x'.repeat(96)), meta, {})
  })

  it.each([99, 100, 101])('pages through %i checkpoints and deletes only its thread', async (n) => {
    const store = open(temporary())
    const saver = new WarmSaver({ store })
    const made = Array.from({ length: n }, (_, i) => uuid6(i))
    for (const id of made) await saver.put(at('t'), checkpoint(id), meta, {})
    await saver.put(at('other'), checkpoint('keep'), meta, {})
    expect(await ids(saver, at('t'))).toEqual([...made].sort().reverse())
    expect(await ids(saver, at('t'), { limit: 3 })).toHaveLength(3)
    await saver.deleteThread('t')
    expect(await ids(saver, {})).toEqual(['keep'])
  })

  it('stores state far above the document limit and removes it with the thread', async () => {
    const store = open(temporary())
    const saver = new WarmSaver({ store })
    const big = 'é'.repeat(3_000_000)
    const config = await saver.put(at('t'), checkpoint('c', { big }), meta, { big: 1 })
    await saver.putWrites(config, [['big', big], ['small', 1]], 'task')
    const tuple = await saver.getTuple(config)
    expect(tuple.checkpoint.channel_values.big === big).toBe(true)
    expect(tuple.pendingWrites.map(([task, channel, value]) => [task, channel, value === big])).toEqual([
      ['task', 'big', true],
      ['task', 'small', false],
    ])
    await saver.deleteThread('t')
    expect(await store.memory.listDocuments(null, 10)).toEqual([])
  })

  it('stores an unchanged channel once and keeps forks with equal versions apart', async () => {
    const store = open(temporary())
    const saver = new WarmSaver({ store })
    const big = 'x'.repeat(100_000)
    const state = (id, value) => checkpoint(id, { big, value })
    const root = await saver.put(at('t'), state('1', 0), meta, { big: 1, value: 1 })
    const parts = async () => (await store.memory.listDocuments('pt/', 1000)).filter((d) => d.id.startsWith('pt/')).length
    const before = await parts()
    const left = await saver.put(root, state('2', 'left'), meta, { value: 2 })
    const right = await saver.put(root, state('3', 'right'), meta, { value: 2 })
    expect(await parts()).toBe(before)
    expect((await saver.getTuple(left)).checkpoint.channel_values).toEqual({ big, value: 'left' })
    expect((await saver.getTuple(right)).checkpoint.channel_values).toEqual({ big, value: 'right' })
    const orphan = await saver.put(at('t', 'never-saved'), state('4', 1), meta, {})
    expect((await saver.getTuple(orphan)).checkpoint.channel_values).toEqual({ big, value: 1 })
    const odd = checkpoint('5', JSON.parse('{"__proto__": 1, "constructor": 2}'))
    const kept = await saver.getTuple(await saver.put(at('t'), odd, meta, JSON.parse('{"__proto__": 1, "constructor": 1}')))
    expect(Object.entries(kept.checkpoint.channel_values)).toEqual([['__proto__', 1], ['constructor', 2]])
  })

  it('stores state whose JSON grows when it is escaped', async () => {
    const saver = new WarmSaver({ store: open(temporary()) })
    const many = Object.fromEntries(Array.from({ length: 2000 }, (_, i) => [`канал-${i}`, 'x']))
    const config = await saver.put(at('t'), checkpoint('c', many), meta, Object.fromEntries(Object.keys(many).map((k) => [k, 1])))
    expect((await saver.getTuple(config)).checkpoint.channel_values).toEqual(many)
  })

  it('keeps the first writes of a repeated task but replaces its error', async () => {
    const saver = new WarmSaver({ store: open(temporary()) })
    const config = await saver.put(at('t'), checkpoint('c'), meta, {})
    await saver.putWrites(config, [['a', 1], ['__error__', 'one']], 'task')
    await saver.putWrites(config, [['a', 2], ['__error__', 'two']], 'task')
    expect((await saver.getTuple(config)).pendingWrites).toEqual([['task', '__error__', 'two'], ['task', 'a', 1]])
  })

  it('separates collections and leaves other records alone', async () => {
    const one = open(temporary(), 'one')
    const two = new WarmStore({ memory: one.memory, embedder: one.embedder, collection: 'two' })
    await new WarmSaver({ store: one }).put(at('t'), checkpoint('c'), meta, {})
    await one.remember([{ id: 'note', text: 'a checkpoint note' }])
    expect(await new WarmSaver({ store: two }).getTuple(at('t'))).toBeUndefined()
    expect(await ids(new WarmSaver({ store: two }), {})).toEqual([])
    await new WarmSaver({ store: one }).deleteThread('t')
    expect((await one.recall('checkpoint note')).map((hit) => hit.id)).toEqual(['note'])
  })
})
