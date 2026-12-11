#!/usr/bin/env python3
"""Draws the TalkType keycap mark [▮▮▍] (plan-ui §2, §3.3) as PNGs, no dependencies.
Writes src-tauri/icons/source.png (app icon source) and tray-*.png (tray states, plan-ui §4.2).
Run `cargo tauri icon src-tauri/icons/source.png` afterwards to make the platform icon set."""
import struct, sys, zlib
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "src-tauri" / "icons"
CHALK, GRAPHITE, BEVEL, VERMILION = (244, 243, 239), (23, 23, 21), (184, 180, 168), (184, 43, 20)
COBALT, AMBER, WHITE, GREY = (15, 94, 199), (146, 64, 14), (255, 255, 255), (138, 134, 124)


def rr(x, y, x0, y0, x1, y1, r):
    """Inside a rounded rectangle?"""
    cx, cy = min(max(x, x0 + r), x1 - r), min(max(y, y0 + r), y1 - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r


def shape(x, y, style):
    """Colour (r,g,b,a) of unit-square point (x,y), or None."""
    bars = [(0.24, 0.36, 0.34, 0.64), (0.40, 0.26, 0.50, 0.74)]
    caret = (0.62, 0.22, 0.70, 0.78)
    if style == "app":
        if rr(x, y, 0.06, 0.09, 0.94, 0.93, 0.15) and not rr(x, y, 0.06, 0.06, 0.94, 0.90, 0.15):
            return BEVEL + (255,)
        if rr(x, y, 0.06, 0.06, 0.94, 0.90, 0.15):
            if not rr(x, y, 0.09, 0.09, 0.91, 0.87, 0.12):
                return GRAPHITE + (255,)
            for b in bars:
                if rr(x, y, b[0], b[1], b[2], b[3], 0.05):
                    return GRAPHITE + (255,)
            if rr(x, y, *caret, 0.04):
                return VERMILION + (255,)
            return CHALK + (255,)
        return None
    fill, ink = {"idle": (None, GREY), "warning": (None, GREY), "listening": (VERMILION, WHITE), "command": (COBALT, WHITE)}[style]
    if style == "warning" and (x - 0.80) ** 2 + (y - 0.22) ** 2 <= 0.17 ** 2:
        return AMBER + (255,)
    if rr(x, y, 0.04, 0.12, 0.96, 0.88, 0.16):
        if fill is not None:
            if any(rr(x, y, b[0], b[1], b[2], b[3], 0.05) for b in bars) or rr(x, y, *caret, 0.04):
                return ink + (255,)
            if style == "listening" and (x - 0.84) ** 2 + (y - 0.26) ** 2 <= 0.07 ** 2:
                return WHITE + (255,)
            return fill + (255,)
        if not rr(x, y, 0.10, 0.18, 0.90, 0.82, 0.11):
            return ink + (255,)
        if any(rr(x, y, b[0], b[1], b[2], b[3], 0.05) for b in bars) or rr(x, y, *caret, 0.04):
            return ink + (255,)
    return None


def render(size, style, ss=3):
    rows = []
    for py in range(size):
        row = bytearray([0])
        for px in range(size):
            acc, n = [0, 0, 0, 0], 0
            for sy in range(ss):
                for sx in range(ss):
                    c = shape((px + (sx + .5) / ss) / size, (py + (sy + .5) / ss) / size, style)
                    n += 1
                    if c:
                        for i in range(3):
                            acc[i] += c[i]
                        acc[3] += 255
            a = acc[3] // n
            cnt = acc[3] // 255
            row += bytes([acc[0] // cnt, acc[1] // cnt, acc[2] // cnt, a]) if cnt else bytes(4)
        rows.append(bytes(row))
    raw = b"".join(rows)

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "source.png").write_bytes(render(512, "app", 2))
    for s in ("idle", "listening", "command", "warning"):
        (OUT / f"tray-{s}.png").write_bytes(render(32, s, 4))
    print("icons written to", OUT)
