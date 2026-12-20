# Joint evidence selection in WARM

Joint selection delivered 238 of 320 complete HotpotQA evidence sets and
243 of 320 complete 2WikiMultiHopQA sets. The strongest frozen controls
delivered 220 and 166. The complete-evidence failure reductions were **18.0%**
and **50.0%**. Exact fixed-reader accuracy increased by **2.19 percentage
points** in each family. The candidate missed the two-family gate.

| Fresh family | Strongest incumbent | Joint | Gained / lost | Paired gain | Paired 95% interval | Support-cluster 95% interval |
|---|---:|---:|---:|---:|---:|---:|
| HotpotQA | 220/320 | 238/320 | 29 / 11 | +5.63 pp | +1.88 to +9.38 | +1.87 to +9.63 |
| 2WikiMultiHopQA | 166/320 | 243/320 | 84 / 7 | +24.06 pp | +19.06 to +29.38 | +18.87 to +29.34 |

The original and continued planners tied on HotpotQA. Against continuation,
the selector gained 30 and lost 12, with the same query interval and a
support-cluster interval of +1.58 to +9.69 points. Continuation was the
strongest evidence incumbent on 2Wiki.

## Fixed-reader accuracy

| Fresh family | Strongest incumbent | Joint | Gained / lost | Paired gain | Paired 95% interval | Support-cluster 95% interval |
|---|---:|---:|---:|---:|---:|---:|
| HotpotQA | 132/320 | 139/320 | 21 / 14 | +2.19 pp | −1.56 to +5.63 | −1.26 to +5.92 |
| 2WikiMultiHopQA | 94/320 | 101/320 | 22 / 15 | +2.19 pp | −1.56 to +5.94 | −1.55 to +5.99 |

The strongest answer incumbent was the continued planner in both families.
Token F1 increased from .546 to .569 and from .344 to .377. Both exact
improvements fell below five points, and both paired intervals crossed zero.
For the 30 HotpotQA cases newly complete against continuation, the reader
answered 10 baseline contexts and 14 joint contexts correctly. [Hotpot exact pairs](hotpot-comparison.json) ·
[2Wiki exact pairs](wiki-comparison.json) · [Gate decisions](gates.json)

## Claim and mechanism

The evidence effect applies to exact sentence support from pooled validation
abstracts. The candidate and continued incumbent use identical source reads,
ordering, source bytes, searches and query embeddings per question. Each
receives up to six scored chunks at 256 final context tokens. The selector
uses the question and exact local text to rank a relation mention and a
complementary source excerpt together. It can reserve two such groups for
comparisons. It retains source version and byte offsets and accounts for
duplicate, conflicting and time-bounded observations.

Removing joint groups reduced complete delivery from 238 to 223 on HotpotQA
and from 243 to 181 on 2Wiki. The paired intervals for the joint mechanism
were +2.19 to +7.50 and +15.00 to +24.06 points. The production text-splitting
ablation delivered 237 and 243, with the same upstream acquisition. All main
arms share the publishers' passage boundaries. [Development diagnosis and retired approaches](DEVELOPMENT.md)

