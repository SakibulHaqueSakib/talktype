//! talktype-dictate: press Ctrl+Shift+Space, speak English, and the words are
//! typed into the focused X11 window, as spoken or translated.

mod asr;
mod audio;
mod punct;
mod punct47;
mod translate;
mod vad;
mod x11;

use std::collections::HashMap;
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::sleep;
use std::time::{Duration, Instant};

use sherpa_onnx::{OnlineRecognizer, OnlineStream, VoiceActivityDetector, Wave};
use talktype_core::agc::Agc;
use talktype_core::{CommitPolicy, Config, Event, SinkAck, TextOp, TextOpKind, Translation};
use talktype_mt::Lang;

use audio::{Mic, SAMPLE_RATE};
use vad::Gate;
use x11::X11;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const CHUNK: usize = SAMPLE_RATE as usize / 10;
const MODELS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../models/cache");
const ASR_MODEL: &str = "sherpa-onnx-streaming-zipformer-en-2023-06-21";
const VAD_MODEL: &str = "silero_vad.onnx";
/// What is spoken. Only English until the other recognizers are wired in.
const SOURCE: Lang = Lang::En;
const USAGE: &str =
    "Usage: talktype-dictate [--punct 47|en] [--translate-to <lang>] [--model <dir>]
       talktype-dictate --type <text>   type text into the focused window and exit
       talktype-dictate --transcribe [--no-vad] [--realtime] <wav>...
                                        print what dictating each file would type
       talktype-dictate --punctuate [--whole]
                                        punctuate lines of words from stdin as
                                        dictation would (--whole: all at once)
       talktype-dictate --translate-to <lang> --translate
                                        translate lines of English from stdin
--punct picks the punctuation model: 47 (47 languages, default) or en (English).
--translate-to types a translation of what you say: es, bn, zh (zh-Hans),
zh-Hant or yue (written Chinese, Hong Kong characters).
Ctrl+Shift+Space starts and stops dictation; Ctrl+C quits.";

/// Where committed text goes.
trait Sink {
    /// The focused editor, or 0 for none.
    fn focused(&self) -> u32;
    /// On failure, returns the number of bytes typed and the reason.
    fn type_text(&mut self, window: u32, text: &str) -> std::result::Result<(), (usize, String)>;
    /// The last text this sink typed into `window`, or "".
    fn typed_before(&self, window: u32) -> &str;
}

struct Models {
    recognizer: OnlineRecognizer,
    /// None runs the recognizer on all audio.
    vad: Option<VoiceActivityDetector>,
    /// None types what was said.
    translate_to: Option<Lang>,
}

impl Models {
    fn load(asr_dir: &Path, gated: bool, options: Options) -> Result<Self> {
        let cache = Path::new(MODELS);
        punct::load(options.punct, cache)?;
        if let Some(target) = options.translate_to {
            translate::start(cache, SOURCE, target)?;
        }
        Ok(Self {
            translate_to: options.translate_to,
            recognizer: asr::load(asr_dir)?,
            vad: gated
                .then(|| vad::load(&cache.join(VAD_MODEL)))
                .transpose()?,
        })
    }
}

/// Command-line choices that apply to every session.
#[derive(Clone, Copy)]
struct Options {
    punct: punct::Backend,
    translate_to: Option<Lang>,
}

/// One dictation, from hotkey to hotkey.
struct Session<'a> {
    recognizer: &'a OnlineRecognizer,
    gate: Option<Gate<'a>>,
    agc: Agc,
    stream: OnlineStream,
    /// The policy generation whose audio `stream` holds.
    generation: u64,
    policy: CommitPolicy,
    editor: u32,
    audio: Vec<f32>,
    samples_fed: u64,
    copies_shown: usize,
    /// Core types nothing until a segment ends, so the words heard so far
    /// are shown from here.
    translating: bool,
}

