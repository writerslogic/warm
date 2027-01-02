// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

export type JsonValue = null | boolean | number | string | JsonObject | readonly JsonValue[]
export interface JsonObject { readonly [key: string]: JsonValue }
export interface RequestOptions { signal?: AbortSignal }
export interface DeleteDocumentOptions extends RequestOptions {
  purge?: boolean
  synchronous?: boolean
}
export interface WarmClientOptions {
  url?: string
  apiKey?: string
  tenantId?: string
  timeoutMs?: number
  fetch?: typeof globalThis.fetch
}

export interface DocumentInput {
  id: string
  text?: string | null
  vector?: readonly number[] | null
  metadata?: JsonObject | null
  importIdentity?: string | null
  importAdoptLegacy?: boolean
}
export interface QueryInput {
  query?: string | null
  queryVector?: readonly number[] | null
  today?: string | null
  topK?: number | null
  filter?: JsonObject | null
  documentIds?: readonly string[] | null
  index?: 'auto' | 'exact' | 'graph' | null
  ef?: number | null
}
export interface Added { added: number }
export interface Deleted { deleted: boolean }
export interface DocumentMatch { id: string; text: string; metadata: JsonValue; score: number }
export interface QueryResponse { matches: DocumentMatch[] }

export interface JournalPosition { generation: string; offset: number }
export type HistoryTarget = { position: JournalPosition } | { timeMs: number }
export interface HistoricalSearchOptions {
  k?: number
  candidateLimit?: number
  filter?: JsonObject
  sourceUri?: string
  documentIds?: readonly string[]
  embedding?: readonly number[]
  lexicalWeight?: number
  semanticWeight?: number
  minSemanticScore?: number
  fusion?: 'blend' | 'rrf'
  bm25K1?: number
  bm25B?: number
}
export type HistoryRequest =
  | { kind: 'bounds' }
  | { kind: 'document' | 'vector'; at: HistoryTarget; id: string }
  | { kind: 'search'; at: HistoryTarget; query: string; options?: HistoricalSearchOptions }
  | { kind: 'revisions'; from: JournalPosition; to: JournalPosition; limit?: number }
export interface HistoricalRevision {
  kind: 'document' | 'vector'
  id: string
  version: string | null
  written: JournalPosition | null
  ended: JournalPosition | null
  deleted: boolean
}
export interface HistoricalPassage {
  id: string
  documentId: string
  version: string
  sourceUri: string | null
  metadata: JsonValue
  text: string | null
  startByte: number
  endByte: number
  score: number
  lexicalScore: number
  semanticScore: number | null
}
export type HistoryResponse =
  | { kind: 'bounds'; bounds: { oldest: JournalPosition; latest: JournalPosition } }
  | { kind: 'document'; position: JournalPosition; document: (DocumentInfo & { text: string | null }) | null }
  | { kind: 'vector'; position: JournalPosition; vector: { dimensions: number; indices: number[] } | null }
  | { kind: 'search'; position: JournalPosition; results: HistoricalPassage[] }
  | { kind: 'revisions'; revisions: HistoricalRevision[] }

export interface DocumentInfo {
  id: string
  version: string
  metadata: JsonValue
  chunkCount: number
  sourceUri?: string | null
}
export interface DocumentChunkRecord {
  revision: string
  document: DocumentInfo
  index: number
  id: string
  startByte: number
  endByte: number
  text?: string | null
}
export interface VectorIndexStatus {
  rows: number
  graph: boolean
  current: boolean
  staleMutations: number
  rebuildRecommended: boolean
}
export interface Stats {
  tenant: string
  documents: number
  vectors: number
  documentIndexTrained: boolean
  vectorIndex: VectorIndexStatus
  usedBytes: number
  capacityBytes: number
  /** Present for a tenant encrypted under a master key: the key is inside the data directory. */
  keyBesideData?: boolean
}
export interface Maintained { documentIndexTrained: boolean; vectorIndex: VectorIndexStatus }

