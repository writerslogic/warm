// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
import { createHash, randomUUID } from 'node:crypto'
import {
  MastraCompositeStore,
  MemoryStorage,
  calculatePagination,
  jsonValueEquals,
  normalizePerPage,
  storageMessageMatchesMetadataFilter,
  validateStorageMetadataFilter,
  type StorageCloneThreadInput,
  type StorageCopyThreadOutput,
  type StorageListMessagesByResourceIdInput,
  type StorageListMessagesInput,
  type StorageListMessagesOutput,
  type StorageListThreadsInput,
  type StorageListThreadsOutput,
  type StorageResourceType,
} from '@mastra/core/storage'
import type { MastraDBMessage, StorageThreadType } from '@mastra/core/memory'
import type { BatchOpJs, ListedDocument } from 'warm-memory'
import { WarmStore, type Embedder, type WarmStoreOptions } from 'warm-memory/core'
import { fits, split } from '../../../shared/parts'

const PAGE = 100
const MAX_BATCH_OPS = 1024
const PARTS_PER_BATCH = 64
/** The largest time a Date holds. */
const MAX_TIME = 8_640_000_000_000_000n
const MAX_COUNT = 0xffff_ffff
const EMBEDDING = [1, 0]

type Json = Record<string, unknown>
type Updates = Parameters<MemoryStorage['updateMessages']>[0]['messages']

/** Data kept inline, or the number of part documents under `parts/<version>/` that hold it. */
type Blob = { data: string } | { parts: number; version: string }

interface MessageRow {
  id: string
  thread: string
  resource: string
  /** Milliseconds. */
  created: number
  blob: Blob
}

interface ThreadRow {
  id: string
  resource: string
  created: number
  updated: number
  blob: Blob
}

/** A message found by a scan. Its row is dropped when the caller will not need the content. */
interface Found {
  key: string
  stamp: string
  id: string
  row: MessageRow | undefined
}

interface Query {
  matches(row: MessageRow): Promise<boolean>
  /** Bounds on `created`, inclusive. */
  from: number
  to: number
}

/** Operations to commit together, with the parts they refer to and the owners whose old parts they retire. */
class Changes {
  readonly parts: BatchOpJs[] = []
  readonly groups: BatchOpJs[][] = []
  /** Owner key to the part version still in use, if any. */
  readonly owners = new Map<string, string | undefined>()
}

export interface WarmStorageOptions extends Pick<WarmStoreOptions, 'path' | 'warmConfig'> {
  id: string
}

function hash(value: string): string {
  return createHash('sha256').update(value).digest('hex').slice(0, 32)
}

function time(value: Date | string | number, name: string): number {
  const ms = new Date(value).getTime()
  if (Number.isNaN(ms)) throw new Error(`${name} is not a valid date`)
  return ms
}

/** Sorts newest first. Any time a Date holds fits in 14 hex digits. */
function descendingTime(ms: number): string {
  return (MAX_TIME - BigInt(ms)).toString(16).padStart(14, '0')
}

function thread(row: ThreadRow, { title, metadata }: { title?: string; metadata?: Json }): StorageThreadType {
  return {
    id: row.id,
    resourceId: row.resource,
    ...(title !== undefined ? { title } : {}),
    ...(metadata !== undefined ? { metadata } : {}),
    createdAt: new Date(row.created),
    updatedAt: new Date(row.updated),
  }
}

/** Mastra's memory domain: threads, messages and resources with their working memory. */
export class WarmMemoryStorage extends MemoryStorage {
  override readonly supportsPartialThreadUpdate: boolean = true
  // One process holds a store at a time, so the lock below makes each merge atomic.
  override readonly supportsAtomicWorkingMemoryMerge: boolean = true
  private readonly store: WarmStore
  private lock: Promise<unknown> = Promise.resolve()
  private session = Date.now()
  private count = 0

  constructor(store: WarmStore) {
    super()
    this.store = store
  }

  async getThreadById({ threadId, resourceId }: { threadId: string; resourceId?: string }): Promise<StorageThreadType | null> {
    return this.exclusive(async () => {
      const found = await this.loadThread(threadId)
      return found && (resourceId === undefined || found.resourceId === resourceId) ? found : null
    })
  }

  async saveThread({ thread }: { thread: StorageThreadType }): Promise<StorageThreadType> {
    return this.exclusive(async () => {
      const changes = new Changes()
      await this.putThread(changes, thread)
      await this.commit(changes)
      return thread
    })
  }

