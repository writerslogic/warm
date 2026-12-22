// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
import { WarmMemorySystem } from 'warm-memory'
import { Memory, MemoryError, type Recalled, type ForgetReport, type MemoryConfig, type Remembered, type TurnRole } from 'warm-memory/memory'

const config: MemoryConfig = {
  supersession: 'latest-by-subject',
  recency: { kind: 'exponential', halfLifeMs: 86_400_000, basis: 'event' },
  forgetting: { kind: 'expired-for', graceMs: 1000 },
}
const memory = new Memory(new WarmMemorySystem(4096, './types-only'), config)
const stored = await memory.remember('Alice lives in Paris', { subject: 'alice/city', validFrom: new Date(), entities: ['Alice'] })
const id: string = stored.id
const created: boolean = stored.created
const found: Recalled[] = await memory.recall('Alice', { history: 'all', asOf: Date.now(), explain: true })
const status: 'current' | 'superseded' | 'expired' | 'not-yet-valid' | undefined = found[0]?.status
const terms: string[] | undefined = found[0]?.explanation?.matchedTerms
const report: ForgetReport = await memory.forget({ ids: [id] }, { includeChain: true, purge: true, dryRun: false })
const fact = await memory.get(id)
const history = await memory.history(id)
void [created, status, terms, report, fact, history, MemoryError]

const turns: Remembered[] = await memory.rememberConversation({
  sessionId: 's', startPosition: 0, turns: [{ role: 'user', text: 'hi', eventTime: new Date() }],
})
const spoken = await memory.recall('hi', { roles: ['user'], roleWeights: { assistant: 0.5 }, explain: true })
const role: TurnRole | undefined = spoken[0]?.turn?.role
const next: string | undefined = (await memory.get(turns[0]!.id))?.turn?.nextId
const factor: number | undefined = spoken[0]?.explanation?.roleFactor
await memory.remember('one', { turn: { sessionId: 's', position: 1, role: 'tool' } })
void [role, next, factor]

// These must remain invalid at the public TypeScript boundary.
// @ts-expect-error a fact needs text
await memory.remember({ id: 'x' })
// @ts-expect-error history takes a mode name
await memory.recall('q', { history: 'everything' })
// @ts-expect-error times are Dates or integer milliseconds
await memory.recall('q', { asOf: 'yesterday' })
// @ts-expect-error unknown configuration values are rejected
new Memory(new WarmMemorySystem(4096), { supersession: 'magic' })
// @ts-expect-error unknown role
await memory.recall('q', { roles: ['bot'] })
// @ts-expect-error a turn batch names its session
await memory.rememberConversation({ turns: [{ role: 'user', text: 'x' }] })
// @ts-expect-error a turn in a batch takes no subject
await memory.rememberConversation({ sessionId: 's', turns: [{ role: 'user', text: 'x', subject: 'y' }] })
