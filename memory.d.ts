// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
import type { WarmMemorySystem } from './index'

/** A Date, or an integer of Unix milliseconds. Results always carry milliseconds. */
export type Time = Date | number
export type FactStatus = 'current' | 'superseded' | 'expired' | 'not-yet-valid'
export type HistoryMode = 'current' | 'all' | 'historical'

export type TurnRole = 'user' | 'assistant' | 'system' | 'tool'

/** Where a fact sits in a conversation. A fact carrying it is a turn. */
export interface Turn {
  /** 1 to 256 bytes without control characters. */
  sessionId: string
  /** Order within the session; one turn per position. */
  position: number
  role: TurnRole
}

/** A stored turn with its nearest surviving neighbours. */
export interface TurnView extends Turn {
  previousId?: string
  nextId?: string
}

export interface TurnItem {
  role: TurnRole
  text: string
  eventTime?: Time
  /** Without an id, one derived from the session and position is used. */
  id?: string
  metadata?: Record<string, unknown>
  entities?: string[]
  embedding?: number[]
  sourceUri?: string
}

export interface TurnBatch {
  sessionId: string
  /** Position of the first turn. Default 0; turn `i` gets `startPosition + i`. */
  startPosition?: number
  /** 1 to 4096 turns. */
  turns: Iterable<TurnItem>
}

/** Score multipliers of 0 to 4. A role not named, and a fact that is not a turn, weigh 1. */
export type RoleWeights = Partial<Record<TurnRole, number>>

export interface MemoryConfig {
  /** Results per recall when `k` is absent. Default 10. */
  defaultK?: number
  /** Which facts recall returns by default. Default `current`. */
  defaultHistory?: HistoryMode
  /** `explicit` (default): only `supersedes` ids. `latest-by-subject`: a subject names one slot and the latest valid fact wins. */
  supersession?: 'explicit' | 'latest-by-subject'
  /** Default `{ kind: 'none' }`: scores are untouched. */
  recency?: { kind: 'none' } | { kind: 'exponential'; halfLifeMs: number; basis?: 'event' | 'ingest'; floor?: number }
  /** Multiplier on non-current facts' scores when recall includes them. Default 1. */
  historicalWeight?: number
  /** Used by `applyForgetting`. Default `{ kind: 'keep-all' }`. */
  forgetting?:
    | { kind: 'keep-all' }
    | { kind: 'expired-for'; graceMs: number }
    | { kind: 'superseded-for'; ageMs: number }
    | { kind: 'max-facts'; limit: number }
  /** Used by `consolidate`. Default `none`. */
  consolidation?: 'none' | 'collapse-duplicates'
  /** An id that exists with different content: `reject` (default) or `replace`. */
  onIdConflict?: 'reject' | 'replace'
}

export interface RememberInput {
  /** Without an id, one derived from the content is used, so retries store one fact. */
  id?: string
  text: string
  /** When the described thing happened. Distinct from the time the store ingested it. */
  eventTime?: Time
  /** The fact holds from this time (inclusive) ... */
  validFrom?: Time
  /** ... until this time (exclusive). */
  validTo?: Time
  /** What the fact is about; the key supersession policies match on. */
  subject?: string
  /** Ids of facts this one replaces. They are kept as history. */
  supersedes?: string[]
  entities?: string[]
  /** Caller metadata; the key `_mem` is reserved. */
  metadata?: Record<string, unknown>
  embedding?: number[]
  sourceUri?: string
  /** Stores the fact as a conversation turn. */
  turn?: Turn
  /**
   * Ids of the facts this one was made from, at most 256: each a stored fact or an earlier fact
   * of the same call. A forget with `includeDerived` follows them.
   */
  derivedFrom?: string[]
}

export interface Remembered {
  id: string
  /** False when the identical fact was already stored (an idempotent retry). */
  created: boolean
  supersedes: string[]
  supersededBy: string[]
  ingestTime: number
}

