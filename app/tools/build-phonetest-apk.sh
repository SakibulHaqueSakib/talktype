#!/usr/bin/env bash
# Build the release-optimised phonetest APK(s) with the English models bundled.
# Usage:
#   bash app/tools/build-phonetest-apk.sh [arm64|x86_64|both]   (default: arm64)
set -euo pipefail

arch="${1:-arm64}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
app_dir="$root/app"
android_dir="$app_dir/src-tauri/gen/android"

[ -n "${NDK_HOME:-}" ] || . ~/.talktype-env/env.sh

case "$arch" in
  arm64)  tauri_targets=(--target aarch64); gradle_tasks=(:app:assembleArm64Phonetest) ;;
  x86_64) tauri_targets=(--target x86_64);  gradle_tasks=(:app:assembleX86_64Phonetest) ;;
  both)   tauri_targets=(--target aarch64 --target x86_64); gradle_tasks=(:app:assembleArm64Phonetest :app:assembleX86_64Phonetest) ;;
  *) echo "usage: $0 [arm64|x86_64|both]" >&2; exit 2 ;;
esac

# Build frontend, Tauri Android glue, and release libtalktype_app_lib.so (+ IME engine via Gradle preBuild).
cd "$app_dir"
cargo tauri android build "${tauri_targets[@]}" --apk --split-per-abi

# Assemble the signed phonetest APK(s) with bundled English models.
cd "$android_dir"
./gradlew "${gradle_tasks[@]}"
