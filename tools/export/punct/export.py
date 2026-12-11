#!/usr/bin/env python3
"""Fetch punct_cap_seg_47_language (Apache-2.0), quantise it to int8 and write
models/cache/punct47/{model.int8.onnx,vocab.tsv}. The repo already ships ONNX,
so nothing is exported from PyTorch.

    python3 -m venv ~/.talktype-env/venvs/punct
    ~/.talktype-env/venvs/punct/bin/pip install -r tools/export/punct/requirements.txt
    ~/.talktype-env/venvs/punct/bin/python tools/export/punct/export.py
"""
import hashlib
import subprocess
from pathlib import Path

import sentencepiece
from onnxruntime.quantization import QuantType, quantize_dynamic
from sentencepiece import sentencepiece_model_pb2

OUT = Path(__file__).resolve().parents[3] / "models/cache/punct47"
SOURCE = ("https://huggingface.co/1-800-BAD-CODE/punct_cap_seg_47_language/resolve/"
          "1b9d51fc7989ebc61e844d407d9dadd08ff4ba28")
MODEL = "punct_cap_seg_47lang.onnx"
SPM = "spe_unigram_64k_lowercase_47lang.model"
FILES = {
    MODEL: "640d91c06b7cc5b3e065c12a7097188378aad3bc11568ff1d72c4c0a2acb0df4",
    SPM: "1bc15b6e5fd80dfac9999582ce3efcad2ac1f7cf4e0e9769b329f5de9ca5af47",
}


def sha256(path):
    with open(path, "rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


upstream = OUT / "upstream"
upstream.mkdir(parents=True, exist_ok=True)
for name, expected in FILES.items():
    path = upstream / name
    if not path.is_file():
        part = path.with_suffix(".part")
        subprocess.run(["curl", "-fL", "--retry", "3", "-sS", f"{SOURCE}/{name}", "-o", part], check=True)
        part.rename(path)
    if sha256(path) != expected:
        raise SystemExit(f"{path}: sha256 mismatch")

quantize_dynamic(upstream / MODEL, OUT / "model.int8.onnx", weight_type=QuantType.QInt8)

# The Rust tokenizer needs only the pieces and their scores. The model's
# normaliser is "identity", so there is no character map to carry over.
proto = sentencepiece_model_pb2.ModelProto()
proto.ParseFromString((upstream / SPM).read_bytes())
assert proto.normalizer_spec.name == "identity"
NORMAL = sentencepiece_model_pb2.ModelProto.SentencePiece.NORMAL
(OUT / "vocab.tsv").write_text(
    "".join(f"{id}\t{p.score}\t{p.piece}\n" for id, p in enumerate(proto.pieces) if p.type == NORMAL),
    encoding="utf-8", newline="\n")

for name in ("model.int8.onnx", "vocab.tsv"):
    print(f"{sha256(OUT / name)}  {(OUT / name).stat().st_size:>11}  {name}")
