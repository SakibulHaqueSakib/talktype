#!/usr/bin/env python3
"""Stack the overlay screenshots of each theme into one tall PNG: overlay-sheet-<theme>.png (pure Python)."""
import struct, sys, zlib
from pathlib import Path

D = Path(sys.argv[1])
STATES = ["listening", "committed", "command", "erased", "refused", "not-command", "no-command", "finishing", "loading", "rescue",
          "error-mic", "translation", "translation-bn", "translation-command", "translation-loading"]


def read(p):
    d = p.read_bytes(); i = 8; idat = b""
    while i < len(d):
        n = struct.unpack(">I", d[i:i + 4])[0]; t = d[i + 4:i + 8]
        if t == b"IHDR": w, h = struct.unpack(">II", d[i + 8:i + 16])
        if t == b"IDAT": idat += d[i + 8:i + 8 + n]
        i += 12 + n
    raw = zlib.decompress(idat)
    return w, [raw[y * (w * 3 + 1) + 1:(y + 1) * (w * 3 + 1)] for y in range(h)]


def write(p, w, rows):
    def ch(t, d): return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
    p.write_bytes(b"\x89PNG\r\n\x1a\n" + ch(b"IHDR", struct.pack(">IIBBBBB", w, len(rows), 8, 2, 0, 0, 0)) + ch(b"IDAT", zlib.compress(b"".join(b"\0" + r for r in rows))) + ch(b"IEND", b""))


for theme in ("light", "dark", "hc-light", "hc-dark"):
    rows, W = [], 0
    parts = [read(D / f"overlay-{s}-{theme}.png") for s in STATES if (D / f"overlay-{s}-{theme}.png").exists()]
    W = max(w for w, _ in parts)
    for w, r in parts:
        rows += [x + bytes(3 * (W - w)) for x in r]
    if rows:
        write(D / f"overlay-sheet-{theme}.png", W, rows)
        print("wrote", D / f"overlay-sheet-{theme}.png")
