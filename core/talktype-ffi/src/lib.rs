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

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use talktype_core::{Key, SinkAck, TextOp, TextOpKind};
use talktype_engine::{Fault, Lang, Mark, Models, Options, Script, Session, Sink, State, Status};

uniffi::setup_scaffolding!();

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
    NotACommand,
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
        Status::NotACommand => StatusEvent::NotACommand,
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
        Status::Note(text) => StatusEvent::Note { text },
        // Translation is not built for Android (plan G10).
        Status::Original { .. } | Status::TranslationFailed { .. } => return None,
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
        let ack = self.shell.apply(Op {
            seq: op.seq as i64,
            editor: op.editor as i64,
            kind,
        });
        let typed = &mut self.typed;
        Some(match ack {
            OpAck::Ok { seq, delivered } => {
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

enum Cmd {
    Load(Sender<Result<(), String>>),
    Unload,
    Start(i64, Sender<Result<(), String>>),
    AwaitAudio(Sender<Result<(), String>>),
    Push(Vec<f32>),
    Key { down: bool, editor: u64 },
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
            .spawn(move || worker(&queue, options, &dir, &shell, &listener, &worker_loaded))
            .map_err(failed)?;
        Ok(Arc::new(Self {
            commands,
            shell: sink,
            loaded,
        }))
    }

    /// Load the models, which takes a second or more: call it off the main
    /// thread. Does nothing if they are loaded.
    pub fn load(&self) -> Result<(), EngineError> {
        self.ask(Cmd::Load)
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
    pub fn start(&self, editor: i64) -> Result<(), EngineError> {
        self.ask(|reply| Cmd::Start(editor, reply))
    }

    /// Wait for queued frames to be processed. Used by the debug clip feeder.
    pub fn await_audio(&self) -> Result<(), EngineError> {
        self.ask(Cmd::AwaitAudio)
    }

    /// 16 kHz mono samples, in order, as captured. Never blocks.
    pub fn push(&self, samples: Vec<f32>) {
        self.send(Cmd::Push(samples));
    }

    /// The command key (HOLD CMD) went down or up, between the samples pushed
    /// so far and the next ones.
    pub fn command_key(&self, down: bool) {
        self.send(Cmd::Key {
            down,
            editor: self.shell.focused().max(0) as u64,
        });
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

fn worker(
    queue: &Receiver<Cmd>,
    options: Options,
    dir: &std::path::Path,
    shell: &Arc<dyn EditorSink>,
    foreign: &Arc<dyn StatusListener>,
    loaded: &AtomicBool,
) {
    let foreign = foreign.clone();
    let listener: talktype_engine::Listener = Arc::new(move |status| {
        if let Some(event) = convert(status) {
            foreign.on_status(event);
        }
    });
    let mut sink = FfiSink {
        shell: shell.clone(),
        editor: 0,
        typed: String::new(),
    };
    let mut models: Option<Models> = None;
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
            Cmd::Start(editor, reply) => {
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
                }
                let _ = reply.send(Ok(()));
                dictate(models, queue, &mut sink);
            }
            // Audio, keys and stop after a session ended, or before it began.
            Cmd::Push(_) | Cmd::Key { .. } | Cmd::TestCommand { .. } | Cmd::Undo | Cmd::Stop => {}
            Cmd::AwaitAudio(reply) => {
                let _ = reply.send(Err("no active session".into()));
            }
        }
    }
    drop(models);
    talktype_engine::punct::unload();
}

/// One session, until `Stop`, a `stop` command, or typing failing.
fn dictate(models: &Models, queue: &Receiver<Cmd>, sink: &mut FfiSink) {
    let mut session = Session::new(models, sink.editor, sink);
    let mut at = 0;
    while let Ok(command) = queue.recv() {
        match command {
            Cmd::Push(samples) if sink.focused() != 0 => {
                at += samples.len() as i64;
                session.push_marked(sink, samples, 0, Vec::new());
            }
            Cmd::Key { down, editor } if sink.focused() != 0 => {
                let mark = if down {
                    Mark::Down {
                        cancel: None,
                        editor,
                    }
                } else {
                    key_up(editor, None)
                };
                session.push_marked(sink, Vec::new(), 0, vec![(at, mark)]);
            }
            Cmd::TestCommand { editor, said } if sink.focused() != 0 => {
                let down = Mark::Down {
                    cancel: None,
                    editor,
                };
                session.push_marked(
                    sink,
                    Vec::new(),
                    0,
                    vec![(at, down), (at, key_up(editor, Some(said)))],
                );
            }
            Cmd::Undo if sink.focused() != 0 => session.undo(sink),
            Cmd::Stop => break,
            Cmd::Load(reply) | Cmd::AwaitAudio(reply) => {
                let _ = reply.send(Ok(()));
            }
            Cmd::Start(_, reply) => {
                let _ = reply.send(Err("already dictating".into()));
            }
            Cmd::Push(_) | Cmd::Key { .. } | Cmd::TestCommand { .. } | Cmd::Undo | Cmd::Unload => {}
        }
        if session.stopping() || session.failed() {
            break;
        }
    }
    session.stop(sink, Vec::new(), 0);
}

fn key_up(editor: u64, said: Option<String>) -> Mark {
    Mark::Up {
        used: false,
        said,
        slow: Duration::ZERO,
        editor,
    }
}
