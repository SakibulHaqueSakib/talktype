//! "Hey TalkType" wake word (plan §2.6, §4.2): a streaming front end, Google's
//! speech-embedding network (Apache-2.0, `tools/wake/README.md`) and a small
//! classifier, all in plain Rust (no second ONNX Runtime environment: `ort`
//! allows one per process and punct47 owns it).
//!
//! Audio goes in at 16 kHz; every 1280 samples (80 ms) one 96-number embedding
//! comes out, and the classifier scores the last 16. It fires when `k` scores in
//! a row reach the threshold, then stays quiet for a while. The clock is the
//! number of samples pushed, the same one the recognizer's audio time is on.
//!
//! The weights come from `tools/wake/export_weights.py` (`wake.bin`).

use std::collections::VecDeque;
use std::path::Path;

use crate::Result;

const WIN: usize = 400;
const HOP: usize = 160;
const BINS: usize = 257;
const MELS: usize = 32;
/// Leading zeros of the whole-clip features, which a stream starts with too.
const PAD: usize = 11_120;
/// Samples per embedding.
pub const STEP: usize = 1280;
/// Mel frames per embedding, and how many a new embedding moves on.
const FRAMES: usize = 76;
const FRAMES_STEP: usize = STEP / HOP;
const EMB: usize = 96;
/// Embeddings the classifier looks at.
const HISTORY: usize = 16;

/// Named tensors of `wake.bin`.
struct Tensors(Vec<(String, Vec<usize>, Vec<f32>)>);

impl Tensors {
    fn parse(bytes: &[u8]) -> Result<Self> {
        fn take<'a>(b: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
            if b.len() < n {
                return Err("wake model file is truncated".into());
            }
            let (a, rest) = b.split_at(n);
            *b = rest;
            Ok(a)
        }
        let mut b = bytes;
        if take(&mut b, 8)? != b"TTWAKE1\0" {
            return Err("not a wake model file".into());
        }
        let n = u32::from_le_bytes(take(&mut b, 4)?.try_into().unwrap());
        let mut out = Vec::new();
        for _ in 0..n {
            let len = take(&mut b, 1)?[0] as usize;
            let name = String::from_utf8_lossy(take(&mut b, len)?).into_owned();
            let ndim = take(&mut b, 1)?[0] as usize;
            let mut shape = Vec::new();
            for _ in 0..ndim {
                shape.push(u32::from_le_bytes(take(&mut b, 4)?.try_into().unwrap()) as usize);
            }
            let count: usize = shape.iter().product();
            let data = take(&mut b, count * 4)?
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| f32::from_le_bytes(*c))
                .collect();
            out.push((name, shape, data));
        }
        Ok(Self(out))
    }

    fn get(&self, name: &str, len: usize) -> Result<Vec<f32>> {
        let (_, shape, data) = self
            .0
            .iter()
            .find(|(n, ..)| n == name)
            .ok_or_else(|| format!("wake model file has no `{name}`"))?;
        if shape.iter().product::<usize>() != len {
            return Err(format!("wake model tensor `{name}` has the wrong size").into());
        }
        Ok(data.clone())
    }
}

/// `[channels][time][freq]`.
struct Map {
    c: usize,
    t: usize,
    f: usize,
    v: Vec<f32>,
}

impl Map {
    fn row(&self, c: usize, t: usize) -> &[f32] {
        let at = (c * self.t + t) * self.f;
        &self.v[at..at + self.f]
    }
}

/// One convolution (no bias), then a per-channel scale and shift (inference
/// BatchNorm), then Google's activation. The first layer has a ReLU before the
/// scale.
struct Layer {
    w: Vec<f32>,
    out: usize,
    inp: usize,
    kt: usize,
    kf: usize,
    pad: usize,
    scale: Vec<f32>,
    shift: Vec<f32>,
    relu_first: bool,
    /// Max pool after the activation: (time, freq), stride the same.
    pool: Option<(usize, usize)>,
}

