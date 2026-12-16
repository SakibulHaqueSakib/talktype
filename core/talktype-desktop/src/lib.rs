//! The desktop shell around the dictation engine. On Linux it uses IBus on
//! GNOME Wayland and XTest with AT-SPI on X11; on Windows it uses `SendInput`
//! with UI Automation. The CLI and desktop app both run [`serve`].

#[cfg(target_os = "linux")]
mod a11y;
mod audio;
#[cfg(any(windows, test))]
mod hookbatch;
#[cfg(target_os = "linux")]
#[path = "../../../linux-im/ibus-engine/sink.rs"]
mod ibus;
#[cfg(windows)]
mod uia;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
mod x11;

use std::collections::VecDeque;
use std::io::BufRead as _;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc::Receiver,
};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub use audio::SAMPLE_RATE;
pub use talktype_engine as engine;
use talktype_engine::{Fault, Listener, Mark, Models, Options, Session, Sink, Status};

use audio::{AudioChunk, Mic};
#[cfg(target_os = "linux")]
use ibus::Ibus;
#[cfg(target_os = "linux")]
use x11::X11;

pub type Result<T> = talktype_engine::Result<T>;

/// Win32 `ERROR_HOTKEY_ALREADY_REGISTERED` (1409 / `0x0581`).
pub const ERROR_HOTKEY_ALREADY_REGISTERED: u32 = 1409;

/// Typed Windows global-hotkey registration failure carrying the Win32 error code when present.
#[derive(Debug)]
pub struct HotkeyError {
    pub hotkey: &'static str,
    pub win32_code: Option<u32>,
    pub detail: String,
}

impl std::fmt::Display for HotkeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for HotkeyError {}

/// Parse a Win32 error code out of an `HRESULT_FROM_WIN32` hex token (`0x8007XXXX`).
pub fn parse_win32_hresult_code(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    for i in 0..bytes.len().saturating_sub(9) {
        if bytes[i] == b'0' && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
            let hex = text.get(i + 2..i + 10)?;
            if let Ok(hr) = u32::from_str_radix(hex, 16)
                && (hr & 0xFFFF_0000) == 0x8007_0000
            {
                return Some(hr & 0x0000_FFFF);
            }
        }
    }
    None
}

/// Wrap Windows `RegisterHotKey` startup errors into a typed [`HotkeyError`] preserving the Win32 code.
pub fn classify_windows_hotkey_error(
    err: Box<dyn std::error::Error>,
) -> Box<dyn std::error::Error> {
    let detail = err.to_string();
    let lower = detail.to_ascii_lowercase();
    let hotkey = if lower.contains("cannot register ctrl+shift+space") {
        Some("Ctrl+Shift+Space")
    } else if lower.contains("cannot register ctrl+shift+l") {
        Some("Ctrl+Shift+L")
    } else {
        None
    };
    let Some(hotkey) = hotkey else {
        return err;
    };
    let win32_code = parse_win32_hresult_code(&detail);
    Box::new(HotkeyError {
        hotkey,
        win32_code,
        detail,
    })
}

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
    /// A hotkey, and when it was pressed.
    Hotkey(Hotkey, Instant),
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

/// Whether the command key is down, from the events seen so far. A route that
/// sees events while no dictation runs keeps one, so that dictation started
/// during a hold knows about it.
#[derive(Default)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct CommandHold(bool);

impl CommandHold {
    pub(crate) fn observe(&mut self, events: &[KeyEvent]) {
        for event in events {
            match event {
                KeyEvent::CmdDown(..) => self.0 = true,
                KeyEvent::CmdUp { .. } | KeyEvent::CmdCancel => self.0 = false,
                KeyEvent::Hotkey(..) => {}
            }
        }
    }

    pub(crate) fn held(&self) -> bool {
        self.0
    }
}

/// The models folder of a checkout (what `talktype-dictate` uses).
pub const MODELS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../models/cache");

/// What a window asks of the running service, besides the keyboard.
#[derive(Clone, Copy)]
pub enum Control {
    /// Start or stop, as Ctrl+Shift+Space does. Each carries the instant it
    /// was asked for: a command key released after that is not obeyed.
    Toggle(Instant),
    Start(Instant),
    Stop(Instant),
    /// Undo the last erase (the overlay's button).
    Undo,
    /// Reload the models for other options (language, translation, script,
    /// pause, punctuation). Ends a dictation in progress first.
    Configure(Options),
}

/// The overlay timestamps and enqueues each edge under the same lock that
/// the capture thread uses to certify how far it has drained the queue.
#[derive(Clone, Default)]
pub struct CommandButton(Arc<Mutex<ButtonState>>);

#[derive(Default)]
struct ButtonState {
    down: bool,
    edges: Vec<(Instant, bool)>,
}

impl CommandButton {
    pub fn set(&self, down: bool) {
        let mut state = self.0.lock().unwrap();
        if down != state.down {
            state.edges.push((Instant::now(), down));
            state.down = down;
        }
    }

    fn drain(&self) -> ButtonBatch {
        let mut state = self.0.lock().unwrap();
        ButtonBatch {
            through: Instant::now(),
            down: state.down,
            edges: std::mem::take(&mut state.edges),
        }
    }
}

struct ButtonBatch {
    through: Instant,
    down: bool,
    edges: Vec<(Instant, bool)>,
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
    pub command_button: Option<CommandButton>,
    /// Start dictation once the route and models are ready (e.g. carried through startup recovery).
    pub start_on_ready: Option<Instant>,
    /// Called once models and route are ready, and after a requested `Control::Configure` succeeds.
    pub on_ready: Option<Arc<dyn Fn() + Send + Sync>>,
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

pub(crate) struct KeyBatch {
    events: Vec<KeyEvent>,
    through: Instant,
    uncertainty: Duration,
    keys_up: Option<bool>,
    /// Right Ctrl was seen going down and not up. Separate from `keys_up`,
    /// which is also false while the key's state is only doubtful.
    down: bool,
    /// Right Ctrl input was late or lost in a way that may reach audio the
    /// source's earlier batches already let go.
    fault: bool,
}

trait Route: Sink {
    fn keys(&mut self) -> Result<Vec<KeyEvent>>;

    /// Whether the events `keys` returned, over all calls, leave the command
    /// key down. Idle batches count: a hold may begin before dictation does.
    fn commands_held(&self) -> bool {
        false
    }

