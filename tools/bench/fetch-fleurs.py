#!/usr/bin/env python3
"""Cache the first 50 matched test clips in archive order per FLEURS locale (CC BY 4.0)."""

import argparse
import csv
import io
from pathlib import Path
import struct
import subprocess
import tarfile
import tempfile


LANGUAGES = ("bn_in", "es_419", "cmn_hans_cn", "yue_hant_hk", "en_us")
SOURCE = "https://huggingface.co/datasets/google/fleurs/resolve/70bb2e84b976b7e960aa89f1c648e09c59f894dd"
CACHE = Path(__file__).resolve().parents[2] / "models/cache/fleurs"
COUNT = 50
CURL = ["curl", "--fail", "--location", "--silent", "--show-error"]


def check_wav(data, name):
    # The upstream WAVs use IEEE float (format 3), which Python's wave module rejects.
    if data[:4] != b"RIFF" or data[8:12] != b"WAVE":
        raise ValueError(f"{name}: expected RIFF WAV")
    format_ok = False
    frames_ok = False
    offset = 12
    while offset + 8 <= len(data):
        chunk, size = struct.unpack_from("<4sI", data, offset)
        offset += 8
        if offset + size > len(data):
            raise ValueError(f"{name}: truncated WAV chunk")
        if chunk == b"fmt " and size >= 16:
            encoding, channels, rate, _, _, bits = struct.unpack_from("<HHIIHH", data, offset)
            format_ok = (channels, rate) == (1, 16000) and (
                (encoding, bits) == (3, 32) or encoding == 1
            )
        if chunk == b"data":
            frames_ok = size > 0
        offset += size + (size % 2)
    if not (format_ok and frames_ok):
        raise ValueError(f"{name}: expected non-empty 16 kHz mono PCM or float WAV")


def fetch(language):
    destination = CACHE / language
    if destination.is_dir():
        names = [line.split("\t", 1)[0] for line in
                 (destination / "references.tsv").read_text(encoding="utf-8").splitlines()]
        if len(set(names)) == COUNT and set(names) == {p.name for p in destination.glob("*.wav")}:
            print(f"{language}: {COUNT} cached clips")
            return
        raise ValueError(f"incomplete cache at {destination}")

    base = f"{SOURCE}/data/{language}"
    metadata = subprocess.check_output([*CURL, "--retry", "3", f"{base}/test.tsv"])
    rows = csv.reader(io.StringIO(metadata.decode("utf-8")), delimiter="\t", quoting=csv.QUOTE_NONE)
    references = {row[1]: row[2] for row in rows}

    with tempfile.TemporaryDirectory(prefix=f".{language}-", dir=CACHE) as temporary:
        staging = Path(temporary) / language
        staging.mkdir()
        selected = {}
        with subprocess.Popen([*CURL, f"{base}/audio/test.tar.gz"], stdout=subprocess.PIPE) as audio:
            try:
                with tarfile.open(fileobj=audio.stdout, mode="r|gz") as archive:
                    for member in archive:
                        name = Path(member.name).name
                        if not member.isfile() or name not in references or name in selected:
                            continue
                        with archive.extractfile(member) as clip:
                            data = clip.read()
                        check_wav(data, f"{language}/{name}")
                        (staging / name).write_bytes(data)
                        selected[name] = references[name]
                        if len(selected) == COUNT:
                            break
            finally:
                # Only the archive prefix containing this subset is needed.
                if audio.poll() is None:
                    audio.terminate()
        if len(selected) != COUNT:
            raise ValueError(f"{language}: found {len(selected)} of {COUNT} test clips")
        (staging / "references.tsv").write_text(
            "".join(f"{name}\t{text}\n" for name, text in sorted(selected.items())),
            encoding="utf-8",
        )
        staging.rename(destination)
    print(f"{language}: saved {COUNT} FLEURS test clips (CC BY 4.0)")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("languages", nargs="*", metavar="LOCALE", help=", ".join(LANGUAGES))
    args = parser.parse_args()
    CACHE.mkdir(parents=True, exist_ok=True)
    for language in args.languages or LANGUAGES:
        if language not in LANGUAGES:
            parser.error(f"unknown locale {language}")
        fetch(language)
