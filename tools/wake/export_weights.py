"""Pack the front end and classifier for the Rust detector (core/talktype-engine/src/wake.rs).
usage: export_weights.py <google_safetensors> <classifier.pt|-> <params.json|-> <out.bin>
Container: b"TTWAKE1\\0", u32 count, then per tensor: u8 name length, name, u8 ndim, u32 dims, f32 little-endian data.
BatchNorm (inference) is stored as per-channel scale/shift (eps 0.001, as in the original graph)."""
import sys, json, struct, numpy as np, torch
from safetensors.numpy import load_file

def pack(t, path):
    with open(path, "wb") as f:
        f.write(b"TTWAKE1\0" + struct.pack("<I", len(t)))
        for k, v in t.items():
            v = np.ascontiguousarray(v, dtype="<f4"); n = k.encode()
            f.write(struct.pack("<B", len(n)) + n + struct.pack("<B", v.ndim) + b"".join(struct.pack("<I", d) for d in v.shape) + v.tobytes())

def google(path):
    st = load_file(path); t = {"window": st["window"], "mel": st["mel_matrix"], "initial": st["initial.weight"]}
    def bn(i):
        s = st[f"norms.{i}.weight"] / np.sqrt(st[f"norms.{i}.running_var"] + 1e-3)
        return s, st[f"norms.{i}.bias"] - st[f"norms.{i}.running_mean"] * s
    t["bn0.scale"], t["bn0.shift"] = bn(0)
    for i in range(18):
        t[f"conv{i}"] = st[f"convs.{i}.weight"]; t[f"bn{i + 1}.scale"], t[f"bn{i + 1}.shift"] = bn(i + 1)
    t["output"] = st["output.weight"]; return t

if __name__ == "__main__":
    t = google(sys.argv[1])
    if sys.argv[2] != "-":
        for k, v in torch.load(sys.argv[2], weights_only=True).items(): t["clf.model." + k] = v.detach().numpy()
    if sys.argv[3] != "-": p = json.load(open(sys.argv[3])); t["params"] = np.array([p["threshold"], p["k"], p["refractory"], p["W_ms"], p["D_ms"], p["pre_ms"]], np.float32)
    pack(t, sys.argv[4]); print(len(t), "tensors")
