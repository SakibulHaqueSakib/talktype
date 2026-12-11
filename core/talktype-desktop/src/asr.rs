//! sherpa-onnx streaming Zipformer (English) and its adapter to core's words.

use std::path::Path;

use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig, RecognizerResult};
use talktype_core::{AudioTime, Capture, Word};

use crate::Result;

/// Pause length that ends an utterance.
const PAUSE_S: f32 = 0.6;
/// Zipformer timestamps mark the start of a token's 40 ms frame.
const TOKEN_FRAME_S: f32 = 0.04;

pub fn load(dir: &Path) -> Result<OnlineRecognizer> {
    let file = |name: &str| -> Result<Option<String>> {
        let path = dir.join(name);
        if !path.is_file() {
            return Err(format!("missing model file {}", path.display()).into());
        }
        Ok(Some(
            path.to_str().ok_or("model path must be UTF-8")?.into(),
        ))
    };
    let mut config = OnlineRecognizerConfig {
        decoding_method: Some("greedy_search".into()),
        enable_endpoint: true,
        rule1_min_trailing_silence: 2.4,
        rule2_min_trailing_silence: PAUSE_S,
        rule3_min_utterance_length: 20.0,
        ..Default::default()
    };
    config.model_config.num_threads = 2;
    config.model_config.tokens = file("tokens.txt")?;
    config.model_config.transducer.encoder = file("encoder-epoch-99-avg-1.int8.onnx")?;
    config.model_config.transducer.decoder = file("decoder-epoch-99-avg-1.onnx")?;
    config.model_config.transducer.joiner = file("joiner-epoch-99-avg-1.int8.onnx")?;
    OnlineRecognizer::create(&config).ok_or_else(|| "could not create the recognizer".into())
}

/// The words of `result` after those `capture` has already reserved.
/// `now` is the audio time fed so far.
pub fn suffix(result: &RecognizerResult, capture: Capture, now: AudioTime) -> Vec<Word> {
    let word = |text: String, timestamps| Word {
        text,
        timestamps,
        first_seen: now,
    };
    let times = result
        .timestamps
        .as_ref()
        .filter(|times| times.len() == result.tokens.len());
    let Some(times) = times else {
        return result
            .text
            .split_whitespace()
            .skip(capture.committed_words)
            .map(|text| word(text.into(), None))
            .collect();
    };

    let offset = result.start_time.unwrap_or_default();
    let ms = |seconds: f32| (seconds * 1_000.0).round() as AudioTime;
    let mut words: Vec<Word> = Vec::new();
    let mut boundary = true;
    for (token, &time) in result.tokens.iter().zip(times) {
        let start = ms(offset + time);
        let end = ms(offset + time + TOKEN_FRAME_S);
        for c in token.chars() {
            if c.is_whitespace() || c == '▁' {
                boundary = true;
                continue;
            }
            if std::mem::take(&mut boundary) {
                words.push(word(String::new(), Some(start..end)));
            }
            let last = words.last_mut().unwrap();
            last.text.push(c);
            last.timestamps.as_mut().unwrap().end = end;
        }
    }
    match capture.committed_audio_end {
        Some(committed) => words.retain(|w| w.timestamps.as_ref().unwrap().end > committed),
        None => {
            words.drain(..capture.committed_words.min(words.len()));
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_starts_after_the_committed_audio() {
        let result = RecognizerResult {
            text: "I'M HERE NOW".into(),
            tokens: [" I", "'M", " HE", "RE", " NOW"].map(String::from).to_vec(),
            timestamps: Some(vec![0.0, 0.1, 0.5, 0.6, 1.0]),
            segment: Some(0),
            start_time: Some(2.0),
            is_final: false,
        };
        let texts = |capture| -> Vec<String> {
            suffix(&result, capture, 0)
                .into_iter()
                .map(|w| w.text)
                .collect()
        };
        assert_eq!(texts(Capture::default()), ["I'M", "HERE", "NOW"]);
        let committed = Capture {
            generation: 0,
            committed_words: 2,
            committed_audio_end: Some(2640),
        };
        assert_eq!(texts(committed), ["NOW"]);
    }
}
