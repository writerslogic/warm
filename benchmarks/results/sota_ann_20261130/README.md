# WARM against the strongest current ANN methods, SIFT-1M and GloVe-100, 2026-11-30

Question: where does WARM's vector search stand against Glass, SymphonyQG (RaBitQ-Library), NGT-QG, ScaNN (with SOAR) and the earlier hnswlib/FAISS/usearch comparators, under the paired protocol of `ann_mechanism_20261127` and `quantised_comparators_20261128`.

## Result

WARM is not first. On SIFT-1M it is behind SymphonyQG at every recall target on both hosts (WARM / SymphonyQG QPS 0.52 to 0.85) and behind or level with Glass and NGT-QG. On GloVe-100 it is behind NGT-QG at 0.90 and 0.95, behind ScaNN at 0.95 and 0.99, and behind ScaNN with SOAR at 0.99 (WARM / best 0.41 to 0.73). WARM is faster than the earlier float and quantised HNSW comparators (FAISS HNSW, HNSW-SQ, IVF-PQ fast-scan, usearch, NGT ONNG) in the cells where they reach the recall, as in #548 and #559, but those are no longer the strongest methods.

Table: WARM QPS / best-competitor QPS (grid), best competitor = smallest paired factor; below 1 means WARM is slower. Brackets are the min-max over 8 paired rounds (below the 10 a published interval needs, so ranges). "WARM QPS" is the median across the VMs of that host and dataset with their min-max: it is the cross-VM noise floor, and a factor inside that spread would not be a result.

| host | dataset | recall | WARM QPS (median over VMs, min-max) | best competitor | WARM / best (grid) | WARM / best (interpolated) |
|---|---|---|---|---|---|---|
| c3d Genoa | glove-100-angular | 0.9 | 4,263 (4,185-4,299, 7 VMs) | ngt-qg (s20000_e01) | 0.55 [0.54, 0.55] | 0.70 [0.69, 0.70] |
| c3d Genoa | glove-100-angular | 0.95 | 2,302 (2,273-2,316, 7 VMs) | scann (ab_scann1) | 0.58 [0.57, 0.59] | 0.59 [0.59, 0.60] |
| c3d Genoa | glove-100-angular | 0.99 | 604 (596-607, 7 VMs) | scann-soar (soar_scann1) | 0.41 [0.41, 0.41] | 0.39 [0.38, 0.39] |
| n2 Ice Lake | glove-100-angular | 0.9 | 3,817 (3,748-3,971, 7 VMs) | ngt-qg (s20000_e01) | 0.55 [0.55, 0.56] | 0.71 [0.70, 0.72] |
| n2 Ice Lake | glove-100-angular | 0.95 | 2,058 (2,001-2,140, 7 VMs) | ngt-qg (s20000_e01) | 0.69 [0.68, 0.69] | 0.53 [0.53, 0.54] |
| n2 Ice Lake | glove-100-angular | 0.99 | 546 (538-568, 7 VMs) | scann-soar (soar_scann1) | 0.73 [0.72, 0.76] | 0.69 [0.68, 0.72] |
| c3d Genoa | sift-128-euclidean | 0.9 | 24,778 (23,241-26,544, 7 VMs) | rabitq-symqg (d32_e400_b32) | 0.74 [0.72, 0.75] | 0.66 [0.66, 0.68] |
| c3d Genoa | sift-128-euclidean | 0.95 | 15,574 (14,590-16,407, 7 VMs) | rabitq-symqg (d32_e400_b32) | 0.54 [0.54, 0.56] | 0.60 [0.59, 0.61] |
| c3d Genoa | sift-128-euclidean | 0.99 | 7,184 (6,765-7,583, 7 VMs) | rabitq-symqg (d64_e400_b32) | 0.52 [0.51, 0.53] | 0.57 [0.56, 0.57] |
| n2 Ice Lake | sift-128-euclidean | 0.9 | 25,818 (24,452-29,523, 7 VMs) | rabitq-symqg (d32_e400_b32) | 0.85 [0.83, 0.86] | 0.76 [0.75, 0.77] |
| n2 Ice Lake | sift-128-euclidean | 0.95 | 15,753 (14,946-17,972, 7 VMs) | rabitq-symqg (d32_e400_b32) | 0.63 [0.61, 0.64] | 0.70 [0.69, 0.70] |
| n2 Ice Lake | sift-128-euclidean | 0.99 | 7,007 (6,712-7,770, 7 VMs) | rabitq-symqg (d64_e400_b32) | 0.57 [0.57, 0.58] | 0.62 [0.60, 0.62] |

