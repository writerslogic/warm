# Cost of one traversal distance estimate: WARM vs hnswlib vs FAISS SQ8, 2026-11-30

Question: is WARM's 8-bit traversal estimate about 2.6x cheaper than hnswlib's float L2 (the inference in `ann_mechanism_20261127`, Ice Lake, recall 0.95), and why does it beat the FAISS HNSW-SQ8 estimate.

Code: `benchmarks/competitive/kernel_cost/` (`warm/` Rust, `cpp/kcost.cpp` hnswlib + FAISS, `icount.c`, `run.py`, `report.py`). Data: `kernel-cost-meteor-lake-vm.json` (per-config statistics and every raw trial).

## What was measured

Host `writerslogic-02`: Intel Core Ultra 9 185H (Meteor Lake), AVX2 + AVX-VNNI, no AVX-512, Hyper-V guest. SIFT-1M rows, d = 128. One pinned vCPU (`taskset -c 4`); the guest does not expose the P/E core type.

- WARM: the unmodified `dot_i8_query` / `dot_i8_query_x4` and tier dispatch from `src/core/qgraph/{vnni.rs,kernels/*}`, compiled out of tree with `#[path]` because they are `pub(crate)`. Tier on this host is AVX-VNNI (256-bit `vpdpbusd`). The `est` epilogue (`half_norms[v] * w - scales[v] * dot`, two extra loads from separate arrays) is replicated in the harness, because `VGraph::est` is not reachable. Codes: 128 B rows, 64 B aligned. `est` is the default serving path (`QUERY_X4` and `batch_est` are off by default); `est4` and `dot` (no epilogue) are extra rows.
- hnswlib 0.8.0 (the sdist `hnswlib_cpp/build.sh` uses), `-O3 -march=native`: `L2Space::get_dist_func()` on a level-0 element laid out as for M = 32 (260 B links, 512 B vector, 8 B label). On this host hnswlib selects `L2SqrSIMD16ExtAVX` (checked: the returned pointer equals it).
- FAISS 1.16.0 built from source (`libfaiss_avx2`, same version and AVX2 variant as the comparator wheel): `IndexScalarQuantizer(QT_8bit, L2)::get_distance_computer()`, the storage computer IndexHNSWSQ uses; `single` is `operator()(id)`, `batch4` is `distances_batch_4`, which `HNSW.cpp` search calls. FAISS HNSW search issues no software prefetch of the codes (only the visited table), so its own policy is `none`.
- Regimes: hot1 = 32 rows, hot2 = 2048 rows (hnswlib about 1 MB, WARM and FAISS 256 KB; L2 is 2 MB), cold = all 1M rows at random (hnswlib 780 MB, WARM 128 MB + 8 MB, FAISS 128 MB; L3 is 24 MB).
- Driver: batches of 32 ids (a degree-sized expansion); the first id of each batch depends on the previous batch's result, so batches cannot overlap as consecutive expansions cannot; within a batch the loads are independent. Prefetch policies: `own` = what the system's search loop does (WARM: prefetch code, scale and norm of every admitted neighbour before scoring; hnswlib: prefetch vector j+1; FAISS: none), `none`, `all` (prefetch every row of the batch first, WARM's policy applied to the other systems).
- 5 rounds, rotating config order, each observation a fresh process of 200 trials of about 3 ms. Statistic: the 10th percentile trial (contention only adds time) and the median. Ratios are paired per round.

## Not measured, and what stands in

- No PMU: `perf_event_open` returns ENOENT in this guest (Hyper-V, no vPMU; `perf_event_paranoid=2` is irrelevant). The task's `perf stat` was not possible. Cycles = ns x core GHz, with GHz from a chain of dependent register adds run before and after every trial (median 4.7 GHz). Instructions are retired-instruction counts from ptrace single-stepping between two markers, differenced between 10 and 40 batches; they include the harness loop (id load, prefetches, accumulate, about 15 to 20 instructions per estimate; `warm.est.none` 70 vs `own` 83 shows the prefetch share), so compare them across systems, not as kernel-only counts.
- Host was not idle: another session's job ran at about 11 busy cores during the run. Each observation records foreign load before and after; 3 of 5 observations per config were clean (see `observations_uncontended`). Medians are inflated by that, mostly in the cold regime (cold median 22 ns vs p10 18 ns for WARM); the p10 is the estimator. Paired ratio ranges over rounds are in the report output.
- Cold random ids model neither WARM's BFS row reorder nor graph locality; real traversal sits between the hot and cold rows. This is not an end-to-end search measurement.

## Per-estimate cost (p10 trial; 5 rounds)

| system / variant | regime | ns | cycles | instr (incl. harness) | 64 B lines | payload B |
|---|---|---|---|---|---|---|
| WARM `est` (own prefetch) | hot L1 | 3.54 | 16.7 | 83 | 4.0 | 136 |
| | hot L2 | 3.76 | 17.7 | 83 | 4.0 | 136 |
| | cold | 18.4 | 86.8 | 83 | 4.0 | 136 |
| WARM `est4` | hot L1 / L2 / cold | 2.96 / 3.03 / 16.97 | 13.6 / 14.2 / 79.9 | 66 | 4.0 | 136 |
| WARM `est`, tier pinned to AVX2 | hot L1 / L2 / cold | 4.96 / 5.15 / 19.4 | 23.2 / 24.2 / 91.1 | 113 | 4.0 | 136 |
| WARM `est`, tier scalar | hot L1 / L2 / cold | 20.0 / 20.1 / 33.8 | 90.6 / 93.5 / 159.7 | 398 | 4.0 | 136 |
| hnswlib float L2 (own prefetch) | hot L1 | 7.58 | 35.1 | 163 | 8.9 | 512 |
| | hot L2 | 9.06 | 42.8 | 163 | 8.9 | 512 |
| | cold | 64.0 | 299.9 | 163 | 8.9 | 512 |
| FAISS SQ8 `single` (own = none) | hot L1 | 13.6 | 63.8 | 252 | 3.0 | 128 (+1024 tables, L1) |
| | hot L2 | 14.4 | 68.0 | 252 | 3.0 | |
| | cold | 57.0 | 262.2 | 252 | 3.0 | |
| FAISS SQ8 `batch4` (own = none) | hot L1 | 9.04 | 41.9 | 175 | 3.0 | 128 (+1024 tables, L1) |
| | hot L2 | 9.23 | 43.6 | 175 | 3.0 | |
| | cold | 54.1 | 245.9 | 175 | 3.0 | |
| FAISS SQ8 `batch4`, prefetch all | cold | 26.8 | 125.7 | 183 | 3.0 | |
| FAISS SQ8 `single`, prefetch all | cold | 31.1 | 146.4 | 260 | 3.0 | |
| hnswlib, prefetch all | cold | 58.9 | 274.7 | 155 | 8.9 | |

Paired per-round ratios (median over 5 rounds, p10 trials, each system's own prefetch policy):

| ratio | hot L1 | hot L2 | cold |
|---|---|---|---|
| hnswlib / WARM `est` | 2.15 (2.13-2.19) | 2.40 (2.25-2.42) | 3.52 (3.36-4.29) |
| FAISS `batch4` / WARM `est` | 2.54 (2.44-2.56) | 2.45 (2.15-2.67) | 2.89 (2.76-2.97) |
| FAISS `single` / WARM `est` | 3.87 (3.82-3.99) | 3.83 (3.43-3.85) | 3.23 (2.42-5.22) |
| WARM AVX2 tier / AVX-VNNI tier | 1.39 | 1.37 | 1.07 |
| FAISS `batch4` / WARM `est`, prefetch all | 2.59 | 2.47 | 1.46 (1.32-1.58) |

## Reading

Measurement (this host, microbenchmark):
- WARM's estimate is 2.2 to 2.4x cheaper than hnswlib's float L2 when the rows are cache resident and 3.5x when they come from DRAM at random. The inferred 2.6x on Ice Lake lies inside that range; it is not reproduced as a single number, and the range depends on cache residency.
- Versus FAISS SQ8 the gap is 2.5x (hot, `batch4`, FAISS's own search path) and 2.9x cold. It is mostly compute: FAISS executes 175 to 252 instructions per estimate against WARM's 83 at 4.2 to 5 instructions per cycle for both (hot rows). Bytes do not explain it: FAISS touches fewer cache lines (3.0 vs 4.0, because WARM also loads the scale and norm lines) and the same 128 B of code.
- Of the hot gap, the VNNI tier is worth 1.39x (pinning WARM to AVX2 `maddubs`/`madd` costs 1.4x); the other 1.8x is staying in the integer domain: FAISS decodes each byte to float (inferred from its instruction count and the SQ8 codec, not from a disassembly: widen, convert, scale and offset, FMA, 8 lanes per op) where WARM does 32 byte products per instruction with no decode. So the hypothesis (VNNI dot product vs float decode) is right on direction; VNNI itself is the smaller part.
- Cold, part of the FAISS gap is prefetch policy rather than the kernel: giving FAISS WARM's prefetch-the-batch policy halves its cold cost (54 to 27 ns) and leaves WARM 1.46x cheaper.
- Scalar-tier WARM (398 instr) is slower than hnswlib's AVX float kernel, so the integer kernels, not the 8-bit format alone, carry the advantage.

Inference (not measured here):
- The end-to-end QPS factor over hnswlib on Ice Lake (2.2 at 0.83 evaluation ratio) uses the cost-per-evaluation ratio as a residual; this microbenchmark is consistent with it but does not validate it. This host's ISA differs from Ice Lake (hnswlib there runs the AVX-512 L2 kernel, WARM the EVEX 256-bit VNNI kernel; no AVX-512 here), so cross-host extrapolation of any ratio above is inference. A confirmation needs the same microbenchmark on an Ice Lake or Genoa host, ideally with a PMU.
- Real traversal cost per estimate is between the hot and cold rows; this was not measured in situ.

## Reproduce

On the host: build hnswlib via `benchmarks/competitive/hnswlib_cpp/build.sh`, FAISS v1.16.0 with `-DFAISS_OPT_LEVEL=avx2 -DFAISS_ENABLE_GPU=OFF -DFAISS_ENABLE_PYTHON=OFF -DBUILD_SHARED_LIBS=OFF` (OpenBLAS), `cargo build --release` in `kernel_cost/warm`, `g++ -O3 -march=native -std=c++17 cpp/kcost.cpp libfaiss_avx2.a -lopenblas -lgfortran`, `gcc icount.c`, then `run.py <work-dir> out.json --rounds 5 --cpu 4` and `report.py out.json`. `sift_train.f32`/`sift_test.f32` are the ann-benchmarks SIFT-128 train and test arrays as little-endian float32.
