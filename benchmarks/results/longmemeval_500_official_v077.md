# LongMemEval-S (500), WARM 0.7.7 pin refresh

Result file: `longmemeval_500_official_v077.json`. Previous result: `longmemeval_500_official_v1.json` (warm revision 02468f57). Run 2026-11-29. Pin refresh only: the frozen config differs from v1 in `pinned_warm_revision` alone (run commit d23b66ab = tag v0.7.7 plus the Modal pipeline files; engine code identical to the tag); config, split, k=10, prompts, official `evaluate_qa.py` at 9e0b455f (unchanged) and the dev/held-out split are as in v1. The held-out set was not used for selection.

The frozen config used is `longmemeval_500_frozen_config_v077.json` (sha256 e396c5c3be5903bdf854f3883976acfa47612ef4f43920d8568ff5d191d18c89 before a local path in it was replaced). The pipeline scripts are those of commit e467e861 (`longmemeval_modal.py`, `longmemeval_pipeline.py`, `longmemeval_official_qa_500.py`; not on main), unchanged; the reader stage ran with `LME_STATE` and `LME_FROZEN_CONFIG` pointing at a fresh state directory and that config.

Retrieval: the Modal pipeline re-ran from the v0.7.7 tree (Qwen stages served from the cached Volume `warm-lme`, WARM scores stage rebuilt). The rankings file is byte-identical to v1 (sha256 edba139e7086ec44ebaa393bd948cf6f1c84de10c1b64a9e87964d2e576fbe66), so retrieved contexts are identical and every difference below is reader and judge sampling at temperature 0.

Reader: gpt-4o-2024-08-06, called on OpenAI directly (v1 went through OpenRouter pinned to OpenAI; same snapshot, observed `gpt-4o-2024-08-06` for all calls). Sync API, fresh call cache. Judge: official `evaluate_qa.py`, `gpt-4o-2024-08-06` (and `gpt-4o-mini-2024-07-18`, reported separately).

## Accuracy, v1 -> 0.7.7 (gpt-4o judge)

| | v1 | 0.7.7 |
|---|---|---|
| held-out (400) | 336 (0.840) | 336 (0.840) |
| development (100) | 89 | 88 |
| overall (500) | 425 (0.850) | 424 (0.848) |

| type | n | v1 | 0.7.7 |
|---|---|---|---|
| knowledge-update | 78 | 68 | 69 |
| multi-session | 133 | 100 | 101 |
| single-session-assistant | 56 | 52 | 51 |
| single-session-preference | 30 | 23 | 20 |
| single-session-user | 70 | 68 | 69 |
| temporal-reasoning | 133 | 114 | 114 |

Paired: 14 questions lost (correct in v1, wrong at 0.7.7), 13 gained. Losses: single-session-preference -3 (23 to 20), single-session-assistant -1, and one overall point (425 to 424). With the gpt-4o-mini judge (v1 headline): v1 422 (0.844), 0.7.7 423 (0.846); held-out 334 to 335; 13 lost, 14 gained. Question ids of every loss and gain are in the JSON (`comparison_v1_vs_v077`). Only 33 of 500 reader answers are textually identical to v1; the temperature-0 reader is not deterministic, so a one-question difference is noise, not a change in WARM.

## Spend

OpenAI 8.70 USD (1,500 calls: 500 reader, 500 judge gpt-4o, 500 judge gpt-4o-mini; 15 USD cap enforced through a pre-seeded ledger offset), recorded in `$WARM_EVIDENCE/lme2/openai-spend.json` (`phase9_077_rerun`). Modal GPU: pipeline estimate 4.02 USD (cached stages; the run itself used the CPU scores stage).

Evidence outside git (call cache, hypotheses, rankings, Modal log): `$WARM_EVIDENCE/submissions-20261128/lme-077-evidence/`.
