"""Synthetic "Hey TalkType" positives and near-miss negatives with Kokoro-82M (Apache-2.0, 54 voices; v1.0 @ f3ff357).
Phonemes are written by hand per accent group and fed straight to Kokoro (no G2P, no espeak at run time); voices are also
blended (random convex mixes) to get far more than 54 speakers. Held-out voices are never used in training or in blends.
usage: gen_tts.py <kokoro_dir> <out_dir> <n_pos_train> <n_pos_test> <n_neg_train> <n_neg_test> [workers]"""
import sys, json, random, os, pathlib, multiprocessing as mp
import numpy as np, soundfile as sf
from scipy.signal import resample_poly

# voice -> accent group of the *voice's own language* (English phrase said by a speaker of that language)
GROUP = {"a": "en", "b": "en", "e": "es", "p": "es", "z": "zh", "h": "bn"}  # kokoro prefix letter -> group (Hindi voices stand in for Bengali)
HELD_OUT = {"af_nicole", "am_michael", "bf_emma", "bm_lewis", "ef_dora", "zf_xiaoyi", "zm_yunyang", "hf_beta", "hm_psi", "pm_alex"}
SKIP = {"ff_siwis", "if_sara", "im_nicola", "jf_alpha", "jf_gongitsune", "jf_nezumi", "jf_tebukuro", "jm_kumo"}  # fr/it/ja: no target accent
# accent variants of the phrase, in Kokoro's phoneme set (A=eɪ I=aɪ O=oʊ in its shorthand)
PHR = {
 "en": ["hˈA tˈɔktˌIp", "hˈA tˈɔk tˈIp", "hˈA tˈɔːk tˈIp", "hˈA tˈɑktˌIp", "hˈA tˈɔkˌtIp", "hˈɛ tˈɔk tˈaɪp"],
 "es": ["hˈei tˈoktˈaip", "xˈei tˈok tˈaip", "hˈei tˈɔk tˈaip", "xˈei tˈoktˈaip", "hˈei tˈɔktˌIp"],
 "zh": ["xˈei tʰˈɔktʰˈaipʰ", "hˈei tʰˈɔkɤ tʰˈaipʰɤ", "hˈei tʰˈɔk tʰˈaip", "xˈei tʰˈɔːk tʰˈaip"],
 "yue": ["hˈei tʰˈɔk tʰˈaip", "hˈei tʰˈɔːk tʰˈaip", "hˈɛi tʰˈɔk tˈaipʰ", "hˈei tˈɔk tˈaip"],
 "bn": ["hˈe ʈˈɔk ʈˈaip", "hˈei ʈˈɔk ʈˈaip", "hˈe ʈˈɔːk ʈˈaip", "hˈɛ ʈˈɔk ʈˈap", "hˈe tˈɔk tˈaip"],
}
NEAR = ["hˈA tˈɔk", "tˈAk tˈIp", "tˈɔktˌIp", "hˈA tˈIp", "hˈA tˈɔkɪŋ", "hˈA tˈIktˌɑk", "hˈA tˈAlɚ", "hˈA tˈɑktɚ", "ˈO kˈA tˈɔktˌIp",
        "hˈA tˈɔk tˈɪp", "hˈA mˈIk tˈIp", "hˈA kˈɔl tˈIp", "stˈɔp tˈɔktˌIp", "hˈA tˈɔktˌu", "hˈA tˈɔk tˈIm", "hˈA tˈɔk tˈɑp", "tˈɔk tˈu mˈi",
        "hˈA tˈeɪk tˈIp", "hˈA tˈɔkˌbæk", "hˈA jˈu", "hˈA ðˈɛɹ", "hˈA kˈʌmpjˌutɚ", "ˈO kˈA gˈuɡəl", "hˈA sˈIɹi", "ɐlˈɛksə", "dɪlˈiːt ðˈæt", "skɹˈætʃ ðˈæt",
        "ðɪs ɪz tˈɔk tˈaɪm", "ɪt wˈʌz ə hˈɛvi tˈIp", "hˈA wˈʌt tˈIm ɪz ɪt", "wˈi wˈɪl tˈɔk lˈeɪtɚ", "tˈeɪk ðˈæt tˈɑp"]
