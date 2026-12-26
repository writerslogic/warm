# Operations by language

Every stable operation and its name in each binding. CI fails when one disappears from a binding
that declares it. The table comes from `bindings/parity.json`; update it with
`python3 scripts/ci/binding-parity.py`.

<!-- parity:start -->
| Operation | Node | Python | C | Go | Java | .NET | Swift and Kotlin |
|---|---|---|---|---|---|---|---|
| Open | no (1) | no (2) | `hms1_store_open` | `Open` | `open` | `Open` | `open` |
| Open read-only | `openReadOnly` | `open_read_only` | no (3) | no (3) | no (3) | no (3) | no (4) |
| Close | `close` | `close` | `hms1_store_close` | `Close` | `close` | no (5) | `shutdown` |
| Store documents | `memorizeDocuments` | `memorize_documents` | `hms1_store_ingest` | `Ingest` | `ingest` | `Ingest` | `ingest_batch` |
| Atomic batch | `writeBatch` | `write_batch` | `hms1_store_write` | `Write` | `write` | `Write` | `write_batch` |
| Read the bookmark | `bookmark` | `bookmark` | `hms1_store_bookmark` | `Bookmark` | `bookmark` | `Bookmark` | `bookmark` |
| Search documents | `searchDocuments` | `search_documents` | `hms1_store_search` | `Search` | `search` | `Search` | `search` |
| Delete a document | `deleteDocument` | `delete_document` | `hms1_store_delete` | `Delete` | `delete` | `Delete` | `delete_document` |
| List documents | `listDocuments` | `list_documents` | no (6) | no (6) | no (6) | no (6) | no (7) |
| Flush | `flush` | `flush` | `hms1_store_flush` | `Flush` | `flush` | `Flush` | no (8) |
| Compact | `compact` | `compact` | `hms1_store_compact` | `Compact` | `compact` | `Compact` | `compact` |
| Maintain indexes | `maintainIndices` | `maintain_indices` | `hms1_store_maintain` | `Maintain` | `maintain` | `Maintain` | `train_index` |
| Train the document index | `trainDocumentIndex` | `train_document_index` | no (9) | no (9) | no (9) | no (9) | `train_index` |
| Snapshot | no (10) | no (10) | `hms1_store_snapshot` | `Snapshot` | `snapshot` | `Snapshot` | `snapshot` |
| Storage statistics | `storageHealth` | `storage_health` | `hms1_store_stats` | `Stats` | `stats` | `Stats` | `stats` |
| Index status | `indexStatus` | `index_status` | no (11) | no (11) | no (11) | no (11) | no (11) |
| Security status | `securityStatus` | `security_status` | `hms1_store_security_status` | `SecurityStatus` | `securityStatus` | `SecurityStatus` | no (11) |
| Explain a vector query | `explainQuery` | `explain_query` | no (12) | no (12) | no (12) | no (12) | no (13) |
| Memory API | `memoryCall` | `memory_call` | no (12) | no (12) | no (12) | no (12) | no (13) |
| History | `queryHistory` | `query_history` | no (12) | no (12) | no (12) | no (12) | no (13) |
| Store a vector | `memorizeVector` | `memorize_vector` | no (12) | no (12) | no (12) | no (12) | no (13) |
| Query by vector | `queryVector` | `query_vector` | no (12) | no (12) | no (12) | no (12) | no (13) |
| Store a triplet | `memorizeTriplet` | `memorize_triplet` | no (12) | no (12) | no (12) | no (12) | no (13) |
| Query a triplet | `queryTriplet` | `query_triplet` | no (12) | no (12) | no (12) | no (12) | no (13) |
| Find an analogy | `findAnalogy` | `find_analogy` | no (12) | no (12) | no (12) | no (12) | no (13) |
| Structural query | `structuralQuery` | `structural_query` | no (12) | no (12) | no (12) | no (12) | no (13) |
| Add a relation | `addRelation` | `add_relation` | no (12) | no (12) | no (12) | no (12) | no (13) |
| Traverse relations | `traverse` | `traverse` | no (12) | no (12) | no (12) | no (12) | no (13) |

1. The constructor `new WarmMemorySystem(...)` opens the store.
2. The constructor `Warm(...)` opens the store.
3. A read-only open is not in the C ABI yet.
4. A read-only open is not in the mobile binding yet.
5. `Dispose` closes the store.
6. Listing documents is not in the C ABI yet.
7. Listing documents is not in the mobile binding yet.
8. Every commit is durable when it returns, and `shutdown` closes the store.
9. Indexes train at their configured thresholds; `maintain` trains the ones that are due.
10. Snapshots come from `warm-admin` or `warm-server`, or a copy of the closed store.
11. The store statistics include it.
12. The C ABI and its wrappers cover document storage and search only.
13. The mobile binding covers document storage and search only.
<!-- parity:end -->

`warm-python` also has phase vectors and standalone vector indexes (`PhaseHVec`, `VectorIndex` and
others), which work without a store and have no counterpart in the other bindings.

## Errors

| Meaning | Node (prefix of `message`) | Python (exception) | C (code) |
|---|---|---|---|
| The store is open in another process | `[store_locked]` | `StoreLockedError` | `WARM_ERR_LOCKED` |
| The store was closed | `[store_closed]` | `StoreClosedError` | `WARM_ERR_INVALID_HANDLE` |
| A write to a read-only store | `[read_only]` | `ReadOnlyError` | none: stores open for writing |

Go, Java and .NET raise the C code as `Error.Code`, `WarmException.Code` and `WarmException.Status`.
Release status of each binding: [language bindings](../integrations.md#language-bindings).
