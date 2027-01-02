# Changelog

All notable changes to this project are generated from the commit history.
Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) +
[Conventional Commits](https://www.conventionalcommits.org/).

[v0.6.3 migration and integrity notes](https://writerslogic.com/warm/docs/latest/releasing/v0.6.3/).
## [Unreleased]

`warm-sdk` 0.4.0 and `warm-mcp` 0.1.12 carry the client and MCP changes listed under 0.9.0.

Upgrading from 0.9:

- `recall` returns facts linked to the top results by default, so stores whose facts have a `subject`
  can see up to three in ten results replaced by linked facts, and scores that do not always descend.
  `followLinks: false` restores the old results.
- Rust code that builds `RememberInput`, `RecallOptions`, `Recalled` or `FactRecord` with a struct
  literal needs the new fields `aliases`, `follow_links` and `linked_from`.

### Added

- `followLinks` recall option (`follow_links` in Python and Rust): also ranks the facts whose subject
  a top result lists in `entities` or names in its text, up to two links away, and names the fact that
  led there in `linkedFrom`. On by default when `k` is 4 or more or `tokenBudget` is set, in stores
  whose facts have a `subject`.
- `aliases` on `remember`: other names for the fact's subject, which `followLinks` takes for it.
  `followLinks` also ignores case, accents and punctuation in names of two or more words.
- MCP server: `subject`, `aliases` and `entities` on `remember`, and `follow_links` on `recall` and
  `search`, off by default there. The metadata key `_mem` is now reserved.
- `warm-eval --changes` measures recall and latency after loading, updates and deletes, compaction
  and reopening.

### Fixed

- With auditing on, every delete call now writes audit records: `forget`, `delete_document`, batch
  and vector-record deletes, and forgotten episodes. Records commit in the same transaction as the
  deletion, except for episodes. An audited batch takes at most 1024 deletes.
- `forget` erases the text even when the audit log cannot be written, then returns the error.

### Removed

- The `fast` extra of the Python `warm-sdk`. `pip install "warm-sdk[fast]"` still installs the
  package, with a warning, and requests are encoded with the standard library.

## [0.9.0] - 2026-12-28

Upgrading from 0.8:

- Releases before 0.9.0 refuse to open a store that has a bookmark. Other stores keep their format,
  but an older release drops `turn` from any fact it rewrites.
- Vector queries by text no longer find newly written facts unless `textVectors: true` is set; see
  Changed.
- Rust code that builds `WarmConfig`, `MemoryConfig`, `RememberInput`, `RecallOptions`, `Recalled`,
  `FactRecord`, `Explanation` or `FactSummary` with a struct literal needs the new fields.
- The changes to the HTTP clients and the MCP server listed here ship in `warm-sdk` 0.4.0 and
  `warm-mcp` 0.1.12, which have their own version numbers. `warm-server` 0.9.0 has the server side.
- The C2PA generator is unchanged and still reports 0.8.2, the version assessed as conformant.

### Added

- A batch can commit a bookmark, up to 1024 opaque bytes, in the same journal frame as its
  operations: `WarmCore::write_batch_bookmarked`, the second argument of `writeBatch` in Node and
  `bookmark=` of `write_batch` in Python. `bookmark()` returns the last one. An application that
  indexes another store records its position there and resumes from it. Releases before 0.9.0 refuse
  to open a store that has a bookmark; stores without one keep their format.
- The C ABI (1.1), Go, Java, .NET, Swift and Kotlin bindings commit deletes, documents and a bookmark
  as one atomic write, and read the bookmark back.
- `warm-python` has `compact`, `flush`, `list_documents`, `delete`, `train_document_index`,
  `maintain_indices`, `index_status`, `storage_health` and `explain_query`.
- `docs/reference/bindings.md` lists every stable operation in each binding,
  and CI fails when one disappears.
- `scrub_every_compaction`, off by default: every file the engine store retires (journal
  generations, checkpoints, abandoned staging files and the text cache) is zeroed and synced before
  it is unlinked, at every compaction and checkpoint, so a later purge has no earlier copy it cannot
  reach. `--scrub-every-compaction` on `warm-server` and `warm-mcp`, `scrubEveryCompaction` in Node,
  `scrub_every_compaction` in Python. Rust code that builds `WarmConfig` with a struct literal needs
  the new field.
- `--master-key-dir` (`WARM_MASTER_KEY_DIR`) on `warm-server` and `warm-mcp` keeps each tenant's or
  namespace's master key outside the data. A store encrypted under a master key now reports whether
  the key is inside its directory: `keyBesideData` in `security_status`, Node `securityStatus`, the
  new native Python `security_status()` and `GET /api/v1/stats`, and `key_beside_data` in the MCP
  `stats` tool. `verify_store_with_key_file` verifies a store whose key is elsewhere.
- Memory plugins for Hermes Agent (`integrations/hermes`) and OpenClaw. The
  OpenClaw one ships inside `warm-memory`: `openclaw plugins install npm:warm-memory`.
- Every `warm-integrations` adapter can open a store in its own process: `url="file:./warm-data"`,
  with `warm-python` installed and no server. CI runs all the adapter suites that way.
- `warm-integrations[strands]`: `WarmMemoryStore`, long-term memory for Strands Agents.
- A Claude Agent SDK guide in `docs/integrations.md`, with an agent that remembers its user.
- `warm-memory/langgraph`: `WarmSaver`, a LangGraph.js checkpointer that passes LangGraph's validation
  suite. Channels that did not change since the parent checkpoint are not stored again.
  `WarmLangGraphStore` is its long-term memory: values under a namespace, searched by words and
  embeddings together.
- `warm-memory/mastra`: `WarmStorage` keeps Mastra threads, messages, working memory and
  observational memory, with run fencing. It covers Mastra's `memory` domain.
- `docs/benchmarks/migrating.md`: when to move from Chroma or LanceDB, when not to, and how.
- Conversation turns in the memory API: a fact can carry `turn` (session, position, speaker role),
  `remember_conversation` stores consecutive turns in one retry-safe transaction, and recall returns
  each turn with its neighbours. Rust, HTTP, Node, Python and the JavaScript and Python clients.
- `roles` and `roleWeights` on `recall` and `explain`, to return or favour the turns of given
  speakers. Both are off by default.
- The MCP `remember` tool stores turns, and `recall` and `search` take `roles` and `role_weights`.
- Rust code that builds `RememberInput`, `RecallOptions`, `Recalled`, `FactRecord`, `Explanation` or
  `FactSummary` with a struct literal needs the new fields.
- `tokenBudget` on `recall` and `explain`: fills the result up to a number of estimated tokens, with
  passages of long facts, repeat removal, optional neighbouring turns, chronological order,
  an account of what was left out and a query term coverage value. Rank order gets half of the
  budget and relevance per token the other half. Off by default; recall without it is unchanged.
  `recallPacked` in Node, `recall_packed` in Rust and the Python client, `packing` in the native
  Python `recall` reply, and `token_budget` on the MCP `recall` tool. By default only texts equal
  after whitespace, case and a final period are normalized, from facts of the same source and
  metadata, count as repeats;
  `dedupe: "similar"` also drops nearly equal ones. `Dedupe`, `PackedResult`, `PackingExplanation` and `PackingSummary` are new, and struct literals of
  `RecallOptions`, `Recalled` and `Explanation` need the new fields.

### Changed

- Document batches index faster on machines with many cores: a batch is split into tasks by the
  amount of work in it, where small batches were split so finely that waking threads cost more than
  the work.
- A search of a checkpoint without a semantic list reads only the hits it returns, not all
  `candidateLimit` candidates. Hits and scores are the same.
- Text of more than a line or two encodes several times faster, to the same hypervectors: a level
  whose n-grams or words cannot reach a majority is recognised from its character counts, or once
  just over half its words are counted, instead of being computed in full.
- Compaction writes up to 256 KiB of documents to a journal frame, where each document had its own
  frame and term dictionary, and opening indexes such frames together. The journal format is the
  same; earlier releases read it, more slowly than frames of one document.
- Facts written through the memory API and the MCP `remember` tool no longer store a hypervector of
  their text. Recall, `hybridSearch` and every other document search never read it. Vector queries by text
  (`WarmCore::query`) no longer find these facts unless `textVectors: true` is set in the memory
  configuration; `warm-mcp`, which has no such query, has no setting.
  Existing facts keep theirs. Rust code that builds `MemoryConfig` with a struct literal needs the
  new field.
- Stores of memory facts open from an image of their documents instead of replaying their journal,
  including stores written by earlier releases once they have been opened and flushed or closed. The
  image is written beside the journal at a flush or close after 256 KiB of new journal, and takes
  disk space in addition to it. The journal stays, so retained history (`queryHistory`,
  `POST /api/v1/history`) still starts at the store's first write or last compaction. Text
  hypervectors are read from the journal at the first call that needs them. Read-only opens still
  replay the journal. `document_checkpoint.index_memory_budget` does not apply to these stores:
  what a process writes stays in memory until it closes the store.
- Recall over a whole store reads the facts that are superseded, expired or not yet valid off its
  index and excludes them, where one such fact used to make every recall list and check all facts.
- Forgetting with a deferred purge syncs the purge ledger once per call instead of twice while
  earlier purges wait.

### Fixed

- With the `keychain` feature on Linux, a program on the same D-Bus could cut WARM off from the key
  service (RUSTSEC-2026-0724). `secret-service` is updated to 6.0, which uses the corrected `zbus`.
- Retained journal history was unavailable for a store that had written a document checkpoint. It
  now starts from the checkpoint's documents, as it does after any other compaction.
- On Windows, a compaction or flush could fail with "Access is denied" when a reader had a manifest
  open at that moment. The replacement is now retried for about half a second.
- Refreshing a read-only store while the writer compacted could fail with "arena generation is
  missing". The reader now follows the writer to the new generation.
- A crash while a store encrypted under a master key was being created could leave a directory that
  no longer opened, because `store.json` was written before the key. The key is now written first.
  No acknowledged write was affected.
- Stores created at the same moment with one new master key file could each write their own key, and
  every store but the last writer's could then not be opened. The first key written is now kept and
  the others use it.
- Rust `SealedStore`: a store open twice at once reused nonces under one data key, which exposes the
  XOR of the two plaintexts, and could leave segments that did not open. Two stores created at once
  in one directory could replace each other's key table. A store now holds its directory's lock
  until it and its segment handles are dropped, and a second open or create fails with
  `StoreLockedError`. Opening therefore needs write access to the directory. WARM's own stores do
  not use `SealedStore`.
- A background compaction that ran while a deferred purge was waiting unlinked the old files
  without overwriting them, and the later scrub could no longer reach the deleted text in them.
  Any compaction now overwrites what it replaces or abandons while a purge waits. If the purge
  began during the compaction and the store still reads from the replaced files, they stay until
  that purge overwrites them.
- Forgetting a fact now also removes its id from the `supersededBy` list of an older fact that
  arrived after it.
- The MCP `remember` with an `id` keeps a turn's session, position and role.

## [0.8.3] - 2026-12-27

`warm-python` only, from a branch of 0.8.2.

### Fixed

- The package crashed the process when any thread used it after the thread that first imported it had
  ended, which happens in servers and agents that load it from a worker thread. The allocator,
  mimalloc 3, freed state that other threads still used; it is updated to 3.7.3.

## [0.8.2] - 2026-12-21

### Fixed

- WARM asset signing names the trust lists that C2PA validation results cite. Ingredients are
  validated only against the claim-signing and timestamp lists, under the URIs the release pins:
  the official C2PA trust list URIs for a conformance assessment. Before this change, results named
  the lists `https://c2pa-rs/unknown_trust_list_<sha256>`. A test root is now its own list, named
  `session-test-certificates` in an assessment, and is trusted only to verify the generator's own
  test-signed output.

## [0.8.1] - 2026-12-20

### Changed

- The C2PA PNG generator (WARM asset signing) and its engine report product version 0.8.1, the
  version named in the conformance submission. 0.8.0 shipped them pinned to 0.7.11, which was
  never released.

## [0.8.0] - 2026-12-20

### Added

- Read retained document and raw-vector state by journal position, memory ingest time, or
  revision interval through Rust, native Node and Python, HTTP, and both HTTP SDKs.
- Historical requests support bounded replay and typed unavailable-state and resource errors.
  Rust and the server support cooperative cancellation and deadlines during replay.
- Both HTTP SDKs let callers wait for verified compaction when deleting a document.
- warm-python exposes triplets, structural queries, analogies and relations.

### Changed

- The JavaScript framework adapters ship inside `warm-memory` as the subpath exports
  `warm-memory/core`, `/langchain`, `/mastra`, `/openai-agents` and `/vercel-ai`, each framework an
  optional peer. They replace the `@writerslogic/warm-*` adapter packages.

### Removed

- The LlamaIndex.TS adapter, whose host project is archived.

### Compatibility

- Existing stores open without migration. Compaction invalidates older journal positions.
- The release lockfile uses `sha2` 0.11.3 in place of the yanked 0.11.2.

## [0.7.10] - 2026-12-10

### Performance
- Rank deep required-optional queries in one pass, score with the norm table, and pass block-max blocks below the floor before moving the other lists' cursors; release 0.7.10
## [0.7.9] - 2026-12-10

### Performance
- Select large top-k lazily, rank unions of four or more terms in windows, count mid-size lists through a bitmap and merge conjunction candidates a block at a time; release 0.7.9

## [0.7.8] - 2026-12-01

### Added
- Store-level BM25 constants for the derived lexical tables (#593)

### Documentation
- Label LoCoMo categories by dataset id with both naming conventions (#596)

### Fixed
- Keep sparse and dense vector logs intact on failed appends and compactions, and classify binding errors by type (#611)
- Keep triplet direction and identity with exact tuple queries (#610)
- Update curve25519-dalek to 5.1.0 for RUSTSEC-2026-0620 (#595)

### Bench
- Measure Scrivener passage search edit-to-correct and reopen time with footprint (#601)
- Gold-evidence reader control for the LongMemEval-S 0.7.7 held-out misses (#598)
- Report LongMemEval-V2 small accuracy with memory.query latency and LAFS gain (#600)
- Score label-blind LongMemEval-S context selection rules on the dev split (#599)
- Trace where LongMemEval-S held-out evidence is lost in the 0.7.7 frozen run (#597)
- WARM 0.7.7 LongMemEval-S 500 and LoCoMo pin-refresh results (#594)
- Refresh the standard text rows on Ice Lake 16g and Neoverse N1 at WARM 0.7.7 (#592)
## [0.7.7] - 2026-11-29

### Fixed
- Never serve a list without a skip table the champions of its neighbour (#588)
- Define the mem0 update sentinel where it is used (#590)
- Seed the store before the read-only MCP e2e test (#577)
- Resolve code quality findings (#572)

### Bench
- Refresh the GloVe-100 and SIFT-1M heavy ANN rows on Ice Lake at WARM 0.7.5 (#589)
- Refresh the standard text rows on Ice Lake 16g and Neoverse N1 at WARM 0.7.6 (#587)
- Generate the README benchmark headline from the comparison cells and fail the table check when it drifts (#576)
## [0.7.6] - 2026-11-29

### Fixed
- Run the quickstart Node snippet against the packed package, lock standalone crates, and fix release and docs drift (#571)
- Reclaim replaced vectors of server collections below the graph threshold (#570)
- Give the version-script fixture the standalone crates and test that a stale lockfile is caught
- Run the quickstart Node snippet against the packed package, lock standalone crates, and fix release and docs drift

### Performance
- Restore small-corpus lexical latency with stored per-slot norms and pre-weighted lists (#568)
- Persist champion postings in the derived section and serve negated top-k from them (#563)

### Bench
- Replace the draft Vectra results with a clean run of main (#569)
- Refresh the text and sift-250k comparison at WARM 0.7.5 (#567)
- Add quantised-traversal comparators to the paired ANN factor on SIFT-1M (#559)
- Compare WARM with Vectra from Node (#546)
- Add the WARM 0.7.5 rerun of the LoCoMo Mem0-paper protocol and its context identity check (#566)
- Add the pinned WARM 0.7.5 search-benchmark-game results, the PR 554 paired comparison and sweeps, and the 0.7.5 carried-state probe (#565)
- Add the VIBE same-host comparison with every competitor on its full official grid (#561)
- Add held-out SBG query sets and a randomized exactness differential (#556)
## [0.7.5] - 2026-11-28

### Added
- Add native in and eq filters, list matching, exact vector scores, model id and stemmer API (#558)
- Add a configurable master key path with a WARM_MASTER_KEY_PATH fallback (#552)
- Add atomic write_batch for mixed memorize and delete operations (#553)
- Read-only store opens beside one writer, and close() that releases the lock (#545)
- Publish the JavaScript adapters under the @writerslogic scope and depend on warm-memory (#538)
- Ship the Node engine as warm-memory with all eight bindings and the MCP launcher as warm-mcp (#533)

### Performance
- Store index-derived tables in the checkpoint and drop query-carried caches (#554)
- Screen exact vector scans and defer hit vector decoding (#547)
- Rank long deep unions from their strongest windows first (#542)
- Scan query lists from contiguous code copies for VIBE llama and yi (#541)

### Bench
- Count the warm-rust dependency tree and fail instead of recording zero (#560)
- Add a carried-state probe and its first run on the search-benchmark-game engines (#555)
- Add ANN mechanism ablation and paired SIFT/GloVe factor runs (#548)
- Add the same-host VIBE comparison of WARM, RoarGraph and MLANN on llama and yi (#544)
- Commit the long-union search-benchmark-game tables and exactness logs (#543)
- Commit the exhaustive differential log that the global ignore dropped (#540)
- Record that served BM25 top-k matches exhaustive scoring on the search-benchmark-game queries (#539)
- Add the pinned search-benchmark-game results for WARM 0.7.4 on c3-highcpu-8 (#534)
## [0.7.4] - 2026-11-26

### Documentation
- List the native Python package, restore cited durability results and repin the toolchain action (#530)

### Performance
- Speed up deep-k text ranking and serve vector indexes from huge pages (#531)
## [0.7.3] - 2026-11-26

### Documentation
- Add five standalone Node.js application examples (#519)
## [0.7.2] - 2026-11-25

### Performance
- Speed up long-union top-10, negated and multi-table rank paths; release 0.7.2 (#523)
- Tile k-means assignment and sum centroids in parallel (#522)
## [0.7.1] - 2026-11-24

### Added
- Learn reusable procedures from episodes and revise them on disproof (#509)
- Encrypt new stores by default with a plaintext opt-out (#507)

### Documentation
- Publish the docs site to writerslogic.com and fix stale package notes (#506)

### Performance
- Count conjunction candidates eight at a time (#520)
- Keep a conjunction's block bounds until a document passes their blocks (#518)
- Drop weak lone-phrase candidates before reading the other lists (#517)
- Serve lexical unions, conjunctions and phrases faster; release 0.7.1 (#512)
## [0.7.0] - 2026-11-18

### Added
- Parse form state from accessibility-tree text at experience ingest (#494)
- Run hybrid recall in the memory API (#475)
- Route tree observations through the default memory path (#472)
- Add the experience core for tree-structured agent observations (#468)
- Back memorize_vector with the vertex graph and add in-process Warm to the Python wheel (#440)

### Documentation
- Tighten docs, document and verify every adapter and example, publish workflows for the adapters, remove maintainer-only files (#502)
- Describe the editor plugins as on-device with no service calls (#492)

### Fixed
- Finish interrupted purges at open, purge by default with durable tickets, and grow segments on Windows (#453)

### Performance
- Probe candidate lists learned from construction queries before the graph search (#500)
- Reorder document slots by graph bisection in the explicit compaction (#495)
- Keep 512-bit gathers out of the block-wise conjunction loops (#488)
- Estimate 4-bit neighbour rows four at a time on the default query path (#484)
- Count intersections a block at a time (#476)
- Serve positional lexical queries from checkpoint version 4 with skip tables (#470)
- Make four-row batched neighbour estimates the default query path (#477)
- Bound the construction search and make standard the default build profile (#469)
- Add opt-in compressed checkpoint text (#473)
- Fold the text index to disk in bounded memory during ingest (#457)
- Add a binary vector query, queueing defaults and engine-side filtered search to warm-server (#471)
- Keep live-store posting lists decoded per thread for hybrid queries (#474)
- Serve large lexical corpora from the checkpoint with an exact impact-pruned ranker (#467)
- Add vector build profiles, run construction batches in locality order and release committed text in the text benchmark (#456)
- Speed up the streaming index with AVX-512 GEMM dispatch and packed selection keys (#463)
- Cut vertex build memory and store byte-valued rows as one byte per coordinate (#441)
- Weigh postings a block at a time in the lexical rank pass (#439)
- Speed up partition retrain placement and add block-sketch pruning to the sparse index (#437)
- Screen filtered IVF lists with 4-bit fast-scan codes (#434)

### Bench
- Add the hybrid contract (#466)
- Add vector baselines on a second machine class with a clean SIFT-1M final and GloVe (#458)
- Fold the three-machine text results, paired quality bootstrap, fact-store kill tests and LoCoMo context shapes (#464)
- Time every text engine on matched contracts, fix search_lexical, and fold the first-use, membership, sparse-docs and LoCoMo work (#454)
- Time hnswlib natively in C++ and report its Python call overhead (#444)
- Refresh the 185H competitive results at 5ed00fdc (#443)
## [0.6.8] - 2026-11-11

### Fixed
- Prepare the release with nonblocking tenant admission (#432)
## [0.6.7] - 2026-11-11

### Fixed
- Upgrade rmcp to 3.9 for RUSTSEC-2026-0462 (#420)
- Skip already-published npm versions so a partial release can be re-run (#418)

### Performance
- Speed up the filtered index and retune it for the yfcc-10M filter track (#417)
- Balanced warm retrain for streaming L22 (study and Ice Lake results) (#413)
- Honour rerank on a base with deletes; bench: compact LongMemEval context (#391)

### Bench
- Held-out search for the VIBE recall tail, learn-heavy builds and a rerank-dense grid (#410)
- LongMemEval dev context-assembly screen (partial, no 500 confirmation) (#407)
- LongMemEval_S 500-question held-out run (#394)
## [0.6.6] - 2026-11-09

### Added
- Expose the partition tier to Python and record the L22 full-stream run (#398)
- Add the experimental partition tier (IVF, SOAR spill, LUT16 residual codes) (#396)
- Write document checkpoints with block-packed postings (version 2) (#390)
- Land the supersession probes, k-mer, FPE timestamp and AVX2 popcount work (#388)
- Land per-store language analyzers, cheaper history views and a simulation harness (#387)
- Integrate Vectra filtering and validated retrieval work
- Add native vector migration and retire bincode (#378)
- Add experimental prefix retrieval and rename the Node SDK (#376)
- Expose verifiable audit records through public interfaces (#356)
- Recover committed audit effects after restart (#353)
- Name the Rust distribution warm-rust; complete example renaming and record registry retirement
- Use concise Python package names and distinct publishers
- Rename the product and integrations to WARM
- Verify scoped remote authorization and SCITT inclusion receipts (#340)
- Add organizational knowledge integration examples

### Documentation
- Bring the README and project docs up to date for 0.6.6 (#416)
- Record the Ice Lake streaming runs (recall 0.9848 in 2,666 s) (#404)
- Record the board-config streaming run (#399)
- Record the L22 partition-tier research, search profile and nprobe selection (#397)
- Fix broken server documentation link (#384)
- Qualify default graph recall
- Record ToIP collaboration introduction

### Fixed
- Bump oauthlib to 4.0.1 in the chroma benchmark requirements (#400)
- Skip embeddings for lexical search
- Embed fact-expanded document keys
- Validate direct staged search embedder identity
- Honor ingest spans in model pipelines; use local embeddings with model stages
- Bound stale graph delta capture
- Improve vector recall and harden storage boundaries
- Complete durable retry and query-efficiency followups (#375)
- Complete recovery, retrieval and native binding readiness (#374)
- Propagate checked Memory API reads (#372); preserve checkpoints during vector maintenance (#373)
- Propagate checkpoint metadata read failures (#370); bound MCP exports and select text reads (#371)
- Delete aged CrewAI memories across all pages (#368); propagate checked document read failures (#369)
- Secure maintained integration dependency profiles (#367)
- Retire legacy SDK integrations and refresh dependencies (#365)
- Tighten document summaries and Haystack contracts (#363)
- Harden archive restores and dependency exposure (#360); enforce Python framework adapter contracts (#362)
- Correct HTTP errors and expand Windows service coverage (#359)
- Reject ambiguous authentication and retry headers (#358)
- Integrate scoped recall and Windows spill review repairs (#347)
- Allow legacy npm deprecation without deletion retries
- Preserve the MCP reserved metadata contract in release schemas
- Use the accepted warm-python distribution name; record WARM publication and bound external link checks
- Preserve durable identities and bound security lifecycle failures (#341)
- Share memory validation and preserve adapter ownership (#339)
- Resolve temporal eligibility before memory ranking (#338)
- Resolve additional bounded audit concerns (#335)
- Resolve audited integrity and retrieval defects (#334)

### Performance
- Test the low-level system defaults of the L22 streaming path (#409)
- Cut the L22 scan overhead around the quad kernel and batch the reorder (#406)
- Fuse admission into the LUT16 scan and add AVX-512 and VNNI quad paths (#403)
- Build the upper layers before the adjacency during consolidation (#393)
- Decode checkpoint hits without a chunk vector and fuse the streaming rescoring pass (#392)
- Land AVX2 screen popcount, background compaction and historical views (#386)
- Land working tree, journal segment sizing and query hot lists (#385)
- Avoid copying encoded vectors during reads
- Reduce vector query overhead
- Reduce retrieval capture allocations and validate audit write cost (#354)
- Prune inactive documentation navigation; install the verified WARM registry releases
- Preload the documentation landing image; enable protected publication of renamed npm packages
- Reuse filtered eligibility and bounded dense mutation deltas (#337)

### Bench
- VIBE OOD check, and the streaming entry's Ice Lake timing (#401)
- Pin the text comparison and speed up mapped-checkpoint posting decode (#389)

### Release
- Publish the MCP Python launcher as warm-mcp
## [0.6.4] - 2026-10-28

### Changed
- Organize bindings and research source modules

### Documentation
- Align landing page with retrieval architecture
- Add Glama score badge (#316)
- Prepare npm listing and runtime release (#318)

### Fixed
- Bootstrap Python docs from the current source layout
- Synchronize release and OpenAPI versions
- Preserve guarded final benchmark allocations
- Enforce provenance semantics and cached status expiry
- Preserve Mem0 recovery and completion integrity
- Clarify MCP tool behavior for Glama (#317)
- Reduce crate archive for crates.io (#321)
- Verify every npm platform before install (#320)
## [0.6.3] - 2026-10-25

### Added
- Make MCP server scorable by Glama (#313)
- Add label-filtered exact uint8 search with per-label inverted files (#291)
- Add compact adjacency and publish ANN cost results (#206)
- Diagnose streaming recall and verify crash boundaries (#201)
- Add exact Boolean lexical search and blocked postings (#200)
- Batch inserts and a Python UpdatableIndex for the updatable vector graph (#190)
- Count matching documents and ingest unstemmed terms (#193)
- Preserve original conversation evidence and audit memory quality (#184)
- Euclidean and inner-product metrics in the Python VectorIndex (#186)
- Clustered private ranking of dense codes at n = 1280 (#177)
- Add NGT, ScaNN, PyNNDescent, Voyager and DiskANN to the ANN harness (#156)
- Expose the vector index to Python and add ann-benchmarks and VIBE wrappers (#149)
- Stable C ABI with Go, Java and .NET bindings (#109)
- Index-routed server vector queries, deferred ingest modes, memoized encoder, and round-2 research kill tests (#139)
- Local embeddings (pure-Rust engine, pinned model packs, LocalEmbedV1) (#132)
- WebAssembly build of the document store (@holographic-memory/wasm) (#129)
- Production hms-server (scoped auth, observability, TLS, snapshots, deploy artifacts) (#127)
- UniFFI mobile bindings (Swift, Kotlin/Android) (#121)
- Memory API with temporal validity, supersession, explain and opt-in policies (#114)
- Hms-import, one-command migration into HMS (#108)
- Platform kernels (AVX512-VNNI, NEON fallback) with kill-test results (#107)
- Integrate the parallel sessions' document store, compaction and server work (#81)
- Patience stop rule, opt-in 1-bit screen and error-returning builds for the vertex graph index
- Competitor ANN harness for SymphonyQG, RaBitQ, NGT and Lucene HNSW
- Check the graph cache header and verify the merged qgraph defaults
- Add on-device Qwen3 model stages behind local-models; update changelog
- Add quantized graph ANN index and its public benchmark mode; record quantized graph results against HNSW
- Add experimental query-private similarity scoring behind private-search
- Subset-union bundle experiment and capacity sweep; route sparse queries to the exact inverted index

### Changed
- Prune uncited experimental research code (#210)

### Documentation
- Polish MCP package pages and link website (#311)
- Make source quickstart accurate
- Refresh branding and improve integration and search guides (#308)
- Preliminary nytimes VGraph comparison on the M4 and the next-session specs; update changelog
- Standardize README header (#71)
- Attribute semantic search to the document API
- Update changelog [skip ci]; add public BEIR and ann-benchmarks comparisons
- Update changelog [skip ci]

### Fixed
- Keep Python source archive within PyPI limit (#314)
- Rename Python packages and polish PyPI pages (#310)
- Update benchmark harnesses for current Clippy
- Mark the gzip LFS exception as binary (#225); read vector result text under the store lock (#227)
- Judge recall status from the index of the revision searched (#168)
- Make each journal commit durable on macOS with F_FULLFSYNC (#151)
- Purge physically erases deleted text (#124)
- Satisfy clippy 1.99 lints in the qgraph kernels and graph cache
- Resolve leftover merge markers in .bestpractices.json; drop rejected intersection kernel candidates
- Return query results best-first on exact-scan, multi-shard and federated paths

### Performance
- Accelerate lexical query execution and decoding
- Improve phase memory and recover conversation premises
- Reduce filtered-search allocation and scoring overhead
- Share immutable position sources by document slot (#305)
- Spill delta rows during vector consolidation (#286)
- Avoid copying surviving vectors to replace a deleted graph entry (#282)
- Skip inverted-index hits no better than the worst kept one (#277)
- Return inverted-index hits as slot numbers instead of decimal strings (#267)
- Fuse the first three Walsh-Hadamard stages per block of eight (#260)
- Clear the streaming delete-runbook baseline and drop the insert row copy (#238)
- Huge-page advice on by default, with counters and a refusal fallback test (#241)
- Build chunk ids at their exact size and check them without allocating (#253)
- Single-thread vertex search (prefetch terms, SIMD re-rank, 8-bit codes in the harness) (#226)
- Persist the hms-server vector graph and open it at start (#228)
- Qgraph review fixes (#220); read search result text under the mutation gate (#223)
- Full-text engine and storage review fixes (#218)
- Eliminate redundant graph construction and query work (#209)
- Store construction adjacency in one fixed-slot array (#182)
- Faster single-threaded text ingest (#178)
- Lean BM25 search endpoint and in-place fact replacement in hms-server (#176)
- Serve the vertex index from a memory-mapped file (#172); build the vertex graph faster (#174)
- Rank unfiltered lexical queries in a per-thread slot table (#154)
- Round-3 ingest, memory and ANN work with research results (#143)
- NEON per-row 1-bit screen kernel with its microbenchmark kill test (screen stays off); update changelog
- Gallop before AVX2 on skewed sizes; add intersection kernel bench

### Merge
- Integrate vector search improvements
## [0.6.1] - 2026-10-05

### Added
- Introduce IdentityRegistry enforcing W3C DIDs, Verifiable Credentials, and POSME Receipts for queries
- Add Phidata integration and fix broken Rust examples
- Pivot to Zero-Trust Edge Architecture (FHE-Lite, AGPL-3.0, SIMD)
- Python bindings + PyPI packaging for holographic-vsa (maturin/pyo3)
- PhaseResonator reusable-index API + clean re-export + doctest (§20 capability)
- Counting membership store with Poisson z-score readout (4x Bloom capacity)
- Real SHA-256 commitment for verifiable phasor mutation (lane 3)
- Multi-hop reasoning over the phasor memory (retrieve_path); update changelog [skip ci]
- PhaseGraph -- phasor relational memory with relation algebra + retrieval
- Persist ConnectionGraph via its event log; survives restart; update changelog [skip ci]
- ConnectionGraph -- plastic event-sourced relation store, wired into engine; update changelog [skip ci]
- Trust-anchored provenance verification and sharded ANN persistence
- Runnable cross-verification of the cogmem C2PA sample
- Add provenance system with COSE, VCs, C2PA, JUMBF, Sigstore, KERI, CAWG
- Add research-grade benchmarks, scaling analysis, and visualizations
- Add sparse Clifford algebra multivector type (CliffordVec)
- Add Hopfield-Fenchel-Young energy-based associative retrieval
- Multi-scale encoding, morphological decomposer, fault-tolerant federation
- Improve SOTA for analogy, planner, and concept synthesis
- Add cost/total_cost fields to planner N-API types
- Evidence-weighted multi-hop confidence, ranked results
- Expose cleanup_vector N-API method for standalone Hopfield denoising; cargo fmt
- Add agency layer (GoalStore, Planner, QuestionGenerator, SelfModifier)
- Add cognition layer, distributional refiner, CI coverage; cargo fmt formatting
- Integrate meaning memory into HmsCore, wire write/delete paths (G5)
- AtomMemory, CompositeMemory, TripleStore, RuleStore, Decomposer (G3)
- Shared utilities + IndexedMemory with Hopfield attractor (G1-G2)
- Rename to holographic-memory, fix npm logo, update all URLs
- Graph engine with multi-hop traversal, inference, temporal, federated queries
- Complete security integration, DP wiring, docs, LF readiness
- Add security features behind feature flag for LF Decentralized Trust readiness
- Migrate to writerslogic org, add npm publish pipeline
- Eliminate remaining gaps, expose train_nsg/train_ivf via N-API
- Expose diffusion config through HmsConfig and N-API
- Configurable thresholds, N-API config constructor, status getters
- Add query_sequence, elevate test coverage for weak features
- Add multi-shard support with auto-sharding
- Initial release of Holographic Memory System (HMS)

### Changed
- Remove dead self-inverse resonator; move ResonatorConfig to phase_resonator
- Extract meaning_ctx() helper shared by structural_query and multi_hop
- Gate experimental VSA modules behind experimental feature
- Migrate HMS agent identity from did.cose to CAWG ICA
- Deduplicate RNG pruning, unify patterns, add doc comments
- Eliminate dead code, add delete/compact with persistence
- Remove redb dependency, use in-memory FxHashMap with arena log persistence

### Documentation
- Update changelog [skip ci]
- State the AGPL-3.0-or-later license in the security policy
- Update changelog [skip ci]; release 0.6.1
- Rewrite README to highlight Zero-Trust Enterprise Security and Python SDK
- State the testing policy explicitly in CONTRIBUTING.md (#66)
- Sync changelog (#54)
- Align guidance and track deferred production work (#52)
- Update changelog [skip ci]
- Update changelog [skip ci]
- Standardize badges (add OpenSSF Scorecard; consistent order/format)
- Update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]; update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]; story_memory -- HMS reasoning memory serving a writer (scrivener-mcp)
- Update changelog [skip ci]; update changelog [skip ci]
- Update changelog [skip ci]; update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]; update coverage badge [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]
- Restructure README with collapsible sections
- Update changelog [skip ci]
- Update changelog [skip ci]
- Rewrite README — fix logo for npmjs, restructure with quick start first, improve clarity
- Update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]
- Update changelog [skip ci]
- Add agent-provenance stack cross-reference to README
- Update changelog [skip ci]
- Update all documentation for v0.5.0 accuracy

### Fixed
- Remove unimplemented security claims and retired cloud code
- Add missing experimental feature gate to zero_trust_demo
- Resolve CodeQL alerts and README formatting
- Resolve clippy::chunks_exact_to_as_chunks lint regression on main (#61)
- Resolve workflow code scanning alerts (#53)
- Give relations a distinct magic byte (0xFA), accept legacy 0xFE on read
- Close remaining provenance trust-anchor gaps (cawg, vc-only records)
- Use sort_by_key to satisfy clippy 1.96 unnecessary_sort_by
- Repair --all-features build (port SCITT to ureq 3 API, drop dead CliffordVec bench, gate provenance example)
- Allow CDLA-Permissive-2.0 license from webpki-roots via ureq
- Replace bare unwrap() with expect() or total_cmp in production code
- Remove dead CliffordVec code and fix clippy warnings
- Perf and safety improvements from audit; update coverage badge [skip ci]
- 5 bugs from audit (deadlock, double-decay, over-count, double-start, stale-used)
- Use sort_by_key for clippy on newer Rust
- Resolve all clippy warnings for CI
- Quality pass on G1-G4 code
- Resolve 15 audit findings (3 critical, 8 high, 4 medium)
- Crash-safety, error propagation, and compaction correctness
- Propagate errors from shard insert/remove, guard ShardManager invariant
- Use .clamp() instead of .max().min() to satisfy clippy

### Performance
- Optimize Zero-Trust FHE-Lite key generation and eliminate string cloning in hot loops
- Use posting-list candidate generation for synthesizeConcepts (>500 vectors)

### Security
- Remediate repository alerts and dependencies (#38)
- Harden signing-key file perms, zeroize copies, bound JUMBF recursion

### Assets
- Static transparent logo from first frame, text removed
- Replace logo with self-contrasting node-graph mark (animated gif + static svg), drop garbled-text variants

### Deps
- Land 10 Dependabot major bumps with API fixes (#26)

