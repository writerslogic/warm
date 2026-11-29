<!-- BENCH:START -->

_Generated from `benchmarks/results/competitive/` by `warm-bench table`; method and caveats in [docs/benchmarks/COMPARISON.md](docs/benchmarks/COMPARISON.md). W = WARM ahead (95% bootstrap interval of the factor excludes parity, at least 8 rounds a side), T = tie, L = a comparator is ahead, - = no verdict (fewer rounds than the rule needs, unverified measurement or source revision, no interval, or not comparable): the factor is as measured. Rows are compared only within one machine._

| Dataset | Machine | Metric | WARM | Best other | Advantage | |
|---|---|---|---|---|---|---|
| glove-100-angular | `linux-x86_64-gcp-n2-icelake-8c-16g` | QPS @ recall@10 >= 0.95 (QPS) | 2,108 | ScaNN 1,970 | 1.07x | - |
| glove-100-angular | `linux-x86_64-gcp-n2-icelake-8c-16g` | p99 latency @ 0.95 (us) | 635 | ScaNN 607 | 0.96x | - |
| glove-100-angular | `linux-x86_64-gcp-n2-icelake-8c-16g` | Index size (MiB) | 912.8 | FAISS IVF-PQ fast-scan (+refine) 490.3 | 0.54x | - |
| glove-100-angular | `linux-x86_64-gcp-n2-icelake-8c-16g` | Build time and serving RSS, per comparator build | - | see COMPARISON.md | W 0 / T 0 / L 0 | |
| sift-128-euclidean | `linux-x86_64-gcp-n2-icelake-8c-16g` | QPS @ recall@10 >= 0.95 (QPS) | 17,431 | hnswlib (native C++) 8,072 | 2.16x | W |
| sift-128-euclidean | `linux-x86_64-gcp-n2-icelake-8c-16g` | p99 latency @ 0.95 (us) | 78 | hnswlib (native C++) 177 | 2.27x | W |
| sift-128-euclidean | `linux-x86_64-gcp-n2-icelake-8c-16g` | Index size (MiB) | 576.3 | FAISS IVF-PQ fast-scan (+refine) 528.4 | 0.92x | - |
| sift-128-euclidean | `linux-x86_64-gcp-n2-icelake-8c-16g` | Build time and serving RSS, per comparator build | - | see COMPARISON.md | W 29 / T 0 / L 1 | |
| sift-128-euclidean | `linux-x86_64-intel-ultra-9-185h-22c-27g` | QPS @ recall@10 >= 0.95 (QPS) | 26,688 | hnswlib (native C++) 9,266 | 2.88x | - |
| sift-128-euclidean | `linux-x86_64-intel-ultra-9-185h-22c-27g` | p99 latency @ 0.95 (us) | 67 | hnswlib 178 | 2.66x | - |
| sift-128-euclidean | `linux-x86_64-intel-ultra-9-185h-22c-27g` | Index size (MiB) | 576.3 | hnswlib 751.8 | 1.30x | - |
| sift-128-euclidean | `linux-x86_64-intel-ultra-9-185h-22c-27g` | Build time and serving RSS, per comparator build | - | see COMPARISON.md | W 0 / T 0 / L 0 | |
| sift-128-euclidean | `linux-x86_64-gcp-n2-icelake-8c-16g` | QPS @ recall@10 >= 0.95 (QPS) | 26,552 | USearch 5,765 | 4.61x | - |
| sift-128-euclidean | `linux-x86_64-gcp-n2-icelake-8c-16g` | p99 latency @ 0.95 (us) | 51 | USearch 239 | 4.72x | - |
| sift-128-euclidean | `linux-x86_64-gcp-n2-icelake-8c-16g` | Index size (MiB) | 144.0 | sqlite-vec (exact) 128.1 | 0.89x | - |
| sift-128-euclidean | `linux-x86_64-gcp-n2-icelake-8c-16g` | Build time and serving RSS, per comparator build | - | see COMPARISON.md | W 0 / T 0 / L 0 | |
| beir:fiqa (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | nDCG@10 | 0.2654 | n/m | n/m | - |
| beir:fiqa (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | QPS (single thread) (QPS) | 1,808 | n/m | n/m | - |
| beir:fiqa (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | p99 latency (us) | 1,223 | n/m | n/m | - |
| beir:fiqa (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | Ingest/build time (s) | 3.14 | n/m | n/m | - |
| beir:fiqa (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | Peak RSS, serving (MiB) | 90 | n/m | n/m | - |
| beir:fiqa (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | On-disk size (MiB) | 82.7 | n/m | n/m | - |
| beir:fiqa (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | nDCG@10 | 0.2654 | Apache Lucene 10.6.0 (JVM) 0.2657 | 1.00x | T |
| beir:fiqa (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | QPS (single thread) (QPS) | 2,137 | Apache Lucene 10.6.0 (JVM) 1,822 | 1.17x | W |
| beir:fiqa (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | p99 latency (us) | 1,137 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 1,402 | 1.23x | W |
| beir:fiqa (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | Ingest/build time (s) | 2.44 | tantivy 0.27.0 (native Rust, pruning collector) 2.81 | 1.15x | - |
| beir:fiqa (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | Peak RSS, serving (MiB) | 39 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 92 | 2.34x | W |
| beir:fiqa (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | On-disk size (MiB) | 25.3 | Apache Lucene 10.6.0 (JVM) 12.1 | 0.48x | L |
| beir:fiqa (documents) | `linux-aarch64-neoverse-n1-8c-31g` | nDCG@10 | 0.2654 | SQLite FTS5 (documents contract: docstore table read per hit) 0.2678 | 0.99x | T |
| beir:fiqa (documents) | `linux-aarch64-neoverse-n1-8c-31g` | QPS (single thread) (QPS) | 1,334 | Apache Lucene 10.6.0 (JVM, documents contract: payload in doc values instead of stored fields) 1,398 | 0.95x | L |
| beir:fiqa (documents) | `linux-aarch64-neoverse-n1-8c-31g` | QPS (single thread) (QPS), WARM with eager ingest (reference, feeds no verdict) | 593 | - | - | - |
| beir:fiqa (documents) | `linux-aarch64-neoverse-n1-8c-31g` | p99 latency (us) | 1,621 | Apache Lucene 10.6.0 (JVM, documents contract: payload in doc values instead of stored fields) 1,809 | 1.12x | W |
| beir:fiqa (documents) | `linux-aarch64-neoverse-n1-8c-31g` | Ingest/build time (s) | 4.13 | SQLite FTS5 (documents contract: docstore table read per hit) 3.01 | 0.73x | - |
| beir:fiqa (documents) | `linux-aarch64-neoverse-n1-8c-31g` | Peak RSS, serving (MiB) | 88 | tantivy-py 0.27.0 (CPython binding, documents contract: stored document read per hit) 106 | 1.21x | W |
| beir:fiqa (documents) | `linux-aarch64-neoverse-n1-8c-31g` | On-disk size (MiB) | 82.8 | Apache Lucene 10.6.0 (JVM, documents contract: stored fields read per hit) 41.2 | 0.50x | L |
| beir:fiqa (ids) | `linux-aarch64-neoverse-n1-8c-31g` | nDCG@10 | 0.2654 | SQLite FTS5 0.2678 | 0.99x | T |
| beir:fiqa (ids) | `linux-aarch64-neoverse-n1-8c-31g` | QPS (single thread) (QPS) | 1,580 | Apache Lucene 10.6.0 (JVM) 1,702 | 0.93x | L |
| beir:fiqa (ids) | `linux-aarch64-neoverse-n1-8c-31g` | p99 latency (us) | 1,491 | Apache Lucene 10.6.0 (JVM) 1,604 | 1.08x | W |
| beir:fiqa (ids) | `linux-aarch64-neoverse-n1-8c-31g` | Ingest/build time (s) | 3.36 | SQLite FTS5 2.51 | 0.75x | - |
| beir:fiqa (ids) | `linux-aarch64-neoverse-n1-8c-31g` | Peak RSS, serving (MiB) | 38 | tantivy-py 0.27.0 (CPython binding) 54 | 1.43x | W |
| beir:fiqa (ids) | `linux-aarch64-neoverse-n1-8c-31g` | On-disk size (MiB) | 25.4 | Apache Lucene 10.6.0 (JVM) 12.1 | 0.48x | L |
| beir:fiqa (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | nDCG@10 | 0.2654 | SQLite FTS5 (documents contract: docstore table read per hit) 0.2678 | 0.99x | T |
| beir:fiqa (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | QPS (single thread) (QPS) | 1,878 | Apache Lucene 10.6.0 (JVM, documents contract: payload in doc values instead of stored fields) 1,647 | 1.14x | W |
| beir:fiqa (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | QPS (single thread) (QPS), WARM with eager ingest (reference, feeds no verdict) | 658 | - | - | - |
| beir:fiqa (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | p99 latency (us) | 1,187 | Apache Lucene 10.6.0 (JVM, documents contract: payload in doc values instead of stored fields) 1,436 | 1.21x | W |
| beir:fiqa (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Ingest/build time (s) | 2.82 | SQLite FTS5 (documents contract: docstore table read per hit) 2.13 | 0.76x | - |
| beir:fiqa (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Peak RSS, serving (MiB) | 89 | tantivy-py 0.27.0 (CPython binding, documents contract: stored document read per hit) 105 | 1.18x | W |
| beir:fiqa (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | On-disk size (MiB) | 82.8 | Apache Lucene 10.6.0 (JVM, documents contract: stored fields read per hit) 41.2 | 0.50x | L |
| beir:fiqa (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | nDCG@10 | 0.2654 | SQLite FTS5 0.2678 | 0.99x | T |
| beir:fiqa (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | QPS (single thread) (QPS) | 2,203 | Apache Lucene 10.6.0 (JVM) 1,838 | 1.20x | W |
| beir:fiqa (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | p99 latency (us) | 1,099 | Apache Lucene 10.6.0 (JVM) 1,318 | 1.20x | W |
| beir:fiqa (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Ingest/build time (s) | 2.42 | SQLite FTS5 1.90 | 0.78x | - |
| beir:fiqa (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Peak RSS, serving (MiB) | 39 | tantivy-py 0.27.0 (CPython binding) 52 | 1.36x | W |
| beir:fiqa (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | On-disk size (MiB) | 25.4 | Apache Lucene 10.6.0 (JVM) 12.1 | 0.48x | L |
| LongMemEval-dev session corpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | nDCG@10 | 0.4561 | Apache Lucene 10.6.0 (JVM, documents contract: stored fields read per hit) 0.4627 | 0.99x | T |
| LongMemEval-dev session corpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | QPS (single thread) (QPS) | 2,271 | tantivy 0.27.0 (native Rust, exhaustive collector with Count, documents contract) 1,025 | 2.22x | W |
| LongMemEval-dev session corpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | QPS (single thread) (QPS), WARM with eager ingest (reference, feeds no verdict) | 936 | - | - | - |
| LongMemEval-dev session corpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | p99 latency (us) | 655 | tantivy 0.27.0 (native Rust, exhaustive collector with Count, documents contract) 1,384 | 2.11x | W |
| LongMemEval-dev session corpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | Ingest/build time (s) | 3.11 | SQLite FTS5 (documents contract: docstore table read per hit) 2.00 | 0.64x | - |
| LongMemEval-dev session corpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | Peak RSS, serving (MiB) | 81 | tantivy-py 0.27.0 (CPython binding, documents contract: stored document read per hit) 68 | 0.84x | L |
| LongMemEval-dev session corpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | On-disk size (MiB) | 110.9 | Apache Lucene 10.6.0 (JVM, documents contract: stored fields read per hit) 35.6 | 0.32x | L |
| LongMemEval-dev session corpus (ids) | `linux-aarch64-neoverse-n1-8c-31g` | nDCG@10 | 0.4561 | Apache Lucene 10.6.0 (JVM) 0.4627 | 0.99x | T |
| LongMemEval-dev session corpus (ids) | `linux-aarch64-neoverse-n1-8c-31g` | QPS (single thread) (QPS) | 8,782 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 3,930 | 2.23x | W |
| LongMemEval-dev session corpus (ids) | `linux-aarch64-neoverse-n1-8c-31g` | p99 latency (us) | 227 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 555 | 2.44x | W |
| LongMemEval-dev session corpus (ids) | `linux-aarch64-neoverse-n1-8c-31g` | Ingest/build time (s) | 1.92 | SQLite FTS5 1.66 | 0.86x | - |
| LongMemEval-dev session corpus (ids) | `linux-aarch64-neoverse-n1-8c-31g` | Peak RSS, serving (MiB) | 32 | tantivy 0.27.0 (native Rust, pruning collector) 25 | 0.76x | L |
| LongMemEval-dev session corpus (ids) | `linux-aarch64-neoverse-n1-8c-31g` | On-disk size (MiB) | 24.0 | Apache Lucene 10.6.0 (JVM) 10.3 | 0.43x | L |
| LongMemEval-dev session corpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | nDCG@10 | 0.4561 | Apache Lucene 10.6.0 (JVM, documents contract: stored fields read per hit) 0.4627 | 0.99x | T |
| LongMemEval-dev session corpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | QPS (single thread) (QPS) | 3,006 | tantivy 0.27.0 (native Rust, exhaustive collector with Count, documents contract) 1,506 | 2.00x | W |
| LongMemEval-dev session corpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | QPS (single thread) (QPS), WARM with eager ingest (reference, feeds no verdict) | 1,302 | - | - | - |
| LongMemEval-dev session corpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | p99 latency (us) | 497 | tantivy 0.27.0 (native Rust, exhaustive collector with Count, documents contract) 942 | 1.90x | W |
| LongMemEval-dev session corpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Ingest/build time (s) | 2.15 | SQLite FTS5 (documents contract: docstore table read per hit) 1.39 | 0.64x | - |
| LongMemEval-dev session corpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Peak RSS, serving (MiB) | 81 | tantivy-py 0.27.0 (CPython binding, documents contract: stored document read per hit) 66 | 0.81x | L |
| LongMemEval-dev session corpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | On-disk size (MiB) | 110.9 | Apache Lucene 10.6.0 (JVM, documents contract: stored fields read per hit) 35.6 | 0.32x | L |
| LongMemEval-dev session corpus (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | nDCG@10 | 0.4561 | Apache Lucene 10.6.0 (JVM) 0.4627 | 0.99x | T |
| LongMemEval-dev session corpus (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | QPS (single thread) (QPS) | 12,243 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 5,439 | 2.25x | W |
| LongMemEval-dev session corpus (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | p99 latency (us) | 161 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 388 | 2.41x | W |
| LongMemEval-dev session corpus (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Ingest/build time (s) | 1.44 | SQLite FTS5 1.25 | 0.87x | - |
| LongMemEval-dev session corpus (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Peak RSS, serving (MiB) | 33 | tantivy 0.27.0 (native Rust, pruning collector) 25 | 0.77x | L |
| LongMemEval-dev session corpus (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | On-disk size (MiB) | 24.0 | Apache Lucene 10.6.0 (JVM) 10.3 | 0.43x | L |
| msmarco:100k (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | nDCG@10 | 0.7283 | n/m | n/m | - |
| msmarco:100k (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | QPS (single thread) (QPS) | 3,332 | n/m | n/m | - |
| msmarco:100k (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | p99 latency (us) | 756 | n/m | n/m | - |
| msmarco:100k (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | Ingest/build time (s) | 3.53 | n/m | n/m | - |
| msmarco:100k (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | Peak RSS, serving (MiB) | 88 | n/m | n/m | - |
| msmarco:100k (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | On-disk size (MiB) | 64.4 | n/m | n/m | - |
| msmarco:100k (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | nDCG@10 | 0.7283 | tantivy 0.27.0 (native Rust, pruning collector) 0.7279 | 1.00x | T |
| msmarco:100k (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | QPS (single thread) (QPS) | 4,115 | Apache Lucene 10.6.0 (JVM) 4,042 | 1.02x | W |
| msmarco:100k (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | p99 latency (us) | 695 | Apache Lucene 10.6.0 (JVM) 907 | 1.31x | W |
| msmarco:100k (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | Ingest/build time (s) | 2.92 | tantivy 0.27.0 (native Rust, pruning collector) 2.53 | 0.86x | - |
| msmarco:100k (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | Peak RSS, serving (MiB) | 40 | Apache Lucene 10.6.0 (JVM) 151 | 3.79x | W |
| msmarco:100k (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | On-disk size (MiB) | 21.4 | Apache Lucene 10.6.0 (JVM) 10.8 | 0.51x | L |
| msmarco:1m (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | nDCG@10 | 0.4746 | n/m | n/m | - |
| msmarco:1m (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | QPS (single thread) (QPS) | 818 | n/m | n/m | - |
| msmarco:1m (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | p99 latency (us) | 4,080 | n/m | n/m | - |
| msmarco:1m (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | Ingest/build time (s) | 43.24 | n/m | n/m | - |
| msmarco:1m (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | Peak RSS, serving (MiB) | 546 | n/m | n/m | - |
| msmarco:1m (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | On-disk size (MiB) | 518.3 | n/m | n/m | - |
| msmarco:1m (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | nDCG@10 | 0.4746 | tantivy 0.27.0 (native Rust, pruning collector) 0.4779 | 0.99x | T |
| msmarco:1m (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | QPS (single thread) (QPS) | 836 | Apache Lucene 10.6.0 (JVM) 807 | 1.04x | W |
| msmarco:1m (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | p99 latency (us) | 4,150 | Apache Lucene 10.6.0 (JVM) 4,476 | 1.08x | W |
| msmarco:1m (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | Ingest/build time (s) | 32.40 | Apache Lucene 10.6.0 (JVM) 27.47 | 0.85x | - |
| msmarco:1m (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | Peak RSS, serving (MiB) | 182 | Apache Lucene 10.6.0 (JVM) 257 | 1.41x | W |
| msmarco:1m (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-47g` | On-disk size (MiB) | 160.6 | Apache Lucene 10.6.0 (JVM) 98.5 | 0.61x | L |
| beir:nfcorpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | nDCG@10 | 0.2916 | SQLite FTS5 (documents contract: docstore table read per hit) 0.2914 | 1.00x | T |
| beir:nfcorpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | QPS (single thread) (QPS) | 11,141 | Apache Lucene 10.6.0 (JVM, documents contract: payload in doc values instead of stored fields) 7,417 | 1.50x | W |
| beir:nfcorpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | QPS (single thread) (QPS), WARM with eager ingest (reference, feeds no verdict) | 5,129 | - | - | - |
| beir:nfcorpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | p99 latency (us) | 174 | tantivy 0.27.0 (native Rust, exhaustive collector with Count, documents contract) 312 | 1.80x | W |
| beir:nfcorpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | Ingest/build time (s) | 0.41 | SQLite FTS5 (documents contract: docstore table read per hit) 0.28 | 0.69x | - |
| beir:nfcorpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | Peak RSS, serving (MiB) | 23 | SQLite FTS5 (documents contract: docstore table read per hit) 49 | 2.13x | W |
| beir:nfcorpus (documents) | `linux-aarch64-neoverse-n1-8c-31g` | On-disk size (MiB) | 16.3 | Apache Lucene 10.6.0 (JVM, documents contract: stored fields read per hit) 4.8 | 0.30x | L |
| beir:nfcorpus (ids) | `linux-aarch64-neoverse-n1-8c-31g` | nDCG@10 | 0.2916 | LanceDB FTS 0.2956 | 0.99x | T |
| beir:nfcorpus (ids) | `linux-aarch64-neoverse-n1-8c-31g` | QPS (single thread) (QPS) | 31,086 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 22,519 | 1.38x | W |
| beir:nfcorpus (ids) | `linux-aarch64-neoverse-n1-8c-31g` | p99 latency (us) | 92 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 141 | 1.53x | W |
| beir:nfcorpus (ids) | `linux-aarch64-neoverse-n1-8c-31g` | Ingest/build time (s) | 0.34 | SQLite FTS5 0.23 | 0.68x | - |
| beir:nfcorpus (ids) | `linux-aarch64-neoverse-n1-8c-31g` | Peak RSS, serving (MiB) | 14 | SQLite FTS5 31 | 2.22x | W |
| beir:nfcorpus (ids) | `linux-aarch64-neoverse-n1-8c-31g` | On-disk size (MiB) | 5.3 | Apache Lucene 10.6.0 (JVM) 1.5 | 0.28x | L |
| beir:nfcorpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | nDCG@10 | 0.2916 | SQLite FTS5 (documents contract: docstore table read per hit) 0.2914 | 1.00x | T |
| beir:nfcorpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | QPS (single thread) (QPS) | 16,744 | Apache Lucene 10.6.0 (JVM, documents contract: payload in doc values instead of stored fields) 10,557 | 1.59x | W |
| beir:nfcorpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | QPS (single thread) (QPS), WARM with eager ingest (reference, feeds no verdict) | 8,357 | - | - | - |
| beir:nfcorpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | p99 latency (us) | 116 | tantivy 0.27.0 (native Rust, exhaustive collector with Count, documents contract) 213 | 1.84x | W |
| beir:nfcorpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Ingest/build time (s) | 0.30 | SQLite FTS5 (documents contract: docstore table read per hit) 0.20 | 0.66x | - |
| beir:nfcorpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Peak RSS, serving (MiB) | 24 | SQLite FTS5 (documents contract: docstore table read per hit) 47 | 1.98x | W |
| beir:nfcorpus (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | On-disk size (MiB) | 16.3 | Apache Lucene 10.6.0 (JVM, documents contract: stored fields read per hit) 4.8 | 0.30x | L |
| beir:nfcorpus (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | nDCG@10 | 0.2916 | LanceDB FTS 0.2956 | 0.99x | T |
| beir:nfcorpus (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | QPS (single thread) (QPS) | 41,844 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 27,458 | 1.52x | W |
| beir:nfcorpus (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | p99 latency (us) | 69 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 108 | 1.57x | W |
| beir:nfcorpus (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Ingest/build time (s) | 0.24 | SQLite FTS5 0.17 | 0.70x | - |
| beir:nfcorpus (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Peak RSS, serving (MiB) | 15 | SQLite FTS5 29 | 1.96x | W |
| beir:nfcorpus (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | On-disk size (MiB) | 5.3 | Apache Lucene 10.6.0 (JVM) 1.5 | 0.28x | L |
| beir:scifact (documents) | `linux-aarch64-neoverse-n1-8c-31g` | nDCG@10 | 0.7027 | Apache Lucene 10.6.0 (JVM, documents contract: stored fields read per hit) 0.7022 | 1.00x | T |
| beir:scifact (documents) | `linux-aarch64-neoverse-n1-8c-31g` | QPS (single thread) (QPS) | 5,660 | Apache Lucene 10.6.0 (JVM, documents contract: payload in doc values instead of stored fields) 3,246 | 1.74x | W |
| beir:scifact (documents) | `linux-aarch64-neoverse-n1-8c-31g` | QPS (single thread) (QPS), WARM with eager ingest (reference, feeds no verdict) | 2,275 | - | - | - |
| beir:scifact (documents) | `linux-aarch64-neoverse-n1-8c-31g` | p99 latency (us) | 240 | tantivy 0.27.0 (native Rust, exhaustive collector with Count, documents contract) 502 | 2.09x | W |
| beir:scifact (documents) | `linux-aarch64-neoverse-n1-8c-31g` | Ingest/build time (s) | 0.58 | SQLite FTS5 (documents contract: docstore table read per hit) 0.40 | 0.68x | - |
| beir:scifact (documents) | `linux-aarch64-neoverse-n1-8c-31g` | Peak RSS, serving (MiB) | 42 | SQLite FTS5 (documents contract: docstore table read per hit) 102 | 2.44x | W |
| beir:scifact (documents) | `linux-aarch64-neoverse-n1-8c-31g` | On-disk size (MiB) | 22.1 | Apache Lucene 10.6.0 (JVM, documents contract: stored fields read per hit) 6.6 | 0.30x | L |
| beir:scifact (ids) | `linux-aarch64-neoverse-n1-8c-31g` | nDCG@10 | 0.7027 | Apache Lucene 10.6.0 (JVM) 0.7022 | 1.00x | T |
| beir:scifact (ids) | `linux-aarch64-neoverse-n1-8c-31g` | QPS (single thread) (QPS) | 10,854 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 5,542 | 1.96x | W |
| beir:scifact (ids) | `linux-aarch64-neoverse-n1-8c-31g` | p99 latency (us) | 148 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 317 | 2.13x | W |
| beir:scifact (ids) | `linux-aarch64-neoverse-n1-8c-31g` | Ingest/build time (s) | 0.49 | SQLite FTS5 0.34 | 0.69x | - |
| beir:scifact (ids) | `linux-aarch64-neoverse-n1-8c-31g` | Peak RSS, serving (MiB) | 21 | SQLite FTS5 53 | 2.48x | W |
| beir:scifact (ids) | `linux-aarch64-neoverse-n1-8c-31g` | On-disk size (MiB) | 7.2 | Apache Lucene 10.6.0 (JVM) 2.0 | 0.28x | L |
| beir:scifact (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | nDCG@10 | 0.7027 | Apache Lucene 10.6.0 (JVM, documents contract: stored fields read per hit) 0.7022 | 1.00x | T |
| beir:scifact (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | QPS (single thread) (QPS) | 7,933 | Apache Lucene 10.6.0 (JVM, documents contract: payload in doc values instead of stored fields) 4,303 | 1.84x | W |
| beir:scifact (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | QPS (single thread) (QPS), WARM with eager ingest (reference, feeds no verdict) | 3,214 | - | - | - |
| beir:scifact (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | p99 latency (us) | 173 | tantivy 0.27.0 (native Rust, exhaustive collector with Count, documents contract) 347 | 2.01x | W |
| beir:scifact (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Ingest/build time (s) | 0.43 | SQLite FTS5 (documents contract: docstore table read per hit) 0.29 | 0.68x | - |
| beir:scifact (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Peak RSS, serving (MiB) | 42 | SQLite FTS5 (documents contract: docstore table read per hit) 100 | 2.35x | W |
| beir:scifact (documents) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | On-disk size (MiB) | 22.1 | Apache Lucene 10.6.0 (JVM, documents contract: stored fields read per hit) 6.6 | 0.30x | L |
| beir:scifact (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | nDCG@10 | 0.7027 | Apache Lucene 10.6.0 (JVM) 0.7022 | 1.00x | T |
| beir:scifact (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | QPS (single thread) (QPS) | 14,848 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 7,426 | 2.00x | W |
| beir:scifact (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | p99 latency (us) | 103 | tantivy 0.27.0 (native Rust, exhaustive collector with Count) 227 | 2.20x | W |
| beir:scifact (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Ingest/build time (s) | 0.34 | SQLite FTS5 0.25 | 0.74x | - |
| beir:scifact (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | Peak RSS, serving (MiB) | 22 | SQLite FTS5 51 | 2.32x | W |
| beir:scifact (ids) | `linux-x86_64-intel-xeon-2-60ghz-8c-16g` | On-disk size (MiB) | 7.2 | Apache Lucene 10.6.0 (JVM) 2.0 | 0.28x | L |
| fiqa (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | nDCG@10 | 0.3919 | Vectra 0.3919 | +0.0000 nDCG | T |
| fiqa (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | QPS | 69 | Vectra 31 | 2.25x | W |
| fiqa (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | p50 (us) | 14,582 | Vectra 32,727 | 2.24x | W |
| fiqa (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | Build (s) | 5.62 | Vectra 14.34 | 2.55x | W |
| fiqa (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | Index (MiB) | 318.3 | Vectra 447.6 | 1.41x | W |
| memory (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | nDCG@10 | 0.2848 | Vectra 0.2847 | +0.0001 nDCG | T |
| memory (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | QPS | 1,057 | Vectra 409 | 2.59x | W |
| memory (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | p50 (us) | 874 | Vectra 2,360 | 2.70x | W |
| memory (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | Build (s) | 0.57 | Vectra 1.01 | 1.78x | W |
| memory (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | Index (MiB) | 25.3 | Vectra 35.5 | 1.40x | W |
| nfcorpus (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | nDCG@10 | 0.3109 | Vectra 0.3106 | +0.0003 nDCG | T |
| nfcorpus (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | QPS | 1,396 | Vectra 535 | 2.61x | W |
| nfcorpus (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | p50 (us) | 675 | Vectra 1,846 | 2.74x | W |
| nfcorpus (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | Build (s) | 0.43 | Vectra 0.80 | 1.88x | W |
| nfcorpus (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | Index (MiB) | 20.1 | Vectra 28.2 | 1.40x | W |
| scifact (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | nDCG@10 | 0.7461 | Vectra 0.7461 | +0.0000 nDCG | T |
| scifact (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | QPS | 1,131 | Vectra 381 | 2.97x | W |
| scifact (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | p50 (us) | 838 | Vectra 2,583 | 3.08x | W |
| scifact (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | Build (s) | 0.59 | Vectra 1.02 | 1.72x | W |
| scifact (JS, vs Vectra 0.15.0) | `gcp-n2-icelake-8c-16g` | Index (MiB) | 28.7 | Vectra 40.3 | 1.40x | W |

<!-- BENCH:END -->
