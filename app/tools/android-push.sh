#!/usr/bin/env bash
# Debug builds only: copy a file or folder into the TalkType app's private files dir through adb + run-as.
# (The Android 11+ shared-storage route is closed to adb-created files, and models are never bundled in the APK.)
#   app/tools/android-push.sh models/cache/sherpa-onnx-streaming-zipformer-en-2023-06-21 models
#   app/tools/android-push.sh models/cache/fleurs/en_us/<id>.wav clips
set -euo pipefail
src="$1"; dest="$2"; pkg=org.talktype.app
tmp=/data/local/tmp/tt-push
adb shell "rm -rf $tmp && mkdir -p $tmp"
adb push "$src" "$tmp/" >/dev/null
adb shell "chmod -R a+rX $tmp && run-as $pkg sh -c 'mkdir -p files/$dest && cp -r $tmp/* files/$dest/' && rm -rf $tmp"
