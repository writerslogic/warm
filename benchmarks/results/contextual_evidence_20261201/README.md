# Contextual resolution and evidence delivery

## Supported claim

On fresh HotpotQA and 2WikiMultiHopQA candidate pools, questions naming exactly two unambiguous multiword source titles benefited from resolving those titles before materializing context. Delivering both source paragraphs when they fit and selecting exact sentences otherwise increased complete delivery by **27.5 percentage points** in each cohort at a 256-token ceiling, relative to ranked hybrid passages. The route used two sources and zero dense vectors. This is a claim about this query stratum and supplied candidate pools. In an open corpus, title resolution and candidate recall are additional stages.

| Independent title-routed cohort | Ranked hybrid | PPR passages | Flat sentences | General adaptive | Title pair, paragraphs | Title pair, adaptive | Paired 95% interval vs ranked |
|---|---:|---:|---:|---:|---:|---:|---:|
| HotpotQA, 80 | 44 | 45 | 52 | 50 | 51 | **66** | +15.0 to +38.8 pp |
| 2WikiMultiHopQA, 80 | 33 | 34 | 54 | **59** | 34 | **55** | +17.5 to +38.8 pp |

The gate qualified 895/6,118 eligible HotpotQA questions and 1,066/1,919 eligible 2WikiMultiHopQA questions before independent-case sampling. The named pair contained every annotated source on 69/80 and 58/80. Thus 11 and 22 misses were incurred before selection. Relative to pair-only paragraphs, adaptive resolution gained 15 and 21 complete sets with zero losses. Relative to the general adaptive mode, the title route gained 22 and lost six on HotpotQA and gained four and lost eight on 2WikiMultiHopQA.

Materializing and ranking the provided bundle took a median 0.17 vs 0.89 ms on HotpotQA and 0.16 vs 0.67 ms on 2WikiMultiHopQA. The two-title route prepared 71 KB vs 436 KB and 80 KB vs 283 KB of source text. Source bytes expanded for final evidence were similar. With frames already built, the direct source stage took 0.063 ms median in both cohorts and the ranked source stage took 0.047 and 0.049 ms, excluding hybrid ranking in those two values. The direct route removes query embedding inference and reads zero passage-vector bytes. A deployment retaining hybrid fallback still needs its index and model. The timing comparison concerns this Python prototype and supplied passage pools.

The fixed reader answered 20 vs 23 questions exactly on the HotpotQA route cohort, and 36 vs 37 on 2WikiMultiHopQA. The paired differences remain inconclusive. Mean reader inputs fell from 286 to 247 and 293 to 228 tokens respectively.

## General selection

The prototype ranks passages, builds a sentence-level inverted index and exact offsets for the candidate bundle, and allocates the remaining evidence budget against query matches and the cost of each source-linked group. A sentence can open a bounded outgoing title edge when it provides a query match. An exact title collision blocks the edge. Source titles are charged once and the tokenizer checks the joined evidence string. Reader-visible sentences stay verbatim. A leading reference can require its preceding sentence. An optional producer can supply directed, time- and scope-qualified links between exact revision occurrences.

The first development run identified 69 selection misses and 44 cases where annotations fit only after paragraph localization at 256 tokens. One annotated set exceeded the sentence oracle budget. A second development iteration consolidated source headers and boosted a named destination only until it got evidence. The final development selector delivered 163/240 at 256 tokens, versus 143 for matched flat sentences and 126 for ranked paragraphs.

| Independent cohort | Budget | Ranked hybrid | Exact dense | PPR passages | Flat sentences | General adaptive | Adaptive minus flat, paired 95% interval |
|---|---:|---:|---:|---:|---:|---:|---:|
| HotpotQA | 256 | 123 | 115 | **134** | 121 | 129 | −1.25 to +7.92 pp |
| 2WikiMultiHopQA | 256 | 69 | 66 | 73 | 109 | **119** | +0.42 to +8.33 pp |
| HotpotQA | 512 | 182 | 175 | **203** | 183 | 195 | See paired records |
| 2WikiMultiHopQA | 512 | 144 | 139 | 176 | 149 | **179** | See paired records |

The general selector missed the fixed 256-token retention gate. The directed-link ablation isolates a narrower contribution. At 512 tokens, enabling the same links recovered 14 complete sets with zero losses on HotpotQA and 28 with zero losses on 2WikiMultiHopQA. At 256 tokens the corresponding changes were +18/−1 and +9/−1. This measures the incremental effect of the bounded bridge inside the same selector. Exact excerpts plus a title preserve literal provenance, and they can still leave a referent unresolved when the local rule misses it. Optional heuristic antecedent expansion gave mixed gains. Caller-required evidence dependencies always share the selection budget.

