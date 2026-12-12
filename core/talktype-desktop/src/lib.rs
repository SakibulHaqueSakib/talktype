//! The desktop shell around the dictation engine. On Linux it uses IBus on
//! GNOME Wayland and XTest with AT-SPI on X11; on Windows it uses `SendInput`
//! with UI Automation. The CLI and desktop app both run [`serve`].

#[cfg(target_os = "linux")]
mod a11y;
mod audio;
#[cfg(target_os = "linux")]
#[path = "../../../linux-im/ibus-engine/sink.rs"]
mod ibus;
#[cfg(windows)]
mod uia;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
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
#[cfg(target_os = "linux")]
use ibus::Ibus;
#[cfg(target_os = "linux")]
use x11::X11;

pub type Result<T> = talktype_engine::Result<T>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hotkey {
    /// Ctrl+Shift+Space: start or stop dictation.
    Toggle,
    /// IBus toggle received in this focus generation.
    ToggleIn(u64),
    /// Ctrl+Shift+L: switch to the next language.
    NextLanguage,
}

/// What the keyboard did that this program cares about. Times are on this
/// machine's monotonic clock so they can be placed among audio samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyEvent {
    Hotkey(Hotkey),
    /// Right Ctrl went down: the command key (plan §3.8). With the editor that
    /// had focus when the event was received.
    CmdDown(Instant, u64),
    /// Right Ctrl came up. `used` means another key or a button was pressed
    /// while it was held, so it was a shortcut and not a command.
    CmdUp {
        used: bool,
        at: Instant,
        /// The editor that had focus when the event was received.
        editor: u64,
    },
    /// What the keyboard did while Right Ctrl was held can't be known (its
    /// release never came): no command.
    CmdCancel,
}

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

enum Fed {
    Say(String),
    Draft(String),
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
    fn read(&mut self) -> Vec<Fed> {
        let mut say = Vec::new();
        let mut line = String::new();
        while self.reader.read_line(&mut line).is_ok_and(|n| n > 0) {
            // A line still being written has no newline yet.
            if !line.ends_with('\n') {
                break;
            }
            match line.trim_end().split_once(' ') {
                Some(("say", text)) => say.push(Fed::Say(text.to_owned())),
                Some(("draft", text)) => say.push(Fed::Draft(text.to_owned())),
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

trait Route: Sink {
    fn keys(&mut self) -> Result<Vec<KeyEvent>>;
    fn start_editor(&mut self, requested: Option<u64>) -> std::result::Result<u64, &'static str>;
    fn begin(&mut self, editor: u64) -> u64;
    fn finish(&mut self) -> Result<()>;
    fn start_message(&self, editor: u64) -> String;

    fn lost_editor(&self) -> bool {
        false
    }

    fn test_feed_without_mic(&self) -> bool {
        false
    }
}

#[cfg(target_os = "linux")]
impl Route for X11 {
    fn keys(&mut self) -> Result<Vec<KeyEvent>> {
        X11::keys(self)
    }

    fn start_editor(&mut self, _requested: Option<u64>) -> std::result::Result<u64, &'static str> {
        let window = X11::focused(self);
        (window != 0)
            .then_some(u64::from(window))
            .ok_or("can't type here: no focused window")
    }

    fn begin(&mut self, _editor: u64) -> u64 {
        self.refresh_focus();
        Sink::focused(self)
    }

    fn finish(&mut self) -> Result<()> {
        self.restore_keymap()
    }

    fn start_message(&self, window: u64) -> String {
        format!("dictation on, typing into window {window:#x}")
    }
}

#[cfg(target_os = "linux")]
fn wayland() -> bool {
    match std::env::var("XDG_SESSION_TYPE").as_deref() {
        Ok("wayland") => true,
        Ok("x11") => false,
        _ => std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty()),
    }
}

#[cfg(target_os = "linux")]
fn gnome() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
        desktop
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("gnome"))
    })
}

/// Load, then dictate with the hotkeys (and `control`) until `quit` is set.
#[cfg(target_os = "linux")]
pub fn serve(
    setup: Setup,
    control: Option<&Receiver<Control>>,
    quit: &AtomicBool,
    listener: &Listener,
) -> Result<()> {
    if wayland() {
        if !gnome() {
            return Err("can't type here: this IBus route requires a GNOME Wayland session".into());
        }
        return serve_ibus(setup, control, quit, listener);
    }
    let models = Models::load(
        setup.options,
        setup.models,
        setup.asr_dir,
        true,
        listener.clone(),
    )?;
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
    serve_on(setup, models, x, control, quit, listener)
}

/// Load, then dictate with the hotkeys (and `control`) until `quit` is set.
#[cfg(windows)]
pub fn serve(
    setup: Setup,
    control: Option<&Receiver<Control>>,
    quit: &AtomicBool,
    listener: &Listener,
) -> Result<()> {
    let models = Models::load(
        setup.options,
        setup.models,
        setup.asr_dir,
        true,
        listener.clone(),
    )?;
    let route = windows::Windows::connect(setup.language_hotkey)?;
    if !route.has_uia() {
        note(
            listener,
            "no UI Automation connection: typed text can't be read back, so nothing can be erased",
        );
    }
    serve_on(setup, models, route, control, quit, listener)
}

