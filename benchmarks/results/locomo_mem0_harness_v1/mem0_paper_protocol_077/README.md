# LoCoMo, Mem0-paper protocol, WARM 0.7.7 rerun

Run 2026-11-29 on an Apple M-series laptop. `warm-server` built from the v0.7.7 tag (7db3d7f05009dc41ff71801dbebaaab48cf92f0e) with `--features server`; the harness is `benchmarks/public/locomo` at the same tag. Only the WARM version changed against `../mem0_paper_protocol_075/`: same Mem0 `ANSWER_PROMPT` and `ACCURACY_PROMPT`, gpt-4o-mini-2024-07-18 reader and judge, text-embedding-3-small, top_k 30 per speaker capped at 1,764 tokens, mean of 5 passes. OpenAI called directly with a project key; fresh reader, judge and embedding caches.

## Result (0.7.5 -> 0.7.7)

| | 0.7.5 J | 0.7.7 J | per-pass J (0.7.7) | std |
|---|---|---|---|---|
| all 1,540 questions | 73.44 | 73.83 | 74.22, 73.96, 73.31, 74.03, 73.64 | 0.36 points |
| 7 held-out conversations (1,155) | 71.74 | 71.77 | 71.86, 71.95, 71.34, 72.21, 71.52 | 0.35 points |
| 3 tuning conversations (385) | 78.55 | 80.00 | 81.30, 80.00, 79.22, 79.48, 80.00 | 0.80 points |

By LoCoMo category id. The released dataset's ids mean 1 multi-hop, 2 temporal, 3 open-domain, 4 single-hop; the Mem0 paper's column names map to the same ids as 1 single-hop, 2 temporal, 3 multi-hop, 4 open-domain (weighting its J columns by these counts reproduces its overall J only under that mapping). Both names are given; diagnosis uses the dataset's. Paired per-question counts are the mean over the 5 passes, 0.7.7 higher / lower than 0.7.5. Evidence recall is the mean fraction of a question's annotated evidence turns in the reader context.

| id | LoCoMo name | Mem0 paper name | n | 0.7.5 | 0.7.7 | up | down | Mem0 paper | Mem0g paper | evidence recall, all | evidence recall, held out |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | multi-hop | Single-Hop | 282 | 63.55 | 63.90 | 16 | 12 | 67.13 | 65.71 | 0.6047 | 0.5913 |
| 2 | temporal | Temporal | 321 | 71.78 | 71.96 | 16 | 15 | 55.51 | 58.13 | 0.8790 | 0.8492 |
| 3 | open-domain | Multi-Hop | 96 | 44.79 | 47.71 | 7 | 0 | 51.15 | 47.19 | 0.5642 | 0.5888 |
| 4 | single-hop | Open-Domain | 841 | 80.67 | 80.86 | 26 | 19 | 72.93 | 75.71 | 0.8956 | 0.8926 |

Held-out J by id (0.7.7): 1 multi-hop 63.17 (n 208), 2 temporal 66.15 (231), 3 open-domain 42.40 (75), 4 single-hop 80.03 (641).

Losses, stated as losses: id 3 (open-domain; Mem0's "Multi-Hop") is 3.44 points below the Mem0 paper's 51.15 (0.52 above Mem0g's 47.19); id 1 (multi-hop; Mem0's "Single-Hop") is below both Mem0 variants. The retrieval gap is on id 1: held-out multi-hop questions get 0.59 of their annotated evidence against 0.89 for single-hop, so the second and third supporting turns are what is missing. 46 questions score lower than at 0.7.5 (12 id 1, 15 id 2, 19 id 4); 65 score higher. Overall 73.83 vs Mem0 66.88. One question moves id 3 by about one point and the differences between 0.7.5 and 0.7.7 are within the pass-to-pass spread (std 0.36 overall), so they are not evidence of a change in WARM.

Mean context 1,749.5 tokens, mean evidence recall 0.8182 (0.7.5: 1,749.4, 0.8182), F1 52.1, BLEU-1 41.3.

## Spend

2.8703 USD (harness `new_api_spend_usd`, list price, under a 5 USD cap enforced by `--max-spend`), OpenAI direct on the project key recorded in `$WARM_EVIDENCE/lme2/openai-spend.json` (`phase9_077_rerun`).

## Context identity

`context-identity.txt`. With identical vectors the 0.7.5 and 0.7.7 servers render byte-identical reader prompts for 1,540 of 1,540 questions. With the real OpenAI vectors from a fresh cache, 1,184 of 1,540 contexts equal the 0.7.5 run's (356 differ, 298 in order only); the engine check above attributes that to embedding vector variation. The paired differences above therefore mix reader/judge sampling and embedding variation.

## Files

| File | Content |
|---|---|
| `summary.json` | harness summary: settings, per-pass scores, splits, per-category scores, spend |
| `predictions.jsonl` | one row per question without the rendered prompt: question, gold, retrieved ids, 5 answers, 5 judge verdicts, F1, BLEU-1 |
| `comparison-to-075.json` | paired comparison against `../mem0_paper_protocol_075/predictions.jsonl` |
| `context-identity.txt` | the prompt comparison |
| `scripts/` | `dump-prompts.patch` and `compare_to_075.py` (the paired comparison; run it from `locomo_mem0_harness_v1/`) |
| `benchmarks/public/locomo/compare_contexts.py` | shared prompt identity checker |

Predictions with the rendered prompts (15 MB), the stub-run predictions and the LongMemEval call cache are outside git at `$WARM_EVIDENCE/submissions-20261128/lme-077-evidence/`.

## Reproduce

```sh
git checkout v0.7.7
cargo build --release --features server --bin warm-server
uv run --no-project --with openai==1.109.1 --with nltk==3.9.1 --with tiktoken==0.12.0 --with jinja2==3.1.6 \
  python benchmarks/public/locomo/locomo_bench.py --server-bin target/release/warm-server \
  --data locomo10.json --convs all --embed --token-budget 1764 --runs 5 --max-spend 5 --out OUT
```
Reader outputs at temperature 0 are not fully deterministic, so a rerun can move the mean by a few tenths of a point.
