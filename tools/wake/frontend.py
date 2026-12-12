"""Streaming front end for the wake word: mel + Google speech-embedding network.

Matches the contract of the androiddrew conversion of Google's speech_embedding/1:
16 kHz mono, 400-sample Hann window, hop 160, 512-point FFT magnitude, 32 mel bins,
log(mel + 0.001); the network turns 76 mel frames into one 96-d embedding, and a new
embedding is due every 8 mel frames (1280 samples = 80 ms).
Whole-clip features left-pad the audio with 11,120 zeros; a stream starts the same way.
"""
import numpy as np
from safetensors.numpy import load_file

HOP, WIN, NFFT, SR = 160, 400, 512, 16000
STEP = 1280           # samples per embedding
FRAMES = 76           # mel frames per embedding
PAD = 11120           # leading zeros of whole-clip features


def load_constants(path):
    st = load_file(path)
    return st["window"].astype(np.float32), st["mel_matrix"].astype(np.float32)


class MelStream:
    """Feed samples in any chunk size; get log-mel frames (hop 160) as they complete."""

    def __init__(self, window, mel, pad=PAD):
        self.w, self.m = window, mel
        self.buf = np.zeros(pad, np.float32)

    def push(self, x):
        self.buf = np.concatenate([self.buf, x.astype(np.float32)])
        n = (len(self.buf) - WIN) // HOP + 1
        if n <= 0:
            return np.zeros((0, 32), np.float32)
        idx = np.arange(WIN)[None, :] + HOP * np.arange(n)[:, None]
        mag = np.abs(np.fft.rfft(self.buf[idx] * self.w, n=NFFT, axis=1)).astype(np.float32)
        self.buf = self.buf[n * HOP:]
        return np.log(mag @ self.m + 0.001)


class EmbedStream:
    """Samples in, 96-d embeddings out, one per 1280 samples (after the first full window)."""

    def __init__(self, window, mel, session):
        self.mel, self.sess = MelStream(window, mel), session
        self.frames = np.zeros((0, 32), np.float32)
        self.name = session.get_inputs()[0].name

    def push(self, x):
        f = self.mel.push(x)
        self.frames = np.concatenate([self.frames, f])
        out = []
        while len(self.frames) >= FRAMES:
            win = self.frames[:FRAMES]
            out.append(self.sess.run(None, {self.name: win})[0].reshape(96))
            self.frames = self.frames[8:]
        return np.array(out, np.float32).reshape(-1, 96)