export interface RecallOptions {
  k?: number
  /** Evaluate validity and supersession at this time. Default now. */
  asOf?: Time
  /** Evaluate what the store knew at this ingest time. */
  knownAt?: Time
  history?: HistoryMode
  subject?: string
  entities?: string[]
  filter?: Record<string, unknown>
  embedding?: number[]
  lexicalWeight?: number
  semanticWeight?: number
  minSemanticScore?: number
  fusion?: 'blend' | 'rrf'
  /** Eligible candidates ranked before optional recency adjustment. */
  candidateLimit?: number
  /** Attach an `explanation` to every result. */
  explain?: boolean
  /** Only turns spoken by one of these roles; other facts are excluded. */
  roles?: TurnRole[]
  /** Multiplies each turn's score within the ranked candidates. */
  roleWeights?: RoleWeights
  /** Fill up to this many estimated tokens of text (1..200000); `k` then only caps. */
  tokenBudget?: number
  /** Longer facts are returned as their best matching passage (32..8192, default 1024). */
  passageTokens?: number
  /**
   * `true` (default) leaves out texts equal after whitespace, case and a final period are
   * normalized; `'similar'` also leaves out nearly the same words and can drop a fact that
   * differs in one. Needs `tokenBudget`.
   */
  dedupe?: boolean | 'similar'
  /** Add adjacent turns while budget remains. Needs `tokenBudget`. */
  neighbors?: boolean
  /** Default `relevance`. */
  order?: RecallOrder
}

export type RecallOrder = 'relevance' | 'chronological'

export type PackReason =
  | 'rank' | 'density' | 'neighbor'
  | 'over-budget' | 'duplicate' | 'limit' | 'no-text' | 'not-candidate'

export interface PackingExplanation {
  reason: PackReason
  tokens: number
  duplicateOf?: string
}

/** Offsets of a passage in the stored text, end exclusive. Slice with `startUtf16`/`endUtf16`. */
export interface Passage {
  startByte: number
  endByte: number
  startUtf16: number
  endUtf16: number
  startChar: number
  endChar: number
}

export interface PackedResult {
  /** Estimated tokens of `text`. */
  tokens: number
  /** Present when `text` is a passage of the stored text. */
  passage?: Passage
  /** Present for a turn added because it is next to this result. */
  neighborOf?: string
}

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

export interface RecallPack {
  results: Recalled[]
  packing: PackingSummary
}

export interface ChainLink {
  id: string
  relation: 'predecessor' | 'successor'
  effectiveFrom: number
  ingestTime: number
}

export interface Explanation {
  retrieved: boolean
  rank: number | null
  lexicalScore: number | null
  semanticScore: number | null
  retrievalScore: number | null
  lexicalWeight: number
  semanticWeight: number
  fusion: string
  matchedTerms: string[]
  recencyFactor: number
  historicalFactor: number
  finalScore: number | null
  status: FactStatus
  asOf: number
  knownAt: number | null
  validFrom: number | null
  validTo: number | null
  withinValidity: boolean
  chain: ChainLink[]
  /** Present only when `roleWeights` was given. */
  roleFactor?: number
  /** Present only when `tokenBudget` was given. */
  packing?: PackingExplanation
}

export interface Recalled {
  id: string
  text: string | null
  score: number
  status: FactStatus
  ingestTime: number | null
  eventTime: number | null
  validFrom: number | null
  validTo: number | null
  subject: string | null
  entities: string[]
  supersedes: string[]
  supersededBy: string[]
  metadata: Record<string, unknown>
  sourceUri: string | null
  explanation: Explanation | null
  turn?: TurnView
  /** Present in a budgeted recall. */
  packed?: PackedResult
}

export interface FactRecord {
  id: string
  text: string | null
  status: FactStatus
  ingestTime: number | null
  eventTime: number | null
  validFrom: number | null
  validTo: number | null
  effectiveFrom: number
  subject: string | null
  entities: string[]
  supersedes: string[]
  supersededBy: string[]
  metadata: Record<string, unknown>
  turn?: TurnView
  /** The facts this one was derived from. Absent when none. */
  derivedFrom?: string[]
}

