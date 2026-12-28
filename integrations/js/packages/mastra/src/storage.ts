// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
import { createHash, randomUUID } from 'node:crypto'
import {
  InMemoryDB,
  InMemoryMemory,
  MastraCompositeStore,
  MemoryStorage,
  RunFenceConflictError,
  calculatePagination,
  jsonValueEquals,
  matchesRunFence,
  normalizePerPage,
  resolveRunFence,
  runOutsideRunFenceScope,
  storageMessageMatchesMetadataFilter,
  validateStorageMetadataFilter,
  type CreateObservationalMemoryInput,
  type CreateReflectionGenerationInput,
  type ObservationalMemoryHistoryOptions,
  type ObservationalMemoryRecord,
  type RunFence,
  type StorageCloneThreadInput,
  type StorageCopyThreadOutput,
  type StorageListMessagesByResourceIdInput,
  type StorageListMessagesInput,
  type StorageListMessagesOutput,
  type StorageListThreadsInput,
  type StorageListThreadsOutput,
  type StorageResourceType,
  type SwapBufferedReflectionToActiveInput,
  type SwapBufferedToActiveInput,
  type SwapBufferedToActiveResult,
  type UpdateActiveObservationsInput,
  type UpdateActiveObservationsResult,
  type UpdateBufferedObservationsInput,
  type UpdateBufferedObservationsResult,
  type UpdateBufferedReflectionInput,
  type UpdateObservationalMemoryConfigInput,
} from '@mastra/core/storage'
import type { MastraDBMessage, StorageThreadType } from '@mastra/core/memory'
import type { BatchOpJs, ListedDocument } from 'warm-memory'
import { WarmStore, type Embedder, type WarmStoreOptions } from 'warm-memory/core'
import { Changes, Rows, type Blob } from '../../../shared/rows'

const PAGE = 100
/** The largest time a Date holds. */
const MAX_TIME = 8_640_000_000_000_000n
const MAX_COUNT = 0xffff_ffff
const EMBEDDING = [1, 0]

type Json = Record<string, unknown>
type Updates = Parameters<MemoryStorage['updateMessages']>[0]['messages']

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

interface ObservationRow {
  id: string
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

/** The key that Mastra's in-memory implementation files a record under. */
function observationScope(threadId: string | null, resourceId: string): string {
  return threadId ? `thread:${threadId}` : `resource:${resourceId}`
}

function reviveObservations(record: ObservationalMemoryRecord): ObservationalMemoryRecord {
  const dates = <T extends object>(value: T, ...names: (keyof T)[]) => {
    for (const name of names) if (value[name]) value[name] = new Date(value[name] as string) as T[keyof T]
  }
  dates(record, 'createdAt', 'updatedAt', 'lastObservedAt', 'lastBufferedAtTime')
  for (const chunk of record.bufferedObservationChunks ?? []) dates(chunk, 'createdAt', 'lastObservedAt')
  return record
}

/** Mastra's memory domain: threads, messages and resources with their working memory. */
export class WarmMemoryStorage extends MemoryStorage {
  override readonly supportsPartialThreadUpdate: boolean = true
  override readonly supportsObservationalMemory: boolean = true
  override readonly supportsObservationalMemoryHistorySearch: boolean = true
  // One process holds a store at a time, so the lock below makes each merge atomic.
  override readonly supportsAtomicWorkingMemoryMerge: boolean = true
  private readonly store: WarmStore
  private readonly rows: Rows
  private session = Date.now()
  private count = 0

  constructor(store: WarmStore) {
    super()
    this.store = store
    this.rows = new Rows(store.memory, EMBEDDING, 'mastra', 'pt')
  }

  async getThreadById({ threadId, resourceId }: { threadId: string; resourceId?: string }): Promise<StorageThreadType | null> {
    return this.rows.exclusive(async () => {
      const found = await this.loadThread(threadId)
      return found && (resourceId === undefined || found.resourceId === resourceId) ? found : null
    })
  }

  async saveThread({ thread, fence }: { thread: StorageThreadType; fence?: RunFence }): Promise<StorageThreadType> {
    return this.fenced('saveThread', fence, async () => {
      const changes = new Changes()
      await this.putThread(changes, thread)
      await this.rows.commit(changes)
      return thread
    })
  }

  async updateThread({ id, title, metadata, fence }: { id: string; title?: string; metadata?: Json; fence?: RunFence }): Promise<StorageThreadType> {
    return this.fenced('updateThread', fence, async () => {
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
      await this.rows.commit(changes)
      return updated
    })
  }

