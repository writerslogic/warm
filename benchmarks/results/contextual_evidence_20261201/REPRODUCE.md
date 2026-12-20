# Reproduce the experiment

Run from the WARM root. The harness runs locally with Python 3.11, the WARM Rust build, public dataset files and local weights. Timing uses process wall time on an Intel Core Ultra 9 185H Linux host. The commands record the embedding and reader thread counts.

## Inputs

Set `work` to a writable experiment directory outside the checkout. Prepare a Granite 30M English int8 WARM pack at `pack` and confirm its SHA-256 is `6a1cc24734a57e4524ecdab1466b2c14535a059b393c76c418ca458ec29602dd`. The WARM `local-embed-download` feature supplies the pinned pack fetch command. Use the candidate version being measured for native footprint runs.

```sh
code=benchmarks/public/contextual_evidence
mkdir -p "$work"/{data,hebrew,flan-t5-small,llmlingua-2-bert-base-multilingual-cased-meetingbank}
hotpot="$work/data/hotpot.parquet"
wiki="$work/data/2wiki.parquet"
curl -fsSL 'https://huggingface.co/datasets/hotpotqa/hotpot_qa/resolve/1908d6afbbead072334abe2965f91bd2709910ab/distractor/validation-00000-of-00001.parquet' -o "$hotpot"
curl -fsSL 'https://huggingface.co/datasets/framolfese/2WikiMultihopQA/resolve/fe713bfbd1afbca1a65246741a75890405d56a3a/data/validation-00000-of-00001.parquet' -o "$wiki"
sha256sum "$hotpot" "$wiki"
cargo build -p warm-rust --locked --release --features cli,local-embed --bin warm-embed
```

