# Public acquisition and development follow-up

The Python API and comparison use the same planner over the native store.
The split entry points return the store revision and acquisition costs. Exact title lookup
checks the retained title. Scoped requests carry the caller's filter into each search.
When the title identifies a long document, the planner can move from its first chunk
to the chunk that contains the query's link and keep the already-read first chunk when
it supplies other requested information. Selection groups chunks by document revision,
charges one heading, and requires byte agreement where the chunks overlap.
[Python contract](../../../bindings/python/README.md)

On an actual store, a later chunk supplied the director link that was absent from the
first chunk. A separate native store put nine expired observations above an active
observation. The evidence API recovered the active source within its 12-read allowance.
The multi-chunk fixture delivered both required excerpts from overlapping native hits in a
ten-word context. A separate fixture recovered a complementary opening excerpt, the later
binding, and its linked source with three reads and two searches. A binding after 36 retained
excerpts supplied an exact link to a target outside the initial 12 results. On this persisted
case, the unchanged FLAN reader went from an incorrect answer to a correct answer with the
same 256-token limit and 12 reads. The earlier API delivered 131 tokens with two searches.
The updated API delivered 30 tokens with three searches. Native tests verify exact Unicode
offsets, conflicting claims, negative questions, revisions, deletes and reopen.
Across 640 replayed static cases, direct selection with the same supplied ranges still
returns the frozen V11 output.
[Native contract tests](../../../tests/python/test_evidence_selection.py) ·
[Assembly optimization](../evidence_assembly_20261202/README.md)

The scoped version of the late-binding fixture supplied a project filter and a document
allowlist. Filtered title lookup recovered the missing source inside that scope. A divergent
same-name source in another project stayed outside the materialized pool, even in a separate
request whose allowlist included that source. The unscoped comparison used the frozen
pre-scope build throughout. The same fixed reader went from incorrect to correct on the
scoped fixture. Reads changed from nine to 12 and searches from two to four. The context
fell from 132 to 30 tokens. [Native contract tests](../../../tests/python/test_evidence_selection.py) ·
[Exact diagnostic pairs](api-follow-up-diagnostics.json)

## Previously scored development data

| Mechanism | HotpotQA complete | 2Wiki complete |
|---|---:|---:|
| Frozen V11 | 238/320 | 243/320 |
| First public planner | 182 | 232 |
| Continued planner through the public API | 238 | 246 |
| Reconsider a strict pair or a bundle | 239 | 245 |
| Swap in a span with uncovered question terms | 239 | 239 |
| Exact postings for reverse mentions | 240 | 243 |
| Probe both anchored branches independently | 240 | 251 |
| Retain exact witnesses from acquisition | 241 | 254 |
| Follow a relation in either direction and keep nearby support | 241 | 256 |
| Follow a second verified link | 242 | 256 |
| Reconsider the six-source cut using the materialized pool | 242 | 258 |
| Acquire a shared witness for two identities with exact postings | 242 | 258 |
| Reorder candidates around uncovered lexical terms | 223 | 223 |
| Reuse lexical ranking and read only unseen IDs after the same prefix | 236 | 244 |
| Select linked sources by exact alias and property coverage | 233 | 256 |

A separate 96-query-per-family probe ranked spans with local Granite embeddings.
It changed complete delivery from 70 to 68 on HotpotQA and from 78 to 77 on 2Wiki.
The two-identity witness probe made more searches with the same complete counts.
The uncovered-terms probe displaced useful sources before assembly. Keeping the original
prefix and spending the remaining reads on unseen IDs still lost support on HotpotQA.
Selecting a linked source cover gained four and lost nine HotpotQA cases and gained
21 and lost eight 2Wiki cases. The deployed planner retains continued acquisition,
native range and validity handling, and revision-aware grouping.
[Archived implementations](api-follow-up-selectors.tar.gz)

The best-scoring probe reconsidered sources already read before delivery. It reduced
complete-set failures by **4.9%** on HotpotQA and **19.5%** on 2Wiki. The unchanged
FLAN reader improved by **0.94** and **0.63 percentage points**. Its paired intervals
crossed zero in both families.

| Endpoint | Family | Incumbent | Probe | Gained / lost | Paired 95% interval |
|---|---|---:|---:|---:|---:|
| Complete evidence | HotpotQA | 238 | 242 | 5 / 1 | 0.00 to +2.81 pp |
| Complete evidence | 2Wiki | 243 | 258 | 18 / 3 | +2.19 to +7.50 pp |
| Exact answer | HotpotQA | 139 | 142 | 4 / 1 | −0.31 to +2.50 pp |
| Exact answer | 2Wiki | 101 | 103 | 3 / 1 | −0.63 to +1.88 pp |

