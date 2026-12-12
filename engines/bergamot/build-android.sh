#!/usr/bin/env bash
# Build the pinned Bergamot inference libraries (static, PIC) for Android with the NDK, into
# build/android/<abi>/. `core/talktype-mt/build.rs` links them into libtalktype_ffi.so.
#   usage: build-android.sh [arm64-v8a] [x86_64]     (default: both)
# arm64 uses Marian's ARM path (ruy GEMM + simd-everywhere): intgemm is x86-only.
set -euo pipefail

cd "$(dirname "$0")"
[ -n "${NDK_HOME:-}" ] || . ~/.talktype-env/env.sh
. ./source.sh
# Clang 21 rejects sentencepiece's out-of-range enum constant even under -Wno-enum-constexpr-conversion.
sed -i 's/constexpr unicode_script::ScriptType kAnyType/const unicode_script::ScriptType kAnyType/' \
    "$source_dir/inference/marian-fork/src/3rd_party/sentencepiece/src/trainer_interface.cc"
abis=("$@")
[ ${#abis[@]} -gt 0 ] || abis=(arm64-v8a x86_64)
jobs="${BUILD_JOBS:-8}"

pcre2=pcre2-10.39
pcre2_sha=0781bd2536ef5279b1943471fdcdbd9961a2845e1d2c9ad849b9bd98ba1a9bd4
mkdir -p "$build/dl"
if [ ! -f "$build/dl/$pcre2.tar.gz" ]; then
    curl -fL -o "$build/dl/$pcre2.tar.gz" "https://github.com/PhilipHazel/pcre2/releases/download/$pcre2/$pcre2.tar.gz"
fi
echo "$pcre2_sha  $build/dl/$pcre2.tar.gz" | sha256sum -c -
[ -d "$build/dl/$pcre2" ] || tar xzf "$build/dl/$pcre2.tar.gz" -C "$build/dl"

for abi in "${abis[@]}"; do
    out="$build/android/$abi"
    toolchain=(-DCMAKE_TOOLCHAIN_FILE="$NDK_HOME/build/cmake/android.toolchain.cmake"
        -DANDROID_ABI="$abi" -DANDROID_PLATFORM=android-24 -DANDROID_STL=c++_static
        -DCMAKE_BUILD_TYPE=Release -DCMAKE_POSITION_INDEPENDENT_CODE=ON)
    case "$abi" in
        arm64-v8a) arch=armv8-a; gemm=() ;;
        # No system BLAS on Android: x86 (the emulator) takes ruy's float GEMM as ARM does; int8 stays on intgemm.
        x86_64) arch=x86-64; gemm=(-DUSE_RUY=ON -DUSE_RUY_SGEMM=ON) ;;
        *) echo "unknown ABI $abi" >&2; exit 2 ;;
    esac
    # Marian's own pcre2 download is not used: it would write into the source tree.
    cmake -S "$build/dl/$pcre2" -B "$out/pcre2" "${toolchain[@]}" -DBUILD_SHARED_LIBS=OFF \
        -DPCRE2_BUILD_PCRE2GREP=OFF -DPCRE2_BUILD_TESTS=OFF -DPCRE2_SUPPORT_JIT=OFF \
        -DCMAKE_INSTALL_PREFIX="$out/pcre2-install"
    cmake --build "$out/pcre2" --target install --parallel "$jobs"
    cmake -S "$source_dir/inference" -B "$out" "${toolchain[@]}" \
        -DBUILD_ARCH="$arch" "${gemm[@]}" -DGIT_SUBMODULE=OFF -DCOMPILE_CUDA=OFF -DUSE_CUDNN=OFF -DUSE_MKL=OFF \
        -DCOMPILE_LIBRARY_ONLY=ON -DUSE_DOXYGEN=OFF -DSSPLIT_USE_INTERNAL_PCRE2=OFF \
        -DCMAKE_PROJECT_bergamot_translator_INCLUDE="$PWD/android.cmake" \
        -DPCRE2_LIBRARIES="$out/pcre2-install/lib/libpcre2-8.a" -DPCRE2_INCLUDE_DIRS="$out/pcre2-install/include"
    cmake --build "$out" --target bergamot-translator-source --parallel "$jobs"
done