impl<'a> Session<'a> {
    fn new(models: &'a Models, editor: u32, sink: &impl Sink) -> Self {
        let config = Config {
            format: Some(punct::format),
            translation: models.translate_to.map(|target| Translation {
                target: translate::language(target),
                translate: translate::hook,
            }),
            ..Config::default()
        };
        let mut policy = CommitPolicy::new(editor.into(), config);
        policy.seed_ledger(sink.typed_before(editor));
        Self {
            recognizer: &models.recognizer,
            gate: models.vad.as_ref().map(Gate::new),
            agc: Agc::default(),
            stream: models.recognizer.create_stream(),
            generation: 0,
            policy,
            editor,
            audio: Vec::new(),
            samples_fed: 0,
            copies_shown: 0,
            translating: models.translate_to.is_some(),
        }
    }

    /// Process newly captured audio. Returns false once typing has failed.
    fn push(&mut self, sink: &mut impl Sink, samples: Vec<f32>) -> bool {
        let moved = self.focus_change(sink);
        self.deliver(sink, moved);
        self.poll_translation(sink, false);
        self.audio.extend(samples);
        while self.audio.len() >= CHUNK && self.policy.failure().is_none() {
            let chunk: Vec<f32> = self.audio.drain(..CHUNK).collect();
            self.feed(sink, chunk);
        }
        self.policy.failure().is_none()
    }

    /// Type any translation that has arrived. With `wait`, all that are due.
    fn poll_translation(&mut self, sink: &mut impl Sink, wait: bool) {
        while translate::finished(wait) {
            let op = self.policy.handle(Event::Poll);
            self.deliver(sink, op);
        }
    }

    fn feed(&mut self, sink: &mut impl Sink, mut chunk: Vec<f32>) {
        self.samples_fed += chunk.len() as u64;
        self.agc.apply(&mut chunk);
        let (speech, ended) = match &mut self.gate {
            Some(gate) => match gate.push(chunk) {
                Some(gated) => gated,
                None => return,
            },
            None => (chunk, false),
        };
        // Core drops a generation on focus change: its audio must go too.
        if self.policy.capture().generation != self.generation {
            self.new_stream();
        }
        self.stream.accept_waveform(SAMPLE_RATE as i32, &speech);
        self.decode(sink);
        if ended {
            self.end_utterance(sink);
        } else if self.recognizer.is_endpoint(&self.stream)
            && self.policy.capture().generation == self.generation
        {
            let op = self.policy.handle(Event::Endpoint(self.generation));
            self.recognizer.reset(&self.stream);
            self.generation = self.policy.capture().generation;
            self.reset_level();
            self.deliver(sink, op);
        }
    }

    /// Forget how loud the last utterance was. The AGC holds on to a loud peak
    /// for half a minute, leaving quiet speech after it (a speaker leaning
    /// back, say) unamplified and unheard.
    fn reset_level(&mut self) {
        self.agc = Agc::default();
    }

    fn new_stream(&mut self) {
        self.stream = self.recognizer.create_stream();
        self.generation = self.policy.capture().generation;
    }

    /// No more audio for this utterance: decode what is left and commit it.
    fn end_utterance(&mut self, sink: &mut impl Sink) {
        if self.policy.capture().generation == self.generation {
            // Trailing silence lets the model emit the last word.
            self.stream
                .accept_waveform(SAMPLE_RATE as i32, &[0.0; SAMPLE_RATE as usize / 2]);
            self.stream.input_finished();
            self.decode(sink);
            let op = self.policy.handle(Event::Endpoint(self.generation));
            self.deliver(sink, op);
        }
        self.new_stream();
        self.reset_level();
    }

    fn decode(&mut self, sink: &mut impl Sink) {
        while self.recognizer.is_ready(&self.stream) {
            self.recognizer.decode(&self.stream);
            let capture = self.policy.capture();
            if capture.generation != self.generation {
                break;
            }
            let Some(result) = self.recognizer.get_result(&self.stream) else {
                continue;
            };
            let now = self.samples_fed * 1_000 / u64::from(SAMPLE_RATE);
            let words = asr::suffix(&result, capture, now);
            if self.translating && !words.is_empty() {
                let heard: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
                show_tail(&heard.join(" "));
            }
            let op = self.policy.handle(Event::Hypothesis(capture, words));
            self.deliver(sink, op);
        }
    }