  async updateThread({ id, title, metadata }: { id: string; title?: string; metadata?: Json }): Promise<StorageThreadType> {
    return this.exclusive(async () => {
      const old = await this.loadThread(id)
      if (!old) throw new Error(`Thread with id ${id} not found`)
      const updated: StorageThreadType = {
        ...old,
        ...(title !== undefined ? { title } : {}),
        metadata: { ...old.metadata, ...metadata },
        updatedAt: new Date(Math.max(Date.now(), old.updatedAt.getTime() + 1)),
      }
      const changes = new Changes()
      await this.putThread(changes, updated)
      await this.commit(changes)
      return updated
    })
  }

  async deleteThread({ threadId }: { threadId: string }): Promise<void> {
    await this.exclusive(async () => {
      // The thread goes last, so an interrupted delete can be repeated.
      const prefix = this.messages(threadId)
      for (;;) {
        const rows: ListedDocument[] = []
        for await (const row of this.scan(prefix, prefix)) if (rows.push(row) === PAGE) break
        if (!rows.length) break
        const changes = new Changes()
        for (const row of rows) this.dropMessage(changes, row.id, row.metadata as MessageRow)
        await this.commit(changes)
      }
      const key = this.threadKey(threadId)
      const row = await this.get<ThreadRow>(key)
      if (!row) return
      const changes = new Changes()
      changes.groups.push([{ op: 'delete', id: key }, { op: 'delete', id: this.resourceThreads(row.resource) + hash(threadId) }])
      changes.owners.set(key, undefined)
      await this.commit(changes)
    })
  }

  async listThreads({ page = 0, perPage: wanted, orderBy, filter }: StorageListThreadsInput): Promise<StorageListThreadsOutput> {
    const { field, direction } = this.parseOrderBy(orderBy)
    this.validatePaginationInput(page, wanted ?? 100)
    this.validateMetadataKeys(filter?.metadata)
    const limit = normalizePerPage(wanted, 100)
    const { offset, perPage } = calculatePagination(page, wanted, limit)
    const metadata = Object.entries(filter?.metadata ?? {})
    return this.exclusive(async () => {
      const rows: ThreadRow[] = []
      for await (const row of this.threadRows(filter?.resourceId)) {
        if (metadata.length) {
          const saved = (await this.loadThread(row.id))?.metadata
          if (!saved || !metadata.every(([key, value]) => jsonValueEquals(saved[key], value))) continue
        }
        rows.push(row)
      }
      const at = field === 'updatedAt' ? 'updated' : 'created'
      const sign = direction === 'ASC' ? 1 : -1
      rows.sort((a, b) => sign * (a[at] - b[at]) || (a.id < b.id ? -1 : 1))
      const threads: StorageThreadType[] = []
      for (const row of rows.slice(offset, offset + limit)) threads.push(await this.readThread(row))
      return { threads, total: rows.length, page, perPage, hasMore: offset + limit < rows.length }
    })
  }

  async copyThread(args: StorageCloneThreadInput): Promise<StorageCopyThreadOutput> {
    const { sourceThreadId, newThreadId = randomUUID(), resourceId, title, metadata, options } = args
    return this.exclusive(async () => {
      const source = await this.loadThread(sourceThreadId)
      if (!source) throw new Error(`Source thread with id ${sourceThreadId} not found`)
      if (await this.get(this.threadKey(newThreadId))) throw new Error(`Thread with id ${newThreadId} already exists`)
      const { startDate, endDate, messageIds } = options?.messageFilter ?? {}
      const only = messageIds?.length ? new Set(messageIds) : undefined
      const limit = options?.messageLimit && options.messageLimit > 0 ? options.messageLimit : Infinity
      const found: Found[] = []
      const query: Query = {
        matches: async (row) => !only || only.has(row.id),
        from: startDate ? time(startDate, 'startDate') : -Infinity,
        to: endDate ? time(endDate, 'endDate') : Infinity,
      }
      for await (const message of this.find(this.messages(sourceThreadId), query)) {
        if (found.length >= limit) break
        found.push({ ...message, row: undefined })
      }
      found.reverse()

      const now = new Date()
      const last = found.at(-1)?.id
      const copy: StorageThreadType = {
        id: newThreadId,
        resourceId: resourceId || source.resourceId,
        ...(title || source.title ? { title: title || `Clone of ${source.title}` } : {}),
        metadata: { ...metadata, clone: { sourceThreadId, clonedAt: now, ...(last !== undefined ? { lastMessageId: last } : {}) } },
        createdAt: now,
        updatedAt: now,
      }
      const messageIdMap: Record<string, string> = {}
      for (let i = 0; i < found.length; i += PAGE) {
        const changes = new Changes()
        for (const message of found.slice(i, i + PAGE)) {
          const original = await this.readMessage(message)
          const id = randomUUID()
          messageIdMap[message.id] = id
          await this.putMessage(changes, { ...original, id, threadId: newThreadId, resourceId: resourceId || original.resourceId })
        }
        await this.commit(changes)
      }
      const changes = new Changes()
      await this.putThread(changes, copy)
      await this.commit(changes)
      return { thread: copy, messageIdMap }
    })
  }

