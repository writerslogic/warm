<img src="https://raw.githubusercontent.com/writerslogic/warm/main/assets/logo/warm-logo.png" alt="WARM logo" width="96" align="left">

# warm-memory: embedded WARM for Node.js

Local document search and agent memory backed by the WARM Rust engine, running inside your Node
process. It does not start a server or make service calls for ordinary document search.

```sh
npm install warm-memory
```

npm installs the prebuilt native package for your operating system, CPU architecture and Linux
C library. Builds are available for macOS (arm64, x64), Linux (arm64, x64 with glibc or musl) and
Windows (arm64, x64). Keep optional dependencies enabled to install the binding. Check the
[available npm versions](https://www.npmjs.com/package/warm-memory?activeTab=versions).
To build from the repository root with Rust installed:

```sh
npm ci
npm run build
```

## Package names

`warm-memory` replaces `writerslogic-warm` (0.7.2 and earlier) with the same `/semantic`, `/memory`
and `/vectra` entry points, store directories, and embedding/security configuration; change the
package name in `require`/`import` and `package.json`. The portable HTTP client is the separate
`warm-sdk` package, which talks to a running `warm-server`. The MCP launcher is `warm-mcp`.

## Framework adapters

Adapters for agent frameworks ship as subpath exports; install the framework beside `warm-memory`
(each is an optional peer). They replace the `@writerslogic/warm-*` packages.

| Import | Framework | Install beside `warm-memory` |
|---|---|---|
| `warm-memory/core` | none: `WarmStore` record API (`remember`, `recall`, `get`, `list`, `forget`) | |
| `warm-memory/langchain` | LangChain.js vector store, retriever and chat history | `@langchain/core` |
| `warm-memory/mastra` | Mastra vector store (`WarmVector`) | `@mastra/core` |
| `warm-memory/openai-agents` | OpenAI Agents session and memory tools | `@openai/agents zod` |
| `warm-memory/vercel-ai` | Vercel AI SDK memory tools, middleware and embedder | `ai zod` |

Usage: [integrations](https://writerslogic.com/warm/docs/latest/integrations/).

## Search documents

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

## MCP clients

[`warm-mcp`](https://www.npmjs.com/package/warm-mcp) is a separate
launcher for the MCP server. Install or run that package if you need a server for an MCP client:

```sh
npx -y warm-mcp
```

This `warm-memory` package embeds the engine in a Node.js application. It does not expose
the MCP command.

Apache-2.0 · [Source](https://github.com/writerslogic/warm) ·
[Privacy](https://github.com/writerslogic/warm/blob/main/docs/security.md)
