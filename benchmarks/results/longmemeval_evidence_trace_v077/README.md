# LongMemEval-S evidence trace, WARM 0.7.7 frozen run

Where each held-out question's annotated evidence is lost in the frozen k=10 run (`../longmemeval_500_official_v077.json`, 336/400 held out, gpt-4o judge). Offline, with no model calls: `benchmarks/public/longmemeval_evidence_trace.py` over `longmemeval_s_cleaned.json` (sha256 `d6f21ea9...`), the run's label-blind rankings (`lme500.rankings.json`, sha256 `edba139e...`, the same rankings as v1 and v0.7.7) and the judged rows.

Each question gets the first stage at which evidence is lost:
- pool: an evidence turn is missing from the exported top-50 ranking. This is the exported depth, not the fusion stage's internal candidate set.
- context: everything is in the top 50, but an evidence turn is missing from the 10 rounds the reader got.
- reader: all evidence is in the context and the judge marks the answer wrong.

A round is a ranked user turn plus the next turn, as the reader prompt builds it. The 30 abstention questions have no evidence and are excluded (held out: 24, of which 19 are correct).

## Held out, 376 questions with evidence

| type | n | correct | all evidence in top 50 | all in context | any in context | wrong: evidence missing | wrong: all evidence present |
|---|---|---|---|---|---|---|---|
| multi-session | 97 | 72 | 96 | 79 | 97 | 15 | 10 |
| temporal-reasoning | 102 | 88 | 101 | 94 | 100 | 8 | 6 |
| knowledge-update | 57 | 49 | 57 | 57 | 57 | 0 | 8 |
| single-session-preference | 24 | 16 | 23 | 22 | 24 | 1 | 7 |
| single-session-assistant | 45 | 41 | 43 | 42 | 42 | 3 | 1 |
| single-session-user | 51 | 51 | 51 | 51 | 51 | 0 | 0 |
| all | 376 | 317 | 371 | 345 | 371 | 27 | 32 |

First loss among the 59 wrong answers: 4 pool, 23 context, 32 reader.

Measured:
- Retrieval explains 27 of the 59 errors. The reader explains 32: on those it had every annotated turn.
- 31 questions are missing evidence from the context. For 26 of them, all of it is in the top 50, so selection at k=10 loses it, not candidate generation. 24 of those 26 are multi-session (17) or temporal (7), and 23 are wrong.
- Multi-session: some evidence is in the context for 97/97 questions and all of it for 79/97 (mean fraction 0.921).
- Knowledge-update and preference errors happen with the evidence present (8/8 and 7/8). Better retrieval cannot fix them.

Not established here: whether the reader would answer the 23 context-loss questions correctly if given the missing turns. That needs a gold-evidence reader control: same reader, prompt and judge, with the annotated rounds packed into the context. It is a paid run and has not been made.

Dev, 94 questions with evidence (82 correct): 7 are missing evidence from the context (2 from the top 50), and 8 are wrong with all evidence present.

Reproduce:

```sh
uv run --no-project python benchmarks/public/longmemeval_evidence_trace.py --data longmemeval_s_cleaned.json \
  --rankings benchmarks/results/longmemeval_evidence_trace_v077/lme500.rankings.json \
  --rows benchmarks/results/longmemeval_500_official_v077.json --out trace.json
```

`trace.json` has the per-question rows and per-split, per-type summaries.
