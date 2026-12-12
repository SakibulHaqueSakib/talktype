//! The recognizers (sherpa-onnx streaming models, and Canary re-decoding the
//! utterance so far) and their adapters to core's words.

use std::path::Path;

use sherpa_onnx::{
    OfflineRecognizer, OfflineRecognizerConfig, OnlineRecognizer, OnlineRecognizerConfig,
    OnlineStream, RecognizerResult,
};
use talktype_core::{AudioTime, Capture, Word};
#[cfg(feature = "native")]
use talktype_mt::OpenCc;

use crate::Result;
use crate::SAMPLE_RATE;
use crate::lang::Lang;
use crate::punct::is_han;

/// Pause length that ends an utterance.
pub const THREADS: i32 = 2;
pub const PAUSE_S: f32 = 0.6;
/// Zipformer timestamps mark the start of a token's 40 ms frame.
const TOKEN_FRAME_S: f32 = 0.04;
/// How much new audio Canary waits for before it decodes again.
const CADENCE: usize = SAMPLE_RATE as usize / 2;
/// Canary's cost grows with the utterance, so cut it here (plan §1.5).
const MAX_UTTERANCE: usize = 20 * SAMPLE_RATE as usize;

pub enum Recognizer {
    Streaming(OnlineRecognizer),
    Canary(OfflineRecognizer),
}

/// The recognizer's state for one utterance.
pub enum Utterance {
    Streaming(OnlineStream),
    Canary {
        audio: Vec<f32>,
        /// Decode again once `audio` is this long.
        next: usize,
        /// The decode made in the current lull. Only silence has come since,
        /// so it can serve as the final one.
        settled: Option<String>,
        aligner: Aligner,
    },
}

impl Recognizer {
    pub fn load(
        lang: Lang,
        dir: &Path,
        pause_s: f32,
        command_hotwords: Option<Vec<u8>>,
    ) -> Result<Self> {
        let file = |name: &str| -> Result<Option<String>> {
            let path = dir.join(name);
            if !path.is_file() {
                return Err(format!("missing model file {}", path.display()).into());
            }
            Ok(Some(
                path.to_str().ok_or("model path must be UTF-8")?.into(),
            ))
        };
        if lang == Lang::Es {
            let mut config = OfflineRecognizerConfig::default();
            config.model_config.num_threads = THREADS;
            config.model_config.tokens = file("tokens.txt")?;
            config.model_config.canary.encoder = file("encoder.int8.onnx")?;
            config.model_config.canary.decoder = file("decoder.int8.onnx")?;
            config.model_config.canary.src_lang = Some("es".into());
            config.model_config.canary.tgt_lang = Some("es".into());
            config.model_config.canary.use_pnc = true;
            return OfflineRecognizer::create(&config)
                .map(Self::Canary)
                .ok_or_else(|| "could not create the recognizer".into());
        }
        let mut config = OnlineRecognizerConfig {
            decoding_method: Some("greedy_search".into()),
            enable_endpoint: true,
            rule1_min_trailing_silence: 2.4,
            rule2_min_trailing_silence: pause_s,
            rule3_min_utterance_length: 20.0,
            ..Default::default()
        };
        config.model_config.num_threads = THREADS;
        config.model_config.tokens = file("tokens.txt")?;
        let transducer = match lang {
            Lang::En => Some([
                "encoder-epoch-99-avg-1.int8.onnx",
                "decoder-epoch-99-avg-1.onnx",
                "joiner-epoch-99-avg-1.int8.onnx",
            ]),
            Lang::Zh => Some([
                "encoder-epoch-20-avg-1-chunk-16-left-128.int8.onnx",
                "decoder-epoch-20-avg-1-chunk-16-left-128.onnx",
                "joiner-epoch-20-avg-1-chunk-16-left-128.int8.onnx",
            ]),
            Lang::Bn => Some(["encoder.onnx", "decoder.onnx", "joiner.onnx"]),
            Lang::Yue | Lang::Es => None,
        };
        match transducer {
            Some([encoder, decoder, joiner]) => {
                config.model_config.transducer.encoder = file(encoder)?;
                config.model_config.transducer.decoder = file(decoder)?;
                config.model_config.transducer.joiner = file(joiner)?;
                if let Some(hotwords) = command_hotwords {
                    config.decoding_method = Some("modified_beam_search".into());
                    config.enable_endpoint = false;
                    config.max_active_paths = 4;
                    config.hotwords_buf = Some(hotwords);
                    config.hotwords_score = 1.0;
                }
            }
            None => {
                config.model_config.paraformer.encoder = file("encoder.int8.onnx")?;
                config.model_config.paraformer.decoder = file("decoder.int8.onnx")?;
            }
        }
        OnlineRecognizer::create(&config)
            .map(Self::Streaming)
            .ok_or_else(|| "could not create the recognizer".into())
    }