impl Layer {
    fn run(&self, x: &Map) -> Map {
        let (t, f) = (x.t - self.kt + 1, x.f + 2 * self.pad - self.kf + 1);
        let mut v = vec![0.0f32; self.out * t * f];
        for o in 0..self.out {
            for i in 0..self.inp {
                for dt in 0..self.kt {
                    for df in 0..self.kf {
                        let w = self.w[((o * self.inp + i) * self.kt + dt) * self.kf + df];
                        // out[f'] += w * in[f' + df - pad], where that is inside the row
                        let lo = self.pad.saturating_sub(df);
                        let hi = (x.f + self.pad - df).min(f);
                        for tt in 0..t {
                            let src = &x.row(i, tt + dt)[lo + df - self.pad..hi + df - self.pad];
                            let dst = &mut v[(o * t + tt) * f + lo..(o * t + tt) * f + hi];
                            for (d, s) in dst.iter_mut().zip(src) {
                                *d += w * s;
                            }
                        }
                    }
                }
            }
            let (s, b) = (self.scale[o], self.shift[o]);
            for a in &mut v[o * t * f..(o + 1) * t * f] {
                if self.relu_first {
                    *a = a.max(0.0);
                }
                let y = *a * s + b;
                *a = (if y > 0.0 { y } else { 0.2 * y }).max(-0.4);
            }
        }
        let m = Map {
            c: self.out,
            t,
            f,
            v,
        };
        match self.pool {
            None => m,
            Some((pt, pf)) => {
                let (t, f) = (m.t / pt, m.f / pf);
                let mut v = vec![f32::MIN; m.c * t * f];
                for c in 0..m.c {
                    for tt in 0..t {
                        for ff in 0..f {
                            let mut best = f32::MIN;
                            for a in 0..pt {
                                for b in 0..pf {
                                    best = best.max(m.row(c, tt * pt + a)[ff * pf + b]);
                                }
                            }
                            v[(c * t + tt) * f + ff] = best;
                        }
                    }
                }
                Map { c: m.c, t, f, v }
            }
        }
    }
}

/// LayerNorm gain and bias.
type Norm = Option<(Vec<f32>, Vec<f32>)>;

struct Dense {
    w: Vec<f32>,
    b: Vec<f32>,
    inp: usize,
}

impl Dense {
    fn run(&self, x: &[f32]) -> Vec<f32> {
        self.b
            .iter()
            .enumerate()
            .map(|(o, b)| {
                b + self.w[o * self.inp..(o + 1) * self.inp]
                    .iter()
                    .zip(x)
                    .map(|(w, x)| w * x)
                    .sum::<f32>()
            })
            .collect()
    }
}

fn layer_norm(x: &mut [f32], g: &[f32], b: &[f32]) {
    let n = x.len() as f32;
    let mean = x.iter().sum::<f32>() / n;
    let var = x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n;
    let inv = 1.0 / (var + 1e-5).sqrt();
    for (i, v) in x.iter_mut().enumerate() {
        *v = ((*v - mean) * inv * g[i] + b[i]).max(0.0);
    }
}

/// What the wake model decides with.
#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub threshold: f32,
    /// Scores in a row at or above the threshold.
    pub k: usize,
    /// Embedding steps (80 ms) the detector stays quiet after firing.
    pub refractory: usize,
    /// Longest phrase it accepts, p99 over training clips, in ms (plan §3.2 `W`).
    pub phrase_ms: u64,
    /// Detector latency, p99, in ms (plan §3.2 `D`).
    pub latency_ms: u64,
    /// Where a phrase that ended at the fire usually started, in ms.
    pub typical_ms: u64,
}

pub struct WakeNet {
    /// `[BINS][WIN]`, window folded in.
    cos: Vec<f32>,
    sin: Vec<f32>,
    mel: Vec<f32>,
    layers: Vec<Layer>,
    output: Vec<f32>,
    head: Vec<(Dense, Norm)>,
    last: Dense,
    pub params: Params,
}

