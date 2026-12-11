use hound::{SampleFormat, WavReader};
use serde_json::json;
use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig, RecognizerResult};
use talktype_core::agc::Agc;
mod canary;
mod scoring;
use scoring::{Metric, References};
use std::collections::HashMap;
use std::env;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

const SAMPLE_RATE: u32 = 16_000;
const CHUNK_SAMPLES: usize = SAMPLE_RATE as usize / 10;
const TAIL_SAMPLES: usize = SAMPLE_RATE as usize / 2;
const TOKEN_FRAME_S: f64 = 0.04;
const USAGE: &str = "Usage: talktype-cli bench --model <dir> --wav <file or dir> --threads <N> [--agc on|off] [--wer <ref> | --cer <ref>] [--canary-vad <silero.onnx> --cadence-ms <300|500>]\n\
     AGC defaults to on.\n\
     References can be plain text or TSV (WAV basename, tab, transcript). CER uses ICU uconv (Hant-Hans).";

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Options {
    model: PathBuf,
    wav: PathBuf,
    threads: i32,
    agc: bool,
    reference: Option<(Metric, PathBuf)>,
    canary: Option<(PathBuf, usize)>,
}

impl Options {
    fn parse(args: impl Iterator<Item = std::ffi::OsString>) -> Result<Self> {
        let mut args = args;
        if args.next().as_deref() != Some("bench".as_ref()) {
            return Err("expected bench subcommand".into());
        }

        let mut flags = HashMap::new();
        while let Some(flag) = args.next() {
            let flag = flag.to_string_lossy().into_owned();
            if !matches!(
                flag.as_str(),
                "--model"
                    | "--wav"
                    | "--threads"
                    | "--agc"
                    | "--wer"
                    | "--cer"
                    | "--canary-vad"
                    | "--cadence-ms"
            ) {
                return Err(format!("unknown option {flag}").into());
            }
            let value = args
                .next()
                .ok_or_else(|| format!("missing value for {flag}"))?;
            if flags.insert(flag.clone(), value).is_some() {
                return Err(format!("duplicate option {flag}").into());
            }
        }

        let mut required = |flag| {
            flags
                .remove(flag)
                .ok_or_else(|| format!("{flag} is required"))
        };
        let model = required("--model")?.into();
        let wav = required("--wav")?.into();
        let threads = required("--threads")?
            .to_str()
            .and_then(|value| value.parse::<i32>().ok())
            .filter(|&value| value > 0)
            .ok_or("--threads must be a positive integer")?;
        let agc = match flags.remove("--agc") {
            None => true,
            Some(value) if value == "on" => true,
            Some(value) if value == "off" => false,
            Some(_) => return Err("--agc must be on or off".into()),
        };
        let reference = match (flags.remove("--wer"), flags.remove("--cer")) {
            (Some(_), Some(_)) => return Err("choose one of --wer and --cer".into()),
            (Some(path), None) => Some((Metric::Wer, path.into())),
            (None, Some(path)) => Some((Metric::Cer, path.into())),
            (None, None) => None,
        };
        let canary = match (flags.remove("--canary-vad"), flags.remove("--cadence-ms")) {
            (Some(vad), Some(cadence)) => {
                let cadence = cadence
                    .to_str()
                    .and_then(|value| value.parse().ok())
                    .filter(|&value| matches!(value, 300 | 500))
                    .ok_or("--cadence-ms must be 300 or 500")?;
                if matches!(reference, Some((Metric::Cer, _))) {
                    return Err("Spanish Canary mode scores words; use --wer".into());
                }
                Some((vad.into(), cadence))
            }
            (None, None) => None,
            _ => return Err("--canary-vad and --cadence-ms must be provided together".into()),
        };
        Ok(Self {
            model,
            wav,
            threads,
            agc,
            reference,
            canary,
        })
    }
}

fn wav_paths(path: &Path) -> Result<Vec<PathBuf>> {
    if path.is_file() {
        return Ok(vec![path.to_owned()]);
    }

    let mut paths = Vec::new();
    for entry in path.read_dir()? {
        let path = entry?.path();
        if path.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
        {
            paths.push(path);
        }
    }
    paths.sort();
    if paths.is_empty() {
        return Err(format!("no WAV files in {}", path.display()).into());
    }
    Ok(paths)
}

fn model_path(path: &Path) -> Result<Option<String>> {
    if !path.is_file() {
        return Err(format!("missing model file {}", path.display()).into());
    }
    let utf8 = path.to_str().ok_or("model paths must be UTF-8")?;
    Ok(Some(utf8.into()))
}