    pub fn start(&self) -> Utterance {
        match self {
            Self::Streaming(recognizer) => Utterance::Streaming(recognizer.create_stream()),
            Self::Canary(_) => Utterance::Canary {
                audio: Vec::new(),
                next: 0,
                settled: None,
                aligner: Aligner::default(),
            },
        }
    }

    /// Speculative one-shot decode for the opening words of a streaming
    /// utterance, padded to a 2-chunk window so tentative text appears before
    /// the main stream's 320 ms chunk grid catches up. Truncated to at most
    /// two words so core's commit policy never commits it.
    pub fn peek(
        &self,
        audio: &[f32],
        #[cfg(feature = "native")] script: Option<&OpenCc>,
        now: AudioTime,
        origin: AudioTime,
    ) -> Option<Vec<Word>> {
        let Self::Streaming(recognizer) = self else {
            return None;
        };
        const MIN_TOTAL: usize = SAMPLE_RATE as usize * 37 / 50; // 740 ms (2 Zipformer chunks)
        const MIN_TAIL: usize = SAMPLE_RATE as usize * 6 / 25; // 240 ms trailing silence
        let stream = recognizer.create_stream();
        stream.accept_waveform(SAMPLE_RATE as i32, audio);
        let pad = MIN_TOTAL.saturating_sub(audio.len()).max(MIN_TAIL);
        stream.accept_waveform(SAMPLE_RATE as i32, &vec![0.0; pad]);
        stream.input_finished();
        while recognizer.is_ready(&stream) {
            crate::perf::measure(crate::perf::Stage::Decode, || recognizer.decode(&stream));
        }
        let result = recognizer.get_result(&stream)?;
        let mut words = suffix(
            &result,
            #[cfg(feature = "native")]
            script,
            Capture::default(),
            now,
            origin,
        );
        words.truncate(2);
        (!words.is_empty()).then_some(words)
    }
}

impl Utterance {
    pub fn accept(&mut self, samples: &[f32]) {
        match self {
            Self::Streaming(stream) => stream.accept_waveform(SAMPLE_RATE as i32, samples),
            Self::Canary { audio, .. } => audio.extend_from_slice(samples),
        }
    }

    /// No more audio is coming. When `after_silence` is true, the VAD already
    /// fed trailing silence, so a short pad suffices to flush the final right
    /// context without running an extra encoder chunk.
    pub fn finish(&mut self, after_silence: bool) {
        if let Self::Streaming(stream) = self {
            let pad = if after_silence {
                SAMPLE_RATE as usize * 4 / 25
            } else {
                SAMPLE_RATE as usize / 2
            };
            let zeros = [0.0; SAMPLE_RATE as usize / 2];
            stream.accept_waveform(SAMPLE_RATE as i32, &zeros[..pad]);
            stream.input_finished();
        }
    }

    pub fn too_long(&self) -> bool {
        matches!(self, Self::Canary { audio, .. } if audio.len() >= MAX_UTTERANCE)
    }

