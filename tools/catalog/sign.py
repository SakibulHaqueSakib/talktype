#!/usr/bin/env python3
"""Sign the model catalogue with OpenSSL and the local Ed25519 development key."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
ENV = Path(os.environ.get("TALKTYPE_ENV", Path.home() / ".talktype-env"))

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--key", type=Path, default=ENV / "keys/catalog-dev.pem")
args = parser.parse_args()
catalogue = ROOT / "models/catalog.json"
canonical = json.dumps(
    json.loads(catalogue.read_bytes()), ensure_ascii=False, sort_keys=True,
    separators=(",", ":"), allow_nan=False,
).encode()
with tempfile.NamedTemporaryFile() as source:
    source.write(canonical)
    source.flush()
    signature = subprocess.check_output(
        ["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", str(args.key), "-in", source.name]
    )
catalogue.with_suffix(".sig").write_text(signature.hex() + "\n", encoding="ascii")
