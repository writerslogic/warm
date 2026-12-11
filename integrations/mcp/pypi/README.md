<a href="https://writerslogic.com/warm/"><img src="https://raw.githubusercontent.com/writerslogic/warm/main/assets/logo/warm-logo.png" alt="WARM logo" width="96" align="left"></a>

# WARM MCP

<!-- mcp-name: io.github.writerslogic/warm-mcp -->

Persistent local memory for AI agents through the Model Context Protocol. The server stores memories on your machine and supports stdio and streamable HTTP transports.

[Website](https://writerslogic.com/warm/) · [Documentation](https://writerslogic.com/warm/docs/latest/integrations/mcp/) · [Source](https://github.com/writerslogic/warm) · [License](https://github.com/writerslogic/warm/blob/main/LICENSE)

<br clear="left">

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
| PyPI | **[`warm-mcp`](https://pypi.org/project/warm-mcp/)** (this package) | MCP server launcher for Python environments |
| PyPI | [`warm-claude-tool`](https://pypi.org/project/warm-claude-tool/) | Backend for Anthropic's client-side memory tool (`memory_20250818`) |
| crates.io | [`warm-rust`](https://crates.io/crates/warm-rust) | The Rust engine and library |

The PyPI project `warm-memory` is an unrelated third-party package. WARM's Node.js engine is the npm package `warm-memory`; its Python binding is `warm-python`.

Renamed, deprecated and no longer released: `writerslogic-warm` (now `warm-memory`), and the unscoped npm `warm-core`, `warm-langchain`, `warm-llamaindex`, `warm-mastra`, `warm-openai-agents`, `warm-vercel-ai` and `warm-claude-tool` (now `@writerslogic/<name>`).
<!-- warm-packages:end -->

## Install

None: the launcher runs on demand. Python 3.9+ is required.

```sh
uvx warm-mcp                      # stdio, for clients that start a local command
uvx warm-mcp --transport http     # shared server at http://127.0.0.1:8765/mcp
```

## Quickstart

Add the server to a client's `mcpServers` (Claude Desktop, Cursor, Windsurf and others):

```json
{
  "mcpServers": {
    "writerslogic-warm": {
      "command": "uvx",
      "args": ["warm-mcp"]
    }
  }
}
```

## Options

| Name | Type | Default | Meaning |
|---|---|---|---|
| `--transport` | `stdio` or `http` | `stdio` | Transport; http serves `http://127.0.0.1:8765/mcp` |
| `WARM_MCP_BINARY` | path | unset | Run your own `warm-mcp` build, no download |
| `WARM_MCP_CACHE_DIR` | path | user cache dir | Where the verified binary is cached |
| `WARM_MCP_RELEASE_BASE` | URL | GitHub release | Download base; plain HTTP is refused except on loopback |
| `WARM_MCP_CHECKSUMS` | path | shipped table | SHA-256 table the download is checked against |

Everything else (`--data-dir`, `--store`, namespaces, encryption, authentication, the tools and resources the server exposes) is `warm-mcp` itself: see the reference.

## Compatibility

Python 3.9+; downloads the `warm-mcp` binary release tagged with the launcher version (`mcp-v<version>`). First run needs network access for the binary download; the server itself runs locally. The same launcher is [available on npm](https://www.npmjs.com/package/writerslogic-warm-mcp).

## Reference

[MCP guide](https://writerslogic.com/warm/docs/latest/integrations/mcp/) (also `docs/integrations.md` in the repository).
