//! The dictation engine for Kotlin (plan §1.2: UniFFI), as the Android IME uses it.
//!
//! One [`Engine`] owns a worker thread that holds the loaded models and the
//! running session. The shell calls it from any thread and never waits for
//! speech: `push`, `command_key`, `undo` and `stop` only queue work.
//!
//! **Text goes out as ops with acks, not as typed strings.** The engine hands
//! each `TextOp` of plan §3.1 to the shell's [`EditorSink::apply`] and gets
//! an [`OpAck`] back. That is what the Kotlin `TextOpsApplier` already is
//! (composing text for `Tentative` and the `rest` of a `Commit`, verified
//! erase), so nothing is flattened to "type this string" and back.
//! `apply` and `read_back` are called on the worker thread and may block:
//! the Kotlin side hops to the main thread, where the `InputConnection` is.
//! Everything else the shell shows comes through [`StatusListener`].

#[cfg(all(target_os = "android", target_arch = "aarch64"))]
mod affinity;
mod audio_clock;
#[cfg(target_os = "android")]
mod perf;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;
#[cfg(target_os = "android")]
use std::time::Instant;

use talktype_core::{CommitPolicy, Key, SinkAck, TextOp, TextOpKind};
use talktype_engine::{
    Fault, Lang, Mark, Models, Options, Script, Session, Sink, State, Status, Target,
};

uniffi::setup_scaffolding!();

fn pcm16_samples(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| f32::from(i16::from_le_bytes(b)) / 32768.0)
        .collect()
}

#[test]
fn pcm16_preserves_sign_scale_and_order() {
    assert_eq!(
        pcm16_samples(&[0, 128, 0xff, 0xff, 0, 0, 0, 64, 0xff, 127]),
        [-1.0, -1.0 / 32768.0, 0.0, 0.5, 32767.0 / 32768.0]
    );
}

#[derive(Debug, uniffi::Error)]
pub enum EngineError {
    Failed { detail: String },
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self::Failed { detail } = self;
        f.write_str(detail)
    }
}

impl std::error::Error for EngineError {}

fn failed(message: impl ToString) -> EngineError {
    EngineError::Failed {
        detail: message.to_string(),
    }
}

/// What to do to the editor (plan §3.1). `seq` and `editor` are the op's.
#[derive(uniffi::Record)]
pub struct Op {
    pub seq: i64,
    pub editor: i64,
    pub kind: OpKind,
}

#[derive(uniffi::Enum)]
pub enum OpKind {
    /// Replace the owned span (the composing region).
    Tentative {
        text: String,
    },
    /// One batch: `stable` becomes final text, `rest` the new owned span.
    Commit {
        stable: String,
        rest: String,
    },
    Clear,
    /// Delete `expected`, which must be what ends the text before the caret.
    Erase {
        expected: String,
    },
    /// Put `text` back after `after`.
    Reinsert {
        text: String,
        after: String,
    },
    ShiftEnter,
}

/// The sink's answer (plan §3.1): applied (`delivered` is the final text of a
/// commit), or not, or only partly.
#[derive(uniffi::Enum)]
pub enum OpAck {
    Ok {
        seq: i64,
        delivered: String,
        composing: bool,
    },
    Fail {
        seq: i64,
        delivered_prefix: String,
        reason: String,
    },
}

/// The editor the dictation types into. Implemented in Kotlin.
#[uniffi::export(with_foreign)]
pub trait EditorSink: Send + Sync {
    /// The editor that has focus now, or 0 for none. Cheap: called a lot.
    fn focused(&self) -> i64;
    /// Apply `op` to the editor and say what happened. Ops for another
    /// editor than the current one are refused with `Fail`.
    fn apply(&self, op: Op) -> OpAck;
    /// After `typed` was committed: the longest tail of `ledger` (all text
    /// typed this session) that the editor shows right before its caret, or
    /// "" when it can't be read or the text is not there. Only text read
    /// back like this is ever erased (plan §4.5).
    fn read_back(&self, editor: i64, ledger: String, typed: String) -> String;
}