The parquet hashes are `c20b638ca82b21d04fe12e14ff417ad05153d4d215a65de54497fca4e972f7c6` and `408e2dbb28edc6c8b9ca3ba0c94d4fc7bf17ffb923766593a3a7f546ab4cba59`. The second file is a Hotpot-format repackage of 2WikiMultiHopQA. [HotpotQA publisher](https://huggingface.co/datasets/hotpotqa/hotpot_qa), [2WikiMultiHopQA publisher](https://github.com/Alab-NII/2wikimultihop)

## Retrieval and source routing

```sh
export OPENBLAS_NUM_THREADS=1
for split in dev hotpot wiki; do
  uv run --no-project --python 3.11 --script "$code/retrieve.py" embed "$split" \
    --hotpot "$hotpot" --wiki "$wiki" --vectors "$work/vectors-$split" \
    --warm-embed "$PWD/target/release/warm-embed" --pack "$pack" --threads 4
  uv run --no-project --python 3.11 --script "$code/retrieve.py" score "$split" \
    --hotpot "$hotpot" --wiki "$wiki" --vectors "$work/vectors-$split" \
    --out "$work/$split.json" --contexts "$work/$split-contexts.jsonl"
done
for stage in embed score; do
  uv run --no-project --python 3.11 --script "$code/direct_route.py" "$stage" \
    --hotpot "$hotpot" --wiki "$wiki" --cache "$work" --pack "$pack" \
    --warm-embed "$PWD/target/release/warm-embed" --out "$work/direct-route.json"
done
```

The reported development cell used `--legacy-features` pointing at the Granite vectors from the earlier source-grounded experiment. Recreating them with the `warm-embed` path uses the same embedding pack and maximum sequence length. The confirmation runs used the new CLI path.

## Readers and learned compression

Download the files listed in the reader artifacts from `google/flan-t5-small` at `0fc9ddf78a1e988dac52e2dac162b0ede4fd74ab` and `microsoft/llmlingua-2-bert-base-multilingual-cased-meetingbank` at `5f0c82792b7ea14c6484e015b6a072009496b7f2`. Their SHA-256 manifests are part of the results. Keep the BERT checkpoint directory basename in the command below because LLMLingua 0.2.2 uses the model name to choose WordPiece boundary handling.

```sh
uv venv "$work/llm-env" --python 3.11
reader="$work/llm-env/bin/python"
uv pip install --python "$reader" --index-url https://download.pytorch.org/whl/cpu torch==2.8.0
uv pip install --python "$reader" llmlingua==0.2.2 transformers==4.56.2 \
  sentencepiece==0.2.1 numpy==2.4.6 pyarrow==26.0.1 tiktoken==0.14.0 zstandard==0.25.0
compressor="$work/llmlingua-2-bert-base-multilingual-cased-meetingbank"
for split in hotpot wiki; do
  uv run --no-project -- "$reader" "$code/readers.py" read \
    "$work/$split-contexts.jsonl" "$work/flan-t5-small" "$work/reader-$split.json" --threads 2
  uv run --no-project -- "$reader" "$code/readers.py" compress \
    "$work/$split-contexts.jsonl" "$compressor" "$work/llmlingua-$split.json" \
    --compressed "$work/llmlingua-$split.jsonl" --threads 4 --take 80 --compact-padding
  uv run --no-project -- "$reader" "$code/readers.py" read \
    "$work/$split-contexts.jsonl" "$work/flan-t5-small" "$work/reader-llmlingua-$split.json" \
    --compressed "$work/llmlingua-$split.jsonl" --threads 2 --take 80 --arms llmlingua2
  uv run --no-project -- "$reader" "$code/readers.py" read \
    "$work/direct-$split/read-contexts.jsonl" "$work/flan-t5-small" "$work/reader-direct-$split.json" \
    --threads 2 --arms ranked,ppr_passages,flat,adaptive,pair_paragraphs,direct,oracle
done
```

Only generated aggregate results are kept here. Per-question paired exact match and evidence delivery booleans are stored as little-endian packed bits in case-ID order. Cached raw evidence includes dataset text and is kept in the experiment directory.

## Omission, raster and associations

```sh
curl -fsSL 'https://raw.githubusercontent.com/nltk/nltk_data/550b6625bcef1f2abff2ff770a5a0d272c9c6b2a/packages/corpora/gutenberg.zip' -o "$work/data/gutenberg.zip"
unzip -q "$work/data/gutenberg.zip" 'gutenberg/*.txt' -d "$work/data"
for book in Gen Exod Lev Num Deut Josh Judg Ruth 1Sam 2Sam Jonah Esth; do
  curl -fsSL "https://raw.githubusercontent.com/openscriptures/morphhb/db6c5c9b46b8f39346f10915ddb1a70dcd429901/wlc/$book.xml" -o "$work/hebrew/$book.xml"
done
for sample in en stress; do
  uv run --no-project --python 3.11 --script "$code/compress.py" "$sample" \
    --data "$work/data/gutenberg" --out "$work/compression-$sample.json"
done
uv run --no-project --python 3.11 --script "$code/compress.py" he \
  --data "$work/hebrew" --out "$work/compression-he.json"
uv run --no-project --python 3.11 --script "$code/visual.py" --out "$work/visual.json"
uv run --no-project --python 3.11 --script "$code/associations.py" --out "$work/associations.json"
```

## Storage, revisions and correctness

```sh
for stage in prepare archive; do
  uv run --no-project --python 3.11 --script "$code/storage_profile.py" "$stage" \
    --hotpot "$hotpot" --vectors "$work/vectors-dev" --dir "$work/profile"
done
cargo build -p warm-rust --locked --release --features cli,local-embed --bin warm-embed \
  --target-dir "$work/native-build"
deps="$work/native-build/release/deps"
json_rlib=$(find "$deps" -maxdepth 1 -name 'libserde_json-*.rlib' -print -quit)
rustc --edition 2021 -C opt-level=3 -L "dependency=$deps" \
  --extern "writerslogic_warm=$deps/libwriterslogic_warm.rlib" --extern "serde_json=$json_rlib" \
  "$code/warm_profile.rs" -o "$work/warm-profile"
for mode in dense plain lz4; do
  "$work/warm-profile" "$work/profile/documents.jsonl" "$work/profile/queries.jsonl" \
    "$work/profile/store-$mode" "$mode" > "$work/profile/warm-$mode.json"
done
uv run --no-project --python 3.11 --with 'tiktoken==0.14.0' --with 'numpy==2.3.5' \
  --with 'lz4==4.4.5' --with 'pyarrow==23.0.1' --with 'zstandard==0.25.0' \
  python -m unittest discover -s "$code" -p 'test_*.py'
```

The `warm-*.json` files contain allocated and logical file bytes before and after compaction, process and anonymous RSS, and the native latency components. The Python `archive-profile.json` measures the separate transactional prototype. The retrieval `*-selection.json` files report selector, source expansion and indexing work along with paired evidence outcomes. The compression and association records include dictionary, frame, directory and query costs.