  async saveMessages({ messages }: { messages: MastraDBMessage[] }): Promise<{ messages: MastraDBMessage[] }> {
    for (const { threadId, resourceId, createdAt } of messages) {
      if (!threadId) throw new Error('Expected to find a threadId for message, but none was given')
      if (!resourceId) throw new Error('Expected to find a resourceId for message, but none was given')
      time(createdAt, 'createdAt')
    }
    if (!messages.length) return { messages }
    return this.exclusive(async () => {
      const changes = new Changes()
      for (const message of new Map(messages.map((m) => [m.id, m])).values()) await this.putMessage(changes, message)
      await this.touch(changes, new Set(messages.map((m) => m.threadId as string)))
      await this.commit(changes)
      return { messages }
    })
  }

  async updateMessages({ messages }: { messages: Updates }): Promise<MastraDBMessage[]> {
    return this.exclusive(async () => {
      const changes = new Changes()
      const threads = new Set<string>()
      const updated = new Map<string, MastraDBMessage>()
      for (const update of messages) {
        const old = updated.get(update.id) ?? (await this.loadMessage(update.id))
        if (!old) continue
        const { content, ...fields } = update as Partial<MastraDBMessage> & { id: string }
        const set = Object.fromEntries(Object.entries(fields).filter(([, value]) => value !== undefined && value !== null))
        const next = { ...old, ...set } as MastraDBMessage
        if (content !== undefined) {
          next.content = { ...old.content, ...content }
          if (old.content.metadata && content.metadata) next.content.metadata = { ...old.content.metadata, ...content.metadata }
        }
        updated.set(next.id, next)
        threads.add(old.threadId as string).add(next.threadId as string)
      }
      for (const message of updated.values()) await this.putMessage(changes, message)
      await this.touch(changes, threads)
      await this.commit(changes)
      return [...updated.values()]
    })
  }

  override async deleteMessages(messageIds: string[]): Promise<void> {
    if (!messageIds?.length) return
    await this.exclusive(async () => {
      const changes = new Changes()
      const threads = new Set<string>()
      for (const id of new Set(messageIds)) {
        const found = await this.locate(id)
        if (!found) continue
        threads.add(found.row.thread)
        this.dropMessage(changes, found.key, found.row)
      }
      await this.touch(changes, threads)
      await this.commit(changes)
    })
  }

  async listMessagesById({ messageIds }: { messageIds: string[] }): Promise<{ messages: MastraDBMessage[] }> {
    return this.exclusive(async () => {
      const messages: MastraDBMessage[] = []
      for (const id of new Set(messageIds)) {
        const message = await this.loadMessage(id)
        if (message) messages.push(message)
      }
      return { messages: messages.sort((a, b) => a.createdAt.getTime() - b.createdAt.getTime()) }
    })
  }

  async listMessages(args: StorageListMessagesInput): Promise<StorageListMessagesOutput> {
    const ids = Array.isArray(args.threadId) ? args.threadId : [args.threadId]
    if (!ids.length || ids.some((id) => !id?.trim())) throw new Error('threadId must be a non-empty string or array of non-empty strings')
    return this.list(args, [...new Set(ids)].map((id) => this.messages(id)), args.resourceId || undefined)
  }

  override async listMessagesByResourceId(args: StorageListMessagesByResourceIdInput): Promise<StorageListMessagesOutput> {
    return this.list(args, [this.resourceMessages(args.resourceId)], args.resourceId)
  }