CMD = ["dəlˈit ðˈæt", "skɹˈætʃ ðˈæt", "ʌndˈu", "nˈu lˈIn", "stˈɑp lˈɪsənɪŋ", "dɪlˈit lˈæst wˈɚd"]  # context after the phrase (not used as label)

def voices_of(kdir):
    return sorted(p.stem for p in pathlib.Path(kdir, "voices").glob("*.pt") if p.stem not in SKIP)

_m = {}
def init(kdir):
    import torch; torch.set_num_threads(1)
    from kokoro import KModel
    _m["torch"] = torch
    _m["model"] = KModel(config=f"{kdir}/config.json", model=f"{kdir}/kokoro-v1_0.pth", repo_id="hexgrad/Kokoro-82M").eval()
    _m["voice"] = {v: torch.load(f"{kdir}/voices/{v}.pt", weights_only=True) for v in voices_of(kdir)}
    _m["vocab"] = set(json.load(open(f"{kdir}/config.json"))["vocab"])

def speak(ph, voices, weights, speed):
    t = _m["torch"]; ph = "".join(c for c in ph if c in _m["vocab"])
    ref = sum(w * _m["voice"][v][len(ph) - 1] for v, w in zip(voices, weights))
    with t.no_grad():
        a = _m["model"](ph, ref, speed)
    a = a.audio if hasattr(a, "audio") else a
    a = a.numpy()
    return resample_poly(a, 2, 3).astype(np.float32)  # 24k -> 16k

def job(a):
    kind, i, split, out, seed = a
    r = random.Random(seed)
    allv = list(_m["voice"]); held = [v for v in allv if v in HELD_OUT]; tr = [v for v in allv if v not in HELD_OUT]
    pool = held if split == "test" else tr
    if kind == "pos":
        v1 = r.choice(pool); grp = GROUP[v1[0]]
        if r.random() < 0.2: grp = r.choice(["en", "es", "zh", "bn"])  # a voice with a foreign accent mapping
        if grp == "zh" and r.random() < 0.4: grp = "yue"
        ph = r.choice(PHR[grp])
        if r.random() < 0.15: ph = ph.replace(" ", ", ", 1)
        vs = [v1] + ([r.choice(pool)] if r.random() < 0.5 else []); w = [1.0] if len(vs) == 1 else [(x := r.uniform(0.3, 0.7)), 1 - x]
        meta = dict(group=grp, voices=vs, w=w)
    else:
        vs = [r.choice(pool)]; w = [1.0]; ph = r.choice(NEAR); meta = dict(group="near", voices=vs, w=w)
    speed = r.uniform(0.8, 1.3)
    f = f"{out}/{split}/{kind}_{i:06d}.wav"
    if os.path.exists(f):  # resume: same seed, same choices, no need to synthesise again
        return dict(file=f, kind=kind, split=split, ph=ph, speed=speed, dur=sf.info(f).duration, **meta)
    try: x = speak(ph, vs, w, speed)
    except Exception as e: return None
    sf.write(f, x, 16000, subtype="PCM_16")
    return dict(file=f, kind=kind, split=split, ph=ph, speed=speed, dur=len(x) / 16000, **meta)

if __name__ == "__main__":
    kdir, out = sys.argv[1], sys.argv[2]; npt, npe, nnt, nne = map(int, sys.argv[3:7]); nw = int(sys.argv[7]) if len(sys.argv) > 7 else 16
    for s in ("train", "test"): pathlib.Path(out, s).mkdir(parents=True, exist_ok=True)
    jobs = [("pos", i, "train", out, 1000 + i) for i in range(npt)] + [("pos", i, "test", out, 500000 + i) for i in range(npe)] \
         + [("neg", i, "train", out, 900000 + i) for i in range(nnt)] + [("neg", i, "test", out, 700000 + i) for i in range(nne)]
    with mp.Pool(nw, init, (kdir,)) as p, open(f"{out}/meta.jsonl", "w") as f:
        for n, m in enumerate(p.imap_unordered(job, jobs, chunksize=8)):
            if m: f.write(json.dumps(m, ensure_ascii=False) + "\n")
            if n % 500 == 0: print(n, len(jobs), flush=True)
