//! The X11 shell around the dictation engine: microphone (cpal), hotkeys and
//! typing (X11, XTest), reading back and erasing (AT-SPI). `talktype-dictate`
//! and the desktop app both run [`serve`].

mod a11y;
mod audio;
mod x11;

use std::io::BufRead as _;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::Receiver,
};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub use audio::SAMPLE_RATE;
pub use talktype_engine as engine;
use talktype_engine::{Fault, Listener, Mark, Models, Options, Session, Sink, State, Status};

use audio::Mic;
use x11::{Hotkey, KeyEvent, X11};

pub type Result<T> = talktype_engine::Result<T>;

/// The models folder of a checkout (what `talktype-dictate` uses).
pub const MODELS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../models/cache");

/// What a window asks of the running service, besides the keyboard.
#[derive(Clone, Copy)]
pub enum Control {
    /// Start or stop, as Ctrl+Shift+Space does.
    Toggle,
    Start,
    Stop,
    /// The command key (the overlay's button) goes down or up.
    CommandKey(bool),
    /// Undo the last erase (the overlay's button).
    Undo,
    /// Reload the models for other options (language, translation, script,
    /// pause, punctuation). Ends a dictation in progress first.
    Configure(Options),
}

/// What [`serve`] runs on.
pub struct Setup<'a> {
    pub options: Options,
    /// The models folder.
    pub models: &'a Path,
    /// The starting language's recognizer, if not in its place in `models`.
    pub asr_dir: Option<&'a Path>,
    /// Testing: lines of what to dictate.
    pub feed: Option<Feed>,
    /// Grab Ctrl+Shift+L, which switches to the next language (the terminal
    /// tool; the app has a picker).
    pub language_hotkey: bool,
}

/// Testing: lines appended to a file, read as they come.
pub struct Feed {
    reader: std::io::BufReader<std::fs::File>,
    /// What the next command key press hears.
    said: Option<String>,
    /// How long it takes to hear it.
    slow: Duration,
}