impl WakeNet {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path)
            .map_err(|e| format!("missing wake model {} ({e})", path.display()))?;
        Self::parse(&bytes)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let t = Tensors::parse(bytes)?;
        let window = t.get("window", WIN)?;
        let (mut cos, mut sin) = (vec![0.0; BINS * WIN], vec![0.0; BINS * WIN]);
        for k in 0..BINS {
            for n in 0..WIN {
                let a = 2.0 * std::f64::consts::PI * (k * n) as f64 / 512.0;
                cos[k * WIN + n] = (a.cos() as f32) * window[n];
                sin[k * WIN + n] = (a.sin() as f32) * window[n];
            }
        }
        let mut layers = vec![Layer {
            w: t.get("initial", 24 * 9)?,
            out: 24,
            inp: 1,
            kt: 3,
            kf: 3,
            pad: 1,
            scale: t.get("bn0.scale", 24)?,
            shift: t.get("bn0.shift", 24)?,
            relu_first: true,
            pool: None,
        }];
        let mut channels = 24;
        for i in 0..18 {
            let target = match i {
                2 => 48,
                6 => 72,
                10 => 96,
                _ => channels,
            };
            let freq = i % 2 == 0;
            let (kt, kf, pad) = if freq { (1, 3, 1) } else { (3, 1, 0) };
            layers.push(Layer {
                w: t.get(&format!("conv{i}"), target * channels * 3)?,
                out: target,
                inp: channels,
                kt,
                kf,
                pad,
                scale: t.get(&format!("bn{}.scale", i + 1), target)?,
                shift: t.get(&format!("bn{}.shift", i + 1), target)?,
                relu_first: false,
                pool: match i {
                    1 | 9 | 17 => Some((2, 2)),
                    5 | 13 => Some((1, 2)),
                    _ => None,
                },
            });
            channels = target;
        }
        let head_in = HISTORY * EMB;
        let dense = |name: &str, out: usize, inp: usize| -> Result<Dense> {
            Ok(Dense {
                w: t.get(&format!("{name}.weight"), out * inp)?,
                b: t.get(&format!("{name}.bias"), out)?,
                inp,
            })
        };
        let width =
            t.0.iter()
                .find(|(n, ..)| n == "clf.model.layer1.bias")
                .map(|(_, s, _)| s[0])
                .ok_or("wake model file has no classifier")?;
        let ln = |name: &str| -> Result<(Vec<f32>, Vec<f32>)> {
            Ok((
                t.get(&format!("{name}.weight"), width)?,
                t.get(&format!("{name}.bias"), width)?,
            ))
        };
        let mut head = vec![(
            dense("clf.model.layer1", width, head_in)?,
            Some(ln("clf.model.layernorm1")?),
        )];
        let mut b = 0;
        while t
            .0
            .iter()
            .any(|(n, ..)| n == &format!("clf.model.blocks.{b}.fcn_layer.bias"))
        {
            head.push((
                dense(&format!("clf.model.blocks.{b}.fcn_layer"), width, width)?,
                Some(ln(&format!("clf.model.blocks.{b}.layer_norm"))?),
            ));
            b += 1;
        }
        let p = t.get("params", 6)?;
        Ok(Self {
            cos,
            sin,
            mel: t.get("mel", BINS * MELS)?,
            layers,
            output: t.get("output", EMB * EMB * 3)?,
            head,
            last: dense("clf.model.last_layer", 1, width)?,
            params: Params {
                threshold: p[0],
                k: p[1] as usize,
                refractory: p[2] as usize,
                phrase_ms: p[3] as u64,
                latency_ms: p[4] as u64,
                typical_ms: p[5] as u64,
            },
        })
    }

    /// 76 log-mel frames (`[76][32]`) to one embedding.
    fn embed(&self, mel: &[f32]) -> [f32; EMB] {
        let mut x = Map {
            c: 1,
            t: FRAMES,
            f: MELS,
            v: mel.to_vec(),
        };
        for l in &self.layers {
            x = l.run(&x);
        }
        // (3,1) conv, no bias, over what is left: 3 frames of 96 channels.
        debug_assert_eq!((x.t, x.f), (3, 1));
        let mut out = [0.0f32; EMB];
        for (o, y) in out.iter_mut().enumerate() {
            for i in 0..EMB {
                for dt in 0..3 {
                    *y += self.output[(o * EMB + i) * 3 + dt] * x.row(i, dt)[0];
                }
            }
        }
        out
    }

    /// Score the last 16 embeddings (oldest first).
    fn score(&self, window: &[f32]) -> f32 {
        let mut x = window.to_vec();
        for (d, norm) in &self.head {
            x = d.run(&x);
            if let Some((g, b)) = norm {
                layer_norm(&mut x, g, b);
            }
        }
        let z = self.last.run(&x)[0];
        1.0 / (1.0 + (-z).exp())
    }

    /// One log-mel frame from 400 samples.
    fn log_mel(&self, frame: &[f32], out: &mut [f32]) {
        let mut mag = [0.0f32; BINS];
        for (k, m) in mag.iter_mut().enumerate() {
            let (mut re, mut im) = (0.0f32, 0.0f32);
            let (c, s) = (
                &self.cos[k * WIN..(k + 1) * WIN],
                &self.sin[k * WIN..(k + 1) * WIN],
            );
            for n in 0..WIN {
                re += frame[n] * c[n];
                im += frame[n] * s[n];
            }
            *m = (re * re + im * im).sqrt();
        }
        for (j, o) in out.iter_mut().enumerate() {
            let mut acc = 0.0;
            for (k, m) in mag.iter().enumerate() {
                acc += m * self.mel[k * MELS + j];
            }
            *o = (acc + 0.001).ln();
        }
    }
}

