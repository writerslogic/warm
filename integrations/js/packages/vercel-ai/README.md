# @writerslogic/warm-vercel-ai

Memory tools and recall middleware for the Vercel AI SDK on the WARM native engine, in process. Works with any model provider.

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
| npm | [`@writerslogic/warm-openai-agents`](https://www.npmjs.com/package/@writerslogic/warm-openai-agents) | OpenAI Agents SDK adapter |
| npm | **[`@writerslogic/warm-vercel-ai`](https://www.npmjs.com/package/@writerslogic/warm-vercel-ai)** (this package) | Vercel AI SDK adapter |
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
npm install @writerslogic/warm-vercel-ai ai zod
```

The native engine `warm-memory` is a peer that npm 7+ installs for you; `@writerslogic/warm-core` comes as a dependency. From source: [JS core](../core/README.md#install).

## Quickstart

```js
import { WarmStore } from '@writerslogic/warm-core'
import { memoryTools } from '@writerslogic/warm-vercel-ai'

const store = new WarmStore({ path: './memory' })
const { remember, recall } = memoryTools(store) // pass as `tools` to generateText or ToolLoopAgent
const ctx = { toolCallId: '1', messages: [] }
await remember.execute({ text: 'My favorite editor is Neovim' }, ctx)
console.log(await recall.execute({ query: 'favorite editor' }, ctx))
```

With a model, add `memoryMiddleware(store, { k: 3 })` through `wrapLanguageModel({ model, middleware })`. Offline agent with a mock model: `examples/agent.mjs`.

## Options

| Export | Option | Default | Meaning |
|---|---|---|---|
| `memoryTools(store, o)` | `scope`, `k`, `names`, `readOnly` | none; `k` 4; `remember`/`recall`/`forget`; `false` | `remember`, `recall`, `forget` tools; scope is merged into writes and ANDed into recall and forget |
| `memoryMiddleware(store, o)` | `k`, `filter`, `scope`, `minSemanticScore`, `maxChars`, `format`, `queryFrom` | `k` 4, `maxChars` 4000, `queryFrom` last user message, rest none | Recalls for each model call and appends memories to the last user message |
| `aiSdkEmbedder(model, o)` | `model`, `revision`, `dimensions` | none | Any AI SDK embedding model as the store encoder |
| `aiSdkReranker(model)` | | | Any AI SDK reranking model as the rerank hook |

## Compatibility

`ai` >=7.0.0 <8 (language model spec v4; tested 7.0.146), `zod` ^3.25.76 or ^4, `warm-memory` >=0.7.4, Node 20+ (tested 26.8). 5 tests.

## Reference

[Vercel AI SDK](https://github.com/writerslogic/warm/blob/main/docs/integrations.md)
