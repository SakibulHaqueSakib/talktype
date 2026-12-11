use hound::{SampleFormat, WavReader};
use serde_json::json;
use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig, RecognizerResult};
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
const USAGE: &str =
    "Usage: talktype-cli bench --model <dir> --wav <file or dir> --threads <N> [--wer <ref.txt>]";

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Options {
    model: PathBuf,
    wav: PathBuf,
    threads: i32,
    reference: Option<PathBuf>,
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
            if !matches!(flag.as_str(), "--model" | "--wav" | "--threads" | "--wer") {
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
        Ok(Self {
            model,
            wav,
            threads,
            reference: flags.remove("--wer").map(PathBuf::from),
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

fn load_model(path: &Path, threads: i32) -> Result<(OnlineRecognizer, Duration)> {
    let model_file = |name| -> Result<Option<String>> {
        let file = path.join(name);
        if !file.is_file() {
            return Err(format!("missing model file {}", file.display()).into());
        }
        let utf8 = file.to_str().ok_or("model paths must be UTF-8")?;
        Ok(Some(utf8.into()))
    };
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
    config.model_config.transducer.encoder = model_file("encoder-epoch-99-avg-1.int8.onnx")?;
    config.model_config.transducer.decoder = model_file("decoder-epoch-99-avg-1.onnx")?;
    config.model_config.transducer.joiner = model_file("joiner-epoch-99-avg-1.int8.onnx")?;
    let load = Instant::now();
    let recognizer =
        OnlineRecognizer::create(&config).ok_or("could not create Zipformer recognizer")?;
    Ok((recognizer, load.elapsed()))
}

#[derive(Default)]
struct PartialWords(Vec<HashMap<String, f64>>);

impl PartialWords {
    fn observe(&mut self, text: &str, elapsed: f64) {
        for (index, word) in text.split_whitespace().enumerate() {
            if index == self.0.len() {
                self.0.push(HashMap::new());
            }
            let words = &mut self.0[index];
            if !words.contains_key(word) {
                words.insert(word.into(), elapsed);
            }
        }
    }

    fn finish(&mut self, result: &RecognizerResult, latencies: &mut Vec<f64>) {
        if let Some(ends) = word_ends(result) {
            for (index, (word, end)) in result.text.split_whitespace().zip(ends).enumerate() {
                if let Some(first_seen) = self.0.get(index).and_then(|words| words.get(word)) {
                    latencies.push((first_seen - end).max(0.0) * 1_000.0);
                }
            }
        }
        self.0.clear();
    }
}

fn word_ends(result: &RecognizerResult) -> Option<Vec<f64>> {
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
    for (token, &time) in result.tokens.iter().zip(times) {
        for character in token.chars() {
            if character.is_whitespace() || character == '▁' {
                if !word.is_empty() {
                    words.push((std::mem::take(&mut word), end));
                }
            } else {
                word.push(character);
                end = offset + f64::from(time) + TOKEN_FRAME_S;
            }
        }
    }
    if !word.is_empty() {
        words.push((word, end));
    }

    // Match the token grouping against the emitted transcript before using timestamps.
    words
        .iter()
        .map(|(word, _)| word.as_str())
        .eq(result.text.split_whitespace())
        .then(|| words.into_iter().map(|(_, end)| end).collect())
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

struct Measurement {
    transcript: String,
    latencies_ms: Vec<f64>,
    audio_s: f64,
    rtf: f64,
}

fn measure(recognizer: &OnlineRecognizer, path: &Path) -> Result<Measurement> {
    let mut samples = pcm_samples(path)?;
    let stream = recognizer.create_stream();
    let mut segments = Vec::new();
    let mut partial = PartialWords::default();
    let mut latencies = Vec::new();
    let mut processing = Duration::ZERO;
    let mut fed = 0;
    let mut chunk = Vec::with_capacity(CHUNK_SAMPLES);
    let playback = Instant::now();

    loop {
        chunk.clear();
        for sample in samples.by_ref().take(CHUNK_SAMPLES) {
            let sample = sample?;
            if !sample.is_finite() {
                return Err("WAV contains a non-finite sample".into());
            }
            chunk.push(sample);
        }
        if chunk.is_empty() {
            break;
        }

        fed += chunk.len();
        let due = Duration::from_secs_f64(fed as f64 / f64::from(SAMPLE_RATE));
        thread::sleep(due.saturating_sub(playback.elapsed()));

        let work = Instant::now();
        stream.accept_waveform(SAMPLE_RATE as i32, &chunk);
        while recognizer.is_ready(&stream) {
            recognizer.decode(&stream);
            let result = recognizer
                .get_result(&stream)
                .ok_or("could not read partial result")?;
            partial.observe(&result.text, playback.elapsed().as_secs_f64());
            if recognizer.is_endpoint(&stream) {
                partial.finish(&result, &mut latencies);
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
    partial.finish(&result, &mut latencies);
    if !result.text.trim().is_empty() {
        segments.push(result.text);
    }
    processing += work.elapsed();

    let audio_s = fed as f64 / f64::from(SAMPLE_RATE);
    latencies.sort_by(f64::total_cmp);
    Ok(Measurement {
        transcript: segments.join(" "),
        latencies_ms: latencies,
        audio_s,
        rtf: processing.as_secs_f64() / audio_s,
    })
}

fn percentile(sorted: &[f64], fraction: f64) -> Option<f64> {
    let rank = (sorted.len() as f64 * fraction).ceil() as usize;
    rank.checked_sub(1).map(|index| sorted[index])
}

fn normalize(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|word| {
            word.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|word| !word.is_empty())
        .collect()
}

fn word_error_rate(reference: &[String], transcript: &str) -> f64 {
    let hypothesis = normalize(transcript);
    let mut previous: Vec<_> = (0..=hypothesis.len()).collect();
    let mut current = previous.clone();
    for (row, expected) in reference.iter().enumerate() {
        current[0] = row + 1;
        for (column, actual) in hypothesis.iter().enumerate() {
            current[column + 1] = (previous[column] + usize::from(expected != actual))
                .min(previous[column + 1] + 1)
                .min(current[column] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[hypothesis.len()] as f64 / reference.len() as f64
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

fn run(options: Options) -> Result<()> {
    let files = wav_paths(&options.wav)?;
    let reference = options.reference.map(fs::read_to_string).transpose()?;
    let reference = reference.as_deref().map(normalize);
    if reference.as_ref().is_some_and(Vec::is_empty) {
        return Err("WER reference must contain at least one word".into());
    }

    let (recognizer, load_time) = load_model(&options.model, options.threads)?;
    let load_ms = load_time.as_secs_f64() * 1_000.0;
    eprintln!(
        "{:>7} {:>9} {:>9} {:>12} {:>7} {:>9} {:>10} {:>9}  WAV",
        "Audio s", "p50 ms", "p95 ms", "Timed words", "RTF", "Load ms", "RSS MiB", "WER %"
    );

    let display = |value: Option<f64>| value.map_or_else(|| "-".into(), |n| format!("{n:.2}"));
    for path in files {
        let result =
            measure(&recognizer, &path).map_err(|err| format!("{}: {err}", path.display()))?;
        let p50 = percentile(&result.latencies_ms, 0.50);
        let p95 = percentile(&result.latencies_ms, 0.95);
        let word_count = result.transcript.split_whitespace().count();
        let timed_words = result.latencies_ms.len();
        let rss = peak_rss_kib()?;
        let wer = reference
            .as_deref()
            .map(|text| word_error_rate(text, &result.transcript));
        eprintln!(
            "{:>7.2} {:>9} {:>9} {:>12} {:>7.3} {:>9.2} {:>10.2} {:>9}  {}",
            result.audio_s,
            display(p50),
            display(p95),
            format!("{timed_words}/{word_count}"),
            result.rtf,
            load_ms,
            rss as f64 / 1_024.0,
            display(wer.map(|value| value * 100.0)),
            path.display()
        );
        println!(
            "{}",
            json!({
                "wav": path.to_string_lossy(),
                "threads": options.threads,
                "audio_seconds": result.audio_s,
                "partial_latency_p50_ms": p50,
                "partial_latency_p95_ms": p95,
                "timed_words": timed_words,
                "words": word_count,
                "rtf": result.rtf,
                "cold_model_load_ms": load_ms,
                "peak_rss_kib": rss,
                "wer": wer,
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
        let mut partial = PartialWords::default();
        partial.observe("HE", 2.25);
        partial.observe("HELLO", 2.50);
        partial.observe("HELLO HELLO", 3.00);
        partial.observe("HELLO HELLO", 3.25);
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
        partial.finish(&result, &mut latencies);
        assert_eq!(latencies.len(), 2);
        assert!(latencies.iter().all(|ms| (ms - 210.0).abs() < 0.001));
    }
}
