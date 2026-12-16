//! The platform-neutral dictation engine: VAD, speech recognition (all models,
//! Canary's re-decode included), punctuation, the translation worker, and the
//! session that routes audio and the command key into core's commit policy.
//!
//! No microphone, no X11, no accessibility bus: the caller pushes 16 kHz mono
//! samples (and the command key's edges, as the index of the sample each came
//! before) into a [`Session`], gets text back as ops applied to its [`Sink`],
//! and hears about everything else (level, tentative text, command results,
//! errors) as [`Status`] events through the [`Listener`] given to
//! [`Models::load`].
//!
//! Punctuation and translation are plugged into core as plain function
//! pointers, so they live in process-wide state: one set of [`Models`] at a time.

mod asr;
mod command_audio;
pub mod lang;
pub mod perf;
pub mod punct;
mod punct47;
#[cfg(feature = "native")]
pub mod translate;
mod vad;
pub mod wake;

use std::cell::OnceCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

#[cfg(feature = "native")]
use talktype_core::Translation;
use talktype_core::agc::Agc;
use talktype_core::{
    Capture, Command, Commands, CommitPolicy, Config, Event, SinkAck, TextOp, TextOpKind,
    WakeClearance, Word,
};
#[cfg(feature = "native")]
use talktype_mt::OpenCc;

use asr::{Recognizer, Utterance};
pub use lang::{Lang, Script};
/// A translation target, as `--translate-to` names it.
#[cfg(feature = "native")]
pub use talktype_mt::Lang as Target;
use vad::{Gate, Vad};
use wake::Wake;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Typed filesystem cause when loading a model file or pack, so callers can tell a missing
/// download apart from a permissions or I/O failure without parsing formatted strings.
#[derive(Debug)]
pub enum ModelLoadError {
    Missing {
        path: PathBuf,
        detail: Option<String>,
    },
    AccessDenied {
        path: PathBuf,
        source: std::io::Error,
    },
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl std::fmt::Display for ModelLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing {
                path,
                detail: Some(detail),
            } => write!(f, "missing model file {} ({detail})", path.display()),
            Self::Missing { path, detail: None } => {
                write!(f, "missing model file {}", path.display())
            }
            Self::AccessDenied { path, source } => {
                write!(f, "cannot access model file {}: {source}", path.display())
            }
            Self::Io { path, source } => {
                write!(f, "cannot read model file {}: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for ModelLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::AccessDenied { source, .. } | Self::Io { source, .. } => Some(source),
            Self::Missing { .. } => None,
        }
    }
}

pub(crate) fn map_model_io(path: &Path, source: std::io::Error) -> Box<dyn std::error::Error> {
    let err = match source.kind() {
        std::io::ErrorKind::NotFound => ModelLoadError::Missing {
            path: path.to_path_buf(),
            detail: None,
        },
        std::io::ErrorKind::PermissionDenied => ModelLoadError::AccessDenied {
            path: path.to_path_buf(),
            source,
        },
        _ => ModelLoadError::Io {
            path: path.to_path_buf(),
            source,
        },
    };
    Box::new(err)
}

pub(crate) fn check_model_file(path: &Path) -> Result<()> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) => Err(Box::new(ModelLoadError::Missing {
            path: path.to_path_buf(),
            detail: Some("not a regular file".into()),
        })),
        Err(source) => Err(map_model_io(path, source)),
    }
}

pub const SAMPLE_RATE: u32 = 16_000;
pub const ASR_THREADS: i32 = asr::THREADS;
pub const VAD_THREADS: i32 = vad::THREADS;
pub const PUNCT_THREADS: usize = punct47::THREADS;
// Shorter reads on Android let the streaming recognizer run as soon as its
// next encoder window is available.
#[cfg(target_os = "android")]
pub const CHUNK: usize = SAMPLE_RATE as usize / 50;
#[cfg(not(target_os = "android"))]
pub const CHUNK: usize = SAMPLE_RATE as usize / 10;
const VAD_MODEL: &str = "silero_vad.onnx";
/// Why a verified edit can't be done here: what a sink that has none says.
pub const UNSUPPORTED: &str = "Can't erase in this app; use the app's Undo";

/// Where the session is.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Loading models (the language's name).
    Loading(String),
    Idle,
    Listening,
    /// The command key is held.
    Command,
    /// Typing what is left, after stop.
    Finishing,
}

/// What went wrong, for the UI to pick a template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Mic,
    ModelMissing,
    /// The text could not be typed.
    Delivery,
    Other,
}

/// What the engine tells whoever is showing the dictation. The terminal tool
/// prints each as the line it always printed.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    State(State),
    /// 0..1, about 20 times a second, from the audio that comes in.
    Level(f32),
    /// The text heard and not yet typed (when translating, in the source
    /// language). Empty clears it.
    Tentative(String),
    /// Text typed into the editor.
    Commit(String),
    /// A segment was translated, in `ms`.
    Original {
        source: String,
        ms: u64,
    },
    /// A translation failed; the source is kept for Copy.
    TranslationFailed {
        error: String,
        source: String,
    },
    /// What the command key heard.
    Heard(String),
    NotACommand(String),
    Erased(String),
    PutBack(String),
    LineBreak,
    /// A command that stops dictation ran.
    Stopped,
    /// Why an edit or command was not done.
    Refused(String),
    /// A command key press that does not count, and why.
    CommandCancelled(String),
    /// Text that could not be typed: kept for Copy.
    NotTyped(String),
    Error {
        fault: Fault,
        message: String,
    },
    /// A command waits for a second identical hold to confirm it.
    ConfirmPending(String),
    /// Anything else worth a line (focus moved...).
    Note(String),
}

/// Where [`Status`] events go. Called from the thread that drives the session,
/// and from the translation thread.
pub type Listener = Arc<dyn Fn(Status) + Send + Sync>;

/// A level for a meter from a block's rms: -50 dB (silence) to -10 dB (loud
/// speech) mapped to 0..1.
fn level_of(rms: f32) -> f32 {
    ((20.0 * rms.max(1e-5).log10() + 50.0) / 40.0).clamp(0.0, 1.0)
}

#[derive(Clone, Copy)]
pub struct Options {
    pub lang: Lang,
    pub script: Script,
    pub punct: punct::Backend,
    /// Optional checkout cache for companion development.
    pub dev_models: Option<&'static Path>,
    /// None types what was said.
    #[cfg(feature = "native")]
    pub translate_to: Option<talktype_mt::Lang>,
    #[cfg(feature = "native")]
    pub allow_unvalidated: bool,
    /// Type words exactly as given, without punctuation (not for a language
    /// whose recognizer punctuates itself).
    pub plain: bool,
    /// The pause that ends an utterance, in seconds.
    pub pause_s: f32,
    /// Hold text back until the speaker pauses.
    pub type_at_pause_only: bool,
    /// Listen for "Hey TalkType" (off by default; needs `wake/wake.bin` in the models folder).
    pub wake: bool,
}

impl Options {
    pub fn new(lang: Lang, script: Script) -> Self {
        Self {
            lang,
            script,
            punct: punct::Backend::Multi,
            dev_models: None,
            #[cfg(feature = "native")]
            translate_to: None,
            #[cfg(feature = "native")]
            allow_unvalidated: false,
            plain: false,
            pause_s: asr::PAUSE_S,
            type_at_pause_only: false,
            wake: false,
        }
    }
}

/// The command key's audio is kept for this long. A longer hold is not a
/// command (a key held on by mistake): it is not parsed, and not cut short.
const MAX_COMMAND_S: usize = 15;

