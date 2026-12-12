"""Synthetic spoken clips for the live check (core/talktype-desktop/tests/live_x11.py --only-wake):
"Hey TalkType, <command>" in one held-out voice (Kokoro). usage: make_live_clip.py <kokoro_dir> <out_dir>"""
import sys, numpy as np, soundfile as sf
sys.path.insert(0, __file__.rsplit("/", 1)[0])
import gen_tts as G
G.init(sys.argv[1]); out = sys.argv[2]
CLIPS = {"hey_delete_that": "dəlˈit ðˈæt", "hey_scratch_that": "skɹˈætʃ ðˈæt", "hey_banana": "bənˈænə splˈɪt", "hey_nothing": ""}
for voice in ("am_michael", "bf_emma"):
    for name, cmd in CLIPS.items():
        a = G.speak("hˈA tˈɔktˌIp", [voice], [1.0], 1.0); gap = np.zeros(int(16000 * 0.35), np.float32)
        x = np.concatenate([np.zeros(16000, np.float32), G.trim(a) if hasattr(G, "trim") else a] + ([gap, G.speak(cmd, [voice], [1.0], 1.0)] if cmd else []) + [np.zeros(16000 * 2, np.float32)])
        sf.write(f"{out}/{voice}_{name}.wav", x / (np.abs(x).max() + 1e-9) * 0.5, 16000, subtype="PCM_16")
print("ok")
