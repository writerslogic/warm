# LongMemEval-S gold-evidence reader control, WARM 0.7.7 frozen run

Would the reader answer correctly if it got the annotated evidence? Targets are the 55 held-out questions the frozen k=10 run (`../longmemeval_500_official_v077.json`) got wrong with the gpt-4o judge, where the evidence trace (`../longmemeval_evidence_trace_v077/`) puts the first loss at the context (23) or at the reader (32). Same reader (gpt-4o-2024-08-06, temperature 0, one sample), same official prompt builder, same in-script judges (official `get_anscheck_prompt`, `evaluate_qa.py` 9e0b455f).

Arms:
- frozen: the committed prompt, answer and verdicts, read from the 0.7.7 run's call cache. The script checks that every prompt it rebuilds hits that cache and matches the committed hypothesis and verdicts before it makes any call.
- frozen_repeat: a second reader sample of the same frozen prompt, judged again. The targets were chosen because they were wrong, so this is the baseline for resampling alone.
- packed (context-loss only): the 10-round budget stays. Each missing evidence round replaces the lowest-ranked round with no evidence. Mean reader input is 5,944 tokens, against 5,797 frozen on the same questions.
- gold_only: only the rounds that carry annotated evidence (1 to 6 rounds).

Correct out of n, gpt-4o judge (gpt-4o-mini in brackets):

| first loss | n | frozen | frozen_repeat | packed | gold_only |
|---|---|---|---|---|---|
| context | 23 | 0 (0) | 0 (0) | 15 (14) | 17 (17) |
| reader | 32 | 0 (5) | 6 (8) | n/a | 18 (17) |

Packed by type, gpt-4o judge: multi-session 12/15, temporal-reasoning 2/7, single-session-assistant 1/1. Gold-only, context loss: multi-session 13/15, temporal 4/7, single-session-assistant 0/1.

Measured:
- Context loss is mostly a selection loss. On 15 of the 23 questions, putting the missing evidence into the same 10-round budget turns a wrong answer right. Resampling the frozen prompt fixes none of them. Over the 400 held-out questions, that is up to 15 answers (3.75 points, from 336 to at most 351) available to a selection change that delivers the evidence at k=10. This assumes the change costs no currently correct answer.
- Temporal reasoning gains less than multi-session from delivery (2/7 packed, 4/7 gold-only), so its misses are not only about selection.
- For the reader-loss questions, removing the distractor rounds helps: 18/32 right with gold-only, against 6/32 on resampling. The reader is able to answer many of them, but 10 rounds of mixed context distract it. This is a reader-context effect, not a retrieval one.

Not established: these are single samples at temperature 0 on a set chosen for being wrong. The frozen_repeat column is the only noise control. Gold-only uses labels no system has, so it is an upper bound, not a pipeline result.

Spend: OpenAI 1.92 USD (399 calls: 133 reader, 266 judge), cap 3 USD, approved 2026-11-29. The first pass also called the API for the frozen arm instead of reading the committed cache. Those calls are the frozen_repeat sample (about 0.45 USD over the planned 1.47 USD worst case). The final pass read everything from the caches and made no calls. Call cache and ledger: `/Volumes/A/.hms-lb/lme2/gold-control-20261129/`.

Reproduce (the dry run builds and checks every prompt and prices the run without an API call):

```sh
uv run --no-project --script benchmarks/public/longmemeval_gold_control.py --dry-run --out plan.json
OPENAI_API_KEY=... uv run --no-project --script benchmarks/public/longmemeval_gold_control.py --cap-usd 3 \
  --out benchmarks/results/longmemeval_gold_control_v077/control.json
```

`control.json` has every row's prompts' token counts, hypotheses and verdicts per arm.