fn load_model(path: &Path, threads: i32) -> Result<(OnlineRecognizer, Duration, bool)> {
    let model_file = |name| model_path(&path.join(name));
    let mut config = OnlineRecognizerConfig {
        decoding_method: Some("greedy_search".into()),
        enable_endpoint: true,
        rule1_min_trailing_silence: 2.4,
        rule2_min_trailing_silence: 0.6,
        rule3_min_utterance_length: 20.0,
        ..Default::default()
    };
    config.model_config.num_threads = threads;
    config.model_config.tokens = model_file("tokens.txt")?;
    let transducers = [
        (
            "encoder-epoch-99-avg-1.int8.onnx",
            "decoder-epoch-99-avg-1.onnx",
            "joiner-epoch-99-avg-1.int8.onnx",
        ),
        (
            "encoder-epoch-20-avg-1-chunk-16-left-128.int8.onnx",
            "decoder-epoch-20-avg-1-chunk-16-left-128.onnx",
            "joiner-epoch-20-avg-1-chunk-16-left-128.int8.onnx",
        ),
        ("encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx"),
        ("encoder.onnx", "decoder.onnx", "joiner.onnx"),
    ];
    let transducer = transducers
        .into_iter()
        .find(|&(_, _, joiner)| path.join(joiner).is_file());
    if let Some((encoder, decoder, joiner)) = transducer {
        config.model_config.transducer.encoder = model_file(encoder)?;
        config.model_config.transducer.decoder = model_file(decoder)?;
        config.model_config.transducer.joiner = model_file(joiner)?;
    } else {
        config.model_config.paraformer.encoder = model_file("encoder.int8.onnx")?;
        config.model_config.paraformer.decoder = model_file("decoder.int8.onnx")?;
    }
    let load = Instant::now();
    let recognizer =
        OnlineRecognizer::create(&config).ok_or("could not create online recognizer")?;
    Ok((recognizer, load.elapsed(), transducer.is_some()))
}

#[derive(Default)]
struct Partials(Vec<HashMap<String, f64>>);

fn latency_units(text: &str, characters: bool) -> Vec<String> {
    if characters {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .map(String::from)
            .collect()
    } else {
        text.split_whitespace().map(String::from).collect()
    }
}

impl Partials {
    fn observe(&mut self, text: &str, elapsed: f64, characters: bool) {
        self.observe_units(latency_units(text, characters), elapsed);
    }

    fn observe_units(&mut self, units: Vec<String>, elapsed: f64) {
        for (index, unit) in units.into_iter().enumerate() {
            if index == self.0.len() {
                self.0.push(HashMap::new());
            }
            let words = &mut self.0[index];
            words.entry(unit).or_insert(elapsed);
        }
    }

    fn finish(
        &mut self,
        result: &RecognizerResult,
        latencies: &mut Vec<f64>,
        characters: bool,
    ) -> Option<f64> {
        let ends = unit_ends(result, characters);
        if let Some(ends) = &ends {
            for (index, (unit, end)) in ends.iter().enumerate() {
                if let Some(first_seen) = self.first_seen(index, unit) {
                    latencies.push((first_seen - end).max(0.0) * 1_000.0);
                }
            }
        }
        self.0.clear();
        ends?.last().map(|&(_, end)| end)
    }

    fn first_seen(&self, index: usize, unit: &str) -> Option<f64> {
        self.0.get(index)?.get(unit).copied()
    }
}