#[derive(uniffi::Enum)]
pub enum EngineState {
    /// Loading models (the language's name).
    Loading {
        language: String,
    },
    Idle,
    Listening,
    /// The command key is held.
    Command,
    /// Typing what is left, after stop.
    Finishing,
}

#[derive(uniffi::Enum)]
pub enum EngineFault {
    Mic,
    ModelMissing,
    /// The text could not be typed.
    Delivery,
    Other,
}

/// Everything the engine reports besides ops.
#[derive(uniffi::Enum)]
pub enum StatusEvent {
    State {
        state: EngineState,
    },
    /// 0..1, about 20 times a second.
    Level {
        level: f32,
    },
    /// Heard, not yet typed. Empty clears.
    Tentative {
        text: String,
    },
    /// Typed into the editor.
    Commit {
        text: String,
    },
    Heard {
        text: String,
    },
    NotACommand {
        heard: String,
    },
    Erased {
        text: String,
    },
    PutBack {
        text: String,
    },
    LineBreak,
    /// A `stop` command ran: the shell stops its microphone.
    Stopped,
    Refused {
        reason: String,
    },
    CommandCancelled {
        reason: String,
    },
    /// Could not be typed: keep for Copy.
    NotTyped {
        text: String,
    },
    Error {
        fault: EngineFault,
        message: String,
    },
    Note {
        text: String,
    },
    /// Translation mode: a segment was heard as `source` and translated, taking `ms`. The translation
    /// itself arrives as `Commit`; `source` is the original for the preview.
    Original {
        source: String,
        ms: u64,
    },
    /// A translation failed: nothing was typed for `source`.
    TranslationFailed {
        error: String,
        source: String,
    },
}

fn convert(status: Status) -> Option<StatusEvent> {
    Some(match status {
        Status::State(state) => StatusEvent::State {
            state: match state {
                State::Loading(language) => EngineState::Loading { language },
                State::Idle => EngineState::Idle,
                State::Listening => EngineState::Listening,
                State::Command => EngineState::Command,
                State::Finishing => EngineState::Finishing,
            },
        },
        Status::Level(level) => StatusEvent::Level { level },
        Status::Tentative(text) => StatusEvent::Tentative { text },
        Status::Commit(text) => StatusEvent::Commit { text },
        Status::Heard(text) => StatusEvent::Heard { text },
        Status::NotACommand(heard) => StatusEvent::NotACommand { heard },
        Status::Erased(text) => StatusEvent::Erased { text },
        Status::PutBack(text) => StatusEvent::PutBack { text },
        Status::LineBreak => StatusEvent::LineBreak,
        Status::Stopped => StatusEvent::Stopped,
        Status::Refused(reason) => StatusEvent::Refused { reason },
        Status::CommandCancelled(reason) => StatusEvent::CommandCancelled { reason },
        Status::NotTyped(text) => StatusEvent::NotTyped { text },
        Status::Error { fault, message } => StatusEvent::Error {
            fault: match fault {
                Fault::Mic => EngineFault::Mic,
                Fault::ModelMissing => EngineFault::ModelMissing,
                Fault::Delivery => EngineFault::Delivery,
                Fault::Other => EngineFault::Other,
            },
            message,
        },
        Status::Note(text) | Status::ConfirmPending(text) => StatusEvent::Note { text },
        Status::Original { source, ms } => StatusEvent::Original { source, ms },
        Status::TranslationFailed { error, source } => {
            StatusEvent::TranslationFailed { error, source }
        }
    })
}

/// Where status events go. Called on the worker thread.
#[uniffi::export(with_foreign)]
pub trait StatusListener: Send + Sync {
    fn on_status(&self, status: StatusEvent);
}

/// The engine's [`Sink`] on top of the shell's [`EditorSink`].
struct FfiSink {
    shell: Arc<dyn EditorSink>,
    /// What each editor has been typed so far (acknowledged text, less what
    /// was erased): the next session there goes on from it (spacing, capitals).
    editor: u64,
    typed: String,
    #[cfg(target_os = "android")]
    perf: perf::Session,
}

