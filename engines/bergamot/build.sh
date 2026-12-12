#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
. ./source.sh
# Marian defaults to -march=native, even in constructors run before main().
# Use its portable x86-64 configuration (SSE4.1) for distributable builds.
arch=()
if [[ $(uname -m) == x86_64 ]]; then arch=(-DBUILD_ARCH=x86-64); fi
# On Debian and Ubuntu the system BLAS also exports the CBLAS API.
cmake -S "$source_dir/inference" -B "$build" \
    "${arch[@]}" \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_COMPILER=gcc -DCMAKE_CXX_COMPILER=g++ \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DGIT_SUBMODULE=OFF -DCOMPILE_CUDA=OFF -DUSE_CUDNN=OFF -DUSE_MKL=OFF \
    -DCOMPILE_LIBRARY_ONLY=ON -DSSPLIT_USE_INTERNAL_PCRE2=OFF \
    -DCMAKE_PROJECT_bergamot_translator_INCLUDE="$PWD/../../tools/bench/mt/benchmark.cmake" \
    -Dcblas_cblas_LIBRARY="$(gcc -print-file-name=libblas.so)"
cmake --build "$build" --target mt-bench translator-cli --parallel "${BUILD_JOBS:-4}"