fn unit_ends(result: &RecognizerResult, characters: bool) -> Option<Vec<(String, f64)>> {
    let times = result.timestamps.as_ref()?;
    if times.len() != result.tokens.len() {
        return None;
    }

    // Zipformer provides token frames. Use the end of the last token's 40 ms
    // frame as the word-end estimate, offset by the current segment's start.
    let offset = f64::from(result.start_time.unwrap_or_default());
    let mut words = Vec::new();
    let mut word = String::new();
    let mut end = 0.0;
    let mut bytes = Vec::with_capacity(4);
    for (token, &time) in result.tokens.iter().zip(times) {
        // SentencePiece byte fallback emits a separate timestamp for each UTF-8 byte.
        // The completed character inherits the timestamp of its last byte.
        let byte = token
            .strip_prefix("<0x")
            .and_then(|hex| hex.strip_suffix('>'))
            .filter(|hex| hex.len() == 2)
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        let token = if let Some(byte) = byte {
            bytes.push(byte);
            match std::str::from_utf8(&bytes) {
                Ok(text) => text,
                Err(err) if err.error_len().is_none() => continue,
                Err(_) => return None,
            }
        } else if bytes.is_empty() {
            token
        } else {
            return None;
        };
        for character in token.chars() {
            if character.is_whitespace() || character == '▁' {
                if !word.is_empty() {
                    words.push((std::mem::take(&mut word), end));
                }
            } else if characters {
                words.push((character.into(), offset + f64::from(time) + TOKEN_FRAME_S));
            } else {
                word.push(character);
                end = offset + f64::from(time) + TOKEN_FRAME_S;
            }
        }
        bytes.clear();
    }
    if !bytes.is_empty() {
        return None;
    }
    if !word.is_empty() {
        words.push((word, end));
    }

    // Match the token grouping against the emitted transcript before using timestamps.
    words
        .iter()
        .map(|(word, _)| word.as_str())
        .eq(latency_units(&result.text, characters)
            .iter()
            .map(String::as_str))
        .then_some(words)
}

fn pcm_samples(path: &Path) -> Result<impl Iterator<Item = hound::Result<f32>>> {
    let wav = WavReader::open(path)?;
    let spec = wav.spec();
    if spec.sample_rate != SAMPLE_RATE || spec.channels != 1 || wav.duration() == 0 {
        return Err("expected a non-empty 16 kHz mono WAV".into());
    }
    let scale = 2.0_f32.powi(i32::from(spec.bits_per_sample) - 1);
    let samples: Box<dyn Iterator<Item = _>> = match spec.sample_format {
        SampleFormat::Int => Box::new(
            wav.into_samples::<i32>()
                .map(move |sample| sample.map(|sample| sample as f32 / scale)),
        ),
        SampleFormat::Float => Box::new(wav.into_samples::<f32>()),
    };
    Ok(samples)
}

fn read_chunk(
    samples: &mut impl Iterator<Item = hound::Result<f32>>,
    chunk: &mut Vec<f32>,
) -> Result<()> {
    chunk.clear();
    for sample in samples.take(CHUNK_SAMPLES) {
        let sample = sample?;
        if !sample.is_finite() {
            return Err("WAV contains a non-finite sample".into());
        }
        chunk.push(sample);
    }
    Ok(())
}

fn audio_seconds(samples: usize) -> f64 {
    samples as f64 / f64::from(SAMPLE_RATE)
}

fn await_audio(playback: Instant, fed: usize) {
    let due = Duration::from_secs_f64(audio_seconds(fed));
    thread::sleep(due.saturating_sub(playback.elapsed()));
}

struct Measurement {
    transcript: String,
    latencies_ms: Vec<f64>,
    segment_final_ms: Vec<f64>,
    audio_s: f64,
    rtf: f64,
    first_partial_ms: Option<f64>,
    audio_end_to_final_ms: Option<f64>,
}

fn measure(
    recognizer: &OnlineRecognizer,
    path: &Path,
    characters: bool,
    agc: bool,
) -> Result<Measurement> {
    let mut samples = pcm_samples(path)?;
    let stream = recognizer.create_stream();
    let mut segments = Vec::new();
    let mut partial = Partials::default();
    let mut first_partial = None;
    let mut latencies = Vec::new();
    let mut segment_final_ms = Vec::new();
    let mut processing = Duration::ZERO;
    let mut fed = 0;
    let mut level = Agc::default();
    let mut chunk = Vec::with_capacity(CHUNK_SAMPLES);
    let playback = Instant::now();

    loop {
        read_chunk(&mut samples, &mut chunk)?;
        if chunk.is_empty() {
            break;
        }
        fed += chunk.len();
        await_audio(playback, fed);

        let work = Instant::now();
        if agc {
            level.apply(&mut chunk);
        }
        stream.accept_waveform(SAMPLE_RATE as i32, &chunk);
        while recognizer.is_ready(&stream) {
            recognizer.decode(&stream);
            let result = recognizer
                .get_result(&stream)
                .ok_or("could not read partial result")?;
            let elapsed = playback.elapsed().as_secs_f64();
            if !result.text.trim().is_empty() {
                first_partial.get_or_insert(elapsed * 1_000.0);
            }
            partial.observe(&result.text, elapsed, characters);
            if recognizer.is_endpoint(&stream) {
                if let Some(end) = partial.finish(&result, &mut latencies, characters) {
                    segment_final_ms.push((elapsed - end).max(0.0) * 1_000.0);
                }
                if !result.text.trim().is_empty() {
                    segments.push(result.text);
                }
                recognizer.reset(&stream);
            }
        }
        processing += work.elapsed();
    }

    let work = Instant::now();
    stream.accept_waveform(SAMPLE_RATE as i32, &[0.0; TAIL_SAMPLES]);
    stream.input_finished();
    while recognizer.is_ready(&stream) {
        recognizer.decode(&stream);
    }
    let result = recognizer
        .get_result(&stream)
        .ok_or("could not read final result")?;
    if let Some(end) = partial.finish(&result, &mut latencies, characters) {
        segment_final_ms.push((playback.elapsed().as_secs_f64() - end).max(0.0) * 1_000.0);
    }
    if !result.text.trim().is_empty() {
        segments.push(result.text);
    }
    processing += work.elapsed();
    let finalized_s = playback.elapsed().as_secs_f64();

    let audio_s = audio_seconds(fed);
    latencies.sort_by(f64::total_cmp);
    Ok(Measurement {
        transcript: segments.join(" "),
        latencies_ms: latencies,
        segment_final_ms,
        audio_s,
        rtf: processing.as_secs_f64() / audio_s,
        first_partial_ms: first_partial,
        audio_end_to_final_ms: (!segments.is_empty())
            .then_some((finalized_s - audio_s).max(0.0) * 1_000.0),
    })
}