  override async getResourceById({ resourceId }: { resourceId: string }): Promise<StorageResourceType | null> {
    return this.exclusive(() => this.loadResource(resourceId))
  }

  override async saveResource({ resource }: { resource: StorageResourceType }): Promise<StorageResourceType> {
    return this.exclusive(() => this.putResource(resource))
  }

  override async updateResource({ resourceId, workingMemory, metadata }: { resourceId: string; workingMemory?: string; metadata?: Json }): Promise<StorageResourceType> {
    return this.exclusive(() => this.changeResource(resourceId, () => workingMemory, metadata))
  }

  override async mergeResourceWorkingMemory({ resourceId, merge }: { resourceId: string; merge: (existing: string | undefined) => string }): Promise<StorageResourceType> {
    return this.exclusive(() => this.changeResource(resourceId, merge))
  }

  async dangerouslyClearAll(): Promise<void> {
    await this.exclusive(() => this.remove(''))
  }

  /**
   * Finishes the operations in progress and releases the store, which can then be opened again.
   * A composite store calls this when it closes.
   */
  async close(): Promise<void> {
    await this.exclusive(() => this.store.close())
    this.store.memory.close()
  }

  /** The private methods expect the lock to be held, and never call a public one. */
  private exclusive<T>(op: () => Promise<T>): Promise<T> {
    const run = this.lock.then(op)
    this.lock = run.then(
      () => undefined,
      () => undefined,
    )
    return run
  }

  private threadKey(id: string): string {
    return `th/${hash(id)}`
  }

  private resourceThreads(resource: string): string {
    return `tr/${hash(resource)}/`
  }

  private resourceKey(id: string): string {
    return `rs/${hash(id)}`
  }

  private messages(threadId: string): string {
    return `ms/${hash(threadId)}/`
  }

  private resourceMessages(resource: string): string {
    return `mr/${hash(resource)}/`
  }

  private pointer(messageId: string): string {
    return `mi/${hash(messageId)}`
  }

  /** The part of a message key that keeps insertion order among equal times, newest first like the times. */
  private sequence(): string {
    if (this.count === MAX_COUNT) {
      this.session = Math.max(Date.now(), this.session + 1)
      this.count = 0
    }
    return descendingTime(this.session) + (MAX_COUNT - this.count++).toString(16).padStart(8, '0')
  }

  private async get<T>(key: string): Promise<T | undefined> {
    return (await this.store.memory.getDocumentInfo(key))?.metadata as T | undefined
  }

  private async *scan(prefix: string, after: string): AsyncGenerator<ListedDocument> {
    for (let cursor = after; ; ) {
      const rows = await this.store.memory.listDocuments(cursor, PAGE)
      for (const row of rows) {
        if (!row.id.startsWith(prefix)) return
        yield row
      }
      const last = rows.at(-1)
      if (!last || rows.length < PAGE) return
      cursor = last.id
    }
  }

  private row(id: string, metadata: object): BatchOpJs {
    return { op: 'memorize', document: { id, text: 'mastra', storeText: false, embeddings: [EMBEDDING], metadata } }
  }

  /** Stores `value` for `owner`, whose earlier parts are removed once the changes are committed. */
  private blob(changes: Changes, owner: string, value: unknown): Blob {
    const data = JSON.stringify(value)
    if (fits(data)) {
      changes.owners.set(owner, undefined)
      return { data }
    }
    const version = randomUUID()
    const parts = split(data)
    for (const [i, part] of parts.entries()) changes.parts.push(this.row(`pt/${owner}/${version}/${i}`, { part }))
    changes.owners.set(owner, version)
    return { parts: parts.length, version }
  }

  private async read<T>(owner: string, blob: Blob): Promise<T> {
    if ('data' in blob) return JSON.parse(blob.data) as T
    const parts: string[] = []
    for (let i = 0; i < blob.parts; i++) {
      const row = await this.get<{ part: string }>(`pt/${owner}/${blob.version}/${i}`)
      if (!row) throw new Error(`stored data of ${owner} is incomplete`)
      parts.push(row.part)
    }
    return JSON.parse(parts.join('')) as T
  }