/// What the detector reports, in the order it happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// The phrase was heard; it ended before this sample. (The fire is
    /// published when the embedding that completes it exists.)
    Fired { at: u64 },
    /// All audio before this sample has been scored.
    Processed(u64),
}

pub struct Detector<'n> {
    net: &'n WakeNet,
    /// Samples not yet turned into mel frames (starts with `PAD` zeros).
    buf: Vec<f32>,
    frames: Vec<f32>,
    embeddings: VecDeque<[f32; EMB]>,
    /// Samples pushed.
    pushed: u64,
    embedded: u64,
    run: usize,
    quiet: usize,
    /// Every score, for tests.
    #[cfg(test)]
    scores: Vec<f32>,
}

impl<'n> Detector<'n> {
    pub fn new(net: &'n WakeNet) -> Self {
        Self {
            net,
            buf: vec![0.0; PAD],
            frames: Vec::new(),
            embeddings: VecDeque::new(),
            pushed: 0,
            embedded: 0,
            run: 0,
            quiet: 0,
            #[cfg(test)]
            scores: Vec::new(),
        }
    }

    pub fn params(&self) -> Params {
        self.net.params
    }

    pub fn push(&mut self, samples: &[f32]) -> Vec<Wake> {
        self.buf.extend_from_slice(samples);
        self.pushed += samples.len() as u64;
        let n = if self.buf.len() >= WIN {
            (self.buf.len() - WIN) / HOP + 1
        } else {
            0
        };
        let mut frame = [0.0f32; MELS];
        for i in 0..n {
            self.net
                .log_mel(&self.buf[i * HOP..i * HOP + WIN], &mut frame);
            self.frames.extend_from_slice(&frame);
        }
        self.buf.drain(..n * HOP);
        let mut events = Vec::new();
        while self.frames.len() >= FRAMES * MELS {
            let e = self.net.embed(&self.frames[..FRAMES * MELS]);
            self.frames.drain(..FRAMES_STEP * MELS);
            self.embeddings.push_back(e);
            if self.embeddings.len() > HISTORY {
                self.embeddings.pop_front();
            }
            self.embedded += 1;
            let at = self.embedded * STEP as u64;
            if self.embeddings.len() == HISTORY {
                if self.quiet > 0 {
                    self.quiet -= 1;
                    self.run = 0;
                } else {
                    let window: Vec<f32> = self.embeddings.iter().flatten().copied().collect();
                    let score = self.net.score(&window);
                    #[cfg(test)]
                    self.scores.push(score);
                    if score >= self.net.params.threshold {
                        self.run += 1;
                    } else {
                        self.run = 0;
                    }
                    if self.run >= self.net.params.k {
                        self.run = 0;
                        self.quiet = self.net.params.refractory;
                        events.push(Wake::Fired { at });
                    }
                }
            }
            events.push(Wake::Processed(at));
        }
        events
    }
}

/// The detector, and the last seconds of audio it heard (to place the phrase
/// and to hand the command its first moments).
pub struct Run<'n> {
    det: Detector<'n>,
    hist: Vec<f32>,
    /// Sample index of `hist[0]`.
    first: u64,
}

