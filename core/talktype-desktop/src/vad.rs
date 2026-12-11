//! Silero VAD gate: the recognizer only runs on speech (plan §1.5).

use std::collections::VecDeque;
use std::path::Path;

use sherpa_onnx::{SileroVadModelConfig, VadModelConfig, VoiceActivityDetector};

use crate::Result;
use crate::audio::SAMPLE_RATE;

/// Silero misses quiet speech at its usual 0.5 and unamplified input. These
/// two keep gated English FLEURS WER at 10.8% against 10.6% ungated (12.0%
/// with 0.5 and no gain).
const THRESHOLD: f32 = 0.3;
const GAIN: f32 = 4.0;
const SPEECH_S: f32 = 0.15;
/// Longer than a streaming recognizer's pause rule, so that rule normally ends
/// the utterance before the gate closes. Canary has no such rule: its gate uses
/// the pause length itself.
pub const SILENCE_S: f32 = 0.8;
/// Kept from before the VAD fires. The recognizers want a long lead-in: going
/// from 0.5 s to 1 s took gated FLEURS CER from 31.0% to 28.3% for the
/// Cantonese Paraformer, and helped Mandarin, Bengali and English by up to 1
/// point.
const PREROLL: usize = SAMPLE_RATE as usize;

pub fn load(model: &Path, silence_s: f32) -> Result<VoiceActivityDetector> {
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
        num_threads: 1,
        ..Default::default()
    };
    VoiceActivityDetector::create(&config, 30.0).ok_or_else(|| "could not create the VAD".into())
}

pub struct Gate<'a> {
    vad: &'a VoiceActivityDetector,
    preroll: VecDeque<f32>,
    open: bool,
}

impl<'a> Gate<'a> {
    pub fn new(vad: &'a VoiceActivityDetector) -> Self {
        vad.reset();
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

    /// The audio the recognizer should hear for this chunk, if any, and
    /// whether the utterance ends with it.
    pub fn push(&mut self, chunk: Vec<f32>) -> Option<(Vec<f32>, bool)> {
        // Only the VAD hears the extra gain; the recognizer gets `chunk`.
        let louder: Vec<f32> = chunk.iter().map(|s| (s * GAIN).clamp(-1.0, 1.0)).collect();
        self.vad.accept_waveform(&louder);
        // Only the live state matters, not the segments it collects.
        self.vad.clear();
        let was_open = std::mem::replace(&mut self.open, self.vad.detected());
        match (was_open, self.open) {
            (false, false) => {
                self.preroll.extend(chunk);
                let excess = self.preroll.len().saturating_sub(PREROLL);
                self.preroll.drain(..excess);
                None
            }
            (false, true) => {
                let mut audio: Vec<f32> = self.preroll.drain(..).collect();
                audio.extend(chunk);
                Some((audio, false))
            }
            (true, open) => Some((chunk, !open)),
        }
    }
}