    /// Run the recognizer one step, if it has work, and return the words after
    /// those `capture` has reserved. `now` is the audio time fed so far, and
    /// `origin` the audio time at which this utterance's stream started: the
    /// recognizer's times count from there.
    /// `idle` says no more audio is waiting: Canary skips a decode while it is
    /// behind. In a `lull` Canary decodes at once, and only once. `last` asks
    /// for the final result, after `finish`.
    pub fn decode(
        &mut self,
        recognizer: &Recognizer,
        #[cfg(feature = "native")] script: Option<&OpenCc>,
        capture: Capture,
        now: AudioTime,
        origin: AudioTime,
        (idle, lull, last): (bool, bool, bool),
    ) -> Option<Vec<Word>> {
        match (self, recognizer) {
            (Self::Streaming(stream), Recognizer::Streaming(recognizer)) => {
                // Drain every ready chunk before publishing so preroll bursts,
                // flushes, or catch-up frames don't run formatting/IPC on stale
                // intermediate hypotheses.
                let mut decoded = false;
                while recognizer.is_ready(stream) {
                    crate::perf::measure(crate::perf::Stage::Decode, || recognizer.decode(stream));
                    decoded = true;
                }
                if decoded && let Some(result) = recognizer.get_result(stream) {
                    return Some(suffix(
                        &result,
                        #[cfg(feature = "native")]
                        script,
                        capture,
                        now,
                        origin,
                    ));
                }
                None
            }
            (
                Self::Canary {
                    audio,
                    next,
                    settled,
                    aligner,
                },
                Recognizer::Canary(recognizer),
            ) => {
                if !lull {
                    *settled = None;
                }
                let text = match settled {
                    Some(text) if last => std::mem::take(text),
                    Some(_) => return None,
                    None => {
                        let due = idle && (lull || audio.len() >= (*next).max(CADENCE));
                        if audio.is_empty() || !(due || last) {
                            return None;
                        }
                        *next = audio.len() + CADENCE;
                        let stream = recognizer.create_stream();
                        stream.accept_waveform(SAMPLE_RATE as i32, audio);
                        crate::perf::measure(crate::perf::Stage::Decode, || {
                            recognizer.decode(&stream)
                        });
                        let text = stream.get_result()?.text;
                        if lull {
                            *settled = Some(text.clone());
                        }
                        text
                    }
                };
                // A final result is given once.
                if last {
                    audio.clear();
                    *settled = None;
                }
                Some(aligner.suffix(&text, capture, now))
            }
            _ => unreachable!("an utterance belongs to the recognizer that started it"),
        }
    }
}

/// Finds where the uncommitted text starts in a decode of the whole utterance.
/// There are no timestamps, and a new decode may re-word or re-split what was
/// already committed, so match the committed text itself.
#[derive(Default)]
pub struct Aligner {
    /// Words core has reserved, as they were offered.
    reserved: Vec<String>,
    /// The suffix last offered.
    offered: Vec<String>,
}

impl Aligner {
    fn suffix(&mut self, text: &str, capture: Capture, now: AudioTime) -> Vec<Word> {
        let newly = capture
            .committed_words
            .saturating_sub(self.reserved.len())
            .min(self.offered.len());
        self.reserved.extend(self.offered.drain(..newly));
        let words: Vec<&str> = text.split_whitespace().collect();
        let skip = committed_prefix(&self.reserved, &words);
        self.offered = words[skip..].iter().map(|&w| w.to_owned()).collect();
        self.offered
            .iter()
            .map(|text| Word {
                text: text.clone(),
                timestamps: None,
                // Core keeps the earliest time while the word stays put.
                first_seen: now,
            })
            .collect()
    }
}