    /// Before the last batch of a stop: make `cut` (now, without one) a time
    /// the next batch can certify, and return it. Routes whose batches reach
    /// the present need nothing.
    fn settle(&mut self, cut: Option<Instant>) -> Option<Instant> {
        cut
    }

    fn key_batch(&mut self) -> Result<KeyBatch> {
        let through = Instant::now();
        let events = self.keys()?;
        // IBus dispatches and drains events on this same thread. Events
        // queued after this drain have later producer timestamps.
        Ok(KeyBatch {
            events,
            through,
            uncertainty: Duration::from_millis(1),
            keys_up: Some(!self.commands_held()),
            down: self.commands_held(),
            fault: false,
        })
    }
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

    fn key_batch(&mut self) -> Result<KeyBatch> {
        X11::key_batch(self)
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
    mut setup: Setup,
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
    setup.options.wake = false;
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
    mut setup: Setup,
    control: Option<&Receiver<Control>>,
    quit: &AtomicBool,
    listener: &Listener,
) -> Result<()> {
    setup.options.wake = false;
    let models = Models::load(
        setup.options,
        setup.models,
        setup.asr_dir,
        true,
        listener.clone(),
    )?;
    let route = windows::Windows::connect(setup.language_hotkey)
        .map_err(classify_windows_hotkey_error)?;
    if let Some(err) = route.uia_error() {
        return Err(format!(
            "UI Automation is unavailable ({err}): dictation needs it to check for password fields"
        )
        .into());
    }
    serve_on(setup, models, route, control, quit, listener)
}

/// Entry point for the IBus component's Exec command. --test-feed also
/// exercises the same path under a private IBus daemon on Xvfb.
#[cfg(target_os = "linux")]
pub fn serve_ibus(
    mut setup: Setup,
    control: Option<&Receiver<Control>>,
    quit: &AtomicBool,
    listener: &Listener,
) -> Result<()> {
    if setup.feed.is_none() && !(wayland() && gnome()) {
        return Err("can't type here: this IBus route requires a GNOME Wayland session".into());
    }
    let route = Ibus::connect(setup.language_hotkey)?;
    setup.options.wake = false;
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

/// Coalesce controls queued while models or the route were initializing:
/// keep at most one pending Start so extra queued toggles never flip recording back off.
pub fn drain_startup_controls(
    mut pending_start: Option<Instant>,
    queued: impl IntoIterator<Item = Control>,
) -> (Option<Instant>, Option<Options>) {
    let mut pending_config = None;
    for asked in queued {
        match asked {
            Control::Start(at) | Control::Toggle(at) => {
                pending_start.get_or_insert(at);
            }
            Control::Stop(_) => {
                pending_start = None;
            }
            Control::Configure(wanted) => {
                pending_config = Some(wanted);
            }
            Control::Undo => {}
        }
    }
    (pending_start, pending_config)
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
    let mut pending_start = setup.start_on_ready.take();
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
            "ready: Ctrl+Shift+Space starts and stops dictation, hold Right Ctrl for a command, Ctrl+Shift+L switches language, Ctrl+C quits"
        } else {
            "ready: Ctrl+Shift+Space starts and stops dictation, hold Right Ctrl for a command"
        },
    );
    if let Some(on_ready) = &setup.on_ready {
        on_ready();
    }
    let mut initial_configure = None;
    if let Some(rx) = control {
        let (start, cfg) = drain_startup_controls(pending_start, rx.try_iter());
        pending_start = start;
        initial_configure = cfg;
    }