impl Feed {
    pub fn open(path: PathBuf) -> Result<Self> {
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

fn note(listener: &Listener, text: impl Into<String>) {
    listener(Status::Note(text.into()));
}

fn error(listener: &Listener, fault: Fault, text: impl Into<String>) {
    listener(Status::Error {
        fault,
        message: text.into(),
    });
}

/// Load, then dictate with the hotkeys (and `control`) until `quit` is set.
pub fn serve(
    mut setup: Setup,
    control: Option<&Receiver<Control>>,
    quit: &AtomicBool,
    listener: &Listener,
) -> Result<()> {
    let mut options = setup.options;
    let mut models = Models::load(options, setup.models, setup.asr_dir, true, listener.clone())?;
    let mut x = X11::connect()?;
    x.grab_hotkeys(setup.language_hotkey)?;
    if let Err(e) = x.watch_command_key() {
        note(listener, format!("no command key: {e}"));
    }
    if let Err(e) = x.watch_accessibility() {
        note(
            listener,
            format!(
                "no accessibility bus ({e}): typed text can't be read back, so nothing can be erased"
            ),
        );
    }
    note(
        listener,
        format!(
            "language: {} ({})",
            models.lang().name(),
            models.lang().code()
        ),
    );
    note(
        listener,
        if setup.language_hotkey {
            "ready: Ctrl+Shift+Space starts and stops dictation, hold Right Ctrl for a command, \
             Ctrl+Shift+L switches language, Ctrl+C quits"
        } else {
            "ready: Ctrl+Shift+Space starts and stops dictation, hold Right Ctrl for a command"
        },
    );

    loop {
        let next = run(
            &models,
            &mut x,
            quit,
            options,
            setup.feed.as_mut(),
            control,
            listener,
        )?;
        let start = Instant::now();
        let wanted = match next {
            Next::Quit => return Ok(()),
            Next::Language => None,
            Next::Configure(wanted) => Some(wanted),
        };
        // Unload before loading, so that two recognizers are never in memory
        // at once (plan §1.5).
        drop(models);
        let before = options;
        models = loop {
            let mut trying = wanted.unwrap_or(options);
            if wanted.is_none() {
                trying.lang = options.lang.next();
            }
            match Models::load(trying, setup.models, None, true, listener.clone()) {
                Ok(models) => {
                    options = trying;
                    break models;
                }
                Err(e) if wanted.is_some() => {
                    // Asked for by name: say why not, and go back.
                    error(
                        listener,
                        Fault::ModelMissing,
                        format!("cannot switch to {}: {e}", trying.lang.name()),
                    );
                    options = before;
                    break Models::load(options, setup.models, None, true, listener.clone())?;
                }
                Err(e) => {
                    note(
                        listener,
                        format!("cannot switch to {}: {e}", trying.lang.name()),
                    );
                    // The next language along.
                    options.lang = trying.lang;
                }
            }
        };
        note(
            listener,
            format!(
                "language: {} ({}), switched in {} ms",
                models.lang().name(),
                models.lang().code(),
                start.elapsed().as_millis()
            ),
        );
        // Presses made while loading are not further switches.
        x.keys()?;
    }
}

enum Next {
    Quit,
    Language,
    Configure(Options),
}

/// Dictate with one set of models until the user quits, asks for the next
/// language, or `control` asks for other options.
fn run(
    models: &Models,
    x: &mut X11,
    quit: &AtomicBool,
    options: Options,
    mut feed: Option<&mut Feed>,
    control: Option<&Receiver<Control>>,
    listener: &Listener,
) -> Result<Next> {
    let mut session: Option<(Session, Mic)> = None;
    let mut next = None;
    while next.is_none() && !quit.load(Ordering::Relaxed) {
        // The audio first, then the keys: a key event can't belong to audio
        // that was read before it happened, so it never comes late.
        let heard = session.as_mut().map(|(_, mic)| mic.read(false));
        let mut keys = x.keys()?;
        let mut undo = false;
        for asked in control.into_iter().flat_map(|c| c.try_iter()) {
            let at = Instant::now();
            let editor = x.editor();
            match asked {
                Control::Toggle => keys.push(KeyEvent::Hotkey(Hotkey::Toggle)),
                Control::Start if session.is_none() => keys.push(KeyEvent::Hotkey(Hotkey::Toggle)),
                Control::Stop if session.is_some() => keys.push(KeyEvent::Hotkey(Hotkey::Toggle)),
                Control::Start | Control::Stop => {}
                Control::CommandKey(true) => keys.push(KeyEvent::CmdDown(at, editor)),
                Control::CommandKey(false) => keys.push(KeyEvent::CmdUp {
                    used: false,
                    at,
                    editor,
                }),
                Control::Undo => undo = true,
                Control::Configure(wanted) => next = Some(Next::Configure(wanted)),
            }
        }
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
                    let at = |at| mic.index_at(at).unwrap_or(active.consumed() as i64);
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
            stop_now = active.stopping();
            failed = active.failed();
        }
        if let (true, Some((active, _))) = (undo, &mut session) {
            active.undo(x);
        }
        if failed {
            session = None;
            x.restore_keymap()?;
            note(listener, "dictation off after a typing failure");
            listener(Status::State(State::Idle));
        } else if stop_now {
            stop(session.take().unwrap(), x, listener)?;
        }
        for key in keys {
            match key {
                KeyEvent::Hotkey(Hotkey::Toggle) => {
                    if let Some(active) = session.take() {
                        stop(active, x, listener)?;
                    } else {
                        let window = x.focused();
                        if window == 0 {
                            error(listener, Fault::Other, "can't type here: no focused window");
                        } else {
                            match Mic::open() {
                                Ok(mic) => {
                                    x.refresh_focus();
                                    session =
                                        Some((Session::new(models, Sink::focused(x), x), mic));
                                    note(
                                        listener,
                                        format!("dictation on, typing into window {window:#x}"),
                                    );
                                }
                                Err(e) => error(
                                    listener,
                                    Fault::Mic,
                                    format!("cannot open the microphone: {e}"),
                                ),
                            }
                        }
                    }
                }
                KeyEvent::Hotkey(Hotkey::NextLanguage) => {
                    if matches!(options.punct, engine::punct::Backend::English) {
                        note(
                            listener,
                            "can't switch language: --punct en is English only",
                        );
                    } else {
                        next = Some(Next::Language);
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
        stop(active, x, listener)?;
    }
    Ok(next.unwrap_or(Next::Quit))
}

fn stop((session, mut mic): (Session, Mic), x: &mut X11, listener: &Listener) -> Result<()> {
    let (last, lost) = mic.read(true);
    drop(mic);
    session.stop(x, last, lost);
    x.restore_keymap()?;
    note(listener, "dictation off");
    Ok(())
}

/// Type `text` into the focused window and return.
pub fn type_once(text: &str) -> Result<()> {
    let mut x = X11::connect()?;
    let window = x.focused();
    x.type_text(window, text)
        .map_err(|(typed, reason)| format!("typed {typed} bytes, then: {reason}").into())
}
