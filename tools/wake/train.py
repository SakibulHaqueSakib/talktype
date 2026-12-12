"""Train the "Hey TalkType" classifier on embeddings with openWakeWord's training code (vendored `Model`, Apache-2.0).
usage: train.py <feat_dir> <out_dir> [steps]"""
import sys, os, time, json, numpy as np, torch
sys.path.insert(0, __file__.rsplit("/", 1)[0])
from oww_model import Model
from detect import WIN, windows

LANGS = ["en_us", "es_419", "cmn_hans_cn", "yue_hant_hk", "bn_in"]
STEP_POS_BEFORE, STEP_POS_AFTER = 1, 3     # windows whose end is within [-0.08, +0.24] s of the phrase end (in embedding steps) are positive
IGNORE_AFTER = 8                           # then ~0.4 s of "still the phrase tail": left out

def load(p): z = np.load(p); return z["emb"], z["bounds"], z

def clip_windows(emb_off, bounds, p_end=None):
    """window end indices (global) and labels for each clip. label 1 / 0 / -1 (ignored)."""
    ends, labs = [], []
    for c in range(len(bounds) - 1):
        a, b = bounds[c], bounds[c + 1]
        e = np.arange(a + WIN - 1, b)
        lab = np.zeros(len(e), np.int8)
        if p_end is not None:
            pe = (p_end[c]) / 1280.0    # phrase end in embedding steps (embedding j has receptive-field end (j+1)*1280)
            rel = (e - a + 1) - pe
            lab[(rel >= -STEP_POS_BEFORE) & (rel <= STEP_POS_AFTER)] = 1
            lab[(rel > STEP_POS_AFTER) & (rel <= IGNORE_AFTER)] = -1
            lab[(rel < -STEP_POS_BEFORE) & (rel >= -3)] = -1
        ends.append(e + 0); labs.append(lab)
    return np.concatenate(ends), np.concatenate(labs)

class Pool:
    def __init__(self): self.emb, self.parts = [], {}; self.n = 0
    def add(self, name, emb, ends, labs):
        self.parts.setdefault(name, []).append((ends + self.n, labs)); self.emb.append(emb); self.n += len(emb)
    def finish(self):
        self.E = torch.from_numpy(np.concatenate(self.emb)); self.idx = {}
        for k, v in self.parts.items(): self.idx[k] = (np.concatenate([a for a, _ in v]), np.concatenate([b for _, b in v]))
    def batch(self, ends):
        ix = torch.from_numpy(ends[:, None] - (WIN - 1) + np.arange(WIN)[None]); return self.E[ix].float()

def make_pool(fd, include_val=False):
    P = Pool()
    e, b, z = load(f"{fd}/pos_train.npz"); n_clip = len(b) - 1; hold = n_clip - n_clip // 10   # last 10% of clips: selection validation
    cut = b[hold]
    tr_ends, tr_labs = clip_windows(0, b[: hold + 1], z["p_end"][:hold]); P.add("posclip", e[:cut], tr_ends, tr_labs)
    va_ends, va_labs = clip_windows(0, b[hold:] - cut, z["p_end"][hold:]); P.add("posclip_val", e[cut:], va_ends, va_labs)
    for k in range(1, 9):   # more augmentation passes over the same training clips (never the held-out last 10%)
        if not os.path.exists(f"{fd}/pos_train_p{k}.npz"): break
        e2, b2, z2 = load(f"{fd}/pos_train_p{k}.npz"); a, c = clip_windows(0, b2[: hold + 1], z2["p_end"][:hold]); P.add("posclip", e2[: b2[hold]], a, c)
    e, b, z = load(f"{fd}/near_train.npz"); h = (len(b) - 1) - (len(b) - 1) // 10
    for k in range(1, 9):
        if not os.path.exists(f"{fd}/near_train_p{k}.npz"): break
        e2, b2, _ = load(f"{fd}/near_train_p{k}.npz"); a, c = clip_windows(0, b2[: h + 1]); P.add("near", e2[: b2[h]], a, c)
    en, ln = clip_windows(0, b[: h + 1]); P.add("near", e[: b[h]], en, ln); en, ln = clip_windows(0, b[h:] - b[h]); P.add("near_val", e[b[h]:], en, ln)
    e, b, z = load(f"{fd}/noise_train.npz"); en, ln = clip_windows(0, b); P.add("noise", e, en, ln)
    for lang in LANGS:
        for nm, key in (("train", "fl"), ("train_aug", "fl_aug"), ("val", "fl_val")):
            e, b, z = load(f"{fd}/fleurs_{lang}_{nm}.npz"); en, ln = clip_windows(0, b); P.add(key, e, en, ln); P.hours = getattr(P, "hours", {}); P.hours[f"{lang}_{nm}"] = float(z["hours"])
    P.finish(); return P