impl Sink for FfiSink {
    fn focused(&self) -> u64 {
        let focused = self.shell.focused().max(0) as u64;
        if focused == self.editor { focused } else { 0 }
    }

    fn type_text(&mut self, _editor: u64, _text: &str) -> Result<(), (usize, String)> {
        unreachable!("`apply` takes every op")
    }

    fn typed_before(&self, editor: u64) -> &str {
        if editor == self.editor {
            &self.typed
        } else {
            ""
        }
    }

    fn read_back(&mut self, editor: u64, ledger: &str, typed: &str) -> String {
        self.shell
            .read_back(editor as i64, ledger.to_owned(), typed.to_owned())
    }

    fn utterance_ended(&mut self) {
        #[cfg(target_os = "android")]
        self.perf.endpoint();
    }

    fn apply(&mut self, op: &TextOp) -> Option<SinkAck> {
        let kind = match &op.kind {
            TextOpKind::Tentative(text) => OpKind::Tentative { text: text.clone() },
            TextOpKind::Commit { stable, rest } => OpKind::Commit {
                stable: stable.clone(),
                rest: rest.clone(),
            },
            TextOpKind::Clear => OpKind::Clear,
            TextOpKind::Erase { expected, .. } => OpKind::Erase {
                expected: expected.clone(),
            },
            TextOpKind::Reinsert { text, after } => OpKind::Reinsert {
                text: text.clone(),
                after: after.clone(),
            },
            TextOpKind::Key(Key::ShiftEnter) => OpKind::ShiftEnter,
        };
        let ack = talktype_engine::perf::measure(talktype_engine::perf::Stage::TextOps, || {
            self.shell.apply(Op {
                seq: op.seq as i64,
                editor: op.editor as i64,
                kind,
            })
        });
        #[cfg(target_os = "android")]
        if let OpAck::Ok {
            delivered,
            composing,
            ..
        } = &ack
        {
            if *composing {
                self.perf.tentative();
            }
            if matches!(op.kind, TextOpKind::Commit { .. }) && !delivered.is_empty() {
                self.perf.commit();
            }
        }
        let typed = &mut self.typed;
        Some(match ack {
            OpAck::Ok { seq, delivered, .. } => {
                match &op.kind {
                    TextOpKind::Commit { .. } => typed.push_str(&delivered),
                    TextOpKind::Erase { expected, .. } => {
                        if typed.ends_with(expected.as_str()) {
                            typed.truncate(typed.len() - expected.len());
                        }
                    }
                    TextOpKind::Reinsert { text, .. } => typed.push_str(text),
                    TextOpKind::Key(_) => typed.push('\n'),
                    TextOpKind::Tentative(_) | TextOpKind::Clear => {}
                }
                SinkAck::Ack {
                    seq: seq as u64,
                    delivered,
                }
            }
            OpAck::Fail {
                seq,
                delivered_prefix,
                reason,
            } => {
                if let TextOpKind::Commit { .. } = &op.kind {
                    typed.push_str(&delivered_prefix);
                }
                SinkAck::Fail {
                    seq: seq as u64,
                    delivered_prefix,
                    reason,
                }
            }
        })
    }
}

struct AudioFrame {
    samples: Vec<f32>,
    pending: Arc<AtomicUsize>,
    captured_ns: u64,
    #[cfg(target_os = "android")]
    queued: Instant,
    #[cfg(target_os = "android")]
    capture_age: Duration,
}

impl Drop for AudioFrame {
    fn drop(&mut self) {
        self.pending.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, uniffi::Enum)]
pub enum CommandAction {
    Down,
    Up,
    Cancel,
}

struct TimedKey {
    action: CommandAction,
    at_ns: u64,
    editor: u64,
    said: Option<String>,
}

impl TimedKey {
    fn mark(self) -> Mark {
        match self.action {
            CommandAction::Down => Mark::Down {
                cancel: None,
                editor: self.editor,
            },
            CommandAction::Up => key_up(self.editor, self.said),
            CommandAction::Cancel => Mark::Cancel,
        }
    }
}

