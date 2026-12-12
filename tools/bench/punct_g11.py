#!/usr/bin/env python3
"""G11 benchmark: text-only (FLEURS full test split, CC BY 4.0) or ASR-output
(--asr: 50 FLEURS clips per language through `talktype-dictate --transcribe`,
aligned to references). Each word is decided once, with 4 words of lookahead;
a Chinese character is a word.

Run after a release build:
  python3 tools/bench/punct_g11.py [--whole] [--punct en] [LOCALE...]
  python3 tools/bench/punct_g11.py --asr [LOCALE...]
--whole punctuates each sentence in one go: the model's ceiling, not what ships.
"""
import argparse
import csv
import io
import subprocess
import unicodedata
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "core/target/release/talktype-dictate"
CACHE = ROOT / "models/cache/fleurs-text"
FLEURS_AUDIO = ROOT / "models/cache/fleurs"
SOURCE = "https://huggingface.co/datasets/google/fleurs/resolve/70bb2e84b976b7e960aa89f1c648e09c59f894dd"
LANGUAGES = ("en_us", "es_419", "bn_in", "cmn_hans_cn", "yue_hant_hk")
ASR_FLAGS = {
    "en_us": ["--lang", "en"],
    "es_419": ["--lang", "es"],
    "bn_in": ["--lang", "bn"],
    "cmn_hans_cn": ["--lang", "zh", "--script", "hans"],
    "yue_hant_hk": ["--lang", "yue"],
}
CASED = ("en_us", "es_419")
SENTENCE_END = set(".?!।॥。？！．")
COMMA = set(",、，")
BARS = {"sentence end": 0.80, "comma": 0.55, "casing": 0.90}


def references(locale):
    path = CACHE / f"{locale}.tsv"
    if not path.is_file():
        CACHE.mkdir(parents=True, exist_ok=True)
        part = path.with_suffix(".part")
        subprocess.run(["curl", "-fL", "--retry", "3", "-sS", f"{SOURCE}/data/{locale}/test.tsv", "-o", part],
                       check=True)
        part.rename(path)
    rows = csv.reader(io.StringIO(path.read_text(encoding="utf-8")), delimiter="\t", quoting=csv.QUOTE_NONE)
    # Several speakers read the same sentence: score it once.
    return list(dict.fromkeys(row[2] for row in rows))


def is_han(c):
    return "㐀" <= c <= "鿿" or "豈" <= c <= "﫿" or "\U00020000" <= c <= "\U0003ffff"


def tokens(text):
    """[word, sentence end follows, comma follows, has a capital] per word; a
    Chinese character is a word."""
    text = text.replace("’", "'")
    out, word = [], ""

    def flush():
        nonlocal word
        if word:
            out.append([word.lower(), False, False, word != word.lower()])
            word = ""

    for i, c in enumerate(text):
        before, after = text[i - 1:i], text[i + 1:i + 2]
        if c == "." and before.isascii() and before.isalpha() and after.isascii() and after.isalpha():
            continue  # "U.S" is one word
        if is_han(c):
            flush()
            out.append([c, False, False, False])
        elif (unicodedata.category(c)[0] in "LMN" or c in "‌‍"
              or (c == "'" and word and after.isalpha())
              or (c in ".," and before.isdigit() and after.isdigit())):
            word += c
        else:
            flush()
            if out:  # a mark belongs to the word before it
                out[-1][1] |= c in SENTENCE_END
                out[-1][2] |= c in COMMA
    flush()
    return out