Per comparator (grid factor WARM / comparator, `not reached` when the comparator's best sweep point stays under the target):

| host | dataset | recall | faiss-hnsw | faiss-hnswsq | faiss-ivfpqfs | glass | ngt | ngt-qg | rabitq-symqg | scann | scann-soar | usearch |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| c3d Genoa | glove-100-angular | 0.9 | 2.41 [2.36, 2.47] | n/a | 1.49 [1.48, 1.51] | 1.31 [1.29, 1.33] | n/a | 0.55 [0.54, 0.55] | 0.98 [0.98, 1.00] | 0.63 [0.62, 0.64] | 0.71 [0.70, 0.71] | 9.53 [9.17, 10.72] |
| c3d Genoa | glove-100-angular | 0.95 | 3.55 [3.45, 3.64] | n/a | 1.33 [1.32, 1.33] | 2.13 [2.12, 2.13] | n/a | 0.69 [0.68, 0.69] | 1.14 [1.13, 1.17] | 0.58 [0.57, 0.59] | 0.70 [0.70, 0.71] | 9.39 [9.20, 10.90] |
| c3d Genoa | glove-100-angular | 0.99 | not reached | n/a | not reached | not reached | n/a | not reached | not reached | 0.43 [0.43, 0.44] | 0.41 [0.41, 0.41] | not reached |
| n2 Ice Lake | glove-100-angular | 0.9 | 2.29 [2.27, 2.35] | n/a | 1.63 [1.62, 1.65] | 1.27 [1.26, 1.29] | n/a | 0.55 [0.55, 0.56] | 0.98 [0.98, 0.99] | 1.16 [1.12, 1.20] | 1.18 [1.17, 1.21] | 8.56 [8.08, 8.89] |
| n2 Ice Lake | glove-100-angular | 0.95 | 3.32 [3.26, 3.43] | n/a | 1.42 [1.40, 1.42] | 2.08 [2.06, 2.09] | n/a | 0.69 [0.68, 0.69] | 1.17 [1.16, 1.18] | 1.12 [1.10, 1.14] | 1.24 [1.22, 1.29] | 8.69 [8.35, 9.03] |
| n2 Ice Lake | glove-100-angular | 0.99 | not reached | n/a | not reached | not reached | n/a | not reached | not reached | 0.93 [0.91, 0.95] | 0.73 [0.72, 0.76] | not reached |
| c3d Genoa | sift-128-euclidean | 0.9 | 2.74 [2.70, 2.76] | 2.02 [2.00, 2.07] | 2.53 [2.37, 2.56] | 0.85 [0.84, 0.86] | 7.33 [7.27, 7.46] | 1.01 [1.01, 1.06] | 0.74 [0.72, 0.75] | 2.54 [2.53, 2.58] | n/a | 5.86 [5.77, 5.92] |
| c3d Genoa | sift-128-euclidean | 0.95 | 2.08 [2.05, 2.11] | 2.13 [2.04, 2.17] | 2.45 [2.23, 2.52] | 0.82 [0.82, 0.84] | 8.05 [7.80, 8.17] | 1.06 [1.06, 1.11] | 0.54 [0.54, 0.56] | 1.82 [1.80, 1.86] | n/a | 4.40 [4.36, 4.49] |
| c3d Genoa | sift-128-euclidean | 0.99 | 2.37 [2.32, 2.39] | 1.77 [1.72, 1.81] | 3.16 [2.99, 3.27] | 0.77 [0.76, 0.78] | 5.65 [5.57, 5.72] | 0.75 [0.75, 0.76] | 0.52 [0.51, 0.53] | 2.43 [2.42, 2.47] | n/a | 4.59 [4.49, 4.65] |
| n2 Ice Lake | sift-128-euclidean | 0.9 | 3.28 [3.24, 3.36] | 2.53 [2.49, 2.56] | 3.44 [3.29, 3.51] | 1.06 [1.04, 1.09] | 10.05 [9.54, 10.24] | 1.32 [1.29, 1.33] | 0.85 [0.83, 0.86] | 4.71 [4.60, 4.82] | n/a | 7.01 [6.92, 7.10] |
| n2 Ice Lake | sift-128-euclidean | 0.95 | 2.50 [2.46, 2.54] | 2.60 [2.54, 2.62] | 3.33 [3.26, 3.41] | 0.98 [0.97, 1.01] | 12.99 [12.38, 13.29] | 1.30 [1.27, 1.31] | 0.63 [0.61, 0.64] | 3.21 [3.12, 3.26] | n/a | 5.26 [5.20, 5.29] |
| n2 Ice Lake | sift-128-euclidean | 0.99 | 2.71 [2.66, 2.77] | 2.03 [2.00, 2.08] | 3.87 [3.79, 3.95] | 0.86 [0.85, 0.88] | 8.41 [8.00, 8.61] | 0.85 [0.84, 0.86] | 0.57 [0.57, 0.58] | 4.88 [4.82, 4.96] | n/a | 5.39 [5.33, 5.42] |

`not reached`: the comparator's best sweep point stayed below the recall target at the ef cap used (768 on GloVe, 512 on SIFT). On GloVe-100 at 0.99 this covers FAISS HNSW, IVF-PQ fast-scan, Glass, NGT-QG, SymphonyQG and usearch, so those cells say only that they did not reach 0.99 within the cap, not that they cannot. ScaNN and ScaNN+SOAR reach it and WARM trails them.

## Protocol

As #548/#559: `warm-bench run --suite heavy`, single thread pinned (`taskset -c 2`), fresh process per observation, 8 rounds with rotated system order, operating point chosen on even queries and reported on odd queries, paired-by-round bootstrap (`ann_mechanism.py headline`, generalised to every comparator in the file). Hosts: GCP n2 Ice Lake 8c 16G and c3d Genoa 8c 16G. WARM source: origin/main `3e21242d`, `public-bench` built on the VMs. Harness: branch `bench/sota-ann` commit `7206d3fb`, exported with `git archive` (no dirty tree); each result file records `commit` (WARM) and `harness_commit` (harness), `draft: false`.

Deviation from "all comparators in one session": the comparators were split across VMs, one comparator system per VM (the cheap float comparators FAISS HNSW and usearch shared one), each VM also running WARM. Every factor is paired against the WARM row of its own VM, and the 7 (SIFT) or 7 (GloVe) WARM rows per host agree within the spread in the table. Files: `heavy-<group>-ann-*.json` (raw), `factor-heavy-<group>-*.json`, `summary.md`, `logs/`. Groups: g1 faiss-hnsw + usearch, g2 faiss-hnswsq, g3 faiss-ivfpqfs, g4 glass, g5 rabitq-symqg + ngt-qg, g6 scann, g7 scann-soar (GloVe only), g8 ngt (ONNG). The `.latency.npz` sidecars stay out of git.

## Not covered

- hnswlib / hnswlib-cpp: requested in g1 but absent from every g1 result file (it did not run and the harness recorded no row). The earlier hnswlib-cpp factors in `ann_mechanism_20261127` (WARM about 1.8 to 2.6 on SIFT) were not re-measured in this session and are not a same-session comparison here.
- GloVe-100 FAISS HNSW-SQ (g2): both hosts were still in round 1 of 8 at the time cap, so no GloVe row for it. SIFT g2 completed.
- 0.99 on GloVe for the comparators listed under `not reached` above.
- ScaNN SOAR on SIFT: scann 1.4.2 supports SOAR for dot-product distance only, so it is defined on GloVe only.
- NGT-QG on GloVe uses the source-built ngtpy; `set_with_distance(False)` returned the nearest id repeated, so ids are taken from the (id, distance) form.

## Parameter-grid deviations from each library's published grid

- Glass: R 32 and 64 at levels 2 and 3 (ann-benchmarks sweeps R 8 to 96 and levels 1 to 3), L 200, ef 10 to 768.
- SymphonyQG (rabitqlib 0.9.0): three builds (degree 32 and 64 with raw float storage, degree 32 with 8-bit codes), ef_construction 400; ef_search up to the cap.
- NGT-QG: the ann-benchmarks `s20000-e0.1` group only.
- ScaNN: the ann-benchmarks scann1 and scann4 builds; SOAR with lambda 1.5, over-retrieve 2.0.
- Build subsets for hnswlib-cpp, FAISS HNSW and usearch come from the existing screening files (`m32e500`, `m32` on GloVe).
- ef cap 512 (SIFT) and 768 (GloVe), as in #548/#559. Not every competitor was given a wider grid, so a competitor that missed 0.99 might reach it with a higher cap.