enum Cmd {
    Load(Sender<Result<(), String>>),
    Unload,
    Translate(Option<Target>, Sender<Result<(), String>>),
    Start(i64, bool, Sender<Result<(), String>>),
    AwaitAudio(Sender<Result<(), String>>),
    Push(AudioFrame),
    Key(TimedKey),
    TestCommand { editor: u64, said: String },
    Undo,
    Stop,
}

/// The dictation engine: models, and one session at a time.
#[derive(uniffi::Object)]
pub struct Engine {
    commands: Sender<Cmd>,
    shell: Arc<dyn EditorSink>,
    loaded: Arc<AtomicBool>,
    audio_pending: Arc<AtomicUsize>,
}

#[uniffi::export]
impl Engine {
    /// `models_dir` holds `silero_vad.onnx`, `punct47/` and the recogniser's
    /// folder. The IME currently supports `en`. Call [`Engine::load`] to load its models.
    #[uniffi::constructor]
    pub fn new(
        models_dir: String,
        language: String,
        sink: Arc<dyn EditorSink>,
        listener: Arc<dyn StatusListener>,
        capture_chunk: u32,
    ) -> Result<Arc<Self>, EngineError> {
        if language != "en" {
            return Err(failed(format!(
                "language unavailable in the IME: {language}"
            )));
        }
        let (commands, queue) = mpsc::channel();
        let options = Options::new(Lang::En, Script::Hans);
        let (shell, dir) = (sink.clone(), PathBuf::from(models_dir));
        let loaded = Arc::new(AtomicBool::new(false));
        let worker_loaded = loaded.clone();
        thread::Builder::new()
            .name("tt-engine".into())
            .spawn(move || {
                #[cfg(target_os = "android")]
                log_configuration(capture_chunk);
                #[cfg(not(target_os = "android"))]
                let _ = capture_chunk;
                worker(&queue, options, &dir, &shell, &listener, &worker_loaded);
            })
            .map_err(failed)?;
        Ok(Arc::new(Self {
            commands,
            shell: sink,
            loaded,
            audio_pending: Arc::new(AtomicUsize::new(0)),
        }))
    }

    /// Load the models, which takes a second or more: call it off the main
    /// thread. Does nothing if they are loaded.
    pub fn load(&self) -> Result<(), EngineError> {
        self.ask(Cmd::Load)
    }

    /// Dictate as translation into `target` ("es", "bn", "zh-Hans", "zh-Hant"), or as plain dictation
    /// with `None`. Takes effect at the next [`Engine::load`]: a change drops the loaded models.
    /// Refused while a session runs, and for a target Android cannot do.
    pub fn set_translation(&self, target: Option<String>) -> Result<(), EngineError> {
        let target = target.map(|code| parse_target(&code)).transpose()?;
        self.ask(|reply| Cmd::Translate(target, reply))
    }

    /// Free the models (the IME does this after 5 minutes idle). Ignored
    /// while a session runs.
    pub fn unload(&self) {
        self.send(Cmd::Unload);
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded.load(Ordering::Acquire)
    }

    /// Start dictating into the focused editor. The models must be loaded.
    pub fn start(&self, editor: i64, command_only: bool) -> Result<(), EngineError> {
        self.ask(|reply| Cmd::Start(editor, command_only, reply))
    }

    /// Wait for queued frames to be processed. Used by the debug clip feeder.
    pub fn await_audio(&self) -> Result<(), EngineError> {
        self.ask(Cmd::AwaitAudio)
    }

    /// Live mic input. UniFFI transfers a ByteArray in bulk, avoiding a boxed
    /// list of 16,000 floats per second on the keyboard's recording path.
    pub fn push_pcm16(&self, pcm: Vec<u8>, captured_ns: u64, capture_age_ns: u64) {
        self.push(pcm16_samples(&pcm), captured_ns, capture_age_ns);
    }

