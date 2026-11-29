# LoCoMo, Mem0-paper protocol, WARM 0.7.7 rerun

Run 2026-11-29 on an Apple M-series laptop. `warm-server` built from the v0.7.7 tag (7db3d7f05009dc41ff71801dbebaaab48cf92f0e) with `--features server`; the harness is `benchmarks/public/locomo` at the same tag. Only the WARM version changed against `../mem0_paper_protocol_075/`: same Mem0 `ANSWER_PROMPT` and `ACCURACY_PROMPT`, gpt-4o-mini-2024-07-18 reader and judge, text-embedding-3-small, top_k 30 per speaker capped at 1,764 tokens, mean of 5 passes. OpenAI called directly with a project key; fresh reader, judge and embedding caches.

## Result (0.7.5 -> 0.7.7)

| | 0.7.5 J | 0.7.7 J | per-pass J (0.7.7) | std |
|---|---|---|---|---|
| all 1,540 questions | 73.44 | 73.83 | 74.22, 73.96, 73.31, 74.03, 73.64 | 0.36 points |
| 7 held-out conversations (1,155) | 71.74 | 71.77 | 71.86, 71.95, 71.34, 72.21, 71.52 | 0.35 points |
| 3 tuning conversations (385) | 78.55 | 80.00 | 81.30, 80.00, 79.22, 79.48, 80.00 | 0.80 points |

By category (Mem0 paper labels; LoCoMo ids 1, 3, 2, 4), with paired per-question counts (mean over the 5 passes, 0.7.7 higher / lower than 0.7.5):

| Category | n | 0.7.5 | 0.7.7 | up | down | Mem0 paper | Mem0g paper |
|---|---|---|---|---|---|---|---|
| Single-Hop (1) | 282 | 63.55 | 63.90 | 16 | 12 | 67.13 | 65.71 |
| Multi-Hop (3) | 96 | 44.79 | 47.71 | 7 | 0 | 51.15 | 47.19 |
| Temporal (2) | 321 | 71.78 | 71.96 | 16 | 15 | 55.51 | 58.13 |
| Open-Domain (4) | 841 | 80.67 | 80.86 | 26 | 19 | 72.93 | 75.71 |

Losses, stated as losses: multi-hop is 3.44 points below the Mem0 paper's 51.15 (it is 0.52 above Mem0g's 47.19); single-hop is below both Mem0 variants. 46 questions score lower than at 0.7.5 (12 single-hop, 15 temporal, 19 open-domain); 65 score higher. Overall 73.83 vs Mem0 66.88. One question moves multi-hop by about one point and the differences between 0.7.5 and 0.7.7 are within the pass-to-pass spread (std 0.36 overall), so they are not evidence of a change in WARM.

Mean context 1,749.5 tokens, mean evidence recall 0.8182 (0.7.5: 1,749.4, 0.8182), F1 52.1, BLEU-1 41.3.

## Spend

2.8703 USD (harness `new_api_spend_usd`, list price, under a 5 USD cap enforced by `--max-spend`), OpenAI direct on the project key recorded in `/Volumes/A/.hms-lb/lme2/openai-spend.json` (`phase9_077_rerun`).

## Context identity

`context-identity.txt`. With identical vectors the 0.7.5 and 0.7.7 servers render byte-identical reader prompts for 1,540 of 1,540 questions. With the real OpenAI vectors from a fresh cache, 1,184 of 1,540 contexts equal the 0.7.5 run's (356 differ, 298 in order only); the engine check above attributes that to embedding vector variation. The paired differences above therefore mix reader/judge sampling and embedding variation.

## Files

| File | Content |
|---|---|
| `summary.json` | harness summary: settings, per-pass scores, splits, per-category scores, spend |
| `predictions.jsonl` | one row per question without the rendered prompt: question, gold, retrieved ids, 5 answers, 5 judge verdicts, F1, BLEU-1 |
| `comparison-to-075.json` | paired comparison against `../mem0_paper_protocol_075/predictions.jsonl` |
| `context-identity.txt` | the prompt comparison |
| `scripts/` | `compare_contexts.py`, `dump-prompts.patch`, `compare_to_075.py` (the paired comparison; paths are the run machine's) |

Predictions with the rendered prompts (15 MB), the stub-run predictions and the LongMemEval call cache are outside git at `/Volumes/A/.hms-lb/submissions-20261128/lme-077-evidence/`.

## Reproduce

```sh
git checkout v0.7.7
cargo build --release --features server --bin warm-server
uv run --no-project --with openai==1.109.1 --with nltk==3.9.1 --with tiktoken==0.12.0 --with jinja2==3.1.6 \
  python benchmarks/public/locomo/locomo_bench.py --server-bin target/release/warm-server \
  --data locomo10.json --convs all --embed --token-budget 1764 --runs 5 --max-spend 5 --out OUT
```
Reader outputs at temperature 0 are not fully deterministic, so a rerun can move the mean by a few tenths of a point.
