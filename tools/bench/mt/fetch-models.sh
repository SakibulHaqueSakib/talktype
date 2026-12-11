#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
cache=../../../models/cache/mt
mkdir -p "$cache"
staging=$(mktemp -d "$cache/.fetch.XXXXXXXX")
trap 'rm -rf -- "$staging"' EXIT

while IFS=$'\t' read -r direction version licence file sha256 url; do
    [[ "$direction" == \#* ]] && continue
    mkdir -p "$cache/$direction"
    destination="$cache/$direction/$file"
    if [[ ! -f "$destination" ]] || ! printf '%s  %s\n' "$sha256" "$destination" | sha256sum --check --status; then
        curl --fail --location --retry 3 --silent --show-error "$url" -o "$staging/$file"
        if ! printf '%s  %s\n' "$sha256" "$staging/$file" | sha256sum --check --status; then
            printf 'SHA-256 mismatch for %s/%s\n' "$direction" "$file" >&2
            exit 1
        fi
        mv -f -- "$staging/$file" "$destination"
    fi
    printf '%s %s %s %s %s %s\n' "$direction" "$version" "$licence" "$file" "$sha256" "$url"
done < models.tsv
