# @writerslogic/warm-core

Shared record API of the WARM JS adapters: `remember`, `recall`, `get`, `list` and `forget` over the in-process native engine.

<!-- warm-packages:start -->
## WARM packages

| Registry | Package | Use it for |
|---|---|---|
| npm | [`warm-memory`](https://www.npmjs.com/package/warm-memory) | Native engine for Node.js: local document search and vector-symbolic memory, in process |
| npm | [`warm-sdk`](https://www.npmjs.com/package/warm-sdk) | HTTP client for a running WARM service |
| npm | [`warm-mcp`](https://www.npmjs.com/package/warm-mcp) | MCP server launcher: persistent local memory for MCP clients |
| npm | **[`@writerslogic/warm-core`](https://www.npmjs.com/package/@writerslogic/warm-core)** (this package) | Record API (`remember`, `recall`, `get`, `list`, `forget`) over `warm-memory`, shared by the JS adapters |
| npm | [`@writerslogic/warm-langchain`](https://www.npmjs.com/package/@writerslogic/warm-langchain) | LangChain.js adapter |
| npm | [`@writerslogic/warm-llamaindex`](https://www.npmjs.com/package/@writerslogic/warm-llamaindex) | LlamaIndex.TS adapter |
| npm | [`@writerslogic/warm-mastra`](https://www.npmjs.com/package/@writerslogic/warm-mastra) | Mastra adapter |
| npm | [`@writerslogic/warm-openai-agents`](https://www.npmjs.com/package/@writerslogic/warm-openai-agents) | OpenAI Agents SDK adapter |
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
npm install @writerslogic/warm-core warm-memory
```

From source (repository root): `npm ci --omit=optional && npm run build && npm ci --ignore-scripts --prefix integrations/js && npm run build --prefix integrations/js`.

## Quickstart

```js
import { WarmStore } from '@writerslogic/warm-core'

const store = new WarmStore({ path: './memory' })
await store.remember([{ id: 'a', text: 'Ada wrote the first program', metadata: { topic: 'history' } }])
const hits = await store.recall('first program', { k: 3, filter: { topic: 'history' } })
console.log(hits.map((h) => [h.id, h.score]))
await store.close()
```

## Options

`new WarmStore(options)`:

| Name | Type | Default | Meaning |
|---|---|---|---|
| `path` | string | current directory | Storage directory; always set it |
| `dimensions` | number | 4096 | Hypervector dimensions of a created store |
| `embedder` | `Embedder` | `HashingEmbedder(384)` | Encoder (lexical by default) |
| `collection` | string | none | Namespace for ids and queries |
| `maxFetch` | number | 1000 | Ceiling on passages per query |
| `warmConfig` | object | none | Native config, e.g. encryption at rest |

More (BM25, fusion, chunking, `rerank`): see the reference.

## Compatibility

`warm-memory` >= 0.7.4 (peer), Node 20+ (tested 26.8), TypeScript 5.9. 62 tests.

## Reference

[JS core](https://github.com/writerslogic/warm/blob/main/docs/integrations.md)