The original shortcut would have routed 50 of 320 HotpotQA cases and 124 of
320 2Wiki cases to two titles. The pair was missing a required source on five
and 63 of those queries. Every question contributes to the totals. The frozen
sampling excluded prior scored IDs and normalized duplicate questions. The
confirmation families shared zero supporting titles. Within each family the
analysis clustered questions sharing supporting titles. HotpotQA had 317
clusters and 2Wiki had 308. Fifteen HotpotQA supporting titles and 34 2Wiki
titles also occurred in earlier scored cohorts. [HotpotQA dataset paper](https://aclanthology.org/D18-1259/) ·
[2WikiMultiHopQA dataset paper](https://aclanthology.org/2020.coling-main.580/)

The candidate completed two of the five false title pairs on HotpotQA and
39 of 63 on 2Wiki. It completed 17/23 and 8/12 ambiguous-title queries and
5/5 and 12/16 queries with a gold answer of “no”. The artifacts give exact
answer and evidence outcomes for all arms within these groups. In the full
two-title stratum, exact answers fell from 28 to 24 and from 60 to 57
against the continued planner.

## Resource accounting

The six-source continued control and candidate averaged 240.3 and 230.0
evidence tokens on HotpotQA, and 244.9 and 224.4 on 2Wiki. Per-query token
counts included all headings and stayed at or below 256. The shared read
means were 10.06 and 10.21. The candidate met the hard operation, RSS and
storage bounds. The first latency profile exceeded the frozen p95 margin.

| Fresh family | Deployment arm | Live retrieval p95 | Assembly p95 | Combined p95 | Peak RSS | Store, lookup index, model and selector |
|---|---|---:|---:|---:|---:|---:|
| HotpotQA | Original planner | 57.27 ms | 5.45 ms | 62.00 ms | 257.7 MiB | 53.85 MB |
| HotpotQA | Joint selection | 71.25 ms | 8.13 ms | 78.03 ms | 258.7 MiB | 53.88 MB |
| 2Wiki | Original planner | 38.05 ms | 6.42 ms | 42.17 ms | 237.9 MiB | 45.86 MB |
| 2Wiki | Joint selection | 48.19 ms | 9.39 ms | 52.90 ms | 238.3 MiB | 45.89 MB |

The original planner averaged 8.49 and 6.33 reads because it stops earlier.
The continued planner and candidate have the same acquisition cost per
question. A repeat pinned to the same four logical CPUs bracketed the
candidate with two runs of the original planner. The candidate's p95 exceeded
the original by 7.23–11.06 ms on HotpotQA and 11.59–16.73 ms on 2Wiki.
Against the matched continued planner, the excess was 8.02 ms and 3.25 ms.
[Pinned latency repeat](latency-rerun.json)

The fixed reader processed 2,604 distinct HotpotQA inputs and 2,671 distinct
2Wiki inputs from 5,120 logical input-arm pairs in each family. Batch
inference wall times were 584.9 and 573.5 seconds, with 1,177.8 MiB peak RSS
in the evaluation process. Model loading, token counts and allocated wall
time per input are recorded separately from retrieval and assembly.

## Native behavior and exact storage

The Python package exposes the selector through `search_evidence` and
`select_evidence`, and reads retained chunks through `Warm.read_document_chunk`.
Native tests use real stores for ordinary and multihop questions, ambiguous
names, opposite observations, effective intervals, absent evidence, update,
deletion, earlier retained revisions and reopen. The public QA accuracy
estimates cover the two fixed textual corpora. Temporal update and absence
behavior are covered by the native contract tests. [Python API](../../../bindings/python/README.md) ·
[Verification](verification.json)

Linux x86-64 recorded 228 passing Python tests and four skips. The native
Rust suite and Clippy passed. The final locally built wheel passed the contract tests,
including the four evidence tests on Python 3.9 and 3.11. The four evidence
tests also passed on Windows x64 with CPython 3.11.16.

The physical exact-storage control returned identical ranked hits and source
bytes for 320/320 queries in each family. Native shared-dictionary LZ4 reduced
allocated lexical store size from 12.43 MB to 4.65 MB on HotpotQA and from
6.34 MB to 2.68 MB on 2Wiki. These totals include exact source data, dictionary
and existing indexes. The artifacts record title and compressed-adjacency
sidecars, working memory and decode-on-read costs with the decode cache
disabled. [Hotpot storage](hotpot-storage.json) · [2Wiki storage](wiki-storage.json)

An independent reviewer checked source and case independence, acquisition
equivalence, label isolation, source-byte and token accounting, and the scope
of the mechanism claim.

[Frozen protocol](PROTOCOL.md) · [Reproduce the comparison](REPRODUCE.md)