export type FactStatus = 'current' | 'superseded' | 'expired' | 'not-yet-valid'
export type HistoryMode = 'current' | 'all' | 'historical'
export interface MemoryCapabilities {
  contractVersion: number
  profile: string
  operations: string[]
  temporalQueries: boolean
  exactMetadataFilters: boolean
  subjectEntityFilters: boolean
  documentPagination: boolean
  committedErrorCode: string
}
export type TurnRole = 'user' | 'assistant' | 'system' | 'tool'
/** Where a fact sits in a conversation; one turn per session and position. */
export interface Turn { sessionId: string; position: number; role: TurnRole }
/** A stored turn with its nearest surviving neighbours. */
export interface TurnView extends Turn { previousId?: string; nextId?: string }
export interface TurnItem {
  role: TurnRole
  text: string
  eventTime?: number | null
  id?: string | null
  metadata?: JsonObject | null
  entities?: readonly string[] | null
  embedding?: readonly number[] | null
  sourceUri?: string | null
}
export interface TurnBatch {
  sessionId: string
  /** Position of the first turn, 0 by default. */
  startPosition?: number
  turns: readonly TurnItem[]
}
/** Score multipliers of 0 to 4; a role not named weighs 1. */
export type RoleWeights = Partial<Record<TurnRole, number>>
export interface RememberOptions extends RequestOptions {
  id?: string | null
  eventTime?: number | null
  validFrom?: number | null
  validTo?: number | null
  subject?: string | null
  supersedes?: readonly string[] | null
  entities?: readonly string[] | null
  /** Other names for `subject`, which `followLinks` takes for it. Needs `subject`. */
  aliases?: readonly string[] | null
  metadata?: JsonObject | null
  embedding?: readonly number[] | null
  sourceUri?: string | null
  turn?: Turn | null
}
export type RememberInput = Omit<RememberOptions, 'signal'> & { text: string }
export interface RecallOptions extends RequestOptions {
  k?: number | null
  asOf?: number | null
  knownAt?: number | null
  history?: HistoryMode | null
  subject?: string | null
  entities?: readonly string[] | null
  filter?: JsonObject | null
  embedding?: readonly number[] | null
  lexicalWeight?: number | null
  semanticWeight?: number | null
  minSemanticScore?: number | null
  fusion?: 'blend' | 'rrf' | null
  candidateLimit?: number | null
  explain?: boolean
  /** Only turns spoken by one of these roles. */
  roles?: readonly TurnRole[] | null
  roleWeights?: RoleWeights | null
  /** Fill up to this many estimated tokens of text; `k` then only caps the results. */
  tokenBudget?: number | null
  /** Longer facts are returned as their best matching passage. Needs `tokenBudget`. */
  passageTokens?: number | null
  /**
   * `true` (default) leaves out texts equal after whitespace, case and a final period are
   * normalized; `'similar'` also leaves out nearly the same words and can drop a fact that
   * differs in one. Needs `tokenBudget`.
   */
  dedupe?: boolean | 'similar' | null
  /** Add adjacent turns while budget remains. Needs `tokenBudget`. */
  neighbors?: boolean | null
  order?: 'relevance' | 'chronological' | null
  /**
   * Also rank the facts whose `subject` a top result lists in `entities` or names in its text,
   * up to two links away. On by default when `k` is 4 or more or `tokenBudget` is set.
   */
  followLinks?: boolean | null
}
export type ExplainOptions = RecallOptions
export type PackReason = 'rank' | 'density' | 'neighbor' | 'over-budget' | 'duplicate' | 'limit' | 'no-text' | 'not-candidate'
export interface PackingExplanation { reason: PackReason; tokens: number; duplicateOf?: string }
/** Offsets of a passage in the stored text, end exclusive. Slice with `startUtf16`/`endUtf16`. */
export interface Passage { startByte: number; endByte: number; startUtf16: number; endUtf16: number; startChar: number; endChar: number }
export interface PackedResult { tokens: number; passage?: Passage; neighborOf?: string }
export interface PackingSummary {
  tokenBudget: number
  tokensUsed: number
  estimator: string
  candidates: number
  /** Word coverage of the query by the best single result, 0 to 1. Not a confidence. */
  coverage?: number
  topSemanticScore?: number
  /** Present with `explain`. */
  cut?: (PackingExplanation & { id: string })[]
}
export interface RecallPack { results: Recalled[]; packing: PackingSummary }
export interface Remembered {
  id: string
  created: boolean
  supersedes: string[]
  supersededBy: string[]
  ingestTime: number
}
export interface ChainLink {
  id: string
  relation: 'predecessor' | 'successor'
  effectiveFrom: number
  ingestTime: number
}
export interface Explanation {
  retrieved: boolean
  rank?: number | null
  lexicalScore?: number | null
  semanticScore?: number | null
  retrievalScore?: number | null
  lexicalWeight: number
  semanticWeight: number
  fusion: string
  matchedTerms: string[]
  recencyFactor: number
  historicalFactor: number
  finalScore?: number | null
  status: FactStatus
  asOf: number
  knownAt?: number | null
  validFrom?: number | null
  validTo?: number | null
  withinValidity: boolean
  chain: ChainLink[]
  /** Experience-core results: where the region occurred. */
  provenance?: { episode: string; step: number; count: number }[]
  /** Present only when `roleWeights` was given. */
  roleFactor?: number
  /** Present only when `tokenBudget` was given. */
  packing?: PackingExplanation
}
export interface FactRecord {
  id: string
  text?: string | null
  status: FactStatus
  ingestTime?: number | null
  eventTime?: number | null
  validFrom?: number | null
  validTo?: number | null
  effectiveFrom: number
  subject?: string | null
  entities: string[]
  /** Other names this fact gives its subject. */
  aliases?: string[]
  supersedes: string[]
  supersededBy: string[]
  metadata: JsonValue
  turn?: TurnView
}
export interface Recalled extends Omit<FactRecord, 'effectiveFrom'> {
  score: number
  sourceUri?: string | null
  explanation?: Explanation | null
  /** Present in a budgeted recall. */
  packed?: PackedResult
  /** The fact whose link raised this one (`followLinks`). */
  linkedFrom?: string
}
export type ForgetScope =
  | { kind: 'ids'; ids: readonly string[] }
  | { kind: 'subject'; subject: string }
  | { kind: 'entity'; entity: string }
  | { kind: 'ingestedBefore' | 'eventBefore'; time: number }
  | { kind: 'episode'; episode: string }
  | { kind: 'matching'; filter: JsonObject }
export interface ForgetOptions extends RequestOptions {
  includeChain?: boolean
  dryRun?: boolean
  purge?: boolean
  /**
   * With `purge`, scrub before returning, so `purged` is true: no current file of the store
   * holds the text (blocks freed earlier are not covered). By default the scrub is deferred.
   */
  synchronous?: boolean
}
export interface ConsolidateOptions extends RequestOptions { dryRun?: boolean; allowDestructive?: boolean }
export interface ForgetReport { forgotten: string[]; dryRun: boolean; purged: boolean }
export interface ConsolidationReport { created: Remembered[]; forgotten: string[]; dryRun: boolean }