    loop {
        let next = if let Some(wanted) = initial_configure.take() {
            Next::Configure(wanted)
        } else {
            run(
                &models,
                &mut route,
                quit,
                options,
                &mut setup,
                control,
                pending_start.take(),
                listener,
            )?
        };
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
        let mut configure_failed = false;
        models = loop {
            let mut trying = wanted.unwrap_or(options);
            trying.wake = false;
            if wanted.is_none() {
                trying.lang = options.lang.next();
            }
            match Models::load(trying, setup.models, None, true, listener.clone()) {
                Ok(models) => {
                    options = trying;
                    break models;
                }
                Err(e) if wanted.is_some() => {
                    configure_failed = true;
                    // Asked for by name: say why not, and go back.
                    let fault = if matches!(
                        e.downcast_ref::<engine::ModelLoadError>(),
                        Some(engine::ModelLoadError::Missing { .. })
                    ) {
                        Fault::ModelMissing
                    } else {
                        Fault::Other
                    };
                    error(
                        listener,
                        fault,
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
        if !configure_failed && let Some(on_ready) = &setup.on_ready {
            on_ready();
        }
        // Presses made while loading are not further switches.
        route.keys()?;
        if let Some(rx) = control {
            let (start, cfg) = drain_startup_controls(pending_start, rx.try_iter());
            pending_start = start;
            initial_configure = cfg;
        }
    }
}

enum Next {
    Quit,
    Language,
    Configure(Options),
}

struct Edge {
    first: u64,
    last: u64,
    mark: Mark,
}

trait BoundarySink {
    fn audio(&mut self, samples: Vec<f32>);
    fn edge(&mut self, mark: Mark);
    fn discard(&mut self, reason: &str);
    fn resume(&mut self);
    fn stopped(&self) -> bool;
}

struct SessionInput<'a, 'm, R> {
    session: &'a mut Session<'m>,
    route: &'a mut R,
}

impl<R: Route> BoundarySink for SessionInput<'_, '_, R> {
    fn audio(&mut self, samples: Vec<f32>) {
        self.session.push(self.route, samples);
    }

    fn edge(&mut self, mark: Mark) {
        self.session.placed_edge(self.route, mark);
    }

    fn discard(&mut self, reason: &str) {
        self.session.discard_input(self.route, reason);
    }

    fn resume(&mut self) {
        self.session.resume_input(self.route);
    }

    fn stopped(&self) -> bool {
        self.session.stopping() || self.session.failed()
    }
}

struct InputProgress {
    /// Every source has delivered its events through this sample cut.
    through: u64,
    /// A cut at which both controls are known to be up.
    keys_up: Option<u64>,
    /// Dictation was stopped at this sample: nothing after it is wanted, and
    /// a hold still open there is cancelled.
    cut: Option<u64>,
}

struct CaptureBuffer {
    samples: VecDeque<f32>,
    edges: VecDeque<Edge>,
    released: u64,
    captured: u64,
    held: bool,
    recovering: bool,
    lookback: usize,
    cap: usize,
}

impl Default for CaptureBuffer {
    fn default() -> Self {
        Self::new(SAMPLE_RATE as usize / 10, SAMPLE_RATE as usize / 4)
    }
}

impl CaptureBuffer {
    fn new(lookback: usize, cap: usize) -> Self {
        Self {
            samples: VecDeque::new(),
            edges: VecDeque::new(),
            released: 0,
            captured: 0,
            held: false,
            recovering: false,
            lookback,
            cap,
        }
    }

    fn discard(&mut self, sink: &mut impl BoundarySink, reason: &str) {
        if !self.recovering {
            sink.discard(reason);
        }
        self.held = false;
        self.recovering = true;
        self.samples.clear();
        self.released = self.captured;
        self.edges.clear();
    }

    fn release(&mut self, sink: &mut impl BoundarySink, limit: u64, resync: Option<u64>) {
        let limit = limit.min(self.captured);
        if limit < self.released {
            return;
        }
        while !sink.stopped() {
            if self.recovering {
                let at = resync.unwrap_or(self.captured).max(self.released);
                drop(self.samples_through(at.min(self.captured)));
                if resync.is_none() || at > limit {
                    return;
                }
                self.edges.retain(|edge| edge.first > at);
                self.recovering = false;
                sink.resume();
            }
            if sink.stopped() {
                return;
            }
            let next = self
                .edges
                .front()
                .map_or(limit, |edge| edge.first.min(limit));
            let samples: Vec<_> = self.samples_through(next).collect();
            if !samples.is_empty() {
                sink.audio(samples);
            }
            let Some(edge) = self.edges.front().filter(|edge| edge.last <= limit) else {
                return;
            };
            if sink.stopped() {
                return;
            }
            let down = matches!(edge.mark, Mark::Down { .. });
            if edge.first < self.released
                || down == self.held
                || matches!(edge.mark, Mark::Cancel)
                || self.edges.get(1).is_some_and(|next| next.first < edge.last)
            {
                self.discard(sink, "command edges could not be placed in order");
                continue;
            }
            let edge = self.edges.pop_front().unwrap();
            drop(self.samples_through(edge.last));
            self.held = down;
            sink.edge(edge.mark);
        }
    }

    fn samples_through(&mut self, until: u64) -> std::collections::vec_deque::Drain<'_, f32> {
        let n = (until - self.released) as usize;
        self.released = until;
        self.samples.drain(..n)
    }

    /// Reconcile input before routing either decoder, including the final read.
    /// An edge behind the released cursor breaks the source's ordering promise.
    fn update(
        &mut self,
        sink: &mut impl BoundarySink,
        chunks: Vec<AudioChunk>,
        edges: Vec<Edge>,
        progress: InputProgress,
        finish: bool,
    ) -> bool {
        if !self.recovering && edges.iter().any(|edge| edge.first < self.released) {
            self.discard(sink, "command input arrived after its audio was released");
            return false;
        }
        self.edges.extend(edges);
        self.edges.make_contiguous().sort_by_key(|edge| edge.first);
        let end = chunks.last().map_or(self.captured, |chunk| {
            chunk.start + chunk.samples.len() as u64
        });
        let ready = progress.through.min(if finish {
            end
        } else {
            end.saturating_sub(self.lookback as u64)
        });
        let resync = progress.keys_up;
        for chunk in chunks {
            if sink.stopped() {
                return true;
            }
            if chunk.start < self.captured {
                self.discard(sink, "microphone sample indices moved backwards");
                return false;
            }
            if chunk.after_loss || chunk.start > self.captured {
                let before_gap = self.captured.saturating_sub(1);
                if self.released <= before_gap {
                    self.release(sink, ready.min(before_gap), resync);
                    if sink.stopped() {
                        return true;
                    }
                }
                self.discard(sink, "microphone samples were lost");
                self.released = chunk.start;
                self.captured = chunk.start;
            }
            let mut rest = chunk.samples.as_slice();
            while !rest.is_empty() && !sink.stopped() {
                self.release(sink, ready, resync);
                if self.samples.len() == self.cap {
                    self.discard(sink, "command input did not catch up to the microphone");
                }
                let n = rest.len().min(self.cap - self.samples.len());
                self.samples.extend(&rest[..n]);
                self.captured += n as u64;
                rest = &rest[n..];
            }
        }
        self.release(sink, ready, resync);
        let end = progress
            .cut
            .map_or(self.captured, |cut| cut.min(self.captured));
        if finish && !sink.stopped() && (self.held || self.released < end || !self.edges.is_empty())
        {
            self.discard(
                sink,
                "capture ended before the command boundary was resolved",
            );
        }
        true
    }
}

struct Active<'m> {
    session: Session<'m>,
    mic: Option<Mic>,
    buffer: CaptureBuffer,
    keyboard_down: bool,
    resync: Option<u64>,
}

struct InputBatch {
    keyboard: KeyBatch,
    button: Option<ButtonBatch>,
}

impl InputBatch {
    fn read(route: &mut impl Route, button: Option<&CommandButton>) -> Result<Self> {
        let keyboard = route.key_batch()?;
        Ok(Self {
            keyboard,
            button: button.map(CommandButton::drain),
        })
    }

    fn keys_up(&self) -> bool {
        self.keyboard.keys_up.unwrap_or(true)
            && self.button.as_ref().is_none_or(|button| !button.down)
    }

    /// Whether either control changed in this batch. Dictation started in it
    /// cannot tell which side of an edge the start fell on.
    fn command_activity(&self) -> bool {
        self.keyboard.events.iter().any(|event| {
            matches!(
                event,
                KeyEvent::CmdDown(..) | KeyEvent::CmdUp { .. } | KeyEvent::CmdCancel
            )
        }) || self
            .button
            .as_ref()
            .is_some_and(|button| !button.edges.is_empty())
    }

    /// The command edges at or before `cut` (all, without one), by time, as
    /// (when, uncertainty, down, used, editor). Then whether the keyboard ends
    /// up held (None: no keyboard edge), and whether a cancel was seen: the
    /// keyboard's state is unknown whenever it came. The button's edges are
    /// for `editor`.
    #[allow(clippy::type_complexity)]
    fn edges_until(
        &self,
        cut: Option<Instant>,
        editor: u64,
    ) -> (
        Vec<(Instant, Duration, bool, bool, u64)>,
        Option<bool>,
        bool,
    ) {
        // An edge is placed within its uncertainty. A press that may have come
        // before the cut is kept, so audio around it is not dictated; one that
        // certainly came after is not obeyed. A release counts only once its
        // whole interval is before the cut, otherwise the hold is open at the
        // cut and cancelled.
        let error = self.keyboard.uncertainty;
        let press_before = |at: Instant| {
            cut.is_none_or(|cut| at.checked_sub(error).is_none_or(|first| first <= cut))
        };
        let release_before = |at: Instant| cut.is_none_or(|cut| at + error <= cut);
        let before_cut = |at: Instant| cut.is_none_or(|cut| at <= cut);
        let (mut times, mut held, mut cancelled) = (Vec::new(), None, false);
        for key in &self.keyboard.events {
            match *key {
                KeyEvent::CmdDown(at, editor) if press_before(at) => {
                    held = Some(true);
                    times.push((at, self.keyboard.uncertainty, true, false, editor));
                }
                KeyEvent::CmdUp { at, used, editor } if release_before(at) => {
                    held = Some(false);
                    times.push((at, self.keyboard.uncertainty, false, used, editor));
                }
                KeyEvent::CmdCancel => {
                    held = Some(false);
                    cancelled = true;
                }
                _ => {}
            }
        }
        if let Some(button) = &self.button {
            for &(at, down) in button.edges.iter().filter(|&&(at, _)| before_cut(at)) {
                times.push((at, Duration::ZERO, down, false, editor));
            }
        }
        times.sort_by_key(|&(at, ..)| at);
        (times, held, cancelled)
    }

    /// The boundary state for dictation that starts with this batch. During a
    /// hold, or after a change in this batch, audio goes nowhere until a later
    /// batch certifies both controls up.
    fn start_state(&self) -> (CaptureBuffer, bool, Option<u64>) {
        let clean = self.keys_up() && !self.command_activity();
        (
            CaptureBuffer {
                recovering: !clean,
                ..CaptureBuffer::default()
            },
            self.keyboard.down,
            clean.then_some(0),
        )
    }

    fn through(&self) -> Instant {
        self.button
            .as_ref()
            .map_or(self.keyboard.through, |button| {
                button.through.min(self.keyboard.through)
            })
    }
}

impl Active<'_> {
    /// Place the batch's edges among the audio and release what is settled.
    /// With `cut`, dictation was stopped at that instant: later edges are not
    /// obeyed, and a hold still open at the cut is cancelled.
    fn reconcile(
        &mut self,
        route: &mut impl Route,
        chunks: Vec<AudioChunk>,
        batch: &InputBatch,
        mut feed: Option<&mut Feed>,
        finish: bool,
        cut: Option<Instant>,
    ) -> bool {
        if batch.keyboard.fault {
            // Late or lost input that may reach audio already released.
            let mut sink = SessionInput {
                session: &mut self.session,
                route,
            };
            self.buffer.discard(
                &mut sink,
                "command input arrived after its audio was released",
            );
            self.resync = None;
            return false;
        }
        let mic = self.mic.is_some();
        let clock = self.mic.as_ref().and_then(Mic::sample_clock);
        let index = |time| {
            if mic {
                clock.and_then(|clock| clock.index_at(time))
            } else {
                Some(0)
            }
        };
        let audio_error = clock.map_or(Duration::ZERO, |clock| clock.uncertainty());
        let (times, keyboard_down, mut missing) = batch.edges_until(cut, route.focused());
        self.keyboard_down = keyboard_down.unwrap_or(self.keyboard_down);
        let mut edges = Vec::new();
        let had_edges = !times.is_empty();
        let trace = feed.is_some();
        for (at, error, down, used, editor) in times {
            let placed = if mic {
                clock.and_then(|clock| clock.place(at, error))
            } else {
                Some((0, 0))
            };
            let Some((first, last)) = placed else {
                missing = true;
                continue;
            };
            let mark = if down {
                Mark::Down {
                    cancel: None,
                    editor,
                }
            } else {
                let (said, slow) = feed
                    .as_mut()
                    .map_or((None, Duration::ZERO), |feed| (feed.said.take(), feed.slow));
                Mark::Up {
                    used,
                    said,
                    slow,
                    editor,
                }
            };
            if trace {
                eprintln!("test input: {mark:?} at samples {first}..{last}");
            }
            edges.push(Edge { first, last, mark });
        }
        let cut_index = cut.and_then(|cut| {
            let placed = index(cut);
            missing |= placed.is_none();
            placed
        });

        let mut sink = SessionInput {
            session: &mut self.session,
            route,
        };
        let keys_up = batch.keys_up() && !self.keyboard_down;
        if missing {
            self.buffer
                .discard(&mut sink, "command input lost its timestamp or key state");
            self.resync = None;
        } else if !keys_up {
            self.resync = None;
        } else if had_edges {
            self.resync = edges.iter().map(|edge| edge.last).max();
        }
        if keys_up && self.resync.is_none() {
            self.resync = index(Instant::now() + audio_error);
        }
        // Edges after the cut were dropped, so a source that has delivered
        // through the cut has delivered everything wanted.
        let through = match cut_index {
            Some(at) if batch.through() >= cut.unwrap() => at,
            _ => batch
                .through()
                .checked_sub(audio_error)
                .and_then(index)
                .unwrap_or(0),
        };
        let progress = InputProgress {
            through,
            keys_up: self.resync.filter(|_| keys_up),
            cut: cut_index,
        };
        self.buffer
            .update(&mut sink, chunks, edges, progress, finish)
    }

    fn stop(
        mut self,
        route: &mut impl Route,
        button: Option<&CommandButton>,
        feed: Option<&mut Feed>,
        listener: &Listener,
        cut: Option<Instant>,
    ) -> Result<()> {
        let mut safe_to_type = true;
        if !self.session.stopping() && !self.session.failed() {
            let cut = route.settle(cut);
            match self
                .read(true)
                .and_then(|chunks| InputBatch::read(route, button).map(|batch| (chunks, batch)))
            {
                Ok((chunks, batch)) => {
                    if !self.reconcile(route, chunks, &batch, feed, true, cut) {
                        error(
                            listener,
                            Fault::Other,
                            "Command input arrived behind released audio",
                        );
                    }
                }
                Err(e) => {
                    safe_to_type = false;
                    self.session
                        .discard_input(route, "command input could not be reconciled at stop");
                    error(listener, Fault::Other, e.to_string());
                }
            }
        }
        drop(self.mic);
        if !safe_to_type || self.buffer.recovering || self.session.command_held() {
            self.session.stop_without_typing(route);
        } else {
            self.session.stop(route, Vec::new(), 0);
        }
        route.finish()?;
        note(listener, "dictation off");
        Ok(())
    }

    fn read(&mut self, flush: bool) -> Result<Vec<AudioChunk>> {
        self.mic
            .as_mut()
            .map_or_else(|| Ok(Vec::new()), |mic| mic.read(flush))
    }
}

/// Dictate with one set of models until the user quits, asks for the next
/// language, or requests other options.
#[allow(clippy::too_many_arguments)]
fn run(
    models: &Models,
    route: &mut impl Route,
    quit: &AtomicBool,
    options: Options,
    setup: &mut Setup,
    control: Option<&Receiver<Control>>,
    mut pending_start: Option<Instant>,
    listener: &Listener,
) -> Result<Next> {
    let mut feed = setup.feed.as_mut();
    let button = setup.command_button.as_ref();
    let mut session: Option<Active> = None;
    let mut next = None;
    while next.is_none() && !quit.load(Ordering::Relaxed) {
        let chunks = match session
            .as_mut()
            .map(|active| active.read(false))
            .transpose()
        {
            Ok(chunks) => chunks,
            Err(e) => {
                let mut active = session.take().unwrap();
                active
                    .session
                    .discard_input(route, "microphone capture could not be placed");
                drop(active.mic);
                active.session.stop_without_typing(route);
                route.finish()?;
                error(listener, Fault::Mic, e.to_string());
                continue;
            }
        };
        let batch = match InputBatch::read(route, button) {
            Ok(batch) => batch,
            Err(e) => {
                if let Some(mut active) = session.take() {
                    active
                        .session
                        .discard_input(route, "command input ordering could not be verified");
                    drop(active.mic);
                    active.session.stop_without_typing(route);
                    route.finish()?;
                }
                return Err(e);
            }
        };
        if route.lost_editor()
            && let Some(active) = session.take()
        {
            drop(active.mic);
            active.session.editor_lost(route);
            route.finish()?;
            note(listener, "dictation off: IBus input context changed");
        }

        let mut hotkeys: Vec<_> = batch
            .keyboard
            .events
            .iter()
            .filter_map(|key| match *key {
                KeyEvent::Hotkey(hotkey, at) => Some((hotkey, at)),
                _ => None,
            })
            .collect();
        let mut undo = false;
        if let Some(at) = pending_start.take()
            && session.is_none()
        {
            hotkeys.push((Hotkey::Toggle, at));
        }
        for asked in control.into_iter().flat_map(|c| c.try_iter()) {
            match asked {
                Control::Toggle(at) => hotkeys.push((Hotkey::Toggle, at)),
                Control::Start(at) if session.is_none() => hotkeys.push((Hotkey::Toggle, at)),
                Control::Stop(at) if session.is_some() => hotkeys.push((Hotkey::Toggle, at)),
                Control::Start(_) | Control::Stop(_) => {}
                Control::Undo => undo = true,
                Control::Configure(wanted) => next = Some(Next::Configure(wanted)),
            }
        }
        hotkeys.sort_by_key(|&(_, at)| at);
        // Where a stop was asked for. Commands released after it are not obeyed.
        let stop_at = session
            .is_some()
            .then(|| {
                hotkeys
                    .iter()
                    .find(|(hotkey, _)| matches!(hotkey, Hotkey::Toggle | Hotkey::ToggleIn(_)))
                    .map(|&(_, at)| at)
            })
            .flatten();

        if let (Some(active), Some(chunks)) = (&mut session, chunks) {
            if let Some(feed) = feed.as_mut() {
                for fed in feed.read() {
                    match fed {
                        Fed::Say(text) => active.session.say(route, &text),
                        Fed::Draft(text) => active.session.draft(route, &text),
                    }
                }
            }
            if !active.reconcile(route, chunks, &batch, feed.as_deref_mut(), false, stop_at) {
                error(
                    listener,
                    Fault::Other,
                    "Command input arrived behind released audio",
                );
                let active = session.take().unwrap();
                drop(active.mic);
                active.session.stop_without_typing(route);
                route.finish()?;
                continue;
            }
            if active.session.stopping() || active.session.failed() {
                session
                    .take()
                    .unwrap()
                    .stop(route, button, feed.as_deref_mut(), listener, None)?;
                continue;
            }
            if undo {
                active.session.undo(route);
            }
        }

        for (hotkey, at) in hotkeys {
            match hotkey {
                Hotkey::Toggle | Hotkey::ToggleIn(_) => {
                    if let Some(active) = session.take() {
                        active.stop(route, button, feed.as_deref_mut(), listener, Some(at))?;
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
                            let (buffer, keyboard_down, resync) = batch.start_state();
                            session = Some(Active {
                                session: Session::new(models, focused, route),
                                mic,
                                buffer,
                                keyboard_down,
                                resync,
                            });
                            note(listener, route.start_message(editor));
                        }
                        Err(e) => error(
                            listener,
                            Fault::Mic,
                            format!("cannot open the microphone: {e}"),
                        ),
                    }
                }
                Hotkey::NextLanguage => {
                    if matches!(options.punct, engine::punct::Backend::English) {
                        note(
                            listener,
                            "can't switch language: --punct en is English only",
                        );
                    } else {
                        next = Some(Next::Language);
                    }
                }
            }
        }
        sleep(Duration::from_millis(10));
    }
    if let Some(active) = session {
        active.stop(route, button, feed, listener, None)?;
    }
    Ok(next.unwrap_or(Next::Quit))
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

#[cfg(test)]
mod boundary_tests {
    use super::*;

