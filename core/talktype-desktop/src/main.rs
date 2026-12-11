//! talktype-dictate: press Ctrl+Shift+Space, speak, and the words are typed
//! into the focused X11 window, as spoken or translated.

mod asr;
mod audio;
mod lang;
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

use sherpa_onnx::Wave;
use talktype_core::agc::Agc;
use talktype_core::{CommitPolicy, Config, Event, SinkAck, TextOp, TextOpKind, Translation};
use talktype_mt::OpenCc;

use asr::{Recognizer, Utterance};
use audio::{Mic, SAMPLE_RATE};
use lang::{Lang, Script};
use vad::{Gate, Vad};
use x11::{Hotkey, X11};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const CHUNK: usize = SAMPLE_RATE as usize / 10;
const MODELS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../models/cache");
const VAD_MODEL: &str = "silero_vad.onnx";
const USAGE: &str = "Usage: talktype-dictate [options] [--model <dir>]
       talktype-dictate --type <text>   type text into the focused window and exit
       talktype-dictate [options] --transcribe [--no-vad] [--realtime] <wav>...
                                        print what dictating each file would type
       talktype-dictate [--punct 47|en] --punctuate [--whole]
                                        punctuate lines of words from stdin as
                                        dictation would (--whole: all at once)
       talktype-dictate [options] --translate-to <lang> --translate
                                        translate lines from stdin
Options:
  --lang en|bn|es|zh|yue  language to start in (default en)
  --script hans|hant      script for Mandarin (default: hans in the zh_CN and
                          zh_SG locales, else hant)
  --punct 47|en           punctuation model: 47 languages (default) or English
                          only. Spanish uses neither: its recognizer punctuates.
  --translate-to <lang>   type a translation of what you say: en, es, bn,
                          zh (zh-Hans), zh-Hant or yue (written Chinese, Hong
                          Kong characters)
  --allow-unvalidated     also offer Cantonese translation, which has not passed
                          its quality gate (for testing)
--model replaces the starting language's model directory.
Ctrl+Shift+Space starts and stops dictation, Ctrl+Shift+L switches to the next
language, Ctrl+C quits.";

#[derive(Clone, Copy)]
struct Options {
    lang: Lang,
    script: Script,
    punct: punct::Backend,
    /// None types what was said.
    translate_to: Option<talktype_mt::Lang>,
    allow_unvalidated: bool,
}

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
    lang: Lang,
    recognizer: Recognizer,
    /// None runs the recognizer on all audio.
    vad: Option<Vad>,
    /// Converts Chinese output to the user's script.
    opencc: Option<OpenCc>,
    translation: Option<translate::Running>,
}

impl Models {
    fn load(options: Options, asr_dir: Option<&Path>, gated: bool) -> Result<Self> {
        let cache = Path::new(MODELS);
        let lang = options.lang;
        let direction = options.translate_to.map(|to| (lang.mt(options.script), to));
        // Before anything slow, so that switching skips this language at once.
        if let Some((from, to)) = direction {
            translate::check(from, to, options.allow_unvalidated)?;
        }
        if lang.punctuates_itself() {
            punct::unload();
        } else {
            punct::load(options.punct, cache)?;
        }
        let asr_dir = asr_dir.map_or_else(|| cache.join(lang.model()), Path::to_path_buf);
        let models = Self {
            lang,
            recognizer: Recognizer::load(lang, &asr_dir)?,
            vad: gated
                .then(|| vad::load(&cache.join(VAD_MODEL), lang == Lang::Es))
                .transpose()?,
            opencc: lang.opencc(options.script).map(OpenCc::open).transpose()?,
            translation: direction
                .map(|(from, to)| translate::start(cache, from, to))
                .transpose()?,
        };
        // Loading leaves much freed memory resident (Bergamot reads each model
        // and then copies it, and a switch drops a whole set): hand it back.
        // SAFETY: glibc's malloc_trim is safe to call at any time.
        unsafe { malloc_trim(0) };
        Ok(models)
    }
}

unsafe extern "C" {
    fn malloc_trim(pad: usize) -> i32;
}

/// One dictation, from hotkey to hotkey.
struct Session<'a> {
    models: &'a Models,
    gate: Option<Gate<'a>>,
    agc: Agc,
    utterance: Utterance,
    /// The policy generation whose audio `utterance` holds.
    generation: u64,
    policy: CommitPolicy,
    editor: u32,
    audio: Vec<f32>,
    samples_fed: u64,
    copies_shown: usize,
}

