# Concepts

## Documents and search

A document has an ID, text, an optional source URI and metadata, and optionally one dense
embedding per chunk that you supply. Text is split into chunks (256 words by default) and written
in one atomic batch. A store is a directory; one process writes it at a time and a second writer
fails at open with a lock error. Replacing or deleting a document is atomic.

Search is conventional hybrid retrieval:

- **Lexical:** stemmed BM25 over the chunk terms. It supports `+required`, `-excluded` and
  quoted phrases (flat queries, no nesting). An empty or only-excluded query matches nothing.
- **Dense:** exact cosine over the embeddings you supplied, scanning all eligible chunks.
- **Hybrid:** the two ranked lists are fused, either by a min-max normalised blend or by
  reciprocal rank fusion.
- Hits carry the passage text, its byte range in the source and the score. A metadata filter
  narrows the eligible chunks.

No embedding model is needed for lexical search. WARM does not generate embeddings unless you
enable `local-embed` or `local-models`.

The document pipeline does not rank with hypervectors. Each chunk carries a sparse hypervector
that is serialised with it, but `src/core/documents/search.rs` does not read it.

## Memory API

`remember`, `recall`, `forget` and `explain` sit on top of the document engine. A fact is an
ordinary document, so document search, deletion and the raw index keep working on a store the
memory API wrote.

| Call | Behavior |
|---|---|
| `remember` | Stores a fact with an optional `subject`, `validFrom` and `supersedes` list. A policy such as `latest-by-subject` can supersede automatically. Observations that are trees are routed to the experience core. |
| `recall` | Returns current facts; `asOf` returns what held at that time. Superseded facts are hidden, not destroyed. |
| `explain` | Says why a given fact was or was not returned for a query. |
| `forget` | Removes facts by subject, ID or scope. It removes them from the store, not from what a model inferred. |

Forgetting is not secure erasure. By default a removed record stays in the journal until the next
compaction or open overwrites it, or until `forget` returns with `synchronous: true`. Removed records
can remain in snapshots and backups until backup rotation removes them. See
[what a delete leaves behind](reference/deletion-semantics.md).

### Lineage and forgetting

`remember` takes `derivedFrom`: the ids of the facts a new one was made from, at most 256. Each
names a stored fact or an earlier fact of the same call. Consolidation records it. `get` and
`history` return it. A conversation's previous and next turns are not lineage and are never
followed.

`forget` removes the matched facts. Three options, all off by default, reach further:

| Option | Effect |
|---|---|
| `includeDerived` | Also removes every fact derived, directly or not, from a removed one. A fact with several sources goes when any of them does. |
| `includePredecessors` | Also removes every fact a matched one superseded, so no older version becomes current. It does not add predecessors of derived facts. |
| `residualCheck` | Reports in `residual` the surviving facts that still hold distinctive terms of the removed text. |

The report adds `revived` (surviving facts that are current again because of the call) and
`derivedKept` (surviving facts derived from a removed one) when there are any, with or without
these options. A kept fact takes over the removed source's own sources, and no surviving fact
keeps a removed id. If that would list more than 256 sources, or not fit the fact's 64 KiB of
metadata, only its remaining direct sources are kept and a later cascade from the earlier ones
does not reach it. Replacing a fact (`onIdConflict: "replace"`) keeps what derives from it linked
to the id. A summary stored before lineage was recorded, with a `mem:merged:` id, is read as
derived from the facts it supersedes. A consolidation summary whose source list does not fit
twice in its metadata records only `supersedes`; with a custom id it then has no lineage.
Episodes have no lineage and take none of the three options.

`residualCheck` compares fact text only. A term counts as distinctive when at most one surviving
fact in a thousand holds it (at least 3, at most 64), so a value repeated more often is not
listed and a small store over-reports. It checks at most 4096 terms and lists at most 100 facts
(`residualTruncated` says the check is incomplete). It does not find paraphrases, or look at
metadata, subjects, embeddings or observations, and it changes nothing. It runs after the removal
and never stops it: if it cannot read the store, `residual` is absent and `residualTruncated` is
true. After an interrupted call it cannot check text that is already deleted, so run it with
`dryRun` first.

