#!/usr/bin/env python3
"""Stage Windows bundle resources for `tauri.windows.conf.json`:
  app/src-tauri/bundled-models/   (via stage-phonetest-models.py --flat, same as Linux)
  app/src-tauri/bundled-windows/
    opencc/<config & .ocd2>
    talktype_bergamot.dll

Populates `models/cache` first (if files are missing) by extracting the exact
SHA-256-verified English pack from the published `v0.1.2-phonetest` APK or an
explicit `--apk` path.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path

ENGLISH_ARTIFACTS = (
    "silero-vad",
    "punct47",
    "sherpa-onnx-streaming-zipformer-en-2023-06-21",
)
MT_TEST_ARTIFACTS = (
    "mt-en-es",
    "mt-es-en",
    "mt-en-zh-Hant",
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


def ensure_mt_test_models(cache_dir: Path, catalog: dict) -> None:
    """Download the 3 Mozilla MT models needed by `talktype-mt` integration tests
    into `models/cache/mt/<dir>` with SHA-256 verification (not bundled into NSIS)."""
    by_id = {a["id"]: a for a in catalog["artifacts"]}
    for artifact_id in MT_TEST_ARTIFACTS:
        artifact = by_id[artifact_id]
        dest_dir = cache_dir / artifact["legacyPath"]
        dest_dir.mkdir(parents=True, exist_ok=True)
        for entry in artifact["files"]:
            dst = dest_dir / entry["name"]
            if dst.is_file() and dst.stat().st_size == entry["size"]:
                continue
            part = dst.with_suffix(dst.suffix + ".part")
            print(f"Downloading {artifact_id}/{entry['name']}...")
            urllib.request.urlretrieve(entry["url"], part)
            if part.stat().st_size != entry["size"]:
                part.unlink(missing_ok=True)
                raise SystemExit(f"size mismatch for {artifact_id}/{entry['name']}")
            digest = sha256_file(part)
            if digest != entry["sha256"].lower():
                part.unlink(missing_ok=True)
                raise SystemExit(
                    f"sha256 mismatch for {artifact_id}/{entry['name']}: got {digest}, expected {entry['sha256']}"
                )
            part.replace(dst)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--models-cache", type=Path, required=True)
    parser.add_argument("--bergamot-dist", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--apk", type=Path, default=None)
    parser.add_argument("--fetch-mt-test-models", action="store_true")
    args = parser.parse_args()

    root = Path(__file__).resolve().parents[2]
    catalog = json.loads((root / "models" / "catalog.json").read_text(encoding="utf-8"))

    args.models_cache.mkdir(parents=True, exist_ok=True)
    ensure_english_models(args.models_cache, catalog, args.apk)
    if args.fetch_mt_test_models:
        ensure_mt_test_models(args.models_cache, catalog)

    # Reuse the shared flat model stager (same bundled-models/ layout as Linux).
    stager = root / "app" / "tools" / "stage-phonetest-models.py"
    subprocess.run(
        [sys.executable, str(stager), "--flat", str(root / "app" / "src-tauri")],
        check=True,
    )

    args.out.mkdir(parents=True, exist_ok=True)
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

    print(f"Staged talktype_bergamot.dll and opencc/ into {args.out}")


if __name__ == "__main__":
    main()
