// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
import { createHash } from 'node:crypto'
import {
  BaseCheckpointSaver,
  TASKS,
  WRITES_IDX_MAP,
  compareWritesSortKeys,
  copyCheckpoint,
  getCheckpointId,
  maxChannelVersion,
  writesSortKey,
  type ChannelVersions,
  type Checkpoint,
  type CheckpointListOptions,
  type CheckpointMetadata,
  type CheckpointPendingWrite,
  type CheckpointTuple,
  type PendingWrite,
  type SerializerProtocol,
} from '@langchain/langgraph-checkpoint'
import type { BatchOpJs, ListedDocument } from 'warm-memory'
import type { WarmStore } from 'warm-memory/core'

/** The engine caps a document's metadata, where the data lives, at 64 KiB. */
const PART_CHARS = 48 * 1024
/** A channel value up to this size is kept in each checkpoint; a longer one is stored once and referenced. */
const INLINE_CHANNEL_CHARS = 1024
const PARTS_PER_BATCH = 64
const PAGE = 100
/** Two hex digits a byte, within the engine's 256-byte ids. */
const MAX_CHECKPOINT_ID_BYTES = 96

type RunnableConfig = CheckpointTuple['config']
type Dumped = [type: string, base64: string]

export interface WarmSaverInput {
  /** The store to keep checkpoints in. Its `collection` separates one saver's threads from another's. */
  store: WarmStore
  serde?: SerializerProtocol
}

interface Head {
  thread: string
  ns: string
  id: string
  parent?: string
}

/** Data kept inline, or the content hash and number of the part documents that hold it. */
type Blob = { data: string } | { parts: number; hash: string }

interface Saved {
  /** Without its channel values. */
  checkpoint: Dumped
  metadata: Dumped
  channels: Record<string, Blob>
}

function hash(...parts: string[]): string {
  return createHash('sha256').update(JSON.stringify(parts)).digest('hex').slice(0, 32)
}

/** Sorts in the reverse order of `id`, so a scan meets the newest checkpoint first. */
function descending(id: string): string {
  const bytes = Buffer.from(id, 'utf8')
  if (bytes.length > MAX_CHECKPOINT_ID_BYTES) throw new RangeError(`checkpoint_id exceeds ${MAX_CHECKPOINT_ID_BYTES} bytes`)
  // 'g' follows every hex digit, which puts an id after the longer ids it is a prefix of.
  return `${Buffer.from(bytes.map((b) => 255 - b)).toString('hex')}g`
}

function required(config: RunnableConfig, key: 'thread_id' | 'checkpoint_id'): string {
  const value = config.configurable?.[key]
  if (value === undefined || value === null || value === '') {
    throw new Error(`The passed RunnableConfig is missing a required "${key}" field in its "configurable" property.`)
  }
  return String(value)
}

function configFor(thread: string, ns: string, id: string): RunnableConfig {
  return { configurable: { thread_id: thread, checkpoint_ns: ns, checkpoint_id: id } }
}

/**
 * LangGraph.js checkpointer that keeps graph state in a local WARM store.
 *
 * Finding the newest checkpoint of a thread is one ordered lookup, whatever the size of the store.
 * A checkpoint becomes visible only after all its data is stored. State of any size is accepted, and
 * channels that did not change since the parent checkpoint are not stored again.
 */
export class WarmSaver extends BaseCheckpointSaver {
  private readonly store: WarmStore
  private readonly embedding: number[]

  constructor({ store, serde }: WarmSaverInput) {
    super(serde)
    this.store = store
    this.embedding = [1, ...new Array<number>(store.embedder.space.dimensions - 1).fill(0)]
  }

  async getTuple(config: RunnableConfig): Promise<CheckpointTuple | undefined> {
    const thread = config.configurable?.thread_id
    if (thread === undefined) return undefined
    const prefix = this.checkpoints(String(thread), config.configurable?.checkpoint_ns ?? '')
    const id = getCheckpointId(config)
    if (id) {
      const row = await this.store.memory.getDocumentInfo(prefix + descending(id))
      return row ? this.tuple(row) : undefined
    }
    for await (const row of this.scan(prefix, prefix, 1)) return this.tuple(row)
    return undefined
  }

