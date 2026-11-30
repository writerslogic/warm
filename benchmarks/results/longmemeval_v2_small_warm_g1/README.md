# LongMemEval-V2 small tier, WARM G1: accuracy, memory.query latency and LAFS gain

The three live all-451 operating points WARM G1 ran in 2026-11, scored as the leaderboard scores them. Accuracy is `overall_full_set` x 100 over both domains. Latency is the harness-recorded `memory_query_duration_seconds`. LAFS gain comes from upstream `leaderboard/compute_lafs.py` (longmemeval-v2 at 2cc8c540, sha256 in `summary.json`) against the fixed small-tier frontier. The submitted package is the prerelease `lme2-warm-g1-2026-11-22` (op1, op1b, op2), pending leaderboard review.

Protocol: the unmodified upstream harness. Reader Qwen/Qwen3.5-9B on vLLM (temperature 0.6, top-p 0.95, top-k 20, thinking on, 20,000 completion tokens), judge gpt-5.2 at medium effort. The memory module calls Gemini (Vertex) inside `memory.query`, so latency includes those calls and depends on that endpoint's load on the day.

| point | accuracy, all 451 [bootstrap 95% CI] | web (240) | enterprise (211) | memory.query mean s | median | p95 | LAFS gain alone |
|---|---|---|---|---|---|---|---|
| op1 (reread, draft always) | 77.2 [73.2, 80.9] | 86.7 | 66.4 | 119.1 | 80.8 | 404.0 | 0.22 |
| op1b (skip draft when absent) | 78.9 [75.2, 82.5] | 86.7 | 70.1 | 66.3 | 46.5 | 137.8 | 2.35 |
| op2 (no reread) | 78.0 [74.1, 81.8] | 88.3 | 66.4 | 31.6 | 30.0 | 55.1 | 4.89 |

All three points together: submission LAFS 60.84 vs reference 55.76, so the LAFS gain is 5.07. The submission frontier is op2 (78.0 at 31.6 s) and op1b (78.9 at 66.3 s). op1 is dominated by op1b.

Against the bar, AgentRunbook-C (74.9 at 108.3 s):
- op1b: 78.9, with 74.9 below its 95% CI, at 61% of the reference latency.
- op2: 78.0, with 74.9 inside its CI (lower bound 74.1), at 29% of the latency.
- op1: 77.2, with 74.9 inside its CI.
- Only op1b clears 74.9 at 95% on accuracy alone.
- op1 and op1b have identical contexts by construction. The 1.8-point difference between them (paired net +8 of 451, exact McNemar p 0.37, from `/Volumes/A/.hms-lb/lme2/submit/RESULTS.md`) is run-to-run noise from reader and Gemini sampling. A single live point is therefore good to about that margin.

Latency:
- Under 1 s, LAFS counts a point from T = 1 s. Between 26.9 s and 108.3 s the reference frontier is 58.6 (AgentRunbook-R), so op2's gain comes mostly from latency, not accuracy.
- The op1b drop from op1 is partly the change (about 28 s from skipped drafts, estimated from the op1 trace) and partly a faster Gemini endpoint that day (pass-1 context 32.7 s vs 64.2 s).
- These latencies are live measurements for those runs, not guarantees under a slower endpoint.

Spend, from the run records: Gemini $83.52 (op1), $81.43 (op1b) and $75.95 (op2). OpenAI judge about $0.6 to $0.75 per point. GPU (A100 80 GB) about 2.2 to 2.5 h per point.

Run directories (outside git, about 0.8 GB per point): `/Volumes/A/.hms-lb/lme2/submit/runs/op{1,1b,2}_{web,enterprise}/`. Archives `op1_done.tgz`, `op1b_done.tgz`, `op2_done.tgz` beside them. `summary.json` records the sha256 of every `per_question.jsonl` read.

Reproduce:

```sh
R=/Volumes/A/.hms-lb/lme2/submit/runs
uv run --no-project --script benchmarks/public/longmemeval_v2_report.py --upstream <longmemeval-v2 clone> \
  --point op1=$R/op1_web,$R/op1_enterprise --point op1b=$R/op1b_web,$R/op1b_enterprise \
  --point op2=$R/op2_web,$R/op2_enterprise --out benchmarks/results/longmemeval_v2_small_warm_g1/summary.json
```
