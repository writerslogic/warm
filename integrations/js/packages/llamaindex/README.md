# @writerslogic/warm-llamaindex

A LlamaIndex.TS `BaseVectorStore` and `BaseKVStore` on the WARM native engine, in process.

<!-- warm-packages:start -->
## WARM packages

| Registry | Package | Use it for |
|---|---|---|
| npm | [`warm-memory`](https://www.npmjs.com/package/warm-memory) | Native engine for Node.js: local document search and vector-symbolic memory, in process |
| npm | [`warm-sdk`](https://www.npmjs.com/package/warm-sdk) | HTTP client for a running WARM service |
| npm | [`warm-mcp`](https://www.npmjs.com/package/warm-mcp) | MCP server launcher: persistent local memory for MCP clients |
| npm | [`@writerslogic/warm-core`](https://www.npmjs.com/package/@writerslogic/warm-core) | Record API (`remember`, `recall`, `get`, `list`, `forget`) over `warm-memory`, shared by the JS adapters |
| npm | [`@writerslogic/warm-langchain`](https://www.npmjs.com/package/@writerslogic/warm-langchain) | LangChain.js adapter |
| npm | **[`@writerslogic/warm-llamaindex`](https://www.npmjs.com/package/@writerslogic/warm-llamaindex)** (this package) | LlamaIndex.TS adapter |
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
npm install @writerslogic/warm-llamaindex llamaindex @llamaindex/core
```

The native engine `warm-memory` is a peer that npm 7+ installs for you; `@writerslogic/warm-core` comes as a dependency. From source: [JS core](../core/README.md#install).

## Quickstart

```js
import { Document, Settings, VectorStoreIndex, storageContextFromDefaults } from 'llamaindex'
import { BaseEmbedding } from '@llamaindex/core/embeddings'
import { HashingEmbedder, WarmVectorStore } from '@writerslogic/warm-llamaindex'

const h = new HashingEmbedder(384) // lexical; use any LlamaIndex embedding for semantic search
class HashEmbedding extends BaseEmbedding { async getTextEmbedding(t) { return h.encodeQuery(t) } }
const embedModel = (Settings.embedModel = new HashEmbedding())
const vectorStore = await WarmVectorStore.create({ path: './memory', embedModel, embeddingSpace: { model: 'hashing', revision: 'v1' } })
const storageContext = await storageContextFromDefaults({ vectorStore })
const index = await VectorStoreIndex.fromDocuments([new Document({ text: 'Rust has ownership and borrowing.' })], { storageContext })
console.log((await index.asRetriever({ similarityTopK: 1 }).retrieve('borrowing'))[0].node.text)
```

Runnable with a mock LLM, filters and KV store: `examples/quickstart.mjs`.

## Options

`WarmVectorStore.create(options)`:

| Name | Type | Default | Meaning |
|---|---|---|---|
| `embedModel` | `BaseEmbedding` | none | Index embedding model; without it pass `embeddingDimensions` (384) |
| `embeddingSpace` | `{model, revision}` | `llamaindex-embeddings` / `unversioned` | Identity of the encoder, recorded in the store; set both when persisting |
| `path` | string | current directory | Storage directory; always set it |
| `collection` | string | none | Namespace inside one store |
| `lexicalWeight`, `semanticWeight`, `fusion` | number, number, `blend` or `rrf` | engine defaults | Ranking for `hybrid` queries |
| `overfetch`, `maxFetch`, `mmrPrefetchFactor` | number | 5, 1000, 4 | Filter candidate pool; per-query ceiling; MMR prefetch |
| `warmConfig` | object | none | Native config, e.g. encryption at rest |

## Compatibility

`llamaindex` 0.12.1 with `@llamaindex/core` >=0.6.22 <0.7 (keep one copy), `warm-memory` >=0.7.4, Node 20+ (tested 26.8). 20 tests.

## Reference

[LlamaIndex.TS](https://github.com/writerslogic/warm/blob/main/docs/integrations.md)