  async *list(config: RunnableConfig, options: CheckpointListOptions = {}): AsyncGenerator<CheckpointTuple> {
    const { thread_id: thread, checkpoint_ns: ns, checkpoint_id: only } = config.configurable ?? {}
    const before = options.before?.configurable?.checkpoint_id as string | undefined
    const wanted = Object.entries(options.filter ?? {})
    let left = options.limit ?? Infinity
    if (left <= 0) return
    let prefix = 'cp/'
    if (thread !== undefined) prefix = ns === undefined ? `cp/${this.thread(String(thread))}/` : this.checkpoints(String(thread), ns)
    const after = before !== undefined && thread !== undefined && ns !== undefined ? prefix + descending(before) : prefix
    for await (const row of this.scan(prefix, after, Math.min(left, PAGE))) {
      const head = row.metadata.head as Head
      if (row.metadata.collection !== this.store.collection) continue
      if (ns !== undefined && head.ns !== ns) continue
      if (only && head.id !== only) continue
      if (before !== undefined && head.id >= before) continue
      const tuple = await this.tuple(row)
      const metadata = tuple.metadata as Record<string, unknown> | undefined
      if (!wanted.every(([key, value]) => metadata?.[key] === value)) continue
      yield tuple
      if (--left <= 0) return
    }
  }

  async put(
    config: RunnableConfig,
    checkpoint: Checkpoint,
    metadata: CheckpointMetadata,
    newVersions: ChannelVersions,
  ): Promise<RunnableConfig> {
    const thread = required(config, 'thread_id')
    const ns: string = config.configurable?.checkpoint_ns ?? ''
    const head: Head = { thread, ns, id: checkpoint.id }
    const parent = config.configurable?.checkpoint_id
    if (parent) head.parent = parent
    const ops: BatchOpJs[] = []
    const saved: Saved = {
      checkpoint: await this.dump({ ...copyCheckpoint(checkpoint), channel_values: {} }),
      metadata: await this.dump(metadata),
      channels: {},
    }
    let inherited: Record<string, Blob> | undefined
    for (const [channel, value] of Object.entries(checkpoint.channel_values)) {
      if (value === undefined) continue
      let blob: Blob | undefined
      if (!Object.hasOwn(newVersions, channel)) {
        // The caller vouches that an unlisted channel equals the parent's. With no parent there is
        // nothing it can equal, and LangGraph's contract is to leave it out.
        if (!parent) continue
        inherited ??= await this.channels(thread, ns, parent)
        blob = Object.hasOwn(inherited, channel) ? inherited[channel] : undefined
      }
      blob ??= await this.blob(thread, JSON.stringify(await this.dump(value)), ops, INLINE_CHANNEL_CHARS)
      Object.defineProperty(saved.channels, channel, { value: blob, enumerable: true })
    }
    const blob = await this.blob(thread, JSON.stringify(saved), ops)
    ops.push(this.row(this.checkpoints(thread, ns) + descending(checkpoint.id), { head, blob }))
    await this.store.memory.writeBatch(ops)
    return configFor(thread, ns, checkpoint.id)
  }

  async putWrites(config: RunnableConfig, writes: PendingWrite[], taskId: string, taskPath = ''): Promise<void> {
    const thread = required(config, 'thread_id')
    const prefix = `${this.writes(thread, config.configurable?.checkpoint_ns ?? '', required(config, 'checkpoint_id'))}${hash(taskId)}/`
    const ops: BatchOpJs[] = []
    for (const [i, [channel, value]] of writes.entries()) {
      const idx = WRITES_IDX_MAP[channel] ?? i
      const id = prefix + idx
      // A repeated task keeps its first writes; errors and interrupts, below zero, are replaced.
      if (idx >= 0 && (await this.store.memory.getDocumentInfo(id))) continue
      const blob = await this.blob(thread, JSON.stringify(await this.dump(value)), ops)
      ops.push(this.row(id, { write: { task: taskId, path: taskPath, channel, idx }, blob }))
    }
    for (let i = 0; i < ops.length; i += PARTS_PER_BATCH) await this.store.memory.writeBatch(ops.slice(i, i + PARTS_PER_BATCH))
  }

  async deleteThread(threadId: string): Promise<void> {
    // Checkpoints go first, so an interrupted delete never leaves one that cannot be read.
    for (const kind of ['cp', 'wr', 'pt']) {
      const prefix = `${kind}/${this.thread(threadId)}/`
      let ops: BatchOpJs[] = []
      for await (const { id } of this.scan(prefix, prefix, PAGE)) {
        ops.push({ op: 'delete', id })
        if (ops.length === PAGE) {
          await this.store.memory.writeBatch(ops)
          ops = []
        }
      }
      if (ops.length) await this.store.memory.writeBatch(ops)
    }
  }

  private thread(thread: string): string {
    return hash(this.store.collection, thread)
  }

  private checkpoints(thread: string, ns: string): string {
    return `cp/${this.thread(thread)}/${hash(ns)}/`
  }

  private writes(thread: string, ns: string, id: string): string {
    return `wr/${this.thread(thread)}/${hash(ns, id)}/`
  }