A forget is one transaction, so a crash leaves all of it done or none, up to 4096 changed facts
(removed and re-linked together), 8 MiB of rewritten text, 8 MiB of rewritten metadata, 1048576
rewritten embedding values and 32 MiB in all. A larger one takes several transactions. No
committed transaction leaves a fact naming an id it removed, so there is nothing to finish when a
store is opened. A crash does not finish the removal by itself: repeating the same call removes
the rest. A repeated call also finishes a purge that failed after its deletes, and reports
`purged: true` only once the text is erased.

When one removed fact is named by more facts than a transaction holds beside its delete, the other
facts first take over its links and stop naming it, over several transactions, and it is deleted
with the last of them. An interrupted forget of this kind has two limits:

- Facts already detached no longer name the source, so if the call is not repeated, a later
  `includeDerived` forget of that source does not reach them.
- While other writers keep committing, the call can fail as concurrent and report nothing removed.

Re-linking changes a record's links only. Its text, embedding, chunks, search terms, source and
version stay as they are. Only facts, and MCP memories that store their text in one chunk, carry
lineage and are re-linked; `hms.derived_from` on any other document is metadata like any other.
MCP `remember` rejects `derived_from` without text.

A fact's metadata holds at most 64 KiB, and re-linking never exceeds that. When what a fact would
take over does not fit, its `derivedFrom` is shortened to its surviving direct sources, or emptied,
and `includeDerived` can then no longer reach it through the sources dropped. The ids it
supersedes are never dropped, because an older fact would become current again. A forget is
refused, before anything is written and with the store unchanged, when it does not fit one
transaction and either a surviving fact cannot hold the superseded ids it would take over, or
more than 64 older facts are superseded only through a `supersededBy` entry naming one removed
fact. The error names the fact; forget the older ones too, with `includePredecessors` or
`includeChain`.

The MCP `remember` takes `derived_from`, and `forget` takes `include_derived`,
`include_predecessors` and `residual_check` and reports `revived`, `derived_kept` and `residual`.
It removes, re-links and purges as described above.

### Conversation turns

A fact can say where it sits in a conversation: `turn: {sessionId, position, role}`, with `role` one
of `user`, `assistant`, `system` or `tool`. Store consecutive turns in one call, one fact per turn:

```json
{"sessionId": "chat-7", "startPosition": 0, "turns": [
  {"role": "user", "text": "The ferry leaves at noon."},
  {"role": "assistant", "text": "Noted."}
]}
```

`Memory::remember_conversation` in Rust, `rememberConversation` in Node, `remember_conversation` in
Python, and `remember` with `turns` over HTTP take this. `remember` also takes `turn` on a single
fact or a batch. Each turn takes `text` and the optional `eventTime`, `id`, `metadata`, `entities`,
`embedding` and `sourceUri` of a fact.

- One call is one transaction. Append to a long conversation with `startPosition`.
- A turn without an `id` gets one derived from its session and position, so sending a call again
  stores nothing twice. Other content at a stored position is a conflict, or a replacement under
  `onIdConflict: replace`. Sending a forgotten turn again stores it again.
- There is one turn per session and position.
- `recall`, `get` and `history` return the turn with `previousId` and `nextId`, the nearest turns of
  the session that survive. Forgetting a turn joins its neighbours; positions are not renumbered.
- To correct a turn, replace it. A fact without `turn` that supersedes it is not spoken by anyone,
  so a role filter leaves it out.

`recall` and `explain` take two options:

- `roles` returns only turns spoken by one of the listed roles. Facts that are not turns, and
  observation regions, are excluded. The filter applies before candidates are chosen, and term
  statistics are those of the matching facts, so scores differ from an unfiltered recall.
- `roleWeights` multiplies the score of each turn by its role's weight, 0 to 4; unnamed roles and
  facts that are not turns weigh 1. It reorders the ranked candidates (`candidateLimit`) and cannot
  bring in a fact outside them. Under the default `blend` fusion the last candidate scores 0 and no
  weight lifts it; `fusion: "rrf"` scores by rank.

