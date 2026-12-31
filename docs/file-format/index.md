# File format

What another tool needs to know to read, verify or migrate a WARM store. The format is derived
from the code and checked by committed golden stores under `tests/golden/`, which
`tests/format_*.rs` read. Integers are little-endian; CRC32 is the IEEE polynomial. The
compatibility promise is in [security](../security.md#stability-and-compatibility).

## Layout

A store is one directory, created on first open.

```
<store>/
  .hms.lock                  exclusive flock; not part of the data
  store.json  store.json.crc32
  vectors_data.bin/          the arena (a directory): format.json, seg_*.bin journal segments,
                             and after a compaction CURRENT and gen-*/ generations;
                             seg_documents.*.bin are a cache, not segments
  documents.text             cache, rebuilt if discarded
  indices.json               cache
  nsg_index*.bin ivf_index*.bin   caches
  shard_meta.json            shard count after auto-sharding
  encryption.salt            encrypted stores with a passphrase only
  audit.bin  hms_signing.key  hms_provenance.key  provenance_log.jsonl*  kel.json
```

`.hms.lock`, `hms_signing.key` and other `hms` names are fixed identifiers of the on-disk format and
are not renamed. `warm-server` keeps one store per tenant at `<data-dir>/tenants/<hex(utf8 tenant
name)>/`. A snapshot is a copy of the whole directory taken while no engine holds the lock;
`warm-admin migrate` makes a verified copy.

## Journal

Writes are appended as frames to arena segments. Each frame has a header with a CRC32, optional LZ4
compression and an end marker. A torn tail is truncated on open; corruption before the tail is an
error. The payload is a transaction of mutation records. `HMS-TXN-3`, written now, is binary, with
one sorted front-coded term dictionary per frame; `HMS-TXN-2` is a JSON array. Both are read.

A frame that commits a [bookmark](../reference/api.md#bookmarks) is an `HMS-TXN-4` frame, in a store
of any schema: the binary body of `HMS-TXN-3`, whose last mutation is the bookmark (tag 3, then its
length and up to 1024 bytes). The last such frame holds the store's bookmark. A compaction writes it
again in a frame of its own, before the documents' frames or beside a checkpoint. A release that reads only
versions 2 and 3 therefore refuses the store ("journal frame format HMS-TXN-4 is newer than the
supported HMS-TXN-3"), and writes nothing to its journal. `store.json` keeps its schema, and a store
without a bookmark has no such frame.

Compaction writes a new
generation, verifies it, and switches `CURRENT` atomically. The document store can also be
checkpointed to `documents.ckpt` so that replay starts after it.

A store of memory facts keeps its journal, whose history a checkpoint would end. A flush or close
writes an image of the documents beside the segments instead, in the checkpoint's format:
`seg_documents.a.bin` or `seg_documents.b.bin`, and `seg_documents.meta.bin`, which names the file
and the last frame it covers with a CRC32 of each, and the bookmark at that point. The next writable open maps the image and replays
only the frames after it. The image is a cache: one that is missing, damaged or of another journal
means a full replay, and releases that do not know it ignore it. It leaves out text hypervectors,
which are read back from the journal when something needs them. Compactions and purges remove it with
the segments, overwriting it whenever they overwrite those.

### Write acknowledgment

WARM syncs authoritative journal frames before it acknowledges a committed write. A batch shares
one sync and one recovery boundary. Reopen truncates an incomplete tail and restores the last
complete transaction. Writable stores keep one exclusive writer. A storage error can leave the
operation outcome uncertain, and a post-commit maintenance error can occur after the frame was
made durable. Check the typed error and reconcile before retrying.

`flush()` writes pending store data and derived caches. Derived indexes can be reconstructed from
the journal. Sync guarantees depend on the filesystem and storage device honoring the host's
sync calls. Compaction publishes a verified generation using an atomic pointer update. Verified
deletion describes the live store and its retained generations. It provides no guarantee for
storage blocks, external replicas, or prior backups. A purge overwrites what it replaces; blocks
freed by an earlier compaction, checkpoint, open or purge are overwritten only in a store that runs
with `scrub_every_compaction`, and `warm-server`'s vector index is not scrubbed
([what a delete leaves behind](../reference/deletion-semantics.md)).

## Versions

Each artefact has its own version; a store is the combination. The same numbers are constants in
`src/core/format/mod.rs`, and `tests/format_golden.rs` fails if one moves without a golden store.

| Artefact | Where | Current | Readable |
|---|---|---|---|
| Arena manifest | `vectors_data.bin/format.json` `version` | 4 | 2, 3, 4 (no manifest is read as 2) |
| Store schema | `store.json` `version` | 6 by default; 7 with vector records | 2 to 7 |
| Document checkpoint | `documents.ckpt` magic | 2 | 1 to 2 |
| Journal payload | magic `HMS-TXN-3\0`; `HMS-TXN-4\0` with a bookmark | 3, 4 | 2, 3, 4 |
| Vector updates | `HMSVUP01`, `HMSVRW01`, `HMSVLG01` | 1 | 1 |
| Memory stamp | `mem1:` / `_mem.v` | 1 | 1 |

The memory stamp of a conversation turn also holds `"turn": {"s": sessionId, "p": position,
"r": role}`. The stamp stays version 1: a release without turns ignores the key, and the neighbour
links are derived when the store is indexed, so none are on disk. A turn written by `warm-mcp` is a
document with the reserved metadata keys `hms.session`, `hms.position` and `hms.role`.

A fact stored with `aliases` keeps them in the stamp as `"aliases": [name, …]`. A release without
them ignores the key and drops it from any fact it rewrites.

Release 0.8.2 opens such a store and recalls its turns as facts. A 0.8.2 binary that rewrites
a turn's stamp drops `turn` from it: forgetting a fact the turn superseded did so when tested.
The turn then has no role or position, and its neighbours link past it.

A store keeps its schema on ordinary open. Enabling `vectorRecords` on schemas 2 to 6 needs
`warm-format upgrade`, which copies into a new destination, verifies it, then publishes it; it never
changes a store in place. Older readers reject schema 7 before replay. Stores without `store.json`
are refused; rebuild them with `warm-admin reencode`.

### Derived tables

A version 4 checkpoint can end with a derived section (feature bit `0x2` in header word 3): the
norm cache, per-slot classes and word counts, rank tables, window bounds and dense nibble tables
that a query would otherwise compute at open. They are a function of the index and are checked
against it when the checkpoint opens; a mismatch recomputes them. A build that predates the
section rejects the unknown feature bit. Only a store whose `format.json` carries
`"derived_tables": true` writes the section, and only a store created by a build that has the
field carries it. An older store keeps writing version 4 checkpoints without the section, which an
older build still reads; opening it, writing to it and compacting it never add the field. The tables
are then computed at each open. `warm-format upgrade` writes a new store with the field set and
leaves the source untouched; the copy keeps its existing checkpoint as it was, so the tables are
written at the copy's next compaction, and until then it opens like the old store.

A checkpoint of at most 32,768 slots, the size the unpruned ranker serves, also stores in the
derived section (block kind 4 of layout 2) the length normalization of every slot under
the default BM25 constants and the `(slot, weight)` pairs of its longest lists with more than 128
postings: longest first, 16 bytes of entry head plus 12 per posting, within the direct tables'
byte budget `max(32 MiB, min(512 MiB, index/8))`. The weights are the exhaustive scorer's own
expression, so a query adds them in posting order and scores are bit-identical. The pairs cost
space: a small store's index grows by 2 to 3 times (see the PR that introduced them for sizes).
A build that knows only layout 1 (0.7.5) finds a header word it does not match, computes its
tables and ignores the new bytes; a layout-2 build without kind 4 skips the block. Either opens
such a store and ranks the same; no manifest field is involved. A section without the block
(layout 1, or a writer that did not store it) is still read: the norms and weights are computed
at open. An unknown layout or block kind is never refused.
`WARM_SMALL_TABLES=0` opens without them.

The header's `k1` and `b` words (the third and fourth) are the store's BM25 constants, the ones every
BM25-dependent table above is built for: 1.2 and 0.75 unless the store's `document_checkpoint.bm25_k1`
and `bm25_b` configuration was set when the checkpoint was written (compaction, fold or `flush`).
Those constants are also the default of a document search that sets no `bm25K1`/`bm25B`, so a store
with 0.9 and 0.4 ranks as Lucene's `BM25Similarity(0.9, 0.4)` without per-query options.
A query that sets other constants is still exact; it computes its own tables instead of reading
these. Tables are built only for constants where the score is the plain saturation form
`idf * tf * (k1 + 1) / (tf + k1 * norm)`: `k1 <= 1`, or the defaults; any other constants store no
BM25 tables and every query computes them. The header words are the only change to the layout, so a
default store is byte-identical to one written before the option existed, and an older build that
opens a store with other constants finds header words that differ from its own, computes its tables
and ranks under its defaults. Opening a store under constants different from its header's computes
the tables for the opened constants and leaves the file alone; the next checkpoint writes them.
`WarmCore::search_lexical` takes its constants from `LexicalOptions`, whose defaults are 1.2 and 0.75.

## Encryption

Requires the `security` feature. With it compiled in, a new store is encrypted unless
`security.plaintext = true` or `WARM_ENCRYPTION=off`. The key scheme is chosen once, at creation,
and recorded in `store.json`.

| Request | Result |
|---|---|
| default | 32 random bytes in `<store>/master.key` (mode 0600), `key_scheme: "master-key"` |
| `security.encryption_enabled` with a passphrase | Argon2id-derived key; `encryption.salt` holds the salt |
| `security.plaintext = true` or `WARM_ENCRYPTION=off` | plaintext store |
| `WARM_ENCRYPTION=on` | encryption demanded; an error without `security` |

AES-256-GCM covers arena frame payloads, persisted index caches and the `documents.text` segment.
It does not cover `store.json`, file names, sizes, topology or salts. `key.check` lets a wrong key
fail on open even for an empty store. A missing key is an error and is never replaced; deleting
the key file destroys the store. A plaintext store written by an earlier release stays plaintext;
to encrypt it, re-encode its documents into a new store.

## Verify

```sh
warm-format verify <store-or-data-dir> [--passphrase-env VAR] [--deep] [--json]
warm-format plan <store>
warm-format upgrade <source> <destination> [--dry-run]
warm-format versions
```

`verify` checks every store under a server data directory without modifying it, reports findings
with codes and exits nonzero on failure. Without `--passphrase-env`, an encrypted store is checked
for framing and CRC32 only. `--deep` also opens a private copy and compares it with the journal.
Build it with `cargo build --release --features cli --bin warm-format`.