    #[derive(Default)]
    struct Routed {
        held: Option<Vec<f32>>,
        dictation: Vec<f32>,
        commands: Vec<Vec<f32>>,
        decisions: Vec<&'static str>,
    }

    impl BoundarySink for Routed {
        fn audio(&mut self, samples: Vec<f32>) {
            self.held
                .as_mut()
                .unwrap_or(&mut self.dictation)
                .extend(samples);
        }

        fn edge(&mut self, mark: Mark) {
            match mark {
                Mark::Down { .. } => {
                    assert!(self.held.replace(Vec::new()).is_none());
                    self.decisions.push("down");
                }
                Mark::Up { .. } => {
                    self.commands.push(self.held.take().unwrap());
                    self.decisions.push("decode");
                }
                Mark::Cancel => panic!("unplaced edge reached a decoder"),
            }
        }

        fn discard(&mut self, _: &str) {
            self.held = None;
            self.decisions.push("discard");
        }

        fn resume(&mut self) {}

        fn stopped(&self) -> bool {
            false
        }
    }

    fn samples(range: std::ops::Range<u64>) -> Vec<f32> {
        range.map(|i| i as f32).collect()
    }

    fn chunk(start: u64, end: u64) -> AudioChunk {
        AudioChunk {
            start,
            samples: samples(start..end),
            after_loss: false,
        }
    }