  /** New parts first and old parts last, so what a row refers to is always there. */
  private async commit({ parts, groups, owners }: Changes): Promise<void> {
    for (let i = 0; i < parts.length; i += PARTS_PER_BATCH) await this.store.memory.writeBatch(parts.slice(i, i + PARTS_PER_BATCH))
    let ops: BatchOpJs[] = []
    let bytes = 0
    const flush = async () => {
      if (ops.length) await this.store.memory.writeBatch(ops)
      ops = []
      bytes = 0
    }
    for (const group of groups) {
      const size = Buffer.byteLength(JSON.stringify(group))
      if (ops.length + group.length > MAX_BATCH_OPS || bytes + size > 8 * 1024 * 1024) await flush()
      ops.push(...group)
      bytes += size
    }
    await flush()
    for (const [owner, version] of owners) await this.remove(`pt/${owner}/`, version && `pt/${owner}/${version}/`)
  }

  private async remove(prefix: string, except?: string): Promise<void> {
    let ops: BatchOpJs[] = []
    for await (const { id } of this.scan(prefix, prefix)) {
      if (except && id.startsWith(except)) continue
      ops.push({ op: 'delete', id })
      if (ops.length === MAX_BATCH_OPS) await this.store.memory.writeBatch(ops.splice(0))
    }
    if (ops.length) await this.store.memory.writeBatch(ops)
  }

  private async *threadRows(resource?: string): AsyncGenerator<ThreadRow> {
    if (resource) {
      const prefix = this.resourceThreads(resource)
      for await (const { metadata } of this.scan(prefix, prefix)) {
        const row = await this.get<ThreadRow>(metadata.key as string)
        if (row) yield row
      }
    } else {
      for await (const { metadata } of this.scan('th/', 'th/')) yield metadata as ThreadRow
    }
  }

  private async readThread(row: ThreadRow): Promise<StorageThreadType> {
    return thread(row, await this.read(this.threadKey(row.id), row.blob))
  }

  private async loadThread(id: string): Promise<StorageThreadType | null> {
    const row = await this.get<ThreadRow>(this.threadKey(id))
    return row ? this.readThread(row) : null
  }

  private async putThread(changes: Changes, { id, resourceId, title, metadata, createdAt, updatedAt }: StorageThreadType): Promise<void> {
    const key = this.threadKey(id)
    const old = await this.get<ThreadRow>(key)
    const row: ThreadRow = {
      id,
      resource: resourceId,
      created: time(createdAt, 'createdAt'),
      updated: time(updatedAt, 'updatedAt'),
      blob: this.blob(changes, key, { title, metadata }),
    }
    const group = [this.row(key, row)]
    if (old?.resource !== resourceId) {
      if (old) group.push({ op: 'delete', id: this.resourceThreads(old.resource) + hash(id) })
      group.push(this.row(this.resourceThreads(resourceId) + hash(id), { key }))
    }
    changes.groups.push(group)
  }

  /** Marks threads as updated now, or just after their last update if the clock has not moved. */
  private async touch(changes: Changes, threads: Set<string>): Promise<void> {
    for (const id of threads) {
      const key = this.threadKey(id)
      const row = await this.get<ThreadRow>(key)
      if (row) changes.groups.push([this.row(key, { ...row, updated: Math.max(Date.now(), row.updated + 1) })])
    }
  }

  private async locate(id: string): Promise<{ key: string; row: MessageRow } | undefined> {
    const key = (await this.get<{ key: string }>(this.pointer(id)))?.key
    const row = key && (await this.get<MessageRow>(key))
    return key && row ? { key, row } : undefined
  }

  private async loadMessage(id: string): Promise<MastraDBMessage | undefined> {
    const found = await this.locate(id)
    return found && this.readRow(found.row)
  }

  private async readRow(row: MessageRow): Promise<MastraDBMessage> {
    const rest = await this.read<Json>(this.pointer(row.id), row.blob)
    return { ...rest, id: row.id, threadId: row.thread, resourceId: row.resource, createdAt: new Date(row.created) } as MastraDBMessage
  }

  private async readMessage({ key, id, row }: Found): Promise<MastraDBMessage> {
    const saved = row ?? (await this.get<MessageRow>(key))
    if (!saved) throw new Error(`message ${id} is missing from the store`)
    return this.readRow(saved)
  }

