// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
import { randomUUID } from 'node:crypto'
import type { BatchOpJs, ListedDocument, WarmMemorySystem } from 'warm-memory'
import { fits, split } from './parts'

const PAGE = 100
const MAX_BATCH_OPS = 1024
const MAX_BATCH_BYTES = 8 * 1024 * 1024
const PARTS_PER_BATCH = 64

/** Data kept inline, or the number of part documents under `<parts>/<owner>/<version>/` that hold it. */
export type Blob = { data: string } | { parts: number; version: string }

/** Operations to commit together, with the parts they refer to and the owners whose old parts they retire. */
export class Changes {
  readonly parts: BatchOpJs[] = []
  /** Each group is committed whole. */
  readonly groups: BatchOpJs[][] = []
  /** Owner to the part version still in use, if any. */
  readonly owners = new Map<string, string | undefined>()
}

const locks = new WeakMap<WarmMemorySystem, Promise<unknown>>()

/** Records addressed by key in a native store: their data is document metadata, and they are not searchable. */
export class Rows {
  constructor(
    private readonly memory: WarmMemorySystem,
    readonly embedding: number[],
    private readonly text: string,
    private readonly parts: string,
  ) {}

  /** Runs `op` alone among the exclusive operations on this store. `op` must not call this again. */
  exclusive<T>(op: () => Promise<T>): Promise<T> {
    const run = (locks.get(this.memory) ?? Promise.resolve()).then(op)
    locks.set(
      this.memory,
      run.then(
        () => undefined,
        () => undefined,
      ),
    )
    return run
  }

  async get<T>(key: string): Promise<T | undefined> {
    return (await this.memory.getDocumentInfo(key))?.metadata as T | undefined
  }

  async *scan(prefix: string, after = prefix): AsyncGenerator<ListedDocument> {
    for (let cursor = after; ; ) {
      const rows = await this.memory.listDocuments(cursor, PAGE)
      for (const row of rows) {
        if (!row.id.startsWith(prefix)) return
        yield row
      }
      const last = rows.at(-1)
      if (!last || rows.length < PAGE) return
      cursor = last.id
    }
  }

  row(id: string, metadata: object): BatchOpJs {
    return { op: 'memorize', document: { id, text: this.text, storeText: false, embeddings: [this.embedding], metadata } }
  }

  /** Stores `value` for `owner`, whose earlier parts are removed once the changes are committed. */
  blob(changes: Changes, owner: string, value: unknown): Blob {
    const data = JSON.stringify(value)
    if (fits(data)) {
      changes.owners.set(owner, undefined)
      return { data }
    }
    const version = randomUUID()
    const parts = split(data)
    for (const [i, part] of parts.entries()) changes.parts.push(this.row(`${this.parts}/${owner}/${version}/${i}`, { part }))
    changes.owners.set(owner, version)
    return { parts: parts.length, version }
  }

  async read<T>(owner: string, blob: Blob): Promise<T> {
    if ('data' in blob) return JSON.parse(blob.data) as T
    const parts: string[] = []
    for (let i = 0; i < blob.parts; i++) {
      const row = await this.get<{ part: string }>(`${this.parts}/${owner}/${blob.version}/${i}`)
      if (!row) throw new Error(`stored data of ${owner} is incomplete`)
      parts.push(row.part)
    }
    return JSON.parse(parts.join('')) as T
  }

  /** New parts first and old parts last, so what a row refers to is always there. */
  async commit({ parts, groups, owners }: Changes): Promise<void> {
    for (let i = 0; i < parts.length; i += PARTS_PER_BATCH) await this.memory.writeBatch(parts.slice(i, i + PARTS_PER_BATCH))
    let ops: BatchOpJs[] = []
    let bytes = 0
    const flush = async () => {
      if (ops.length) await this.memory.writeBatch(ops)
      ops = []
      bytes = 0
    }
    for (const group of groups) {
      const size = Buffer.byteLength(JSON.stringify(group))
      if (ops.length + group.length > MAX_BATCH_OPS || bytes + size > MAX_BATCH_BYTES) await flush()
      ops.push(...group)
      bytes += size
    }
    await flush()
    for (const [owner, version] of owners) {
      const prefix = `${this.parts}/${owner}/`
      await this.remove(prefix, version && `${prefix}${version}/`)
    }
  }

  async remove(prefix: string, except?: string): Promise<void> {
    let ops: BatchOpJs[] = []
    for await (const { id } of this.scan(prefix)) {
      if (except && id.startsWith(except)) continue
      ops.push({ op: 'delete', id })
      if (ops.length === MAX_BATCH_OPS) await this.memory.writeBatch(ops.splice(0))
    }
    if (ops.length) await this.memory.writeBatch(ops)
  }
}
