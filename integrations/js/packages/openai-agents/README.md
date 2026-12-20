# warm-memory/openai-agents

A `Session` and memory tools for the OpenAI Agents SDK (JS) on the WARM native engine, in process.

## Install

```sh
npm install warm-memory @openai/agents zod
```

This adapter ships inside `warm-memory` (0.8.0 and later) as the subpath `warm-memory/openai-agents`; the framework is an optional peer you install yourself. From source: [JS core](../core/README.md#install).

## Quickstart

<!-- quickstart-check: skip: requires API key (offline: examples/quickstart.mjs) -->
```js
import { Agent, run } from '@openai/agents'
import { WarmSession, WarmStore, createMemoryTools } from 'warm-memory/openai-agents'

const store = new WarmStore({ path: './memory' })
const session = new WarmSession({ store, sessionId: 'ada-chat' }) // conversation memory
const tools = createMemoryTools(store, { scope: { user: 'ada' } }) // long-term memory the model can call
const agent = new Agent({ name: 'assistant', instructions: 'Use memory tools to remember and recall facts.', tools })
await run(agent, 'Remember that I like dark roast coffee.', { session }) // needs OPENAI_API_KEY
```

No API key: `examples/quickstart.mjs` uses a scripted model.

## Options

`createMemoryTools(store, options)` returns `memory_remember`, `memory_recall`, `memory_forget`:

| Name | Type | Default | Meaning |
|---|---|---|---|
| `prefix` | string | `memory_` | Tool name prefix |
| `k`, `maxK` | number | 4, 20 | Default and maximum recall results |
| `scope` | record | none | Tags added to every note and required by recall and forget, one store for many users |

`new WarmSession({ store, sessionId })` implements the SDK `Session`; any session length.

## Compatibility

`@openai/agents` >=0.20.0 <1 (tested 0.20.0), `zod` ^4, `warm-memory` >=0.8.0, Node 20+ (tested 26.8). 15 tests.

## Reference

[OpenAI Agents SDK, JS](https://github.com/writerslogic/warm/blob/main/docs/integrations.md)
