//! talktype-dictate: press Ctrl+Shift+Space, speak, and the words are typed
//! into the focused X11 window, as spoken or translated.

mod a11y;
mod asr;
mod audio;
mod lang;
mod punct;
mod punct47;
mod translate;
mod vad;
mod x11;

use std::collections::{HashMap, VecDeque};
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
use talktype_core::{
    Capture, Command, Commands, CommitPolicy, Config, Event, SinkAck, TextOp, TextOpKind,
    Translation, Word,
};
use talktype_mt::OpenCc;

use asr::{Recognizer, Utterance};
use audio::{Mic, SAMPLE_RATE};
use lang::{Lang, Script};
use vad::{Gate, Vad};
use x11::{Hotkey, KeyEvent, X11};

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
language, Ctrl+C quits. While dictating, hold Right Ctrl and say a command:
delete word, delete N words, delete that, undo, new line, new paragraph, stop
listening (commands/*.toml). Nothing is erased that was not typed here and read
back through AT-SPI; otherwise it says why not.
  --test-feed <file>      testing: lines \"say <words>\" are dictated as if
                          recognized, a line \"cmd <words>\" is what the next
                          command key press hears, and \"delay <ms>\" how long
                          that takes (the file is read as it grows)";

#[derive(Clone, Copy)]
struct Options {
    lang: Lang,
    script: Script,
    punct: punct::Backend,
    /// None types what was said.
    translate_to: Option<talktype_mt::Lang>,
    allow_unvalidated: bool,
    /// Testing: type words exactly as given, without punctuation.
    plain: bool,
}

/// The command key's audio is kept for this long. A longer hold is not a
/// command (a key held on by mistake): it is not parsed, and not cut short.
const MAX_COMMAND_S: usize = 15;

/// Where committed text goes.
trait Sink {
    /// The focused editor, or 0 for none.
    fn focused(&self) -> u64;
    /// On failure, returns the number of bytes typed and the reason.
    fn type_text(&mut self, editor: u64, text: &str) -> std::result::Result<(), (usize, String)>;
    /// The last text this sink typed into `editor`, or "".
    fn typed_before(&self, editor: u64) -> &str;
    /// After typing `typed`: the longest tail of `ledger` that the editor
    /// shows right before its caret as text of ours, where we put it. "" when
    /// the editor can't be read, or the text is not where it should be.
    fn read_back(&mut self, _editor: u64, _ledger: &str, _typed: &str) -> String {
        String::new()
    }
    /// A verified erase or reinsert, or a line break. Err says why not, and
    /// then nothing has been changed that is not reported.
    fn edit(&mut self, _editor: u64, _op: &TextOpKind) -> std::result::Result<(), String> {
        Err(a11y::UNSUPPORTED.into())
    }
}

struct Models {
    lang: Lang,
    recognizer: Recognizer,
    /// None runs the recognizer on all audio.
    vad: Option<Vad>,
    /// Converts Chinese output to the user's script.
    opencc: Option<OpenCc>,
    /// The command phrases; Chinese is matched in Simplified characters.
    commands: Commands,
    translation: Option<translate::Running>,
    plain: bool,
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
            commands: commands(lang)?,
            translation: direction
                .map(|(from, to)| translate::start(cache, from, to))
                .transpose()?,
            plain: options.plain,
        };
        // Loading leaves much freed memory resident (Bergamot reads each model
        // and then copies it, and a switch drops a whole set): hand it back.
        // SAFETY: glibc's malloc_trim is safe to call at any time.
        unsafe { malloc_trim(0) };
        Ok(models)
    }
}

/// The phrases of `lang`, which Chinese matches in Simplified characters.
fn commands(lang: Lang) -> Result<Commands> {
    if !matches!(lang, Lang::Zh | Lang::Yue) {
        return Ok(Commands::plain(lang.core()));
    }
    let to_simplified = OpenCc::open("t2s.json")?;
    Ok(Commands::new(
        lang.core(),
        Box::new(move |text| {
            to_simplified
                .convert(text)
                .unwrap_or_else(|_| text.to_owned())
        }),
    ))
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
    editor: u64,
    audio: Vec<f32>,
    samples_fed: u64,
    copies_shown: usize,
    /// While the command key is held.
    command: Option<CommandKey>,
    /// Where the audio has got to, and the command key's edges not yet there.
    timeline: Timeline,
    /// A command asked to stop.
    stopping: bool,
}

/// An edge of the command key, placed among the audio.
#[derive(Debug)]
enum Mark {
    /// `cancel`: why this press can't be a command: the audio before the key
    /// was already dictation (it came late), or was lost. What is said while
    /// it is held is still kept out of dictation.
    /// `editor`: the editor that had focus when the key event was received.
    Down {
        cancel: Option<&'static str>,
        editor: u64,
    },
    /// `said` is what the command says, in tests, and `slow` how long hearing
    /// it takes.
    Up {
        used: bool,
        said: Option<String>,
        slow: Duration,
        /// The editor that had focus when the key event was received.
        editor: u64,
    },
    /// The key's state was lost.
    Cancel,
}

/// A key-down this far behind the audio is clock noise (the X server's time
/// against the microphone's), not a key that came late: 50 ms of samples.
const SKEW: i64 = SAMPLE_RATE as i64 / 20;

/// What the timeline hands, in order, to whoever acts on the audio.
trait Router {
    /// Audio that is dictation, or command speech, as things stand.
    fn route(&mut self, samples: Vec<f32>);
    /// A command key edge, reached by the audio: runs a command that ends here
    /// before anything after it is routed.
    fn mark(&mut self, mark: Mark);
    /// Samples were lost after the audio just routed.
    fn lost(&mut self);
    /// A command asked to stop: nothing after it is routed or run.
    fn stopped(&self) -> bool;
}

/// The one timeline of captured samples that the audio and the command key's
/// edges are both placed on. Everything captured counts, delivered or lost.
#[derive(Default)]
struct Timeline {
    /// Samples accounted for so far: the index the next one will have.
    consumed: u64,
    /// Edges not yet reached by the audio, as the index of the sample each
    /// came before.
    marks: VecDeque<(i64, Mark)>,
    /// Where the last lost audio ends.
    gap_end: u64,
}

impl Timeline {
    /// Hand `samples` and the edges among them to `router`, each in its place:
    /// an edge is acted on, and any command it ends is run, before the audio
    /// after it is routed. `lost` samples that followed (a ring that overflowed)
    /// are counted in, so that later edges still land where they happened.
    fn drive(
        &mut self,
        router: &mut impl Router,
        mut samples: Vec<f32>,
        lost: u64,
        marks: Vec<(i64, Mark)>,
    ) {
        if router.stopped() {
            return;
        }
        self.marks.extend(marks);
        let mut done = 0;
        for (cut, mark) in self.take(samples.len()) {
            if router.stopped() {
                return;
            }
            let before: Vec<f32> = samples[done..cut].to_vec();
            done = cut;
            self.route(router, before);
            router.mark(mark);
        }
        if router.stopped() {
            return;
        }
        let rest = samples.split_off(done);
        self.route(router, rest);
        if lost > 0 {
            router.lost();
            self.consumed += lost;
            self.gap_end = self.consumed;
        }
    }

    fn route(&mut self, router: &mut impl Router, samples: Vec<f32>) {
        if !samples.is_empty() {
            self.consumed += samples.len() as u64;
            router.route(samples);
        }
    }

    /// The edges that fall within the next `len` samples, taken off `marks`,
    /// each with the number of samples before it. An edge that is already
    /// behind us (it reached us late) comes first of all; one still ahead
    /// stays.
    fn take(&mut self, len: usize) -> Vec<(usize, Mark)> {
        let mut taken = Vec::new();
        while let Some(&(at, _)) = self.marks.front() {
            let cut =
                (at - self.consumed as i64).max(taken.last().map_or(0, |&(cut, _)| cut as i64));
            if cut > len as i64 {
                break;
            }
            let mut mark = self.marks.pop_front().unwrap().1;
            if let Mark::Down { cancel, .. } = &mut mark {
                *cancel = if self.gap_end > 0 && at < self.gap_end as i64 {
                    Some("audio was lost")
                } else if at < self.consumed as i64 - SKEW {
                    Some("the key came after its audio was typed")
                } else {
                    None
                };
            }
            taken.push((cut as usize, mark));
        }
        taken
    }
}

/// A session and its sink, as the timeline's router.
struct Driver<'s, 'a, S> {
    session: &'s mut Session<'a>,
    sink: &'s mut S,
}

impl<S: Sink> Router for Driver<'_, '_, S> {
    fn route(&mut self, samples: Vec<f32>) {
        self.session.route(self.sink, samples);
    }

    fn mark(&mut self, mark: Mark) {
        match mark {
            Mark::Down { cancel, editor } => self.session.command_down(self.sink, cancel, editor),
            Mark::Up {
                used,
                said,
                slow,
                editor,
            } => self.session.command_up(self.sink, used, said, slow, editor),
            Mark::Cancel => self.session.command_cancel(self.sink),
        }
    }

    fn lost(&mut self) {
        self.session.audio_lost();
    }

    fn stopped(&self) -> bool {
        self.session.stopping
    }
}

/// Why a command can't run: the editors that had focus when its key went down
/// and came up (as the key events were received), and the one that has it now,
/// must all be the same.
fn focus_refusal(down: u64, up: u64, now: u64) -> Option<&'static str> {
    if down != up {
        Some("the focus moved while the key was held")
    } else if up != now {
        Some("the focus moved")
    } else {
        None
    }
}

/// What the command key collects while it is down.
#[derive(Default)]
struct CommandKey {
    audio: Vec<f32>,
    /// More was said than is kept: not a command.
    too_long: bool,
    /// The ops for the text before the key went down. Typing waits for the key
    /// to come up: Ctrl held down would turn typed text into shortcuts.
    held: Option<TextOp>,
    /// The editor that had focus when the key went down.
    editor: u64,
    /// Not a command, whatever is said: why it was cancelled. Its audio is
    /// still kept out of dictation until the key comes up.
    cancelled: Option<&'static str>,
}

impl CommandKey {
    fn listen(&mut self, samples: Vec<f32>) {
        if self.audio.len() + samples.len() > MAX_COMMAND_S * SAMPLE_RATE as usize {
            self.too_long = true;
        } else if !self.too_long {
            self.audio.extend(samples);
        }
    }
}

impl<'a> Session<'a> {
    fn new(models: &'a Models, editor: u64, sink: &impl Sink) -> Self {
        let config = Config {
            language: models.lang.core(),
            format: (!models.lang.punctuates_itself() && !models.plain).then_some(punct::format),
            translation: models.translation.as_ref().map(|running| Translation {
                target: running.target,
                translate: translate::hook,
            }),
            ..Config::default()
        };
        let mut policy = CommitPolicy::new(editor, config);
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
            command: None,
            timeline: Timeline::default(),
            stopping: false,
        }
    }

    /// Process newly captured audio. Returns false once typing has failed.
    fn push(&mut self, sink: &mut impl Sink, samples: Vec<f32>) -> bool {
        self.push_marked(sink, samples, 0, Vec::new());
        self.policy.failure().is_none()
    }

    /// Process newly captured audio, with the command key's edges (as the
    /// index of the sample each came before, among everything captured) and
    /// the number of samples lost after it: what was captured while the key
    /// was held goes to the parser and never to dictation, what was captured
    /// around it goes to dictation, and a command runs where its key came up,
    /// before any later audio is looked at.
    fn push_marked(
        &mut self,
        sink: &mut impl Sink,
        samples: Vec<f32>,
        lost: u64,
        marks: Vec<(i64, Mark)>,
    ) {
        let mut timeline = std::mem::take(&mut self.timeline);
        timeline.drive(
            &mut Driver {
                session: self,
                sink,
            },
            samples,
            lost,
            marks,
        );
        self.timeline = timeline;
    }

    /// Hand audio to the parser while the command key is held, else to
    /// dictation.
    fn route(&mut self, sink: &mut impl Sink, samples: Vec<f32>) {
        if let Some(command) = &mut self.command {
            command.listen(samples);
            return;
        }
        let moved = self.focus_change(sink);
        self.deliver(sink, moved);
        self.poll_translation(sink, false);
        self.audio.extend(samples);
        while self.audio.len() >= CHUNK && self.policy.failure().is_none() {
            let chunk: Vec<f32> = self.audio.drain(..CHUNK).collect();
            self.feed(sink, chunk);
        }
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
    fn stop(mut self, sink: &mut impl Sink, last: Vec<f32>, lost: u64) {
        // What was captured while the command key was held is not dictation,
        // stopping or not.
        self.push_marked(sink, last, lost, Vec::new());
        // The key is not held any more: what it held back is typed.
        if let Some(command) = self.command.take() {
            self.deliver(sink, command.held);
        }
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

    /// Tell core if another editor has focus now.
    fn focus_change(&mut self, sink: &impl Sink) -> Option<TextOp> {
        let focused = sink.focused();
        if focused == self.editor {
            return None;
        }
        self.editor = focused;
        eprintln!(
            "\r\x1b[Kfocus moved to window {:#x}, field {}",
            focused as u32,
            focused >> 32
        );
        let op = self.policy.handle(Event::EditorChanged(focused));
        self.policy.seed_ledger(sink.typed_before(focused));
        op
    }

    /// Apply ops to the sink and acknowledge each one.
    fn deliver(&mut self, sink: &mut impl Sink, mut next: Option<TextOp>) {
        if let Some(command) = &mut self.command {
            // Typing waits for the command key to come up.
            if let Some(op) = next {
                debug_assert!(command.held.is_none());
                command.held.get_or_insert(op);
            }
            return;
        }
        while let Some(op) = next {
            let moved = self.focus_change(sink);
            let before = self.policy.ledger().to_owned();
            let ack = if self.policy.can_apply(&op) {
                apply(sink, &op)
            } else {
                SinkAck::Fail {
                    seq: op.seq,
                    delivered_prefix: String::new(),
                    reason: "stale op".into(),
                }
            };
            let applied = matches!(ack, SinkAck::Ack { .. });
            // Core must hear about a focus change before the ack of an op
            // it interrupted, or it counts that as a typing failure.
            let moved = moved.or_else(|| self.focus_change(sink));
            let after = self.policy.handle(Event::Sink(ack));
            let confirmed = if applied {
                self.confirm(sink, &op, before)
            } else {
                None
            };
            next = moved.or(after).or(confirmed);
        }
        for text in &self.policy.undelivered()[self.copies_shown..] {
            eprintln!("\r\x1b[Knot typed (copy it from here): {text}");
        }
        self.copies_shown = self.policy.undelivered().len();
    }

    /// Tell core what the editor shows after an applied op: that typed text
    /// and line breaks were read back, and what an erase or reinsert left.
    fn confirm(&mut self, sink: &mut impl Sink, op: &TextOp, before: String) -> Option<TextOp> {
        let editor = op.editor;
        let event = match &op.kind {
            TextOpKind::Commit { stable, .. } => Event::Verified {
                editor,
                seq: op.seq,
                tail: sink.read_back(editor, self.policy.ledger(), stable),
            },
            TextOpKind::Key(_) => Event::Verified {
                editor,
                seq: op.seq,
                tail: sink.read_back(editor, self.policy.ledger(), "\n"),
            },
            TextOpKind::Erase { range, .. } => Event::EditConfirmed {
                after: before[..range.start].to_owned(),
                before,
                editor,
            },
            TextOpKind::Reinsert { text, .. } => Event::EditConfirmed {
                after: [before.as_str(), text].concat(),
                before,
                editor,
            },
            TextOpKind::Tentative(_) | TextOpKind::Clear => return None,
        };
        self.policy.handle(event)
    }

    /// The command key went down: commit what was said before it (typing
    /// waits for the key to come up), then listen for the command.
    fn command_down(&mut self, sink: &mut impl Sink, cancel: Option<&'static str>, editor: u64) {
        if self.command.is_some() {
            return;
        }
        if let Some(why) = cancel {
            eprintln!("\r\x1b[KCommand cancelled: {why}");
        }
        self.command = Some(CommandKey {
            editor,
            cancelled: cancel,
            ..CommandKey::default()
        });
        let rest = std::mem::take(&mut self.audio);
        if !rest.is_empty() && self.policy.failure().is_none() {
            self.feed(sink, rest);
        }
        let capture = self.policy.capture();
        let at = self.samples_fed * 1_000 / u64::from(SAMPLE_RATE);
        let first = self.policy.handle(Event::CmdDown(at));
        self.deliver(sink, first);
        // The audio before the key, decoded to the end.
        let mut words = Vec::new();
        if capture.generation == self.generation && self.gate.as_ref().is_none_or(Gate::is_open) {
            self.utterance.finish();
            while let Some(heard) = self.utterance.decode(
                &self.models.recognizer,
                self.models.opencc.as_ref(),
                capture,
                at,
                (true, false, true),
            ) {
                words = heard;
            }
        }
        let last = self
            .policy
            .handle(Event::CmdFinalized(capture.generation, words));
        self.deliver(sink, last);
        self.new_utterance();
        self.gate = self.models.vad.as_ref().map(Gate::new);
        self.reset_level();
    }

    /// The command key came up: type what was held for it, then hear what
    /// the command audio (or `said`, in tests) was, and run it. All of it
    /// before any later audio is looked at, and only if the editor that has
    /// focus now is the one that had it when the key went down and when it
    /// came up (a command is for what its speaker was looking at).
    fn command_up(
        &mut self,
        sink: &mut impl Sink,
        used: bool,
        said: Option<String>,
        slow: Duration,
        at_up: u64,
    ) {
        let Some(command) = self.command.take() else {
            return;
        };
        let down = command.editor;
        self.deliver(sink, command.held);
        self.poll_translation(sink, true);
        if used || command.cancelled.is_some() {
            return;
        }
        if command.too_long {
            eprintln!("\r\x1b[KCommand key held too long: nothing run");
            return;
        }
        if let Some(why) = focus_refusal(down, at_up, sink.focused()) {
            eprintln!("\r\x1b[KCommand cancelled: {why}");
            return;
        }
        sleep(slow);
        let heard = said.unwrap_or_else(|| self.hear(&command.audio));
        eprintln!("\r\x1b[Kheard: {heard:?}");
        // Nothing is typed: the words were for us, not the document.
        let Some(command) = self.models.commands.parse(&heard) else {
            eprintln!("\r\x1b[KNot a command");
            return;
        };
        // Hearing took time: have the same editor still.
        if let Some(why) = focus_refusal(down, at_up, sink.focused()) {
            eprintln!("\r\x1b[KCommand cancelled: {why}");
            return;
        }
        self.stopping |= self.run_command(sink, command);
    }

    /// What the command key did can't be known: its audio is dropped, and
    /// nothing runs.
    fn command_cancel(&mut self, sink: &mut impl Sink) {
        if let Some(command) = self.command.take() {
            self.deliver(sink, command.held);
            self.poll_translation(sink, true);
            eprintln!("\r\x1b[KCommand cancelled: the state of the key was lost");
        }
    }

    /// Samples were lost: a command being spoken has a hole in it.
    fn audio_lost(&mut self) {
        if let Some(command) = &mut self.command
            && command.cancelled.is_none()
        {
            command.cancelled = Some("audio was lost");
            eprintln!("\r\x1b[KCommand cancelled: audio was lost");
        }
    }

    /// What the recognizer makes of the audio, as one line of text.
    fn hear(&self, audio: &[f32]) -> String {
        let mut utterance = self.models.recognizer.start();
        let mut agc = Agc::default();
        for chunk in audio.chunks(CHUNK) {
            let mut chunk = chunk.to_vec();
            agc.apply(&mut chunk);
            utterance.accept(&chunk);
        }
        utterance.finish();
        let mut words = Vec::new();
        while let Some(heard) = utterance.decode(
            &self.models.recognizer,
            self.models.opencc.as_ref(),
            Capture::default(),
            0,
            (true, false, true),
        ) {
            words = heard;
        }
        words
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Carry out a command. Returns true for `stop`.
    fn run_command(&mut self, sink: &mut impl Sink, command: Command) -> bool {
        let Command::Edit(intent) = command else {
            return true;
        };
        // Core must be on the editor that has focus.
        let moved = self.focus_change(sink);
        self.deliver(sink, moved);
        match self.policy.edit(intent) {
            Ok(op) => {
                self.deliver(sink, Some(op));
                if let Some(reason) = self.policy.refusal() {
                    eprintln!("\r\x1b[K{reason}");
                }
            }
            Err(reason) => eprintln!("\r\x1b[K{reason}"),
        }
        false
    }

    /// Testing: say `text` as if it had been recognized, and end the utterance.
    fn say(&mut self, sink: &mut impl Sink, text: &str) {
        let moved = self.focus_change(sink);
        self.deliver(sink, moved);
        let capture = self.policy.capture();
        let now = self.samples_fed * 1_000 / u64::from(SAMPLE_RATE);
        let words = text
            .split_whitespace()
            .map(|word| Word {
                text: word.into(),
                timestamps: None,
                first_seen: now,
            })
            .collect();
        let op = self.policy.handle(Event::Hypothesis(capture, words));
        self.deliver(sink, op);
        let op = self.policy.handle(Event::Endpoint(capture.generation));
        self.generation = self.policy.capture().generation;
        self.deliver(sink, op);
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
            if let Err((typed, reason)) = sink.type_text(op.editor, stable) {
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
            if let Err(reason) = sink.edit(op.editor, &op.kind) {
                eprintln!("\r\x1b[K{reason}");
                return SinkAck::Fail {
                    seq,
                    delivered_prefix: String::new(),
                    reason,
                };
            }
            match &op.kind {
                TextOpKind::Erase { expected, .. } => eprintln!("\r\x1b[Kerased: {expected:?}"),
                TextOpKind::Reinsert { text, .. } => eprintln!("\r\x1b[Kput back: {text:?}"),
                _ => eprintln!("\r\x1b[Kline break"),
            }
            String::new()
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

fn dictate(mut options: Options, model: Option<PathBuf>, feed: Option<PathBuf>) -> Result<()> {
    let quit = Arc::new(AtomicBool::new(false));
    let flag = quit.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))?;
    let mut models = Models::load(options, model.as_deref(), true)?;
    let mut x = X11::connect()?;
    x.grab_hotkeys()?;
    if let Err(e) = x.watch_command_key() {
        eprintln!("no command key: {e}");
    }
    if let Err(e) = x.watch_accessibility() {
        eprintln!(
            "no accessibility bus ({e}): typed text can't be read back, so nothing can be erased"
        );
    }
    let mut feed = feed.map(Feed::open).transpose()?;
    eprintln!("language: {} ({})", models.lang.name(), models.lang.code());
    eprintln!(
        "ready: Ctrl+Shift+Space starts and stops dictation, hold Right Ctrl for a command, \
         Ctrl+Shift+L switches language, Ctrl+C quits"
    );

    while run(&models, &mut x, &quit, options.punct, feed.as_mut())? {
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
        x.keys()?;
    }
    Ok(())
}

/// Testing: lines appended to a file, read as they come.
struct Feed {
    reader: std::io::BufReader<std::fs::File>,
    /// What the next command key press hears.
    said: Option<String>,
    /// How long it takes to hear it.
    slow: Duration,
}

impl Feed {
    fn open(path: PathBuf) -> Result<Self> {
        Ok(Self {
            reader: std::io::BufReader::new(std::fs::File::open(path)?),
            said: None,
            slow: Duration::ZERO,
        })
    }

    /// The text to dictate, and sets what the command key will hear.
    fn read(&mut self) -> Vec<String> {
        let mut say = Vec::new();
        let mut line = String::new();
        while self.reader.read_line(&mut line).is_ok_and(|n| n > 0) {
            // A line still being written has no newline yet.
            if !line.ends_with('\n') {
                break;
            }
            match line.trim_end().split_once(' ') {
                Some(("say", text)) => say.push(text.to_owned()),
                Some(("cmd", text)) => self.said = Some(text.to_owned()),
                Some(("delay", ms)) => {
                    self.slow = Duration::from_millis(ms.parse().unwrap_or_default());
                }
                _ => {}
            }
            line.clear();
        }
        say
    }
}

/// Dictate in one language until the user quits (false) or asks for the next
/// language (true).
fn run(
    models: &Models,
    x: &mut X11,
    quit: &AtomicBool,
    punct: punct::Backend,
    mut feed: Option<&mut Feed>,
) -> Result<bool> {
    let mut session: Option<(Session, Mic)> = None;
    let mut switch = false;
    while !switch && !quit.load(Ordering::Relaxed) {
        // The audio first, then the keys: a key event can't belong to audio
        // that was read before it happened, so it never comes late.
        let heard = session.as_mut().map(|(_, mic)| mic.read(false));
        let keys = x.keys()?;
        // The audio, and the command key's edges among it, come before any
        // hotkey: what was said before one belongs to the session it ends.
        let (mut stop_now, mut failed) = (false, false);
        if let (Some((active, mic)), Some((samples, lost))) = (&mut session, heard) {
            if let Some(feed) = feed.as_mut() {
                for text in feed.read() {
                    active.say(x, &text);
                }
            }
            let marks = keys
                .iter()
                .filter_map(|key| {
                    let at = |at| mic.index_at(at).unwrap_or(active.timeline.consumed as i64);
                    Some(match *key {
                        KeyEvent::CmdDown(when, editor) => (
                            at(when),
                            Mark::Down {
                                cancel: None,
                                editor,
                            },
                        ),
                        KeyEvent::CmdUp {
                            used,
                            at: when,
                            editor,
                        } => {
                            let (said, slow) =
                                feed.as_mut().map_or((None, Duration::ZERO), |feed| {
                                    (feed.said.take(), feed.slow)
                                });
                            (
                                at(when),
                                Mark::Up {
                                    used,
                                    said,
                                    slow,
                                    editor,
                                },
                            )
                        }
                        KeyEvent::CmdCancel => (at(Instant::now()), Mark::Cancel),
                        KeyEvent::Hotkey(_) => return None,
                    })
                })
                .collect();
            active.push_marked(x, samples, lost, marks);
            stop_now = active.stopping;
            failed = active.policy.failure().is_some();
        }
        if failed {
            session = None;
            x.restore_keymap()?;
            eprintln!("\r\x1b[Kdictation off after a typing failure");
        } else if stop_now {
            stop(session.take().unwrap(), x)?;
        }
        for key in keys {
            match key {
                KeyEvent::Hotkey(Hotkey::Toggle) => {
                    if let Some(active) = session.take() {
                        stop(active, x)?;
                    } else {
                        let window = x.focused();
                        if window == 0 {
                            eprintln!("can't type here: no focused window");
                        } else {
                            match Mic::open() {
                                Ok(mic) => {
                                    x.refresh_focus();
                                    session =
                                        Some((Session::new(models, Sink::focused(x), x), mic));
                                    eprintln!("dictation on, typing into window {window:#x}");
                                }
                                Err(e) => eprintln!("cannot open the microphone: {e}"),
                            }
                        }
                    }
                }
                KeyEvent::Hotkey(Hotkey::NextLanguage) => {
                    if matches!(punct, punct::Backend::English) {
                        eprintln!("can't switch language: --punct en is English only");
                    } else {
                        switch = true;
                    }
                }
                // Placed among the audio above.
                KeyEvent::CmdDown(..) | KeyEvent::CmdUp { .. } | KeyEvent::CmdCancel => {}
            }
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
    let (last, lost) = mic.read(true);
    drop(mic);
    session.stop(x, last, lost);
    x.restore_keymap()?;
    eprintln!("\r\x1b[Kdictation off");
    Ok(())
}

/// A sink that collects the text, for `--transcribe`.
#[derive(Default)]
struct Transcript(HashMap<u64, String>);

impl Sink for Transcript {
    fn focused(&self) -> u64 {
        1
    }

    fn type_text(&mut self, editor: u64, text: &str) -> std::result::Result<(), (usize, String)> {
        self.0.entry(editor).or_default().push_str(text);
        Ok(())
    }

    fn typed_before(&self, _editor: u64) -> &str {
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
        session.stop(&mut sink, Vec::new(), 0);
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
        plain: false,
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
    // For tests: where to read what to dictate (and its words are typed as given).
    let feed = args
        .iter()
        .position(|arg| arg == "--test-feed")
        .filter(|&at| at + 1 < args.len());
    let feed = feed.map(|at| {
        let path = PathBuf::from(args.remove(at + 1));
        args.remove(at);
        path
    });
    let Some(mut options) = parse_options(&mut args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    options.plain = feed.is_some();
    let punct = options.punct;
    let result = match args.as_slice() {
        [] => dictate(options, None, feed),
        [flag, dir] if flag == "--model" => dictate(options, Some(dir.into()), feed),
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

#[cfg(test)]
mod tests {
    use super::*;
    use talktype_core::{Intent, Language};

    /// What a timeline did, as lines: audio by length, the edges, and when
    /// audio was lost (and whether a key was down then).
    #[derive(Default)]
    struct Recorder {
        log: Vec<String>,
        held: bool,
        stopped: bool,
    }

    impl Router for Recorder {
        fn route(&mut self, samples: Vec<f32>) {
            self.log.push(format!("audio {}", samples.len()));
        }

        fn mark(&mut self, mark: Mark) {
            self.log.push(match mark {
                Mark::Down { cancel, .. } => {
                    self.held = true;
                    format!("down {cancel:?}")
                }
                Mark::Up { said, .. } => {
                    self.held = false;
                    self.stopped = said.as_deref() == Some("stop listening");
                    format!("up: {}", said.as_deref().unwrap_or("the command runs"))
                }
                Mark::Cancel => "cancel".into(),
            });
        }

        fn lost(&mut self) {
            self.log.push(format!("lost, key held: {}", self.held));
        }

        fn stopped(&self) -> bool {
            self.stopped
        }
    }

    fn down() -> Mark {
        Mark::Down {
            cancel: None,
            editor: 1,
        }
    }

    fn up() -> Mark {
        Mark::Up {
            used: false,
            said: None,
            slow: Duration::ZERO,
            editor: 1,
        }
    }

    fn says(text: &str) -> Mark {
        Mark::Up {
            used: false,
            said: Some(text.into()),
            slow: Duration::ZERO,
            editor: 1,
        }
    }

    fn drive(
        timeline: &mut Timeline,
        len: usize,
        lost: u64,
        marks: Vec<(i64, Mark)>,
    ) -> Vec<String> {
        let mut recorder = Recorder::default();
        timeline.drive(&mut recorder, vec![0.0; len], lost, marks);
        recorder.log
    }

    #[test]
    fn a_command_runs_where_its_key_came_up_before_later_audio_is_routed() {
        let mut timeline = Timeline::default();
        // "delete that", Right Ctrl up, and a whole second of more speech in
        // the same read: the command has run before that speech is looked at.
        let log = drive(
            &mut timeline,
            20_000,
            0,
            vec![(1_000, down()), (4_000, up())],
        );
        assert_eq!(
            log,
            [
                "audio 1000",
                "down None",
                "audio 3000",
                "up: the command runs",
                "audio 16000",
            ]
        );
        assert_eq!(timeline.consumed, 20_000);
    }

    #[test]
    fn edges_are_placed_by_index_from_the_first_sample_and_wait_for_their_audio() {
        let cuts = |marks: &[i64], consumed: u64, len: usize| {
            let mut timeline = Timeline {
                consumed,
                ..Timeline::default()
            };
            let log = drive(
                &mut timeline,
                len,
                0,
                marks.iter().map(|&at| (at, down())).collect(),
            );
            let audio: Vec<usize> = log
                .iter()
                .filter_map(|line| line.strip_prefix("audio ")?.parse().ok())
                .collect();
            (audio, timeline.marks.len())
        };
        // Indexes count from the first sample ever, not from this read.
        assert_eq!(
            cuts(&[5_000, 6_500], 4_000, 4_000),
            (vec![1_000, 1_500, 1_500], 0)
        );
        // An edge at the very end or start of a read belongs to it.
        assert_eq!(cuts(&[4_000], 0, 4_000), (vec![4_000], 0));
        assert_eq!(cuts(&[4_000], 4_000, 4_000), (vec![4_000], 0));
        // The release is still ahead of the audio that has arrived: it waits,
        // and what has arrived stays in the hold.
        assert_eq!(cuts(&[1_000, 9_000], 0, 4_000), (vec![1_000, 3_000], 1));
        // No edges: all of it goes where it was going.
        assert_eq!(cuts(&[], 0, 4_000), (vec![4_000], 0));
    }

    #[test]
    fn a_key_down_that_comes_after_its_audio_was_handled_cancels_the_command() {
        let first = |at: i64| {
            let mut timeline = Timeline {
                consumed: 10_000,
                ..Timeline::default()
            };
            drive(&mut timeline, 500, 0, vec![(at, down())])[0..2].to_vec()
        };
        // Clock noise: a few ms behind the audio. Still a command.
        assert_eq!(first(10_000 - SKEW), ["down None", "audio 500"]);
        // Behind audio that has already been dictation: not cut to the next
        // read; the press is cancelled, and what follows is still kept from
        // dictation until the key comes up.
        assert_eq!(
            first(10_000 - SKEW - 1),
            [
                "down Some(\"the key came after its audio was typed\")",
                "audio 500"
            ]
        );
        assert_eq!(
            first(2_000),
            [
                "down Some(\"the key came after its audio was typed\")",
                "audio 500"
            ]
        );
    }

    #[test]
    fn lost_audio_goes_on_the_timeline_and_cancels_a_hold_that_overlaps_it() {
        let mut timeline = Timeline::default();
        // The key goes down; the ring overflows (1 s lost) while it is held.
        let log = drive(&mut timeline, 4_000, 16_000, vec![(1_000, down())]);
        assert_eq!(
            log,
            [
                "audio 1000",
                "down None",
                "audio 3000",
                "lost, key held: true"
            ]
        );
        assert_eq!(timeline.consumed, 20_000);
        // The next read starts after the gap, as the clock (which counts what
        // was lost) sees it: the release at 20 500 is 500 samples in.
        let log = drive(&mut timeline, 1_000, 0, vec![(20_500, up())]);
        assert_eq!(log, ["audio 500", "up: the command runs", "audio 500"]);
        // A key that went down inside the lost stretch is cancelled.
        let mut timeline = Timeline::default();
        drive(&mut timeline, 1_000, 16_000, vec![]);
        let log = drive(&mut timeline, 100, 0, vec![(9_000, down())]);
        assert_eq!(log[0], "down Some(\"audio was lost\")");
        // One that went down after it is not.
        let log = drive(&mut timeline, 100, 0, vec![(17_100, down())]);
        assert_eq!(log[0], "down None");
        // A hold that does not overlap it is not touched.
        let mut timeline = Timeline::default();
        let log = drive(&mut timeline, 4_000, 16_000, vec![]);
        assert_eq!(log, ["audio 4000", "lost, key held: false"]);
    }

    #[test]
    fn nothing_runs_or_is_dictated_after_a_command_that_stops() {
        let mut timeline = Timeline::default();
        // "stop listening", then "delete that" and more speech, all in one read.
        let log = drive(
            &mut timeline,
            20_000,
            16_000,
            vec![
                (1_000, down()),
                (2_000, says("stop listening")),
                (3_000, down()),
                (4_000, says("delete that")),
            ],
        );
        assert_eq!(
            log,
            [
                "audio 1000",
                "down None",
                "audio 1000",
                "up: stop listening"
            ]
        );
        // And the shutdown flush that follows gets nothing either.
        let mut recorder = Recorder {
            stopped: true,
            ..Recorder::default()
        };
        timeline.drive(&mut recorder, vec![0.0; 500], 100, vec![(30_000, down())]);
        assert!(recorder.log.is_empty());
    }

    #[test]
    fn a_command_is_refused_unless_one_editor_had_focus_throughout() {
        assert_eq!(focus_refusal(1, 1, 1), None);
        // The focus moved after both edges were received, before they were
        // looked at: both edges say 1, focus is 2 now.
        assert_eq!(focus_refusal(1, 1, 2), Some("the focus moved"));
        // The key came up in another field than it went down in.
        assert_eq!(
            focus_refusal(1, 2, 2),
            Some("the focus moved while the key was held")
        );
    }

    #[test]
    fn a_hold_that_is_too_long_is_not_kept_as_a_prefix() {
        let second = vec![0.0; SAMPLE_RATE as usize];
        let mut held = CommandKey::default();
        for _ in 0..MAX_COMMAND_S {
            held.listen(second.clone());
        }
        assert!(!held.too_long);
        assert_eq!(held.audio.len(), MAX_COMMAND_S * SAMPLE_RATE as usize);
        held.listen(second.clone());
        assert!(held.too_long);
        // Once over, later audio is not appended either.
        held.listen(vec![0.0; 1]);
        assert_eq!(held.audio.len(), MAX_COMMAND_S * SAMPLE_RATE as usize);
    }

    #[test]
    fn chinese_phrases_match_in_every_script_the_dictation_types() {
        for (language, file, forms) in [
            (Language::Mandarin, "zh.toml", ["s2tw.json", "s2t.json"]),
            (Language::Cantonese, "yue.toml", ["s2hk.json", "s2t.json"]),
        ] {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../commands")
                .join(file);
            let phrases: Vec<String> = std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .filter(|line| !line.trim_start().starts_with('#'))
                .flat_map(|line| {
                    line.split('"')
                        .skip(1)
                        .step_by(2)
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .collect();
            assert!(phrases.len() > 20);
            let commands = commands(if language == Language::Mandarin {
                Lang::Zh
            } else {
                Lang::Yue
            })
            .unwrap();
            for form in forms {
                let script = OpenCc::open(form).unwrap();
                for phrase in &phrases {
                    let said = script.convert(&phrase.replace("{n}", "3")).unwrap();
                    let heard = commands.parse(&said);
                    assert!(
                        heard.is_some(),
                        "{language:?} {form}: {said:?} (from {phrase:?})"
                    );
                    if phrase.contains("{n}") {
                        assert_eq!(heard, Some(Command::Edit(Intent::DeleteWords(3))));
                    }
                }
            }
        }
    }
}
