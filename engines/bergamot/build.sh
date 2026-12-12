#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
. ./source.sh
# On Debian and Ubuntu the system BLAS also exports the CBLAS API.
cmake -S "$source_dir/inference" -B "$build" \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_COMPILER=gcc -DCMAKE_CXX_COMPILER=g++ \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DGIT_SUBMODULE=OFF -DCOMPILE_CUDA=OFF -DUSE_CUDNN=OFF -DUSE_MKL=OFF \
    -DCOMPILE_LIBRARY_ONLY=ON -DSSPLIT_USE_INTERNAL_PCRE2=OFF \
    -DCMAKE_PROJECT_bergamot_translator_INCLUDE="$PWD/../../tools/bench/mt/benchmark.cmake" \
    -Dcblas_cblas_LIBRARY="$(gcc -print-file-name=libblas.so)"
cmake --build "$build" --target mt-bench translator-cli --parallel "${BUILD_JOBS:-4}"
