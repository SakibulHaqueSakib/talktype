"""Stream FLEURS (CC-BY-4.0, google/fleurs on Hugging Face) audio into models/cache/fleurs-full/<lang>/<split>/.
dev and test are taken whole; train stops at TRAIN_MB of audio per language (disk budget ~10 GB for 5 languages).
usage: fetch_fleurs.py <lang> ..."""
import sys, tarfile, urllib.request, os, io, pathlib
import soundfile as sf
REV = "70bb2e84b976b7e960aa89f1c648e09c59f894dd"
TRAIN_MB = 2100
ROOT = pathlib.Path(__file__).resolve().parents[2] / "models/cache/fleurs-full"
for lang in sys.argv[1:]:
    for split in ("dev", "test", "train"):
        out = ROOT / lang / split; out.mkdir(parents=True, exist_ok=True)
        if (out / ".done").exists(): continue
        url = f"https://huggingface.co/datasets/google/fleurs/resolve/{REV}/data/{lang}/audio/{split}.tar.gz"
        budget = TRAIN_MB * 1e6 if split == "train" else float("inf"); used = 0
        with urllib.request.urlopen(url) as r, tarfile.open(fileobj=r, mode="r|gz") as t:
            for m in t:
                if not m.isfile() or not m.name.endswith(".wav"): continue
                f = t.extractfile(m); data = f.read()
                x, sr = sf.read(io.BytesIO(data), dtype="float32")  # the tar holds float WAVs: reading them as int16 squashes them to +-1 LSB
                assert sr == 16000
                sf.write(out / os.path.basename(m.name), x, sr, subtype="PCM_16")
                if abs(x).max() < 3e-4: print('skipped (silent in the source):', m.name, float(abs(x).max())); continue  # 3e-5 was the int16 bug
                used += len(x) * 2
                if used > budget: break
        (out / ".done").write_text(str(used)); print(lang, split, round(used / 32000 / 3600, 2), "h", flush=True)