    fn edge(at: u64, down: bool) -> Edge {
        let mark = if down {
            Mark::Down {
                cancel: None,
                editor: 0,
            }
        } else {
            Mark::Up {
                used: false,
                said: None,
                slow: Duration::ZERO,
                editor: 0,
            }
        };
        Edge {
            first: at,
            last: at,
            mark,
        }
    }

    fn timeline(
        buffer: &mut CaptureBuffer,
        routed: &mut Routed,
        audio: AudioChunk,
        edges: Vec<Edge>,
        through: u64,
        up: Option<u64>,
        finish: bool,
    ) -> bool {
        buffer.update(
            routed,
            vec![audio],
            edges,
            InputProgress {
                through,
                keys_up: up,
                cut: None,
            },
            finish,
        )
    }

    #[test]
    fn button_drain_certifies_only_edges_already_in_the_queue() {
        let button = CommandButton::default();
        button.set(true);
        button.set(true);
        let down = button.drain();
        assert!(down.down);
        assert_eq!(down.edges.len(), 1);
        assert!(down.edges[0].1);
        assert!(down.edges[0].0 <= down.through);

        button.set(false);
        let up = button.drain();
        assert!(!up.down);
        assert_eq!(up.edges.len(), 1);
        assert!(!up.edges[0].1);
        assert!(down.through <= up.edges[0].0 && up.edges[0].0 <= up.through);
        assert!(button.drain().edges.is_empty());
    }

