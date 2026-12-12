#!/usr/bin/env bash
# Fetch the sherpa-onnx Android libraries (arm64-v8a, x86_64) into the IME module's jniLibs.
# Version = the desktop pin (sherpa-onnx crate 2.0.4 downloads the same release). Checksum recorded below.
set -euo pipefail
VER=2.0.4
SHA256=f173fd0253aba5a2258816a72dc2789e34f9a7ac27d29994e347adb9bdfe7305
DEST="$(cd "$(dirname "$0")/.." && pwd)/src-tauri/gen/android/ime/src/main/jniLibs"
cached=true
for abi in arm64-v8a x86_64; do
  rm -f "$DEST/$abi/libsherpa-onnx-jni.so"
  if [ ! -f "$DEST/$abi/libsherpa-onnx-c-api.so" ] || [ ! -f "$DEST/$abi/libonnxruntime.so" ]; then
    cached=false
  fi
done
if "$cached"; then exit 0; fi
tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
curl -fL -o "$tmp/a.tar.bz2" "https://github.com/k2-fsa/sherpa-onnx/releases/download/v$VER/sherpa-onnx-v$VER-android.tar.bz2"
echo "$SHA256  $tmp/a.tar.bz2" | sha256sum -c -
tar xjf "$tmp/a.tar.bz2" -C "$tmp"
for abi in arm64-v8a x86_64; do
  mkdir -p "$DEST/$abi"
  # The C API (the Rust engine links it) and the one ONNX Runtime they share. The JNI library is not used.
  cp "$tmp/jniLibs/$abi/libsherpa-onnx-c-api.so" "$tmp/jniLibs/$abi/libonnxruntime.so" "$DEST/$abi/"
done