    /// 16 kHz mono samples, in order, as captured. Never blocks.
    pub fn push(&self, samples: Vec<f32>, captured_ns: u64, capture_age_ns: u64) {
        #[cfg(not(target_os = "android"))]
        let _ = capture_age_ns;
        self.audio_pending.fetch_add(1, Ordering::Relaxed);
        self.send(Cmd::Push(AudioFrame {
            samples,
            pending: self.audio_pending.clone(),
            captured_ns,
            #[cfg(target_os = "android")]
            queued: Instant::now(),
            #[cfg(target_os = "android")]
            capture_age: Duration::from_nanos(capture_age_ns),
        }));
    }

    /// Reprint the last completed Android session's timing summary.
    pub fn perf_report(&self) {
        #[cfg(target_os = "android")]
        perf::report();
    }

    /// Place a key edge at its monotonic capture time. Only the debug receiver
    /// supplies text at release, as an alternative to recognising the audio.
    pub fn command_key(&self, action: CommandAction, at_ns: u64, said: Option<String>) {
        self.send(Cmd::Key(TimedKey {
            action,
            at_ns,
            editor: self.shell.focused().max(0) as u64,
            said,
        }));
    }

    /// For tests, as `talktype-dictate --test-feed` has it: hold and release
    /// the command key at this point, with `said` as what the command key
    /// heard (the audio between the edges is not used).
    pub fn test_command(&self, said: String) {
        self.send(Cmd::TestCommand {
            editor: self.shell.focused().max(0) as u64,
            said,
        });
    }

    /// Undo the last erase or line break, as the voice command does.
    pub fn undo(&self) {
        self.send(Cmd::Undo);
    }

    /// End the session: what was heard is typed first. Ends with
    /// `State(Idle)`.
    pub fn stop(&self) {
        self.send(Cmd::Stop);
    }
}

/// The translation targets of the phone: English into each, one Bergamot model apiece. Chinese output
/// from Chinese speech would need OpenCC, which Android does not have, and Cantonese is off until G5.
const TARGETS: [&str; 4] = ["es", "bn", "zh-Hans", "zh-Hant"];

fn parse_target(code: &str) -> Result<Target, EngineError> {
    if !TARGETS.contains(&code) {
        return Err(failed(format!(
            "cannot translate into {code} on this phone"
        )));
    }
    code.parse().map_err(failed)
}

/// An English-to-`code` translation pack and whether it is downloaded.
#[derive(uniffi::Record)]
pub struct TranslationPack {
    pub code: String,
    pub installed: bool,
}

/// The translation packs this phone can use, in the order the keyboard offers them.
#[uniffi::export]
pub fn translation_packs(models_dir: String) -> Vec<TranslationPack> {
    let packs = talktype_models::embedded()
        .map(|catalogue| catalogue.packs(std::path::Path::new(&models_dir), None))
        .unwrap_or_default();
    TARGETS
        .iter()
        .map(|code| TranslationPack {
            code: (*code).to_owned(),
            installed: packs
                .iter()
                .any(|pack| pack.id == format!("mt-en-{code}") && pack.installed),
        })
        .collect()
}

/// Measurement (debug broadcast): translate `text` from `from` to `to` with freshly loaded packs and log
/// the load and translation times to TTPerf. Returns the translation.
#[uniffi::export]
pub fn translate_probe(
    models_dir: String,
    from: String,
    to: String,
    text: String,
) -> Result<String, EngineError> {
    let lang = |code: &str| code.parse::<Target>().map_err(failed);
    let (out, times, pss) = talktype_engine::translate::probe(
        std::path::Path::new(&models_dir),
        lang(&from)?,
        lang(&to)?,
        &text,
    )
    .map_err(failed)?;
    #[cfg(target_os = "android")]
    talktype_engine::perf::log(&format!(
        "translate probe {from}->{to} load_ms={} pss_kb={pss} translate_ms={:?}",
        times[0],
        &times[1..]
    ));
    #[cfg(not(target_os = "android"))]
    let _ = (times, pss);
    Ok(out)
}

impl Engine {
    fn send(&self, command: Cmd) {
        let _ = self.commands.send(command);
    }

