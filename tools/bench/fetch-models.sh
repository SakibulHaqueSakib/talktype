#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
cache=models/cache
release=https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models
model=sherpa-onnx-streaming-zipformer-en-2023-06-21
mkdir -p "$cache"
staging=$(mktemp -d "$cache/.fetch.XXXXXXXX")
trap 'rm -rf -- "$staging"' EXIT

fetch() {
    curl --fail --location --retry 3 --silent --show-error "$1" -o "$2"
}

release_model() {
    local name=$1
    shift
    local files=() file
    [[ -d "$cache/$name" ]] && return
    for file in tokens.txt "$@"; do
        files+=("$name/$file")
    done
    fetch "$release/$name.tar.bz2" "$staging/$name.tar.bz2"
    tar -xjf "$staging/$name.tar.bz2" -C "$staging" "${files[@]}"
    mv -T "$staging/$name" "$cache/$name"
}

hub_model() {
    local owner=$1 name=$2 revision=$3
    shift 3
    local file
    [[ -d "$cache/$name" ]] && return
    mkdir "$staging/$name"
    for file in tokens.txt "$@"; do
        fetch "https://huggingface.co/$owner/$name/resolve/$revision/$file" "$staging/$name/$file"
    done
    mv -T "$staging/$name" "$cache/$name"
}

if [[ ! -d "$cache/$model" ]]; then
    curl --fail --location --retry 3 --silent --show-error \
        "$release/$model.tar.bz2" -o "$staging/$model.tar.bz2"
    (cd "$staging" && sha256sum "$model.tar.bz2")
    tar -xjf "$staging/$model.tar.bz2" -C "$staging" --wildcards \
        "$model/encoder-epoch-99-avg-1.int8.onnx" \
        "$model/decoder-epoch-99-avg-1.onnx" \
        "$model/joiner-epoch-99-avg-1.int8.onnx" \
        "$model/tokens.txt" "$model/test_wavs/[0-9].wav"
    mv -T "$staging/$model" "$cache/$model"
fi

if [[ ! -f "$cache/silero_vad.onnx" ]]; then
    curl --fail --location --retry 3 --silent --show-error \
        "$release/silero_vad.onnx" -o "$staging/silero_vad.onnx"
    mv "$staging/silero_vad.onnx" "$cache/"
fi

# The release bundles two LibriSpeech clips. Get a third from a pinned Icefall example.
extra=1221-135766-0002.wav
if [[ ! -f "$cache/$model/test_wavs/$extra" ]]; then
    icefall=https://huggingface.co/csukuangfj/icefall-asr-librispeech-pruned-transducer-stateless5-L-2022-05-23
    revision=a9b946eeba34cd93c00b8604de7ca8e6d3f3c849
    curl --fail --location --retry 3 --silent --show-error \
        "$icefall/resolve/$revision/test_wavs/$extra" -o "$staging/$extra"
    mv "$staging/$extra" "$cache/$model/test_wavs/"
fi

find "$cache/$model" -type f -print0 | sort -z | xargs -0 sha256sum
sha256sum "$cache/silero_vad.onnx"

# English online punctuation and casing (CNN-BiLSTM, Edge-Punct-Casing, Apache-2.0).
punct=sherpa-onnx-online-punct-en-2024-08-06
if [[ ! -d "$cache/$punct" ]]; then
    fetch "https://github.com/k2-fsa/sherpa-onnx/releases/download/punctuation-models/$punct.tar.bz2" \
        "$staging/$punct.tar.bz2"
    echo "9f5e5a72c7d2829635bd074fce92b6bbd5b78da8a52e7ad8ed1be933f366b99d  $staging/$punct.tar.bz2" |
        sha256sum --check --quiet
    tar -xjf "$staging/$punct.tar.bz2" -C "$staging" "./$punct/model.int8.onnx" "./$punct/bpe.vocab"
    mv -T "$staging/$punct" "$cache/$punct"
fi
find "$cache/$punct" -type f -print0 | sort -z | xargs -0 sha256sum

# 47-language punctuation and casing (Apache-2.0), dictation's default: fetched
# and quantised to int8 by a script that needs its own Python venv.
if [[ ! -f "$cache/punct47/vocab.tsv" ]]; then
    venv=${TALKTYPE_ENV:-$HOME/.talktype-env}/venvs/punct
    if [[ ! -x $venv/bin/python ]]; then
        python3 -m venv "$venv"
        "$venv/bin/pip" install --quiet -r tools/export/punct/requirements.txt
    fi
    "$venv/bin/python" tools/export/punct/export.py
fi
sha256sum "$cache/punct47/model.int8.onnx" "$cache/punct47/vocab.tsv"

bn=sherpa-onnx-streaming-zipformer-bn-vosk-2026-02-09
zh=sherpa-onnx-streaming-zipformer-multi-zh-hans-2023-12-12
bilingual=sherpa-onnx-streaming-zipformer-small-bilingual-zh-en-2023-02-16
es=zipformer-30m-es-rioplatense-streaming
canary=sherpa-onnx-nemo-canary-180m-flash-en-es-de-fr-int8
yue=sherpa-onnx-streaming-paraformer-trilingual-zh-cantonese-en

release_model "$bn" encoder.onnx decoder.onnx joiner.onnx
release_model "$zh" encoder-epoch-20-avg-1-chunk-16-left-128.int8.onnx \
    decoder-epoch-20-avg-1-chunk-16-left-128.onnx joiner-epoch-20-avg-1-chunk-16-left-128.int8.onnx
release_model "$bilingual" encoder-epoch-99-avg-1.int8.onnx \
    decoder-epoch-99-avg-1.onnx joiner-epoch-99-avg-1.int8.onnx
hub_model surus-ai "$es" 6a6d7bfe214ae13c634bd6c5d6aea75ca4650754 \
    encoder.int8.onnx decoder.int8.onnx joiner.int8.onnx
# The upstream licence is unstated. Cache these weights for local benchmarking only.
hub_model csukuangfj "$yue" 86931b152d37c908528b44d30b431c24a19770da \
    encoder.int8.onnx decoder.int8.onnx
release_model "$canary" encoder.int8.onnx decoder.int8.onnx
find "$cache/$bn" "$cache/$zh" "$cache/$bilingual" "$cache/$es" "$cache/$yue" "$cache/$canary" \
    -type f -print0 | sort -z | xargs -0 sha256sum
