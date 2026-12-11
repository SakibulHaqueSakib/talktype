#!/usr/bin/env bash
# Debug builds: set a theme/layer on the running IME, tap the field, take a screenshot.
#   app/tools/android-shot.sh <out.png> [theme: light|dark|hc-light|hc-dark] [layer: VOICE|QWERTY|SYMBOLS|PHONE]
set -euo pipefail
out="$1"; theme="${2:-}"; layer="${3:-}"
args=(--es theme "$theme"); [ -n "$layer" ] && args+=(--es layer "$layer")
adb shell am broadcast -a org.talktype.ime.DEBUG "${args[@]}" >/dev/null
sleep 1
adb exec-out screencap -p > "$out"