  private async putMessage(changes: Changes, { id, threadId, resourceId, createdAt, ...rest }: MastraDBMessage): Promise<void> {
    const old = await this.locate(id)
    const row: MessageRow = {
      id,
      thread: threadId as string,
      resource: resourceId as string,
      created: time(createdAt, 'createdAt'),
      blob: this.blob(changes, this.pointer(id), rest),
    }
    const stamp = descendingTime(row.created) + (old ? old.key.slice(-22) : this.sequence())
    const key = this.messages(row.thread) + stamp
    const index = this.resourceMessages(row.resource) + stamp
    const group: BatchOpJs[] = []
    if (old) {
      if (old.key !== key) group.push({ op: 'delete', id: old.key })
      const oldIndex = this.resourceMessages(old.row.resource) + this.stamp(old.key)
      if (oldIndex !== index) group.push({ op: 'delete', id: oldIndex })
    }
    group.push(this.row(key, row), this.row(index, { key }), this.row(this.pointer(id), { key }))
    changes.groups.push(group)
  }

  private dropMessage(changes: Changes, key: string, row: MessageRow): void {
    const pointer = this.pointer(row.id)
    changes.groups.push([key, this.resourceMessages(row.resource) + this.stamp(key), pointer].map((id) => ({ op: 'delete', id })))
    changes.owners.set(pointer, undefined)
  }

  private stamp(key: string): string {
    return key.slice(key.lastIndexOf('/') + 1)
  }

  /** Matching messages under a thread's or a resource's prefix, newest first. */
  private async *find(prefix: string, { matches, from, to }: Query, after?: string): AsyncGenerator<Found & { row: MessageRow }> {
    const start = after ?? (to === Infinity ? prefix : prefix + descendingTime(to))
    for await (const { id, metadata } of this.scan(prefix, start)) {
      const indexed = metadata.key as string | undefined
      const row = indexed === undefined ? (metadata as MessageRow) : await this.get<MessageRow>(indexed)
      if (!row) continue
      if (row.created < from) return
      if (await matches(row)) yield { key: indexed ?? id, stamp: this.stamp(id), id: row.id, row }
    }
  }

  private async list(args: Omit<StorageListMessagesInput, 'threadId'>, prefixes: string[], resource?: string): Promise<StorageListMessagesOutput> {
    const { include, filter, page = 0, perPage: wanted, orderBy, includeTotal = true } = args
    const metadata = validateStorageMetadataFilter(filter?.metadata)
    const { direction } = this.parseOrderBy(orderBy, 'ASC')
    const limit = normalizePerPage(wanted, 40)
    if (page < 0) throw new Error('page must be >= 0')
    if (page * limit > Number.MAX_SAFE_INTEGER / 2) throw new Error('page value too large')
    const { offset, perPage } = calculatePagination(page, wanted, limit)
    if (limit === 0 && !include?.length) return { messages: [], total: 0, page, perPage, hasMore: false }

    const newest = direction === 'DESC'
    const order = (a: Found, b: Found) => (a.stamp < b.stamp === newest ? -1 : 1)
    const range = filter?.dateRange
    const query: Query = {
      from: range?.start ? time(range.start, 'dateRange.start') + (range.startExclusive ? 1 : 0) : -Infinity,
      to: range?.end ? time(range.end, 'dateRange.end') - (range.endExclusive ? 1 : 0) : Infinity,
      matches: async (row) => {
        if (resource !== undefined && row.resource !== resource) return false
        return !metadata || storageMessageMatchesMetadataFilter((await this.readRow(row)).content, metadata)
      },
    }

    return this.exclusive(async () => {
      const end = offset + limit
      // Without a total, the newest messages are found without reading the rest of the thread.
      const enough = newest && !includeTotal ? end + 1 : Infinity
      const matching: Found[] = []
      for (const prefix of limit === 0 ? [] : prefixes) {
        let n = 0
        for await (const found of this.find(prefix, query)) {
          matching.push(wanted === false || (newest && n < end) ? found : { ...found, row: undefined })
          if (++n >= enough) break
        }
      }
      matching.sort(order)
      const chosen = new Map(matching.slice(offset, end).map((m) => [m.id, m]))
      const returned = chosen.size
      for (const found of await this.included(include, resource)) if (!chosen.has(found.id)) chosen.set(found.id, found)

      let hasMore = end < matching.length
      if (hasMore && include?.length && !metadata && enough === Infinity) hasMore = matching.some((m) => !chosen.has(m.id))
      const messages: MastraDBMessage[] = []
      for (const found of [...chosen.values()].sort(order)) messages.push(await this.readMessage(found))
      const total = enough === Infinity ? matching.length : Math.min(matching.length, offset + returned + (hasMore ? 1 : 0))
      return { messages, total, page, perPage, hasMore }
    })
  }

