"""Golden fixture for the Rust detector test: a composed clip (synthetic phrase in a noisy room, FLEURS-free so it is small),
the scores the Python reference gives, and where it fires. usage: make_golden.py <cache> <classifier.pt> <params.json> <out_dir> <width> <blocks>"""
import sys, json, glob, numpy as np, soundfile as sf, torch, onnxruntime as ort
sys.path.insert(0, __file__.rsplit("/", 1)[0])
import build_features as B, frontend as F
from detect import windows, fires, fire_sample
from oww_model import Model
cache, clf, params, out = sys.argv[1:5]; P = json.load(open(params))
m = Model(n_classes=1, input_shape=(16, 96), model_type="dnn", layer_dim=int(sys.argv[5]), n_blocks=int(sys.argv[6])).model; m.load_state_dict(torch.load(clf, weights_only=True)); m.eval()
meta = [json.loads(l) for l in open(f"{cache}/wake/tts/meta.jsonl")]
pick = [x for x in meta if x["kind"] == "pos" and x["split"] == "test" and x["group"] == "en"][3]
ctx = sorted(glob.glob(f"{cache}/fleurs-full/en_us/dev/*.wav"))[:20]
x, _ = sf.read(pick["file"], dtype="float32"); w, ps, pe = B.compose(B._R(77), B.trim(x), ctx)
w = np.concatenate([w, np.zeros(16000, np.float32)]); w16 = np.clip(w, -1, 1); sf.write(f"{out}/wake_clip.wav", w16, 16000, subtype="PCM_16")
w16 = sf.read(f"{out}/wake_clip.wav", dtype="float32")[0]          # exactly what the Rust test will read
w2, g = F.load_constants("/tmp/claude-1000/s/149345006021/scratchpad/hf/google-speech-embedding-pytorch/model.safetensors")
st = F.EmbedStream(w2, g, ort.InferenceSession("models/wake/embed.onnx"))
emb = st.push(w16)
with torch.no_grad(): sc = m(torch.from_numpy(np.ascontiguousarray(windows(emb))).float()).numpy().ravel()
f = [fire_sample(e) for e in fires(sc, P["threshold"], P["k"], P["refractory"])]
open(f"{out}/wake_clip.txt", "w").write(f"{len(w16)}\n{' '.join(map(str, f))}\n{' '.join(f'{float(s):.6f}' for s in sc)}\n")  # samples; fire samples; scores
print(len(w16), len(emb), f, pe, "max score", sc.max())
