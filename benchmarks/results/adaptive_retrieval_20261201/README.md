# Cost-aware evidence retrieval with WARM

The anchor-first planner passed confirmation on two new 320-question cohorts at a ceiling of 256 evidence tokens and 12 source reads. It recovered complete annotated evidence on **208/320 HotpotQA questions and 137/320 2WikiMultiHopQA questions**, compared with **187/320 and 112/320** for the strongest compressed-adjacency control. Mean source materializations fell by 19% and 23%. The local native-Python API returns exact byte ranges, source IDs, versions and the work charged to each request. [API and usage](../../public/adaptive_retrieval/README.md)

## Headroom

The 240-query Hotpot development diagnosis found 42 questions missing a required source from the incumbent's read pool. Another 27 had the source below the six-source packing cutoff, 39 lost evidence in selection, and one exact annotated set exceeded the budget. Full annotated paragraphs exceeded the budget on 45. The native top 64 contained every required source for 227/240. The fixed reader missed 66/131 queries even when the incumbent delivered every annotated sentence, and answered 128/240 exactly with the annotated-sentence oracle. On the fresh 2Wiki corpus, 170/320 queries lacked a source in the incumbent's read pool, including false title routes. Another 19 lost sources at the packing cutoff and 51 lost evidence in selection. All annotated sets fit at sentence granularity, while 198 full paragraph sets exceeded the ceiling. The oracles were used for diagnosis. [Development trace](diagnosis.json) · [2Wiki trace](wiki-diagnosis.json)

The previous fixed-pool selection, associative binding and exact-recovery omission experiments remain the reference for those mechanisms. The three new specifications cover cost-aware planning, active acquisition, and coding with decoder side information and exact refinement. The public runs implement the first two. [Design and prior art](../../public/adaptive_retrieval/DESIGN.md) · [Earlier contextual evidence results](../contextual_evidence_20261201/README.md) · [Earlier structured evidence results](../structured_evidence_20261201/README.md)

## Complete evidence at 256 tokens

| Retrieval arm | HotpotQA / 320 | 2Wiki / 320 |
|---|---:|---:|
| Exact title lookup alone | 49 | 61 |
| Exact BM25 postings | 135 | 77 |
| Native hybrid paragraphs | 117 | 55 |
| Native hybrid, RRF with exact sentences | 141 | 80 |
| Native hybrid, normalized blend with exact sentences | 144 | 83 |
| Lexical plus compressed adjacency | 182 | 112 |
| Hybrid plus compressed adjacency with paired ordering | 187 | 112 |
| Active acquisition | 192 | 109 |
| Planner with early closure disabled | 205 | 121 |
| **Cost-aware planner** | **208** | **137** |

Against hybrid adjacency, the planner gained 38 and lost 17 Hotpot cases, a gain of 6.56 points with a paired 95% interval of +1.88 to +10.94. It gained 26 and lost one 2Wiki case, a gain of 7.81 points with an interval of +4.99 to +10.94. Against the tied lexical adjacency control on 2Wiki it gained 30 and lost five. The planner delivered 30 Hotpot and 43 2Wiki complete sets with a required source outside the native hybrid control's reads. Those counts were two and zero against hybrid adjacency. Complete source coverage of the full read pool was 282/320 and 234/320 for the planner, compared with 284/320 and 235/320 for hybrid adjacency. The advantage over the adjacency control comes primarily from using the read and context budgets to deliver more of the sources already available to that control. [Hotpot paired results](hotpot-confirmation.json) · [2Wiki paired results](wiki-confirmation.json)

