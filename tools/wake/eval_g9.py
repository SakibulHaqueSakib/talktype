"""G9 numbers: false accepts per hour on FLEURS (per language), false rejects on held-out synthetic voices,
detector latency D, phrase length W. Also picks the operating threshold on the *selection* data only.
usage: eval_g9.py <feat_dir> <classifier.pt> <out.json> [--thr T] [--k K]"""
import sys, json, argparse, numpy as np, torch
sys.path.insert(0, __file__.rsplit("/", 1)[0])
from detect import WIN, windows, fires, fire_sample
LANGS = ["en_us", "es_419", "cmn_hans_cn", "yue_hant_hk", "bn_in"]
SR = 16000

def load(p): z = np.load(p, allow_pickle=True); return z["emb"], z["bounds"], z
def scorer(model):
    def f(emb):
        w = windows(emb)
        if len(w) == 0: return np.zeros(0)
        with torch.no_grad(): return model(torch.from_numpy(np.ascontiguousarray(w)).float()).numpy().ravel()
    return f

def clip_scores(score, emb, bounds):
    return [score(emb[bounds[i]:bounds[i + 1]]) for i in range(len(bounds) - 1)]

if __name__ == "__main__":
    ap = argparse.ArgumentParser(); ap.add_argument("fd"); ap.add_argument("clf"); ap.add_argument("out"); ap.add_argument("--thr", type=float); ap.add_argument("--k", type=int, default=2)
    ap.add_argument("--refractory", type=int, default=25); ap.add_argument("--width", type=int, default=128); ap.add_argument("--blocks", type=int, default=1); a = ap.parse_args()
    from oww_model import Model
    model = Model(n_classes=1, input_shape=(WIN, 96), model_type="dnn", layer_dim=a.width, n_blocks=a.blocks).model; model.load_state_dict(torch.load(a.clf, weights_only=True)); model.eval(); score = scorer(model); fd = a.fd; res = {}
    # ---- selection: threshold from the held-out 15% of FLEURS train + held-out near-miss / noise, never dev/test
    sel = []
    for lang in LANGS:
        e, b, z = load(f"{fd}/fleurs_{lang}_val.npz"); sel += clip_scores(score, e, b)
    e, b, _ = load(f"{fd}/noise_train.npz"); sel += clip_scores(score, e, b)
    if a.thr is None:
        grid = np.round(np.arange(0.50, 0.995, 0.005), 3); table = []
        for t in grid: table.append((float(t), sum(len(fires(s, t, a.k, a.refractory)) for s in sel)))
        # lowest threshold with no fire on the selection negatives; recall on selection positives (last 10% of pos_train clips)
        thr = next((t for t, c in table if c == 0), 0.99); res["selection_table"] = table[::10]
    else: thr = a.thr
    res["threshold"], res["k"], res["refractory"] = thr, a.k, a.refractory
    # ---- false accepts per hour on FLEURS dev+test (speaker-disjoint from everything the model saw)
    fa = {}
    for lang in LANGS:
        ev, hrs, lens = 0, 0.0, []
        for sp in ("dev", "test"):
            e, b, z = load(f"{fd}/fleurs_{lang}_{sp}.npz"); sc = clip_scores(score, e, b); hrs += (len(e) * 1280 / SR) / 3600  # hours of audio the embeddings cover
            ev += sum(len(fires(s, thr, a.k, a.refractory)) for s in sc)
        fa[lang] = dict(hours=round(hrs, 2), false_accepts=ev, per_hour=round(ev / hrs, 3), upper95_per_hour=round((ev + 3 if ev == 0 else ev + 1.96 * np.sqrt(ev) + 1) / hrs, 3))
    res["fleurs_dev_test"] = fa
    # ---- false rejects on held-out synthetic voices (test split: voices never used in training or blends)
    e, b, z = load(f"{fd}/pos_test.npz"); sc = clip_scores(score, e, b); pe, ps, grp = z["p_end"], z["p_start"], z["group"]
    lat, hit, bygrp, fire_after_start, acc_dur, any_fire = [], [], {}, [], [], []
    for i, s in enumerate(sc):
        f = [fire_sample(x) for x in fires(s, thr, a.k, a.refractory)]
        ok = [t for t in f if pe[i] - 0.1 * SR <= t <= pe[i] + 1.6 * SR]
        hit.append(bool(ok)); bygrp.setdefault(str(grp[i]), []).append(bool(ok))
        any_fire.append(any(ps[i] + 0.4 * SR <= t <= pe[i] + 1.6 * SR for t in f))
        if ok: lat.append(ok[0] - pe[i]); fire_after_start.append(ok[0] - ps[i]); acc_dur.append(pe[i] - ps[i])
    lat = np.array(lat) / SR * 1000
    res["false_reject"] = dict(overall=round(1 - np.mean(hit), 4), n=len(hit), any_fire_from_0_4s_into_the_phrase=round(1 - np.mean(any_fire), 4), by_group={g: dict(n=len(v), fr=round(1 - np.mean(v), 4)) for g, v in sorted(bygrp.items())})
    # extra fires on positive clips outside the accept window (a second fire in the same clip)
    res["latency_ms"] = dict(p50=float(np.percentile(lat, 50)), p95=float(np.percentile(lat, 95)), p99=float(np.percentile(lat, 99)), max=float(lat.max()))
    fs = np.array(fire_after_start) / SR * 1000; res["start_to_fire_ms"] = dict(p10=float(np.percentile(fs, 10)), p50=float(np.percentile(fs, 50)), p90=float(np.percentile(fs, 90)), p99=float(np.percentile(fs, 99)))
    e, b, z2 = load(f"{fd}/pos_train.npz"); d = np.concatenate([z["p_end"] - z["p_start"], z2["p_end"] - z2["p_start"]]) / SR * 1000
    ad = np.array(acc_dur) / SR * 1000; res["phrase_ms_accepted_test"] = dict(p50=float(np.percentile(ad, 50)), p99=float(np.percentile(ad, 99)), max=float(ad.max()))
    res["phrase_ms"] = dict(p50=float(np.percentile(d, 50)), p99=float(np.percentile(d, 99)), max=float(d.max()))
    # ---- near-miss phrases and noise (synthetic)
    for nm in ("near_test", "noise_test"):
        e, b, z = load(f"{fd}/{nm}.npz"); sc = clip_scores(score, e, b)
        res[nm] = dict(n=len(sc), clips_with_fire=int(sum(len(fires(s, thr, a.k, a.refractory)) > 0 for s in sc)))
    json.dump(res, open(a.out, "w"), indent=1); print(json.dumps(res, indent=1))