def run(locale, extra):
    refs = [t for t in map(tokens, references(locale)) if t]
    plain = "".join(" ".join(word[0] for word in ref) + "\n" for ref in refs)
    done = subprocess.run([BIN, *extra], input=plain, capture_output=True, text=True, check=True)
    lines = done.stdout.splitlines()
    assert len(lines) == len(refs)
    counts = {name: [0, 0, 0] for name in BARS}  # true positive, false positive, false negative
    for ref, line in zip(refs, lines):
        hyp = tokens(line)
        assert [w[0] for w in hyp] == [w[0] for w in ref], (line, ref)
        for want, got in zip(ref, hyp):
            for field, name in enumerate(BARS, 1):
                if want[field] or got[field]:
                    counts[name][0 if want[field] and got[field] else 1 if got[field] else 2] += 1
    print(f"{locale}: {len(refs)} sentences, {sum(map(len, refs))} words")
    for name, (tp, fp, fn) in counts.items():
        if name == "casing" and locale not in CASED:
            continue
        f1 = 2 * tp / max(2 * tp + fp + fn, 1)
        print(f"  {name:12} F1 {f1:.3f}  precision {tp / max(tp + fp, 1):.3f}  recall {tp / max(tp + fn, 1):.3f}  "
              f"(tp {tp}, fp {fp}, fn {fn})  bar {BARS[name]:.2f} {'PASS' if f1 >= BARS[name] else 'FAIL'}")
    print("  " + done.stderr.strip().replace("\n", "\n  "), flush=True)


def align(ref, hyp):
    """Minimum word-edit alignment as (ref token or None, hyp token or None)."""
    n, m = len(ref), len(hyp)
    cost = [[0] * (m + 1) for _ in range(n + 1)]
    for i in range(n + 1):
        cost[i][0] = i
    for j in range(m + 1):
        cost[0][j] = j
    for i in range(1, n + 1):
        ri = ref[i - 1][0]
        row, prev = cost[i], cost[i - 1]
        for j in range(1, m + 1):
            sub = prev[j - 1] + (ri != hyp[j - 1][0])
            ins = row[j - 1] + 1
            dele = prev[j] + 1
            row[j] = sub if sub <= ins and sub <= dele else (dele if dele <= ins else ins)
    pairs, i, j = [], n, m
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
    return pairs[::-1], cost[n][m]


def run_asr(locale, punct):
    fdir = FLEURS_AUDIO / locale
    refs = dict(
        line.split("\t", 1)
        for line in (fdir / "references.tsv").read_text(encoding="utf-8").splitlines()
    )
    flags = list(ASR_FLAGS[locale])
    if punct == "en" and locale == "en_us":
        flags += ["--punct", "en"]
    done = subprocess.run(
        [BIN, *flags, "--transcribe", *(str(fdir / name) for name in refs)],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    )
    hyps = dict(line.split("\t", 1) for line in done.stdout.splitlines())
    counts = {name: [0, 0, 0] for name in BARS}
    edits = words = 0
    for name, reference in refs.items():
        ref, hyp = tokens(reference), tokens(hyps.get(name, ""))
        pairs, dist = align(ref, hyp)
        edits += dist
        words += len(ref)
        for r, h in pairs:
            for field, label in enumerate(BARS, 1):
                if label == "casing" and not (r and h and r[0] == h[0]):
                    continue
                want, got = bool(r and r[field]), bool(h and h[field])
                if want or got:
                    counts[label][0 if want and got else 1 if got else 2] += 1
    unit = "CER" if locale in ("cmn_hans_cn", "yue_hant_hk") else "WER"
    print(f"{locale} (ASR): {len(refs)} clips, {words} ref units, {unit} {edits / max(words, 1):.2%}")
    for name, (tp, fp, fn) in counts.items():
        if name == "casing" and locale not in CASED:
            continue
        f1 = 2 * tp / max(2 * tp + fp + fn, 1)
        print(f"  {name:12} F1 {f1:.3f}  precision {tp / max(tp + fp, 1):.3f}  recall {tp / max(tp + fn, 1):.3f}  "
              f"(tp {tp}, fp {fp}, fn {fn})  bar {BARS[name]:.2f} {'PASS' if f1 >= BARS[name] else 'FAIL'}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--punct", choices=("47", "en"), default="47")
    parser.add_argument("--whole", action="store_true")
    parser.add_argument("--asr", action="store_true", help="score talktype-dictate --transcribe output on FLEURS clips")
    parser.add_argument("languages", nargs="*", metavar="LOCALE", help=", ".join(LANGUAGES))
    args = parser.parse_args()
    locales = args.languages or (LANGUAGES if args.punct == "47" else ("en_us",))
    if args.asr:
        for locale in locales:
            run_asr(locale, args.punct)
    else:
        extra = ["--punct", args.punct, "--punctuate", *(["--whole"] if args.whole else [])]
        for locale in locales:
            run(locale, extra)
