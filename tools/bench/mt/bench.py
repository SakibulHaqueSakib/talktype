#!/usr/bin/env python3
"""Run the offline CPU-0 Bergamot benchmark and print a Markdown report."""

import itertools
import json
import math
from pathlib import Path
import statistics
import subprocess
import tempfile


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
CLI = ROOT / "engines/bergamot/build/mt-bench"
CACHE = ROOT / "models/cache"
FLEURS = {
    "en": "en_us",
    "es": "es_419",
    "bn": "bn_in",
    "zh-Hans": "cmn_hans_cn",
    "yue": "yue_hant_hk",
}
MODEL_OPTIONS = """beam-size: 1
normalize: 1.0
word-penalty: 0
max-length-break: 128
mini-batch-words: 1024
workspace: 128
max-length-factor: 2.0
skip-cost: true
cpu-threads: 1
quiet: true
quiet-translation: true
gemm-precision: int8shiftAlphaAll
alignment: soft
ssplit-mode: sentence
"""


def model_configs(work):
    pairs = {}
    for row in (HERE / "models.tsv").read_text().splitlines():
        if row.startswith("#"):
            continue
        pair, _, _, name, _, _ = row.split("\t")
        path = CACHE / "mt" / pair / name
        if not path.is_file():
            raise FileNotFoundError(path)
        pairs.setdefault(pair, {})[name.split(".")[0]] = str(path)

    for pair, files in pairs.items():
        vocabs = [files["vocab"]] if "vocab" in files else [files["srcvocab"], files["trgvocab"]]
        if len(vocabs) == 1:
            vocabs *= 2
        (work / f"{pair}.yml").write_text(
            f"models: {json.dumps([files['model']])}\n"
            f"vocabs: {json.dumps(vocabs)}\n"
            f"shortlist: {json.dumps([files['lex'], 'false'])}\n"
            + MODEL_OPTIONS,
            encoding="utf-8",
        )


def run_cli(*args, texts):
    return subprocess.run(
        ["taskset", "-c", "0", str(CLI), *args],
        input="\n".join(texts) + "\n",
        capture_output=True,
        encoding="utf-8",
        check=True,
    ).stdout.splitlines()


def benchmark():
    corpus = {}
    for language, locale in FLEURS.items():
        with (CACHE / "fleurs" / locale / "references.tsv").open(encoding="utf-8") as file:
            corpus[language] = [line.rstrip("\n").split("\t", 1)[1] for line in itertools.islice(file, 50)]
        if len(corpus[language]) != 50 or any(not line.strip() for line in corpus[language]):
            raise ValueError(f"Expected 50 nonempty FLEURS references in {locale}")

    opencc = subprocess.run([CLI, "--opencc"], check=False).returncode == 0
    if opencc:
        corpus["zh-Hant"] = run_cli("--convert", "s2t.json", texts=corpus["zh-Hans"])
        print("OpenCC converted Mandarin FLEURS references to Traditional Chinese to supply zh-Hant inputs.")
        print("R-a applies HK-to-Traditional conversion and four colloquial substitutions on yue input.")
        print("For yue output, OpenCC converts the en→zh-Hant model output to the Hong Kong variant.")
    else:
        print("OpenCC unavailable. Skipping zh-Hant source probes and running Cantonese with the lexicon only.")
        print("Cantonese targets use the Traditional model's output directly. Hong Kong variants are unverified.")

    print("Each route ran in a fresh process on CPU 0 with one Bergamot worker and 50 FLEURS inputs.")
    print("Model setup includes file loading and construction. Cold first call includes lazy backend")
    print("initialization and one translation. The same first input is then measured again with caching disabled.")
    print("Latency uses the median and nearest-rank p95. RSS is process high-water memory in MiB.")
    print("\n| Direction | Legs | p50 ms | p95 ms | Model setup ms | Cold first call ms | Ready + first output ms | Peak RSS MiB |")
    print("|---|---|---:|---:|---:|---:|---:|---:|")

    examples = []
    with tempfile.TemporaryDirectory() as work_dir:
        work = Path(work_dir)
        model_configs(work)
        languages = ("en", "es", "bn", "zh-Hans", "zh-Hant", "yue")
        for source, target in itertools.permutations(languages, 2):
            if source not in corpus:
                continue
            model_source = "zh-Hant" if source == "yue" else source
            model_target = "zh-Hant" if target == "yue" else target
            path = [model_source, model_target] if "en" in (source, target) else [model_source, "en", model_target]
            configs = [str(work / f"{a}_{b}.yml") for a, b in zip(path, path[1:])]
            pre = ("yue" if opencc else "yue-raw") if source == "yue" else "-"
            post = "t2hk.json" if target == "yue" and opencc else "-"
            lines = run_cli(pre, post, *configs, texts=corpus[source])
            constructor, cold = map(float, lines[0].split("\t"))
            rss = int(lines[-1]) / 1024
            rows = [line.split("\t", 1) for line in lines[1:-1]]
            if len(rows) != 50 or any(not out.strip() for _, out in rows):
                raise ValueError(f"{source}→{target} produced an incomplete benchmark")
            times = sorted(float(t) for t, _ in rows)
            p95 = times[math.ceil(0.95 * len(times)) - 1]
            direction = f"{source}→{target}"
            print(
                f"| {direction} | {'→'.join(path)} | {statistics.median(times):.2f} | {p95:.2f} "
                f"| {constructor:.2f} | {cold:.2f} | {constructor + cold:.2f} | {rss:.1f} |",
                flush=True,
            )
            examples.append((direction, zip(corpus[source][:5], [out for _, out in rows[:5]])))

    for direction, samples in examples:
        print(f"\n### {direction}\n")
        for source, translated in samples:
            print(f"- {source} → {translated}")


if __name__ == "__main__":
    try:
        benchmark()
    except subprocess.CalledProcessError as error:
        raise SystemExit(f"{error}\n{error.stderr}") from error
