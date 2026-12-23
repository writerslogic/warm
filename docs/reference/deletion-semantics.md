# What a delete leaves behind

Five experiments on what remains after a record is forgotten, each with the command that runs it
and what it printed. The programs assert nothing: their output is the result. The recorded output,
with the commit and machine it came from, is in
[`benchmarks/results/deletion_semantics_v1`](https://github.com/writerslogic/warm/tree/main/benchmarks/results/deletion_semantics_v1).
Everything except timings and `gen-*` directory names is the same on every run.

`forget` has three modes:

| Mode | Options | When it returns |
|---|---|---|
| Default | `purge: true`, `synchronous: false` | The delete and a pending purge are durable. The next compaction or open overwrites the old data. |
| Synchronous purge | `purge: true`, `synchronous: true` | The old data is already overwritten and unlinked. |
| Logical delete | `purge: false` | The record is out of every query. The journal keeps it until a later compaction. |

## Limits

- The stores are small and synthetic: 53 to 501 records.
- The stores are plaintext, except in experiment 5.
- The raw scan covers ext4 on a loop image, and no other filesystem or physical device.
  It covers the logical delete and the synchronous purge, not the deferred scrub of a default `forget`.
- Nothing here covers flash translation layers, copy-on-write snapshots or backups, beyond the one
  directory copy in experiment 1.
- A scan finds bytes stored as they are. It does not find a term that is front-coded or compressed
  ([experiment 3](#3-a-store-without-text) shows how that hides terms), so the marker scans also
  look for each marker without its first bytes.

## 1. The store directory

**Question.** After a record is forgotten, which files in the store directory still contain its text?

```sh
cargo run --release --example deletion_semantics -- 1
```

**Observed.** Each store holds 200 filler facts and one fact with a unique marker.

| Step | Query finds it | Files with the marker |
|---|---|---|
| Logical delete | no | `vectors_data.bin/seg_0.bin` |
| Then close and reopen | not queried | `vectors_data.bin/seg_0.bin` |
| Then `compact()` | not queried | none |
| Default `forget`, on return (`purged: false`) | no | `vectors_data.bin/seg_0.bin` |
| Then close and reopen | not queried | none |
| Directory copy taken before that reopen | not queried | `vectors_data.bin/seg_0.bin` |
| Synchronous purge, on return (`purged: true`) | not queried | none |

A copy taken between a default `forget` and its scrub keeps the text, as a backup made in that window
would. No later operation on the store reaches the copy.

## 2. Facts derived from the deleted one

**Question.** Does deleting a source also delete what was written from it?

```sh
cargo run --release --example deletion_semantics -- 2
```

**Observed.** A source, a summary of it and a separate profile note all contain the same value. In
the first three cases the summary supersedes the source.

| Forget (synchronous purge) | Removed | Still returned with the value |
|---|---|---|
| The source | source | summary (current), profile note |
| The summary | summary | source (current again), profile note |
| The source with `include_chain: true` | source, summary | profile note |
| The subject the source and summary share | source, summary | profile note |

`purged: true` covers the records that were forgotten, not the value they contained. WARM follows
recorded supersession links, subjects and, with `includeDerived`, the `derivedFrom` lineage a
caller recorded. It does not delete other records that repeat the value; `residualCheck` lists
those that share distinctive terms (see [lineage and forgetting](../concepts.md#lineage-and-forgetting)).
The runs above record no lineage.

## 3. A store without text

**Question.** What can someone with a copy of the directory recover when every document was written
with `store_text: false`?

```sh
cargo run --release --example deletion_semantics -- 3
```

**Observed.** The store holds 501 documents. One contains a surname and a four-digit code.

- Search returns the target's ID and no text.
- Trying 1,000 candidate surnames gives one match, the right one.
- Trying all 10,000 four-digit codes gives one match, the right one.
- The true sentence scores 66.019. The best of 200 decoys from the same template scores 48.014.

A byte scan of the journal finds some stemmed terms whole (`patient`, `admit`, `invoic`) and not
others (`tuesday`, `door`, the surname, the code). The missing ones are not protected. The cause is in
the [format code](https://github.com/writerslogic/warm/blob/main/src/core/documents/binary.rs), not in
the printed output: each journal frame holds a sorted, front-coded dictionary of its terms: a term is stored without the
bytes it shares with the term before it. `patient` follows `on`, shares nothing and is stored whole.
`tuesday` follows `to` and is stored as `uesday`; the scan finds that, and the surname without its
first letter. Decoding the dictionary gives every term, so an attacker needs no guessing to list the
vocabulary.

## 4. The raw filesystem image

**Question.** After the files are clean, do the filesystem's blocks still hold the text?

```sh
bash scripts/deletion-semantics-raw-image.sh   # Linux; uses sudo to mount a loop image
```

**Observed.** Each store is written to an ext4 image, which is then unmounted and scanned whole. Every
store also has a survivor record, which the scan must find.

| Delete | Hits, one store per image | Hits, all three stores on one image |
|---|---|---|
| Logical delete only | 1 | 1 |
| Logical delete, then `compact()` | 1 | 0 |
| Synchronous purge | 0 | 0 |

An ordinary `compact()` unlinks the old segment without overwriting it, so the text stays in free blocks
until something else is written there. On the shared image, the store written next reused those
blocks, so that zero does not show erasure. A purge overwrites the old segment with zeros before
unlinking it, and its zero holds on an image of its own.

## 5. Encryption at rest

**Question.** What can someone with the directory of an encrypted store read without the key?

```sh
cargo run --release --features security --example deletion_semantics_encrypted
```

**Observed.** The store holds 300 filler records and one marked record. Its master key is kept outside
the directory. A plaintext store with the same records is the control for the scan.

**Contents.** The marked text, record ID, subject, source URI, metadata key and metadata value appear in
no file. The same scan finds all six in the plaintext control.

**Plaintext files.** `store.json` gives the schema version, dimensions, encoder names, metric, key
scheme and whether the store is encrypted. `vectors_data.bin/format.json` gives the arena version and
segment size. The checksum files, an 8-byte audit header and the last writer's process ID in
`.hms.lock` are also readable.

**Names and sizes.** The closed store has 9 files and 1,078,346 bytes, not counting `.hms.lock`. No
file name contains record data; `key.check` marks the store as encrypted. The journal's frame headers are not encrypted, so a reader can count
the 301 writes and see the length of each.

**Changes.** Each is measured on its own copy of the closed store.

| Change | Total size | Journal frames |
|---|---|---|
| Open and close | +0 bytes | 301 to 301 |
| Add a record with 34 bytes of text | +62 bytes | 301 to 302 |
| Add a record with 1,689 bytes of text | +1,717 bytes | 301 to 302 |
| Default `forget` | +23 bytes (`purge.pending` appears) | 301 to 302 |
| Default `forget`, then the next open | +213 bytes | 301 to 300 |
| Synchronous purge | +213 bytes | 301 to 300 |

Both additions grew `documents.text` by the length of the text plus 28 bytes, so someone comparing two
copies could compute the exact text length of either record. Longer records, which are split into
several chunks, were not measured. After a purge the total is larger because the
new generation adds small files, while `documents.text` shrinks by the forgotten record's 54 bytes of
text plus 28.

**Opening a copy.**

| Key | Result |
|---|---|
| Another store's key | `the master key at <path> does not open this store (wrong key, or key.check is damaged)` |
| No key | `the store is encrypted but its master key is missing at <path>` |
| Wrong passphrase, on a passphrase store | `cannot decrypt arena frame at 0: wrong passphrase, or the store is corrupted` |
| Default key location | Opens and returns the text |

With no key path configured, `master.key` is inside the store directory, so a copy of the directory
includes the key. [Security](../security.md#encryption-at-rest) covers where else to keep it.
