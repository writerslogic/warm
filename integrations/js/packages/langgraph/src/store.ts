// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
import { createHash } from 'node:crypto'
import {
  BaseStore,
  validateNamespace,
  type Item,
  type ListNamespacesOperation,
  type MatchCondition,
  type Operation,
  type OperationResults,
  type PutOperation,
  type SearchItem,
  type SearchOperation,
} from '@langchain/langgraph-checkpoint'
import type { BatchOpJs, DocumentInput, ListedDocument, SearchOptions } from 'warm-memory'
import { WarmError, type WarmStore } from 'warm-memory/core'
import { Changes, Rows, type Blob } from '../../../shared/rows'

/** Namespace labels that are part of an item's key, so that a scan can start at them. */
const KEY_DEPTH = 8
/** The most passages one native search returns. */
const MAX_PASSAGES = 1000

export interface WarmLangGraphStoreInput {
  /** The store to keep items in. Its embedder encodes what is searched, its `collection` separates one item store from another. */
  store: WarmStore
  /** Paths in a value whose text is searched, unless `put` names others. Default `['$']`, the whole value. */
  fields?: string[]
}

interface ItemRow {
  namespace: string[]
  key: string
  created: number
  updated: number
  blob: Blob
}

function hash(value: unknown, length: number): string {
  return createHash('sha256').update(JSON.stringify(value)).digest('hex').slice(0, length)
}

function startsWith(namespace: string[], prefix: string[]): boolean {
  return prefix.length <= namespace.length && prefix.every((label, i) => namespace[i] === label)
}

function matchesNamespace(namespace: string[], { matchType, path }: MatchCondition): boolean {
  const start = matchType === 'prefix' ? 0 : namespace.length - path.length
  return start >= 0 && path.length <= namespace.length && path.every((label, i) => label === '*' || namespace[start + i] === label)
}