    /// Flush the remaining audio, ending with `last`, and type everything left.
    fn stop(mut self, sink: &mut impl Sink, last: Vec<f32>) {
        self.push(sink, last);
        let rest = std::mem::take(&mut self.audio);
        if !rest.is_empty() && self.policy.failure().is_none() {
            self.feed(sink, rest);
        }
        if self.gate.as_ref().is_none_or(Gate::is_open) {
            self.end_utterance(sink);
        }
        let op = self.policy.handle(Event::Stop);
        self.deliver(sink, op);
        self.poll_translation(sink, true);
    }

    /// Tell core if another window has focus now.
    fn focus_change(&mut self, sink: &impl Sink) -> Option<TextOp> {
        let focused = sink.focused();
        if focused == self.editor {
            return None;
        }
        self.editor = focused;
        eprintln!("\r\x1b[Kfocus moved to window {focused:#x}");
        let op = self.policy.handle(Event::EditorChanged(focused.into()));
        self.policy.seed_ledger(sink.typed_before(focused));
        op
    }

    /// Apply ops to the sink and acknowledge each one.
    fn deliver(&mut self, sink: &mut impl Sink, mut next: Option<TextOp>) {
        while let Some(op) = next {
            let moved = self.focus_change(sink);
            let ack = if self.policy.can_apply(&op) {
                apply(sink, &op)
            } else {
                SinkAck::Fail {
                    seq: op.seq,
                    delivered_prefix: String::new(),
                    reason: "stale op".into(),
                }
            };
            // Core must hear about a focus change before the ack of an op
            // it interrupted, or it counts that as a typing failure.
            let moved = moved.or_else(|| self.focus_change(sink));
            let after = self.policy.handle(Event::Sink(ack));
            next = moved.or(after);
        }
        for text in &self.policy.undelivered()[self.copies_shown..] {
            eprintln!("\r\x1b[Knot typed (copy it from here): {text}");
        }
        self.copies_shown = self.policy.undelivered().len();
    }
}

fn apply(sink: &mut impl Sink, op: &TextOp) -> SinkAck {
    let seq = op.seq;
    let delivered = match &op.kind {
        // No overlay yet: the tentative tail lives on the terminal.
        TextOpKind::Tentative(text) => {
            show_tail(text);
            text.clone()
        }
        TextOpKind::Clear => {
            show_tail("");
            String::new()
        }
        TextOpKind::Commit { stable, rest } => {
            // The core's editor ids are X11 window ids, so they fit in u32.
            if let Err((typed, reason)) = sink.type_text(op.editor as u32, stable) {
                eprintln!("\r\x1b[Ktyping stopped: {reason}");
                return SinkAck::Fail {
                    seq,
                    delivered_prefix: stable[..typed].into(),
                    reason,
                };
            }
            eprintln!("\r\x1b[Ktyped: {stable:?}");
            show_tail(rest);
            stable.clone()
        }
        TextOpKind::Erase { .. } | TextOpKind::Reinsert { .. } | TextOpKind::Key(_) => {
            return SinkAck::Fail {
                seq,
                delivered_prefix: String::new(),
                reason: "not supported yet".into(),
            };
        }
    };
    SinkAck::Ack { seq, delivered }
}

fn show_tail(text: &str) {
    eprint!("\r\x1b[K");
    if !text.is_empty() {
        eprint!("… {}", text.trim().to_lowercase());
    }
    let _ = std::io::stderr().flush();
}

fn dictate(model: PathBuf, options: Options) -> Result<()> {
    let quit = Arc::new(AtomicBool::new(false));
    let flag = quit.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))?;
    let models = Models::load(&model, true, options)?;
    let mut x = X11::connect()?;
    x.grab_hotkey()?;
    eprintln!("ready: Ctrl+Shift+Space starts and stops dictation, Ctrl+C quits");

    let mut session: Option<(Session, Mic)> = None;
    while !quit.load(Ordering::Relaxed) {
        if x.hotkey_pressed()? {
            if let Some(active) = session.take() {
                stop(active, &mut x)?;
            } else {
                let window = x.focused();
                if window == 0 {
                    eprintln!("can't type here: no focused window");
                } else {
                    match Mic::open() {
                        Ok(mic) => {
                            session = Some((Session::new(&models, window, &x), mic));
                            eprintln!("dictation on, typing into window {window:#x}");
                        }
                        Err(e) => eprintln!("cannot open the microphone: {e}"),
                    }
                }
            }
        }
        if let Some((active, mic)) = &mut session
            && !active.push(&mut x, mic.read(false))
        {
            session = None;
            x.restore_keymap()?;
            eprintln!("\r\x1b[Kdictation off after a typing failure");
        }
        sleep(Duration::from_millis(10));
    }
    // Ctrl+C mid-dictation: type what was said before quitting.
    if let Some(active) = session {
        stop(active, &mut x)?;
    }
    Ok(())
}

