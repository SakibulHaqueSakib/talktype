#!/usr/bin/env python3
"""G11 on English FLEURS: sentence-end, comma and casing F1 of what dictation types.

Runs `talktype-dictate --transcribe` (the live pipeline, fed from files), aligns
its words to the reference transcripts and scores the mark after each word.
Casing is scored on correctly recognised words; "positive" means it has a capital.

Run after a release build: python3 core/talktype-desktop/tests/punct_f1.py [--punct en] [--no-vad]
(For all five languages, text only, see tools/bench/punct_g11.py.)
or score a saved --transcribe output: punct_f1.py --score <file.tsv>
"""
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
BIN = ROOT / "core/target/release/talktype-dictate"
FLEURS = ROOT / "models/cache/fleurs/en_us"
BARS = {"sentence end": 0.80, "comma": 0.55, "casing": 0.90}


def tokens(text):
    """(word, sentence end follows, comma follows, has a capital)"""
    out = []
    for raw in text.replace("’", "'").replace("-", " ").split():
        word = re.sub(r"[^\w']|_", "", raw).strip("'")
        tail = re.search(r"[^\w']*$", raw).group()
        end, comma = any(c in tail for c in ".?!"), "," in tail
        if word:
            out.append((word.lower(), end, comma, word != word.lower()))
        elif out:  # a mark standing alone belongs to the word before it
            w, e, c, cap = out[-1]
            out[-1] = (w, e or end, c or comma, cap)
    return out


def align(ref, hyp):
    """Minimum word-edit alignment as (ref token or None, hyp token or None)."""
    cost = [[i + j if not i or not j else 0 for j in range(len(hyp) + 1)] for i in range(len(ref) + 1)]
    for i in range(1, len(ref) + 1):
        for j in range(1, len(hyp) + 1):
            cost[i][j] = min(cost[i - 1][j - 1] + (ref[i - 1][0] != hyp[j - 1][0]),
                             cost[i - 1][j] + 1, cost[i][j - 1] + 1)
    pairs, i, j = [], len(ref), len(hyp)
    while i or j:
        if i and j and cost[i][j] == cost[i - 1][j - 1] + (ref[i - 1][0] != hyp[j - 1][0]):
            i, j = i - 1, j - 1
            pairs.append((ref[i], hyp[j]))
        elif i and cost[i][j] == cost[i - 1][j] + 1:
            i -= 1
            pairs.append((ref[i], None))
        else:
            j -= 1
            pairs.append((None, hyp[j]))
    return pairs[::-1], cost[-1][-1]


def score(references, hypotheses):
    counts = {name: [0, 0, 0] for name in BARS}  # true positive, false positive, false negative
    edits = words = 0
    for name, reference in references.items():
        ref, hyp = tokens(reference), tokens(hypotheses[name])
        pairs, distance = align(ref, hyp)
        edits, words = edits + distance, words + len(ref)
        for r, h in pairs:
            for label, field in (("sentence end", 1), ("comma", 2), ("casing", 3)):
                if label == "casing" and not (r and h and r[0] == h[0]):
                    continue
                want, got = bool(r and r[field]), bool(h and h[field])
                if want or got:
                    counts[label][0 if want and got else 1 if got else 2] += 1
    print(f"{len(references)} clips, {words} reference words, WER {edits / words:.2%}")
    for label, (tp, fp, fn) in counts.items():
        precision, recall = tp / max(tp + fp, 1), tp / max(tp + fn, 1)
        f1 = 2 * tp / max(2 * tp + fp + fn, 1)
        print(f"{label:12} F1 {f1:.3f}  precision {precision:.3f}  recall {recall:.3f}  "
              f"(tp {tp}, fp {fp}, fn {fn})  bar {BARS[label]:.2f} {'PASS' if f1 >= BARS[label] else 'FAIL'}")


if __name__ == "__main__":
    references = dict(line.split("\t")[:2] for line in
                      (FLEURS / "references.tsv").read_text(encoding="utf-8").splitlines())
    if sys.argv[1:2] == ["--score"]:
        output = Path(sys.argv[2]).read_text(encoding="utf-8")
    else:
        args = sys.argv[1:]
        punct = args[:2] if args[:1] == ["--punct"] else []
        output = subprocess.run(
            [BIN, *punct, "--transcribe", *args[len(punct):], *(str(FLEURS / name) for name in references)],
            capture_output=True, text=True, check=True).stdout
    score(references, dict(line.split("\t", 1) for line in output.splitlines()))