fn percentile(sorted: &[f64], fraction: f64) -> Option<f64> {
    let rank = (sorted.len() as f64 * fraction).ceil() as usize;
    rank.checked_sub(1).map(|index| sorted[index])
}

fn peak_rss_kib() -> Result<u64> {
    let status = fs::read_to_string("/proc/self/status")?;
    Ok(status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|line| line.split_whitespace().next())
        .ok_or("VmHWM unavailable in /proc/self/status")?
        .parse()?)
}

enum BenchModel {
    Online(OnlineRecognizer, bool),
    Canary(canary::Canary),
}

fn run(options: Options) -> Result<()> {
    let files = wav_paths(&options.wav)?;
    let metric = options.reference.as_ref().map(|(metric, _)| *metric);
    let references = options
        .reference
        .map(|(_, path)| References::read(&path))
        .transpose()?;
    let references = files
        .iter()
        .map(|path| {
            references
                .as_ref()
                .map(|refs| refs.for_wav(path))
                .transpose()
        })
        .collect::<Result<Vec<_>>>()?;
    let characters = matches!(metric, Some(Metric::Cer));

    let (recognizer, load_time) = match &options.canary {
        Some((vad, cadence)) => {
            let start = Instant::now();
            let model = canary::Canary::load(&options.model, vad, options.threads, *cadence)?;
            (BenchModel::Canary(model), start.elapsed())
        }
        None => {
            let (model, time, timestamped) = load_model(&options.model, options.threads)?;
            (BenchModel::Online(model, timestamped), time)
        }
    };
    let load_ms = load_time.as_secs_f64() * 1_000.0;
    eprintln!(
        "{:>7} {:>9} {:>9} {:>12} {:>11} {:>11} {:>11} {:>7} {:>9} {:>10} {:>9}  WAV",
        "Audio s",
        "p50 ms",
        "p95 ms",
        "Latency",
        "First ms",
        "Final ms",
        "Timed units",
        "RTF",
        "Load ms",
        "RSS MiB",
        metric.map_or("Error %", Metric::label)
    );

    let display = |value: Option<f64>| value.map_or_else(|| "-".into(), |n| format!("{n:.2}"));
    for (path, reference) in files.into_iter().zip(references) {
        let result = match &recognizer {
            BenchModel::Online(model, _) => measure(model, &path, characters, options.agc),
            BenchModel::Canary(model) => model.measure(&path, options.agc),
        }
        .map_err(|err| format!("{}: {err}", path.display()))?;
        let partial_p50 = percentile(&result.latencies_ms, 0.50);
        let partial_p95 = percentile(&result.latencies_ms, 0.95);
        let (p50, p95, latency_kind) = match (partial_p50, partial_p95) {
            _ if options.canary.is_some() => (partial_p50, partial_p95, "segment end"),
            (Some(_), Some(_)) => (
                partial_p50,
                partial_p95,
                if characters {
                    "char frame"
                } else {
                    "word frame"
                },
            ),
            _ if matches!(recognizer, BenchModel::Online(_, false)) => (
                result.audio_end_to_final_ms,
                result.audio_end_to_final_ms,
                "estimated",
            ),
            _ => (
                None,
                None,
                if characters {
                    "char frame"
                } else {
                    "word frame"
                },
            ),
        };
        let word_count = if options.canary.is_some() {
            Metric::Wer
                .normalize(&result.transcript)?
                .split_whitespace()
                .count()
        } else {
            result.transcript.split_whitespace().count()
        };
        let unit_count = if characters {
            latency_units(&result.transcript, true).len()
        } else {
            word_count
        };
        let timed_units = result.latencies_ms.len();
        let rss = peak_rss_kib()?;
        let score = metric
            .zip(reference)
            .map(|(metric, reference)| metric.score(reference, &result.transcript))
            .transpose()
            .map_err(|err| format!("{}: {err}", path.display()))?;
        let rate = score.as_ref().map(scoring::Score::rate);
        eprintln!(
            "{:>7.2} {:>9} {:>9} {:>12} {:>11} {:>11} {:>11} {:>7.3} {:>9.2} {:>10.2} {:>9}  {}",
            result.audio_s,
            display(p50),
            display(p95),
            latency_kind,
            display(result.first_partial_ms),
            display(result.audio_end_to_final_ms),
            format!("{timed_units}/{unit_count}"),
            result.rtf,
            load_ms,
            rss as f64 / 1_024.0,
            display(rate.map(|value| value * 100.0)),
            path.display()
        );
        println!(
            "{}",
            json!({
                "wav": path.to_string_lossy(),
                "threads": options.threads,
                "agc": options.agc,
                "audio_seconds": result.audio_s,
                "partial_latency_p50_ms": partial_p50,
                "partial_latency_p95_ms": partial_p95,
                "partial_latency_samples_ms": result.latencies_ms,
                "latency_kind": latency_kind,
                "first_partial_ms": result.first_partial_ms,
                "audio_end_to_final_ms": result.audio_end_to_final_ms,
                "segment_end_to_final_samples_ms": result.segment_final_ms,
                "cadence_ms": options.canary.as_ref().map(|(_, ms)| ms),
                "timed_units": timed_units,
                "units": unit_count,
                "timed_words": (!characters).then_some(timed_units),
                "words": word_count,
                "rtf": result.rtf,
                "cold_model_load_ms": load_ms,
                "peak_rss_kib": rss,
                "wer": rate.filter(|_| !characters),
                "cer": rate.filter(|_| characters),
                "edits": score.as_ref().map(|score| score.edits),
                "reference_units": score.as_ref().map(|score| score.units),
                "transcript": result.transcript,
            })
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args == ["--help"] || args == ["bench", "--help"] {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let options = match Options::parse(args.into_iter()) {
        Ok(options) => options,
        Err(err) => {
            eprintln!("{err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latency_tracks_first_matching_partial_per_word_position() {
        let mut partial = Partials::default();
        partial.observe("HE", 2.25, false);
        partial.observe("HELLO", 2.50, false);
        partial.observe("HELLO HELLO", 3.00, false);
        partial.observe("HELLO HELLO", 3.25, false);
        let result = RecognizerResult {
            text: "HELLO HELLO WORLD".into(),
            tokens: ["▁HE", "LLO", "▁HELLO", "▁WORLD"]
                .map(String::from)
                .to_vec(),
            timestamps: Some(vec![0.0, 0.25, 0.75, 1.0]),
            segment: Some(1),
            start_time: Some(2.0),
            is_final: true,
        };
        let mut latencies = Vec::new();
        partial.finish(&result, &mut latencies, false);
        assert_eq!(latencies.len(), 2);
        assert!(latencies.iter().all(|ms| (ms - 210.0).abs() < 0.001));
    }

    #[test]
    fn character_timing_decodes_sentencepiece_byte_fallback() {
        let result = RecognizerResult {
            text: "布鲁".into(),
            tokens: ["布", "<0xE9>", "<0xB2>", "<0x81>"]
                .map(String::from)
                .to_vec(),
            timestamps: Some(vec![0.0, 0.125, 0.25, 0.375]),
            segment: Some(0),
            start_time: Some(0.0),
            is_final: true,
        };
        assert_eq!(
            unit_ends(&result, true).unwrap(),
            vec![
                ("布".into(), TOKEN_FRAME_S),
                ("鲁".into(), 0.375 + TOKEN_FRAME_S)
            ],
        );
    }
}
