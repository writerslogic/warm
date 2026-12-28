<img align="left" width="96" alt="WARM logo" src="https://raw.githubusercontent.com/writerslogic/warm/main/assets/logo/warm-logo.png">
<h3>warm-memory: embedded WARM for Node.js</h3>
<strong>Remember, recall, forget, explain.</strong><br>
<em>Local-first memory for agents and apps, inside your Node process.</em>
<br clear="left">
<hr>

[![CI](https://img.shields.io/github/actions/workflow/status/writerslogic/warm/ci.yml?branch=main&label=CI)](https://github.com/writerslogic/warm/actions/workflows/ci.yml)
[![npm](https://img.shields.io/npm/v/warm-memory?label=npm)](https://www.npmjs.com/package/warm-memory)
[![OpenSSF Scorecard](https://img.shields.io/ossf-scorecard/github.com/writerslogic/warm)](https://securityscorecards.dev/viewer/?uri=github.com/writerslogic/warm)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/13977/badge)](https://www.bestpractices.dev/projects/13977)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](#license)

[Website](https://writerslogic.com/warm) ·
[Docs](https://writerslogic.com/warm/docs/) ·
[Quickstart](https://github.com/writerslogic/warm/blob/main/docs/quickstart.md) ·
[Compatibility](https://github.com/writerslogic/warm/blob/main/docs/security.md#stability-and-compatibility) ·
[Source](https://github.com/writerslogic/warm)

---

<br clear="left">

Local document search and agent memory backed by the WARM Rust engine, running inside your Node
process. It does not start a server or make service calls for ordinary document search.

<!-- warm-packages:start -->
## WARM packages

| Registry | Package | Use it for |
|---|---|---|
| npm | **[`warm-memory`](https://www.npmjs.com/package/warm-memory)** (this package) | Native engine for Node.js: local document search and vector-symbolic memory, in process, with LangChain.js, Mastra, OpenAI Agents and Vercel AI SDK adapters as subpath exports |
| npm | [`warm-sdk`](https://www.npmjs.com/package/warm-sdk) | HTTP client for a running WARM service |
| npm | [`warm-mcp`](https://www.npmjs.com/package/warm-mcp) | MCP server launcher: persistent local memory for MCP clients |
| npm | [`@writerslogic/warm-claude-tool`](https://www.npmjs.com/package/@writerslogic/warm-claude-tool) | Backend for Anthropic's client-side memory tool (`memory_20250818`) |
| PyPI | [`warm-python`](https://pypi.org/project/warm-python/) | Native engine for Python: local document search, the memory API and vector search, in process |
| PyPI | [`warm-models`](https://pypi.org/project/warm-models/) | Offline embedding model pack for `warm-python` |
| PyPI | [`warm-sdk`](https://pypi.org/project/warm-sdk/) | HTTP client and agent-framework adapters for a running WARM service |
| PyPI | [`warm-integrations`](https://pypi.org/project/warm-integrations/) | Agent and RAG framework adapters for Python |
| PyPI | [`warm-mcp`](https://pypi.org/project/warm-mcp/) | MCP server launcher for Python environments |
| PyPI | [`warm-claude-tool`](https://pypi.org/project/warm-claude-tool/) | Backend for Anthropic's client-side memory tool (`memory_20250818`) |
| crates.io | [`warm-rust`](https://crates.io/crates/warm-rust) | The Rust engine and library |

The PyPI project `warm-memory` is an unrelated third-party package. WARM's Node.js engine is the npm package `warm-memory`; its Python binding is `warm-python`.

Removed from npm: `writerslogic-warm` (now `warm-memory`); the unscoped `warm-core`, `warm-langchain`, `warm-mastra`, `warm-openai-agents`, `warm-vercel-ai` and `warm-claude-tool` (now `@writerslogic/<name>`); and the LlamaIndex.TS adapter, `warm-llamaindex` and `@writerslogic/warm-llamaindex`, whose host project is archived. From 0.8.0 the JavaScript framework adapters are subpaths of `warm-memory` (`warm-memory/core`, `/langchain`, `/mastra`, `/openai-agents`, `/vercel-ai`); `@writerslogic/warm-core` and the scoped adapter packages are no longer released.
<!-- warm-packages:end -->

## Install

```sh
npm install warm-memory
```

One package carries prebuilt native bindings for macOS (arm64, x64), Linux (arm64, x64; glibc and
musl) and Windows (arm64, x64); the loader picks the one for the running machine, so nothing is
downloaded or compiled at install time. Check the
[available npm versions](https://www.npmjs.com/package/warm-memory?activeTab=versions).
To build from the repository root with Rust installed:

```sh
npm ci
npm run build
```

## Quickstart

```js
const { WarmMemorySystem } = require('warm-memory')
const { DocumentMemory } = require('warm-memory/semantic')

async function main() {
  const memory = new DocumentMemory(new WarmMemorySystem(4096, './memory-store'))
  await memory.memorize({
    id: 'backups',
    text: 'Restore deleted documents from verified backups.',
    sourceUri: 'operations.md',
  })
  const [hit] = await memory.search('restore backups')
  console.log(hit.documentId, hit.sourceUri, hit.text)
  await memory.flush()
}

main().catch(error => { console.error(error); process.exitCode = 1 })
```

Search uses local BM25 by default. You can supply embeddings for hybrid search; the optional
`@huggingface/transformers` integration loads a model from a local directory. CommonJS, ESM, and
TypeScript declarations are included. See the
[Node integration guide](https://github.com/writerslogic/warm/blob/main/docs/integrations.md)
and [API documentation](https://writerslogic.com/warm/docs/latest/).

## One writer, many readers

`new WarmMemorySystem(...)` is the writer: a second one, in any process, throws
`[store_locked]` naming the holder. `WarmMemorySystem.openReadOnly(...)` takes no lock, so a
reader runs beside the writer without copying the store and sees only what it committed;
`refresh()` moves to newer commits, reading only the new ones (false when nothing changed). Mutations on a reader reject
with `[read_only]`. `close()` flushes, releases the lock and is safe to repeat; later calls
reject with `[store_closed]`.

```js
const writer = new WarmMemorySystem(1024, dir)
const reader = WarmMemorySystem.openReadOnly(1024, dir)
await writer.memorizeDocument({ id: 'a', text: 'committed' })
reader.refresh() // true
reader.close()
writer.close()
```

Details and limits: [one writer, many readers](https://github.com/writerslogic/warm/blob/main/docs/reference/concurrency.md).

## Framework adapters

Adapters for agent frameworks ship as subpath exports; install the framework beside `warm-memory`
(each is an optional peer). They replace the `@writerslogic/warm-*` packages.

| Import | Framework | Install beside `warm-memory` |
|---|---|---|
| `warm-memory/core` | none: `WarmStore` record API (`remember`, `recall`, `get`, `list`, `forget`) | |
| `warm-memory/langchain` | LangChain.js vector store, retriever and chat history | `@langchain/core` |
| `warm-memory/langgraph` | LangGraph.js checkpointer (`WarmSaver`) and long-term memory (`WarmLangGraphStore`; after 0.8.2) | `@langchain/langgraph` |
| `warm-memory/mastra` | Mastra vector store (`WarmVector`) and conversation storage (`WarmStorage`; after 0.8.2) | `@mastra/core` |
| `warm-memory/openai-agents` | OpenAI Agents session and memory tools | `@openai/agents zod` |
| `warm-memory/vercel-ai` | Vercel AI SDK memory tools, middleware and embedder | `ai zod` |

Usage: [integrations](https://writerslogic.com/warm/docs/latest/integrations/).

## Upgrading from `writerslogic-warm`

`warm-memory` replaces `writerslogic-warm` (0.7.2 and earlier) with the same `/semantic`, `/memory`
and `/vectra` entry points, store directories, and embedding/security configuration; change the
package name in `require`/`import` and `package.json`. The portable HTTP client is the separate
`warm-sdk` package, which talks to a running `warm-server`. The MCP launcher is `warm-mcp`.

## MCP clients

This package embeds the engine in a Node.js application; it does not expose the MCP command. The MCP
server has its own launcher, [`warm-mcp`](https://www.npmjs.com/package/warm-mcp):

```sh
npx -y warm-mcp
```

## Documentation

[API overview](https://github.com/writerslogic/warm/blob/main/docs/reference/api.md) ·
[Integrations](https://github.com/writerslogic/warm/blob/main/docs/integrations.md) ·
[Concurrency](https://github.com/writerslogic/warm/blob/main/docs/reference/concurrency.md) ·
[Security and privacy](https://github.com/writerslogic/warm/blob/main/docs/security.md) ·
[Changelog](https://github.com/writerslogic/warm/blob/main/CHANGELOG.md)

## License

Apache-2.0. See [LICENSE](https://github.com/writerslogic/warm/blob/main/LICENSE).

## Security

[Report vulnerabilities through the security policy.](https://github.com/writerslogic/warm/blob/main/SECURITY.md)
