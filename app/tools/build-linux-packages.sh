#!/usr/bin/env bash
set -euo pipefail

. ~/.talktype-env/env.sh
app_dir="$(cd "$(dirname "$0")/.." && pwd)"
# The isolated SDK keeps the indicator development metadata outside /usr.
indicator_pc="$TALKTYPE_ENV/linux-packages-cache/ayatana-dev/usr/lib/x86_64-linux-gnu/pkgconfig"
if [[ -d $indicator_pc ]]; then
    export PKG_CONFIG_PATH="$indicator_pc${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
fi
export BERGAMOT_BUILD="${BERGAMOT_BUILD:-$app_dir/../engines/bergamot/build}"
if [[ $(uname -m) == x86_64 ]] && ! grep -qx 'BUILD_ARCH:STRING=x86-64' "$BERGAMOT_BUILD/CMakeCache.txt"; then
    echo "Rebuild portable Bergamot first with: build=\"$BERGAMOT_BUILD\" bash engines/bergamot/build.sh" >&2
    exit 1
fi
python3 "$app_dir/tools/stage-phonetest-models.py" --flat "$app_dir/src-tauri"

cd "$app_dir"
cargo tauri build --config src-tauri/tauri.linux-packages.conf.json --bundles "${BUNDLES:-deb,appimage}" "$@"
