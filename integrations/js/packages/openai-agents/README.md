# @writerslogic/warm-openai-agents

A `Session` and memory tools for the OpenAI Agents SDK (JS) on the WARM native engine, in process.

<!-- warm-packages:start -->
## WARM packages

| Registry | Package | Use it for |
|---|---|---|
| npm | [`warm-memory`](https://www.npmjs.com/package/warm-memory) | Native engine for Node.js: local document search and vector-symbolic memory, in process |
| npm | [`warm-sdk`](https://www.npmjs.com/package/warm-sdk) | HTTP client for a running WARM service |
| npm | [`warm-mcp`](https://www.npmjs.com/package/warm-mcp) | MCP server launcher: persistent local memory for MCP clients |
| npm | [`@writerslogic/warm-core`](https://www.npmjs.com/package/@writerslogic/warm-core) | Record API (`remember`, `recall`, `get`, `list`, `forget`) over `warm-memory`, shared by the JS adapters |
| npm | [`@writerslogic/warm-langchain`](https://www.npmjs.com/package/@writerslogic/warm-langchain) | LangChain.js adapter |
| npm | [`@writerslogic/warm-llamaindex`](https://www.npmjs.com/package/@writerslogic/warm-llamaindex) | LlamaIndex.TS adapter |
| npm | [`@writerslogic/warm-mastra`](https://www.npmjs.com/package/@writerslogic/warm-mastra) | Mastra adapter |
| npm | **[`@writerslogic/warm-openai-agents`](https://www.npmjs.com/package/@writerslogic/warm-openai-agents)** (this package) | OpenAI Agents SDK adapter |
| npm | [`@writerslogic/warm-vercel-ai`](https://www.npmjs.com/package/@writerslogic/warm-vercel-ai) | Vercel AI SDK adapter |
| npm | [`@writerslogic/warm-claude-tool`](https://www.npmjs.com/package/@writerslogic/warm-claude-tool) | Backend for Anthropic's client-side memory tool (`memory_20250818`) |
| PyPI | [`warm-python`](https://pypi.org/project/warm-python/) | Native Python bindings: vector search and vector-symbolic algebra |
| PyPI | [`warm-models`](https://pypi.org/project/warm-models/) | Offline embedding model pack for `warm-python` |
| PyPI | [`warm-sdk`](https://pypi.org/project/warm-sdk/) | HTTP client and agent-framework adapters for a running WARM service |
| PyPI | [`warm-integrations`](https://pypi.org/project/warm-integrations/) | Agent and RAG framework adapters for Python |
| PyPI | [`warm-mcp`](https://pypi.org/project/warm-mcp/) | MCP server launcher for Python environments |
| PyPI | [`warm-claude-tool`](https://pypi.org/project/warm-claude-tool/) | Backend for Anthropic's client-side memory tool (`memory_20250818`) |
| crates.io | [`warm-rust`](https://crates.io/crates/warm-rust) | The Rust engine and library |

The PyPI project `warm-memory` is an unrelated third-party package. WARM's Node.js engine is the npm package `warm-memory`; its Python binding is `warm-python`.

Renamed, deprecated and no longer released: `writerslogic-warm` (now `warm-memory`), and the unscoped npm `warm-core`, `warm-langchain`, `warm-llamaindex`, `warm-mastra`, `warm-openai-agents`, `warm-vercel-ai` and `warm-claude-tool` (now `@writerslogic/<name>`).
<!-- warm-packages:end -->

## Install

```sh
npm install @writerslogic/warm-openai-agents @openai/agents zod
```

The native engine `warm-memory` is a peer that npm 7+ installs for you; `@writerslogic/warm-core` comes as a dependency. From source: [JS core](../core/README.md#install).

## Quickstart

<!-- quickstart-check: skip: requires API key (offline: examples/quickstart.mjs) -->
```js
import { Agent, run } from '@openai/agents'
import { WarmSession, WarmStore, createMemoryTools } from '@writerslogic/warm-openai-agents'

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

`@openai/agents` >=0.20.0 <0.21.0 (tested 0.20.0), `zod` ^4, `warm-memory` >=0.7.4, Node 20+ (tested 26.8). 15 tests.

## Reference

[OpenAI Agents SDK, JS](https://github.com/writerslogic/warm/blob/main/docs/integrations.md)
