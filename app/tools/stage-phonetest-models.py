#!/usr/bin/env python3
"""Stage the English model pack from models/cache into a Gradle assets directory for phonetest builds.

Reads models/catalog.json, checks size and SHA-256 of each required English file, and writes:
  <dest>/bundled-models/catalog.json
  <dest>/bundled-models/<id>/<version>/<file>
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
from pathlib import Path

ENGLISH_ARTIFACTS = (
    "silero-vad",
    "punct47",
    "sherpa-onnx-streaming-zipformer-en-2023-06-21",
)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1024 * 1024):
            h.update(chunk)
    return h.hexdigest()


def link_or_copy(src: Path, dst: Path) -> None:
    dst.parent.mkdir(parents=True, exist_ok=True)
    if dst.exists() or dst.is_symlink():
        if dst.is_file() and src.stat().st_ino == dst.stat().st_ino and src.stat().st_dev == dst.stat().st_dev:
            return
        dst.unlink()
    try:
        os.link(src, dst)
    except OSError:
        shutil.copy2(src, dst)


def find_cached_file(cache_dir: Path, artifact: dict, filename: str) -> Path:
    versioned = cache_dir / artifact["id"] / artifact["version"] / filename
    if versioned.is_file():
        return versioned
    legacy = artifact.get("legacyPath", "")
    path = cache_dir / legacy / filename if legacy else cache_dir / filename
    if path.is_file():
        return path
    raise SystemExit(f"missing cached model file: {path} (or {versioned})")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("assets_out_dir", type=Path)
    parser.add_argument("--flat", action="store_true", help="stage Linux resources in the runtime model layout")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    catalog_path = root / "models" / "catalog.json"
    cache_dir = root / "models" / "cache"
    out_root = args.assets_out_dir.resolve() / "bundled-models"

    catalog = json.loads(catalog_path.read_text(encoding="utf-8"))
    by_id = {a["id"]: a for a in catalog["artifacts"]}

    expected_paths: set[Path] = set()
    out_root.mkdir(parents=True, exist_ok=True)
    catalog_dst = out_root / "catalog.json"
    shutil.copy2(catalog_path, catalog_dst)
    expected_paths.add(catalog_dst)

    total_bytes = 0
    for artifact_id in ENGLISH_ARTIFACTS:
        artifact = by_id[artifact_id]
        model_dir = Path(artifact.get("legacyPath", "")) if args.flat else Path(artifact_id, artifact["version"])
        for entry in artifact["files"]:
            name = entry["name"]
            src = find_cached_file(cache_dir, artifact, name).resolve()
            size = src.stat().st_size
            if size != entry["size"]:
                raise SystemExit(f"size mismatch for {src}: got {size}, expected {entry['size']}")
            digest = sha256_file(src)
            if digest != entry["sha256"].lower():
                raise SystemExit(f"sha256 mismatch for {src}: got {digest}, expected {entry['sha256']}")
            dst = out_root / model_dir / name
            link_or_copy(src, dst)
            expected_paths.add(dst)
            total_bytes += size

    # Remove any stale files from previous runs.
    for path in sorted(out_root.rglob("*"), reverse=True):
        if path.is_file() or path.is_symlink():
            if path not in expected_paths:
                path.unlink()
        elif path.is_dir() and not any(path.iterdir()):
            path.rmdir()

    print(f"Staged {len(expected_paths) - 1} English model files ({total_bytes / (1024 * 1024):.1f} MiB) into {out_root}")


if __name__ == "__main__":
    main()
