# Reproduce the bounded evidence comparison

Run from the WARM checkout with Python 3.11 and a locally installed candidate
`warm-python` wheel. Build the wheel with Maturin from this worktree. The comparison
checks the installed selector against the frozen source manifest.

Use the HotpotQA and 2Wiki validation Parquets, Granite embedding pack and
FLAN-T5-small checkpoint from the previous input manifest. The command verifies
their content digests. The reader environment uses NumPy 2.4.6, PyArrow 26.0.1,
tiktoken 0.14.0, zstandard 0.25.0, PyTorch 2.8.0 CPU, Transformers 4.56.2 and
SentencePiece 0.2.1. Build the local `warm-embed` CLI with
`cargo build --locked --release -p warm-rust --bin warm-embed --features cli,local-embed`.
[Pinned input files](../contextual_evidence_20261201/REPRODUCE.md)

Set `hotpot`, `wiki`, `pack` and `flan` to the input paths. Set `reader` to the
Python executable in the candidate environment and `run` to a new output directory.

```sh
OPENBLAS_NUM_THREADS=1 RAYON_NUM_THREADS=4 TOKENIZERS_PARALLELISM=false \
  uv run --no-project -- "$reader" benchmarks/public/bounded_evidence/compare.py \
  --hotpot "$hotpot" --wiki "$wiki" --pack "$pack" --flan "$flan" \
  --warm-embed "$PWD/target/release/warm-embed" --work "$run/input" --out "$run/result"
```

When reusing the prepared input directory, add `--prepared` and set `--work` to
that directory. The command reconstructs the expected question, label and source
inventory hashes from the pinned datasets. It evaluates all controls, checks paired
case IDs and records a separate live profile for each measured retrieval arm. Each
family emits a `comparison.json` with case IDs, bitsets, paired intervals and resource
measurements. Exit code 1 after writing `gates.json` means at least one frozen
acceptance check failed.

Quality scoring uses the same original publisher passage boundaries for every
main arm. The candidate's `joint_text_split` ablation uses its default parser.
The fixed reader evaluates identical prompts once and batches distinct prompts
without changing decoding. Its decoded exact-match bits and mean token F1 were
verified against the original single-input runner on both complete development
cohorts. Reader latency is measured as batch wall time divided by batch size.

Use `uv run --no-project -- "$reader" -m pytest -q tests/python/test_evidence_selection.py`
to verify exact UTF-8 chunk citations, alias collisions, ordinary and multihop
queries, effective intervals, opposing statements, absent evidence, updates,
deletion, retained revisions and reopen through the installed API.

The separate exact-storage control uses the existing Rust `warm-profile` helper.
Pass it to `storage.py --profiler` alongside the prepared `--work` and a new
`--out` directory. The command builds both lexical stores, profiles their
complete file sets, and compares their exact ranked hits and source bytes on
every confirmation query. [Build the storage profiler](../contextual_evidence_20261201/REPRODUCE.md)