/// How many of `words` cover the `reserved` text: the prefix with the smallest
/// edit distance to it, counting letters and digits only. Ties go to the one
/// closest in word count.
fn committed_prefix(reserved: &[String], words: &[&str]) -> usize {
    let letters = |word: &str| -> Vec<char> {
        word.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    if reserved.is_empty() {
        return 0;
    }
    let old: Vec<char> = reserved.iter().flat_map(|w| letters(w)).collect();
    // row[i]: distance between old[..i] and the new letters so far.
    let mut row: Vec<usize> = (0..=old.len()).collect();
    let mut best = (old.len(), reserved.len(), 0);
    for (count, word) in words.iter().enumerate() {
        for c in letters(word) {
            let mut diagonal = row[0];
            row[0] += 1;
            for i in 1..=old.len() {
                let cost = (diagonal + usize::from(old[i - 1] != c))
                    .min(row[i] + 1)
                    .min(row[i - 1] + 1);
                diagonal = std::mem::replace(&mut row[i], cost);
            }
        }
        let count = count + 1;
        best = best.min((row[old.len()], count.abs_diff(reserved.len()), count));
    }
    best.2
}

/// The words of a streaming `result` after those `capture` has already
/// reserved, converted to the output script. A Chinese character is a word.
fn suffix(
    result: &RecognizerResult,
    #[cfg(feature = "native")] script: Option<&OpenCc>,
    capture: Capture,
    now: AudioTime,
    origin: AudioTime,
) -> Vec<Word> {
    let times = result
        .timestamps
        .as_ref()
        .filter(|times| times.len() == result.tokens.len());
    let mut words = match times {
        Some(times) => {
            let offset = result.start_time.unwrap_or_default();
            let ms = |seconds: f32| origin + (seconds * 1_000.0).round() as AudioTime;
            split(
                result.tokens.iter().zip(times).map(|(token, &time)| {
                    let span = ms(offset + time)..ms(offset + time + TOKEN_FRAME_S);
                    (token.as_str(), Some(span))
                }),
                now,
            )
        }
        // The Paraformer has no timestamps, and only ever appends.
        None => split([(result.text.as_str(), None)].into_iter(), now),
    };
    // Convert the whole hypothesis: the right character depends on its phrase.
    #[cfg(feature = "native")]
    if let Some(script) = script {
        convert(script, &mut words);
    }
    match capture.committed_audio_end {
        Some(committed) => words.retain(|w| w.timestamps.as_ref().unwrap().end > committed),
        None => {
            words.drain(..capture.committed_words.min(words.len()));
        }
    }
    words
}

/// Join tokens into words at spaces, "▁" and around each Chinese character.
/// "<0xE9>" tokens are single bytes of a character.
fn split<'a>(
    tokens: impl Iterator<Item = (&'a str, Option<std::ops::Range<AudioTime>>)>,
    now: AudioTime,
) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    let mut boundary = true;
    let mut chinese = false;
    let mut bytes = Vec::new();
    let mut bytes_start = None;
    for (token, span) in tokens {
        let byte = token
            .strip_prefix("<0x")
            .and_then(|hex| hex.strip_suffix('>'))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        let (text, start) = match byte {
            Some(byte) => {
                if bytes.is_empty() {
                    bytes_start = span.as_ref().map(|s| s.start);
                }
                bytes.push(byte);
                match std::str::from_utf8(&bytes) {
                    Ok(text) => (text.to_owned(), bytes_start),
                    // The character needs more bytes.
                    Err(e) if e.error_len().is_none() => continue,
                    Err(_) => {
                        bytes.clear();
                        continue;
                    }
                }
            }
            None => (token.to_owned(), span.as_ref().map(|s| s.start)),
        };
        bytes.clear();
        for c in text.chars() {
            if c.is_whitespace() || c == '▁' {
                boundary = true;
                continue;
            }
            let han = is_han(c);
            chinese |= han;
            if std::mem::take(&mut boundary) || han {
                words.push(Word {
                    text: String::new(),
                    timestamps: span.as_ref().map(|s| start.unwrap_or(s.start)..s.end),
                    first_seen: now,
                });
            }
            let last = words.last_mut().unwrap();
            last.text.push(c);
            if let (Some(times), Some(span)) = (&mut last.timestamps, &span) {
                times.end = span.end;
            }
            boundary = han;
        }
    }
    // Core joins Chinese words without spaces, so two English words in a
    // Chinese sentence have to bring their own.
    if chinese {
        for i in 1..words.len() {
            let han = |word: &Word| word.text.chars().any(is_han);
            if !han(&words[i - 1]) && !han(&words[i]) {
                words[i].text.insert(0, ' ');
            }
        }
    }
    words
}