/// Where committed text goes.
pub trait Sink {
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
        Err(UNSUPPORTED.into())
    }
    /// A sink that takes the ops as they are (composing text for `Tentative`
    /// and the `rest` of a `Commit`, verified edits) and acknowledges each
    /// itself, as plan §3.1 has it: Android's. `None` leaves the op to
    /// `type_text` and `edit`, which is what the desktop sinks do.
    fn apply(&mut self, _op: &TextOp) -> Option<SinkAck> {
        None
    }
    /// Called after processing the end of a speech utterance.
    fn utterance_ended(&mut self) {}
}

/// The loaded models of one language (and one translation direction).
pub struct Models {
    lang: Lang,
    recognizer: Recognizer,
    asr_dir: PathBuf,
    command_recognizer: OnceCell<Option<Recognizer>>,
    /// None runs the recognizer on all audio.
    vad: Option<Vad>,
    /// Converts Chinese output to the user's script.
    #[cfg(feature = "native")]
    opencc: Option<OpenCc>,
    /// The command phrases; Chinese is matched in Simplified characters.
    commands: Commands,
    #[cfg(feature = "native")]
    translation: Option<translate::Running>,
    plain: bool,
    type_at_pause_only: bool,
    wake: Option<wake::WakeNet>,
    listener: Listener,
}

impl Models {
    /// Load what `options` need from `cache` (the models folder), or the
    /// recognizer from `asr_dir` instead of its place in `cache`. `gated`
    /// puts the VAD in front of the recognizer. Unload any earlier `Models`
    /// first, so that two are never in memory at once (plan §1.5).
    pub fn load(
        options: Options,
        cache: &Path,
        asr_dir: Option<&Path>,
        gated: bool,
        listener: Listener,
    ) -> Result<Self> {
        let lang = options.lang;
        #[cfg(not(feature = "native"))]
        if matches!(lang, Lang::Zh | Lang::Yue) {
            return Err("Chinese script conversion is unavailable in this build".into());
        }
        listener(Status::State(State::Loading(lang.name().into())));
        #[cfg(feature = "native")]
        let direction = options.translate_to.map(|to| (lang.mt(options.script), to));
        // Before anything slow, so that switching skips this language at once.
        #[cfg(feature = "native")]
        if let Some((from, to)) = direction {
            translate::check(from, to, options.allow_unvalidated)?;
        }
        if lang.punctuates_itself() {
            punct::unload();
        } else {
            punct::load_from(options.punct, cache, options.dev_models)?;
        }
        let resolve = |id: &str, legacy: &Path| {
            talktype_models::model_dir(cache, options.dev_models, id, legacy)
        };
        let asr_dir = asr_dir.map_or_else(
            || resolve(lang.model(), Path::new(lang.model())),
            Path::to_path_buf,
        );
        let models = Self {
            lang,
            recognizer: Recognizer::load(lang, &asr_dir, options.pause_s, None)?,
            asr_dir,
            command_recognizer: OnceCell::new(),
            vad: gated
                .then(|| {
                    vad::load(
                        &resolve("silero-vad", Path::new("")).join(VAD_MODEL),
                        lang == Lang::Es,
                        options.pause_s,
                    )
                })
                .transpose()?,
            #[cfg(feature = "native")]
            opencc: lang.opencc(options.script).map(OpenCc::open).transpose()?,
            #[cfg(feature = "native")]
            commands: commands(lang)?,
            #[cfg(not(feature = "native"))]
            commands: Commands::plain(lang.core()),
            #[cfg(feature = "native")]
            translation: direction
                .map(|(from, to)| {
                    translate::start_from(cache, options.dev_models, from, to, listener.clone())
                })
                .transpose()?,
            plain: options.plain,
            type_at_pause_only: options.type_at_pause_only,
            wake: options
                .wake
                .then(|| {
                    wake::WakeNet::load(
                        &resolve("wake-hey-talktype", Path::new("wake")).join("wake.bin"),
                    )
                })
                .transpose()?,
            listener: listener.clone(),
        };
        // Loading leaves much freed memory resident (Bergamot reads each model
        // and then copies it, and a switch drops a whole set): hand it back.
        give_back_memory();
        listener(Status::State(State::Idle));
        Ok(models)
    }

    fn command_recognizer(&self) -> Option<&Recognizer> {
        self.command_recognizer
            .get_or_init(|| {
                let load = || -> Result<Option<Recognizer>> {
                    command_audio::hotwords(self.lang, &self.asr_dir, &self.commands)?
                        .map(|hotwords| {
                            Recognizer::load(self.lang, &self.asr_dir, asr::PAUSE_S, Some(hotwords))
                        })
                        .transpose()
                };
                load().unwrap_or_else(|err| {
                    eprintln!("could not load the command decoder: {err}");
                    None
                })
            })
            .as_ref()
    }

    pub fn lang(&self) -> Lang {
        self.lang
    }
}

/// Milliseconds of audio, which is core's clock.
fn ms_of(samples: u64) -> u64 {
    samples * 1_000 / u64::from(SAMPLE_RATE)
}

/// The phrases of `lang`, which Chinese matches in Simplified characters.
#[cfg(feature = "native")]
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

#[cfg(all(target_os = "linux", target_env = "gnu"))]
unsafe extern "C" {
    fn malloc_trim(pad: usize) -> i32;
}

#[cfg(target_os = "android")]
unsafe extern "C" {
    fn mallopt(param: i32, value: i32) -> i32;
}

/// Hand freed heap back to the system (after loading models, which reads and copies them).
pub(crate) fn give_back_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: glibc's malloc_trim is safe to call at any time.
    unsafe {
        malloc_trim(0)
    };
    #[cfg(target_os = "android")]
    // SAFETY: mallopt with M_PURGE / M_PURGE_ALL only releases free memory; an unknown option returns 0.
    unsafe {
        mallopt(-101, 0);
        mallopt(-104, 0);
    }
}

/// One dictation, from hotkey to hotkey.
pub struct Session<'a> {
    models: &'a Models,
    gate: Option<Gate<'a>>,
    agc: Agc,
    utterance: Utterance,
    /// The policy generation whose audio `utterance` holds.
    generation: u64,
    /// Audio time (ms) at which `utterance`'s stream starts, which its word times count from;
    /// None until its first audio arrives.
    origin: Option<u64>,
    onset_peek: OnsetPeek,
    policy: CommitPolicy,
    editor: u64,
    audio: Vec<f32>,
    samples_fed: u64,
    /// Audio time (ms) at which this session's clock starts: a resumed policy has already been
    /// told times up to here, and core's clocks never go back.
    clock_base: u64,
    copies_shown: usize,
    /// While the command key is held, or a command follows "Hey TalkType".
    command: Option<CommandKey>,
    pending_confirmation: Option<PendingConfirmation>,
    wake: Option<wake::Run<'a>>,
    command_pre_roll: Option<command_audio::PreRoll>,
    /// Where the audio has got to, and the command key's edges not yet there.
    timeline: Timeline,
    /// A command asked to stop.
    stopping: bool,
    command_only: bool,
    /// Samples since the last level was told, and their sum of squares.
    meter: (usize, f32),
}

