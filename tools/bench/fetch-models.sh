#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
cache=models/cache
release=https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models
model=sherpa-onnx-streaming-zipformer-en-2023-06-21
mkdir -p "$cache"
staging=$(mktemp -d "$cache/.fetch.XXXXXXXX")
trap 'rm -rf -- "$staging"' EXIT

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
