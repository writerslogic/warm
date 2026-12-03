# Adaptive retrieval and verified evidence

## Capability target for 2031–2036

A query maintains a set of unresolved evidence requirements with scope, time and provenance constraints. It can retain several competing bindings for an entity or relation. Each completed operation contributes an observation and its cost. The system can ask for a missing bridge, a competing binding, or a source that distinguishes a general rule from an exception. It can stop with a verifiable packet and an explicit unresolved requirement when the remaining budget rules out further acquisition.

Retrieval scores estimate relevance. A literal title mention and a source span verify what the source says. The caller evaluates whether the cited text supports the conclusion and whether the source is credible. Exact evidence annotations are reserved for the diagnosis and scoring.

## 1. Cost-aware planning over uncertain bindings

**Representation.** A partially bound query has role-bearing requirements and candidate identities. Each row records an alias occurrence, direction, a relation family, source revision and byte span, plus projected remaining work. Two identical names with different source IDs remain distinct. Competing relations can point to the same identity without collapsing into one claim. A cheap exact probe has a different cost from a dense search or scanning an adjacency row.

**Update rule.** Start with exact title windows and retain unresolved or colliding aliases. After reading an anchor, look for a relation and a grounded mention that can bind the next requirement. Validate a proposed endpoint against the other requirement. A unique supported path can satisfy a narrow query with two materializations. A competing witness, missing endpoint, or weak terminal match leaves the requirement open for hybrid search. At larger scale the planner would keep a bounded frontier and rank operations by expected newly verified requirements per unit of work, reserving enough budget for a fallback.

**Prediction.** Relative to a hybrid incumbent with the same title shortcut, conditional exact probes reduce full-distribution source materializations and query inference while preserving delivery across ambiguous and ineligible queries. An exact route without independent terminal validation should accept more coincidental aliases or incomplete paths.

**Full cost.** Charge lookup keys and collision lists, predicate rules, source reads including failed probes, terminal verification, remaining hybrid infrastructure, join state, lexical and dense ranking, model inference, tokenization and rendering. An optional persistent relation producer also incurs ingest, updates, deletion, revisions and multiple-version retention. The prototype derives its relation witnesses from already read sources.

**Falsifying probe.** Disable terminal validation and test both routes on all held-out queries, including repeated roles, nested ambiguity and title collisions. Compare against title-resolved hybrid and scoped exact postings at the same ceilings. Low eligibility, unchanged full-distribution reads, or a fall in delivery or fixed-reader quality can falsify the resource prediction.