/// An edge of the command key, placed among the audio.
#[derive(Debug)]
pub enum Mark {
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
#[cfg(not(target_os = "android"))]
const SKEW: i64 = SAMPLE_RATE as i64 / 20;
/// On a phone the touch often waits on a busy main thread (a slow editor's commit, a GC pause) before it reaches
/// the engine. What was captured in that wait is still in the 400 ms command pre-roll, which the command falls
/// back on, so a late press is a command and not a cancelled one whose words are lost: 300 ms of samples.
#[cfg(target_os = "android")]
const SKEW: i64 = SAMPLE_RATE as i64 * 3 / 10;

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
            } => {
                self.session.command_up(self.sink, used, said, slow, editor);
                if !self.session.command_only {
                    self.session.emit(Status::State(State::Listening));
                }
            }
            Mark::Cancel => {
                self.session.command_cancel(self.sink);
                if !self.session.command_only {
                    self.session.emit(Status::State(State::Listening));
                }
            }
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

const CONFIRM_WINDOW: Duration = Duration::from_secs(5);

struct PendingConfirmation {
    command: Command,
    editor: u64,
    generation: u64,
    armed: Instant,
}

type CommandDecode = (String, std::result::Result<Option<String>, &'static str>);

/// What the command key collects while it is down.
#[derive(Default)]
struct CommandKey {
    pre_roll: Vec<f32>,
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
    /// After "Hey TalkType": when the command ends, and what to do if it isn't one.
    wake: Option<wake::Endpointer>,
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

/// Tracks a short AGC'd onset window at the start of a gated streaming
/// utterance so a one-shot peek can show the first tentative word within
/// ~300 ms instead of waiting on Zipformer's 320 ms chunk grid.
#[derive(Default)]
struct OnsetPeek {
    buf: Vec<f32>,
    after_open: usize,
    /// 0 = none tried, 1 = first peek was empty, 2 = done for this utterance.
    stage: u8,
    first_at: usize,
    showing: bool,
}

impl OnsetPeek {
    const PRE_KEEP: usize = SAMPLE_RATE as usize * 2 / 5; // 400 ms before VAD open
    const LEAD: usize = SAMPLE_RATE as usize * 4 / 25; // 160 ms before speech onset
    const FIRST_MS: usize = 240;
    const SECOND_MS: usize = 320;
    const RETRY_GAP: usize = SAMPLE_RATE as usize * 2 / 25; // 80 ms after an empty first peek

    fn reset(&mut self) {
        self.buf.clear();
        self.after_open = 0;
        self.stage = 0;
        self.first_at = 0;
        self.showing = false;
    }

    fn mark_main(&mut self) {
        self.buf.clear();
        self.stage = 2;
        self.showing = false;
    }

    fn observe(&mut self, speech: &[f32], chunk_len: usize, opened: bool) {
        if opened {
            let start = speech.len().saturating_sub(Self::PRE_KEEP + chunk_len);
            self.buf.clear();
            self.buf.extend_from_slice(&speech[start..]);
            self.after_open = chunk_len;
            self.stage = 0;
            self.first_at = 0;
        } else if self.stage < 2 && !self.buf.is_empty() {
            self.buf.extend_from_slice(speech);
            self.after_open += speech.len();
        }
    }

    /// The slice to peek on if a speculative onset decode is due now.
    fn due(&self) -> Option<&[f32]> {
        if self.stage >= 2 || self.buf.is_empty() {
            return None;
        }
        let onset =
            find_onset(&self.buf).unwrap_or_else(|| self.buf.len().saturating_sub(self.after_open));
        let elapsed_ms = (self.buf.len() - onset) * 1_000 / SAMPLE_RATE as usize;
        let ready = match self.stage {
            0 => elapsed_ms >= Self::FIRST_MS,
            1 => {
                elapsed_ms >= Self::SECOND_MS && self.after_open >= self.first_at + Self::RETRY_GAP
            }
            _ => false,
        };
        ready.then(|| &self.buf[onset.saturating_sub(Self::LEAD)..])
    }

    fn record(&mut self, found: bool) {
        if found {
            self.showing = true;
            self.stage = 2;
            self.buf.clear();
        } else {
            if self.stage == 0 {
                self.first_at = self.after_open;
            }
            self.stage += 1;
            if self.stage >= 2 {
                self.buf.clear();
            }
        }
    }
}

/// First pair of consecutive 10 ms windows above AGC speech energy floor.
fn find_onset(samples: &[f32]) -> Option<usize> {
    const WIN: usize = SAMPLE_RATE as usize / 100;
    const MIN_MSQ: f32 = 0.0002;
    let mut consec = 0usize;
    for (i, win) in samples.chunks(WIN).enumerate() {
        let msq = win.iter().map(|s| s * s).sum::<f32>() / win.len() as f32;
        if msq >= MIN_MSQ {
            consec += 1;
            if consec >= 2 {
                return Some((i - 1) * WIN);
            }
        } else {
            consec = 0;
        }
    }
    None
}

impl<'a> Session<'a> {
    /// Start dictating into `editor` (the sink's focused editor, or 0).
    pub fn new(models: &'a Models, editor: u64, sink: &impl Sink) -> Self {
        Self::resume(models, editor, sink, None, false)
    }

    /// Start a new capture while retaining the verified edits of the same editor.
    /// Command-only capture discards audio outside the held key.
    pub fn resume(
        models: &'a Models,
        editor: u64,
        sink: &impl Sink,
        policy: Option<CommitPolicy>,
        command_only: bool,
    ) -> Self {
        // Without the `native` feature there is no `translation` field below, and the update is needed.
        #[allow(clippy::needless_update)]
        let config = Config {
            type_at_pause_only: models.type_at_pause_only,
            // Android composes tentative words inline, so batching mid-utterance
            // commits avoids running punct47 and main-thread Binder IPC on every word.
            #[cfg(target_os = "android")]
            commit_batch: 5,
            language: models.lang.core(),
            wake: models.wake.as_ref().map(|net| WakeClearance {
                max_phrase_duration: net.params.phrase_ms,
                detector_latency: net.params.latency_ms,
            }),
            format: (!models.lang.punctuates_itself() && !models.plain).then_some(punct::format),
            #[cfg(feature = "native")]
            translation: models.translation.as_ref().map(|running| Translation {
                target: running.target,
                translate: translate::hook,
            }),
            ..Config::default()
        };
        let clock_base = policy.as_ref().map_or(0, CommitPolicy::wake_watermark);
        let policy = policy.unwrap_or_else(|| {
            let mut policy = CommitPolicy::new(editor, config);
            policy.seed_ledger(sink.typed_before(editor));
            policy
        });
        let generation = policy.capture().generation;
        if !command_only {
            (models.listener)(Status::State(State::Listening));
        }
        Self {
            models,
            gate: models.vad.as_ref().map(Gate::new),
            agc: Agc::default(),
            utterance: models.recognizer.start(),
            generation,
            origin: None,
            onset_peek: OnsetPeek::default(),
            policy,
            editor,
            audio: Vec::new(),
            samples_fed: clock_base * u64::from(SAMPLE_RATE) / 1_000,
            clock_base,
            copies_shown: 0,
            command: None,
            pending_confirmation: None,
            // A command-only session discards audio outside the key: nothing to listen to.
            wake: models
                .wake
                .as_ref()
                .filter(|_| !command_only)
                .map(wake::Run::new),
            command_pre_roll: None,
            timeline: Timeline::default(),
            stopping: false,
            command_only,
            meter: (0, 0.0),
        }
    }

    fn emit(&self, status: Status) {
        (self.models.listener)(status);
    }

    /// How many samples have been accounted for (heard or lost): the index
    /// that the next sample will have, for placing the command key's edges.
    pub fn consumed(&self) -> u64 {
        self.timeline.consumed
    }

    /// A command asked to stop dictation.
    pub fn stopping(&self) -> bool {
        self.stopping
    }

    /// Keep 400 ms of existing dictation audio for early command onsets.
    pub fn enable_command_pre_roll(&mut self) {
        if !self.command_only {
            self.command_pre_roll = Some(command_audio::PreRoll::default());
        }
    }

    /// Whether incoming samples are being collected for the command parser.
    pub fn command_held(&self) -> bool {
        self.command.is_some()
    }

    /// Typing has failed: the session is over.
    pub fn failed(&self) -> bool {
        self.policy.failure().is_some()
    }

    /// Process newly captured audio. Returns false once typing has failed.
    pub fn push(&mut self, sink: &mut impl Sink, samples: Vec<f32>) -> bool {
        self.push_marked(sink, samples, 0, Vec::new());
        self.policy.failure().is_none()
    }

    /// Process newly captured audio, with the command key's edges (as the
    /// index of the sample each came before, among everything captured) and
    /// the number of samples lost after it: what was captured while the key
    /// was held goes to the parser and never to dictation, what was captured
    /// around it goes to dictation, and a command runs where its key came up,
    /// before any later audio is looked at.
    pub fn push_marked(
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

    /// Apply a command edge after the desktop has reconciled its input sources.
    pub fn placed_edge(&mut self, sink: &mut impl Sink, mark: Mark) {
        Driver {
            session: self,
            sink,
        }
        .mark(mark);
    }

    /// Reset the live hypothesis and cancel any hold when capture has a hole
    /// or its edges cannot be placed. Earlier acknowledged text stays owned.
    pub fn discard_input(&mut self, sink: &mut impl Sink, reason: &str) {
        if let Some(command) = &mut self.command {
            command.audio.clear();
            command.pre_roll.clear();
            command.cancelled = Some("command timing could not be resolved");
        }
        self.audio.clear();
        let capture = self.policy.capture();
        let op = self.policy.handle(Event::Hypothesis(capture, Vec::new()));
        self.deliver(sink, op);
        let op = self.policy.handle(Event::Endpoint(capture.generation));
        self.deliver(sink, op);
        self.new_utterance();
        self.gate = self.models.vad.as_ref().map(Gate::new);
        self.reset_level();
        self.emit(Status::CommandCancelled(reason.into()));
        self.emit(Status::State(State::Listening));
    }

    /// Deliver pre-hold text only after the desktop has observed both
    /// controls up. The cancelled command's audio was already discarded.
    pub fn resume_input(&mut self, sink: &mut impl Sink) {
        if let Some(command) = self.command.take() {
            self.deliver(sink, command.held);
        }
    }

    /// Hand audio to the parser while the command key is held, else to
    /// dictation.
    fn route(&mut self, sink: &mut impl Sink, samples: Vec<f32>) {
        self.meter.0 += samples.len();
        self.meter.1 += samples.iter().map(|s| s * s).sum::<f32>();
        if self.meter.0 >= SAMPLE_RATE as usize / 20 {
            let rms = (self.meter.1 / self.meter.0 as f32).sqrt();
            self.meter = (0, 0.0);
            self.emit(Status::Level(level_of(rms)));
        }
        self.hear_wake(sink, &samples);
        if self.pending_confirmation.as_ref().is_some_and(|pending| {
            pending.armed.elapsed() >= CONFIRM_WINDOW || pending.editor != sink.focused()
        }) {
            self.pending_confirmation = None;
        }
        if let Some(command) = &mut self.command {
            // The audio clock counts what the command heard too: the wake detector's does,
            // and core compares the two.
            self.samples_fed += samples.len() as u64;
            let done = command.wake.as_mut().is_some_and(|end| end.push(&samples));
            // Nothing said after the phrase: what is left of its end is not a command.
            let silent = done && command.wake.as_ref().is_some_and(|end| !end.spoke());
            if command.audio.is_empty() && command.cancelled.is_none() {
                // Load the decoder while capture is still collecting the hold.
                self.models.command_recognizer();
            }
            command.listen(samples);
            if silent {
                command.audio.clear();
                command.pre_roll.clear();
            }
            if done {
                self.command_up(sink, false, None, Duration::ZERO, sink.focused());
                self.emit(Status::State(State::Listening));
            }
            return;
        }
        if self.command_only {
            return;
        }
        let moved = self.focus_change(sink);
        self.deliver(sink, moved);
        #[cfg(feature = "native")]
        self.poll_translation(sink, false);
        if let Some(pre_roll) = &mut self.command_pre_roll {
            pre_roll.push(&samples);
        }
        self.audio.extend(samples);
        while self.audio.len() >= CHUNK && self.policy.failure().is_none() {
            let chunk: Vec<f32> = self.audio.drain(..CHUNK).collect();
            self.feed(sink, chunk);
        }
    }

    /// Type any translation that has arrived. With `wait`, all that are due.
    #[cfg(feature = "native")]
    fn poll_translation(&mut self, sink: &mut impl Sink, wait: bool) {
        while translate::finished(wait) {
            let op = self.policy.handle(Event::Poll);
            self.deliver(sink, op);
        }
    }

    fn feed(&mut self, sink: &mut impl Sink, mut chunk: Vec<f32>) {
        let chunk_len = chunk.len();
        self.samples_fed += chunk_len as u64;
        self.agc.apply(&mut chunk);
        let was_open = self.gate.as_ref().is_some_and(Gate::is_open);
        let (speech, ended) = match &mut self.gate {
            Some(gate) => match gate.push(chunk) {
                Some(gated) => gated,
                None => return,
            },
            None => (chunk, false),
        };
        let opened = !was_open && self.gate.as_ref().is_some_and(Gate::is_open);
        // Core drops a generation on focus change: its audio must go too.
        if self.policy.capture().generation != self.generation {
            self.new_utterance();
        }
        // The stream starts with this audio, which ends where the audio fed so far does.
        if self.origin.is_none() {
            self.origin = Some(ms_of(self.samples_fed.saturating_sub(speech.len() as u64)));
        }
        self.onset_peek.observe(&speech, chunk_len, opened);
        // On VAD open, peek before the main stream decodes its silent pre-roll
        // chunks so the first tentative word appears without waiting on them.
        if opened && !ended {
            self.try_peek(sink);
        }
        self.utterance.accept(&speech);
        self.decode(sink, false);
        if !opened && !ended {
            self.try_peek(sink);
        }
        if ended || self.utterance.too_long() {
            self.end_utterance(sink, ended);
        } else if let (Recognizer::Streaming(recognizer), Utterance::Streaming(stream)) =
            (&self.models.recognizer, &self.utterance)
            && recognizer.is_endpoint(stream)
            && self.policy.capture().generation == self.generation
        {
            recognizer.reset(stream);
            if self.onset_peek.showing {
                let capture = self.policy.capture();
                let op = self.policy.handle(Event::Hypothesis(capture, Vec::new()));
                self.deliver(sink, op);
            }
            let op = self.policy.handle(Event::Endpoint(self.generation));
            self.generation = self.policy.capture().generation;
            self.onset_peek.reset();
            self.reset_level();
            self.deliver(sink, op);
            sink.utterance_ended();
        }
    }

    fn try_peek(&mut self, sink: &mut impl Sink) {
        #[cfg(feature = "native")]
        if self.models.translation.is_some() {
            return;
        }
        let capture = self.policy.capture();
        if capture.generation != self.generation || capture.committed_words > 0 {
            return;
        }
        let Some(slice) = self.onset_peek.due() else {
            return;
        };
        let now = ms_of(self.samples_fed);
        let origin = ms_of(self.samples_fed.saturating_sub(slice.len() as u64));
        let words = self.models.recognizer.peek(
            slice,
            #[cfg(feature = "native")]
            self.models.opencc.as_ref(),
            now,
            origin,
        );
        self.onset_peek.record(words.is_some());
        if let Some(words) = words {
            let op = self.policy.handle(Event::Hypothesis(capture, words));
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
        self.origin = None;
        self.onset_peek.reset();
    }

    /// No more audio for this utterance: decode what is left and commit it.
    fn end_utterance(&mut self, sink: &mut impl Sink, after_silence: bool) {
        if self.policy.capture().generation == self.generation {
            self.utterance.finish(after_silence);
            self.decode(sink, true);
            if self.onset_peek.showing {
                let capture = self.policy.capture();
                let op = self.policy.handle(Event::Hypothesis(capture, Vec::new()));
                self.deliver(sink, op);
            }
            let op = self.policy.handle(Event::Endpoint(self.generation));
            self.deliver(sink, op);
            sink.utterance_ended();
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
                #[cfg(feature = "native")]
                self.models.opencc.as_ref(),
                capture,
                now,
                self.origin.unwrap_or(now),
                (idle, lull, last),
            ) else {
                break;
            };
            // Don't let an empty pre-roll decode wipe a speculative first word
            // before the main stream catches up (the final flush always applies).
            if !last && words.is_empty() && self.onset_peek.showing {
                if matches!(self.utterance, Utterance::Canary { .. }) {
                    break;
                }
                continue;
            }
            if !words.is_empty() {
                self.pending_confirmation = None;
            }
            if last || !words.is_empty() {
                self.onset_peek.mark_main();
            }
            // Core types nothing until a segment ends when translating, so
            // the words heard so far are shown from here.
            #[cfg(feature = "native")]
            if self.models.translation.is_some() && !words.is_empty() {
                let heard: Vec<String> = words.iter().map(|word| word.text.clone()).collect();
                self.emit(Status::Tentative(punct::join(&heard)));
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
    pub fn stop(mut self, sink: &mut impl Sink, last: Vec<f32>, lost: u64) {
        self.finish(sink, last, lost, Event::Stop);
    }

    /// Save pending speech for Copy when capture ends with modifiers held
    /// or its input ordering is unknown. Avoid sending keys into the editor.
    pub fn stop_without_typing(self, sink: &impl Sink) {
        struct SaveForCopy<'a, S>(&'a S);

        impl<S: Sink> Sink for SaveForCopy<'_, S> {
            fn focused(&self) -> u64 {
                self.0.focused()
            }

            fn typed_before(&self, editor: u64) -> &str {
                self.0.typed_before(editor)
            }

            fn type_text(&mut self, _: u64, _: &str) -> std::result::Result<(), (usize, String)> {
                Err((0, "capture ended with unresolved command input".into()))
            }
        }

        self.stop(&mut SaveForCopy(sink), Vec::new(), 0);
    }

    /// Close the current utterance but keep the same editor's verified edit
    /// history for a later hold or mic start.
    pub fn park(mut self, sink: &mut impl Sink) -> Option<CommitPolicy> {
        self.finish(sink, Vec::new(), 0, Event::Poll);
        self.policy.failure().is_none().then_some(self.policy)
    }

    fn finish(&mut self, sink: &mut impl Sink, last: Vec<f32>, lost: u64, action: Event) {
        self.emit(Status::State(State::Finishing));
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
            self.end_utterance(sink, false);
        }
        let op = self.policy.handle(action);
        self.deliver(sink, op);
        if self.wake.is_some() {
            // Everything captured has been through the detector.
            let op = self.policy.handle(Event::WakeDrained);
            self.deliver(sink, op);
        }
        #[cfg(feature = "native")]
        self.poll_translation(sink, true);
        self.emit(Status::State(State::Idle));
    }

    /// End recording on a route tied to a focused input context. Focus
    /// invalidation preserves undelivered text without flushing audio into
    /// a different field.
    pub fn editor_lost(mut self, sink: &mut impl Sink) {
        self.command = None;
        let moved = self.focus_change(sink);
        self.deliver(sink, moved);
        self.emit(Status::State(State::Idle));
    }

    /// Tell core if another editor has focus now.
    fn focus_change(&mut self, sink: &impl Sink) -> Option<TextOp> {
        let focused = sink.focused();
        if focused == self.editor {
            return None;
        }
        self.pending_confirmation = None;
        self.editor = focused;
        if let Some(pre_roll) = &mut self.command_pre_roll {
            pre_roll.clear();
        }
        self.emit(Status::Note(format!(
            "focus moved to window {:#x}, field {}",
            focused as u32,
            focused >> 32
        )));
        let op = self.policy.handle(Event::EditorChanged(focused));
        self.policy.seed_ledger(sink.typed_before(focused));
        op
    }

    /// Apply ops to the sink and acknowledge each one.
    fn deliver(&mut self, sink: &mut impl Sink, mut next: Option<TextOp>) {
        if next.as_ref().is_some_and(|op| {
            matches!(&op.kind, TextOpKind::Commit { .. })
                || matches!(&op.kind, TextOpKind::Tentative(text) if !text.is_empty())
        }) {
            self.pending_confirmation = None;
        }
        if let Some(command) = &mut self.command {
            // Typing waits for the command key to come up.
            if let Some(op) = next {
                debug_assert!(command.held.is_none());
                command.held.get_or_insert(op);
            }
            return;
        }
        while let Some(op) = next {
            if matches!(&op.kind, TextOpKind::Commit { .. }) {
                self.pending_confirmation = None;
            }
            let moved = self.focus_change(sink);
            let before = self.policy.ledger().to_owned();
            let ack = if self.policy.can_apply(&op) {
                apply(sink, &op, &self.models.listener)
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
            self.emit(Status::NotTyped(text.clone()));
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
        if self.pending_confirmation.as_ref().is_some_and(|pending| {
            pending.editor != editor
                || pending.generation != self.policy.capture().generation
                || pending.armed.elapsed() >= CONFIRM_WINDOW
        }) {
            self.pending_confirmation = None;
        }
        if let Some(why) = cancel {
            self.emit(Status::CommandCancelled(why.into()));
        }
        self.emit(Status::State(State::Command));
        let mut pre_roll = self
            .command_pre_roll
            .as_mut()
            .map_or_else(Vec::new, command_audio::PreRoll::take);
        if self.editor != editor {
            pre_roll.clear();
        }
        self.command = Some(CommandKey {
            pre_roll,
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
            self.utterance.finish(false);
            while let Some(heard) = self.utterance.decode(
                &self.models.recognizer,
                #[cfg(feature = "native")]
                self.models.opencc.as_ref(),
                capture,
                at,
                self.origin.unwrap_or(at),
                (true, false, true),
            ) {
                words = heard;
            }
        }
        if !words.is_empty() {
            self.pending_confirmation = None;
        }
        let last = self
            .policy
            .handle(Event::CmdFinalized(capture.generation, words));
        self.deliver(sink, last);
        // Closing pre-hold capture advances core's generation even during
        // silence. Carry confirmation across that boundary after settling it.
        if let Some(pending) = &mut self.pending_confirmation {
            pending.generation = self.policy.capture().generation;
        }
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
        self.command_up_with_decoder(sink, used, said, slow, at_up, Self::decode_command);
    }

    fn command_up_with_decoder(
        &mut self,
        sink: &mut impl Sink,
        used: bool,
        said: Option<String>,
        slow: Duration,
        at_up: u64,
        decode: impl FnOnce(&Self, &[f32]) -> std::result::Result<CommandDecode, &'static str>,
    ) {
        let released = Instant::now();
        let Some(command) = self.command.take() else {
            return;
        };
        let down = command.editor;
        self.deliver(sink, command.held);
        #[cfg(feature = "native")]
        self.poll_translation(sink, true);
        let pending = self.pending_confirmation.take();
        if used || command.cancelled.is_some() {
            return;
        }
        if command.too_long {
            self.emit(Status::Note(
                "Command key held too long: nothing run".into(),
            ));
            return;
        }
        sleep(slow);
        #[cfg(target_os = "android")]
        perf::log(&format!(
            "command samples={} pre_roll_samples={} text_fixture={}",
            command.audio.len(),
            command.pre_roll.len(),
            said.is_some()
        ));
        let after_wake = command.wake.is_some();
        let live_audio = said.is_none();
        let strip_wake = |heard: String| {
            if after_wake {
                wake::strip_phrase(&heard)
            } else {
                heard
            }
        };
        let (heard, biased) = if let Some(said) = said {
            (strip_wake(said), Ok(None))
        } else {
            if !command_audio::clean_hold(&command.audio) {
                self.emit(Status::CommandCancelled(
                    "Hold needs speech with quiet audio at both edges".into(),
                ));
                return;
            }
            let (heard, biased) = match decode(self, &command.audio) {
                Ok(decoded) => decoded,
                Err(reason) => {
                    self.emit(Status::Refused(reason.into()));
                    return;
                }
            };
            (strip_wake(heard), biased.map(|text| text.map(strip_wake)))
        };
        let parsed = command_audio::agreed_command(
            &self.models.commands,
            &heard,
            biased.as_ref().map(Option::as_deref).map_err(|e| *e),
        );
        self.emit(Status::Heard(heard.clone()));
        let parsed = match parsed {
            Ok(parsed) => parsed,
            Err(reason) => {
                self.emit(Status::Refused(reason.into()));
                return;
            }
        };
        let Some(command) = parsed else {
            if after_wake && !heard.trim().is_empty() {
                // Not a command: what was said is dictation after all (plan §4.1).
                self.emit(Status::Note("No command recognized. Typed as text.".into()));
                self.test_hypothesis(sink, &heard, true);
            } else {
                // The command key's words were for us, not the document.
                self.emit(Status::NotACommand(heard));
            }
            return;
        };
        if let Command::Edit(_) = command
            && let Some(why) = focus_refusal(down, at_up, sink.focused())
        {
            self.emit(Status::CommandCancelled(why.into()));
            return;
        }
        if live_audio
            && !command_audio::supports_bias(self.models.lang)
            && matches!(command, Command::Edit(_))
        {
            let generation = self.policy.capture().generation;
            let confirmed = pending.is_some_and(|pending| {
                pending.command == command
                    && pending.editor == down
                    && pending.generation == generation
                    && released.duration_since(pending.armed) < CONFIRM_WINDOW
            });
            if !confirmed {
                self.pending_confirmation = Some(PendingConfirmation {
                    command,
                    editor: down,
                    generation,
                    armed: Instant::now(),
                });
                self.emit(Status::ConfirmPending(
                    "Hold and say the same command again to confirm".into(),
                ));
                return;
            }
        }
        self.stopping |= self.run_command(sink, command);
    }

    /// What the command key did can't be known: its audio is dropped, and
    /// nothing runs.
    fn command_cancel(&mut self, sink: &mut impl Sink) {
        self.pending_confirmation = None;
        if let Some(command) = self.command.take() {
            self.deliver(sink, command.held);
            #[cfg(feature = "native")]
            self.poll_translation(sink, true);
            self.emit(Status::CommandCancelled(
                "the state of the key was lost".into(),
            ));
        }
    }

    /// Run the wake detector on audio that just came in: tell core how far it
    /// has heard, and start a command if the phrase was said.
    fn hear_wake(&mut self, sink: &mut impl Sink, samples: &[f32]) {
        let Some(run) = &mut self.wake else {
            return;
        };
        for event in run.push(samples) {
            match event {
                Wake::Processed(at) => {
                    let op = self
                        .policy
                        .handle(Event::WakeProcessed(self.clock_base + ms_of(at)));
                    self.deliver(sink, op);
                }
                Wake::Fired { at } if self.command.is_none() && !self.stopping => {
                    self.wake_fired(sink, at, samples.len());
                }
                Wake::Fired { .. } => self.emit(Status::Note("wake word heard again; busy".into())),
            }
        }
    }

    /// "Hey TalkType" was heard, ending at sample `at` (in the chunk of
    /// `chunk` samples just pushed). What came with it is not dictation, and
    /// not typed: core drops the phrase from what it owns, and the command
    /// that follows is collected like the command key's, until a pause.
    fn wake_fired(&mut self, sink: &mut impl Sink, at: u64, chunk: usize) {
        let Some(run) = &self.wake else {
            return;
        };
        let found = run.locate(at, chunk);
        // Load the command decoder while the command is still being said.
        self.models.command_recognizer();
        // What was heard before is dictation, phrase included: not pre-roll for a later key press.
        if let Some(pre_roll) = &mut self.command_pre_roll {
            pre_roll.clear();
        }
        self.emit(Status::Note(format!(
            "wake word heard (phrase from {} ms)",
            ms_of(found.start)
        )));
        self.emit(Status::State(State::Command));
        self.command = Some(CommandKey {
            editor: sink.focused(),
            audio: found.tail,
            wake: Some(wake::Endpointer::new(found.noise_db)),
            ..CommandKey::default()
        });
        let rest = std::mem::take(&mut self.audio);
        if !rest.is_empty() && self.policy.failure().is_none() {
            self.feed(sink, rest);
        }
        let op = self
            .policy
            .handle(Event::WakeFired(self.clock_base + ms_of(found.start)));
        self.deliver(sink, op);
        // The recognizer heard the phrase: start over.
        self.new_utterance();
        self.gate = self.models.vad.as_ref().map(Gate::new);
        self.reset_level();
    }

    /// Samples were lost: a command being spoken has a hole in it.
    fn audio_lost(&mut self) {
        if let Some(pre_roll) = &mut self.command_pre_roll {
            pre_roll.clear();
        }
        if let Some(command) = &mut self.command
            && command.cancelled.is_none()
        {
            command.cancelled = Some("audio was lost");
            self.emit(Status::CommandCancelled("audio was lost".into()));
        }
    }

    fn decode_command(&self, audio: &[f32]) -> std::result::Result<CommandDecode, &'static str> {
        let heard = self.hear(&self.models.recognizer, audio);
        let biased = if command_audio::supports_bias(self.models.lang) {
            self.models
                .command_recognizer()
                .map(|decoder| Some(self.hear(decoder, audio)))
                .ok_or("biased decoder unavailable")
        } else {
            Ok(None)
        };
        Ok((heard, biased))
    }

    /// Decode the full retained hold through a fresh recognizer stream.
    fn hear(&self, recognizer: &Recognizer, audio: &[f32]) -> String {
        const LEAD_IN: usize = SAMPLE_RATE as usize / 5;
        let mut utterance = recognizer.start();
        utterance.accept(&[0.0; LEAD_IN]);
        let mut agc = Agc::default();
        for chunk in audio.chunks(CHUNK) {
            let mut chunk = chunk.to_vec();
            agc.apply(&mut chunk);
            utterance.accept(&chunk);
        }
        utterance.finish(false);
        let mut words = Vec::new();
        while let Some(heard) = utterance.decode(
            recognizer,
            #[cfg(feature = "native")]
            self.models.opencc.as_ref(),
            Capture::default(),
            0,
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
        let intent = match command {
            Command::Edit(intent) => intent,
            Command::Stop => {
                self.emit(Status::Stopped);
                return true;
            }
            _ => {
                self.emit(Status::Refused("Command not supported yet".into()));
                return false;
            }
        };
        // Core must be on the editor that has focus.
        let moved = self.focus_change(sink);
        self.deliver(sink, moved);
        match self.policy.edit(intent) {
            Ok(op) => {
                self.deliver(sink, Some(op));
                if let Some(reason) = self.policy.refusal() {
                    self.emit(Status::Refused(reason.to_string()));
                }
            }
            Err(reason) => self.emit(Status::Refused(reason.to_string())),
        }
        false
    }

    /// Undo the last erase or line break, as the voice command does (the
    /// overlay's Undo button).
    pub fn undo(&mut self, sink: &mut impl Sink) {
        self.pending_confirmation = None;
        self.run_command(sink, Command::Edit(talktype_core::Intent::Undo));
    }

    /// Testing: say `text` as if it had been recognized, and end the utterance.
    pub fn say(&mut self, sink: &mut impl Sink, text: &str) {
        self.test_hypothesis(sink, text, true);
    }

    /// Testing: publish a hypothesis while keeping the utterance open.
    pub fn draft(&mut self, sink: &mut impl Sink, text: &str) {
        self.test_hypothesis(sink, text, false);
    }

    fn test_hypothesis(&mut self, sink: &mut impl Sink, text: &str, endpoint: bool) {
        if !text.trim().is_empty() {
            self.pending_confirmation = None;
        }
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
        if endpoint {
            let op = self.policy.handle(Event::Endpoint(capture.generation));
            self.generation = self.policy.capture().generation;
            self.deliver(sink, op);
        }
    }
}

fn apply(sink: &mut impl Sink, op: &TextOp, listener: &Listener) -> SinkAck {
    let seq = op.seq;
    if let Some(ack) = sink.apply(op) {
        announce(op, &ack, listener);
        return ack;
    }
    let delivered = match &op.kind {
        TextOpKind::Tentative(text) => {
            listener(Status::Tentative(text.clone()));
            text.clone()
        }
        TextOpKind::Clear => {
            listener(Status::Tentative(String::new()));
            String::new()
        }
        TextOpKind::Commit { stable, rest } => {
            if let Err((typed, reason)) = sink.type_text(op.editor, stable) {
                listener(Status::Error {
                    fault: Fault::Delivery,
                    message: format!("typing stopped: {reason}"),
                });
                return SinkAck::Fail {
                    seq,
                    delivered_prefix: stable[..typed].into(),
                    reason,
                };
            }
            listener(Status::Commit(stable.clone()));
            listener(Status::Tentative(rest.clone()));
            stable.clone()
        }
        TextOpKind::Erase { .. } | TextOpKind::Reinsert { .. } | TextOpKind::Key(_) => {
            if let Err(reason) = sink.edit(op.editor, &op.kind) {
                listener(Status::Refused(reason.clone()));
                return SinkAck::Fail {
                    seq,
                    delivered_prefix: String::new(),
                    reason,
                };
            }
            listener(match &op.kind {
                TextOpKind::Erase { expected, .. } => Status::Erased(expected.clone()),
                TextOpKind::Reinsert { text, .. } => Status::PutBack(text.clone()),
                _ => Status::LineBreak,
            });
            String::new()
        }
    };
    SinkAck::Ack { seq, delivered }
}

/// Report delivery of a sink's native ops through the same status listener.
fn announce(op: &TextOp, ack: &SinkAck, listener: &Listener) {
    match ack {
        SinkAck::Ack { delivered, .. } => match &op.kind {
            TextOpKind::Tentative(text) => listener(Status::Tentative(text.clone())),
            TextOpKind::Clear => listener(Status::Tentative(String::new())),
            TextOpKind::Commit { rest, .. } => {
                listener(Status::Commit(delivered.clone()));
                listener(Status::Tentative(rest.clone()));
            }
            TextOpKind::Erase { expected, .. } => listener(Status::Erased(expected.clone())),
            TextOpKind::Reinsert { text, .. } => listener(Status::PutBack(text.clone())),
            TextOpKind::Key(_) => listener(Status::LineBreak),
        },
        SinkAck::Fail { reason, .. } => {
            // The command path reports edit refusals after core handles the ack.
            if matches!(
                op.kind,
                TextOpKind::Tentative(_) | TextOpKind::Clear | TextOpKind::Commit { .. }
            ) {
                listener(Status::Error {
                    fault: Fault::Delivery,
                    message: format!("typing stopped: {reason}"),
                });
            }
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

    struct RecordingSink {
        editor: u64,
        text: String,
        commits: Vec<String>,
        edits: Vec<TextOpKind>,
        edit_attempts: usize,
    }

    impl Sink for RecordingSink {
        fn focused(&self) -> u64 {
            self.editor
        }

        fn type_text(&mut self, _: u64, text: &str) -> std::result::Result<(), (usize, String)> {
            self.commits.push(text.into());
            self.text.push_str(text);
            Ok(())
        }

        fn typed_before(&self, _: u64) -> &str {
            &self.text
        }

        fn read_back(&mut self, editor: u64, ledger: &str, _: &str) -> String {
            if editor == self.editor && self.text.ends_with(ledger) {
                ledger.into()
            } else {
                String::new()
            }
        }

        fn edit(&mut self, editor: u64, op: &TextOpKind) -> std::result::Result<(), String> {
            self.edit_attempts += 1;
            if let TextOpKind::Erase { expected, .. } = op
                && editor == self.editor
                && self.text.ends_with(expected)
            {
                self.text.truncate(self.text.len() - expected.len());
                self.edits.push(op.clone());
                Ok(())
            } else {
                Err("owned text changed".into())
            }
        }
    }

    fn release_models(lang: Lang, commands: Commands) -> Models {
        let asr_dir = PathBuf::from(
            std::env::var_os("TALKTYPE_RELEASE_TEST_EN_MODEL").expect("set the English model dir"),
        );
        Models {
            lang,
            recognizer: Recognizer::load(Lang::En, &asr_dir, asr::PAUSE_S, None).unwrap(),
            asr_dir,
            command_recognizer: OnceCell::from(None),
            vad: None,
            #[cfg(feature = "native")]
            opencc: None,
            commands,
            #[cfg(feature = "native")]
            translation: None,
            plain: true,
            type_at_pause_only: false,
            wake: None,
            listener: Arc::new(|_| {}),
        }
    }

    fn release_fixture(models: &Models) -> (Session<'_>, RecordingSink) {
        let mut sink = RecordingSink {
            editor: 1,
            text: String::new(),
            commits: Vec::new(),
            edits: Vec::new(),
            edit_attempts: 0,
        };
        let mut session = Session::new(models, sink.editor, &sink);
        let (spoken, suffix) = if models.lang == Lang::Yue {
            ("我 喜歡 蘋果", "喜歡蘋果")
        } else {
            ("one two three", " two three")
        };
        session.say(&mut sink, spoken);
        assert!(sink.text.ends_with(suffix), "{:?}", sink.text);
        sink.commits.clear();
        (session, sink)
    }

    fn release(
        session: &mut Session<'_>,
        sink: &mut RecordingSink,
        decoded: std::result::Result<CommandDecode, &'static str>,
    ) {
        let editor = sink.editor;
        session.command_down(sink, None, editor);
        let mut audio = vec![0.0; SAMPLE_RATE as usize / 5];
        audio[1200..2000].fill(0.1);
        session.route(sink, audio);
        let mut decoder_called = false;
        session.command_up_with_decoder(sink, false, None, Duration::ZERO, editor, |_, _| {
            decoder_called = true;
            decoded
        });
        assert!(decoder_called);
    }

    #[test]
    #[ignore = "requires the cached English ASR model for the surrounding dictation session"]
    fn held_command_release_dispatches_only_an_agreed_edit() {
        // Force a real collision between the English and Mandarin tables.
        let commands = Commands::new(
            Language::Mandarin,
            Box::new(|text| match text {
                "undo" => "换行".into(),
                _ => text.into(),
            }),
        );
        let models = release_models(Lang::En, commands);
        let (mut session, mut sink) = release_fixture(&models);
        let before = sink.text.clone();
        for decoded in [
            Ok(("".into(), Ok(Some("".into())))),
            Ok(("delete two words".into(), Ok(Some("".into())))),
            Ok(("".into(), Ok(Some("delete two words".into())))),
            Err("plain decoder failed"),
            Ok(("delete two words".into(), Err("biased decoder failed"))),
            Ok(("undo".into(), Ok(Some("undo".into())))),
            Ok((
                "delete two words".into(),
                Ok(Some("delete twelve words".into())),
            )),
            Ok(("delete two words".into(), Ok(Some("delete that".into())))),
        ] {
            release(&mut session, &mut sink, decoded);
            assert_eq!(sink.edit_attempts, 0);
            assert!(sink.edits.is_empty());
            assert!(sink.commits.is_empty());
            assert_eq!(sink.text, before);
        }
        release(
            &mut session,
            &mut sink,
            Ok(("delete two words".into(), Ok(Some("erase 2".into())))),
        );
        assert_eq!(sink.edit_attempts, 1);
        assert_eq!(sink.edits.len(), 1);
        assert!(matches!(&sink.edits[0], TextOpKind::Erase { expected, .. }
            if expected == " two three"));
        assert_eq!(sink.text, before.trim_end_matches(" two three"));
        assert!(sink.commits.is_empty());
    }

    #[test]
    #[ignore = "requires the cached English ASR model for the surrounding dictation session"]
    fn held_command_release_confirms_plain_only_edits_and_expires_pending_holds() {
        for (lang, two, one) in [
            (Lang::Es, "borra dos palabras", "borra una palabra"),
            (Lang::Yue, "删走兩個詞", "删走一個詞"),
        ] {
            let models = release_models(lang, commands(lang).unwrap());
            let say = |session: &mut Session<'_>, sink: &mut RecordingSink, text: &str| {
                release(session, sink, Ok((text.into(), Ok(None))));
            };

            let (mut session, mut sink) = release_fixture(&models);
            say(&mut session, &mut sink, two);
            assert!(sink.edits.is_empty());
            say(&mut session, &mut sink, two);
            assert_eq!(sink.edits.len(), 1);

            let (mut session, mut sink) = release_fixture(&models);
            say(&mut session, &mut sink, two);
            session.pending_confirmation.as_mut().unwrap().armed -= CONFIRM_WINDOW;
            say(&mut session, &mut sink, two);
            assert!(sink.edits.is_empty());
            say(&mut session, &mut sink, one);
            assert!(sink.edits.is_empty());
            assert_eq!(
                session.pending_confirmation.as_ref().unwrap().command,
                Command::Edit(Intent::DeleteWords(1))
            );
            say(&mut session, &mut sink, two);
            assert!(sink.edits.is_empty());
            session.say(&mut sink, "four");
            assert!(!sink.commits.is_empty());
            say(&mut session, &mut sink, two);
            assert!(sink.edits.is_empty());

            sink.editor = 2;
            session.route(&mut sink, vec![0.0]);
            sink.editor = 1;
            session.route(&mut sink, vec![0.0]);
            assert!(session.pending_confirmation.is_none());
            say(&mut session, &mut sink, two);
            assert!(sink.edits.is_empty());

            let (mut session, mut sink) = release_fixture(&models);
            say(&mut session, &mut sink, two);
            sink.text.push_str(" external");
            say(&mut session, &mut sink, two);
            assert!(sink.edits.is_empty());
            assert!(sink.commits.is_empty());
            assert_eq!(session.policy.refusal(), Some("owned text changed"));
        }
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

    #[test]
    fn onset_peek_ignores_single_frame_clicks_and_schedules_two_peeks() {
        let mut audio = vec![0.0_f32; SAMPLE_RATE as usize / 2];
        // One 10 ms click at 100 ms must not trigger onset.
        let click = SAMPLE_RATE as usize / 10;
        audio[click..click + SAMPLE_RATE as usize / 100].fill(0.1);
        assert_eq!(find_onset(&audio), None);
        // Sustained speech starting at 250 ms triggers at 250 ms.
        let speech = SAMPLE_RATE as usize / 4;
        audio[speech..speech + SAMPLE_RATE as usize / 20].fill(0.05);
        assert_eq!(find_onset(&audio), Some(speech));

        let mut peek = OnsetPeek::default();
        // VAD opens with 400 ms pre-roll; speech begins 180 ms before open (< 240 ms).
        let mut open_audio = vec![0.0_f32; SAMPLE_RATE as usize];
        let start = open_audio.len() - SAMPLE_RATE as usize * 9 / 50;
        open_audio[start..].fill(0.05);
        peek.observe(&open_audio, 320, true);
        assert!(peek.due().is_none());
        // 60 ms more speech reaches 240 ms -> first peek is due.
        peek.observe(&vec![0.05; SAMPLE_RATE as usize * 3 / 50], 960, false);
        assert!(peek.due().is_some());
        // Empty first peek enforces RETRY_GAP before second peek.
        peek.record(false);
        peek.observe(&vec![0.05; SAMPLE_RATE as usize * 2 / 50], 640, false);
        assert!(peek.due().is_none());
        peek.observe(&vec![0.05; SAMPLE_RATE as usize * 2 / 50], 640, false);
        assert!(peek.due().is_some());
        // Finding words shows speculative text and stops further peeks.
        peek.record(true);
        assert!(peek.showing);
        assert!(peek.due().is_none());
        // Main stream taking over clears speculative state.
        peek.mark_main();
        assert!(!peek.showing);
    }

    #[test]
    fn check_model_file_separates_missing_from_access_denied() {
        let base = std::env::temp_dir().join(format!(
            "talktype-engine-model-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let missing = base.join("missing.onnx");
        let err = check_model_file(&missing).unwrap_err();
        assert!(matches!(
            err.downcast_ref::<ModelLoadError>(),
            Some(ModelLoadError::Missing { .. })
        ));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = base.join("locked");
            std::fs::create_dir_all(&locked).unwrap();
            let file = locked.join("model.onnx");
            std::fs::write(&file, b"x").unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
            let err = check_model_file(&file).unwrap_err();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(
                matches!(
                    err.downcast_ref::<ModelLoadError>(),
                    Some(ModelLoadError::AccessDenied { .. })
                ),
                "{err}"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }
}