/// Where a fire was, in the audio.
pub struct Located {
    /// Sample at which the phrase is taken to start (for core's cut).
    pub start: u64,
    /// Audio from just before the phrase ended to the start of the chunk that fired.
    pub tail: Vec<f32>,
    /// Background level before the phrase, dB.
    pub noise_db: f32,
}

/// Kept of what was heard.
const KEEP: usize = 8 * 16_000;
/// The command's first audio comes from this long before the fire: the
/// detector fires after the phrase ends, and a quick speaker is already on
/// the first command word.
const PRE: u64 = 4_000;
const FRAME: usize = 320;

fn db(frame: &[f32]) -> f32 {
    let p = frame.iter().map(|x| x * x).sum::<f32>() / frame.len().max(1) as f32;
    10.0 * (p + 1e-10).log10()
}

impl<'n> Run<'n> {
    pub fn new(net: &'n WakeNet) -> Self {
        Self {
            det: Detector::new(net),
            hist: Vec::new(),
            first: 0,
        }
    }

    pub fn push(&mut self, samples: &[f32]) -> Vec<Wake> {
        self.hist.extend_from_slice(samples);
        if self.hist.len() > KEEP {
            let cut = self.hist.len() - KEEP;
            self.hist.drain(..cut);
            self.first += cut as u64;
        }
        self.det.push(samples)
    }

    /// The fire at `at`, which came with the chunk of `chunk` samples that
    /// was just pushed.
    pub fn locate(&self, at: u64, chunk: usize) -> Located {
        // `typical_ms` is early on purpose: the p90 of the time from the phrase's start to its fire.
        let typical = self.det.params().typical_ms * 16;
        let start = snap_start(&self.hist, self.first, at.saturating_sub(typical));
        let end = self.first + self.hist.len() as u64;
        let from = (at.saturating_sub(PRE)).max(self.first);
        let tail = self.hist[(from - self.first) as usize
            ..(end - self.first) as usize - chunk.min(self.hist.len())]
            .to_vec();
        // 10th percentile of the loudness of the second before the phrase.
        let lo = (start.saturating_sub(16_000)).max(self.first);
        let mut levels: Vec<f32> = self.hist
            [(lo - self.first) as usize..(start.max(lo) - self.first) as usize]
            .as_chunks::<FRAME>()
            .0
            .iter()
            .map(|f| db(f))
            .collect();
        levels.sort_by(|a, b| a.total_cmp(b));
        let noise_db = levels.get(levels.len() / 10).copied().unwrap_or(-60.0);
        Located {
            start,
            tail: if from > end { Vec::new() } else { tail },
            noise_db,
        }
    }
}

/// Where to cut: `guess` is early (a phrase that started even earlier than that is rare), and it
/// moves back to where speech resumed after the nearest pause before it, so that a cut falls
/// between words and not through the last one before the phrase. Never later than `guess`: the
/// phrase has pauses of its own (the stop in "talk"), and cutting inside it types "hey".
fn snap_start(hist: &[f32], first: u64, guess: u64) -> u64 {
    let lo = guess.saturating_sub(4_800).max(first);
    let hi = guess.min(first + hist.len() as u64);
    if hi <= lo + 4 * FRAME as u64 {
        return guess;
    }
    let frames: Vec<f32> = hist[(lo - first) as usize..(hi - first) as usize]
        .as_chunks::<FRAME>()
        .0
        .iter()
        .map(|f| db(f))
        .collect();
    let peak = frames.iter().copied().fold(f32::MIN, f32::max);
    // A pause: three frames (60 ms) 30 dB under the loudest nearby. Take the last one.
    let quiet = |d: f32| d < peak - 30.0;
    let mut best = None;
    let mut i = 0;
    while i + 3 <= frames.len() {
        if frames[i..i + 3].iter().all(|&d| quiet(d)) {
            let mut j = i + 3;
            while j < frames.len() && quiet(frames[j]) {
                j += 1;
            }
            // Speech resumes at frame j (if it does before `guess`).
            if j < frames.len() {
                best = Some(lo + (j * FRAME) as u64);
            }
            i = j;
        } else {
            i += 1;
        }
    }
    best.unwrap_or(guess)
}

