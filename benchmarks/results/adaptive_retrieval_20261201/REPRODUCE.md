# Reproduce the adaptive retrieval experiments

Run from the WARM root. The 0.8.0 candidate provides the native store and embedding APIs. Build the local embedding CLI with `cargo build -p warm-rust --locked --release --bin warm-embed --features cli,local-embed`. Set `wheel` to the locally built 0.8.0 native wheel and use the same Granite pack for indexing and query inference. The earlier input manifest pins the corpus files, Granite pack and FLAN-T5-small checkpoint. [Input manifest](../contextual_evidence_20261201/REPRODUCE.md)

```sh
code=benchmarks/public/adaptive_retrieval
reader_code=benchmarks/public/contextual_evidence/readers.py
results=benchmarks/results/adaptive_retrieval_20261201
sha256sum -c "$results/confirmation-source.sha256"
uv venv "$work/env" --python 3.11
python="$work/env/bin/python"
uv pip install --python "$python" "$wheel" numpy==2.4.6 pyarrow==26.0.1 \
  tiktoken==0.14.0 zstandard==0.25.0
uv pip install --python "$python" --index-url https://download.pytorch.org/whl/cpu torch==2.8.0
uv pip install --python "$python" transformers==4.56.2 sentencepiece==0.2.1
export OPENBLAS_NUM_THREADS=1 RAYON_NUM_THREADS=4 TOKENIZERS_PARALLELISM=false
hotpot_threads=10
wiki_threads=8
uv run --no-project -- "$python" "$code/dataset.py" hotpot "$hotpot" "$work/hotpot" \
  --warm-embed "$PWD/target/release/warm-embed" --pack "$pack" --threads "$hotpot_threads"
uv run --no-project -- "$python" "$code/dataset.py" wiki "$wiki" "$work/wiki" \
  --warm-embed "$PWD/target/release/warm-embed" --pack "$pack" --threads "$wiki_threads"
for corpus in hotpot wiki; do
  uv run --no-project -- "$python" "$code/run.py" index "$work/$corpus"
  uv run --no-project -- "$python" "$code/run.py" build "$work/$corpus"
done
```

## Diagnostics, confirmation and reader

```sh
uv run --no-project -- "$python" "$code/run.py" score "$work/hotpot" \
  --arms ranked,ranked_paragraphs,postings,adjacency --diagnose --out "$work/diagnosis.json" \
  --contexts "$work/diagnosis-contexts.jsonl"
uv run --no-project -- "$python" "$reader_code" read "$work/diagnosis-contexts.jsonl" \
  "$flan" "$work/diagnosis-reader.json" --threads 3 --arms ranked,adjacency,oracle
arms=ranked,ranked_paragraphs,ranked_tight,hybrid_blend,postings,titles,adjacency,adjacency_lead,adjacency_pair_lead,lexical_adjacency_lead,acquire_original_lead,acquire_unpinned_lead,gaps_lead,planned_gap_lead,planned_gap_open_lead,planned_gap_unchecked_lead
reader_arms=ranked,adjacency_pair_lead,lexical_adjacency_lead,gaps_lead,planned_gap_lead,planned_gap_open_lead
for corpus in hotpot wiki; do
  uv run --no-project -- "$python" "$code/run.py" score "$work/$corpus" --split confirm \
    --arms "$arms" --pack "$pack" --threads 2 --out "$work/$corpus-confirm.json" \
    --contexts "$work/$corpus-confirm-contexts.jsonl"
  uv run --no-project -- "$python" "$reader_code" read "$work/$corpus-confirm-contexts.jsonl" \
    "$flan" "$work/$corpus-reader.json" --threads 3 --arms "$reader_arms"
  uv run --no-project -- "$python" "$code/qualify.py" citations "$work/$corpus" \
    "$work/$corpus-confirm-contexts.jsonl"
done
uv run --no-project -- "$python" -m unittest discover -s "$code" -p 'test_*.py' -v
```

The saved 2Wiki reader run used four threads. Its extra headroom diagnosis uses `--split confirm --arms ranked --diagnose` with cached embeddings. The three development results identify their arms in each JSON file. Use those lists with `run.py score` on the Hotpot development split.

## Deployment work and supported platforms

Use one process per arm for warm latency, RSS and the first request after reopening. For the main comparison, run hybrid adjacency and the planner serially on each host after reader and build jobs finish. The Linux run used best-effort `posix_fadvise` and two embedding threads. The fixed first question was queried in five separate processes for the cold series. Each total is store/index open wall time plus model load wall time plus the first query. Word matching, source materialization and exact context tokenization are in query wall time. Reader inference has its own timing.

```sh
for corpus in hotpot wiki; do
  for arm in ranked_tight ranked adjacency_pair_lead lexical_adjacency_lead gaps_lead planned_gap_lead planned_gap_open_lead; do
    uv run --no-project -- "$python" "$code/run.py" score "$work/$corpus" --split confirm \
      --arms "$arm" --pack "$pack" --threads 2 --evict --out "$work/$corpus-$arm.json"
  done
  for trial in 1 2 3 4 5; do
    for arm in adjacency_pair_lead planned_gap_lead; do
      uv run --no-project -- "$python" "$code/run.py" score "$work/$corpus" --split confirm \
        --take 1 --arms "$arm" --pack "$pack" --threads 2 --evict --out "$work/$corpus-$arm-cold-$trial.json"
    done
  done
  uv run --no-project -- "$python" "$code/qualify.py" lexical "$work/$corpus" "$work/$corpus-lexical"
done
```

The Windows x64 run used a local MSVC-target build of `--lib --features python,local-embed` and CPython 3.11.16. It ran on the actual Windows host. Copy the benchmark sources and prepared inputs to a Windows filesystem, then build a new store with `run.py build` before running the per-arm `score` commands. Use `--pack` for the `ranked`, `adjacency_pair_lead`, `lexical_adjacency_lead` and `planned_gap_lead` arms. Run the same native API tests. The recorded Windows build used the MSVC 14.44 and Windows SDK 10.0.26100 import libraries with the Linux `lld-link` cross linker and `PYO3_CROSS_LIB_DIR` pointing to the Windows Python `libs` directory. The built `writerslogic_warm.dll` was loaded as `writerslogic_warm.pyd`.

The source materialization count includes repeats and exact lookup attempts. The source byte count is UTF-8 bytes returned from WARM. Linux storage uses allocated store file bytes. Windows uses file lengths. Each indexed deployment includes its title directory and necessary sidecar files. The independent lexical profile measures a new native store without dense values or an embedder. Timing is host-specific.
