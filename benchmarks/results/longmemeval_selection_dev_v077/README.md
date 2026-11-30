# LongMemEval-S context selection over the frozen top 50, dev split

Can a label-blind rule pick reader rounds from the exported 0.7.7 ranking (`../longmemeval_evidence_trace_v077/lme500.rankings.json`) so that more annotated evidence reaches the reader? Scored offline on the 94 dev questions that have evidence, with no model calls and no held-out rows. The held-out 400 are spent for this pipeline (`../longmemeval_500_official_v077.md`). The gold-evidence control (`../longmemeval_gold_control_v077/`) shows what delivery is worth: 15 of 23 held-out context-loss misses become correct when the evidence is in the 10-round budget.

| rule | all evidence delivered (of 94) | gained vs frozen | lost vs frozen | mean round tokens |
|---|---|---|---|---|
| top 10 (frozen) | 87 | 0 | 0 | 5,513 |
| top 12 | 89 | 2 | 0 | 6,588 |
| top 15 | 90 | 3 | 0 | 8,045 |
| top 20 | 90 | 3 | 0 | 10,445 |
| at most 1 round per session, 10 rounds | 64 | 0 | 23 | 5,145 |
| at most 2 per session | 76 | 1 | 12 | 5,287 |
| at most 3 per session | 81 | 1 | 7 | 5,406 |
| rank order up to 4,000 tokens | 80 | 0 | 7 | 3,620 |
| up to 5,000 tokens | 85 | 1 | 3 | 4,669 |
| up to 6,000 tokens | 88 | 2 | 1 | 5,730 |
| up to 8,000 tokens | 90 | 3 | 0 | 7,747 |

All evidence is in the top 50 for 92 of the 94, so selection can recover 5 dev questions at most.

Measured:
- Session-diversity caps lose evidence. Evidence often sits in several rounds of one session, and a cap drops those rounds.
- A token budget in rank order behaves like a larger k. It gains only where it adds rounds: +2 at 6,000 tokens (about the frozen mean), at the cost of 1 loss.
- Deeper k is the only rule here that gains without losing: top 12 recovers 2 of the 5 at 19% more round tokens, top 15 recovers 3 at 46% more. Both gained temporal questions are `0bc8ad92` and `gpt4_8c8961ae`. Top 15 adds multi-session `gpt4_731e37d7`.

Not established:
- Whether these gains hold on other questions. Five recoverable dev questions cannot separate rules that differ by one question, so no rule here is chosen as the new default.
- Whether 2 to 5 extra rounds cost reader accuracy elsewhere. The gold-only arm of the control shows that distractor rounds hurt the reader.
- Both need a fresh, untouched question set and a paid reader run.

Reproduce:

```sh
uv run --no-project --script benchmarks/public/longmemeval_selection_dev.py --data longmemeval_s_cleaned.json \
  --out benchmarks/results/longmemeval_selection_dev_v077/selection.json
```
