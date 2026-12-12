"""Detector logic shared by training, evaluation and (mirrored in Rust) the engine.
A window is the last 16 embeddings (1.28 s of embeddings, each 80 ms apart). A score per embedding step; the detector
fires when K consecutive scores are >= THRESHOLD, then stays quiet for REFRACTORY steps."""
import numpy as np
WIN = 16; STEP_S = 0.08; STEP = 1280

def windows(emb):
    """[T,96] -> [T-15, 16, 96] views: window i ends at embedding i+15."""
    from numpy.lib.stride_tricks import sliding_window_view
    return sliding_window_view(emb, (WIN, emb.shape[1]))[:, 0] if len(emb) >= WIN else np.zeros((0, WIN, emb.shape[1]), emb.dtype)

def fires(scores, thr, k=2, refractory=25):
    """scores[i] belongs to the window ending at embedding i+15. Returns the embedding indices where it fires."""
    out, run, quiet = [], 0, 0
    for i, s in enumerate(scores):
        if quiet > 0: quiet -= 1; run = 0; continue
        run = run + 1 if s >= thr else 0
        if run >= k: out.append(i + WIN - 1); run = 0; quiet = refractory
    return out

def fire_sample(e):  # audio consumed when embedding e exists: its receptive field ends at (e+1)*1280
    return (e + 1) * STEP