def sampler(P, steps, bs=512, seed=0):
    rng = np.random.default_rng(seed)
    pos = P.idx["posclip"][0][P.idx["posclip"][1] == 1]
    negs = {"posclip": P.idx["posclip"][0][P.idx["posclip"][1] == 0], "near": P.idx["near"][0], "noise": P.idx["noise"][0], "fl": P.idx["fl"][0], "fl_aug": P.idx["fl_aug"][0]}
    mix = {"posclip": .10, "near": .12, "noise": .03, "fl": .30, "fl_aug": .15}      # remaining .30 are positives
    counts = {k: int(bs * v) for k, v in mix.items()}; npos = bs - sum(counts.values())
    for _ in range(steps):
        sel = [rng.choice(pos, npos)] + [rng.choice(negs[k], n) for k, n in counts.items()]
        y = np.concatenate([np.ones(npos), np.zeros(sum(counts.values()))]).astype(np.float32)
        yield P.batch(np.concatenate(sel)), torch.from_numpy(y)

def val_sets(P):
    # selection validation: balanced batch (positives + negatives from held-out clips) and FLEURS-val negatives
    ends_p, labs_p = P.idx["posclip_val"]; pos = ends_p[labs_p == 1]; neg = np.concatenate([ends_p[labs_p == 0], P.idx["near_val"][0]])
    rng = np.random.default_rng(1); neg = rng.choice(neg, len(pos)); ends = np.concatenate([pos, neg]); y = torch.from_numpy(np.concatenate([np.ones(len(pos)), np.zeros(len(neg))]).astype(np.float32))
    X_val = [(P.batch(ends), y)]
    fl = P.idx["fl_val"][0]; fp = [(P.batch(fl[i:i + 8192]), torch.zeros(len(fl[i:i + 8192]))) for i in range(0, len(fl), 8192)]
    hrs = sum(v for k, v in P.hours.items() if k.endswith("_val")); return X_val, fp, hrs

if __name__ == "__main__":
    fd, out = sys.argv[1], sys.argv[2]; steps = int(sys.argv[3]) if len(sys.argv) > 3 else 30000; width = int(sys.argv[4]) if len(sys.argv) > 4 else 128; blocks = int(sys.argv[5]) if len(sys.argv) > 5 else 1
    torch.set_num_threads(8); torch.manual_seed(0)
    P = make_pool(fd); X_val, fp_val, val_hrs = val_sets(P)
    print("pool windows:", {k: len(v[0]) for k, v in P.idx.items()}, "positives", int((P.idx["posclip"][1] == 1).sum()), "val hours", round(val_hrs, 2), flush=True)
    m = Model(n_classes=1, input_shape=(WIN, 96), model_type="dnn", layer_dim=width, n_blocks=blocks)
    t0 = time.time(); w_max = 1000; hist = {}
    # openWakeWord's three-sequence schedule (Model.auto_train), with the real validation-set hours instead of its hard-coded 11.3
    lr = 1e-4; s = steps
    for seq, (st, lr_, wmax) in enumerate([(s, lr, w_max), (s // 10, lr / 10, w_max * 2), (s // 10, lr / 100, w_max * 4)]):
        w = np.linspace(1, wmax, st).tolist(); vs = np.linspace(st - int(st * .25), st, 20).astype(np.int64) if seq == 0 else np.linspace(1, st, 20).astype(np.int64)
        m.train_model(X=sampler(P, st, seed=seq), X_val=X_val, false_positive_val_data=fp_val, max_steps=st, negative_weight_schedule=w,
                      val_steps=vs, warmup_steps=st // 5, hold_steps=st // 3, lr=lr_, val_set_hrs=val_hrs)
        print("seq", seq, "done", round(time.time() - t0), "s; best fp/h", m.best_val_fp, flush=True)
    acc90, rec90, fp10 = np.percentile(m.history["val_accuracy"], 90), np.percentile(m.history["val_recall"], 90), np.percentile(m.history["val_fp_per_hr"], 10)
    keep = [mm for mm, sc in zip(m.best_models, m.best_model_scores) if sc["val_accuracy"] >= acc90 and sc["val_recall"] >= rec90 and sc["val_fp_per_hr"] <= fp10]
    final = m.average_models(models=keep) if keep else m.model
    print("merged", len(keep), "of", len(m.best_models), "checkpoints", flush=True)
    import os; os.makedirs(out, exist_ok=True)
    final.eval().cpu(); torch.save(final.state_dict(), f"{out}/classifier.pt")  # keys layer1.*, layernorm1.*, blocks.N.*, last_layer.*
    torch.onnx.export(final, torch.zeros(1, WIN, 96), f"{out}/classifier.onnx", input_names=["emb"], output_names=["score"], opset_version=17, dynamo=False)
    json.dump({"train_seconds": time.time() - t0, "steps": steps, "val_hours": val_hrs, "checkpoints_merged": len(keep), "width": width, "blocks": blocks}, open(f"{out}/train.json", "w"))