    fn ask(&self, make: impl FnOnce(Sender<Result<(), String>>) -> Cmd) -> Result<(), EngineError> {
        let (reply, answer) = mpsc::channel();
        self.send(make(reply));
        answer
            .recv()
            .map_err(|_| failed("the engine thread is gone"))?
            .map_err(failed)
    }
}

#[cfg(target_os = "android")]
fn log_configuration(capture_chunk: u32) {
    use std::sync::Once;
    static CONFIG: Once = Once::new();
    let cores = thread::available_parallelism().map_or(0, usize::from);
    #[cfg(target_arch = "aarch64")]
    let (abi, affinity) = ("arm64-v8a", affinity::pin_big_pair());
    #[cfg(not(target_arch = "aarch64"))]
    let (abi, affinity) = (std::env::consts::ARCH, None::<[usize; 2]>);
    CONFIG.call_once(|| {
        let cpus = affinity.map_or_else(|| "scheduler".into(), |[a, b]| format!("{a},{b}"));
        talktype_engine::perf::log(&format!(
            "config abi={abi} cores={cores} capture_chunk_samples={capture_chunk} engine_chunk_samples={} sherpa_asr_threads={} sherpa_vad_threads={} ort_punct_intra_threads={} decode_cpus={cpus}",
            talktype_engine::CHUNK, talktype_engine::ASR_THREADS, talktype_engine::VAD_THREADS, talktype_engine::PUNCT_THREADS,
        ));
    });
}

fn worker(
    queue: &Receiver<Cmd>,
    mut options: Options,
    dir: &std::path::Path,
    shell: &Arc<dyn EditorSink>,
    foreign: &Arc<dyn StatusListener>,
    loaded: &AtomicBool,
) {
    let foreign = foreign.clone();
    let listener: talktype_engine::Listener = Arc::new(move |status| {
        #[cfg(target_os = "android")]
        perf::command_outcome(&status);
        if let Some(event) = convert(status) {
            foreign.on_status(event);
        }
    });
    let mut sink = FfiSink {
        shell: shell.clone(),
        editor: 0,
        typed: String::new(),
        #[cfg(target_os = "android")]
        perf: perf::Session::default(),
    };
    let mut models: Option<Models> = None;
    let mut policy: Option<CommitPolicy> = None;
    while let Ok(command) = queue.recv() {
        match command {
            Cmd::Load(reply) => {
                let result = if models.is_some() {
                    Ok(())
                } else {
                    Models::load(options, dir, None, true, listener.clone())
                        .map(|loaded| models = Some(loaded))
                        .map_err(|e| e.to_string())
                };
                if let Err(message) = &result {
                    listener(Status::Error {
                        fault: Fault::ModelMissing,
                        message: message.clone(),
                    });
                }
                loaded.store(result.is_ok(), Ordering::Release);
                let _ = reply.send(result);
            }
            Cmd::Unload => {
                models = None;
                talktype_engine::punct::unload();
                loaded.store(false, Ordering::Release);
            }
            Cmd::Translate(target, reply) => {
                if options.translate_to != target {
                    options.translate_to = target;
                    models = None;
                    talktype_engine::punct::unload();
                    loaded.store(false, Ordering::Release);
                }
                let _ = reply.send(Ok(()));
            }
            Cmd::Start(editor, command_only, reply) => {
                let Some(models) = &models else {
                    let _ = reply.send(Err("the models are not loaded".into()));
                    continue;
                };
                if editor <= 0 || editor != shell.focused() {
                    let _ = reply.send(Err("editor no longer focused".into()));
                    continue;
                }
                if sink.editor != editor as u64 {
                    sink.editor = editor as u64;
                    sink.typed.clear();
                    policy = None;
                }
                let _ = reply.send(Ok(()));
                policy = dictate(
                    models,
                    queue,
                    &mut sink,
                    policy,
                    command_only,
                    options.translate_to.is_some(),
                );
            }
            // Audio, keys and stop after a session ended, or before it began.
            Cmd::Push(_) | Cmd::Key(_) | Cmd::TestCommand { .. } | Cmd::Undo | Cmd::Stop => {}
            Cmd::AwaitAudio(reply) => {
                let _ = reply.send(Err("no active session".into()));
            }
        }
    }
    drop(models);
    talktype_engine::punct::unload();
}