  async deleteThread({ threadId }: { threadId: string }): Promise<void> {
    await this.rows.exclusive(async () => {
      // The thread goes last, so an interrupted delete can be repeated.
      const prefix = this.messages(threadId)
      for (;;) {
        const rows: ListedDocument[] = []
        for await (const row of this.rows.scan(prefix)) if (rows.push(row) === PAGE) break
        if (!rows.length) break
        const changes = new Changes()
        for (const row of rows) this.dropMessage(changes, row.id, row.metadata as MessageRow)
        await this.rows.commit(changes)
      }
      const key = this.threadKey(threadId)
      const row = await this.rows.get<ThreadRow>(key)
      if (!row) return
      await this.clearObservations(threadId, row.resource)
      const changes = new Changes()
      changes.groups.push([{ op: 'delete', id: key }, { op: 'delete', id: this.resourceThreads(row.resource) + hash(threadId) }])
      changes.owners.set(key, undefined)
      await this.rows.commit(changes)
    })
  }

  async listThreads({ page = 0, perPage: wanted, orderBy, filter }: StorageListThreadsInput): Promise<StorageListThreadsOutput> {
    const { field, direction } = this.parseOrderBy(orderBy)
    this.validatePaginationInput(page, wanted ?? 100)
    this.validateMetadataKeys(filter?.metadata)
    const limit = normalizePerPage(wanted, 100)
    const { offset, perPage } = calculatePagination(page, wanted, limit)
    const metadata = Object.entries(filter?.metadata ?? {})
    return this.rows.exclusive(async () => {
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
    return this.rows.exclusive(async () => {
      const source = await this.loadThread(sourceThreadId)
      if (!source) throw new Error(`Source thread with id ${sourceThreadId} not found`)
      if (await this.rows.get(this.threadKey(newThreadId))) throw new Error(`Thread with id ${newThreadId} already exists`)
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
        await this.rows.commit(changes)
      }
      const changes = new Changes()
      await this.putThread(changes, copy)
      await this.rows.commit(changes)
      return { thread: copy, messageIdMap }
    })
  }

  async saveMessages({ messages, fence }: { messages: MastraDBMessage[]; fence?: RunFence }): Promise<{ messages: MastraDBMessage[] }> {
    for (const { threadId, resourceId, createdAt } of messages) {
      if (!threadId) throw new Error('Expected to find a threadId for message, but none was given')
      if (!resourceId) throw new Error('Expected to find a resourceId for message, but none was given')
      time(createdAt, 'createdAt')
    }
    if (!messages.length) return { messages }
    return this.fenced('saveMessages', fence, async () => {
      const changes = new Changes()
      for (const message of new Map(messages.map((m) => [m.id, m])).values()) await this.putMessage(changes, message)
      await this.touch(changes, new Set(messages.map((m) => m.threadId as string)))
      await this.rows.commit(changes)
      return { messages }
    })
  }

  async updateMessages({ messages, fence }: { messages: Updates; fence?: RunFence }): Promise<MastraDBMessage[]> {
    return this.fenced('updateMessages', fence, async () => {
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
      await this.rows.commit(changes)
      return [...updated.values()]
    })
  }

  override async deleteMessages(messageIds: string[], options?: { fence?: RunFence }): Promise<void> {
    if (!messageIds?.length) return
    await this.fenced('deleteMessages', options?.fence, async () => {
      const changes = new Changes()
      const threads = new Set<string>()
      for (const id of new Set(messageIds)) {
        const found = await this.locate(id)
        if (!found) continue
        threads.add(found.row.thread)
        this.dropMessage(changes, found.key, found.row)
      }
      await this.touch(changes, threads)
      await this.rows.commit(changes)
    })
  }

  async listMessagesById({ messageIds }: { messageIds: string[] }): Promise<{ messages: MastraDBMessage[] }> {
    return this.rows.exclusive(async () => {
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
    return this.rows.exclusive(() => this.loadResource(resourceId))
  }

  override async saveResource({ resource }: { resource: StorageResourceType }): Promise<StorageResourceType> {
    return this.rows.exclusive(() => this.putResource(resource))
  }

  override async updateResource({ resourceId, workingMemory, metadata, fence }: { resourceId: string; workingMemory?: string; metadata?: Json; fence?: RunFence }): Promise<StorageResourceType> {
    return this.fenced('updateResource', fence, () => this.changeResource(resourceId, () => workingMemory, metadata))
  }

  override async mergeResourceWorkingMemory({ resourceId, merge }: { resourceId: string; merge: (existing: string | undefined) => string }): Promise<StorageResourceType> {
    return this.fenced('mergeResourceWorkingMemory', undefined, () => this.changeResource(resourceId, merge))
  }

  override supportsRunFencing(): boolean {
    return true
  }

  override async raiseRunFence(fence: RunFence): Promise<boolean> {
    const key = this.fenceKey(fence.runId)
    return this.rows.exclusive(async () => {
      const current = await this.rows.get<RunFence>(key)
      if (current && current.generation >= fence.generation) return matchesRunFence(current, fence)
      const { runId, generation, ownerId } = fence
      const changes = new Changes()
      changes.groups.push([this.rows.row(key, { runId, generation, ownerId })])
      await this.rows.commit(changes)
      return true
    })
  }

  /** Fences are kept, so there is nothing to mark: this only reports whether `fence` is current. */
  override async retireRunFence(fence: RunFence): Promise<boolean> {
    return this.rows.exclusive(async () => matchesRunFence(await this.rows.get<RunFence>(this.fenceKey(fence.runId)), fence))
  }

  override async getObservationalMemory(threadId: string | null, resourceId: string): Promise<ObservationalMemoryRecord | null> {
    return this.observe({ threadId, resourceId }, (memory) => memory.getObservationalMemory(threadId, resourceId))
  }

  override async getObservationalMemoryHistory(
    threadId: string | null,
    resourceId: string,
    limit?: number,
    options?: ObservationalMemoryHistoryOptions,
  ): Promise<ObservationalMemoryRecord[]> {
    return this.observe({ threadId, resourceId, all: true }, (memory) => memory.getObservationalMemoryHistory(threadId, resourceId, limit, options))
  }

  override async initializeObservationalMemory(input: CreateObservationalMemoryInput): Promise<ObservationalMemoryRecord> {
    return this.observe(input, (memory) => memory.initializeObservationalMemory(input))
  }

  override async insertObservationalMemoryRecord(record: ObservationalMemoryRecord): Promise<void> {
    await this.observe({ id: record.id }, (memory) => memory.insertObservationalMemoryRecord(record))
  }

  override async updateActiveObservations(input: UpdateActiveObservationsInput): Promise<void> {
    await this.observe({ id: input.id, fenced: 'updateActiveObservations' }, (memory) => memory.updateActiveObservations(input))
  }

  override async commitActiveObservations(input: UpdateActiveObservationsInput): Promise<UpdateActiveObservationsResult> {
    return this.observe({ id: input.id, fenced: 'commitActiveObservations' }, (memory) => memory.commitActiveObservations(input))
  }

  override async updateBufferedObservations(input: UpdateBufferedObservationsInput): Promise<void> {
    await this.appendBufferedObservations(input)
  }

  override async appendBufferedObservations(input: UpdateBufferedObservationsInput): Promise<UpdateBufferedObservationsResult> {
    return this.observe({ id: input.id, fenced: 'appendBufferedObservations' }, (memory) => memory.appendBufferedObservations(input))
  }

  override async swapBufferedToActive(input: SwapBufferedToActiveInput): Promise<SwapBufferedToActiveResult> {
    return this.observe({ id: input.id, fenced: 'swapBufferedToActive' }, (memory) => memory.swapBufferedToActive(input))
  }

  override async createReflectionGeneration(input: CreateReflectionGenerationInput): Promise<ObservationalMemoryRecord> {
    return this.observe({ id: input.currentRecord.id, fenced: 'createReflectionGeneration' }, (memory) => memory.createReflectionGeneration(input))
  }

  override async updateBufferedReflection(input: UpdateBufferedReflectionInput): Promise<void> {
    await this.observe({ id: input.id, fenced: 'updateBufferedReflection' }, (memory) => memory.updateBufferedReflection(input))
  }

  override async swapBufferedReflectionToActive(input: SwapBufferedReflectionToActiveInput): Promise<ObservationalMemoryRecord> {
    return this.observe({ id: input.currentRecord.id, fenced: 'swapBufferedReflectionToActive' }, (memory) => memory.swapBufferedReflectionToActive(input))
  }

  override async setReflectingFlag(id: string, isReflecting: boolean): Promise<void> {
    await this.observe({ id }, (memory) => memory.setReflectingFlag(id, isReflecting))
  }

  override async setObservingFlag(id: string, isObserving: boolean): Promise<void> {
    await this.observe({ id }, (memory) => memory.setObservingFlag(id, isObserving))
  }

  override async setBufferingObservationFlag(id: string, isBuffering: boolean, lastBufferedAtTokens?: number): Promise<void> {
    await this.observe({ id }, (memory) => memory.setBufferingObservationFlag(id, isBuffering, lastBufferedAtTokens))
  }

  override async setBufferingReflectionFlag(id: string, isBuffering: boolean): Promise<void> {
    await this.observe({ id }, (memory) => memory.setBufferingReflectionFlag(id, isBuffering))
  }

  override async setPendingMessageTokens(id: string, tokenCount: number): Promise<void> {
    await this.observe({ id }, (memory) => memory.setPendingMessageTokens(id, tokenCount))
  }

  override async updateObservationalMemoryConfig(input: UpdateObservationalMemoryConfigInput): Promise<void> {
    await this.observe({ id: input.id }, (memory) => memory.updateObservationalMemoryConfig(input))
  }

  override async clearObservationalMemory(threadId: string | null, resourceId: string): Promise<void> {
    await this.rows.exclusive(() => this.clearObservations(threadId, resourceId))
  }

  async dangerouslyClearAll(): Promise<void> {
    await this.rows.exclusive(() => this.rows.remove(''))
  }

  /**
   * Finishes the operations in progress and releases the store, which can then be opened again.
   * A composite store calls this when it closes.
   */
  async close(): Promise<void> {
    await this.rows.exclusive(() => this.store.close())
    this.store.memory.close()
  }

  /** Runs a write alone, once its fence is known to be the current one of its run. */
  private fenced<T>(operation: string, explicit: RunFence | undefined, op: () => Promise<T>): Promise<T> {
    const fence = resolveRunFence(this, explicit)
    return this.rows.exclusive(async () => {
      if (fence && !matchesRunFence(await this.rows.get<RunFence>(this.fenceKey(fence.runId)), fence)) {
        throw new RunFenceConflictError(fence, operation)
      }
      return op()
    })
  }

  private fenceKey(runId: string): string {
    return `rf/${hash(runId)}`
  }

  private observations(threadId: string | null, resourceId: string): string {
    return `om/${hash(observationScope(threadId, resourceId))}/`
  }

  private observationPointer(id: string): string {
    return `oi/${hash(id)}`
  }

  /**
   * Runs an operation of Mastra's in-memory implementation, which defines the lifecycle of
   * observational memory, on the stored records it concerns: the one with the given id, and the
   * newest generation (or, with `all`, every generation) of its thread or resource. Stores the
   * records that it changed.
   */
  private observe<T>(
    { id, threadId, resourceId, all, fenced }: { id?: string; threadId?: string | null; resourceId?: string; all?: boolean; fenced?: string },
    op: (memory: InMemoryMemory) => Promise<T>,
  ): Promise<T> {
    const work = async () => {
      const rows = new Map<string, ObservationRow>()
      let prefix = resourceId === undefined ? undefined : this.observations(threadId ?? null, resourceId)
      if (id !== undefined) {
        const key = (await this.rows.get<{ key: string }>(this.observationPointer(id)))?.key
        const row = key && (await this.rows.get<ObservationRow>(key))
        if (key && row) {
          rows.set(key, row)
          prefix = key.slice(0, key.indexOf('/', 3) + 1)
        }
      }
      let newest: string | undefined
      if (prefix) {
        for await (const { id: key, metadata } of this.rows.scan(prefix)) {
          const generation = key.slice(prefix.length, key.lastIndexOf('/'))
          newest ??= generation
          if (!all && generation !== newest) break
          rows.set(key, metadata as ObservationRow)
        }
      }

      const db = new InMemoryDB()
      const before = new Map<ObservationalMemoryRecord, { key: string; json: string }>()
      for (const [key, row] of rows) {
        const record = reviveObservations(await this.rows.read(this.observationPointer(row.id), row.blob))
        const scope = observationScope(record.threadId, record.resourceId)
        db.observationalMemory.set(scope, [...(db.observationalMemory.get(scope) ?? []), record])
        before.set(record, { key, json: JSON.stringify(record) })
      }
      const result = await runOutsideRunFenceScope(() => op(new InMemoryMemory({ db })))
      const changes = new Changes()
      for (const record of [...db.observationalMemory.values()].flat()) {
        const old = before.get(record)
        if (old?.json === JSON.stringify(record)) continue
        const pointer = this.observationPointer(record.id)
        const generation = (MAX_COUNT - record.generationCount).toString(16).padStart(8, '0')
        const key = `${this.observations(record.threadId, record.resourceId)}${generation}/${hash(record.id)}`
        const row: ObservationRow = { id: record.id, blob: this.rows.blob(changes, pointer, record) }
        changes.groups.push([this.rows.row(key, row), this.rows.row(pointer, { key })])
      }
      await this.rows.commit(changes)
      return result
    }
    return fenced ? this.fenced(fenced, undefined, work) : this.rows.exclusive(work)
  }

  private async clearObservations(threadId: string | null, resourceId: string): Promise<void> {
    const changes = new Changes()
    for await (const { id: key, metadata } of this.rows.scan(this.observations(threadId, resourceId))) {
      const pointer = this.observationPointer((metadata as ObservationRow).id)
      changes.groups.push([key, pointer].map((id) => ({ op: 'delete', id })))
      changes.owners.set(pointer, undefined)
    }
    await this.rows.commit(changes)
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

  private async *threadRows(resource?: string): AsyncGenerator<ThreadRow> {
    if (resource) {
      const prefix = this.resourceThreads(resource)
      for await (const { metadata } of this.rows.scan(prefix)) {
        const row = await this.rows.get<ThreadRow>(metadata.key as string)
        if (row) yield row
      }
    } else {
      for await (const { metadata } of this.rows.scan('th/')) yield metadata as ThreadRow
    }
  }

  private async readThread(row: ThreadRow): Promise<StorageThreadType> {
    return thread(row, await this.rows.read(this.threadKey(row.id), row.blob))
  }

  private async loadThread(id: string): Promise<StorageThreadType | null> {
    const row = await this.rows.get<ThreadRow>(this.threadKey(id))
    return row ? this.readThread(row) : null
  }

  private async putThread(changes: Changes, { id, resourceId, title, metadata, createdAt, updatedAt }: StorageThreadType): Promise<void> {
    const key = this.threadKey(id)
    const old = await this.rows.get<ThreadRow>(key)
    const row: ThreadRow = {
      id,
      resource: resourceId,
      created: time(createdAt, 'createdAt'),
      updated: time(updatedAt, 'updatedAt'),
      blob: this.rows.blob(changes, key, { title, metadata }),
    }
    const group = [this.rows.row(key, row)]
    if (old?.resource !== resourceId) {
      if (old) group.push({ op: 'delete', id: this.resourceThreads(old.resource) + hash(id) })
      group.push(this.rows.row(this.resourceThreads(resourceId) + hash(id), { key }))
    }
    changes.groups.push(group)
  }

  /** Marks threads as updated now, or just after their last update if the clock has not moved. */
  private async touch(changes: Changes, threads: Set<string>): Promise<void> {
    for (const id of threads) {
      const key = this.threadKey(id)
      const row = await this.rows.get<ThreadRow>(key)
      if (row) changes.groups.push([this.rows.row(key, { ...row, updated: Math.max(Date.now(), row.updated + 1) })])
    }
  }

  private async locate(id: string): Promise<{ key: string; row: MessageRow } | undefined> {
    const key = (await this.rows.get<{ key: string }>(this.pointer(id)))?.key
    const row = key && (await this.rows.get<MessageRow>(key))
    return key && row ? { key, row } : undefined
  }

  private async loadMessage(id: string): Promise<MastraDBMessage | undefined> {
    const found = await this.locate(id)
    return found && this.readRow(found.row)
  }

  private async readRow(row: MessageRow): Promise<MastraDBMessage> {
    const rest = await this.rows.read<Json>(this.pointer(row.id), row.blob)
    return { ...rest, id: row.id, threadId: row.thread, resourceId: row.resource, createdAt: new Date(row.created) } as MastraDBMessage
  }

  private async readMessage({ key, id, row }: Found): Promise<MastraDBMessage> {
    const saved = row ?? (await this.rows.get<MessageRow>(key))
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
      blob: this.rows.blob(changes, this.pointer(id), rest),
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
    group.push(this.rows.row(key, row), this.rows.row(index, { key }), this.rows.row(this.pointer(id), { key }))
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
    for await (const { id, metadata } of this.rows.scan(prefix, start)) {
      const indexed = metadata.key as string | undefined
      const row = indexed === undefined ? (metadata as MessageRow) : await this.rows.get<MessageRow>(indexed)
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

    return this.rows.exclusive(async () => {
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
    const row = await this.rows.get<{ created: number; updated: number; blob: Blob }>(key)
    if (!row) return null
    const rest = await this.rows.read<Pick<StorageResourceType, 'workingMemory' | 'metadata'>>(key, row.blob)
    return { id, ...rest, createdAt: new Date(row.created), updatedAt: new Date(row.updated) }
  }

  private async putResource(resource: StorageResourceType): Promise<StorageResourceType> {
    const { id, workingMemory, metadata, createdAt, updatedAt } = resource
    const key = this.resourceKey(id)
    const changes = new Changes()
    const blob = this.rows.blob(changes, key, { workingMemory, metadata })
    changes.groups.push([this.rows.row(key, { created: time(createdAt, 'createdAt'), updated: time(updatedAt, 'updatedAt'), blob })])
    await this.rows.commit(changes)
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