System R estimates access and join costs. Eddies reorder operators as observations arrive. The hypothesis here is about uncertain semantic bindings whose validation can replace expensive search work. [Selinger et al.](https://web.eecs.umich.edu/~michjc/eecs584/Papers/selinger_1979.pdf) · [Avnur and Hellerstein](https://www2.eecs.berkeley.edu/Pubs/TechRpts/1999/5714.html)

## 2. Active acquisition of missing evidence

**Representation.** Keep acquired sources and a separate frontier of possible bridges. A bridge has a source occurrence, candidate endpoint, and the query terms or relation cues it might resolve. Two claims that bind the same requirement differently become rival probes. Query terms left after removing the seed title or witness are a lightweight estimate of a missing requirement.

**Update rule.** Score a bridge using the seed witness and a lexical search scoped to its candidate endpoints. A probe targets residual question terms and relation cues. If a first probe produces no credible endpoint, spend remaining reads on a broader retrieval operation. For requests about changes, dates or exceptions, coverage must include the qualifier or a competing observation when one is available. The public QA prototype tests the bridge-acquisition part. The question text and acquired source spans are its observations.

**Prediction.** Whole-query recovery rises because some supporting sources lie outside the original hybrid read pool. At fixed source reads and context tokens, exact adjacency expansion with the original query should recover fewer complete sets if observation-conditioned acquisition contributes independently.

**Full cost.** Charge initial searches, seed scans and phrase matching, any maintained adjacency, scoped and open postings or vector scans, discarded and repeated reads, fallback, plan state, and rendering. Exact spans preserve attribution. Additional evidence may still confuse a fixed reader, so answer quality is a separate endpoint.

**Falsifying probe.** Use compressed exact adjacency, conditional probes with the original query, and a no-acquisition control. Score both candidate recovery and final delivery and count recovered supports outside the incumbent's returned sources. The mechanism fails if its gains come from ordering the original pool alone, or if the stronger matched controls eliminate the advantage. A controlled ambiguity probe should preserve distinct witnesses when the revision or endpoint can change the answer.

IRCoT alternates retrieval and generated reasoning. Multi-Hop Dense Retrieval conditions later search on earlier paragraphs and Asai et al. search across article-link paths. Active retrieval in FLARE parallelizes acquisition with the generation process using predicted low-confidence content. Here the next operation is a bounded query derived from retrieved source occurrences. [Trivedi et al.](https://aclanthology.org/2023.acl-long.557/) · [Xiong et al.](https://arxiv.org/abs/2009.12756) · [Asai et al.](https://arxiv.org/abs/1911.10470) · [Jiang et al.](https://arxiv.org/abs/2305.06983)

## 3. Task-aware coding with exact refinement

**Representation.** Keep an exact compressed source archive keyed by revision, with a sparse set of projections for recurring typed requirements. A projected value carries its role and a reversible source address. Precision can be coarse for ordering candidates, bounded for numerical questions, or exact for names, wording, provenance, polarity, modality and correction. A shared coding context is identified by version and content hash. A decoder that lacks it must fetch it or use the exact source path.

**Update rule.** Learn which projections avoid source work at each required fidelity using mixed development workloads. Commit new projection addresses with the source revision, invalidate old addresses on replacement, and include any shared dictionary containing deleted material in erasure. Refine when a query could distinguish two values inside the current uncertainty interval, or source agreement is unknown. A refinement reads the addressed range or independently encoded exact frame for answer-bearing residuals.

**Prediction.** On a mixed held-out workload, projected answers and exact refinements reduce byte reads at equal exact evidence recovery and fixed-reader quality. The changed assumption from literal omission is that a typed projection can answer a subset of needs directly and every other need is served from a random-access exact archive. A projection's bytes remain charged even when the rare query requires the source.

**Full cost.** Count dictionaries, pinned context and hashes, precision tags and indexes, exact sources, duplicate or residual bytes, tokenizer and decoder state, peak build storage, decode latency, refinements, update and deletion rewrites, and the resulting reader tokens. A fair comparator is independent-block Zstandard plus sparse span offsets and the existing shared-dictionary text checkpoint. Charge preshared context to the deployment that maintains it.

**Falsifying probe.** Sweep common typed lookups, arbitrary exact requests and answer-changing exceptions, including novel names, units, negation, quotation, dates and corrections. Reopen after updates, deliberately remove a decoding dictionary and check exact recovery. The prediction fails if random-access exact frames achieve the same read cost at total equal space, or if projected context worsens complete evidence or reader quality. Prior literal omission spent more than exact blocks to restore the source and is retained in the earlier results.

Wyner–Ziv coding studies rate distortion with decoder side information. Successive refinement formalizes when layered fidelity is feasible. LLMLingua-2 learns token retention for prompt compression. The proposed mechanism conditions fidelity on a requirement and pays explicitly for verified recovery. [Wyner and Ziv](https://web.mit.edu/6.962/www/www_fall_2001/kusuma/wynerziv.pdf) · [Equitz and Cover](https://isl.stanford.edu/~cover/papers/transIT/0269equi.pdf) · [Pan et al.](https://www.microsoft.com/en-us/research/publication/llmlingua-2-data-distillation-for-efficient-and-faithful-task-agnostic-prompt-compression/)
