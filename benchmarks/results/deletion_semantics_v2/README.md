# Deletion semantics, v2

Release 0.8.2 beside later code, explained in
[`docs/reference/deletion-semantics.md`](../../../docs/reference/deletion-semantics.md).

| File | Command |
|---|---|
| `0.8.2/plaintext.txt`, `new/plaintext.txt` | `cargo run --release --example deletion_semantics -- all` |
| `0.8.2/encrypted.txt`, `new/encrypted.txt` | `cargo run --release --features security --example deletion_semantics_encrypted` |
| `0.8.2/raw-blocks.txt`, `new/raw-blocks.txt` | `scripts/deletion-semantics-blocks.sh target/release/examples/deletion_semantics_blocks` |
| `new/cost.txt` | `cargo run --release --example deletion_semantics_blocks -- cost <dir> <records>`, 10,000 and 100,000 records |
| `sync-purge-cost.txt` | `cargo run --release --example deletion_semantics -- 1`, 11 alternating runs per version, the `cost` line in ms |

- Code: `0.8.2` is the engine of release 0.8.2 (commit d26daad), with the examples and script added
  on top. Its `plaintext.txt` and `encrypted.txt` are those of v1, and the `+scrub` cases do not
  exist there. `new` is commit 2084a7b.
- Each raw-blocks column gives hits for the whole marker, its first 12 bytes and the marker without
  its first 5 bytes, for the deleted and the kept record, before and after the case's calls.
- Machine: Intel Core Ultra 9 185H, 22 threads, 27 GiB memory, Linux (WSL2), ext4 on a virtual disk.
- Recorded 22 and 23 December 2026.
- Repeat runs of the plaintext and encrypted experiments differ only in timings and `gen-*` directory names.
