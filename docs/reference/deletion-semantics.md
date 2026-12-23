# What a delete leaves behind

Experiments on what remains after a record is forgotten, each with the command that runs it
and what it printed. The programs assert nothing: their output is the result. Release 0.8.2 and the
code after it are recorded side by side, with the commit and machine, in
[`benchmarks/results/deletion_semantics_v2`](https://github.com/writerslogic/warm/tree/main/benchmarks/results/deletion_semantics_v2).
Experiments 1, 2, 3 and 5 print the same from both, apart from timings and `gen-*` directory names.
Experiment 4 was run on 0.8.2 only; its output is
[`raw-image.txt`](https://github.com/writerslogic/warm/blob/main/benchmarks/results/deletion_semantics_v1/raw-image.txt).
[Experiment 6](#6-each-delete-call-on-the-raw-image) is where they differ.

`forget` has three modes:

| Mode | Options | When it returns |
|---|---|---|
| Default | `purge: true`, `synchronous: false` | The delete and a pending purge are durable. The next compaction, the next writable open or the 64th waiting purge overwrites the old data. |
| Synchronous purge | `purge: true`, `synchronous: true` | The store's current files no longer hold the data: the old ones are overwritten and unlinked. |
| Logical delete | `purge: false` | The record is out of every query. The journal keeps it until a later compaction. |

These are the defaults of the engine and of every client but one: the JavaScript HTTP client's
`forget` sends `purge: false` unless the call sets it.

A synchronous purge overwrites the files the store has now. A file that an earlier compaction or
checkpoint unlinked without overwriting is out of its reach;
[scrub every compaction](#scrub-every-compaction) closes that.

## Limits

- The stores are synthetic and small: 53 to 578 records in the experiments, 10,000 and 100,000 in
  the cost measurement.
- The stores are plaintext, except in experiment 5.
- The raw scans cover ext4 on a loop image, and no other filesystem or physical device.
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
recorded supersession links and subjects. It does not look for other records that repeat the value.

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

## 6. Each delete call on the raw image

**Question.** After each call that removes or rewrites data, are the deleted record's bytes still in
the filesystem's blocks?

```sh
cargo build --release --locked --example deletion_semantics_blocks
scripts/deletion-semantics-blocks.sh target/release/examples/deletion_semantics_blocks   # Linux; uses sudo
```

**Observed.** One plaintext store per ext4 image. In every case the record was on the image before
the calls and a kept record was on it afterwards. "Present" means bytes of the deleted text were
found. "Absent" means none were.

| Calls after the record is written | 0.8.2 | Later code | Later code, scrub every compaction |
|---|---|---|---|
| Logical delete | present | present | not measured |
| Logical delete, `compact()` | present | present | absent |
| Logical delete, `compact_scrubbing()` | absent | absent | not measured |
| Default `forget`, on return | present | present | not measured |
| Default `forget`, `compact()` | absent | absent | not measured |
| Default `forget`, `compact_scrubbing()` | absent | absent | not measured |
| Default `forget`, close and reopen | absent | absent | not measured |
| Default `forget`, 63 purges waiting | present | present | not measured |
| Default `forget`, 64th purge | absent | absent | not measured |
| Default `forget`, background compaction, `compact_scrubbing()` | **present** | absent | absent |
| Synchronous purge | absent | absent | absent |
| `compact()`, then synchronous purge | present | present | absent |
| Close that writes a checkpoint, reopen, synchronous purge | present | present | absent |
| Close, reopen, synchronous purge | present | present | absent |
| Synchronous purge of another record, then of this one | present | present | absent |

- The background compaction row was a defect: with a purge waiting, the compaction unlinked the
  files without overwriting them. It now overwrites them. The row uses a store that first deletes 512
  other records, so that the rewrite cannot simply reuse the freed blocks.
- The `compact()`, then synchronous purge row uses the same 512 records. Without them both versions
  read "absent", which is block reuse, not erasure: the case is inconclusive there, and so is the
  background compaction case on 0.8.2.
- "Absent" is what one run on one filesystem found. It cannot separate an overwritten block from a
  freed block that something else was written to.

## Scrub every compaction

Off by default. It makes the store zero and sync every file it retires before unlinking it, at every
compaction and checkpoint and when the text cache is replaced, so a later purge has no earlier copy
it cannot reach.

| Surface | Setting |
|---|---|
| Rust | `WarmConfig::scrub_every_compaction` |
| Node | `scrubEveryCompaction` |
| Python | `scrub_every_compaction` |
| `warm-server`, `warm-mcp` | `--scrub-every-compaction` (`WARM_SCRUB_EVERY_COMPACTION`) |

- It applies while the store is open with it set, and is not recorded in the store. Every process
  that writes the store needs it, from the first write: a file retired without it stays in free
  blocks.
- It does not reach `warm-server`'s vector index, snapshots, copies or anything below the filesystem.
- A file with another hard link, such as one made by `cp -al` or `rsync --link-dest`, cannot be
  overwritten without changing the copy. A purge then fails and stays pending.

**Cost.** Median of 7 rounds, plaintext stores, Intel Core Ultra 9 185H, Linux (WSL2), ext4 on a
virtual disk ([recorded output](https://github.com/writerslogic/warm/blob/main/benchmarks/results/deletion_semantics_v2/new/cost.txt)).
It writes as many zeros as the retired files hold, so it depends on the disk.

| Records (store size) | `compact()` off | on | Close and reopen off | on |
|---|---|---|---|---|
| 10,000 (14 MB) | 123 ms | 143 ms | 165 ms | 177 ms |
| 100,000 (135 MB) | 839 ms | 887 ms | 1,675 ms | 1,717 ms |

At 100,000 records the medians with it on were 49 ms (`compact()`) and 43 ms (close and reopen)
higher, and the ranges of the rounds with it off and on overlapped.

## The server vector index

`warm-server` keeps the vectors it is given in `<tenant>/vindex/rows.log`, outside the engine store.
It is not encrypted, also when the tenant's store is. A delete appends a removal frame. The earlier frame, with the record's ID and vector, stays in the
file until index maintenance rewrites it, after a purge as before: neither `synchronous=true` nor
`--scrub-every-compaction` reaches it, and the rewrite does not overwrite the old file. A vector can
reveal what the text it was made from was about. Treat the index directory as holding deleted
records until the disk it is on is destroyed or encrypted under a key you discard.
