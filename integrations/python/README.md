# warm-integrations

Adapters that put WARM behind the memory, vector-store and retriever interfaces of Python agent and RAG frameworks, over the `warm-server` HTTP service or a store opened in your process.

<!-- warm-packages:start -->
## WARM packages

| Registry | Package | Use it for |
|---|---|---|
| npm | [`warm-memory`](https://www.npmjs.com/package/warm-memory) | Native engine for Node.js: local document search and vector-symbolic memory, in process, with LangChain.js, Mastra, OpenAI Agents and Vercel AI SDK adapters as subpath exports |
| npm | [`warm-sdk`](https://www.npmjs.com/package/warm-sdk) | HTTP client for a running WARM service |
| npm | [`warm-mcp`](https://www.npmjs.com/package/warm-mcp) | MCP server launcher: persistent local memory for MCP clients |
| npm | [`@writerslogic/warm-claude-tool`](https://www.npmjs.com/package/@writerslogic/warm-claude-tool) | Backend for Anthropic's client-side memory tool (`memory_20250818`) |
| PyPI | [`warm-python`](https://pypi.org/project/warm-python/) | Native engine for Python: local document search, the memory API and vector search, in process |
| PyPI | [`warm-models`](https://pypi.org/project/warm-models/) | Offline embedding model pack for `warm-python` |
| PyPI | [`warm-sdk`](https://pypi.org/project/warm-sdk/) | HTTP client and agent-framework adapters for a running WARM service |
| PyPI | **[`warm-integrations`](https://pypi.org/project/warm-integrations/)** (this package) | Agent and RAG framework adapters for Python |
| PyPI | [`warm-mcp`](https://pypi.org/project/warm-mcp/) | MCP server launcher for Python environments |
| PyPI | [`warm-claude-tool`](https://pypi.org/project/warm-claude-tool/) | Backend for Anthropic's client-side memory tool (`memory_20250818`) |
| crates.io | [`warm-rust`](https://crates.io/crates/warm-rust) | The Rust engine and library |

The PyPI project `warm-memory` is an unrelated third-party package. WARM's Node.js engine is the npm package `warm-memory`; its Python binding is `warm-python`.

Removed from npm: `writerslogic-warm` (now `warm-memory`); the unscoped `warm-core`, `warm-langchain`, `warm-mastra`, `warm-openai-agents`, `warm-vercel-ai` and `warm-claude-tool` (now `@writerslogic/<name>`); and the LlamaIndex.TS adapter, `warm-llamaindex` and `@writerslogic/warm-llamaindex`, whose host project is archived. From 0.8.0 the JavaScript framework adapters are subpaths of `warm-memory` (`warm-memory/core`, `/langchain`, `/mastra`, `/openai-agents`, `/vercel-ai`); `@writerslogic/warm-core` and the scoped adapter packages are no longer released.
<!-- warm-packages:end -->

## Install

Framework dependency trees conflict: install exactly one extra per environment.

```sh
pip install "warm-integrations[langchain]"   # or another extra from the table
warm-server --input-dim 384                               # the vector length your embeddings produce
```

## Quickstart

<!-- quickstart-check: python langchain -->
```python
from langchain_core.documents import Document
from writerslogic_warm_integrations.core import HashingEmbedder
from writerslogic_warm_integrations.langchain import EmbedderAsLangChain, WarmVectorStore

store = WarmVectorStore(EmbedderAsLangChain(HashingEmbedder(384)), url="http://127.0.0.1:8080", api_key="dev", tenant_id="acme", collection="docs")
store.add_documents([Document(page_content="Rust has ownership and borrowing.", metadata={"topic": "code"})], ids=["rust"])
print(store.similarity_search("borrowing", k=4, filter={"topic": "code"}))
```

Run `warm-server --no-auth --input-dim 384` (or set `WARM_API_KEY=dev` and pass `api_key="dev"`) first. `HashingEmbedder` is lexical and offline; pass a real embedding model for semantic search. One runnable offline example per adapter is in `examples/`.

### Without a server

Install `warm-python` (newer than 0.8.3) and pass a directory as the URL. One process can use the store at a time; see [in process](../../docs/integrations.md#in-process-without-a-server).

```python
store = WarmVectorStore(EmbedderAsLangChain(HashingEmbedder(384)), url="file:./warm-data", collection="docs")
```

## Options

Every adapter accepts the same WARM settings as keyword arguments or `config=WarmConfig(...)`:

| Name | Type | Default | Meaning |
|---|---|---|---|
| `url`, `api_key`, `timeout`, `transport` | str, str, float, httpx transport | local server | Connection to `warm-server`, or `url="file:./dir"` for a store in this process |
| `tenant_id` | str | default tenant | Separate store per tenant |
| `collection` | str | none | Namespace inside a tenant |
| `embedder` / the framework's embeddings | `Embedder` | `HashingEmbedder(input_dim or 384)` | Encoder; `text_queries=True` lets a model-enabled server embed text |
| `max_fetch` | int | 100 | Result ceiling; match the server's `--max-top-k` |
| `overfetch` | int | 5 | Accepted for compatibility |

## Adapters

| Extra | Host (tested version) | Page |
|---|---|---|
| `langchain` | langchain-core 1.6.12 | [LangChain](../../docs/integrations.md) |
| `langgraph` | langgraph 1.2.16 | [LangGraph](../../docs/integrations.md) |
| `llamaindex` | llama-index-core 0.14.25 | [LlamaIndex](../../docs/integrations.md) |
| `haystack` | haystack-ai 3.4.0 | [Haystack](../../docs/integrations.md) |
| `dspy` | dspy 3.4.1, 3.5.0 | [DSPy](../../docs/integrations.md) |
| `openai-agents` | openai-agents 0.24.0 | [OpenAI Agents](../../docs/integrations.md) |
| `pydantic-ai` | pydantic-ai-slim 2.58.0 | [Pydantic AI](../../docs/integrations.md) |
| `smolagents` | smolagents 1.26.0 | [smolagents](../../docs/integrations.md) |
| `litellm` | litellm 1.103.10 | [LiteLLM](../../docs/integrations.md) |
| `crewai` | crewai 1.15.28 | [CrewAI](../../docs/integrations.md) |
| `autogen` | autogen 0.7.5 | [AutoGen](../../docs/integrations.md) |
| `ag2` | ag2 1.1.2 | [AutoGen and AG2](../../docs/integrations.md) |
| `semantic-kernel` | semantic-kernel 1.45.0 | [Semantic Kernel](../../docs/integrations.md) |
| `mem0` | mem0ai 2.2.1 | [mem0](../../docs/integrations.md) |
| `letta` | letta-client 1.12.1 | [Letta](../../docs/integrations.md) |
| `google-adk` | google-adk 2.17.1 | [Google ADK](../../docs/integrations.md) |
| `agno` | agno 3.3.5 | [Agno](../../docs/integrations.md) |
| `strands` | strands-agents 1.70.0, 1.71.0 | [Strands Agents](../../docs/integrations.md) |

## Compatibility

Python 3.11+ (tested 3.12), `warm-sdk` >= 0.1.3, `warm-server` of the same WARM release. Tests: `./run-matrix.sh [extra ...]` with `WARM_ENGINE_WHEEL` set to a `warm-python` wheel (`uvx maturin build --out dist` at the repository root), `WARM_SERVER_BIN` set to a `warm-server` binary, or both. Each extra gets its own environment.

## Reference

[Integrations overview](../../docs/integrations.md), [verification matrix and shared limits](../../docs/integrations.md).