Limits: `sessionId` is 1 to 256 bytes without control characters, `position` is a 32-bit unsigned
integer, and one call holds at most 4096 turns within the usual batch limits. Each turn counts as
one fact toward quotas and `max-facts` forgetting. The `collapse-duplicates` consolidation skips
turns.

A recall with `roles` lists the matching turns under a 64 MiB query budget and fails with
`resource_limit`, never a partial result, when the list does not fit. With the default turn ids the
ceiling is 225,955 turns of the requested roles in one store, and 93,596 once any fact in the store
supersedes another, because each listed turn's status is then checked too. Longer ids lower both.

Replacing a turn through the memory API (`onIdConflict: "replace"`) takes the new input whole, so
send `turn` again or the replacement is a plain fact. The MCP `remember` with an `id`, which takes
no turn fields, keeps the turn's session, position and role.

A 0.8.2 binary writing to a newer store can drop `turn` from the facts it rewrites; see
[the file format](file-format/index.md).

The MCP server takes `session_id`, `start_position` and `turns` (`role`, `text`, `metadata`) on
`remember`, at most 1024 turns and 8 MiB a call, and `roles` and `role_weights` on `recall` and
`search`, where scores are divided by the largest weight and `min_score` applies to the result.
It keeps its own representation: turns written over MCP are not memory-API facts.

### Token budget

`recall` with `tokenBudget` (1 to 200,000) returns as much evidence as fits in that many tokens
instead of `k` results. Without it, recall behaves and replies as before. The results come with
`packing`, the account of the budget: use `recallPacked` in Node and the JavaScript client, and
`recall_packed` in Rust and the Python client. Over HTTP and in the native Python binding, `packing`
is in the `recall` reply.

Packing chooses among the first `candidateLimit` (default 200) results of a search with the same
filters, roles and weights. That search is as wide as its pool, so its order can differ from that
of a plain recall that asks for fewer results. Two orders take turns, whichever has spent fewer
tokens going next:

- rank order;
- the three best ranked results, then the others by rank value per token, so that several short
  texts can go in the place of one long one.

A text that does not fit what is left is skipped. `k`, when given, only caps the number of results.
Without `k` the HTTP server returns at most `--max-top-k` results (and never more than 1,000), as
does the MCP server; the Rust, Node and Python APIs that open a store themselves have no cap.

| Option | Behavior |
|---|---|
| `passageTokens` | A text longer than this many tokens (32 to 8192, default 1024, and no more than a quarter of the budget or 32) is returned as the passage that matches the query best. `packed.passage` says where it lies in the stored text: `startByte`, `startUtf16` (JavaScript) and `startChar` (Python), with their ends. |
| `dedupe` | `true` by default: leaves out a text equal to an included one once whitespace, case and a final period are normalized; a final `?` or `!` still tells them apart. `false` leaves out nothing. `"similar"` also leaves out a text with the same or nearly the same words, numbers and English negations; this can drop a fact that differs from an included one in a word, such as a name or a weekday. Facts of different subject, entities, source, metadata, validity, event time, status or speaker role are never repeats of one another. |
| `neighbors` | Off by default. Adds the turns directly before and after included turns while budget remains; they pass the same filters and name the turn in `packed.neighborOf`. A neighbor has no semantic score, so `minSemanticScore` admits none. |
| `order` | `relevance` (default) or `chronological`. Sorting does not change what is included. |

Each result carries `packed.tokens`. `packing` has `tokenBudget`, `tokensUsed`, `estimator`,
`candidates`, `coverage` and `topSemanticScore`. With `explain`, `packing.cut` lists what was left
out and why, neighbors included, and `explain` on one fact reports the same decision.

**Counting.** Tokens are counted by the built-in estimator, `warm-tokens-1`. `tokensUsed` never
exceeds `tokenBudget` as that estimator counts. A model's tokenizer counts differently: ordinary
prose and code usually come out somewhat higher in the estimate, while random strings, encoded data
and some scripts can come out lower. Only result text is counted, so leave room for the dates,
roles, ids and formatting you add around it.

