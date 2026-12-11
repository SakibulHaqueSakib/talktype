#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
build="$PWD/build"
source_dir="$build/source"
pin=$(cat PIN)
if [[ ! -d "$source_dir/.git" ]]; then
    git init "$source_dir"
    git -C "$source_dir" remote add origin https://github.com/mozilla/translations.git
fi
if ! git -C "$source_dir" cat-file -e "$pin^{commit}" 2>/dev/null; then
    git -C "$source_dir" fetch --depth=1 origin "$pin"
fi
git -C "$source_dir" checkout --detach "$pin"
# Marian runs its own recursive update during configuration. Limit it to
# inference dependencies even when the upstream checkout also has training tools.
git -C "$source_dir" config --replace-all submodule.active inference/3rd_party/ssplit-cpp
for module in intgemm onnxjs ruy sentencepiece simd_utils; do
    git -C "$source_dir" config --add submodule.active "inference/marian-fork/src/3rd_party/$module"
done
git -C "$source_dir" submodule update --init --recursive --depth=1 --jobs=4

# On Debian and Ubuntu the system BLAS also exports the CBLAS API.
cmake -S "$source_dir/inference" -B "$build" \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_COMPILER=gcc -DCMAKE_CXX_COMPILER=g++ \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DGIT_SUBMODULE=OFF -DCOMPILE_CUDA=OFF -DUSE_CUDNN=OFF -DUSE_MKL=OFF \
    -DCOMPILE_LIBRARY_ONLY=ON -DSSPLIT_USE_INTERNAL_PCRE2=OFF \
    -DCMAKE_PROJECT_bergamot_translator_INCLUDE="$PWD/../../tools/bench/mt/benchmark.cmake" \
    -Dcblas_cblas_LIBRARY="$(gcc -print-file-name=libblas.so)"
cmake --build "$build" --target mt-bench translator-cli --parallel "${BUILD_JOBS:-4}"