Every annotated source was initially available in both supplied pools. Top-six ranked passages contained every support source on 201/240 HotpotQA and 174/240 2WikiMultiHopQA cases. Sentence-level qualifier completion at 256 tokens was 132/211 and 114/209 for the adaptive method, versus 132/211 and 78/209 for ranked paragraphs. This metric checks exact delivery of annotated sentences containing a qualifier pattern. The controlled omission experiment below checks individual answer-changing fields.

The earlier evidence is retained in its original directories. The previous 240 HotpotQA cases gave 195 complete paragraphs for ranked hybrid, 193 for query-term set selection, 189 for combined entity/proposition links and 191 for phase binding. Frozen LongMemEval-S development dropped from 87/94 to 86/94. The new HotpotQA and 2WikiMultiHopQA cohorts exclude every normalized article title from development and each previously sampled cohort within this study. The frozen LoCoMo and LongMemEval rankings and graders remain the reference for those tasks.

### Fixed reader and protocol-matched controls

FLAN-T5-small used the same prompt, greedy decoding, 32 generated-token ceiling, and exact-match/token-F1 scorer for each delivery. HotpotQA exact matches were 73/240 for ranked passages, 68 for flat sentences, 77 for PPR and 76 for the general adaptive method. On 2WikiMultiHopQA the counts were 56, 56, 61 and 58. Paired adaptive-minus-ranked exact-match intervals include zero in both cohorts. With oracle sentences the same reader answered 120/240 and 99/240 exactly. With complete adaptive evidence it still missed 74/129 and 82/119. Selector gains and reader failures are separate measurements.

The 512-token ranked context gave 76 and 61 exact matches, with about 555 reader input tokens per question. The 256-token adaptive context gave 76 and 58 with about 312 and 306 reader input tokens. Median reader latency in these runs fell from 259 to 158 ms and from 253 to 153 ms. This cross-budget comparison lacks a noninferiority margin and has lower complete-evidence delivery at 256 tokens. It shows the observed reader cost and quality at these operating points.