#[cfg(feature = "native")]
fn convert(script: &OpenCc, words: &mut [Word]) {
    let text: String = words.iter().map(|w| w.text.as_str()).collect();
    let converted = match script.convert(&text) {
        Ok(converted) => converted,
        Err(e) => return eprintln!("{e}"),
    };
    // The character conversions used here keep the length; if one ever does
    // not, convert word by word.
    if converted.chars().count() == text.chars().count() {
        let mut chars = converted.chars();
        for word in words {
            let length = word.text.chars().count();
            word.text = chars.by_ref().take(length).collect();
        }
    } else {
        for word in words {
            if let Ok(converted) = script.convert(&word.text) {
                word.text = converted;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(words: Vec<Word>) -> Vec<String> {
        words.into_iter().map(|w| w.text).collect()
    }

    fn reserved(committed_words: usize) -> Capture {
        Capture {
            committed_words,
            ..Capture::default()
        }
    }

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
        let run = |capture| texts(suffix(&result, None, capture, 0, 0));
        assert_eq!(run(Capture::default()), ["I'M", "HERE", "NOW"]);
        let committed = Capture {
            generation: 0,
            committed_words: 2,
            committed_audio_end: Some(2640),
        };
        assert_eq!(run(committed), ["NOW"]);
    }

    #[test]
    fn chinese_characters_are_words_even_from_bytes() {
        // 发 as three byte tokens, then 展 and two English words.
        let result = RecognizerResult {
            text: "发展 OK GO".into(),
            tokens: ["<0xE5>", "<0x8F>", "<0x91>", "展", "▁OK", "▁GO"]
                .map(String::from)
                .to_vec(),
            timestamps: Some(vec![0.0, 0.1, 0.2, 0.3, 0.4, 0.5]),
            segment: Some(0),
            start_time: Some(0.0),
            is_final: false,
        };
        let words = suffix(
            &result,
            #[cfg(feature = "native")]
            None,
            Capture::default(),
            0,
            0,
        );
        assert_eq!(words[0].timestamps, Some(0..240));
        assert_eq!(texts(words), ["发", "展", "OK", " GO"]);
    }

    #[cfg(feature = "native")]
    #[test]
    fn converts_untimed_suffix_to_hong_kong_script() {
        let result = RecognizerResult {
            text: "头发 ok go".into(),
            tokens: Vec::new(),
            timestamps: None,
            segment: Some(0),
            start_time: Some(0.0),
            is_final: false,
        };
        let hk = OpenCc::open("s2hk.json").unwrap();
        assert_eq!(
            texts(suffix(&result, Some(&hk), reserved(1), 0, 0)),
            ["髮", "ok", " go"]
        );
    }

    #[test]
    fn re_decodes_align_to_the_committed_text() {
        let mut aligner = Aligner::default();
        let mut run = |text, committed| texts(aligner.suffix(text, reserved(committed), 0));
        assert_eq!(
            run("El ice cream se derrite", 0),
            ["El", "ice", "cream", "se", "derrite"]
        );
        // Three words committed. They merge, and change case and punctuation.
        assert_eq!(
            run("el icecream, se derrite pronto", 3),
            ["se", "derrite", "pronto"]
        );
        // They split again.
        assert_eq!(
            run("El ice cream se derrite pronto.", 3),
            ["se", "derrite", "pronto."]
        );
        // One more commits; a committed word is re-heard differently.
        assert_eq!(
            run("El ice crin se derrite pronto hoy", 4),
            ["derrite", "pronto", "hoy"]
        );
        // A decode that stops short offers nothing.
        assert!(run("El ice", 4).is_empty());
    }
}