/// One session, until `Stop`, a `stop` command, or typing failing.
fn dictate(
    models: &Models,
    queue: &Receiver<Cmd>,
    sink: &mut FfiSink,
    policy: Option<CommitPolicy>,
    command_only: bool,
    translating: bool,
) -> Option<CommitPolicy> {
    #[cfg(not(target_os = "android"))]
    let _ = translating;
    #[cfg(target_os = "android")]
    {
        sink.perf = perf::Session::default();
        sink.perf.waits_for_commit = translating;
        talktype_engine::perf::take();
    }
    let mut session = Session::resume(models, sink.editor, sink, policy, command_only);
    session.enable_command_pre_roll();
    let mut clock = audio_clock::CaptureClock::default();
    if command_only {
        #[cfg(target_os = "android")]
        talktype_engine::perf::log("edge=Down sample=0 mode=command_only");
        session.push_marked(
            sink,
            Vec::new(),
            0,
            vec![(
                0,
                Mark::Down {
                    cancel: None,
                    editor: sink.editor,
                },
            )],
        );
    }
    while let Ok(command) = queue.recv() {
        match command {
            Cmd::Push(mut frame) if sink.focused() != 0 => {
                let count = frame.samples.len();
                let marks = clock.frame(count, frame.captured_ns);
                let released = command_only
                    && marks
                        .iter()
                        .any(|(_, mark)| matches!(mark, Mark::Up { .. } | Mark::Cancel));
                #[cfg(target_os = "android")]
                let (queued, depth) = {
                    let capture = frame
                        .queued
                        .checked_sub(frame.capture_age)
                        .unwrap_or(frame.queued);
                    let queued = frame.queued.elapsed();
                    let depth = frame.pending.load(Ordering::Relaxed).saturating_sub(1);
                    if !command_only && !session.command_held() {
                        sink.perf.capture(&frame.samples, capture);
                    }
                    (queued, depth)
                };
                session.push_marked(sink, std::mem::take(&mut frame.samples), 0, marks);
                #[cfg(target_os = "android")]
                sink.perf.chunk(count, frame.capture_age, queued, depth);
                if released {
                    break;
                }
            }
            Cmd::Key(key) if sink.focused() != 0 => {
                if let Some(mark) = clock.key(key) {
                    let released = command_only && matches!(mark.1, Mark::Up { .. } | Mark::Cancel);
                    session.push_marked(sink, Vec::new(), 0, vec![mark]);
                    if released {
                        break;
                    }
                }
            }
            Cmd::TestCommand { editor, said } if !command_only && sink.focused() != 0 => {
                let down = Mark::Down {
                    cancel: None,
                    editor,
                };
                session.push_marked(
                    sink,
                    Vec::new(),
                    0,
                    vec![
                        (clock.position, down),
                        (clock.position, key_up(editor, Some(said))),
                    ],
                );
            }
            Cmd::Undo if sink.focused() != 0 => session.undo(sink),
            Cmd::Stop => break,
            Cmd::Load(reply) | Cmd::AwaitAudio(reply) => {
                let _ = reply.send(Ok(()));
            }
            Cmd::Translate(_, reply) => {
                let _ = reply.send(Err("stop dictating first".into()));
            }
            Cmd::Start(_, _, reply) => {
                let _ = reply.send(Err("already dictating".into()));
            }
            Cmd::Push(_) | Cmd::Key(_) | Cmd::TestCommand { .. } | Cmd::Undo | Cmd::Unload => {}
        }
        if session.stopping() || session.failed() {
            break;
        }
    }
    let policy = session.park(sink);
    #[cfg(target_os = "android")]
    sink.perf.finish();
    policy
}

fn key_up(editor: u64, said: Option<String>) -> Mark {
    Mark::Up {
        used: false,
        said,
        slow: Duration::ZERO,
        editor,
    }
}
