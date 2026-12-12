#!/usr/bin/env python3
"""Stage Windows bundle resources for `tauri.windows.conf.json`:
  app/src-tauri/bundled-windows/
    models/<id>/<version>/<file>   (7 English pack files, identical to phone build)
    opencc/<config & .ocd2>
    talktype_bergamot.dll

Also populates `models/cache` (if files are missing) by extracting the exact
SHA-256-verified English pack from the published `v0.1.2-phonetest` APK or an
explicit `--apk` path.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import subprocess
import tempfile
import zipfile
from pathlib import Path

ENGLISH_ARTIFACTS = (
    "silero-vad",
    "punct47",
    "sherpa-onnx-streaming-zipformer-en-2023-06-21",
)
PHONETEST_TAG = "v0.1.2-phonetest"
PHONETEST_APK = "talktype-0.1.2-phonetest-arm64.apk"
PHONETEST_APK_SHA256 = "24bc16187abe19814af77f968a9e2c9393ce44db52209e9211adca0a8ca6e240"


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1024 * 1024):
            h.update(chunk)
    return h.hexdigest()


def find_cached_file(cache_dir: Path, artifact: dict, filename: str) -> Path | None:
    versioned = cache_dir / artifact["id"] / artifact["version"] / filename
    if versioned.is_file():
        return versioned
    legacy = artifact.get("legacyPath", "")
    path = cache_dir / legacy / filename if legacy else cache_dir / filename
    if path.is_file():
        return path
    return None


def ensure_english_models(cache_dir: Path, catalog: dict, apk_path: Path | None) -> None:
    by_id = {a["id"]: a for a in catalog["artifacts"]}
    missing = []
    for artifact_id in ENGLISH_ARTIFACTS:
        artifact = by_id[artifact_id]
        for entry in artifact["files"]:
            found = find_cached_file(cache_dir, artifact, entry["name"])
            if found is None or found.stat().st_size != entry["size"]:
                missing.append((artifact, entry))

    if not missing:
        return

    with tempfile.TemporaryDirectory(prefix="talktype-win-models-") as tmp:
        apk = apk_path
        if apk is None:
            apk = Path(tmp) / PHONETEST_APK
            print(f"Downloading English model pack from release {PHONETEST_TAG} ({PHONETEST_APK})...")
            subprocess.run(
                [
                    "gh",
                    "release",
                    "download",
                    PHONETEST_TAG,
                    "--pattern",
                    PHONETEST_APK,
                    "--dir",
                    tmp,
                ],
                check=True,
            )
        digest = sha256_file(apk)
        if digest != PHONETEST_APK_SHA256:
            raise SystemExit(
                f"SHA-256 mismatch for {apk}: got {digest}, expected {PHONETEST_APK_SHA256}"
            )
        with zipfile.ZipFile(apk) as zf:
            for artifact, entry in missing:
                member = (
                    f"assets/bundled-models/{artifact['id']}/{artifact['version']}/{entry['name']}"
                )
                dst = cache_dir / artifact["id"] / artifact["version"] / entry["name"]
                dst.parent.mkdir(parents=True, exist_ok=True)
                part = dst.with_suffix(dst.suffix + ".part")
                with zf.open(member) as src_f, part.open("wb") as dst_f:
                    shutil.copyfileobj(src_f, dst_f, 1024 * 1024)
                part.replace(dst)
                print(f"Extracted {dst}")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--models-cache", type=Path, required=True)
    parser.add_argument("--bergamot-dist", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--apk", type=Path, default=None)
    args = parser.parse_args()

    root = Path(__file__).resolve().parents[2]
    catalog = json.loads((root / "models" / "catalog.json").read_text(encoding="utf-8"))
    by_id = {a["id"]: a for a in catalog["artifacts"]}

    args.models_cache.mkdir(parents=True, exist_ok=True)
    ensure_english_models(args.models_cache, catalog, args.apk)

    out_models = args.out / "models"
    out_models.mkdir(parents=True, exist_ok=True)
    total_bytes = 0
    file_count = 0
    for artifact_id in ENGLISH_ARTIFACTS:
        artifact = by_id[artifact_id]
        version = artifact["version"]
        for entry in artifact["files"]:
            src = find_cached_file(args.models_cache, artifact, entry["name"])
            if src is None:
                raise SystemExit(f"missing English model file: {artifact_id}/{entry['name']}")
            size = src.stat().st_size
            if size != entry["size"]:
                raise SystemExit(f"size mismatch for {src}: got {size}, expected {entry['size']}")
            digest = sha256_file(src)
            if digest != entry["sha256"].lower():
                raise SystemExit(
                    f"sha256 mismatch for {src}: got {digest}, expected {entry['sha256']}"
                )
            dst = out_models / artifact_id / version / entry["name"]
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dst)
            total_bytes += size
            file_count += 1

    dll_src = args.bergamot_dist / "talktype_bergamot.dll"
    if not dll_src.is_file():
        raise SystemExit(f"missing {dll_src}")
    shutil.copy2(dll_src, args.out / "talktype_bergamot.dll")

    opencc_src = args.bergamot_dist / "opencc"
    if not opencc_src.is_dir():
        raise SystemExit(f"missing {opencc_src}")
    opencc_dst = args.out / "opencc"
    if opencc_dst.exists():
        shutil.rmtree(opencc_dst)
    shutil.copytree(opencc_src, opencc_dst)

    print(
        f"Staged {file_count} English model files ({total_bytes / (1024 * 1024):.1f} MiB), "
        f"talktype_bergamot.dll, and opencc/ into {args.out}"
    )


if __name__ == "__main__":
    main()