    #[test]
    fn edges_split_the_timeline_even_when_either_arrives_late() {
        for (down_at, up_at) in [(300, 700), (470, 700), (300, 870), (470, 870)] {
            let mut fifo = CaptureBuffer::new(100, 250);
            let mut routed = Routed::default();
            timeline(
                &mut fifo,
                &mut routed,
                chunk(0, down_at),
                vec![],
                300,
                None,
                false,
            );
            timeline(
                &mut fifo,
                &mut routed,
                chunk(down_at, up_at),
                vec![edge(300, true)],
                700,
                None,
                false,
            );
            timeline(
                &mut fifo,
                &mut routed,
                chunk(up_at, 1000),
                vec![edge(700, false)],
                1000,
                Some(700),
                true,
            );
            assert_eq!(
                routed.dictation,
                [samples(0..300), samples(700..1000)].concat()
            );
            assert_eq!(routed.commands, [samples(300..700)]);
            assert_eq!(routed.decisions, ["down", "decode"]);
        }
    }

    #[test]
    fn late_edges_without_progress_overflow_and_resume_only_after_keys_up() {
        for down in [false, true] {
            let mut fifo = CaptureBuffer::new(100, 250);
            let mut routed = Routed::default();
            let marks = if down { vec![] } else { vec![edge(300, true)] };
            let through = if down { 300 } else { 450 };
            timeline(
                &mut fifo,
                &mut routed,
                chunk(0, 750),
                marks,
                through,
                None,
                false,
            );
            assert!(fifo.recovering);
            let mut late = Vec::new();
            if down {
                late.push(edge(300, true));
            }
            late.push(edge(700, false));
            timeline(
                &mut fifo,
                &mut routed,
                chunk(750, 1000),
                late,
                1000,
                Some(750),
                true,
            );
            assert_eq!(
                routed.dictation,
                [samples(0..300), samples(750..1000)].concat()
            );
            assert!(routed.commands.is_empty());
        }
    }

    #[test]
    fn loss_across_release_discards_the_hold_and_resumes_at_the_gap_end() {
        let mut fifo = CaptureBuffer::new(100, 250);
        let mut routed = Routed::default();
        timeline(
            &mut fifo,
            &mut routed,
            chunk(0, 650),
            vec![edge(300, true)],
            650,
            None,
            false,
        );
        timeline(
            &mut fifo,
            &mut routed,
            chunk(750, 1000),
            vec![edge(700, false)],
            1000,
            Some(750),
            true,
        );
        assert_eq!(
            routed.dictation,
            [samples(0..300), samples(750..1000)].concat()
        );
        assert!(routed.commands.is_empty());
        assert_eq!(routed.decisions, ["down", "discard"]);
    }

    #[test]
    fn stop_while_held_never_decodes_or_dictates_the_hold() {
        let mut fifo = CaptureBuffer::new(100, 250);
        let mut routed = Routed::default();
        timeline(
            &mut fifo,
            &mut routed,
            chunk(0, 1000),
            vec![edge(300, true)],
            1000,
            None,
            true,
        );
        assert_eq!(routed.dictation, samples(0..300));
        assert!(routed.commands.is_empty());
        assert_eq!(routed.decisions, ["down", "discard"]);
    }

    #[test]
    fn timing_uncertainty_is_sent_to_neither_decoder() {
        let mut fifo = CaptureBuffer::new(100, 250);
        let mut routed = Routed::default();
        let mut down = edge(295, true);
        down.last = 305;
        let mut up = edge(695, false);
        up.last = 705;
        timeline(
            &mut fifo,
            &mut routed,
            chunk(0, 1000),
            vec![down, up],
            1000,
            Some(705),
            true,
        );
        assert_eq!(
            routed.dictation,
            [samples(0..295), samples(705..1000)].concat()
        );
        assert_eq!(routed.commands, [samples(305..695)]);
    }