Holding the rest of the best probe fixed, reconsidering the materialized pool changed
complete delivery from 242 to 242 on HotpotQA and from 256 to 258 on 2Wiki.
The fixed-reader outcomes establish no reliable answer improvement. The
25% evidence and five-point answer gate remains open. The exact bits and intervals
clustered by supporting title are available for independent scoring.
[Exact paired development outcomes](api-follow-up-development.json) ·
[Frozen scoring limits](PROTOCOL.md)

### Reader and source diagnostics

When the V11 candidate pool contained every required source, limiting the selector to
the annotated sources delivered complete evidence on 267 of 276 HotpotQA cases and
263 of 300 2Wiki cases. The source restriction uses gold annotations only for diagnosis.

| Previously scored cases | V11 reader exact | Gold excerpts only | Gold excerpts with adjacent excerpts |
|---|---:|---:|---:|
| HotpotQA | 139/320 | 163/320 | 159/320 |
| 2Wiki | 101/320 | 134/320 | 122/320 |

Exact gold fit on 318 HotpotQA and 319 2Wiki cases. The diagnostic retained the original
context when exact gold exceeded the budget. Adjacent material preserved the gold
excerpts and used the same budget. In HotpotQA, 22 of the 24 net answers gained with
gold-only context came from cases with incomplete V11 delivery. On 2Wiki, 17 of the 33
net gains came from already complete V11 cases. This separates evidence acquisition
and delivery from the reader's sensitivity to surrounding material.
[Exact diagnostic pairs](api-follow-up-diagnostics.json)

The full public API replay delivered 236/320 and 244/320 complete evidence sets with
138/320 and 103/320 exact answers. The late-binding change added one complete evidence
set on 2Wiki and preserved both answer counts. V11 delivered 238/320 and 243/320 and
answered 139/320 and 101/320. On the earlier API, early bridge closure left out a required
source on three of 65 HotpotQA closures and two of 62 2Wiki closures. Every query was
scored, including those closures. [Exact public-API outcomes](api-follow-up-diagnostics.json)

A further probe required a later name to appear near the requested relation before
replacing an unrelated opening name. It recovered the correct source and answer on a
persisted actor-versus-director case. That case used 12 reads and three searches, up
from two reads and one search. The probe added no correct answers on the two development
cohorts and lost the late-binding gain on 2Wiki. The packaged API path retains the earlier
late-binding mechanism. [Paired outputs](api-follow-up-diagnostics.json) ·
[Archived probe](api-follow-up-selectors.tar.gz)

Two proof allocation probes selected contiguous source windows under binding and relation
constraints. The second also tried exact descriptors and separate branches for comparisons.
Both preserved 236 complete sets and 138 exact answers on HotpotQA. On 2Wiki both
delivered 243 complete sets and 105 exact answers, compared with 244 and 103 on the
pre-late-binding API used in that probe. The two gained answers had a paired 95% interval
of 0.00 to +1.56 points. Both probes returned the same evidence on their persisted fixtures
and stayed out of the production selector. [Paired outputs](api-follow-up-diagnostics.json) ·
[Archived probes](api-follow-up-selectors.tar.gz)

## Reproduce the public comparison

Use the prepared inputs from the earlier comparison, the candidate Python wheel, and
the same FLAN checkpoint. The command runs all earlier controls, verifies the archived
V11 implementation digest, and compares the public title lookup with its unindexed and
independent-selection ablations. The range-matched V11 arm has the same choice of up
to 32 publisher excerpts per source as the public arm. The report records early bridge
closures that omitted a required source and includes the original title-pair denominator.
It records candidate coverage, tokens, source reads, reader inputs and costs independently.

```sh
PYTHONPATH="$CANDIDATE_SITE_PACKAGES" HF_HUB_OFFLINE=1 TRANSFORMERS_OFFLINE=1 \
  "$BENCHMARK_PYTHON" benchmarks/public/bounded_evidence/compare_api.py \
  "$PREPARED_WORK/fresh-confirm" "$OUTPUT_DIR" --flan "$FLAN_CHECKPOINT"
```

The original `fresh-confirm` directory is previously scored development data. The
completed independent comparison used the separate `public-api-v1` partition.
Its cases and normalized questions must now be excluded from any future confirmation.
[Fresh paired results and reproduction](API_CONFIRMATION.md)
