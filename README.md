<img align="left" width="96" alt="WARM logo" src="https://raw.githubusercontent.com/writerslogic/warm/main/assets/logo/warm-logo.png">
<h3>WritersLogic Adaptive Retention &amp; Memory (WARM)</h3>
<strong>Remember, recall, forget, explain.</strong><br>
<em>Local-first memory for agents and apps.</em>
<br clear="left">
<hr>

[![CI](https://img.shields.io/github/actions/workflow/status/writerslogic/warm/ci.yml?branch=main&label=CI)](https://github.com/writerslogic/warm/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/warm-rust)](https://crates.io/crates/warm-rust)
[![npm](https://img.shields.io/npm/v/warm-memory?label=npm)](https://www.npmjs.com/package/warm-memory)
[![PyPI](https://img.shields.io/pypi/v/warm-python)](https://pypi.org/project/warm-python/)
[![OpenSSF Scorecard](https://img.shields.io/ossf-scorecard/github.com/writerslogic/warm)](https://securityscorecards.dev/viewer/?uri=github.com/writerslogic/warm)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/13977/badge)](https://www.bestpractices.dev/projects/13977)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](#license)


[Website](https://writerslogic.com/warm) ·
[Docs](https://writerslogic.com/warm/docs/) ·
[Quickstart](docs/quickstart.md) ·
[Compatibility](docs/security.md#stability-and-compatibility) ·
[Contribute](CONTRIBUTING.md)

---

<br clear="left">

A Rust engine that stores text, vectors and facts
in a directory on your machine and finds them again. It provides stemmed BM25 and exact-cosine hybrid
document search, a graph vector index, a memory API (`remember`, `recall`, `forget`, `explain`) and a
vector-symbolic fact store. Use it inside your application, over HTTP, or from an MCP client. The
library makes no network calls and sends no telemetry. Document search is conventional hybrid
retrieval; the holographic part is the vector-symbolic layer ([concepts](docs/concepts.md)).

Persistent local memory for an MCP client, with no server to run and no account:

```sh
npx -y warm-mcp
```

Configuration for Claude Code, Codex CLI, Gemini CLI, VS Code, Cursor and others is in
[`integrations/editors`](integrations/editors).

The PNG asset signer in [`interop/c2pa`](interop/c2pa) is a
[C2PA conformant generator product](https://spec.c2pa.org/conformance-explorer/?cn=WARM+asset+signing&o=WritersLogic%2C+Inc.)
at Assurance Level 1, assessed on WARM 0.8.2.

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

| You are using | Install |
|---|---|
| Rust | `cargo add warm-rust` (add `--features security` for encrypted stores) |
| Node, embedded engine | `npm install warm-memory` |
| JavaScript or TypeScript, HTTP client | `npm install warm-sdk` |
| Python, embedded engine | `uv pip install warm-python` |
| Python, HTTP client | `uv pip install warm-sdk` |
| HTTP server for the clients | `cargo install --locked --features server,security --bin warm-server warm-rust` |
| MCP client or editor | `npx -y warm-mcp` or `uvx warm-mcp` |

Rust 1.89 or newer builds the crate; `local-models` and `--all-features` need 1.94. Nothing is
enabled by default (`default = []`); the features are listed in the
[API overview](docs/reference/api.md#cargo-features).

## Quickstart

Rust. The crate is `warm-rust`; the library is imported as `writerslogic_warm`.

```rust quickstart-check
use writerslogic_warm::{DocumentInput, SearchOptions, WarmCore};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A store is a directory; it persists there and reopens with the same arguments.
    let dir = std::env::temp_dir().join(format!("warm-quickstart-{}", std::process::id()));
    let warm = WarmCore::new(4096, Some(dir.display().to_string()), None)?;
    warm.memorize_document(DocumentInput {
        id: "backups".into(),
        text: "Restore deleted documents from verified backups.".into(),
        source_uri: Some("operations.md".into()),
        version: Some("1".into()),
        metadata: None,
        chunk_words: None, overlap_words: None, store_text: None, embeddings: None, title_weight: None,
    })?;
    let hits = warm.search_documents("restore backups", &SearchOptions::default())?;
    println!("{} {:?}", hits[0].document_id, hits[0].source_uri);
    drop(warm);
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}
```

Node.js, embedded engine:

```js quickstart-check
const { WarmMemorySystem } = require('warm-memory')
const { DocumentMemory } = require('warm-memory/semantic')

async function main() {
  const dir = require('node:fs').mkdtempSync(require('node:path').join(require('node:os').tmpdir(), 'warm-readme-'))
  const memory = new DocumentMemory(new WarmMemorySystem(4096, dir))
  await memory.memorize({
    id: 'backups', text: 'Restore deleted documents from verified backups.',
    sourceUri: 'operations.md', version: '1', metadata: { project: 'alpha' },
  })
  const [hit] = await memory.search('restore backups', { filter: { project: 'alpha' } })
  console.log(hit.documentId, hit.sourceUri, hit.text)
  await memory.flush()
}
main().catch(error => { console.error(error); process.exit(1) })
```

Python, embedded engine (`uv pip install warm-python`). The engine runs in your process; there is
no server to start:

```python
from writerslogic_warm import Warm

# 4,096-dimension store in ./memory; nothing leaves this machine.
warm = Warm(4096, "./memory")
warm.memorize_document({"id": "backups",
                        "text": "Restore deleted documents from verified backups.",
                        "sourceUri": "operations.md", "version": "1",
                        "metadata": {"project": "alpha"}})
hit = warm.search_documents("restore backups")[0]
print(hit["documentId"], hit["sourceUri"])
```

The [quickstart](docs/quickstart.md) covers the Python and JavaScript HTTP clients for
`warm-server`, MCP and facts that change over time. Runnable versions with a SQLite FTS5 comparison are in
[`examples/quickstart`](examples/quickstart).

## Benchmarks

Results are generated by `./benchmarks/competitive/warm-bench table` from the committed files in
[`benchmarks/results/competitive/`](benchmarks/results/competitive) into
[docs/benchmarks/COMPARISON.md](docs/benchmarks/COMPARISON.md), with every cell indexed to its
source file in [comparison.cells.json](docs/benchmarks/comparison.cells.json). Rows are never
compared across hardware classes, and a win or loss needs a bootstrap interval that excludes
parity. <!-- BENCH-HEADLINE:START -->Two single-machine examples from that table (SIFT-1M, 8-core Ice Lake x86_64 VM, recall@10 at
least 0.95): WARM 17,431 QPS against hnswlib (native C++) 8,072, and p99 78 microseconds against 177.<!-- BENCH-HEADLINE:END --> The same
table records where WARM is behind, for example index size on GloVe-100 and text build memory against
SQLite FTS5. See [benchmarks](docs/benchmarks/index.md) for the protocol and the losses.

In [open-vdbbench](https://github.com/infino-ai/open-vdbbench), which Infino runs and publishes, WARM
0.7.5 has the highest peak throughput at recall of at least 0.95 on both sizes of the 768-dimension
Cohere set: 33,634 QPS at 1M vectors (Infino 7,653) and 6,685 at 10M (Infino 5,664). At 10M Infino is
faster from 20 concurrent clients up
([results](https://github.com/infino-ai/open-vdbbench/blob/6846020c344b4d45597bca570aae97a4e3e84821/data/measured_results.json)).

## Bindings and integrations

| Surface | Package or path |
|---|---|
| Rust | `warm-rust` |
| Embedded Node | `warm-memory` |
| JavaScript and TypeScript client | `warm-sdk` (npm), `bindings/js/warm-sdk` |
| Python client | `warm-sdk` (PyPI), `bindings/python/warm-sdk` |
| Python native | `warm-python` |
| MCP server | `warm-mcp` (npm and PyPI), `integrations/mcp` |
| Python frameworks | LangChain, LangGraph, LlamaIndex, Haystack, DSPy, OpenAI Agents, Pydantic AI, smolagents, LiteLLM, CrewAI, AutoGen, Semantic Kernel, mem0, Letta (`integrations/python`) |
| JavaScript frameworks | LangChain.js, Mastra, OpenAI Agents JS, Vercel AI SDK (`integrations/js`) |
| C, Go, Java, .NET, Swift, Kotlin, WebAssembly | `bindings/` (source builds) |
| Importers | `warm-import` for Chroma, Qdrant, Pinecone, pgvector, FAISS and others |

Details and tested versions: [integrations](docs/integrations.md).

## Documentation

[Quickstart](docs/quickstart.md) ·
[Concepts](docs/concepts.md) ·
[API overview](docs/reference/api.md) ·
[Integrations](docs/integrations.md) ·
[Server](docs/server/index.md) ·
[File format](docs/file-format/index.md) ·
[Benchmarks](docs/benchmarks/index.md) ·
[Security and stability](docs/security.md) ·
[FAQ](docs/reference/faq.md) ·
[Changelog](CHANGELOG.md)

## Limits

- One writer per store; a second writing process fails at open with a lock error naming the holder.
  Any number of read-only readers open the same store beside the writer
  ([one writer, many readers](docs/reference/concurrency.md)).
- Sketches and term counts are not encryption, and `storeText: false` is not a privacy control
  ([security](docs/security.md)).
- Capacity numbers are sweeps over a tested range, not guarantees.
- Benchmarks are single machines; conditions are in each results file.

Report vulnerabilities privately through [SECURITY.md](SECURITY.md).

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) covers setup, the checks CI runs and DCO sign-off
(`git commit -s`, no CLA). See the [Code of Conduct](CODE_OF_CONDUCT.md).

## License

Apache-2.0. See [LICENSE](LICENSE). Use, modify and embed it in open-source or proprietary software, including network services, with no copyleft obligation. The historical [v0.6.1 source](https://github.com/writerslogic/warm/tree/v0.6.1) remains available under its [AGPL-3.0-or-later license](https://github.com/writerslogic/warm/blob/v0.6.1/LICENSE).

## Security

[Report vulnerabilities through the security policy.](SECURITY.md)
