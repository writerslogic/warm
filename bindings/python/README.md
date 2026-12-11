<a href="https://writerslogic.com/warm/"><img src="https://raw.githubusercontent.com/writerslogic/warm/main/assets/logo/warm-logo.png" alt="WARM logo" width="96" align="left"></a>

# WARM for Python

Native Python bindings for WARM's vector search and vector-symbolic algebra.

[Website](https://writerslogic.com/warm/) · [Documentation](https://writerslogic.com/warm/docs/) · [Source](https://github.com/writerslogic/warm) · [License](https://github.com/writerslogic/warm/blob/main/LICENSE)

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
| PyPI | **[`warm-python`](https://pypi.org/project/warm-python/)** (this package) | Native Python bindings: vector search and vector-symbolic algebra |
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

Python 3.9 or newer is required. Install the native binding; NumPy (`>=1.26`, which the vector-index API needs) is installed with it:

```sh
uv init   # only outside an existing uv project
uv add warm-python
```

The distribution is named `warm-python`; the import is `writerslogic_warm`.

For the pinned default embedding model with no first-use download, install
`warm-python[embed]`. That extra adds the separate
[`warm-models`](https://pypi.org/project/warm-models/) wheel.

## Vector search

`VectorIndex` builds an approximate nearest-neighbor index over vectors you supply. It supports
angular, Euclidean, and inner-product search. The returned IDs are row numbers in the input matrix.

```python
import numpy as np
from writerslogic_warm import VectorIndex

vectors = np.random.default_rng(7).normal(size=(128, 32)).astype(np.float32)
index = VectorIndex("angular", degree=16, build_ef=64)
index.fit(vectors)
index.set_query_arguments(ef=64, rerank=32)
matches = index.query(vectors[0], 5)
print(matches.tolist())
```

The binding also provides `UpdatableIndex` for inserts and deletes, `FilteredIndex` for restricted
searches, and `SparseIndex` for sparse vectors.

`index.save(path)` persists a `VectorIndex`; `index.load(path)` reads it into private memory.
Use the same metric and `direct_ip` setting when loading. On Linux, source builds after
`4299b539` also support `index.load(path, shared=True)` for an immutable memfd snapshot.
The loader requires `F_SEAL_WRITE`, `F_SEAL_SHRINK` and `F_SEAL_GROW`; ordinary files and
`F_SEAL_FUTURE_WRITE` alone are rejected. Each worker must open the **same snapshot inode**
to share physical pages. A loaded mapping remains valid after its publishing descriptor closes.
The normal private-memory load remains the default on every platform.

This option is not in the older wheel used by the VectorDBBench entry.

With the `[embed]` extra, the pinned default text embedding model is available offline:

```python
from writerslogic_warm import Embedder

embedder = Embedder(offline=True)
print(len(embedder.embed_query("Where is my note?")))
```

## Phase-vector algebra

`PhaseHVec` supports deterministic phase-vector binding, unbinding, bundling, and similarity.

```python
from writerslogic_warm import PhaseHVec

key = PhaseHVec.random(1024, 64, seed=1)
value = PhaseHVec.random(1024, 64, seed=2)
stored = key.bind(value)
assert stored.unbind(key).phases() == value.phases()
```

`resonator_factorize` searches codebooks for factors of a bound phase vector.

Phase vectors in bundles and factor codebooks must match the composite's dimension and
resolution. Invalid shapes and resource limits raise `ValueError`. Empty factor codebooks
are rejected; an empty list of factors returns `[]`. Zero dimensions and zero iterations
retain the Rust API's behavior.

The Python boundary admits at most 65,536 dimensions, 65,536 input vectors, and 4,194,304
total phase elements per operation. Resonators additionally allow at most 64 factors,
1,000 iterations, and 100,000,000 estimated component visits, computed as
`(3 * entries + factors**2) * max(dimensions, 1) * (iterations + 1)` before cloning codebooks
or allocating the resonator index.

## Document search and memory

`Warm` is the in-process engine: a persistent store with hybrid BM25 and exact-cosine document
search, the memory API and vector search. Requests and results are dicts and lists with the
camelCase fields of the Node binding. One process may write a store at a time.

`Warm` ships in `warm-python` 0.7.3 and later; the earlier 0.6.8 wheel does not have it.

```python
from writerslogic_warm import Warm

store = Warm(16384, "./warm-data")
store.memorize_document({"id": "a", "text": "The harbor opens at six in the morning."})
print(store.search_documents("when does the harbor open", {"k": 3})[0]["documentId"])

store.remember({"text": "Ada prefers tea", "subject": "ada"})
print(store.recall("what does Ada drink")["results"][0]["text"])
```

### Hybrid recall

Recall is lexical (BM25) until the store has vectors. Give it vectors one of two ways and
`recall` blends BM25 with exact cosine by default:

```python
from writerslogic_warm import Embedder, Warm

# The engine embeds facts and queries itself (local embedding model).
store = Warm(16384, "./warm-data", embedder=Embedder())
store.remember({"text": "Ada prefers tea", "subject": "ada"})
store.recall("what does Ada drink")                       # hybrid

# Or supply the vectors: declare the space, then pass `embedding` on remember and recall.
vector = query_vector = [1.0] * 384   # your model's output
store = Warm(16384, "./warm-ext", embedding_dimensions=384)
store.remember({"text": "Ada prefers tea", "embedding": vector})
store.recall("what does Ada drink", {"embedding": query_vector})
```

`embedding` takes a list or a numpy array of exactly the store's dimensions with finite values
and not all zeros; anything else is a `ValueError` naming the problem. A recall with no
`embedding` on a store with no embedder ranks lexically, bit-for-bit as before.
`{"semanticWeight": 0}` forces lexical ranking on a store that has vectors, and
`{"fusion": "rrf"}` selects reciprocal-rank fusion instead of the default blend. A store is
reopened with the same `embedder` or `embedding_dimensions`.

`memorize_vector(id, vector)` and `query_vector(vector, k)` use the vertex graph index;
`query_vector` returns `(id, cosine)` pairs.

## One writer, many readers

A store has one writer at a time. `Warm(...)` is the writer: a second one fails at open with
`StoreLockedError` naming the holder. `Warm.open_read_only(...)` takes no lock, so a reader
runs beside the writer without copying the store, sees only what the writer committed, and
moves to newer commits on `refresh()` (False when nothing changed; it reads only the new
commits). Mutations on a reader raise
`ReadOnlyError`; `close()` (or `with Warm(...) as store:`) flushes, releases the lock and is
safe to repeat; later calls raise `StoreClosedError`. A write whose data is durable but whose
follow-up failed raises a `ValueError` starting `[mutation_committed]` (`[mutation_uncertain]`
when the outcome is unknown); reopen or reconcile instead of retrying it. A query over its limits
starts `[resource_limit]`.

```python
with hm.Warm(1024, "./store") as writer:
    writer.memorize_document({"id": "a", "text": "committed"})
    reader = hm.Warm.open_read_only(1024, "./store")
    writer.memorize_document({"id": "b", "text": "newer"})
    reader.refresh()  # True: the reader now sees "b"
```

The consistency guarantee, the cost of a reader, the erasure bound and the Windows differences are in
[one writer, many readers](https://github.com/writerslogic/warm/blob/main/docs/reference/concurrency.md).

## Choosing the right Python package

This native binding runs the engine in your Python process: document search, the memory API,
vector search and phase-vector operations. For an HTTP client to `warm-server`, use
[`warm-sdk`](https://pypi.org/project/warm-sdk/).
