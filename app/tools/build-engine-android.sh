#!/usr/bin/env bash
# Build the Rust engine (core/talktype-ffi) for Android and generate its Kotlin bindings, into the IME module:
#   libtalktype_ffi.so  -> ime/src/main/jniLibs/<abi>/   (next to the sherpa-onnx C API + ONNX Runtime it links)
#   talktype_ffi.kt     -> ime/src/main/java/uniffi/talktype_ffi/
# Uses `. ~/.talktype-env/env.sh` (Rust, cargo-ndk, NDK) if the environment isn't set up. ABIs: arm64-v8a and x86_64.
# The engine includes Bergamot translation, linked statically: engines/bergamot/build-android.sh builds it per ABI
# into engines/bergamot/build/android/<abi> (first run only). The binding generator runs on the host, which
# links the desktop Bergamot build from engines/bergamot/build (build.sh), as the desktop does.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
ime="$root/app/src-tauri/gen/android/ime"
[ -n "${NDK_HOME:-}" ] || . ~/.talktype-env/env.sh
export BERGAMOT_BUILD="${BERGAMOT_BUILD:-$root/engines/bergamot/build}"
bash "$root/app/tools/fetch-sherpa-android.sh"
for abi in arm64-v8a x86_64; do
  [ -f "$BERGAMOT_BUILD/android/$abi/libmarian.a" ] || bash "$root/engines/bergamot/build-android.sh" "$abi"
done
cd "$root/core"
for abi in arm64-v8a x86_64; do
  # sherpa-onnx-sys links libsherpa-onnx-c-api.so and libonnxruntime.so from here (release: the debug engine is far too slow).
  SHERPA_ONNX_LIB_DIR="$ime/src/main/jniLibs/$abi" \
    cargo ndk --platform 24 -t "$abi" -o "$ime/src/main/jniLibs" build --locked --release -p talktype-ffi
done
out="$ime/src/main/java"
cargo run --locked --release -q -p talktype-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library "$ime/src/main/jniLibs/x86_64/libtalktype_ffi.so" --language kotlin --no-format --out-dir "$out"