    #[test]
    fn a_loss_shorter_than_one_output_sample_still_cancels_a_hold() {
        let mut fifo = CaptureBuffer::new(100, 250);
        let mut routed = Routed::default();
        timeline(
            &mut fifo,
            &mut routed,
            chunk(0, 650),
            vec![edge(300, true)],
            650,
            None,
            false,
        );
        assert!(fifo.update(
            &mut routed,
            vec![
                AudioChunk {
                    start: 650,
                    samples: Vec::new(),
                    after_loss: true
                },
                chunk(650, 1000),
            ],
            vec![edge(700, false)],
            InputProgress {
                through: 1000,
                keys_up: Some(700),
                cut: None,
            },
            true,
        ));
        assert_eq!(
            routed.dictation,
            [samples(0..300), samples(700..1000)].concat()
        );
        assert_eq!(routed.decisions, ["down", "discard"]);
        assert!(routed.commands.is_empty());
    }

    #[test]
    fn a_retreating_clock_estimate_does_not_rewind_the_release_cursor() {
        let mut fifo = CaptureBuffer::new(100, 250);
        let mut routed = Routed::default();
        timeline(
            &mut fifo,
            &mut routed,
            chunk(0, 200),
            vec![],
            170,
            Some(0),
            false,
        );
        timeline(
            &mut fifo,
            &mut routed,
            chunk(200, 210),
            vec![],
            90,
            Some(0),
            false,
        );
        assert_eq!(routed.dictation, samples(0..100));
        timeline(
            &mut fifo,
            &mut routed,
            chunk(210, 300),
            vec![],
            300,
            Some(0),
            true,
        );
        assert_eq!(routed.dictation, samples(0..300));
    }

    #[test]
    fn a_source_that_delivers_behind_released_audio_stops_capture() {
        let mut fifo = CaptureBuffer::new(100, 250);
        let mut routed = Routed::default();
        timeline(
            &mut fifo,
            &mut routed,
            chunk(0, 550),
            vec![],
            550,
            None,
            false,
        );
        assert!(!timeline(
            &mut fifo,
            &mut routed,
            chunk(550, 1000),
            vec![edge(300, true)],
            1000,
            None,
            false
        ));
        assert_eq!(routed.dictation, samples(0..450));
        assert_eq!(routed.decisions, ["discard"]);
    }

    fn input(events: Vec<KeyEvent>, keys_up: bool) -> InputBatch {
        input_with(events, keys_up, !keys_up, Duration::ZERO)
    }

    fn input_with(
        events: Vec<KeyEvent>,
        keys_up: bool,
        down: bool,
        uncertainty: Duration,
    ) -> InputBatch {
        InputBatch {
            keyboard: KeyBatch {
                events,
                through: Instant::now(),
                uncertainty,
                keys_up: Some(keys_up),
                down,
                fault: false,
            },
            button: None,
        }
    }

    fn up_at(at: Instant) -> KeyEvent {
        KeyEvent::CmdUp {
            used: false,
            at,
            editor: 0,
        }
    }

    /// Stop was asked for at sample 650 while the command key went down at
    /// 300. The two events of one batch, in the order they happened.
    fn stopped_with_release(release_first: bool) -> Routed {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let events = if release_first {
            vec![
                KeyEvent::CmdDown(at(0), 0),
                up_at(at(1)),
                KeyEvent::Hotkey(Hotkey::Toggle, at(5)),
            ]
        } else {
            vec![
                KeyEvent::CmdDown(at(0), 0),
                KeyEvent::Hotkey(Hotkey::Toggle, at(5)),
                up_at(at(6)),
            ]
        };
        let batch = input(events, true);
        let (times, held, _) = batch.edges_until(Some(at(5)), 0);
        assert_eq!(held, Some(release_first.then_some(false).unwrap_or(true)));
        let mut fifo = CaptureBuffer::new(100, 250);
        let mut routed = Routed::default();
        // One millisecond is 16 samples here: down at 300, up at 400 or 700.
        let marks = times
            .iter()
            .map(|&(when, _, down, ..)| {
                let sample = if down { 300 } else { 400 };
                let _ = when;
                edge(sample, down)
            })
            .collect();
        // The stop's cut is sample 650. Audio keeps arriving a little past it.
        let progress = |cut| InputProgress {
            through: 650,
            keys_up: None,
            cut,
        };
        assert!(fifo.update(
            &mut routed,
            vec![chunk(0, 650)],
            marks,
            progress(None),
            false
        ));
        assert!(fifo.update(
            &mut routed,
            vec![chunk(650, 800)],
            vec![],
            progress(Some(650)),
            true
        ));
        routed
    }

    #[test]
    fn a_release_before_the_stop_is_obeyed_and_one_after_it_is_not() {
        let released = stopped_with_release(true);
        assert_eq!(released.commands, [samples(300..400)]);
        assert_eq!(
            released.dictation,
            [samples(0..300), samples(400..650)].concat()
        );
        assert_eq!(released.decisions, ["down", "decode"]);

        // Still held at the stop: cancelled, never decoded, never dictated.
        let held = stopped_with_release(false);
        assert!(held.commands.is_empty());
        assert_eq!(held.dictation, samples(0..300));
        assert_eq!(held.decisions, ["down", "discard"]);
    }

    #[test]
    fn a_release_inside_the_stops_uncertainty_is_cancelled() {
        let mut fifo = CaptureBuffer::new(100, 250);
        let mut routed = Routed::default();
        let mut up = edge(640, false);
        up.last = 660;
        let progress = |cut| InputProgress {
            through: 650,
            keys_up: None,
            cut,
        };
        fifo.update(
            &mut routed,
            vec![chunk(0, 650)],
            vec![edge(300, true), up],
            progress(None),
            false,
        );
        fifo.update(
            &mut routed,
            vec![chunk(650, 800)],
            vec![],
            progress(Some(650)),
            true,
        );
        assert!(routed.commands.is_empty());
        assert_eq!(routed.decisions, ["down", "discard"]);
    }

