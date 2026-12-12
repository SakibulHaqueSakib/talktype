"""Compose augmented clips and turn them into 96-d embeddings (Google speech embedding, 80 ms hop).
Everything here is synthetic or FLEURS; no real-world noise corpus is used (see README).
usage: build_features.py <cache> <hf_pytorch_dir> <workers>      (cache = models/cache)"""
import sys, glob, json, os, random, pathlib, multiprocessing as mp
import numpy as np, soundfile as sf, scipy.signal as ss

SR = 16000
LANGS = ["en_us", "es_419", "cmn_hans_cn", "yue_hant_hk", "bn_in"]
_g = {}

def init(src):
    import torch; torch.set_num_threads(1)
    from naptrap.google import GoogleSpeechEmbedding
    _g["m"] = GoogleSpeechEmbedding.from_pretrained(src); _g["t"] = torch

def embed(x):
    t = _g["t"]
    with t.inference_mode():
        return _g["m"].encode_log_mel(_g["m"].log_mel(t.from_numpy(x.astype(np.float32)))).numpy().astype(np.float16)

# ---------- augmentation (no external noise/RIR corpora: synthetic only) ----------
def trim(x, db=-38):
    e = np.sqrt(np.convolve(x * x, np.ones(160) / 160, "same")); idx = np.where(e > e.max() * 10 ** (db / 20))[0]
    return x[max(idx[0] - 480, 0): idx[-1] + 480] if len(idx) else x