**Coverage.** `coverage` measures how well the query's terms are covered by what was returned: the
share of the query's terms, rarer ones weighing more, found in the single best result. It was
checked by comparing its values on development questions that the stored conversations can answer
with those on questions they cannot, and it did not separate the two. Do not use it to decide
whether to abstain.

To favour what the user said over assistant replies, set `roleWeights: {"assistant": 0.5}`; to
return only user turns, set `roles: ["user"]`.

The MCP `recall` tool takes `token_budget`, `passage_tokens`, `dedupe`, `neighbors`, `order` and
`explain`, and reports `packing` with snake_case names. With `explain` each result has the reason it
was included in `packed.reason` and `packing.cut` lists the rest. It searches its 200 candidates
among 1,000, a plain recall among at least 100. Its neighbours are the turns at the adjacent
positions of the session, none are added under a positive `min_score`, memories of different title
or tags are never repeats, and `chronological` there means by creation time.

## Experience core

For observations that are trees and that repeat, such as the accessibility tree an agent sees after
each action. Nodes are hash-consed, so a subtree seen in many episodes is stored once. Trees are
cut into regions, and per-template effect tables record what each action changed. Purging an
episode frees everything no other episode holds. On a synthetic repeating workload the snapshot
shrank to 0.022 of the raw tree text at 1,000 episodes
([`experience_ingest_synthetic.json`](https://github.com/writerslogic/warm/blob/main/benchmarks/results/experience_ingest_synthetic.json));
that ratio depends on how much the pages repeat and was not run beyond 1,000 episodes.

## Fact store and the holographic layer

The vector-symbolic layer is the part that is holographic. A hypervector is a sparse binary
vector of `D` dimensions with about `D/256` active bits by default; atoms get vectors from a
hash seed, so no codebook is stored.

| Operation | Meaning |
|---|---|
| Bind | Symmetric difference of the active sets. Ties a role to a filler and is its own inverse. |
| Bundle | Per-index count above a threshold. Superposes many items into one vector similar to each. |
| Permute | Cyclic shift. Encodes order. |

The meaning memory stores `(subject, relation, object)` triples as composite vectors. A query
binds the known parts, and a Hopfield cleanup snaps the noisy result to the nearest stored atom;
`multi_hop` chains relations. It is a runtime opt-in (`MeaningConfig::enabled`). The sparse vector
API (`memorize_vector`, `query_vector`) is backed by an updatable vertex graph.

Measured limits, all over the tested range only:

- A union bundle at D = 16,384 and density 1/256 keeps a positive member gap to N = 500 (4% false
  positives) and was tested to N = 2,500. Other dimensions and densities are in
  [`benchmark_scaling_results.json`](https://github.com/writerslogic/warm/blob/main/benchmarks/results/benchmark_scaling_results.json).
  A single point is not a guarantee, and nothing is claimed past the largest N tested.
- With 100 stored vectors and 30 probes, nearest-neighbour and Hopfield cleanup were correct at
  every corruption level from 0 to 90 percent, in the same file. This does not cover larger
  codebooks, superposed probes or adversarial noise.

## Storage and encryption

A store is a directory with a journal, segment files, a lexical index, optional vector index caches
and a `store.json` manifest. Writes are journaled and crash-safe, compaction is verified, and a
process lock allows one writer. The layout is in [file format](file-format/index.md).

With the `security` feature a new store is encrypted with AES-256-GCM by default. Encryption
covers arena payloads, persisted index caches and the passage text segment. It does not cover
file names, sizes, topology or salts. Details and the opt-out are in
[security](security.md#encryption-at-rest).

Sketches and term counts are not encryption: the encoder is public and deterministic, so anyone
holding a store can test candidate texts. `storeText: false` keeps the stemmed terms and their
counts, IDs and supplied embeddings. Treat embeddings as sensitive as the text.
