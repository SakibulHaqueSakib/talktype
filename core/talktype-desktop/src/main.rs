//! talktype-dictate: press Ctrl+Shift+Space, speak English, and the words are
//! typed into the focused X11 window.

mod asr;
mod audio;
mod x11;

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::sleep;
use std::time::Duration;

use sherpa_onnx::{OnlineRecognizer, OnlineStream};
use talktype_core::{CommitPolicy, Config, Event, SinkAck, TextOp, TextOpKind};

use audio::{Mic, SAMPLE_RATE};
use x11::X11;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const CHUNK: usize = SAMPLE_RATE as usize / 10;
const DEFAULT_MODEL: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../models/cache/sherpa-onnx-streaming-zipformer-en-2023-06-21"
);
const USAGE: &str = "Usage: talktype-dictate [--model <dir>]
       talktype-dictate --type <text>   type text into the focused window and exit
Ctrl+Shift+Space starts and stops dictation; Ctrl+C quits.";

/// One dictation, from hotkey to hotkey.
struct Session<'a> {
    recognizer: &'a OnlineRecognizer,
    stream: OnlineStream,
    /// The policy generation whose audio `stream` holds.
    generation: u64,
    policy: CommitPolicy,
    editor: u32,
    mic: Mic,
    audio: Vec<f32>,
    samples_fed: u64,
    copies_shown: usize,
}

impl<'a> Session<'a> {
    fn start(recognizer: &'a OnlineRecognizer, editor: u32) -> Result<Self> {
        let config = Config {
            format: Some(asr::lowercase),
            ..Config::default()
        };
        Ok(Self {
            recognizer,
            stream: recognizer.create_stream(),
            generation: 0,
            policy: CommitPolicy::new(editor.into(), config),
            editor,
            mic: Mic::open()?,
            audio: Vec::new(),
            samples_fed: 0,
            copies_shown: 0,
        })
    }

    /// Process the audio captured so far. Returns false once typing has failed.
    fn pump(&mut self, x: &mut X11) -> bool {
        let moved = self.focus_change(x);
        self.deliver(x, moved);
        self.audio.extend(self.mic.read(false));
        while self.audio.len() >= CHUNK && self.policy.failure().is_none() {
            let chunk: Vec<f32> = self.audio.drain(..CHUNK).collect();
            self.feed(x, chunk);
        }
        self.policy.failure().is_none()
    }

    fn feed(&mut self, x: &mut X11, mut chunk: Vec<f32>) {
        // Core drops a generation on focus change: its audio must go too.
        if self.policy.capture().generation != self.generation {
            self.stream = self.recognizer.create_stream();
            self.generation = self.policy.capture().generation;
        }
        self.samples_fed += chunk.len() as u64;
        asr::agc(&mut chunk);
        self.stream.accept_waveform(SAMPLE_RATE as i32, &chunk);
        self.decode(x);
        if self.recognizer.is_endpoint(&self.stream)
            && self.policy.capture().generation == self.generation
        {
            let op = self.policy.handle(Event::Endpoint(self.generation));
            self.recognizer.reset(&self.stream);
            self.generation = self.policy.capture().generation;
            self.deliver(x, op);
        }
    }

    fn decode(&mut self, x: &mut X11) {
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
            let op = self.policy.handle(Event::Hypothesis(capture, words));
            self.deliver(x, op);
        }
    }

    /// Flush the remaining audio and type everything left.
    fn stop(mut self, x: &mut X11) {
        self.pump(x);
        let mut rest = std::mem::take(&mut self.audio);
        rest.extend(self.mic.read(true));
        // Trailing silence lets the model emit the last word.
        rest.resize(rest.len() + SAMPLE_RATE as usize / 2, 0.0);
        self.feed(x, rest);
        if self.policy.capture().generation == self.generation {
            self.stream.input_finished();
            self.decode(x);
        }
        let op = self.policy.handle(Event::Stop);
        self.deliver(x, op);
    }

    /// Tell core if another window has focus now.
    fn focus_change(&mut self, x: &X11) -> Option<TextOp> {
        let focused = x.focused();
        if focused == self.editor {
            return None;
        }
        self.editor = focused;
        eprintln!("\r\x1b[Kfocus moved to window {focused:#x}");
        self.policy.handle(Event::EditorChanged(focused.into()))
    }

    /// Apply ops to the sink and acknowledge each one.
    fn deliver(&mut self, x: &mut X11, mut next: Option<TextOp>) {
        while let Some(op) = next {
            let moved = self.focus_change(x);
            let ack = if self.policy.can_apply(&op) {
                apply(x, &op)
            } else {
                SinkAck::Fail {
                    seq: op.seq,
                    delivered_prefix: String::new(),
                    reason: "stale op".into(),
                }
            };
            // Core must hear about a focus change before the ack of an op
            // it interrupted, or it counts that as a typing failure.
            let moved = moved.or_else(|| self.focus_change(x));
            let after = self.policy.handle(Event::Sink(ack));
            next = moved.or(after);
        }
        for text in &self.policy.undelivered()[self.copies_shown..] {
            eprintln!("\r\x1b[Knot typed (copy it from here): {text}");
        }
        self.copies_shown = self.policy.undelivered().len();
    }
}

fn apply(x: &mut X11, op: &TextOp) -> SinkAck {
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
            if let Err((typed, reason)) = x.type_text(op.editor as u32, stable) {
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

fn dictate(model: PathBuf) -> Result<()> {
    let quit = Arc::new(AtomicBool::new(false));
    let flag = quit.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))?;
    let recognizer = asr::load(&model)?;
    let mut x = X11::connect()?;
    x.grab_hotkey()?;
    eprintln!("ready: Ctrl+Shift+Space starts and stops dictation, Ctrl+C quits");

    let mut session: Option<Session> = None;
    while !quit.load(Ordering::Relaxed) {
        if x.hotkey_pressed()? {
            if let Some(session) = session.take() {
                session.stop(&mut x);
                x.restore_keymap()?;
                eprintln!("\r\x1b[Kdictation off");
            } else {
                let window = x.focused();
                if window == 0 {
                    eprintln!("can't type here: no focused window");
                } else {
                    match Session::start(&recognizer, window) {
                        Ok(new) => {
                            session = Some(new);
                            eprintln!("dictation on, typing into window {window:#x}");
                        }
                        Err(e) => eprintln!("cannot open the microphone: {e}"),
                    }
                }
            }
        }
        if let Some(active) = &mut session
            && !active.pump(&mut x)
        {
            session = None;
            x.restore_keymap()?;
            eprintln!("\r\x1b[Kdictation off after a typing failure");
        }
        sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn type_once(text: &str) -> Result<()> {
    let mut x = X11::connect()?;
    let window = x.focused();
    x.type_text(window, text)
        .map_err(|(typed, reason)| format!("typed {typed} bytes, then: {reason}").into())
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [] => dictate(DEFAULT_MODEL.into()),
        [flag, dir] if flag == "--model" => dictate(dir.into()),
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
