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

### Experimental evidence selection

Use `search_evidence` to search a snapshot and pack exact source excerpts into a context.
Pass the receiving application's tokenizer so the cap includes both excerpts and source headings.
For a pipeline with its own candidate acquisition, pass up to six ranked WARM hits to
`select_evidence`. The English relation cues can keep complementary mentions from separate
sources together.

```python
import tiktoken
from writerslogic_warm import Warm, search_evidence

encoding = tiktoken.get_encoding("o200k_base")
with Warm.open_read_only(16384, "./warm-data") as snapshot:
    evidence = search_evidence(
        snapshot,
        "When does the harbor open?",
        count_tokens=lambda text: len(encoding.encode_ordinary(text)),
        max_tokens=256,
    )
    print(evidence.context)
```

Each excerpt carries its document ID, version, source URI and absolute UTF-8 byte range.
Excerpts from overlapping chunks of one revision share a heading and are delivered once.
`Warm.read_document_chunk(document_id, index)` returns the retained chunk and its revision
for checking a citation. Read the same snapshot when verifying it. If your source format
provides passage boundaries, `select_evidence` accepts their chunk-relative byte ranges.

`search_evidence` can follow a name cited in an acquired source with a targeted lexical
query. Supply `title_index` for exact title lookup. Its keys are normalized lowercase title
words separated by spaces and its values are lists of document IDs. The planner checks the
current retained title before using a lookup. Scoped title lookups use native filtered
searches and intersect the title's IDs with the caller's allowed IDs.
Requests with a minimum semantic score use the ranked search path.
`acquire_evidence_candidates` exposes the selected hits and reports the store revision,
search calls, materializations, materialized document IDs, source bytes and verified bridges.
It also reports the exact-title anchors and whether a verified bridge ended acquisition early.
For a title match in a multi-chunk document, the planner can look for a closer passage within
that document and keep the opening chunk when it supports other terms from the question.
When the leading passages name no target, the planner can look for the requested relation
in later retained passages of the same title match.
Each request can use up to
five searches with 64 ranked candidates per search and 12 text materializations. Use
`Warm.revision()` to compare a result's snapshot with the current handle. An intervening
write or refresh during acquisition makes the call fail with a retryable revision error.

For stored passage boundaries, use the document metadata field `evidenceRanges` with
ordered, nonoverlapping pairs of absolute UTF-8 byte offsets. Supply up to 4,096 ranges
per document. Excerpts must fit within a retained chunk. Question relevance selects among
the ranges when more than 32 excerpts fit in a chunk.

Specify `as_of` in Unix seconds to check the optional `validFrom` and `validUntil`
metadata on candidate hits. The start is inclusive and the end is exclusive.
An `observationKey` shared by two sources lets the selector surface both sides of a
correction or opposing statements. Read the store's retained history when you need an
earlier stored revision. The selector accepts up to 32 ranges and 256 KiB per candidate.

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

The knowledge-graph calls match the Node binding. A store opened with `meaning_enabled=True`
keeps triplets: `memorize_triplet(id, head, relation, tail)`, `query_triplet(head, relation, k)`
for exact matches, and `structural_query(known_subjects, known_relations, target_role)` for
role-aware association. `find_analogy(a, b, c, k=5)` ranks stored vectors. The relation graph
(`add_relation`, `remove_relation`, `declare_relation_type`, `traverse`, `outgoing_relations`,
`incoming_relations`, `relation_count`) needs no option.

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