/// Entry point for the IBus component's Exec command. --test-feed also
/// exercises the same path under a private IBus daemon on Xvfb.
#[cfg(target_os = "linux")]
pub fn serve_ibus(
    setup: Setup,
    control: Option<&Receiver<Control>>,
    quit: &AtomicBool,
    listener: &Listener,
) -> Result<()> {
    if setup.feed.is_none() && !(wayland() && gnome()) {
        return Err("can't type here: this IBus route requires a GNOME Wayland session".into());
    }
    let route = Ibus::connect(setup.language_hotkey)?;
    let models = Models::load(
        setup.options,
        setup.models,
        setup.asr_dir,
        true,
        listener.clone(),
    )?;
    note(
        listener,
        "IBus route: select TalkType and focus a text field",
    );
    serve_on(setup, models, route, control, quit, listener)
}

#[cfg(not(target_os = "linux"))]
pub fn serve_ibus(
    _setup: Setup,
    _control: Option<&Receiver<Control>>,
    _quit: &AtomicBool,
    _listener: &Listener,
) -> Result<()> {
    Err("IBus is only supported on Linux".into())
}

fn serve_on(
    mut setup: Setup,
    mut models: Models,
    mut route: impl Route,
    control: Option<&Receiver<Control>>,
    quit: &AtomicBool,
    listener: &Listener,
) -> Result<()> {
    let mut options = setup.options;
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
            &mut route,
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
        route.keys()?;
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
    route: &mut impl Route,
    quit: &AtomicBool,
    options: Options,
    mut feed: Option<&mut Feed>,
    control: Option<&Receiver<Control>>,
    listener: &Listener,
) -> Result<Next> {
    let mut session: Option<(Session, Option<Mic>)> = None;
    let mut next = None;
    while next.is_none() && !quit.load(Ordering::Relaxed) {
        // The audio first, then the keys: a key event can't belong to audio
        // that was read before it happened, so it never comes late.
        let heard = session.as_mut().map(|(_, mic)| {
            mic.as_mut()
                .map_or_else(Default::default, |mic| mic.read(false))
        });
        let mut keys = route.keys()?;
        if route.lost_editor()
            && let Some((active, mic)) = session.take()
        {
            drop(mic);
            active.editor_lost(route);
            route.finish()?;
            note(listener, "dictation off: IBus input context changed");
        }
        let mut undo = false;
        for asked in control.into_iter().flat_map(|c| c.try_iter()) {
            let at = Instant::now();
            let editor = route.focused();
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
                for fed in feed.read() {
                    match fed {
                        Fed::Say(text) => active.say(route, &text),
                        Fed::Draft(text) => active.draft(route, &text),
                    }
                }
            }
            let marks = keys
                .iter()
                .filter_map(|key| {
                    let at = |at| {
                        mic.as_ref()
                            .and_then(|mic| mic.index_at(at))
                            .unwrap_or(active.consumed() as i64)
                    };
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
            active.push_marked(route, samples, lost, marks);
            stop_now = active.stopping();
            failed = active.failed();
        }
        if let (true, Some((active, _))) = (undo, &mut session) {
            active.undo(route);
        }
        if failed {
            session = None;
            route.finish()?;
            note(listener, "dictation off after a typing failure");
            listener(Status::State(State::Idle));
        } else if stop_now {
            stop(session.take().unwrap(), route, listener)?;
        }
        for key in keys {
            match key {
                KeyEvent::Hotkey(hotkey @ (Hotkey::Toggle | Hotkey::ToggleIn(_))) => {
                    if let Some(active) = session.take() {
                        stop(active, route, listener)?;
                        continue;
                    }
                    let requested = match hotkey {
                        Hotkey::ToggleIn(editor) => Some(editor),
                        _ => None,
                    };
                    let editor = match route.start_editor(requested) {
                        Ok(editor) => editor,
                        Err(reason) => {
                            error(listener, Fault::Other, reason);
                            continue;
                        }
                    };
                    let mic = if feed.is_some() && route.test_feed_without_mic() {
                        Ok(None)
                    } else {
                        Mic::open().map(Some)
                    };
                    match mic {
                        Ok(mic) => {
                            let focused = route.begin(editor);
                            session = Some((Session::new(models, focused, route), mic));
                            note(listener, route.start_message(editor));
                        }
                        Err(e) => error(
                            listener,
                            Fault::Mic,
                            format!("cannot open the microphone: {e}"),
                        ),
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
        stop(active, route, listener)?;
    }
    Ok(next.unwrap_or(Next::Quit))
}

fn stop(
    (session, mic): (Session, Option<Mic>),
    route: &mut impl Route,
    listener: &Listener,
) -> Result<()> {
    let (last, lost) = mic.map_or_else(Default::default, |mut mic| mic.read(true));
    session.stop(route, last, lost);
    route.finish()?;
    note(listener, "dictation off");
    Ok(())
}

/// Type `text` into the focused window and return.
#[cfg(target_os = "linux")]
pub fn type_once(text: &str) -> Result<()> {
    if wayland() {
        return Err("use the active TalkType IBus engine to type on Wayland".into());
    }
    let mut x = X11::connect()?;
    let window = x.focused();
    x.type_text(window, text)
        .map_err(|(typed, reason)| format!("typed {typed} bytes, then: {reason}").into())
}

/// Type `text` into the focused window and return.
#[cfg(windows)]
pub fn type_once(text: &str) -> Result<()> {
    windows::type_once(text)
}