/// Ends the command that follows the phrase: after 400 ms of quiet once it
/// started, 4 s after the fire at the latest, or 1.5 s if nothing was said.
pub struct Endpointer {
    floor_db: f32,
    pending: Vec<f32>,
    total: usize,
    quiet: usize,
    speech: usize,
}

const PAUSE: usize = 400 * 16;
const LONGEST: usize = 4 * 16_000;
const NOTHING: usize = 1_500 * 16;

impl Endpointer {
    pub fn new(noise_db: f32) -> Self {
        Self {
            floor_db: noise_db,
            pending: Vec::new(),
            total: 0,
            quiet: 0,
            speech: 0,
        }
    }

    /// Whether anything was said since the fire (not just the end of the phrase).
    pub fn spoke(&self) -> bool {
        self.speech >= 6
    }

    /// Feed audio; true once the command is over.
    pub fn push(&mut self, samples: &[f32]) -> bool {
        self.pending.extend_from_slice(samples);
        let limit = (self.floor_db + 12.0).max(-48.0);
        while self.pending.len() >= FRAME {
            let frame: Vec<f32> = self.pending.drain(..FRAME).collect();
            self.total += FRAME;
            if db(&frame) > limit {
                self.speech += 1;
                self.quiet = 0;
            } else {
                self.quiet += FRAME;
            }
            // 120 ms of speech, so that the phrase's own tail does not count.
            let started = self.speech >= 6;
            if (started && self.quiet >= PAUSE)
                || self.total >= LONGEST
                || (!started && self.total >= NOTHING)
            {
                return true;
            }
        }
        false
    }
}

/// The words of the phrase, as a recognizer may spell them.
const PHRASE: [&str; 18] = [
    "hey", "hay", "he", "hi", "a", "talk", "type", "talktype", "tok", "tip", "top", "tock", "pipe",
    "tape", "tight", "tide", "tie", "ty",
];

