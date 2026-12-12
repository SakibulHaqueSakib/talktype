#!/usr/bin/env bash
set -euo pipefail

. ~/.talktype-env/env.sh
app_dir="$(cd "$(dirname "$0")/.." && pwd)"
python3 "$app_dir/tools/stage-phonetest-models.py" --flat "$app_dir/src-tauri"

cd "$app_dir"
cargo tauri build --config src-tauri/tauri.linux-packages.conf.json --bundles deb,appimage "$@"
