# @writerslogic/warm-mastra

`WarmVector`, a Mastra `MastraVector` on the WARM native engine, in process. Plugs into Mastra Memory semantic recall and RAG tools.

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
| npm | **[`@writerslogic/warm-mastra`](https://www.npmjs.com/package/@writerslogic/warm-mastra)** (this package) | Mastra adapter |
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
npm install @writerslogic/warm-mastra @mastra/core
```

The native engine `warm-memory` is a peer that npm 7+ installs for you; `@writerslogic/warm-core` comes as a dependency. From source: [JS core](../core/README.md#install).

## Quickstart

```js
import { WarmVector } from '@writerslogic/warm-mastra'

const vector = new WarmVector({ id: 'warm', dimension: 4, path: './memory' })
await vector.createIndex({ indexName: 'notes', dimension: 4 })
await vector.upsert({ indexName: 'notes', vectors: [[1, 0, 0, 0], [0, 1, 0, 0]], metadata: [{ text: 'cats', topic: 'pets' }, { text: 'rockets', topic: 'space' }], ids: ['cats', 'rockets'] })
console.log(await vector.query({ indexName: 'notes', queryVector: [1, 0, 0, 0], topK: 1, filter: { topic: 'pets' } }))
```

Use as `new Memory({ vector, embedder, options: { semanticRecall: true } })`. Offline example: `examples/vector.mjs`.

## Options

`new WarmVector(options)`:

| Name | Type | Default | Meaning |
|---|---|---|---|
| `id` | string | required | Vector store id |
| `dimension` | number | 1536 | Vector length of every index; fixed for the life of the store |
| `path` | string | current directory | Storage directory; always set it |
| `hypervectorDimensions` | number | 4096 | Engine hypervector size |
| `maxFetch`, `overfetch` | number | engine defaults | Per-query ceiling; candidate pool for client-side filters |
| `warmConfig` | object | none | Native config, e.g. encryption at rest |

Cosine metric only; sparse vectors are rejected.

## Compatibility

`@mastra/core` >=1.78.0 <2 (tested 1.78.0, `@mastra/memory` 1.38.0), `warm-memory` >=0.7.4, Node 20+ (tested 26.8). 15 tests.

## Reference

[Mastra](https://github.com/writerslogic/warm/blob/main/docs/integrations.md)