/// What was heard, without the end of the wake phrase that may lead it.
pub fn strip_phrase(heard: &str) -> String {
    let mut rest = heard.trim_start();
    for _ in 0..4 {
        let (word, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let plain: String = word
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        if word.is_empty() || !PHRASE.contains(&plain.as_str()) {
            break;
        }
        rest = tail.trim_start();
    }
    rest.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> WakeNet {
        WakeNet::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models/wake/wake.bin"))
            .unwrap()
    }

    /// `tools/wake/make_golden.py`: a synthetic "Hey TalkType" in a noisy room, and what the
    /// Python reference (numpy front end, torch classifier) says about it.
    #[test]
    fn the_rust_detector_matches_the_python_reference() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
        let wav = std::fs::read(dir.join("wake_clip.wav")).unwrap();
        let at = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
        let clip: Vec<f32> = wav[at..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
            .collect();
        let text = std::fs::read_to_string(dir.join("wake_clip.txt")).unwrap();
        let mut lines = text.lines();
        assert_eq!(lines.next().unwrap().parse::<usize>().unwrap(), clip.len());
        let fires: Vec<u64> = lines
            .next()
            .unwrap()
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        let scores: Vec<f32> = lines
            .next()
            .unwrap()
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        let net = model();
        let mut det = Detector::new(&net);
        let mut got = Vec::new();
        let mut processed = 0;
        // Odd chunk sizes, as a microphone gives them.
        for chunk in clip.chunks(317) {
            for event in det.push(chunk) {
                match event {
                    Wake::Fired { at } => got.push(at),
                    Wake::Processed(at) => {
                        assert!(at > processed, "the watermark only moves on");
                        processed = at;
                    }
                }
            }
        }
        assert_eq!(got, fires);
        assert_eq!(processed, (clip.len() / STEP * STEP) as u64);
        // It does not score while it is quiet after a fire: compare what it did score.
        assert!(det.scores.len() >= 17 && det.scores.len() <= scores.len());
        let worst = det
            .scores
            .iter()
            .zip(&scores)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 2e-3, "scores differ from the reference by {worst}");
    }

    /// `cargo test --release -p talktype-engine wake_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn wake_cost() {
        let net = model();
        let mut det = Detector::new(&net);
        let mut times = Vec::new();
        for i in 0..400 {
            let chunk: Vec<f32> = (0..STEP)
                .map(|j| ((i * STEP + j) as f32 * 0.01).sin() * 0.1)
                .collect();
            let t = std::time::Instant::now();
            det.push(&chunk);
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        println!(
            "per 80 ms hop: p50 {:.2} ms, p99 {:.2} ms, max {:.2} ms",
            times[200], times[396], times[399]
        );
    }

    #[test]
    fn the_model_file_says_what_core_clears_with() {
        let p = model().params;
        let c = talktype_core::WakeClearance::HEY_TALKTYPE;
        assert_eq!(
            (p.phrase_ms, p.latency_ms),
            (c.max_phrase_duration, c.detector_latency)
        );
    }

    #[test]
    fn silence_and_noise_never_fire() {
        let net = model();
        let mut det = Detector::new(&net);
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..16_000 * 20)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 8) as f32 / 8_388_608.0 - 1.0) * 0.05
            })
            .collect();
        for chunk in [vec![0.0f32; 16_000 * 5], noise]
            .iter()
            .flat_map(|v| v.chunks(1_600))
        {
            assert!(
                det.push(chunk)
                    .iter()
                    .all(|e| matches!(e, Wake::Processed(_)))
            );
        }
    }

    fn tone(ms: usize, amp: f32) -> Vec<f32> {
        (0..ms * 16).map(|i| amp * (i as f32 * 0.3).sin()).collect()
    }

    #[test]
    fn strips_what_leads_the_command() {
        assert_eq!(strip_phrase("Hey, talk type. Delete that"), "Delete that");
        assert_eq!(strip_phrase("type delete that"), "delete that");
        assert_eq!(strip_phrase("Pipe."), "");
        assert_eq!(strip_phrase("delete that"), "delete that");
        assert_eq!(strip_phrase("talktype"), "");
        // Only the phrase's own words, and not forever.
        assert_eq!(
            strip_phrase("hey hey hey hey type new line"),
            "type new line"
        );
    }

    #[test]
    fn command_ends_after_a_400_ms_pause_or_4_s() {
        let mut end = Endpointer::new(-60.0);
        let mut said = tone(600, 0.1);
        said.extend(vec![0.0; 16 * 380]);
        assert!(!end.push(&said), "380 ms is not a pause yet");
        assert!(end.push(&vec![0.0; 16 * 60]));
        // Speech that goes on is cut at 4 s.
        let mut end = Endpointer::new(-60.0);
        assert!(!end.push(&tone(3_900, 0.1)));
        assert!(end.push(&tone(200, 0.1)));
        // Nothing said at all.
        let mut end = Endpointer::new(-60.0);
        assert!(!end.push(&vec![0.0; 16 * 1_400]));
        assert!(end.push(&vec![0.0; 16 * 200]));
        // A word before the pause does not end it, even with a gap of 300 ms.
        let mut end = Endpointer::new(-60.0);
        let mut v = tone(300, 0.1);
        v.extend(vec![0.0; 16 * 300]);
        v.extend(tone(300, 0.1));
        assert!(!end.push(&v));
    }

    #[test]
    fn the_phrase_start_snaps_back_to_the_pause_before_it_and_never_forward() {
        // 1 s of speech, 200 ms of quiet, 900 ms phrase, a 100 ms stop inside it, more phrase.
        let mut a = tone(1_000, 0.2);
        a.extend(vec![0.0; 16 * 200]);
        a.extend(tone(400, 0.2));
        a.extend(vec![0.0; 16 * 100]);
        a.extend(tone(500, 0.2));
        // The guess is 150 ms late of where the pause ends (1200 ms): it moves back to 1200 ms.
        let at = snap_start(&a, 0, 1_350 * 16);
        assert!(at.abs_diff(1_200 * 16) <= 320, "{at}"); // to within a 20 ms frame
        // A guess inside the pause stays (a later pause is not looked for): the caller guesses early.
        assert_eq!(snap_start(&a, 0, 1_150 * 16), 1_150 * 16);
        // No pause: the guess stands.
        assert_eq!(snap_start(&tone(2_000, 0.2), 0, 16_000), 16_000);
    }
}
