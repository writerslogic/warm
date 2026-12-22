# Deletion semantics, v1

Recorded output of the experiments explained in
[`docs/reference/deletion-semantics.md`](../../../docs/reference/deletion-semantics.md).

| File | Command |
|---|---|
| `plaintext.txt` | `cargo run --release --example deletion_semantics -- all` |
| `raw-image.txt` | `bash scripts/deletion-semantics-raw-image.sh` |
| `encrypted.txt` | `cargo run --release --features security --example deletion_semantics_encrypted` |

- Code: engine of release 0.8.2 (commit d26daad), with the examples and script as added on top of it.
- Machine: Intel Core Ultra 9 185H (11 cores, 22 threads), 27 GiB memory, Linux (WSL2).
- Tools: rustc 1.99.1, mke2fs 1.47.0. Recorded 21 December 2026.
- Repeat runs differ only in timings and `gen-*` directory names.
