use crate::{
    Measurement, Metric, Partials, Result, SAMPLE_RATE, audio_seconds, await_audio, model_path,
    pcm_samples, read_chunk,
};
use sherpa_onnx::{
    OfflineRecognizer, OfflineRecognizerConfig, SileroVadModelConfig, VadModelConfig,
    VoiceActivityDetector,
};
use std::path::Path;
use std::time::{Duration, Instant};
use talktype_core::agc::Agc;

const WINDOW: usize = 512;
const SPEECH_SECONDS: f32 = 0.15;
const PAUSE_SECONDS: f32 = 0.6;
const PREROLL: usize = 2 * WINDOW + (SPEECH_SECONDS * SAMPLE_RATE as f32) as usize;
const MAX_EOF_PAD: usize = SAMPLE_RATE as usize;

pub struct Canary {
    recognizer: OfflineRecognizer,
    vad: VoiceActivityDetector,
    cadence_samples: usize,
}

impl Canary {
    pub fn load(model: &Path, vad: &Path, threads: i32, cadence_ms: usize) -> Result<Self> {
        let mut config = OfflineRecognizerConfig::default();
        config.model_config.num_threads = threads;
        config.model_config.tokens = model_path(&model.join("tokens.txt"))?;
        config.model_config.canary.encoder = model_path(&model.join("encoder.int8.onnx"))?;
        config.model_config.canary.decoder = model_path(&model.join("decoder.int8.onnx"))?;
        config.model_config.canary.src_lang = Some("es".into());
        config.model_config.canary.tgt_lang = Some("es".into());
        config.model_config.canary.use_pnc = true;

        let vad_config = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: model_path(vad)?,
                threshold: 0.5,
                min_silence_duration: PAUSE_SECONDS,
                min_speech_duration: SPEECH_SECONDS,
                window_size: WINDOW as i32,
                max_speech_duration: 20.0,
            },
            sample_rate: SAMPLE_RATE as i32,
            num_threads: threads,
            ..Default::default()
        };
        Ok(Self {
            recognizer: OfflineRecognizer::create(&config)
                .ok_or("could not create Canary recognizer")?,
            vad: VoiceActivityDetector::create(&vad_config, 60.0)
                .ok_or("could not create Silero VAD")?,
            cadence_samples: cadence_ms * (SAMPLE_RATE as usize / 1_000),
        })
    }

    fn decode(&self, samples: &[f32]) -> Result<String> {
        let stream = self.recognizer.create_stream();
        stream.accept_waveform(SAMPLE_RATE as i32, samples);
        self.recognizer.decode(&stream);
        Ok(stream
            .get_result()
            .ok_or("could not read Canary result")?
            .text)
    }

    fn words(text: &str) -> Result<Vec<String>> {
        Ok(Metric::Wer
            .normalize(text)?
            .split_whitespace()
            .map(String::from)
            .collect())
    }

    pub fn measure(&self, path: &Path, agc: bool) -> Result<Measurement> {
        self.vad.reset();
        let mut samples = pcm_samples(path)?;
        let mut level = Agc::default();
        let mut chunk = Vec::new();
        let mut audio = Vec::new();
        let mut start = None;
        let mut last_end = 0;
        let mut next_decode = 0;
        let mut partial = Partials::default();
        let mut first_partial_ms = None;
        let mut segments = Vec::new();
        let mut latencies_ms = Vec::new();
        let mut segment_final_ms = Vec::new();
        let mut finalized_s = None;
        let mut processing = Duration::ZERO;
        let mut audio_end = None;
        let playback = Instant::now();

        loop {
            read_chunk(&mut samples, &mut chunk)?;
            let eof = chunk.is_empty();
            let mut flushing = false;
            if eof {
                // Give an utterance at EOF the same pause as one inside the WAV.
                let end = *audio_end.get_or_insert(audio.len());
                flushing = !self.vad.detected() || audio.len() - end >= MAX_EOF_PAD;
                if !flushing {
                    chunk.resize(WINDOW, 0.0);
                }
            }
            let fed = audio.len() + chunk.len();
            if !flushing {
                await_audio(playback, fed);
            }
            let work = Instant::now();
            if flushing {
                self.vad.flush();
            } else {
                if agc && !eof {
                    level.apply(&mut chunk);
                }
                self.vad.accept_waveform(&chunk);
                audio.extend_from_slice(&chunk);
            }
            while let Some(segment) = self.vad.front() {
                let segment_end = segment.start() as usize + segment.samples().len();
                let text = self.decode(segment.samples())?;
                let emitted = playback.elapsed().as_secs_f64();
                let end = audio_seconds(segment_end.min(audio_end.unwrap_or(audio.len())));
                let words = Self::words(&text)?;
                if !words.is_empty() {
                    for (index, word) in words.iter().enumerate() {
                        // A first partial can precede the end of this word's VAD segment.
                        let first = partial.first_seen(index, word).unwrap_or(emitted);
                        latencies_ms.push((first - end) * 1_000.0);
                    }
                    segment_final_ms.push((emitted - end) * 1_000.0);
                    finalized_s = Some(emitted);
                    segments.push(text);
                }
                last_end = segment_end;
                start = None;
                partial = Partials::default();
                self.vad.pop();
            }
            if !eof && self.vad.detected() {
                // The Rust API exposes only completed segments. Mirror Silero v4's
                // window-aligned lookback from the frame that detected speech.
                let start = *start.get_or_insert_with(|| {
                    next_decode = fed;
                    (fed / WINDOW * WINDOW)
                        .saturating_sub(PREROLL)
                        .max(last_end)
                });
                if fed >= next_decode {
                    let text = self.decode(&audio[start..])?;
                    let emitted = playback.elapsed().as_secs_f64();
                    let words = Self::words(&text)?;
                    if !words.is_empty() {
                        first_partial_ms.get_or_insert(emitted * 1_000.0);
                    }
                    partial.observe_units(words, emitted);
                    next_decode += self.cadence_samples;
                }
            }
            processing += work.elapsed();
            if flushing {
                break;
            }
        }

        let audio_s = audio_seconds(audio_end.unwrap_or(audio.len()));
        latencies_ms.sort_by(f64::total_cmp);
        Ok(Measurement {
            transcript: segments.join(" "),
            latencies_ms,
            segment_final_ms,
            audio_s,
            rtf: processing.as_secs_f64() / audio_s,
            first_partial_ms,
            audio_end_to_final_ms: finalized_s.map(|end| (end - audio_s).max(0.0) * 1_000.0),
        })
    }
}
