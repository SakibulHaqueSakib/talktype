use std::sync::Mutex;
use std::time::{Duration, Instant};

use talktype_engine::{
    Status,
    perf::{log, take},
};

static LAST: Mutex<Option<String>> = Mutex::new(None);

#[derive(Default)]
pub struct Session {
    chunks: u64,
    peak_queue: usize,
    processing: [Metric; 5],
    first_tentative: Metric,
    end_commit: Metric,
    speech_start: Option<Instant>,
    last_voice: Option<Instant>,
    tentative_ms: Option<f64>,
    commit_ms: Option<f64>,
    saw_tentative: bool,
    endpoint: bool,
    /// Translating: the commit comes after the endpoint (once the translation is done), so the
    /// utterance stays open until it has.
    pub waits_for_commit: bool,
    noise_energy: Option<f32>,
}

#[derive(Default)]
struct Metric {
    count: u64,
    sum: f64,
    max: f64,
}

impl Metric {
    fn add(&mut self, value: f64) {
        self.count += 1;
        self.sum += value;
        self.max = self.max.max(value);
    }

    fn summary(&self) -> String {
        if self.count == 0 {
            return "-".into();
        }
        format!(
            "{:.2}/{:.2}/{}",
            self.sum / self.count as f64,
            self.max,
            self.count
        )
    }
}

impl Session {
    /// Estimate audible speech boundaries using 10 ms windows on the raw capture.
    /// This only measures latency. Silero still decides which audio is speech.
    pub fn capture(&mut self, samples: &[f32], capture_end: Instant) {
        const WINDOW: usize = talktype_engine::SAMPLE_RATE as usize / 100;
        const MIN_MEAN_SQUARE: f32 = 0.000_000_32; // about -65 dBFS
        for (i, window) in samples.chunks(WINDOW).enumerate() {
            let mean_square =
                window.iter().map(|sample| sample * sample).sum::<f32>() / window.len() as f32;
            // Follow a lower envelope. A pause can lower the floor quickly,
            // while sustained speech cannot raise it enough to hide itself.
            let noise = self.noise_energy.get_or_insert(mean_square);
            let threshold = (*noise * 8.0).max(MIN_MEAN_SQUARE);
            *noise += (mean_square - *noise).min(*noise * 0.001) * 0.1;
            if mean_square < threshold {
                continue;
            }
            let end = samples.len() - (i * WINDOW + window.len());
            let frame_time = |remaining: usize| {
                capture_end
                    - Duration::from_secs_f64(
                        remaining as f64 / f64::from(talktype_engine::SAMPLE_RATE),
                    )
            };
            self.speech_start
                .get_or_insert_with(|| frame_time(end + window.len()));
            self.last_voice = Some(frame_time(end));
        }
    }

    pub fn tentative(&mut self) {
        if !self.saw_tentative
            && let Some(start) = self.speech_start
        {
            let value = ms(start.elapsed());
            self.first_tentative.add(value);
            self.tentative_ms = Some(value);
            self.saw_tentative = true;
        }
    }

    pub fn commit(&mut self) {
        if let Some(last) = self.last_voice {
            // Stable words can be committed during active speech. Measure the
            // end-of-speech commit only when the stream actually closes.
            self.commit_ms = Some(ms(last.elapsed()));
        }
    }

    pub fn endpoint(&mut self) {
        self.endpoint = true;
    }

    pub fn chunk(&mut self, samples: usize, age: Duration, queued: Duration, depth: usize) {
        self.chunks += 1;
        self.peak_queue = self.peak_queue.max(depth);
        let times = take();
        let values = [
            ms(age),
            ms(queued),
            times.decode_us as f64 / 1_000.0,
            times.punctuation_us as f64 / 1_000.0,
            times.text_ops_us as f64 / 1_000.0,
        ];
        for (metric, value) in self.processing.iter_mut().zip(values) {
            metric.add(value);
        }
        let tentative = display(self.tentative_ms.take());
        let commit = display(self.close_utterance());
        let [capture, wait, decode, punct, apply] = values;
        log(&format!(
            "chunk={} samples={samples} capture_to_push_ms={capture:.2} queue_depth={depth} queue_wait_ms={wait:.2} decode_ms={decode:.2} punct_ms={punct:.2} text_ops_ms={apply:.2} speech_start_to_tentative_ms={tentative} speech_end_to_commit_ms={commit}",
            self.chunks,
        ));
    }

    fn close_utterance(&mut self) -> Option<f64> {
        let commit = self.commit_ms.take();
        if !self.endpoint || (self.waits_for_commit && commit.is_none()) {
            return None;
        }
        self.endpoint = false;
        self.speech_start = None;
        self.last_voice = None;
        self.saw_tentative = false;
        if let Some(value) = commit {
            self.end_commit.add(value);
        }
        commit
    }

    pub fn finish(&mut self) {
        let times = take();
        let tentative = display(self.tentative_ms.take());
        let commit = display(self.close_utterance());
        log(&format!(
            "flush decode_ms={:.2} punct_ms={:.2} text_ops_ms={:.2} speech_start_to_tentative_ms={tentative} speech_end_to_commit_ms={commit}",
            times.decode_us as f64 / 1_000.0,
            times.punctuation_us as f64 / 1_000.0,
            times.text_ops_us as f64 / 1_000.0,
        ));
        let [capture, queue, decode, punct, apply] =
            self.processing.each_ref().map(Metric::summary);
        let info = format!(
            "summary chunks={} peak_queue={} avg/max/count_ms capture_to_push={capture} queue_wait={queue} decode={decode} punct={punct} text_ops={apply} speech_start_to_tentative={} speech_end_to_commit={}",
            self.chunks,
            self.peak_queue,
            self.first_tentative.summary(),
            self.end_commit.summary(),
        );
        log(&info);
        *LAST.lock().unwrap_or_else(|error| error.into_inner()) = Some(info);
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

fn display(value: Option<f64>) -> String {
    value.map_or_else(|| "-".into(), |ms| format!("{ms:.2}"))
}

pub fn report() {
    let last = LAST.lock().unwrap_or_else(|error| error.into_inner());
    log(&format!(
        "report {}",
        last.as_deref().unwrap_or("no completed session")
    ));
}

pub fn command_outcome(status: &Status) {
    let outcome = match status {
        Status::Erased(_) => "erased",
        Status::PutBack(_) => "put_back",
        Status::LineBreak => "line_break",
        Status::Stopped => "stopped",
        Status::NotACommand(heard) => {
            log(&format!("command outcome=not_a_command heard={heard:?}"));
            return;
        }
        Status::CommandCancelled(_) => "cancelled",
        Status::Refused(_) => "refused",
        Status::Original { source, ms } => {
            log(&format!(
                "translate ms={ms} source_chars={}",
                source.chars().count()
            ));
            return;
        }
        Status::TranslationFailed { error, .. } => {
            log(&format!("translate failed error={error:?}"));
            return;
        }
        _ => return,
    };
    log(&format!("command outcome={outcome}"));
}