  private async *scan(prefix: string, after: string, page: number): AsyncGenerator<ListedDocument> {
    for (let cursor = after; ; ) {
      const rows = await this.store.memory.listDocuments(cursor, page)
      for (const row of rows) {
        if (!row.id.startsWith(prefix)) return
        yield row
      }
      const last = rows.at(-1)
      if (!last || rows.length < page) return
      cursor = last.id
    }
  }

  private row(id: string, metadata: Record<string, unknown>): BatchOpJs {
    return {
      op: 'memorize',
      document: {
        id,
        text: 'checkpoint',
        storeText: false,
        embeddings: [this.embedding],
        metadata: { ...metadata, collection: this.store.collection },
      },
    }
  }

  /** Inline when it fits. Otherwise the last parts join `ops`, after any earlier ones are stored. */
  private async blob(thread: string, data: string, ops: BatchOpJs[], inline = PART_CHARS): Promise<Blob> {
    if (data.length <= inline) return { data }
    const digest = hash(data)
    const parts = Math.ceil(data.length / PART_CHARS)
    for (let i = 0; i < parts; i++) {
      if (ops.length === PARTS_PER_BATCH) await this.store.memory.writeBatch(ops.splice(0))
      ops.push(this.row(this.part(thread, digest, i), { part: data.slice(i * PART_CHARS, (i + 1) * PART_CHARS) }))
    }
    return { parts, hash: digest }
  }

  private part(thread: string, digest: string, i: number): string {
    return `pt/${this.thread(thread)}/${digest}/${i}`
  }

  private async channels(thread: string, ns: string, id: string): Promise<Record<string, Blob>> {
    const row = await this.store.memory.getDocumentInfo(this.checkpoints(thread, ns) + descending(id))
    return row ? (await this.read<Saved>(thread, row.metadata.blob as Blob)).channels : {}
  }

  private async read<T>(thread: string, blob: Blob): Promise<T> {
    if ('data' in blob) return JSON.parse(blob.data) as T
    const parts: string[] = []
    for (let i = 0; i < blob.parts; i++) {
      const row = await this.store.memory.getDocumentInfo(this.part(thread, blob.hash, i))
      if (!row) throw new Error(`checkpoint data of thread ${JSON.stringify(thread)} is incomplete`)
      parts.push(row.metadata.part as string)
    }
    return JSON.parse(parts.join('')) as T
  }

  /** ASCII, so its length in characters is its length in bytes. */
  private async dump(value: unknown): Promise<Dumped> {
    const [type, bytes] = await this.serde.dumpsTyped(value)
    return [type, Buffer.from(bytes).toString('base64')]
  }

  private async load<T>([type, data]: Dumped): Promise<T> {
    return (await this.serde.loadsTyped(type, new Uint8Array(Buffer.from(data, 'base64')))) as T
  }

  private async pending(thread: string, ns: string, id: string): Promise<CheckpointPendingWrite[]> {
    const prefix = this.writes(thread, ns, id)
    const pending = []
    for await (const { metadata } of this.scan(prefix, prefix, PAGE)) {
      const { task, path, channel, idx } = metadata.write as { task: string; path: string; channel: string; idx: number }
      const value = await this.load(await this.read<Dumped>(thread, metadata.blob as Blob))
      pending.push({ key: writesSortKey(path, task, idx), write: [task, channel, value] as CheckpointPendingWrite })
    }
    return pending.sort((a, b) => compareWritesSortKeys(a.key, b.key)).map((p) => p.write)
  }

  private async tuple(row: ListedDocument): Promise<CheckpointTuple> {
    const { thread, ns, id, parent } = row.metadata.head as Head
    const saved = await this.read<Saved>(thread, row.metadata.blob as Blob)
    const checkpoint = await this.load<Checkpoint>(saved.checkpoint)
    const values = await Promise.all(
      Object.entries(saved.channels).map(async ([channel, blob]) => [channel, await this.load(await this.read<Dumped>(thread, blob))]),
    )
    checkpoint.channel_values = Object.fromEntries(values)
    if (checkpoint.v < 4 && parent) {
      // Before version 4, sends waited in the parent's writes instead of a channel.
      const sends = (await this.pending(thread, ns, parent)).filter(([, channel]) => channel === TASKS)
      checkpoint.channel_values[TASKS] = sends.map(([, , value]) => value)
      const versions = Object.values(checkpoint.channel_versions)
      checkpoint.channel_versions[TASKS] = versions.length ? maxChannelVersion(...versions) : this.getNextVersion(undefined)
    }
    const tuple: CheckpointTuple = {
      config: configFor(thread, ns, id),
      checkpoint,
      metadata: await this.load<CheckpointMetadata>(saved.metadata),
      pendingWrites: await this.pending(thread, ns, id),
    }
    if (parent) tuple.parentConfig = configFor(thread, ns, parent)
    return tuple
  }
}
