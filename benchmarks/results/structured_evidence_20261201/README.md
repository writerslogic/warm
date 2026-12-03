# Source-grounded evidence selection

This is a retrieval-only comparison. The selector receives no answer, gold passage ID, question category or decomposition from the dataset. Only complete delivery of annotated evidence and partial evidence recall are scored.

## Protocol fixed before HotpotQA scoring

- Development uses the first three LoCoMo conversations. The previously evaluated LoCoMo holdout is excluded. Frozen LongMemEval-S development rankings support a separate equal-budget text-coverage check.
- The untouched retrieval test is 240 HotpotQA distractor validation questions. Select the lowest SHA-256 hashes of `warm-evidence-v1:` plus the question ID, without category or evidence information. Score delivery of every paragraph that contains an annotated supporting sentence. Units are complete paragraphs in HotpotQA and complete turns in LoCoMo. Each comparison has a 512-token context limit, including per-unit separators, and at most 12 passages.
- Controls are BM25, exact cosine using cached local Granite 30M embeddings, and their reciprocal-rank fusion. Context-selection variants share the hybrid top-50 pool, or the full available pool when smaller. They keep the highest-fitting initial passage and add bounded marginal coverage of unmet query terms. Fixed ablations add adjacent units, rare shared lexical terms, extracted entity mentions, a same-role entity bridge across distinct predicates, both typed signals, or a phase-add superposition of the same role/entity features. Adjacency is a control within the original pool. Each candidate gets at most one bridge contribution and repeated links never count as independent support.
- The private producer is an unpublished Narrative Graph 0.4.0 worktree snapshot. Raw candidate propositions and links retain spans, roles, polarity, factuality, modality and speaker/listener information. The snapshot has no per-proposition confidence field. Selector inputs come from the source text, cached embeddings, and grounded producer outputs. Explicit links limited to one passage are recorded for coverage analysis and provide no cross-passage edge. The phase implementation tests the representation against exact role matching under the same inputs and budget.
- Retention requires at least a 3 percentage point complete-delivery gain over text-set selection on the untouched data, a paired two-sided exact test below 0.05, no category decline greater than 2 percentage points, and less than 5 ms p95 added selector cost. The benchmark reports paired changes against ranked text and text-set selection, and against exact role matching for the phase arm. Cost includes token delivery and prototype selection latency. Extraction and cached feature size are measured separately.

## Results

| Selector | HotpotQA complete / 240 | Gained / lost vs ranked hybrid | Mean context tokens | Selector p95 |
|---|---:|---:|---:|---:|
| BM25 | 172 | 3 / 26 | 475.3 | 28 µs |
| Local vector | 198 | 19 / 16 | 474.2 | 24 µs |
| Ranked hybrid | 195 | 0 / 0 | 474.9 | 17 µs |
| Query term coverage | 193 | 3 / 5 | 474.9 | 55 µs |
| Adjacency control | 193 | 3 / 5 | 474.9 | 77 µs |
| Rare lexical bridges | 195 | 7 / 7 | 475.9 | 147 µs |
| Extracted entities | 194 | 11 / 12 | 476.9 | 86 µs |
| Proposition roles | 189 | 5 / 11 | 476.1 | 87 µs |
| Extracted entities and proposition roles | 189 | 12 / 18 | 477.3 | 97 µs |
| Phase-add role binding | 191 | 5 / 9 | 475.3 | 363 µs |

The combined structured arm gained 11 and lost 15 against text-set selection. The extracted-entity arm alone gained 10 and lost nine against text-set selection, with comparison questions falling from 54/59 to 51/59. Phase binding gained two absolute completions over exact roles and remained below ranked hybrid. No selector met the retention criterion. HotpotQA is an out-of-domain test of passage selection, so these results establish neither narrative reasoning quality nor the value of a better proposition producer.

In LoCoMo development, ranked hybrid delivered 215/383 and query-term coverage 217/383 (+5/−3). The combined arm kept 217/383 (+1/−1 against query-term coverage). The adjacency control benefited this conversational data, increasing 215/383 to 228/383 (+16/−3 against ranked hybrid). HotpotQA has one paragraph per source in the pool, so the adjacency control has no eligible links there.

In the frozen LongMemEval-S development rankings, equal-budget marginal term coverage delivered 86/94 against 87/94 for the incumbent (+0/−1). Mean context cost was 5,469 vs 5,513 tokens. The LongMemEval-S held-out questions and the prior LoCoMo held-out conversations were excluded.

HotpotQA's raw structured cache accounted for 6.38 MB of JSON for 2,611 passage and query records, with mean local extraction cost of 191 µs per unit. The timings in the table cover the selector on cached inputs. They exclude local embeddings, corpus feature preparation and transport.

The engine continues to accept caller metadata through the document API. The tested Graph projection and phase scorer remain development experiments.

## Reproduction

Use the [LoCoMo dataset](https://github.com/snap-research/locomo/blob/cbfbc1dba6bc53d00625212a0f22d55ffee7c1fc/data/locomo10.json) and [HotpotQA distractor validation](https://huggingface.co/datasets/hotpotqa/hotpot_qa). Build `benchmarks/public/structured_evidence_features.rs` as a private Cargo binary. The development manifest uses `anyhow = "1"`, `serde = {version = "1", features = ["derive"]}`, `serde_json = "1"`, a path to WARM at `f1795e61` with only `local-embed`, and a path to the Graph snapshot with only `serde`. The local Granite 30M int8 pack has SHA-256 `6a1cc24734a57e4524ecdab1466b2c14535a059b393c76c418ca458ec29602dd`. Hashes of the private Graph snapshot's `src/propositions.rs` and `src/types.rs` are `83ad028df3e75369e2e0e3083810383c738a25b96a3b6d210bfcd00b65c955fb` and `f955fc4ebd92b3cadcc92e10fddf84373b3f40deb745aa976f81fd23572e2339`.

```sh
uv run --no-project --script benchmarks/public/structured_evidence_eval.py hotpot-fresh validation.parquet inputs.jsonl
warm-evidence-probe GRANITE_PACK < inputs.jsonl > features.jsonl
OPENBLAS_NUM_THREADS=1 uv run --no-project --script benchmarks/public/structured_evidence_eval.py \
  hotpot-fresh validation.parquet result.json --features features.jsonl
```