def colored(r, n, kind):
    w = r.standard_normal(n + 1000)
    if kind == "pink": w = ss.lfilter([0.049922035, -0.095993537, 0.050612699, -0.004408786], [1, -2.494956002, 2.017265875, -0.522189400], w)
    elif kind == "brown": w = np.cumsum(w); w -= np.convolve(w, np.ones(800) / 800, "same")
    elif kind == "hum":
        t = np.arange(n + 1000) / SR; f = r.choice([50, 60]); w = sum(np.sin(2 * np.pi * f * k * t + r.uniform(0, 6)) / k for k in (1, 2, 3)) + .3 * w
    elif kind == "click":
        w = np.zeros(n + 1000); w[r.integers(0, n + 1000, max(1, n // 8000))] = r.standard_normal(max(1, n // 8000)) * 8; w = ss.lfilter([1], [1, -.9], w) + .02 * r.standard_normal(n + 1000)
    return (w[500:500 + n] / (np.std(w[500:500 + n]) + 1e-9)).astype(np.float32)

def rir(r, rt60):
    n = int(SR * max(rt60, .05) * 1.2); t = np.arange(n) / SR
    h = r.standard_normal(n) * 10 ** (-3 * t / rt60); h[0] = 1.0 + 3 * r.random()  # direct path
    return (h / np.abs(h).max()).astype(np.float32)

def power(x): return float(np.mean(x * x)) + 1e-12

def ctx_speech(r, files, n):
    f = r.choice(files); x, _ = sf.read(f, dtype="float32")
    if len(x) < n: x = np.pad(x, (0, n - len(x)))
    s = r.integers(0, len(x) - n + 1); y = x[s:s + n].copy(); return y

def background(r, n, files):
    k = r.choice(["white", "pink", "brown", "hum", "click", "babble"])
    if k == "babble":
        b = sum(ctx_speech(r, files, n) for _ in range(r.integers(2, 5)))
        return b.astype(np.float32)
    return colored(r, n, k)

def compose(r, phrase, files, speech_gain_db=None):
    """[lead][phrase][tail] with room, band-limit, speed, background noise. Returns wave, p_start, p_end (samples)."""
    if phrase is not None:
        s = r.uniform(.9, 1.1); phrase = ss.resample_poly(phrase, 1000, int(1000 * s)).astype(np.float32) if abs(s - 1) > .01 else phrase
        if r.random() < .5: phrase = ss.fftconvolve(phrase, rir(r, r.uniform(.1, .8)))[:len(phrase) + 8000]; phrase = trim(phrase)
        if r.random() < .15: b, a = ss.butter(4, r.uniform(3000, 6000) / (SR / 2)); phrase = ss.lfilter(b, a, phrase).astype(np.float32)
        phrase = phrase / (np.abs(phrase).max() + 1e-9) * 10 ** (r.uniform(-14, -2) / 20)
    ref = power(phrase) if phrase is not None else 10 ** (r.uniform(-30, -15) / 10) * .1
    lead = int(SR * r.uniform(1.3, 3.0)); tail = int(SR * r.uniform(.7, 2.0))
    def fill(n):
        if r.random() < .45:
            c = ctx_speech(r, files, n); c *= np.sqrt(ref / power(c)) * 10 ** (r.uniform(-6, 3) / 20); return c
        return np.zeros(n, np.float32)
    parts = [fill(lead)] + ([phrase] if phrase is not None else []) + [fill(tail)]
    w = np.concatenate(parts).astype(np.float32); ps, pe = (lead, lead + len(phrase)) if phrase is not None else (0, 0)
    if r.random() < .3: w = ss.fftconvolve(w, rir(r, r.uniform(.1, .6)))[:len(w)].astype(np.float32)  # whole scene in the room
    if r.random() < .85:
        snr = r.uniform(3, 35); bg = background(r, len(w), files); w = w + bg * np.sqrt(ref / power(bg)) * 10 ** (-snr / 20)
    return np.clip(w, -1, 1).astype(np.float32), ps, pe

# ---------- jobs ----------
def job_tts(a):
    f, seed, files, rep = a
    x, _ = sf.read(f, dtype="float32"); x = trim(x)
    w, ps, pe = compose(_R(seed), x, files)
    return embed(w), ps, pe

class _R:  # numpy Generator with python-random-like helpers
    def __init__(s, seed): s.g = np.random.default_rng(seed)
    def random(s): return float(s.g.random())
    def uniform(s, a, b): return float(s.g.uniform(a, b))
    def choice(s, x): return x[int(s.g.integers(len(x)))]
    def integers(s, a, b=None, size=None): return s.g.integers(a, b, size)
    def standard_normal(s, n): return s.g.standard_normal(n)

def job_noise(a):
    seed, files = a; r = _R(seed)
    w, _, _ = compose(r, None, files); n = int(SR * r.uniform(4, 8)); w = np.pad(w, (0, max(0, n - len(w))))[:n]
    return embed(w), 0, 0

def job_fleurs(a):
    f, seed, aug, files = a
    x, _ = sf.read(f, dtype="float32")
    if aug:
        r = _R(seed); s = r.uniform(.9, 1.1); x = ss.resample_poly(x, 1000, int(1000 * s)).astype(np.float32)
        if r.random() < .4: x = ss.fftconvolve(x, rir(r, r.uniform(.1, .7)))[:len(x)].astype(np.float32)
        ref = power(x); bg = background(r, len(x), files); x = (x + bg * np.sqrt(ref / power(bg)) * 10 ** (-r.uniform(3, 30) / 20)).astype(np.float32)
        x = np.clip(x, -1, 1)
    return embed(x), len(x) / SR

def pack(rows, path, extra=None):
    embs = [r[0] for r in rows]; b = np.cumsum([0] + [len(e) for e in embs])
    np.savez(path, emb=np.concatenate(embs), bounds=b, **(extra or {}))

if __name__ == "__main__":
    cache, src, nw = pathlib.Path(sys.argv[1]), sys.argv[2], int(sys.argv[3]); out = cache / "wake/feat"; out.mkdir(parents=True, exist_ok=True)
    meta = [json.loads(l) for l in open(cache / "wake/tts/meta.jsonl")]
    files = {sp: sorted(glob.glob(str(cache / f"fleurs-full/*/{sp}/*.wav"))) for sp in ("train", "dev", "test")}
    # FLEURS split: train 85% -> training negatives, 15% -> selection validation (by utterance); dev+test -> final report only
    rng = random.Random(1); tr = files["train"][:]; rng.shuffle(tr); cut = int(len(tr) * .85); fl_train, fl_val = tr[:cut], tr[cut:]
    with mp.Pool(nw, init, (src,)) as p:
        for kind, split in (("pos", "train"), ("pos", "test"), ("neg", "train"), ("neg", "test")):
            ms = [m for m in meta if m["kind"] == kind and m["split"] == split]
            ctx = fl_train if split == "train" else files["dev"]
            rows = p.map(job_tts, [(m["file"], 10_000_000 + i + (0 if split == "train" else 5_000_000), ctx, 0) for i, m in enumerate(ms)], chunksize=16)
            tag = {"pos": "pos", "neg": "near"}[kind] + "_" + split
            pack(rows, out / f"{tag}.npz", dict(p_start=[r[1] for r in rows], p_end=[r[2] for r in rows], group=[m["group"] for m in ms],
                                                ph=[m["ph"] for m in ms], dur=[m["dur"] for m in ms]))
            print(tag, len(rows), flush=True)
        rows = p.map(job_noise, [(20_000_000 + i, fl_train) for i in range(800)], chunksize=16); pack(rows, out / "noise_train.npz"); print("noise", flush=True)
        rows = p.map(job_noise, [(30_000_000 + i, files["dev"]) for i in range(100)], chunksize=16); pack(rows, out / "noise_test.npz")
        for lang in LANGS:
            for name, fl, aug in ((f"train", [f for f in fl_train if f"/{lang}/" in f], 0), (f"train_aug", [f for f in fl_train if f"/{lang}/" in f], 1),
                                  (f"val", [f for f in fl_val if f"/{lang}/" in f], 0), (f"dev", [f for f in files["dev"] if f"/{lang}/" in f], 0),
                                  (f"test", [f for f in files["test"] if f"/{lang}/" in f], 0)):
                rows = p.map(job_fleurs, [(f, 40_000_000 + i, aug, fl_train) for i, f in enumerate(fl)], chunksize=8)
                pack(rows, out / f"fleurs_{lang}_{name}.npz", dict(hours=sum(r[1] for r in rows) / 3600)); print(lang, name, len(rows), round(sum(r[1] for r in rows) / 3600, 2), "h", flush=True)