The planner probes endpoints of exact mentions from a single resolved anchor before committing to dense search. It keeps the originating sentence and tests the terminal evidence. Ambiguous aliases and possible revisions can reopen the search, preserving the initial witness and adding competing observations. Disabling early closure left delivery at 205 and 121 and restored all of the saved read budget. The unchecked arm closed 145 and 139 bindings, of which 30 and five lacked a required source. The validated arm closed 69 and 59, of which eight and two lacked a required source. The shared two-title shortcut lacked a required source on 6/34 Hotpot cases and 74/133 2Wiki cases. These rates use every routed query and the full benchmark totals include the unhandled cases. The 2Wiki bridge-comparison category remains difficult at 1/77, compared with 2/77 for hybrid adjacency. [Protocol and ablations](../../public/adaptive_retrieval/PROTOCOL.md) · [Qualification summary](qualification.json)

Standalone active acquisition missed the promotion gate. Compared with hybrid adjacency it gained five complete sets on Hotpot and lost three on 2Wiki. Removing the unbound-name and revision probes yielded 191 and 109, versus 192 and 109 with them. The planner's benefit is established for the whole tested distribution. The public QA run provides few revision-triggered cases. The native controlled tests exercise repeated aliases and conflicting statements with distinct sources.

## Fixed-reader answer quality

| Context supplied to FLAN-T5-small | Hotpot exact / 320 | Hotpot token F1 | 2Wiki exact / 320 | 2Wiki token F1 |
|---|---:|---:|---:|---:|
| Native hybrid | 111 | .446 | 81 | .292 |
| Hybrid plus compressed adjacency | 112 | .472 | 87 | .325 |
| Lexical plus compressed adjacency | 117 | .492 | 89 | .326 |
| Active acquisition | 114 | .483 | 90 | .325 |
| Planner with early closure disabled | 119 | .499 | 90 | .328 |
| **Cost-aware planner** | **125** | **.512** | **99** | **.372** |

Against lexical adjacency, the exact-match change was +2.50 points on Hotpot with a paired interval of −1.26 to +6.56, and +3.13 points on 2Wiki with an interval of +1.25 to +5.31. The fixed model, prompt, greedy generation and grader were identical. The reader model occupied 311.1 MB and its own latency and peak RSS are recorded separately. [Hotpot reader](hotpot-reader.json) · [2Wiki reader](wiki-reader.json)

## Deployment costs

| Corpus and retrieval arm | Reads per query | Source bytes per query | Query embeddings per query | Linux warm p95 | Windows warm p95 |
|---|---:|---:|---:|---:|---:|
| Hotpot hybrid adjacency | 10.94 | 5,470 | .89 | 18.87 ms | 94.91 ms |
| Hotpot planner | 8.91 | 4,351 | .68 | 19.29 ms | 89.92 ms |
| 2Wiki hybrid adjacency | 7.84 | 4,792 | .58 | 13.99 ms | 68.75 ms |
| 2Wiki planner | 6.06 | 3,911 | .40 | 14.45 ms | 69.85 ms |

The five-process Linux cold medians for store open, embedding model load and the first request were 378 ms and 192 ms for the planner, compared with 375 ms and 189 ms for hybrid adjacency. The same first question was used in each corpus. Linux peak process RSS for the planner was 276 MiB and 240 MiB, within 3 MiB of the hybrid adjacency control. The planner used 61.30 MB and 45.88 MB of allocated store, source, index and model data. Each total includes the 34.11 MB Granite pack and the exact title index. Hybrid adjacency added 138 KB and 62 KB of compressed adjacency to those deployments. On a separately built store without dense document values or a loaded model, lexical adjacency used 14.04 MB and 5.56 MB and had Linux p95 of 2.07 ms and 2.48 ms. Its delivery counts matched the shared-store lexical control. [Cold, warm, storage and RSS measurements](platform-costs.json)

The actual Windows x64 host and the Linux x86-64 WSL2 host delivered identical per-query evidence flags and charged reads for the four measured native arms. Both reproduced all 640 planner contexts and 4,757 exact citations through the native API. The run used pooled validation abstracts and background articles. Coverage estimates apply to those inventories and the fixed reader. [Reproduction instructions](REPRODUCE.md)
