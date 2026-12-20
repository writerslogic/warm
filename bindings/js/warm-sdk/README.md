<a href="https://writerslogic.com/warm/"><img src="https://raw.githubusercontent.com/writerslogic/warm/main/assets/logo/warm-logo.png" width="96" alt="WARM logo" align="left"></a>

# warm-sdk

The portable JavaScript and TypeScript HTTP client for WARM. Connect to a separately running WARM server from Node.js 18+, browsers, Bun, Deno, or a worker runtime with the standard Fetch and Web Streams APIs. The package has no runtime dependencies, native binaries, Node built-in imports, or model downloads.

[Website](https://writerslogic.com/warm/) · [Documentation](https://writerslogic.com/warm/docs/) · [Source](https://github.com/writerslogic/warm) · [License](https://github.com/writerslogic/warm/blob/main/LICENSE)

<br clear="left">

For a published release, install the portable client in your application:

```sh
npm install warm-sdk@0.3.0
```

Check the [available npm versions](https://www.npmjs.com/package/warm-sdk?activeTab=versions).
To build from a repository checkout:

```sh
npm --prefix bindings/js/warm-sdk ci
npm --prefix bindings/js/warm-sdk run build
```

Then, from your application's directory:

```sh
npm install /absolute/path/to/warm/bindings/js/warm-sdk
```

```ts
import { WarmClient } from 'warm-sdk'

const warm = new WarmClient({ url: 'http://localhost:8080' })
const saved = await warm.memory.remember('The project uses SQLite for local storage.', {
  subject: 'project-storage',
  metadata: { project: 'notes' },
})
const matches = await warm.memory.recall('What stores the project data?', { explain: true })
const stored = await warm.memory.get(saved.id)
```

CommonJS is also supported:

```js
const { WarmClient, WarmError } = require('warm-sdk')
```

Compatibility: Node 18+ (building from a checkout needs 20.19+), browsers, Bun, Deno, `warm-server` 0.6.x. A runnable version with the server steps is [`examples/quickstart/js-client`](https://github.com/writerslogic/warm/blob/main/examples/quickstart/js-client/quickstart.mjs).

Run the service separately using the [server guide](https://github.com/writerslogic/warm/blob/main/docs/server/index.md). Browser requests also require the server deployment to permit the application's origin. This client does not start a server or provide embeddings, an LLM, a vector mask, or an embedded store.

<!-- warm-packages:start -->
## WARM packages

| Registry | Package | Use it for |
|---|---|---|
| npm | [`warm-memory`](https://www.npmjs.com/package/warm-memory) | Native engine for Node.js: local document search and vector-symbolic memory, in process |
| npm | **[`warm-sdk`](https://www.npmjs.com/package/warm-sdk)** (this package) | HTTP client for a running WARM service |
| npm | [`warm-mcp`](https://www.npmjs.com/package/warm-mcp) | MCP server launcher: persistent local memory for MCP clients |
| npm | [`@writerslogic/warm-core`](https://www.npmjs.com/package/@writerslogic/warm-core) | Record API (`remember`, `recall`, `get`, `list`, `forget`) over `warm-memory`, shared by the JS adapters |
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

## Connection and cancellation

`new WarmClient({ url, apiKey, tenantId, timeoutMs, fetch })` accepts:

- `url`: defaults to `http://localhost:8080`. HTTP and HTTPS are accepted, including a path prefix. Userinfo, query strings, and fragments are rejected.
- `apiKey`: sent as `Authorization: Bearer …`.
- `tenantId`: sent as `X-Tenant-ID`; 1–64 ASCII letters, digits, underscores, or hyphens.
- `timeoutMs`: a positive integer, default `30000`, covering the request and response body.
- `fetch`: an optional standard Fetch-compatible implementation. It must honor manual redirects and cancellation and return an unread `Response` body.

Every method accepts an optional `AbortSignal`. Memory methods with domain options accept `signal` in that options object; other methods accept a final `{ signal }` argument.

```ts
const abort = new AbortController()
const pending = warm.memory.recall('project storage', { signal: abort.signal })
abort.abort()
await pending.catch(error => {
  if (error instanceof Error) console.log(error.name)
})
```

Redirects are rejected, including redirects to the same origin. Cookies are not sent. Requests are not retried, including mutations whose result is uncertain after a connection failure. There is no connection pool to close; the supplied Fetch implementation owns its connections.

## Document search

| Method | Result |
|---|---|
| `addDocuments(documents, requestOptions?)` | `{ added }`; an empty list is a local no-op |
| `deleteDocument(id, options?)` | `{ deleted }`. Set `synchronous: true` to wait for verified compaction |
| `readDocumentChunk(id, index = 0, requestOptions?)` | Retained chunk, byte span, document metadata and opaque revision |
| `stats(requestOptions?)` | Tenant, document/vector counts, capacity and index status |
| `maintainDocumentIndex(requestOptions?)` | Document and vector index maintenance status |
| `query(input, requestOptions?)` | `{ matches: [{ id, text, metadata, score }] }` |
| `queryHistory(request, requestOptions?)` | Retained journal bounds, records, passages or revision intervals |

`DocumentInput` contains `id`, optional `text`, `vector`, and `metadata`. Import ownership also supports `importIdentity` and `importAdoptLegacy`, with the server's matching metadata stamp requirement. A vector must match the server's configured dimension. Omitting it requires text and a server configured to embed that text.

```ts
const result = await warm.query({
  queryVector: embedding,
  topK: 3,
  filter: { project: 'notes' },
  index: 'exact',
})
```

`QueryInput` also supports `query`, `today`, `documentIds`, and `ef`. Text queries require the server's optional model stages; this package supplies no models. The SDK maps public `queryVector`, `topK`, and `documentIds` to the core API's `query_vector`, `top_k`, and `document_ids` fields. Default `topK` is 3. The server controls dimension, quotas, configured maximum results, and available query modes.

IDs are encoded as a single path segment. The dot-only document IDs `.` and `..` cannot be addressed safely by Fetch URLs and are rejected by path-based methods; memory methods carry IDs in JSON and preserve them.

Retained journal history requires warm-server 0.8.0. Start with `queryHistory({ kind: 'bounds' })` and pass a returned position to a document, search, vector or revision request. Compaction invalidates earlier generations. [HTTP history contract](https://github.com/writerslogic/warm/blob/main/docs/server/index.md#retained-history).

## Temporal memory

| Method on `warm.memory` | Result |
|---|---|
| `capabilities(contractVersion = 1, requestOptions?)` | Negotiated memory capabilities |
| `remember(text, options?)` | One `Remembered` record |
| `rememberMany(facts, requestOptions?)` | Atomic batch of `Remembered` records |
| `recall(query, options?)` | Ranked `Recalled[]` |
| `explain(query, id, options?)` | Retrieval and temporal `Explanation` |
| `get(id, requestOptions?)` | `FactRecord` or `null` |
| `history(id, requestOptions?)` | Supersession chain as `FactRecord[]` |
| `forget(scope, options?)` | `ForgetReport` |
| `applyForgetting(options?)` | Configured forgetting policy's report |
| `consolidate(options?)` | Configured consolidation policy's report |

Remember options include `id`, `eventTime`, `validFrom`, `validTo`, `subject`, `supersedes`, `entities`, `metadata`, `embedding`, and `sourceUri`. Times are signed Unix milliseconds represented by safe integer numbers. `Date` and string timestamps are not accepted. A supplied validity interval must have `validFrom < validTo`.

Recall/explain options include `k`, `asOf`, `knownAt`, `history` (`current`, `all`, `historical`), `subject`, `entities`, `filter`, `embedding`, `lexicalWeight`, `semanticWeight`, `minSemanticScore`, `fusion` (`blend`, `rrf`), `candidateLimit`, and `explain`. Omitted retrieval settings remain server defaults. Responses retain the wire's camelCase names, explicit `null` values, and omitted optional fields.

```ts
const preview = await warm.memory.forget(
  { kind: 'ids', ids: [saved.id] },
  { dryRun: true },
)
```

Forget scopes are discriminated by `kind`: `ids`, `subject`, `entity`, `ingestedBefore`, `eventBefore`, or `matching`. The time scopes take `time`; matching takes an exact metadata `filter`. Explicit `forget` defaults to `dryRun: false`, `includeChain: false`, and `purge: false`. `applyForgetting` defaults to a dry run. `consolidate` defaults to `dryRun: true` and `allowDestructive: false`. Policies execute on the server; the default policies select no destructive work.

## Validation and errors

Inputs must be finite JSON: cyclic values, bigint, accessors, sparse arrays, and non-JSON object instances are rejected before sending. IDs, text, metadata, vectors, counts, times, and enumerated options are validated against their applicable contracts. Request and decoded response bodies are limited to 16 MiB, with a 64-level JSON nesting limit. Text and individual metadata are limited to 64 KiB; batches to 4096 entries. The server may impose lower deployment-specific limits.

Local invalid inputs throw `TypeError` or `RangeError`. `WarmError` carries `code`, `status` (also `statusCode`), and optional `requestId`. HTTP errors retain bounded, sanitized structured server messages; raw HTML, request credentials, and underlying network exception contents are not attached. Transport codes include `aborted`, `timeout`, `network_error`, `redirect_error`, `invalid_response`, `request_too_large`, and `response_too_large`. Successful responses are checked against their documented shapes. A timeout or lost response does not prove a mutation was rolled back.

## Optional embedded engine

Applications that need a local native store can install the separate `warm-memory` package explicitly. It has its own engine version and bundles prebuilt binaries for eight platforms. It is not a dependency or optional dependency of this HTTP client:

```sh
npm install warm-memory@0.8.0
```

Check the [available native package versions](https://www.npmjs.com/package/warm-memory?activeTab=versions).

See the [embedded engine package](https://www.npmjs.com/package/warm-memory) for its distinct API and supported platforms.
