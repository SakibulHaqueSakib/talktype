//! Silero VAD gate: the recognizer only runs on speech (plan §1.5).

use std::collections::VecDeque;
use std::path::Path;

use sherpa_onnx::{SileroVadModelConfig, VadModelConfig, VoiceActivityDetector};

use crate::Result;
use crate::SAMPLE_RATE;

/// Silero misses quiet speech at its usual 0.5 and unamplified input. These
/// two keep gated English FLEURS WER at 10.8% against 10.6% ungated (12.0%
/// with 0.5 and no gain).
const THRESHOLD: f32 = 0.3;
pub const THREADS: i32 = 1;
const GAIN: f32 = 4.0;
/// Open on the first speech frame instead of waiting for confirmation; the
/// pre-roll keeps the full lead-in without burning ASR CPU during silence.
const SPEECH_S: f32 = 0.0;
/// How late the detector is to call speech over. A streaming recognizer's gate
/// takes it off the pause, so that utterances end about a pause after the
/// speech does. At 0.45 s (pause 0.6 s), endpoints arrive ~40-50 ms sooner with
/// <0.2 pt English WER impact; shorter settings split too many sentences.
/// Canary keeps the full pause: its error rate rose from 6.8% to 9.2% without.
const LAG_S: f32 = 0.15;
/// Trailing silence of an utterance kept as lead-in for the next, for speech
/// that resumes right after the pause. Streaming models only: Canary does
/// better without (6.8% WER against 8.0%).
const CARRY: usize = SAMPLE_RATE as usize * 2 / 5;
/// Silence after which the quick detector calls it a lull: speech may be over,
/// well before the pause that ends the utterance.
const LULL_S: f32 = 0.1;
/// Kept from before the VAD fires. The recognizers want a long lead-in: going
/// from 0.5 s to 1 s took gated FLEURS CER from 31.0% to 28.3% for the
/// Cantonese Paraformer, and helped Mandarin, Bengali and English by up to 1
/// point.
const PREROLL: usize = SAMPLE_RATE as usize;

pub struct Vad {
    /// Closes when the pause that ends an utterance has passed.
    pause: VoiceActivityDetector,
    /// For Canary, whose final decode is slow and so should start early:
    /// closes as soon as speech stops.
    lull: Option<VoiceActivityDetector>,
}

pub fn load(model: &Path, canary: bool, pause_s: f32) -> Result<Vad> {
    let pause = if canary { pause_s } else { pause_s - LAG_S };
    Ok(Vad {
        pause: detector(model, pause)?,
        lull: canary.then(|| detector(model, LULL_S)).transpose()?,
    })
}

fn detector(model: &Path, silence_s: f32) -> Result<VoiceActivityDetector> {
    if !model.is_file() {
        return Err(format!("missing model file {}", model.display()).into());
    }
    let config = VadModelConfig {
        silero_vad: SileroVadModelConfig {
            model: Some(model.to_str().ok_or("model path must be UTF-8")?.into()),
            threshold: THRESHOLD,
            min_silence_duration: silence_s,
            min_speech_duration: SPEECH_S,
            window_size: 512,
            max_speech_duration: 20.0,
        },
        sample_rate: SAMPLE_RATE as i32,
        num_threads: THREADS,
        ..Default::default()
    };
    VoiceActivityDetector::create(&config, 30.0).ok_or_else(|| "could not create the VAD".into())
}

pub struct Gate<'a> {
    vad: &'a Vad,
    preroll: VecDeque<f32>,
    open: bool,
}

impl<'a> Gate<'a> {
    pub fn new(vad: &'a Vad) -> Self {
        vad.pause.reset();
        if let Some(lull) = &vad.lull {
            lull.reset();
        }
        Self {
            vad,
            preroll: VecDeque::new(),
            open: false,
        }
    }

    /// Whether an utterance is in progress.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Whether the utterance in progress has gone quiet. Always false without
    /// the quick detector.
    pub fn lull(&self) -> bool {
        self.open && self.vad.lull.as_ref().is_some_and(|vad| !vad.detected())
    }

    /// The audio the recognizer should hear for this chunk, if any, and
    /// whether the utterance ends with it.
    pub fn push(&mut self, chunk: Vec<f32>) -> Option<(Vec<f32>, bool)> {
        // Only the VAD hears the extra gain; the recognizer gets `chunk`.
        let louder: Vec<f32> = chunk.iter().map(|s| (s * GAIN).clamp(-1.0, 1.0)).collect();
        for vad in [Some(&self.vad.pause), self.vad.lull.as_ref()]
            .into_iter()
            .flatten()
        {
            vad.accept_waveform(&louder);
            // Only the live state matters, not the segments it collects.
            vad.clear();
        }
        let was_open = std::mem::replace(&mut self.open, self.vad.pause.detected());
        if !was_open && self.open {
            let mut audio: Vec<f32> = self.preroll.drain(..).collect();
            audio.extend(chunk);
            return Some((audio, false));
        }
        let ended = was_open && !self.open;
        self.preroll.extend(&chunk);
        let keep = match ended {
            true if self.vad.lull.is_some() => 0,
            true => CARRY,
            false => PREROLL,
        };
        self.preroll
            .drain(..self.preroll.len().saturating_sub(keep));
        was_open.then_some((chunk, ended))
    }
}