impl<'a> Session<'a> {
    fn new(models: &'a Models, editor: u32, sink: &impl Sink) -> Self {
        let config = Config {
            language: models.lang.core(),
            format: (!models.lang.punctuates_itself()).then_some(punct::format),
            translation: models.translation.as_ref().map(|running| Translation {
                target: running.target,
                translate: translate::hook,
            }),
            ..Config::default()
        };
        let mut policy = CommitPolicy::new(editor.into(), config);
        policy.seed_ledger(sink.typed_before(editor));
        Self {
            models,
            gate: models.vad.as_ref().map(Gate::new),
            agc: Agc::default(),
            utterance: models.recognizer.start(),
            generation: 0,
            policy,
            editor,
            audio: Vec::new(),
            samples_fed: 0,
            copies_shown: 0,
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
            self.new_utterance();
        }
        self.utterance.accept(&speech);
        self.decode(sink, false);
        if ended || self.utterance.too_long() {
            self.end_utterance(sink);
        } else if let (Recognizer::Streaming(recognizer), Utterance::Streaming(stream)) =
            (&self.models.recognizer, &self.utterance)
            && recognizer.is_endpoint(stream)
            && self.policy.capture().generation == self.generation
        {
            recognizer.reset(stream);
            let op = self.policy.handle(Event::Endpoint(self.generation));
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

    fn new_utterance(&mut self) {
        self.utterance = self.models.recognizer.start();
        self.generation = self.policy.capture().generation;
    }

    /// No more audio for this utterance: decode what is left and commit it.
    fn end_utterance(&mut self, sink: &mut impl Sink) {
        if self.policy.capture().generation == self.generation {
            self.utterance.finish();
            self.decode(sink, true);
            let op = self.policy.handle(Event::Endpoint(self.generation));
            self.deliver(sink, op);
        }
        self.new_utterance();
        self.reset_level();
    }

    /// Feed core every new hypothesis. `last` is the utterance's final decode.
    fn decode(&mut self, sink: &mut impl Sink, last: bool) {
        loop {
            let capture = self.policy.capture();
            if capture.generation != self.generation {
                break;
            }
            let now = self.samples_fed * 1_000 / u64::from(SAMPLE_RATE);
            let idle = self.audio.len() < CHUNK;
            let lull = self.gate.as_ref().is_some_and(Gate::lull);
            let Some(words) = self.utterance.decode(
                &self.models.recognizer,
                self.models.opencc.as_ref(),
                capture,
                now,
                (idle, lull, last),
            ) else {
                break;
            };
            // Core types nothing until a segment ends when translating, so
            // the words heard so far are shown from here.
            if self.models.translation.is_some() && !words.is_empty() {
                let heard: Vec<String> = words.iter().map(|word| word.text.clone()).collect();
                show_tail(&punct::join(&heard));
            }
            let op = self.policy.handle(Event::Hypothesis(capture, words));
            self.deliver(sink, op);
            // Canary has one decode per step; a streaming model may have more.
            if matches!(self.utterance, Utterance::Canary { .. }) {
                break;
            }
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

fn dictate(mut options: Options, model: Option<PathBuf>) -> Result<()> {
    let quit = Arc::new(AtomicBool::new(false));
    let flag = quit.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))?;
    let mut models = Models::load(options, model.as_deref(), true)?;
    let mut x = X11::connect()?;
    x.grab_hotkeys()?;
    eprintln!("language: {} ({})", models.lang.name(), models.lang.code());
    eprintln!(
        "ready: Ctrl+Shift+Space starts and stops dictation, Ctrl+Shift+L switches language, \
         Ctrl+C quits"
    );

    while run(&models, &mut x, &quit, options.punct)? {
        let start = Instant::now();
        // Unload before loading, so that two recognizers are never in memory
        // at once (plan §1.5).
        drop(models);
        models = loop {
            options.lang = options.lang.next();
            match Models::load(options, None, true) {
                Ok(models) => break models,
                Err(e) => eprintln!("cannot switch to {}: {e}", options.lang.name()),
            }
        };
        eprintln!(
            "language: {} ({}), switched in {} ms",
            models.lang.name(),
            models.lang.code(),
            start.elapsed().as_millis()
        );
        // Presses made while loading are not further switches.
        x.hotkey_pressed()?;
    }
    Ok(())
}

/// Dictate in one language until the user quits (false) or asks for the next
/// language (true).
fn run(models: &Models, x: &mut X11, quit: &AtomicBool, punct: punct::Backend) -> Result<bool> {
    let mut session: Option<(Session, Mic)> = None;
    let mut switch = false;
    while !switch && !quit.load(Ordering::Relaxed) {
        match x.hotkey_pressed()? {
            Some(Hotkey::Toggle) => {
                if let Some(active) = session.take() {
                    stop(active, x)?;
                } else {
                    let window = x.focused();
                    if window == 0 {
                        eprintln!("can't type here: no focused window");
                    } else {
                        match Mic::open() {
                            Ok(mic) => {
                                session = Some((Session::new(models, window, x), mic));
                                eprintln!("dictation on, typing into window {window:#x}");
                            }
                            Err(e) => eprintln!("cannot open the microphone: {e}"),
                        }
                    }
                }
            }
            Some(Hotkey::NextLanguage) => {
                if matches!(punct, punct::Backend::English) {
                    eprintln!("can't switch language: --punct en is English only");
                } else {
                    switch = true;
                }
            }
            None => {}
        }
        if let Some((active, mic)) = &mut session
            && !active.push(x, mic.read(false))
        {
            session = None;
            x.restore_keymap()?;
            eprintln!("\r\x1b[Kdictation off after a typing failure");
        }
        sleep(Duration::from_millis(10));
    }
    // Ctrl+C or a language switch mid-dictation: type what was said first.
    if let Some(active) = session {
        stop(active, x)?;
    }
    Ok(switch)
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
fn transcribe(options: Options, files: &[PathBuf], gated: bool, realtime: bool) -> Result<()> {
    let models = Models::load(options, None, gated)?;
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
fn translate_lines(options: Options, to: talktype_mt::Lang) -> Result<()> {
    let from = options.lang.mt(options.script);
    translate::check(from, to, options.allow_unvalidated)?;
    let models = Path::new(MODELS).join("mt");
    let translator = talktype_mt::Translator::load(&models, from, to)?;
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

/// Take the leading "--name value" options off `args`.
fn parse_options(args: &mut Vec<std::ffi::OsString>) -> Option<Options> {
    let mut options = Options {
        lang: Lang::En,
        script: Script::from_locale(),
        punct: punct::Backend::Multi,
        translate_to: None,
        allow_unvalidated: false,
    };
    while let Some(
        flag @ ("--lang" | "--script" | "--punct" | "--translate-to" | "--allow-unvalidated"),
    ) = args.first().and_then(|arg| arg.to_str())
    {
        if flag == "--allow-unvalidated" {
            options.allow_unvalidated = true;
            args.remove(0);
            continue;
        }
        let value = args.get(1)?.to_str()?;
        match flag {
            "--lang" => options.lang = Lang::parse(value)?,
            "--script" => options.script = Script::parse(value)?,
            "--translate-to" => {
                let target = value.parse();
                options.translate_to =
                    Some(target.map_err(|e| eprintln!("--translate-to: {e}")).ok()?);
            }
            _ => {
                options.punct = match value {
                    "47" => punct::Backend::Multi,
                    "en" => punct::Backend::English,
                    _ => return None,
                }
            }
        }
        args.drain(..2);
    }
    let english_only = matches!(options.punct, punct::Backend::English);
    (!english_only || options.lang == Lang::En).then_some(options)
}

fn main() -> ExitCode {
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    let Some(options) = parse_options(&mut args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let punct = options.punct;
    let result = match args.as_slice() {
        [] => dictate(options, None),
        [flag, dir] if flag == "--model" => dictate(options, Some(dir.into())),
        [flag] if flag == "--punctuate" => punctuate(punct, false),
        [flag] if flag == "--translate" && options.translate_to.is_some() => {
            translate_lines(options, options.translate_to.unwrap())
        }
        [flag, whole] if flag == "--punctuate" && whole == "--whole" => punctuate(punct, true),
        [flag, rest @ ..] if flag == "--transcribe" => {
            let flags = rest
                .iter()
                .take_while(|arg| *arg == "--no-vad" || *arg == "--realtime")
                .count();
            let (flags, files) = rest.split_at(flags);
            let files: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            transcribe(
                options,
                &files,
                !flags.iter().any(|arg| arg == "--no-vad"),
                flags.iter().any(|arg| arg == "--realtime"),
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
