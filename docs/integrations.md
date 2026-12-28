# Integrations

Adapters that put WARM behind the interfaces of agent frameworks, editors and Claude, the language
bindings, and the importers. Source and per-package READMEs are under
[`integrations/`](https://github.com/writerslogic/warm/tree/main/integrations) and
[`bindings/`](https://github.com/writerslogic/warm/tree/main/bindings). To write one, see
[Add an adapter](reference/adding-an-adapter.md). "Tested" means the adapter's
test suite passes against the listed host version; it is not a claim about other versions.

Python frameworks reach `warm-server` through `warm-sdk`, or open a store [in process](#in-process-without-a-server); JavaScript frameworks run the native
engine in process; editors and the Claude memory tool speak MCP to `warm-mcp`. Install one Python
framework extra per environment, because their dependency trees conflict:
`pip install "warm-integrations[<extra>]"`.

## Python frameworks

Python 3.11+ (tested on 3.12), `warm-sdk` >= 0.1.3.

### In process, without a server

Give any Python adapter a `file:` URL and it opens a store in your process:

```sh
pip install "warm-integrations[langchain]" warm-python   # warm-python 0.9.0 or later
```

```python
store = WarmVectorStore(embeddings, url="file:./warm-data", collection="docs")
```

`file:./relative`, `file:~/home` and `file:///absolute` all work, and each `tenant_id` gets its own
store in that directory. The differences from `warm-server`:

- One process at a time. Backends in the same process share the store; a second process gets
  `WarmError` with code `store_locked`. Use `warm-server` when several processes need it.
- `api_key` is unused, and `text_queries` is rejected: your `embedder` encodes the text.
- The first use fixes the vector length; opening the store with another one is refused.
- A delete is permanent for readers at once, but the deleted text stays in the store's files until
  the engine next compacts them. `warm-server` also schedules an erasing pass.

### Adapters

| Adapter | Host and tested version | Install extra | Status |
|---|---|---|---|
| LangChain | langchain-core 1.6.12 | `langchain` | tested |
| LangGraph | langgraph 1.2.16 | `langgraph` | tested; LangGraph's beta transcripts are not supported |
| LlamaIndex | llama-index-core 0.14.25 | `llamaindex` | tested |
| Haystack | haystack-ai 3.4.0 | `haystack` | tested |
| DSPy | dspy 3.4.1 and 3.5.0 | `dspy` | tested |
| OpenAI Agents | openai-agents 0.24.0 | `openai-agents` | tested |
| Pydantic AI | pydantic-ai-slim 2.58.0 | `pydantic-ai` | tested |
| smolagents | smolagents 1.26.0 | `smolagents` | tested |
| LiteLLM | litellm 1.103.10 | `litellm` | tested |
| CrewAI | crewai 1.15.28 | `crewai` | tested |
| AutoGen | autogen 0.7.5 | `autogen` | tested |
| AG2 | ag2 1.1.2 | `ag2` | tested (tools only) |
| Semantic Kernel | semantic-kernel 1.45.0 | `semantic-kernel` | tested |
| mem0 | mem0ai 2.2.1 | `mem0` | tested (shim) |
| Letta | letta-client 1.12.1 | `letta` | tested (no live Letta server) |
| Google ADK | google-adk 2.17.1 | `google-adk` | tested (memory service) |
| Agno | agno 3.3.5 | `agno` | tested (vector database) |
| Strands Agents | strands-agents 1.70.0, 1.71.0 | `strands` | tested (memory store) |

## JavaScript and TypeScript

Native engine in process; Node 20 or newer, `warm-memory` >= 0.8.0, which ships each adapter as a subpath export. Install the framework beside it; each is an optional peer.
Standalone examples of the embedded `WarmMemorySystem` surface (search, triplets, sequences,
analogies, external embeddings) are listed in [examples/README.md](https://github.com/writerslogic/warm/blob/main/examples/README.md).

| Adapter | Host and tested version | Package | Status |
|---|---|---|---|
| Core | none | `warm-memory/core` | tested |
| LangChain.js | @langchain/core 1.2.19 | `warm-memory/langchain` | tested |
| LangGraph.js | @langchain/langgraph 1.8.2 | `warm-memory/langgraph` | tested (checkpointer, long-term store) |
| Mastra | @mastra/core 1.78.0 | `warm-memory/mastra` | tested (vector store, conversation storage) |
| OpenAI Agents JS | @openai/agents 0.20.0 | `warm-memory/openai-agents` | tested |
| Vercel AI SDK | ai 7.0.146 | `warm-memory/vercel-ai` | tested |

## Agent memory plugins

Native engine inside the agent's own process, with no server. Each keeps encrypted stores under the
agent's home directory and has a tool that erases a memory from disk.

| Plugin | Host and tested version | Source | Status |
|---|---|---|---|
| Hermes Agent | hermes-agent at `e23e0ff`, needs 1.1.0 | `integrations/hermes` | tested; install from the repository |
| OpenClaw | openclaw 2026.12.21 | `integrations/js/packages/openclaw` | tested; ships inside `warm-memory` from 0.9.0 |

## MCP, editors and Claude

All of these speak to `warm-mcp`.

| Adapter | Host | Install | Status |
|---|---|---|---|
| warm-mcp launcher | any MCP client | `npx -y warm-mcp` or `uvx warm-mcp` | tested |
| Claude memory tool | Anthropic `memory_20250818` (Python, TypeScript) | `pip install warm-claude-tool` or `npm install @writerslogic/warm-claude-tool` | tested |
| Claude Code | plugin | `claude plugin install` from the repo marketplace | plugin validated, headless session run |
| Claude Agent SDK | claude-agent-sdk 0.2.205 (Python) | [guide](#claude-agent-sdk) | connection and tools tested, no model session |
| Codex CLI | 0.163.0 | `codex mcp add` | CLI verified, no model session |
| Gemini CLI | 0.64.0 | `gemini mcp add` or extension | CLI verified, no model session |
| VS Code | 1.141.0 | `code --add-mcp` | config verified |
| Cursor, Windsurf, Zed, Cline, Continue, Claude Desktop | current docs | copy the config from `integrations/editors/<host>/` | config-validated only |

### Claude Agent SDK

The SDK starts `warm-mcp` for you, so an agent needs only options:

```python
ClaudeAgentOptions(
    mcp_servers={
        "warm": {"command": "uvx", "args": ["warm-mcp", "--data-dir", "/var/lib/my-agent", "--namespace", user_id]}
    },
    allowed_tools=["mcp__warm__*"],
)
```

In TypeScript the options are `mcpServers` and `allowedTools`, with the same values.

- `--namespace` gives each user a separate store: 1 to 64 characters of `[a-z0-9_-]`.
- `allowed_tools` approves the memory tools in advance. Without it each call waits for permission.
- `--tools remember,recall,forget` offers only those tools. `--read-only` removes the ones that write.
- Tell the agent when to use its memory in `system_prompt`: recall before answering, remember lasting
  facts.
- The SDK also has Claude Code's own auto memory, on by default. Set
  `env={"CLAUDE_CODE_DISABLE_AUTO_MEMORY": "1"}` to keep memories in WARM only.

[`integrations/claude-agent-sdk/memory_agent.py`](https://github.com/writerslogic/warm/blob/main/integrations/claude-agent-sdk/memory_agent.py)
is a complete agent that remembers its user between runs.

## Language bindings

| Binding | Source | Status |
|---|---|---|
| Rust | `warm-rust` on crates.io | published |
| Embedded Node | `warm-memory` on npm | published with prebuilt native bindings for eight platforms |
| JavaScript and TypeScript client | `warm-sdk` on npm, `bindings/js/warm-sdk` | published; needs `warm-server` |
| Python client | `warm-sdk` on PyPI, `bindings/python/warm-sdk` | published; needs `warm-server` |
| Python native | `warm-python` on PyPI | published; in-process `Warm` class from 0.7.0 |
| C | `bindings/c` | stable ABI (`hms1_*`); local build |
| Go, Java, .NET | `bindings/go`, `bindings/java`, `bindings/dotnet` | wrappers over the C ABI; local build |
| Swift, Kotlin | `bindings/swift`, `bindings/kotlin` (UniFFI) | experimental; local build |
| WebAssembly | `bindings/wasm` | experimental; local build |

## Importers

`warm-import` (installed with `warm-sdk[import-<source>]`) copies records from another store into a
`warm-server`. It streams, resumes from a checkpoint, is idempotent, and ends with a fidelity
report. Start with `--dry-run`; `warm-import list` prints the sources and
`warm-import <source> --help` lists each source's options and credential variable.

```sh
uv add 'warm-sdk[import-chroma]'
export WARM_API_KEY=...
warm-import chroma --path ./chroma-db --warm-url http://127.0.0.1:8080 --tenant acme --report migration.json
```

Vector handling is chosen with `--vectors`: `auto` (carry source vectors of the server dimension, encode text otherwise), `carry` (source
vectors verbatim), `reencode` (use the server's model), `project` (seeded random projection to the
server dimension) or `none` (text only).

| Kind | Sources |
|---|---|
| Vector databases | Chroma, Qdrant, Pinecone, Weaviate, Milvus, pgvector, Redis, MongoDB, LanceDB, Vespa |
| Search engines | Elasticsearch, OpenSearch |
| Indexes and files | FAISS, hnswlib, Annoy, sqlite-vec, plain files, Markdown |
| Frameworks and memory systems | LangChain, LlamaIndex, mem0, Letta, Zep, OpenAI vector store |

Other migrations: the `vectra` selector in the embedded Node package reads a Vectra index
(`vectra.d.ts`), and `integrations/organizational-knowledge` imports curated multi-application
documents.