/** The text at a path such as `$` (the whole value), `title`, `author.name`, `tags[0]` or `notes[*].text`. */
function textsAt(value: unknown, path: string): string[] {
  if (path.includes('{')) throw new Error(`Several fields in one path are not supported: list them as separate paths instead of ${path}`)
  let found = [value]
  for (const step of path === '$' ? [] : path.split(/\.|(?=\[)/)) {
    const index = /^\[(\*|-?\d+)\]$/.exec(step)?.[1]
    found = found.flatMap((at) => {
      if (at === null || typeof at !== 'object') return []
      if (index === '*' || step === '*') return Object.values(at)
      if (index === undefined) return Object.hasOwn(at, step) ? [(at as Record<string, unknown>)[step]] : []
      return Array.isArray(at) ? at.slice(Number(index)).slice(0, 1) : []
    })
  }
  return found.flatMap((at) => (at === null || at === undefined ? [] : typeof at === 'string' ? [at] : [JSON.stringify(at)]))
}

/** LangGraph's filter rules: operators where a key starts with `$`, else equality. Unlike in its in-memory store, objects and arrays match by content. */
function matchesValue(value: unknown, wanted: unknown): boolean {
  if (Array.isArray(wanted)) return Array.isArray(value) && value.length === wanted.length && wanted.every((w, i) => matchesValue(value[i], w))
  if (wanted === null || typeof wanted !== 'object') return value === wanted
  const entries = Object.entries(wanted)
  if (entries.some(([key]) => key.startsWith('$'))) return entries.every(([key, operand]) => compare(value, key, operand))
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return false
  return entries.every(([key, w]) => matchesValue((value as Record<string, unknown>)[key], w))
}

function compare(value: unknown, operator: string, operand: unknown): boolean {
  switch (operator) {
    case '$eq':
      return matchesValue(value, operand)
    case '$ne':
      return !matchesValue(value, operand)
    case '$gt':
      return Number(value) > Number(operand)
    case '$gte':
      return Number(value) >= Number(operand)
    case '$lt':
      return Number(value) < Number(operand)
    case '$lte':
      return Number(value) <= Number(operand)
    case '$in':
      return Array.isArray(operand) && operand.some((wanted) => matchesValue(value, wanted))
    case '$nin':
      return !Array.isArray(operand) || !operand.some((wanted) => matchesValue(value, wanted))
    default:
      throw new Error(`Unsupported filter operator: ${operator}`)
  }
}

/**
 * LangGraph.js long-term memory in a local WARM store: JSON values under a namespace and a key,
 * listed by namespace or searched by their text. A search ranks by words and embeddings together.
 */
export class WarmLangGraphStore extends BaseStore {
  private readonly store: WarmStore
  private readonly fields: string[]
  private readonly rows: Rows
  /** Marks this store's documents among those of other collections. */
  private readonly scope: string

  constructor({ store, fields = ['$'] }: WarmLangGraphStoreInput) {
    super()
    this.store = store
    this.fields = fields
    this.rows = new Rows(store.memory, [1, ...new Array<number>(store.embedder.space.dimensions - 1).fill(0)], 'item', 'ip')
    this.scope = hash(store.collection, 16)
  }

  /** Reads see the store as it was before the batch. Of several writes to one item, the last counts. */
  async batch<Op extends Operation[]>(operations: Op): Promise<OperationResults<Op>> {
    const writes = new Map<string, PutOperation>()
    for (const op of operations) {
      if ('namespace' in op) validateNamespace(op.namespace, { allowReservedRoot: true, allowEmpty: !('value' in op) })
      if ('value' in op) writes.set(this.itemKey(op.namespace, op.key), op)
    }
    const indexed = new Map<string, Partial<DocumentInput>>()
    for (const [key, op] of writes) {
      const document = op.value === null ? undefined : await this.index(key, op)
      if (document) indexed.set(key, document)
    }
    return this.rows.exclusive(async () => {
      const results: unknown[] = []
      for (const op of operations) {
        if ('value' in op) results.push(null)
        else if ('key' in op) results.push(await this.load(this.itemKey(op.namespace, op.key)))
        else if ('namespacePrefix' in op) results.push(await this.find(op))
        else results.push(await this.namespaces(op))
      }
      if (writes.size) await this.write(writes, indexed)
      return results as OperationResults<Op>
    })
  }

  private prefix(namespace: string[]): string {
    return `it/${this.scope}/${namespace.slice(0, KEY_DEPTH).map((label) => `${hash(label, 16)}/`).join('')}`
  }

  /** The '.' sorts an item before those of deeper namespaces. */
  private itemKey(namespace: string[], key: string): string {
    return `${this.prefix(namespace)}.${hash([namespace, key], 32)}`
  }

  private namespaceKey(namespace: string[]): string {
    return `in/${this.scope}/${hash(namespace, 32)}`
  }

  private owner(key: string): string {
    return `${this.scope}/${key.slice(key.lastIndexOf('.') + 1)}`
  }

  private async load(key: string): Promise<Item | null> {
    const row = await this.rows.get<ItemRow>(key)
    return row ? this.item(key, row) : null
  }

  private async item(key: string, row: ItemRow): Promise<Item> {
    return {
      value: await this.rows.read(this.owner(key), row.blob),
      key: row.key,
      namespace: row.namespace,
      createdAt: new Date(row.created),
      updatedAt: new Date(row.updated),
    }
  }

  /** The searchable passages of a value, or nothing when it has no text to search. */
  private async index(id: string, { value, index }: PutOperation): Promise<Partial<DocumentInput> | undefined> {
    if (index === false) return undefined
    const text = (index ?? this.fields).flatMap((path) => textsAt(value, path)).join('\n')
    if (!text.trim()) return undefined
    const chunks = await this.store.memory.chunkDocument({ id, text })
    const vectors = await this.store.embedder.encodeDocuments(chunks.map((chunk) => chunk.text))
    if (vectors.length !== chunks.length) throw new WarmError('embedder returned the wrong number of vectors', 'backend')
    return { text, embeddings: vectors.map((vector) => Array.from(vector)) }
  }

  private async write(writes: Map<string, PutOperation>, indexed: Map<string, Partial<DocumentInput>>): Promise<void> {
    const changes = new Changes()
    const emptied = new Map<string, string[]>()
    for (const [key, { namespace, key: name, value }] of writes) {
      const marker = this.namespaceKey(namespace)
      if (value === null) {
        changes.groups.push([{ op: 'delete', id: key }])
        changes.owners.set(this.owner(key), undefined)
        emptied.set(marker, namespace)
        continue
      }
      const updated = Date.now()
      const created = (await this.rows.get<ItemRow>(key))?.created ?? updated
      const row: ItemRow = { namespace, key: name, created, updated, blob: this.rows.blob(changes, this.owner(key), value) }
      const document = indexed.get(key)
      // The levels of the namespace are fields of their own, which the engine filters on.
      const levels = Object.fromEntries(namespace.map((label, i) => [`ns${i}`, label]))
      const op: BatchOpJs = this.rows.row(key, { ...row, ...(document ? { ...levels, searched: this.scope } : {}) })
      if (document) Object.assign(op.document as DocumentInput, document)
      changes.groups.push([op, this.rows.row(marker, { namespace })])
    }
    await this.rows.commit(changes)
    for (const [marker, namespace] of emptied) {
      let empty = true
      for await (const { metadata } of this.rows.scan(`${this.prefix(namespace)}.`)) {
        if ((metadata as ItemRow).namespace.length !== namespace.length || !startsWith((metadata as ItemRow).namespace, namespace)) continue
        empty = false
        break
      }
      if (empty) await this.store.memory.deleteDocument(marker)
    }
  }

  private async find(op: SearchOperation): Promise<SearchItem[]> {
    const { query, offset = 0, limit = 10 } = op
    if (!Number.isInteger(offset) || offset < 0 || !Number.isInteger(limit) || limit < 0) throw new Error('offset and limit must be non-negative integers')
    if (limit === 0) return []
    if (query?.trim()) return this.rank(op, query, offset, offset + limit)
    const items: SearchItem[] = []
    let skip = offset
    for await (const { item } of this.matching(op)) {
      if (skip-- > 0) continue
      items.push({ ...item, score: undefined })
      if (items.length === limit) break
    }
    return items
  }

  private async *matching({ namespacePrefix, filter }: SearchOperation): AsyncGenerator<{ document: ListedDocument; item: Item }> {
    for await (const document of this.rows.scan(this.prefix(namespacePrefix))) {
      const row = document.metadata as ItemRow
      if (!startsWith(row.namespace, namespacePrefix)) continue
      const item = await this.item(document.id, row)
      if (!filter || matchesValue(item.value, filter)) yield { document, item }
    }
  }

  private async rank(op: SearchOperation, query: string, offset: number, end: number): Promise<SearchItem[]> {
    if (end > MAX_PASSAGES) throw new WarmError(`offset + limit exceeds ${MAX_PASSAGES}`, 'limit_exceeded')
    const embedding = Array.from(await this.store.embedder.encodeQuery(query))
    const filter: Record<string, string> = { searched: this.scope }
    for (const [i, label] of op.namespacePrefix.entries()) filter[`ns${i}`] = label
    const run = async (options: SearchOptions) => {
      const found = new Map<string, SearchItem>()
      const skipped = new Set<string>()
      const hits = await this.store.memory.searchDocuments(query, { embedding, filter, candidateLimit: MAX_PASSAGES, minSemanticScore: -1, ...options })
      // Best passage first, so an item takes the score of its best one.
      for (const { documentId: id, score, metadata } of hits) {
        if (found.has(id) || skipped.has(id)) continue
        const item = await this.item(id, metadata as ItemRow)
        if (op.filter && !matchesValue(item.value, op.filter)) skipped.add(id)
        else found.set(id, { ...item, score })
        if (found.size === end) break
      }
      return { items: [...found.values()].slice(offset), complete: found.size === end || hits.length < (options.k as number) }
    }
    for (let k = Math.min(MAX_PASSAGES, Math.max(20, end * 2)); ; k = Math.min(MAX_PASSAGES, k * 4)) {
      const { items, complete } = await run({ k })
      if (complete) return items
      if (k === MAX_PASSAGES) break
    }
    // The matches rank below more passages than one search returns, so search only among them.
    const documentIds: string[] = []
    let passages = 0
    for await (const { document } of this.matching(op)) {
      if ((document.metadata as { searched?: string }).searched === undefined) continue
      documentIds.push(document.id)
      passages += document.chunkCount
      if (passages > MAX_PASSAGES) throw new WarmError('the filter matches too many items to rank them all; narrow the namespace or the filter', 'filter_limit')
    }
    return documentIds.length ? (await run({ k: MAX_PASSAGES, documentIds })).items : []
  }

  private async namespaces({ matchConditions, maxDepth, limit, offset = 0 }: ListNamespacesOperation): Promise<string[][]> {
    const found = new Map<string, string[]>()
    for await (const { metadata } of this.rows.scan(`in/${this.scope}/`)) {
      const { namespace } = metadata as { namespace: string[] }
      if (!(matchConditions ?? []).every((condition) => matchesNamespace(namespace, condition))) continue
      const cut = maxDepth === undefined ? namespace : namespace.slice(0, maxDepth)
      found.set(JSON.stringify(cut), cut)
    }
    const sorted = [...found].sort(([a], [b]) => (a < b ? -1 : 1)).map(([, namespace]) => namespace)
    return sorted.slice(offset, limit === undefined ? undefined : offset + limit)
  }
}
