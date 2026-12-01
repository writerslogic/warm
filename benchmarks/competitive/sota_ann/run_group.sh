#!/bin/bash
# env: HARNESS_COMMIT (branch commit the benchmarks/ tree was exported from, required), ROUNDS (default 8)
# usage: sota_run.sh <dataset: sift|glove> <group: g1..g8> <hw-class> ; runs one paired heavy ANN group (WARM plus the group's comparators)
test -n "$HARNESS_COMMIT" || { echo "HARNESS_COMMIT required"; exit 2; }
export PATH=$HOME/.cargo/bin:$HOME/.local/bin:$PATH
export CARGO_TARGET_DIR=$HOME/annmech-target WARM_BENCH_ENVS=$HOME/annmech-envs WARM_BENCH_WORK=$HOME/annmech-work
export WARM_BENCH_COMMIT=3e21242d445a515bcafaebe824e02c6804b4c184 WARM_BENCH_SKIP_OPS=1
export WARM_BENCH_HW_CLASS=$3
export WARM_BENCH_SOURCE="{\"dirty_tree\": false, \"reachable_from_origin_main\": true, \"harness_commit\": \"$HARNESS_COMMIT\"}"
export NGT_QG_PREFIX=$HOME/ngtqg-build/install LD_LIBRARY_PATH=$HOME/ngtqg-build/install/lib
export WARM_BENCH_RESULTS=$HOME/sota-out/$2; mkdir -p $WARM_BENCH_RESULTS
cd ~/sota
SCR=benchmarks/results/competitive/screening
WB=./benchmarks/competitive/warm-bench
if [ "$1" = sift ]; then DS=sift-128-euclidean; export WARM_BENCH_EF_MAX=512; HC=m32e500; else DS=glove-100-angular; export WARM_BENCH_EF_MAX=768; HC=m32; fi
COMMON="--suite heavy --only ann --datasets $DS --rounds ${ROUNDS:-8} --build-repeats 1 --pin-cpus 2"
echo "== $1 $2 $(date -u +%FT%TZ)"
case $2 in
 g1) $WB run $COMMON --systems hnswlib-cpp faiss-hnsw usearch --builds hnswlib-cpp:$HC faiss-hnsw:m32e500 usearch:m32e500 --screening $SCR/screen-$DS.json ;;
 g2) $WB run $COMMON --systems faiss-hnswsq ;;
 g3) $WB run $COMMON --systems faiss-ivfpqfs ;;
 g4) $WB run $COMMON --systems glass ;;
 g5) $WB run $COMMON --systems rabitq-symqg ngt-qg ;;
 g6) $WB run $COMMON --systems scann ;;
 g7) $WB run $COMMON --systems scann-soar ;;
 g8) $WB run $COMMON --systems ngt ;;
esac
echo "exit $?"
echo GROUP_DONE