| Comparison | Implementation and protocol |
|---|---|
| HippoRAG2 | The matched PPR component shares the same candidate pool and literal-title edges. The full implementation also links query triples, extracts entities and facts, builds synonym edges and uses passage nodes. Those costs and the published open-corpus configurations differ. [HippoRAG2 implementation](https://github.com/OSU-NLP-Group/HippoRAG/tree/d5c8329422e0a0b834a15874545cb6a74b4f9b26) |
| Hindsight | Ranked hybrid shares the keyword and semantic reciprocal-rank fusion idea. Hindsight also retains extracted memories, adds graph and temporal search and reranks. Its current end-to-end evaluation delegates the answer and judge protocol to AMB. [Hindsight implementation and benchmark](https://github.com/vectorize-io/hindsight/tree/a4299d0d7db09393484aa72cdb1bf0b4a8d5daa7/hindsight-dev/benchmarks) |
| PropMem | `entity_filter` matches the scoped entity lookup component on source titles. The reference system also embeds propositions and chunks and uses the MemEval benchmark protocol. [PropMem](https://github.com/ProsusAI/MemEval/blob/807ae6d7d8a5b76f6fe964d5a581d96c036e2ac4/PROPMEM.md) |
| PEC-HOP | `card_hops` follows the published seed, anchor expansion, second ranking and ±1-sentence hydration schedule. It shares our lexical scorer and reader in place of the paper's dense card index and calibrated prompts. [PEC-HOP algorithm](https://aclanthology.org/2026.emnlp-main.849/) |
| SPARE-RAG | `repair_coverage` starts with four passages and uses lexical coverage as a matched repair control. The paper's planned information needs, coverage grader, neural pruner and verifier use different inputs. The authors list their derived records and annotations as available upon request and describe the code and checkpoints as awaiting public release. [SPARE-RAG protocol and availability](https://www.mdpi.com/2078-2489/17/10/1052) |
| LLMLingua-2 | The official BERT token classifier compresses the same top six passages on a fixed 80-case prefix per confirmation cohort. The wrapper keeps source headings and requests digit retention. A final `o200k_base` ceiling applies and the same local reader grades the compressed input. [LLMLingua-2 implementation](https://github.com/microsoft/LLMLingua/tree/2c6af3f84b9a8f85d6b0903ec13dbed26b7dccf8) |

The official compressor retained every annotated sentence string on 0/80 HotpotQA and 2/80 2WikiMultiHopQA cases. The general adaptive arm delivered 36/80 and 42/80 on the same cases. Exact-match reader scores were 11 and 15 for the compressor, versus 21 and 13 for adaptive. Mean evidence input was 252 and 250 tokens for LLMLingua-2. The compressor used 713 MB of model files and roughly 1.36 million KiB peak RSS. CPU compression took 1.54 and 1.68 seconds median. Removing masked BERT padding produced byte-identical compressed outputs on 33 cases checked against the full padded forward pass. Exact string delivery and reader answer quality can diverge substantially under token pruning.

These component scores estimate behavior under the shared local budget. Published full-system scores use different source pools, extraction, readers or graders. All inference ran locally.

## Contextual omission and physical encoding

The English test uses work-disjoint public-domain prose. The Hebrew test uses separate books of the pointed Westminster Leningrad Codex. Verse boundaries supply the local context and up to six neighboring verses supply the wider context. The target retains pointing and removes cantillation in preprocessing. The literal arm removes the pointing while preserving the consonants and matres. A dictionary trained on the independent works supplies isolated guesses, a short flank model supplies sentence context, and repeated paragraph terms supply a wider prior. For stress cases, a caller supplies the names and invented vocabulary of each work as an authoritative versioned glossary. The test measures recovery of this edition's pointing. [Gutenberg corpus](https://github.com/nltk/nltk_data/tree/550b6625bcef1f2abff2ff770a5a0d272c9c6b2a/packages/corpora), [Open Scriptures Hebrew Bible](https://github.com/openscriptures/morphhb/tree/db6c5c9b46b8f39346f10915ddb1a70dcd429901/wlc)

| Sample | Isolated exact words | Sentence context | Paragraph context | Exact blocks after paragraph decode | Contextual original → omitted o200k tokens |
|---|---:|---:|---:|---:|---:|
| English, 619 blocks | 29,308/42,805 | 32,022 | 31,989 | 1 | 53,637 → 75,391 |
| Hebrew, 189 blocks | 9,834/16,812 | 9,942 | 9,957 | 0 | 118,831 → 33,515 |

Context improves literal reconstruction over isolated decoding in both languages. The wider prior helped slightly in this Hebrew sample and degraded the English sample relative to sentence context. The English skeleton used fewer UTF-8 bytes and more tokenizer tokens. The Hebrew skeleton used fewer by both measures.

Some answer-changing fields survived far better than the full text. In 64 constructed cases the paragraph decoder preserved dates, numbers, negation and modality in all 64. With the work glossary it also preserved all rare names and coinages. It preserved none of the marked event, attribution or correction phrases exactly. These are byte-exact field checks against annotations and represent a narrow stress distribution. The exact residual and compositional variants recover every block and every marked field.

| Random-access storage | English bytes | Hebrew bytes |
|---|---:|---:|
| Shared-dictionary LZ4, WARM-style sampled dictionary | 168,500 | 131,973 |
| Zstandard exact, independent blocks | **150,075** | **102,900** |
| Literal paragraph stubs and decoder model | 395,397 | 189,473 |
| Exact residual | 457,848 | 253,088 |
| Confidence-gated selective omission and exact residual | 472,524 | 261,476 |
| Compositional codebook or omitted-character runs, exact | 464,860 | 242,294 |

All rows charge indexes and applicable dictionaries or model images. Whole-stream Zstandard gives 85,795 and 56,204 bytes with a different random-access contract. Where exact source fallback is permitted, the decoder uses a bitmap to fetch the original compressed block on 618/619 English and 189/189 Hebrew blocks. The fallback costs 545,514 and 292,361 bytes, including both representations and their tables. Exact residual decoding took 1.53 ms and 0.57 ms p95 per block. The trained contextual models occupy 282,446 bytes for English and 127,013 for Hebrew before the compositional codebook. Verified deletion would require rewriting any shared dictionary carrying erased source material.

For the English frames, base64 presentation took 150,961 o200k tokens and the 16-character Greek glyph alphabet took 257,536. That alphabet used 670,692 UTF-8 bytes. The separate visual arm encoded 64 compressed blocks as QR raster images and recovered every byte using ZXing. It used 68,679 PNG bytes versus 10,967 binary payload bytes, plus the roughly 2.0 MB barcode library. The image decoder runs outside the language model, and text-token budgets apply to the decoded text. [ZXing-C++](https://github.com/zxing-cpp/zxing-cpp)

## Associative binding and interference

The association test shares role namespaces but binds subject and object separately, with scope as another factor. It uses independent calibration and evaluation draws, correlated tuple families, held-out absent tuples, reversed roles and wrong-scope queries. Exact adjacency uses delta-varint postings plus Zstandard. Phase variants compare a single field, bounded blocks, 4-, 8- and 12-bit phase, splitting by poor present-trace margin, and exact verification. The histogram is a matched component of the engine's phase graph with an additional scope factor. Generated codebooks charge the seed and query generation work. The histogram logs the bytes of the ordered event stream separately.

The equal-persistent-size phase field missed present tuples at every tested load. At 512 facts both the exact index and global phase field use 1,176 bytes. The phase field found 132/512 present tuples. The best constrained block arm used 1,136 bytes and found 211/512. At 2,048 facts the best space-constrained phase arm found 889/2,048 with 19 absent false associations. Splitting to 16-fact 4-bit blocks at 6,221 bytes recovered all 512 and produced five absent false associations, five reversed-role and six wrong-scope false associations. Exact lookup recovered every tuple and object set. The 8-bit block representation with exact verification eliminated false matches on that run at 13,157 bytes, with recall still bounded by the first stage.

The size budget includes seeds, phase arrays, tree directory and exact verification postings when used. Warmed resident Python containers and builder scratch are measured separately. A threshold admitting roughly 1% negative matches can yield many spurious objects when a query checks a large codebook. Under tight space, 4-bit blocks retained more dimensions and consistently retrieved more facts than higher precision. The raw results include lookup latency and the cost of exhaustive object decoding.

## Engine audit and measured costs

The engine already has opt-in shared-dictionary LZ4 checkpoint text, a packed shared term dictionary, two integer planes with rigorous coarse and residual screening and exact dense refinement, quantized ANN indexes, phase vectors, and packed resonator codebooks. Document search uses the lexical and dense paths. Quantized phase and resonator codebooks are separate building blocks. The prototype adds query-conditioned exact evidence packing and gated source routing outside those implementations.

The native footprint probe replays 2,371 development passages with 240 paired queries. Dense mode uses the exact Granite vectors. The two checkpoint arms omit dense values to isolate WARM's text storage path.

| WARM mode | Allocated bytes after compaction | Reopen RSS | Reopen wall | Query p95 |
|---|---:|---:|---:|---:|
| Dense hybrid | 7,282,688 | 43,496 KiB | 616 ms | 0.272 ms hybrid |
| Plain lexical checkpoint | 4,313,088 | 27,172 KiB | 1.54 ms | 0.092 ms lexical |
| Shared-dictionary LZ4 checkpoint, decode cache disabled | 1,703,936 | 27,652 KiB | 2.07 ms | 0.194 ms lexical |

The dense mode opened via journal replay. Sparse-file allocation excludes unwritten reservation bytes. The dense native result includes the segment and text mapping. The Python selector accounting separates exact frames, source tables, title adjacency, term dictionary, postings, vectors, ranking, decoding and process RSS. In the HotpotQA confirmation pool the 3.68 MB dense passage vectors exceeded the 0.84 MB compressed source frames. A reusable sentence index adds 2.60 MB of serialized routing fields before runtime allocation overhead. This prototype builds that index locally rather than retaining a second dense sentence index. The embedding pack is 34.1 MB, with embedding and cache preparation measured separately. Reader weights, prompt-token work and experiment cache bytes appear in the corresponding artifacts. The native and SQLite probes measure persistent file allocation and process peaks. Temporary on-disk peaks during compaction are outside the measured scope.

The revision archive uses SQLite transactions and exact revision pins. Required links resolve transitively within the current scope and effective interval. Updating or deleting a required endpoint invalidates the dependent revision until advanced and relinked. An already acquired snapshot retains its pinned view. The contract accepts caller-provided evidence and relationships, so Narrative Graph can be an optional producer and its extraction quality can be measured independently. The latest public QA run uses title edges without any proposition producer. The 512-source archive probe took 30 ms to ingest and occupied 339,968 bytes after 32 corrections and 32 deletions. Update and delete p95 were 18 and 16 ms. Reopen plus index rebuild took 121 ms median. Nine tests cover exact Unicode byte provenance, duplicate titles, direction, interval boundaries, same-revision concurrent writers, cancellation after staging, stale links and exact token ceilings. The prototype lives under `benchmarks/public`.

See [reproduction and artifacts](REPRODUCE.md) and the [fixed protocol](PROTOCOL.md).
