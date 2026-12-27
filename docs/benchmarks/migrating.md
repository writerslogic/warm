# Moving from Chroma or LanceDB

For Python programs that use Chroma's `PersistentClient` or LanceDB on a local disk and want to
know what changes with WARM. WARM's authors wrote this page. Stay where you are if the first
section describes your case.

## When not to move

| If you need | Use |
|---|---|
| Tables larger than memory, or on object storage | LanceDB. WARM loads its vector index into memory |
| SQL, joins, dataframes, or images and video beside the vectors | LanceDB |
| Several processes writing at once | Chroma's or LanceDB's server products, or `warm-server`. An embedded WARM store has one writer and any number of readers |
| Text embedded for you by a hosted model | Chroma or LanceDB. WARM's Python package embeds with a local model, or takes your vectors |
| The most examples, tutorials and integrations | Chroma. WARM is much younger and has far fewer users |
| The shortest index build | LanceDB, narrowly: 14.62 s against WARM's 16.57 s in the test below |

## What you get

- Keyword and vector search in one call, ranked together.
- Encryption at rest, on by default in the published packages.
- Deletion that [rewrites the files](../reference/deletion-semantics.md) before it returns, when you ask for it.
- Facts that change over time: a new fact can replace an old one, and the old one stays in the history.

## Speed and size

250,000 SIFT vectors, 2,000 queries, one machine (GCP n2, 8 vCPU, 16 GB), LanceDB 0.40.0, Chroma 1.5.9.

| | WARM | LanceDB | Chroma |
|---|---|---|---|
| Queries per second at recall@10 of 0.95 | 26,552 | 300 | 1,104 |
| Queries per second at recall@10 of 0.99 | 12,693 | 179 | 903 |
| Index build (s) | 16.57 | 14.62 | 49.21 |
| Memory while serving (MiB) | 130 | 338 | 373 |
| Index size (MiB) | 144.0 | 196.4 | 231.3 |

Read these with care. WARM was timed through its native Rust API, LanceDB and Chroma through their
Python packages, so part of the query gap is the language and not the index. The dataset is small
and fits in memory, which is the case LanceDB is not built for. Each build ran three times, too few
for a statistical verdict, so the [full comparison](COMPARISON.md) marks these rows as having none.
It also lists where other libraries beat WARM.

## Copy your data

Your vectors move as they are, so nothing is embedded again. Install both packages:

```sh
pip install warm-python chromadb   # or lancedb
```

```python
def from_chroma(collection, store, batch=500):
    for offset in range(0, collection.count(), batch):
        page = collection.get(limit=batch, offset=offset, include=["documents", "metadatas", "embeddings"])
        rows = zip(page["ids"], page["documents"], page["metadatas"], page["embeddings"])
        store.remember({"facts": [
            {"id": id, "text": text, "metadata": metadata or {}, "embedding": vector}
            for id, text, metadata, vector in rows
        ]})


def from_lancedb(table, store, batch=500):
    for page in table.to_arrow().to_batches(batch):
        store.remember({"facts": [
            {"id": row.pop("id"), "text": row.pop("text"), "embedding": row.pop("vector"), "metadata": row}
            for row in page.to_pylist()
        ]})
```

Open a store with your model's vector size, then copy:

```python
import chromadb
from writerslogic_warm import Warm

collection = chromadb.PersistentClient("./chroma").get_collection("notes")
with Warm(16384, "./warm-data", embedding_dimensions=384) as store:
    from_chroma(collection, store)
```

`from_lancedb` assumes columns named `id`, `text` and `vector`, and keeps the others as metadata.
Every record needs text of up to 65,536 bytes. Similarity is cosine: rankings change if your
collection used Euclidean distance or an inner product over vectors of different lengths. Running
the copy again does not duplicate records with the same ids.

For a large store, or one that goes into `warm-server`, `warm-import` streams, resumes after an
interruption and reports what it copied. See [importers](../integrations.md#importers).

## The same calls

| Chroma | LanceDB | WARM |
|---|---|---|
| `collection.add(...)` | `table.add([...])` | `store.remember({"facts": [...]})` |
| `collection.query(query_embeddings=[v], n_results=5)` | `table.search(v).limit(5)` | `store.recall("text", {"embedding": v, "k": 5})` |
| `where={"kind": "fact"}` | `.where("kind = 'fact'")` | `{"filter": {"kind": "fact"}}` |
| `collection.delete(ids=["a"])` | `table.delete("id = 'a'")` | `store.forget({"scope": {"kind": "ids", "ids": ["a"]}, "synchronous": True})` |

`recall` ranks by keyword and by vector. For vectors alone, set `"lexicalWeight": 0`. WARM's filters
match exact values and `$in` lists; Chroma's and LanceDB's also take ranges and boolean expressions.
