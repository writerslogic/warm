# warm-claude-tool (Python)

Backs Anthropic's client-side memory tool (`memory_20250818`) with WARM: Claude's `/memories` directory is stored in a `warm-mcp` server and every file is searchable by meaning.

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
| npm | [`@writerslogic/warm-vercel-ai`](https://www.npmjs.com/package/@writerslogic/warm-vercel-ai) | Vercel AI SDK adapter |
| npm | [`@writerslogic/warm-claude-tool`](https://www.npmjs.com/package/@writerslogic/warm-claude-tool) | Backend for Anthropic's client-side memory tool (`memory_20250818`) |
| PyPI | [`warm-python`](https://pypi.org/project/warm-python/) | Native Python bindings: vector search and vector-symbolic algebra |
| PyPI | [`warm-models`](https://pypi.org/project/warm-models/) | Offline embedding model pack for `warm-python` |
| PyPI | [`warm-sdk`](https://pypi.org/project/warm-sdk/) | HTTP client and agent-framework adapters for a running WARM service |
| PyPI | [`warm-integrations`](https://pypi.org/project/warm-integrations/) | Agent and RAG framework adapters for Python |
| PyPI | [`warm-mcp`](https://pypi.org/project/warm-mcp/) | MCP server launcher for Python environments |
| PyPI | **[`warm-claude-tool`](https://pypi.org/project/warm-claude-tool/)** (this package) | Backend for Anthropic's client-side memory tool (`memory_20250818`) |
| crates.io | [`warm-rust`](https://crates.io/crates/warm-rust) | The Rust engine and library |

The PyPI project `warm-memory` is an unrelated third-party package. WARM's Node.js engine is the npm package `warm-memory`; its Python binding is `warm-python`.

Renamed, deprecated and no longer released: `writerslogic-warm` (now `warm-memory`), and the unscoped npm `warm-core`, `warm-langchain`, `warm-llamaindex`, `warm-mastra`, `warm-openai-agents`, `warm-vercel-ai` and `warm-claude-tool` (now `@writerslogic/<name>`).
<!-- warm-packages:end -->

## Install

```sh
pip install warm-claude-tool   # plus a warm-mcp binary: npx -y warm-mcp, or uvx warm-mcp
```

## Quickstart

<!-- quickstart-check: skip: requires API key (ANTHROPIC_API_KEY) -->
```python
import anthropic
from warm_memory_tool import WarmMemoryToolSync

client = anthropic.Anthropic()
with WarmMemoryToolSync.connect(command="warm-mcp") as memory:   # or url="http://127.0.0.1:8765/mcp"
    runner = client.beta.messages.tool_runner(
        model="claude-sonnet-5-5",
        max_tokens=1024,
        messages=[{"role": "user", "content": "Remember that Acme Corp prefers email follow-ups."}],
        tools=[memory, memory.recall_tool()],
    )
    print(runner.until_done().content)
```

Needs `ANTHROPIC_API_KEY`, so it is not run by the docs check; the tool itself is tested offline against a real `warm-mcp` in `tests/`.

## Options

`WarmMemoryTool` (async, `BetaAsyncAbstractMemoryTool`) and `WarmMemoryToolSync` (`BetaAbstractMemoryTool`) take the same arguments to `connect(...)`.

| Name | Type | Default | Meaning |
|---|---|---|---|
| `command`, `args`, `env` | str, list, dict | none | Start `warm-mcp` over stdio |
| `url`, `token` | str, str | none, `WARM_MCP_TOKEN` | Connect to a shared `warm-mcp --transport http` |
| `namespace` | str | none | One store per user (server needs `--namespace-arg`) |
| `max_view_chars` | int | 16000 | Longest `view` result before paging with `view_range` |
| `edit_retries` | int | 25 | Compare-and-set retries when another writer edits the same file |
| `request_timeout` | float | 60.0 | Seconds per MCP request |

## Compatibility

Python 3.10+, `anthropic` >= 1.16, `mcp` 2.3 to <3, a `warm-mcp` server. Tested on Python 3.12 (31 tests against a real `warm-mcp`).

## Reference

Commands, safety rules and semantic recall: [Anthropic memory tool on WARM](https://github.com/writerslogic/warm/blob/main/docs/integrations.md). TypeScript sibling: [`../typescript`](../typescript/README.md).