  /** The included messages with the neighbours asked for, all in the thread of each and within `resource`. */
  private async included(include: StorageListMessagesInput['include'], resource?: string): Promise<Found[]> {
    const found = new Map<string, Found>()
    const matches = async (row: MessageRow) => resource === undefined || row.resource === resource
    for (const { id, withPreviousMessages = 0, withNextMessages = 0 } of include ?? []) {
      const target = await this.locate(id)
      if (!target || !(await matches(target.row))) continue
      found.set(id, { key: target.key, stamp: this.stamp(target.key), id, row: target.row })
      const prefix = this.messages(target.row.thread)
      const query: Query = { matches, from: -Infinity, to: Infinity }
      let left = withPreviousMessages
      if (left > 0) {
        for await (const older of this.find(prefix, query, target.key)) {
          found.set(older.id, older)
          if (--left <= 0) break
        }
      }
      if (withNextMessages > 0) for (const newer of await this.newer(prefix, target, query, withNextMessages)) found.set(newer.id, newer)
    }
    return [...found.values()]
  }

  /**
   * The `n` messages just newer than `target`. Scans run from new to old, so this starts from
   * ever later times until enough messages lie between, instead of from the end of the thread.
   */
  private async newer(prefix: string, target: { key: string; row: MessageRow }, query: Query, n: number): Promise<Found[]> {
    for (let span = 60_000; ; span *= 8) {
      const to = target.row.created + span
      const whole = to >= Number(MAX_TIME)
      const window: Found[] = []
      for await (const found of this.find(prefix, { ...query, to: whole ? Infinity : to })) {
        if (found.key >= target.key) break
        window.push(found)
        if (window.length > n) window.shift()
      }
      if (window.length === n || whole) return window
    }
  }

  private async loadResource(id: string): Promise<StorageResourceType | null> {
    const key = this.resourceKey(id)
    const row = await this.get<{ created: number; updated: number; blob: Blob }>(key)
    if (!row) return null
    const rest = await this.read<Pick<StorageResourceType, 'workingMemory' | 'metadata'>>(key, row.blob)
    return { id, ...rest, createdAt: new Date(row.created), updatedAt: new Date(row.updated) }
  }

  private async putResource(resource: StorageResourceType): Promise<StorageResourceType> {
    const { id, workingMemory, metadata, createdAt, updatedAt } = resource
    const key = this.resourceKey(id)
    const changes = new Changes()
    const blob = this.blob(changes, key, { workingMemory, metadata })
    changes.groups.push([this.row(key, { created: time(createdAt, 'createdAt'), updated: time(updatedAt, 'updatedAt'), blob })])
    await this.commit(changes)
    return resource
  }

  private async changeResource(id: string, merge: (existing: string | undefined) => string | undefined, metadata?: Json): Promise<StorageResourceType> {
    const old = await this.loadResource(id)
    const now = new Date()
    const workingMemory = merge(old?.workingMemory) ?? old?.workingMemory
    return this.putResource({
      id,
      ...(workingMemory !== undefined ? { workingMemory } : {}),
      metadata: { ...old?.metadata, ...metadata },
      createdAt: old?.createdAt ?? now,
      updatedAt: now,
    })
  }
}

const embedder: Embedder = {
  space: { model: 'mastra-storage', revision: '1', dimensions: EMBEDDING.length, normalization: 'l2', metric: 'cosine' },
  encodeDocuments: async (texts) => texts.map(() => EMBEDDING),
  encodeQuery: async () => EMBEDDING,
}

/**
 * Mastra storage in a local WARM store, for the memory domain only. Combine it with another
 * store through `MastraCompositeStore` when workflows, scores or traces must be kept too.
 */
export class WarmStorage extends MastraCompositeStore {
  constructor({ id, path, warmConfig }: WarmStorageOptions) {
    super({ id, name: 'WarmStorage' })
    const store = new WarmStore({ embedder, dimensions: 1024, ...(path ? { path } : {}), ...(warmConfig ? { warmConfig } : {}) })
    this.stores = { memory: new WarmMemoryStorage(store) }
  }
}