    #[test]
    fn a_hold_begun_while_idle_is_still_held_when_dictation_starts() {
        let mut hold = CommandHold::default();
        let now = Instant::now();
        hold.observe(&[KeyEvent::CmdDown(now, 0)]);
        // Idle batches, with nothing in them.
        hold.observe(&[]);
        hold.observe(&[KeyEvent::Hotkey(Hotkey::NextLanguage, now)]);
        assert!(hold.held());
        let (mut fifo, keyboard_down, resync) = input(Vec::new(), !hold.held()).start_state();
        assert!(fifo.recovering && keyboard_down && resync.is_none());

        // The held speech never reaches dictation. The release is the first
        // verified cut, and dictation resumes after it.
        let mut routed = Routed::default();
        timeline(
            &mut fifo,
            &mut routed,
            chunk(0, 500),
            vec![],
            500,
            None,
            false,
        );
        timeline(
            &mut fifo,
            &mut routed,
            chunk(500, 1000),
            vec![edge(600, false)],
            1000,
            Some(600),
            true,
        );
        assert_eq!(routed.dictation, samples(600..1000));
        assert!(routed.commands.is_empty());
        hold.observe(&[up_at(now)]);
        assert!(!hold.held());
    }

    #[test]
    fn a_hold_that_started_and_ended_in_the_batch_that_starts_dictation_is_not_trusted() {
        let now = Instant::now();
        let batch = input(
            vec![
                KeyEvent::CmdDown(now, 0),
                KeyEvent::Hotkey(Hotkey::ToggleIn(1), now),
                up_at(now),
            ],
            true,
        );
        let (fifo, keyboard_down, resync) = batch.start_state();
        assert!(fifo.recovering && !keyboard_down && resync.is_none());
        let (fifo, _, resync) = input(Vec::new(), true).start_state();
        assert!(!fifo.recovering && resync == Some(0));
    }

    /// A press stamped just after the stop's cut may have happened before it,
    /// within the keyboard's uncertainty. The audio around it is neither
    /// dictated nor obeyed.
    #[test]
    fn a_press_whose_interval_straddles_the_stop_is_not_dictated_or_obeyed() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let error = ms(20);
        let batch = input_with(
            vec![
                KeyEvent::CmdDown(t + ms(5), 0),  // 15 ms..25 ms: straddles
                KeyEvent::CmdDown(t + ms(30), 0), // 10 ms..: certainly after
            ],
            false,
            true,
            error,
        );
        let (times, held, _) = batch.edges_until(Some(t), 0);
        assert_eq!(times.len(), 1);
        assert_eq!(times[0].0, t + ms(5));
        assert_eq!(held, Some(true));

        // A release only counts if its whole interval is before the cut.
        let batch = input_with(
            vec![KeyEvent::CmdDown(t - ms(200), 0), up_at(t - ms(5))],
            true,
            false,
            error,
        );
        let (times, held, _) = batch.edges_until(Some(t), 0);
        assert_eq!(times.len(), 1);
        assert_eq!(held, Some(true));
        let (times, held, _) = batch.edges_until(None, 0);
        assert_eq!((times.len(), held), (2, Some(false)));

        // Placed in samples: the cut is 650 and the press is 600..700.
        let mut fifo = CaptureBuffer::new(100, 250);
        let mut routed = Routed::default();
        let mut down = edge(600, true);
        down.last = 700;
        let progress = |cut| InputProgress {
            through: 650,
            keys_up: None,
            cut,
        };
        assert!(fifo.update(
            &mut routed,
            vec![chunk(0, 650)],
            vec![down],
            progress(None),
            false
        ));
        assert!(fifo.update(
            &mut routed,
            vec![chunk(650, 800)],
            vec![],
            progress(Some(650)),
            true
        ));
        assert_eq!(routed.dictation, samples(0..600));
        assert!(routed.commands.is_empty());
        assert_eq!(routed.decisions, ["discard"]);
    }

    /// A hold the hook never reported is doubt, not an observed press: when it
    /// is over, capture resumes without waiting for another recognized hold.
    #[test]
    fn starting_on_an_unknown_hold_resumes_after_its_release_alone() {
        let (fifo, keyboard_down, resync) =
            input_with(Vec::new(), false, false, Duration::ZERO).start_state();
        assert!(fifo.recovering && !keyboard_down && resync.is_none());
        // The next batch has no events; only keys-up changed.
        let after = input_with(Vec::new(), true, false, Duration::ZERO);
        assert!(after.keys_up() && !keyboard_down);
    }

    #[test]
    fn startup_controls_carry_one_start_without_extra_toggles_flipping_it_off() {
        let t1 = Instant::now();
        let t2 = t1 + Duration::from_millis(50);
        let t3 = t1 + Duration::from_millis(100);
        let (start, cfg) = drain_startup_controls(
            Some(t1),
            [Control::Toggle(t2), Control::Toggle(t3), Control::Undo],
        );
        assert_eq!(start, Some(t1));
        assert!(cfg.is_none());

        let (start, _) = drain_startup_controls(None, [Control::Toggle(t1), Control::Toggle(t2)]);
        assert_eq!(start, Some(t1));

        let opts = Options::new(engine::Lang::Es, engine::Script::Hans);
        let (start, cfg) = drain_startup_controls(
            Some(t1),
            [Control::Configure(opts), Control::Stop(t2)],
        );
        assert_eq!(start, None);
        assert_eq!(cfg.map(|o| o.lang), Some(engine::Lang::Es));
    }

    #[test]
    fn windows_hotkey_error_preserves_win32_error_code() {
        let already = classify_windows_hotkey_error(
            "cannot register Ctrl+Shift+Space (already taken?): Hot key is already registered. (0x80070581)".into(),
        );
        let hk = already.downcast_ref::<HotkeyError>().unwrap();
        assert_eq!(hk.hotkey, "Ctrl+Shift+Space");
        assert_eq!(hk.win32_code, Some(ERROR_HOTKEY_ALREADY_REGISTERED));

        let denied = classify_windows_hotkey_error(
            "cannot register Ctrl+Shift+Space (already taken?): Access is denied. (0x80070005)".into(),
        );
        let hk = denied.downcast_ref::<HotkeyError>().unwrap();
        assert_eq!(hk.hotkey, "Ctrl+Shift+Space");
        assert_eq!(hk.win32_code, Some(5));

        let other = classify_windows_hotkey_error("cannot install Windows input hooks: boom".into());
        assert!(other.downcast_ref::<HotkeyError>().is_none());
    }
}
