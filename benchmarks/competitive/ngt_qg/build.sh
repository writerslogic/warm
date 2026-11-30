#!/usr/bin/env bash
# Builds NGT v2.3.12 from source with the flags the ann-benchmarks qg_ngt Dockerfile uses (-DNGTQG_NO_ROTATION=ON
# -DNGTQG_ZERO_GLOBAL=ON), installs the `ngt` and `qbg` command-line tools under <out-dir>/install and builds the
# matching ngtpy wheel. The PyPI wheel cannot build or read QG indexes made with these flags.
# usage: build.sh <out-dir>   (needs cmake, g++, libopenblas-dev, liblapack-dev, python3-dev, wheel, pybind11==2.5.0; prints the wheel path;
# PYTHON selects the interpreter the wheel is built for, default python3 (it must match the ngt-qg environment, CPython 3.10);
# ngtpy then needs LD_LIBRARY_PATH=<out-dir>/install/lib)
set -euo pipefail
OUT=${1:?out dir}
REF=c7b9bb7aaf90c25d7b48fb55b5e6701c37dc2e32   # v2.3.12
mkdir -p "$OUT"
if [ ! -d "$OUT/NGT/.git" ]; then
  git clone -q https://github.com/yahoojapan/NGT.git "$OUT/NGT"
fi
git -C "$OUT/NGT" checkout -q "$REF"
mkdir -p "$OUT/NGT/build"
(cd "$OUT/NGT/build" && cmake -DCMAKE_INSTALL_PREFIX="$OUT/install" -DNGTQG_NO_ROTATION=ON -DNGTQG_ZERO_GLOBAL=ON .. >&2 && make -j"$(nproc)" >&2 && make install >&2)
(cd "$OUT/NGT/python" && CPATH="$OUT/install/include" LIBRARY_PATH="$OUT/install/lib" "${PYTHON:-python3}" setup.py -q bdist_wheel >&2)
ls "$OUT"/NGT/python/dist/ngt-*.whl