/** Exactly one scope. */
export type ForgetTarget =
  | { ids: Iterable<string> }
  | { subject: string }
  | { entity: string }
  | { ingestedBefore: Time }
  | { eventBefore: Time }
  | { matching: Record<string, unknown> }

export interface ForgetOptions {
  /** Also remove every version linked by supersession. */
  includeChain?: boolean
  /** Report without removing. */
  dryRun?: boolean
  /** Default true. Record the delete as a durable pending purge; a scrubbing compaction (the next `compact`, open, or the 64th waiting purge) erases the deleted text from the journal. False leaves deleted frames in the journal. */
  purge?: boolean
  /** Default false. With `purge`, run the scrubbing compaction before returning, so `purged` is true. */
  synchronous?: boolean
  /** Also remove every fact derived, directly or not, from a removed one. */
  includeDerived?: boolean
  /** Also remove every fact a matched one superseded, so no older version becomes current. */
  includePredecessors?: boolean
  /** Report surviving facts that still hold distinctive terms of the removed text. */
  residualCheck?: boolean
}

export interface ForgetReport {
  forgotten: string[]
  dryRun: boolean
  purged: boolean
  /** Surviving facts that are current again because of this call. Absent when none. */
  revived?: string[]
  /** Surviving facts derived from a removed one. Absent when none. */
  derivedKept?: string[]
  /** With `residualCheck`: surviving facts holding distinctive terms of the removed text, at most 100. */
  residual?: string[]
  /** Present when the residual check is incomplete: a limit, or the store could not be read. */
  residualTruncated?: boolean
}

export interface ConsolidateOptions {
  dryRun?: boolean
  /** Honor a policy's request to remove consolidated sources. */
  allowDestructive?: boolean
}

export interface ConsolidationReport {
  created: Remembered[]
  forgotten: string[]
  dryRun: boolean
}

/** Stable failure class shared with the HTTP memory API. */
export class MemoryError extends Error {
  code: 'invalid_request' | 'not_found' | 'conflict' | 'concurrent_mutation' | 'resource_limit' | 'mutation_committed' | 'internal' | (string & {})
}

export class Memory {
  /** Applies `config` to `system`'s memory API (replacing any earlier configuration). */
  constructor(system: WarmMemorySystem, config?: MemoryConfig)
  remember(input: RememberInput): Promise<Remembered>
  remember(text: string, options?: Omit<RememberInput, 'text'>): Promise<Remembered>
  /** One atomic transaction: every fact is stored or none is. */
  rememberMany(inputs: Iterable<RememberInput>): Promise<Remembered[]>
  /** One atomic transaction: every turn is stored or none is. A retry stores each turn once. */
  rememberConversation(batch: TurnBatch): Promise<Remembered[]>
  recall(query: string, options?: RecallOptions): Promise<Recalled[]>
  /** `recall` with `tokenBudget`, returning the account of the budget too. */
  recallPacked(query: string, options: RecallOptions & { tokenBudget: number }): Promise<RecallPack>
  capabilities(contractVersion?: number): Promise<{
    contractVersion: number
    profile: string
    operations: string[]
    temporalQueries: boolean
    exactMetadataFilters: boolean
    subjectEntityFilters: boolean
    documentPagination: boolean
    committedErrorCode: string
  }>
  explain(query: string, id: string, options?: Omit<RecallOptions, 'k' | 'history' | 'explain'>): Promise<Explanation>
  forget(target: ForgetTarget, options?: ForgetOptions): Promise<ForgetReport>
  get(id: string): Promise<FactRecord | null>
  /** Every version of the fact's supersession chain, in effect order. */
  history(id: string): Promise<FactRecord[]>
  applyForgetting(options?: ForgetOptions): Promise<ForgetReport>
  consolidate(options?: ConsolidateOptions): Promise<ConsolidationReport>
}
