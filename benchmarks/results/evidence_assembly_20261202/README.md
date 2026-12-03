# WARM evidence assembly follow-up

The optimized selector returned identical contexts, token counts, routes,
versioned byte spans, and conflict records in all 3,200 paired calls on 640
previously scored queries. Assembly p95 fell **40.2%** on the HotpotQA replay
and **41.8%** on the 2WikiMultiHopQA replay.

| Replayed acquisition trace | V11 assembly p95 | Optimized assembly p95 | V11 calls/s | Optimized calls/s |
|---|---:|---:|---:|---:|
| HotpotQA, 320 cases | 6.60 ms | 3.94 ms | 265 | 427 |
| 2WikiMultiHopQA, 320 cases | 9.63 ms | 5.60 ms | 227 | 363 |

The five paired rounds used the same native-store hits and exact tokenizer.
They alternated implementation order and ran on the same Linux logical CPU.
The timer covered the public selector, including hit validation, tokenization
and assembly. It excluded native retrieval and reader inference.
[Paired assembly measurements](replay.json)

Separate live-embedding profiles on the same four logical CPUs bracketed
the optimized run with two V11 runs. The acquisition charges and token
counts matched the V11 runs.

| Replayed cohort | V11 combined p95 | Optimized combined p95 | Original planner combined p95 |
|---|---:|---:|---:|
| HotpotQA | 63.05–64.42 ms | 57.78 ms | 59.38 ms |
| 2WikiMultiHopQA | 52.77–53.97 ms | 52.73 ms | 37.63 ms |

The optimized 2Wiki profile still exceeds the original planner's frozen
five-millisecond margin. Its live retrieval alone reached 49.02 ms p95
versus 34.19 ms for the original planner. The optimized assembler added
1,346 bytes of code and stayed within the established RSS limit.
[Live retrieval, assembly and storage measurements](live-profiles.json)

Profile samples identified repeated sentence-wide relation scans and work
inside the greedy fill loop. The optimized selector scans for question-relevant
relations during ranking and computes the full relation set lazily when
checking potential same-source conflicts. It reuses terminal scores and
target rankings within each request. The fill loop updates term coverage
and copied-text membership as it selects spans. The original scoring and
tie order are preserved. A native regression test covers opposing statements
about a relation absent from the question.

## Coverage and reader diagnostics

| Previously scored cases, 96 per family | V11 exact | Compact headings, same spans | Seed sources last, same spans | Gold-only diagnostic |
|---|---:|---:|---:|---:|
| HotpotQA | 45 | 46 | 44 | 47 |
| 2WikiMultiHopQA | 22 | 25 | 26 | 35 |

Both formatting interventions preserve the selected text excerpts. Compact
rendering combines each source into a paragraph and drops a heading when the
first excerpt starts with the displayed title. The focused version also
moves sources picked by the initial selection nearer to the question. The
paired intervals for the same-span answer changes include zero. Every
gold-only context fit the 256-token cap. Gold-only recovered two of 33
HotpotQA and ten of 53 2Wiki answer misses that already had complete
evidence. It also lost five and four answers among those families' already
complete cases. [Hotpot diagnosis](hotpot-diagnosis.json) ·
[2Wiki diagnosis](wiki-diagnosis.json)

Across all 320 cases per family, 38 HotpotQA and 57 2Wiki evidence failures
still had all required sources among the six delivery candidates. Adding
the missing annotated sentences to the existing selections fit the budget
under compact rendering in only 3 and 8 cases. This uses the first available
annotated variant and fixes the existing selection as a diagnostic control.
The original renderer stays in the API. The earlier quality-gate result
stands. [Previous confirmation](../bounded_evidence_20261202/README.md)

## Reproduce

Use the frozen V11 Python package on `PYTHONPATH`, the same Python environment
and prepared input directory from the earlier comparison. The V11 selector
source is in the earlier archive at `v11/evidence.py`. The replay checks
the installed incumbent's hash before timing. `work` points to the directory
containing `fresh-confirm` and `confirmation` from the earlier run.
Use the Linux CPU ID available to your run in place of 3.

```sh
PYTHONPATH="$v11_package" OPENBLAS_NUM_THREADS=1 RAYON_NUM_THREADS=2 \
  taskset -c 3 uv run --no-project -- "$reader" benchmarks/public/evidence_assembly/replay.py \
  --work "$work" --candidate bindings/python/writerslogic_warm/evidence.py --out "$out/replay.json"
```

Linux CPython 3.11 recorded 229 passing Python tests and four skips. The five
evidence tests also passed on Linux CPython 3.9 and Windows x64 CPython 3.11.
[Verification](verification.json) · [Frozen protocol and incumbent](PROTOCOL.md) ·
[Earlier reproduction instructions](../bounded_evidence_20261202/REPRODUCE.md) ·
[V11 source archive](../bounded_evidence_20261202/development-selectors.tar.gz)
