# @writerslogic/warm-langchain

A LangChain.js `VectorStore`, retriever support and chat message history on the WARM native engine, in process.

<!-- warm-packages:start -->
## WARM packages

| Registry | Package | Use it for |
|---|---|---|
| npm | [`warm-memory`](https://www.npmjs.com/package/warm-memory) | Native engine for Node.js: local document search and vector-symbolic memory, in process |
| npm | [`warm-sdk`](https://www.npmjs.com/package/warm-sdk) | HTTP client for a running WARM service |
| npm | [`warm-mcp`](https://www.npmjs.com/package/warm-mcp) | MCP server launcher: persistent local memory for MCP clients |
| npm | [`@writerslogic/warm-core`](https://www.npmjs.com/package/@writerslogic/warm-core) | Record API (`remember`, `recall`, `get`, `list`, `forget`) over `warm-memory`, shared by the JS adapters |
| npm | **[`@writerslogic/warm-langchain`](https://www.npmjs.com/package/@writerslogic/warm-langchain)** (this package) | LangChain.js adapter |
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
npm install @writerslogic/warm-langchain @langchain/core
```

The native engine `warm-memory` is a peer that npm 7+ installs for you; `@writerslogic/warm-core` comes as a dependency. From source: [JS core](../core/README.md#install).

## Quickstart

```js
import { Document } from '@langchain/core/documents'
import { HashingEmbedder, WarmVectorStore } from '@writerslogic/warm-langchain'

const h = new HashingEmbedder(384) // lexical; use any LangChain Embeddings for semantic search
const embeddings = { embedDocuments: (t) => h.encodeDocuments(t), embedQuery: (t) => h.encodeQuery(t) }
const store = await WarmVectorStore.create(embeddings, { path: './memory', embeddingSpace: { model: 'hashing', revision: 'v1' } })
await store.addDocuments([new Document({ pageContent: 'Rust\nOwnership and borrowing.', metadata: { topic: 'code' } })], { ids: ['rust'] })
const docs = await store.similaritySearch('borrowing', 4, { topic: 'code' })
console.log(docs.map((d) => d.id))
```

Runnable with chat history and no API key: `examples/quickstart.mjs`.

## Options

`WarmVectorStore.create(embeddings, options)`:

| Name | Type | Default | Meaning |
|---|---|---|---|
| `path` | string | current directory | Storage directory; always set it |
| `embeddingSpace` | `{model, revision}` | `langchain-embeddings` / `unversioned` | Identity of the encoder, recorded in the store; set both when persisting |
| `collection` | string | none | Namespace inside one store |
| `lexicalWeight`, `semanticWeight`, `fusion` | number, number, `blend` or `rrf` | engine defaults | Hybrid ranking |
| `titleWeight`, `bm25K1`, `bm25B` | number | engine defaults | BM25 tuning |
| `overfetch`, `maxFetch` | number | 5, 1000 | Candidate pool for client-side filters; per-query ceiling |
| `warmConfig` | object | none | Native config, e.g. encryption at rest |

## Compatibility

`@langchain/core` >=1.2.19 <2 (tested 1.2.19), `warm-memory` >=0.7.4, Node 20+ (tested 26.8). 27 tests.

## Reference

[LangChain.js](https://github.com/writerslogic/warm/blob/main/docs/integrations.md)