fn stop((session, mut mic): (Session, Mic), x: &mut X11) -> Result<()> {
    let last = mic.read(true);
    drop(mic);
    session.stop(x, last);
    x.restore_keymap()?;
    eprintln!("\r\x1b[Kdictation off");
    Ok(())
}

/// A sink that collects the text, for `--transcribe`.
#[derive(Default)]
struct Transcript(HashMap<u32, String>);

impl Sink for Transcript {
    fn focused(&self) -> u32 {
        1
    }

    fn type_text(&mut self, window: u32, text: &str) -> std::result::Result<(), (usize, String)> {
        self.0.entry(window).or_default().push_str(text);
        Ok(())
    }

    fn typed_before(&self, _window: u32) -> &str {
        ""
    }
}

/// Run each file through a dictation session and print "name<TAB>typed text",
/// then the CPU time used, not counting model loading.
fn transcribe(files: &[PathBuf], gated: bool, realtime: bool, options: Options) -> Result<()> {
    let models = Models::load(&Path::new(MODELS).join(ASR_MODEL), gated, options)?;
    let cpu_before = cpu_seconds()?;
    let mut audio_seconds = 0.0;
    for path in files {
        let wave = path
            .to_str()
            .and_then(Wave::read)
            .filter(|wave| wave.sample_rate() == SAMPLE_RATE as i32)
            .ok_or_else(|| format!("cannot read 16 kHz WAV {}", path.display()))?;
        let mut sink = Transcript::default();
        let mut session = Session::new(&models, sink.focused(), &sink);
        let start = Instant::now();
        for (index, chunk) in wave.samples().chunks(CHUNK).enumerate() {
            if realtime {
                let due = Duration::from_millis(100 * (index as u64 + 1));
                sleep(due.saturating_sub(start.elapsed()));
            }
            session.push(&mut sink, chunk.to_vec());
        }
        session.stop(&mut sink, Vec::new());
        audio_seconds += wave.samples().len() as f64 / f64::from(SAMPLE_RATE);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let text = sink.0.remove(&1).unwrap_or_default();
        println!("{name}\t{text}");
    }
    eprintln!(
        "\r\x1b[Kaudio {audio_seconds:.1} s, CPU {:.2} s",
        cpu_seconds()? - cpu_before
    );
    Ok(())
}

/// Punctuate each stdin line (words separated by spaces, one utterance) the way
/// dictation commits it: a word goes out once two more follow it, and the rest
/// at the end. Reports the time per commit and the model's memory on stderr.
fn punctuate(backend: punct::Backend, whole: bool) -> Result<()> {
    let before_load = rss_mb()?;
    punct::load(backend, Path::new(MODELS))?;
    let loaded = rss_mb()?;
    let mut times = Vec::new();
    for line in std::io::stdin().lock().lines() {
        let words: Vec<String> = line?.split_whitespace().map(str::to_owned).collect();
        if whole {
            let marked = punct::mark(&words).ok_or("punctuation failed")?;
            println!("{}", punct::join(&marked));
            continue;
        }
        let mut typed = String::new();
        let mut next = 0;
        while next < words.len() {
            let held = words.len() - next > punct::LOOKAHEAD;
            let end = if held { next + 1 } else { words.len() };
            let stable = punct::join(&words[next..end]);
            let after = punct::join(&words[end..words.len().min(end + punct::LOOKAHEAD)]);
            let start = Instant::now();
            let chunk = punct::format(&typed, &stable, &after);
            times.push(start.elapsed().as_secs_f64() * 1_000.0);
            if !typed.is_empty() && punct::spaced(&words[next - 1], &chunk) {
                typed.push(' ');
            }
            typed.push_str(&chunk);
            next = end;
        }
        println!("{typed}");
    }
    times.sort_by(f64::total_cmp);
    if let Some(max) = times.last() {
        let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
        eprintln!(
            "{} commits, ms per commit: p50 {:.1}, p95 {:.1}, max {max:.1}",
            times.len(),
            at(0.5),
            at(0.95)
        );
    }
    eprintln!(
        "RSS MB: before load {before_load:.0}, loaded {loaded:.0}, after run {:.0}",
        rss_mb()?
    );
    Ok(())
}

