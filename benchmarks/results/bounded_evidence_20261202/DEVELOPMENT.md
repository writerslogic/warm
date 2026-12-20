# Development diagnosis and failed probes

The native continued planner and final selector read the same sources in the
same order under a 12-materialization cap. In the development diagnosis, the
plan could materialize all required sources for 217 of 240 HotpotQA questions
and 291 of 320 2WikiMultiHopQA questions. Exact gold-only context fit on 239
and 320 questions. The unchanged FLAN reader answered 128 of 239 and 134 of
320 of those gold-context questions exactly. Gold inputs were used only in
this diagnostic and in supervised development probes that were retired.

| Development ceiling or first loss | HotpotQA | 2Wiki |
|---|---:|---:|
| Cases | 240 | 320 |
| Initial hybrid top 64 contained all required sources | 227 | 185 |
| Continued plan materialized all required sources | 217 | 291 |
| Continued plan delivered all annotated evidence | 173 | 155 |
| Continued plan missed at least one required source | 23 | 29 |
| Evidence available only below the six-source cutoff | 6 | 11 |
| Exact annotated context exceeded budget | 1 | 0 |
| Evidence lost while selecting sentences | 37 | 125 |

The two-source shortcut's earlier 2Wiki cases left out many bridge sources.
Reopening every pair for all applicable controls made omission within the
materialized pool the largest remaining recoverable loss. The Song of Mexico
and The White Demon query (`2bece30e088f11ebbd72ac1f6bf848b6`) had both films
and both directors in the continued delivery pool. Independent sentence
scoring spent tokens unevenly across the two director chains. Native
HotpotQA case `5a75d8dc5542992db94736f0` had the competition's source in
the pool and lost the sentence about its 22 teams during packing. The
retired parser also broke some names at initials or abbreviations and
delivered fragments of annotated sentences. The exact citations check
found the geometry of these misses without using labels in selection.

## Probe record

| Probe | Changed mechanism | Complete Hotpot / 240 | Complete 2Wiki / 320 | Fixed-reader exact Hotpot / 2Wiki |
|---|---|---:|---:|---:|
| Continued incumbent | Same lookup opportunities as the selector | 173 | 155 | 99/239 · 93/320 |
| V1 | Relation-linked sentence pairs with raw punctuation splitting | 174 | 183 | 99 · 93 |
| V2 | Shared passage boundaries, contextual anchors and terminal cues | 185 | 197 | Unscored · unscored |
| V3 | Two complementary packs, per-branch linkage and local grounding | 186 | 231 | 96 · 107 |
| V4 | Evaluate alias alternatives and a lexical complement when a binding fails | 185 | 221 | 95 · 108 |
| V5 | Restrict filler after a grounded joint path | 181 | 234 | 99 · 110 |
| V6 | Calibrate span support on the retired cohorts | 181 | 236 | 101 · 107 |
| V7 | Calibrate whole source pairs and close confident pairs early | 156 | 250 | 94 · 110 |
| V8 | Carry uncertainty across source pairs in a bounded beam | 175 | 248 | 96 · 102 |
| V9 | Keep the incumbent lead bias and place paired groups together | 178 | 229 | 100 · 107 |
| V10 | Retain a whole grounded pair when it fits | 177 | 231 | 98 · 107 |
| V11 | Use the V3 mechanism with explicit conflicts and ambiguity-aware scope | 187 | 229 | 96 · 107 |

The continued incumbent's development reader count on HotpotQA uses the 239
gold contexts that fit for the ceiling diagnostic. Probe readers scored all
cases. [Exact diagnostic bits and probe counts](development.json)

The sentence-selection gain of V3 on 2Wiki survived the two-branch test.
Calibrating on source pairs improved 2Wiki evidence further and regressed
HotpotQA. The softer beam still regressed fixed-reader answer accuracy.
Lead-biased fill and retaining entire paired sources did not solve the
answer loss. The confirmation candidate keeps the deterministic paired
mechanism without a learned model. [Archived implementations](development-selectors.tar.gz)

Previous phase binding, structured features, contextual omission, learned
compression and acquisition comparisons remain in their original result
directories. [Contextual evidence and compression](../contextual_evidence_20261201/README.md) ·
[Structured selection](../structured_evidence_20261201/README.md) ·
[Adaptive retrieval](../adaptive_retrieval_20261201/README.md)