/// Print the translation of each stdin line, for scripts and tests.
fn translate_lines(target: Lang) -> Result<()> {
    let models = Path::new(MODELS).join("mt");
    let translator = talktype_mt::Translator::load(&models, SOURCE, target)?;
    for line in std::io::stdin().lock().lines() {
        println!("{}", translator.translate(&line?)?);
    }
    Ok(())
}

fn rss_mb() -> Result<f64> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let kb = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|rest| rest.split_whitespace().next())
        .ok_or("no VmRSS in /proc/self/status")?;
    Ok(kb.parse::<f64>()? / 1024.0)
}

/// User plus system time of this process, all threads.
fn cpu_seconds() -> Result<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat")?;
    let fields = stat.rsplit_once(')').ok_or("bad /proc/self/stat")?.1;
    let ticks: u64 = fields
        .split_whitespace()
        .skip(11)
        .take(2)
        .map(str::parse::<u64>)
        .sum::<std::result::Result<_, _>>()?;
    // Linux reports these in units of 10 ms.
    Ok(ticks as f64 / 100.0)
}

fn type_once(text: &str) -> Result<()> {
    let mut x = X11::connect()?;
    let window = x.focused();
    x.type_text(window, text)
        .map_err(|(typed, reason)| format!("typed {typed} bytes, then: {reason}").into())
}

fn main() -> ExitCode {
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut options = Options {
        punct: punct::Backend::Multi,
        translate_to: None,
    };
    while args.len() >= 2 {
        if args[0] == "--punct" {
            options.punct = match args[1].to_str() {
                Some("47") => punct::Backend::Multi,
                Some("en") => punct::Backend::English,
                _ => {
                    eprintln!("{USAGE}");
                    return ExitCode::from(2);
                }
            };
        } else if args[0] == "--translate-to" {
            match args[1].to_str().unwrap_or_default().parse() {
                Ok(SOURCE) => {
                    eprintln!("--translate-to: that is the language being spoken");
                    return ExitCode::from(2);
                }
                Ok(target) => options.translate_to = Some(target),
                Err(e) => {
                    eprintln!("--translate-to: {e}");
                    return ExitCode::from(2);
                }
            }
        } else {
            break;
        }
        args.drain(..2);
    }
    let punct = options.punct;
    let result = match args.as_slice() {
        [] => dictate(Path::new(MODELS).join(ASR_MODEL), options),
        [flag, dir] if flag == "--model" => dictate(dir.into(), options),
        [flag] if flag == "--punctuate" => punctuate(punct, false),
        [flag, whole] if flag == "--punctuate" && whole == "--whole" => punctuate(punct, true),
        [flag] if flag == "--translate" && options.translate_to.is_some() => {
            translate_lines(options.translate_to.unwrap_or(SOURCE))
        }
        [flag, rest @ ..] if flag == "--transcribe" => {
            let flags = rest
                .iter()
                .take_while(|arg| *arg == "--no-vad" || *arg == "--realtime")
                .count();
            let (flags, files) = rest.split_at(flags);
            let files: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            transcribe(
                &files,
                !flags.iter().any(|arg| arg == "--no-vad"),
                flags.iter().any(|arg| arg == "--realtime"),
                options,
            )
        }
        [flag, text] if flag == "--type" => match text.to_str() {
            Some(text) => type_once(text),
            None => Err("text must be UTF-8".into()),
        },
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
