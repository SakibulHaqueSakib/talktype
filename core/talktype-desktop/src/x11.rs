//! X11: the focused window, the toggle hotkey, the command key, and typing
//! with XTest.

use std::collections::HashMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection as _};
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, GrabMode, KEY_PRESS_EVENT,
    KEY_RELEASE_EVENT, ModMask, PropMode, Window, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::x11_utils::TryParse as _;

use crate::a11y::{self, A11y};
use crate::{KeyBatch, Result};
use talktype_core::{Key, TextOpKind};

const SPACE: u32 = 0x20;
const L: u32 = 0x6c;
const SHIFT_L: u32 = 0xffe1;
const CONTROL_R: u32 = 0xffe4;
const RETURN: u32 = 0xff0d;
/// XInput2's "all master devices".
const ALL_MASTER: xinput::DeviceId = 1;
const CORE_KEYBOARD: u16 = 0x100;
/// Time for clients to reload the keymap before the remapped key arrives.
const REMAP_SETTLE: Duration = Duration::from_millis(30);
/// Time for clients to handle a key before its keycode changes meaning.
const REUSE_SETTLE: Duration = Duration::from_millis(300);
/// How long typing waits for the user to let go of Ctrl, Shift, Alt or Super.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long one look at the keyboard waits for the server's round trip. The
/// thread also drains the microphone, whose FIFO cap is much longer.
const BARRIER_WAIT: Duration = Duration::from_millis(20);
/// A round trip pending this long means the server or connection is stuck.
const BARRIER_STUCK: Duration = Duration::from_secs(2);

fn keysym(c: char) -> Option<u32> {
    match c {
        '\n' => Some(0xff0d),
        '\t' => Some(0xff09),
        c if c.is_control() => None,
        ' '..='~' | '\u{a0}'..='\u{ff}' => Some(c.into()),
        c => Some(0x0100_0000 | u32::from(c)),
    }
}

pub use crate::{Hotkey, KeyEvent};

/// Right Ctrl, as the raw events show it.
#[derive(Debug, Default)]
struct CommandKey {
    down: bool,
    used: bool,
}

impl CommandKey {
    /// A key went down: `command` says whether it is Right Ctrl.
    fn pressed(&mut self, command: bool, at: Instant, editor: u64) -> Option<KeyEvent> {
        if !command {
            // Ctrl+C is a shortcut, not a command.
            self.used |= self.down;
            return None;
        }
        if self.down {
            // Key repeat.
            return None;
        }
        *self = Self {
            down: true,
            used: false,
        };
        Some(KeyEvent::CmdDown(at, editor))
    }

    /// A pointer button went down: Ctrl+click is a shortcut too.
    fn clicked(&mut self) {
        self.used |= self.down;
    }

    fn released(&mut self, at: Instant, editor: u64) -> Option<KeyEvent> {
        let used = self.used;
        std::mem::take(&mut self.down).then_some(KeyEvent::CmdUp { used, at, editor })
    }

    /// The server says whether Right Ctrl is down right now, and every event
    /// up to this moment has been taken. If it is up and no release was seen,
    /// something went missing (another client's grab, say): cancel.
    fn reconcile(&mut self, held: bool) -> Option<KeyEvent> {
        (self.down && !held).then(|| {
            self.down = false;
            KeyEvent::CmdCancel
        })
    }
}

/// The server's core keyboard mapping.
struct Keymap {
    first: u8,
    per_key: usize,
    syms: Vec<u32>,
}

impl Keymap {
    fn keys(&self) -> impl Iterator<Item = (u8, &[u32])> {
        (self.first..=u8::MAX).zip(self.syms.chunks_exact(self.per_key))
    }

    /// A keycode, and whether Shift is needed, that types `sym` in the first
    /// layout group. Scratch keycodes are the remapper's business.
    fn find(&self, sym: u32, scratch: &[u8]) -> Option<(u8, bool)> {
        [false, true].into_iter().find_map(|shift| {
            self.keys()
                .find(|(code, syms)| {
                    !scratch.contains(code) && syms.get(usize::from(shift)) == Some(&sym)
                })
                .map(|(code, _)| (code, shift))
        })
    }

    fn unused(&self) -> Vec<u8> {
        self.keys()
            .filter(|(_, syms)| syms.iter().all(|&s| s == 0))
            .map(|(code, _)| code)
            .collect()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Slot {
    /// The cell already types the symbol.
    Ready(usize),
    /// Map the cell first. `reused` means it recently typed something else.
    Map { cell: usize, reused: bool },
}

/// Lends unused keycodes to symbols that are not on the keyboard, recycling
/// the least recently typed one. Each keycode holds two symbols, plain and
/// with Shift, so that a sentence of up to twice as many distinct characters
/// needs no recycling (and its 300 ms wait).
struct Remap {
    scratch: Vec<u8>,
    /// (symbol, cell), least recently used first. Cell `i` is the plain
    /// column of scratch key `i` if `i < scratch.len()`, else the Shift column
    /// of key `i - scratch.len()`.
    used: Vec<(u32, usize)>,
}

impl Remap {
    fn cells(&self) -> usize {
        2 * self.scratch.len()
    }

    /// The keycode of a cell, and whether Shift selects it.
    fn key(&self, cell: usize) -> (u8, bool) {
        (
            self.scratch[cell % self.scratch.len()],
            cell >= self.scratch.len(),
        )
    }

    fn slot(&mut self, sym: u32) -> Option<Slot> {
        if let Some(i) = self.used.iter().position(|&(s, _)| s == sym) {
            let entry = self.used.remove(i);
            self.used.push(entry);
            return Some(Slot::Ready(entry.1));
        }
        let free = (0..self.cells()).find(|&cell| self.used.iter().all(|&(_, c)| c != cell));
        let (cell, reused) = match free {
            Some(cell) => (cell, false),
            None if self.used.is_empty() => return None,
            None => (self.used.remove(0).1, true),
        };
        self.used.push((sym, cell));
        Some(Slot::Map { cell, reused })
    }

    /// Give each of `syms` (distinct, at most one per cell) a cell at the
    /// same time. Returns the (symbol, cell, reused) still to be mapped.
    fn batch(&mut self, syms: &[u32]) -> Option<Vec<(u32, usize, bool)>> {
        // Those that have a key are marked as used first, so that none of
        // them is recycled for a newcomer.
        let (have, lack): (Vec<u32>, Vec<u32>) = syms
            .iter()
            .partition(|&&sym| self.used.iter().any(|&(s, _)| s == sym));
        let mut new = Vec::new();
        for sym in have.into_iter().chain(lack) {
            if let Slot::Map { cell, reused } = self.slot(sym)? {
                new.push((sym, cell, reused));
            }
        }
        Some(new)
    }
}

/// What the keyboard events mean: the hotkeys, and the command key.
#[derive(Default)]
struct Watch {
    /// The keys of the toggle and language hotkeys.
    space: u8,
    l: u8,
    /// Whether each of those keys is down (the grab also delivers the
    /// modifiers, which are none of its business).
    hotkeys_down: [bool; 2],
    /// The command key, if the keyboard has one.
    control_r: Option<u8>,
    command: CommandKey,
    /// An X server timestamp (ms) and the instant it was.
    clock: Option<(u32, Instant)>,
}

impl Watch {
    /// The instant an X server timestamp stands for.
    fn instant(&self, time: u32) -> Instant {
        let Some((at, now)) = self.clock else {
            return Instant::now();
        };
        // Server time wraps around every 49 days.
        let since = time.wrapping_sub(at) as i32;
        let ms = Duration::from_millis(u64::from(since.unsigned_abs()));
        if since >= 0 {
            now + ms
        } else {
            now.checked_sub(ms).unwrap_or(now)
        }
    }

    fn take_all(&mut self, events: &[(Event, u64)], keys: &mut Vec<KeyEvent>) {
        for (event, editor) in events {
            match event {
                Event::KeyPress(key) => {
                    if let Some(slot) = self.hotkey_slot(key.detail) {
                        self.hotkeys_down[slot] = true;
                    }
                }
                Event::KeyRelease(key) => {
                    if let Some(slot) = self.hotkey_slot(key.detail)
                        && std::mem::take(&mut self.hotkeys_down[slot])
                    {
                        let hotkey = [Hotkey::Toggle, Hotkey::NextLanguage][slot];
                        keys.push(KeyEvent::Hotkey(hotkey, self.instant(key.time)));
                    }
                }
                _ => self.command_key(event, *editor, keys),
            }
        }
    }

    /// 0 for the toggle key, 1 for the language key, else not a hotkey.
    fn hotkey_slot(&self, code: u8) -> Option<usize> {
        [self.space, self.l].iter().position(|&key| key == code)
    }

    /// Whether `event` is Right Ctrl going down or up.
    fn is_command_edge(&self, event: &Event) -> bool {
        let (Event::XinputRawKeyPress(raw) | Event::XinputRawKeyRelease(raw)) = event else {
            return false;
        };
        self.control_r.map(u32::from) == Some(raw.detail)
    }

    /// Track Right Ctrl through its raw events. Any other key or button
    /// pressed while it is held makes it a shortcut (Ctrl+C), not a command.
    fn command_key(&mut self, event: &Event, editor: u64, keys: &mut Vec<KeyEvent>) {
        let control_r = self.control_r.map(u32::from);
        let found = match event {
            Event::XinputRawKeyPress(raw) => {
                let at = self.instant(raw.time);
                self.command
                    .pressed(control_r == Some(raw.detail), at, editor)
            }
            Event::XinputRawButtonPress(_) => {
                self.command.clicked();
                None
            }
            Event::XinputRawKeyRelease(raw) if control_r == Some(raw.detail) => {
                let at = self.instant(raw.time);
                self.command.released(at, editor)
            }
            _ => None,
        };
        keys.extend(found);
    }
}

/// Take `event` for a round trip whose marker is request number `marker`:
/// the marker's time, or the event kept for the batch. A failed marker request
/// would never be answered.
fn marker_time(
    event: Event,
    window: Window,
    marker: u64,
    raw: &mut Vec<Event>,
) -> Result<Option<u32>> {
    match event {
        Event::PropertyNotify(change) if change.window == window => Ok(Some(change.time)),
        Event::Error(error) if error.sequence == marker as u16 => {
            Err(format!("the X server refused the timestamp request: {error:?}").into())
        }
        event => {
            raw.push(event);
            Ok(None)
        }
    }
}

/// A server round trip in flight: everything raw that reaches us before its
/// marker came before the marker.
struct Barrier {
    marker: u64,
    keymap: u64,
    sent: Instant,
    raw: Vec<Event>,
}

pub struct X11 {
    conn: RustConnection,
    root: Window,
    active_window: u32,
    space: u8,
    return_key: u8,
    watch: Watch,
    probe: Option<(Window, u32)>,
    barrier: Option<Barrier>,
    /// Input has been taken in full through here.
    certified: Instant,
    a11y: Option<A11y>,
    remap: Remap,
    /// When the last key was sent.
    last_key: Instant,
    /// The last text typed into each window.
    // ponytail: a session started after the user moved the caret or cleared
    // the field still adds a space. Seed from the AT-SPI text instead.
    typed: HashMap<u64, String>,
}

impl X11 {
    pub fn connect() -> Result<Self> {
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots[screen].root;
        conn.xtest_get_version(2, 2)?.reply()?;
        if !conn.xkb_use_extension(1, 0)?.reply()?.supported {
            return Err("the X server has no XKB extension".into());
        }
        let active_window = conn
            .intern_atom(false, b"_NET_ACTIVE_WINDOW")?
            .reply()?
            .atom;
        let mut this = Self {
            conn,
            root,
            active_window,
            space: 0,
            return_key: 0,
            watch: Watch::default(),
            probe: None,
            barrier: None,
            certified: Instant::now(),
            a11y: None,
            last_key: Instant::now(),
            typed: HashMap::new(),
            remap: Remap {
                scratch: Vec::new(),
                used: Vec::new(),
            },
        };
        let keymap = this.keymap()?;
        this.remap.scratch = keymap.unused();
        (this.space, _) = keymap
            .find(SPACE, &[])
            .ok_or("no space key on this keyboard")?;
        this.watch.space = this.space;
        (this.watch.l, _) = keymap.find(L, &[]).ok_or("no L key on this keyboard")?;
        (this.return_key, _) = keymap
            .find(RETURN, &[])
            .ok_or("no Return key on this keyboard")?;
        this.watch.control_r = keymap.find(CONTROL_R, &[]).map(|(code, _)| code);
        Ok(this)
    }

    /// Start seeing Right Ctrl press and release, as XInput2 raw events: they
    /// come to us and to nobody else's expense, so Ctrl shortcuts keep working
    /// in every app (a grab would take the key away from them). Keys and
    /// buttons both: any other press while Right Ctrl is held makes it a
    /// shortcut. XInput 2.1 is needed: from there on, raw events are sent
    /// whatever another client has grabbed.
    pub fn watch_command_key(&mut self) -> Result<()> {
        let version = self.conn.xinput_xi_query_version(2, 1)?.reply()?;
        if (version.major_version, version.minor_version) < (2, 1) {
            return Err("the X server has no XInput 2.1".into());
        }
        if self.watch.control_r.is_none() {
            return Err("no Right Ctrl on this keyboard".into());
        }
        self.conn
            .xinput_xi_select_events(
                self.root,
                &[xinput::EventMask {
                    deviceid: ALL_MASTER,
                    mask: vec![
                        xinput::XIEventMask::RAW_KEY_PRESS
                            | xinput::XIEventMask::RAW_KEY_RELEASE
                            | xinput::XIEventMask::RAW_BUTTON_PRESS,
                    ],
                }],
            )?
            .check()?;
        self.probe = Some(self.clock_window()?);
        self.certified = Instant::now();
        match self.barrier(Duration::from_secs(1)) {
            Ok(Some(_)) => Ok(()),
            result => {
                self.probe = None;
                self.barrier = None;
                result.and(Err(
                    "the X server did not answer the timestamp request".into()
                ))
            }
        }
    }

    /// What time the X server thinks it is, and the instant that was: a
    /// property change on a window of ours is answered with a timestamp.
    fn clock_window(&self) -> Result<(Window, u32)> {
        let window = self.conn.generate_id()?;
        self.conn.create_window(
            0,
            window,
            self.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        let atom = self
            .conn
            .intern_atom(false, b"_TALKTYPE_TIME")?
            .reply()?
            .atom;
        Ok((window, atom))
    }

    /// All raw input preceding the property marker comes down the same X
    /// connection before that marker. Leave later events for the next batch.
    /// A round trip that does not finish within [`BARRIER_WAIT`] stays
    /// pending, and meanwhile the batch certifies nothing new.
    pub fn key_batch(&mut self) -> Result<KeyBatch> {
        if self.probe.is_none() {
            let through = Instant::now();
            let mut events = Vec::new();
            while let Some(event) = self.conn.poll_for_event()? {
                if matches!(event, Event::KeyPress(_) | Event::KeyRelease(_)) {
                    self.watch.take_all(&[(event, 0)], &mut events);
                }
            }
            return Ok(KeyBatch {
                events,
                through,
                uncertainty: Duration::ZERO,
                keys_up: Some(true),
                down: self.watch.command.down,
                fault: false,
            });
        }
        Ok(self.barrier(BARRIER_WAIT)?.unwrap_or_else(|| KeyBatch {
            events: Vec::new(),
            through: self.certified,
            uncertainty: Duration::ZERO,
            keys_up: Some(false),
            down: self.watch.command.down,
            fault: false,
        }))
    }

    /// Send the round trip if none is pending, then collect until its marker
    /// arrives or `wait` is over (None).
    fn barrier(&mut self, wait: Duration) -> Result<Option<KeyBatch>> {
        let (window, atom) = self.probe.ok_or("no X11 timestamp window")?;
        if self.barrier.is_none() {
            let keymap = self.conn.query_keymap()?;
            let keymap_seq = keymap.sequence_number();
            // Its reply comes before the marker, so it is taken once that is
            // here, without waiting. A dropped cookie would discard it.
            std::mem::forget(keymap);
            let sent = Instant::now();
            let marker = self
                .conn
                .change_property8(PropMode::APPEND, window, atom, AtomEnum::STRING, &[])?
                .sequence_number();
            self.conn.flush()?;
            self.barrier = Some(Barrier {
                marker,
                keymap: keymap_seq,
                sent,
                raw: Vec::new(),
            });
        }
        let started = Instant::now();
        let mut stamp = None;
        loop {
            let barrier = self.barrier.as_mut().unwrap();
            while let Some(event) = self.conn.poll_for_event()? {
                stamp = marker_time(event, window, barrier.marker, &mut barrier.raw)?;
                if stamp.is_some() {
                    break;
                }
            }
            if stamp.is_some() || started.elapsed() >= wait {
                break;
            }
            sleep(Duration::from_micros(200));
        }
        let Some(stamp) = stamp else {
            if self.barrier.as_ref().unwrap().sent.elapsed() > BARRIER_STUCK {
                return Err("the X server did not answer the timestamp request".into());
            }
            return Ok(None);
        };
        let Barrier {
            keymap, sent, raw, ..
        } = self.barrier.take().unwrap();
        let received = Instant::now();
        let half = (received - sent) / 2;
        let before = self
            .conn
            .wait_for_reply(keymap)?
            .ok_or("the X server refused the keyboard state query")?;
        let before = xproto::QueryKeymapReply::try_parse(before.as_ref())?.0.keys;
        let code = self.watch.control_r.unwrap();
        let phys_down = before[usize::from(code / 8)] & (1 << (code % 8)) != 0;
        if let Some((previous, _)) = self.watch.clock {
            for event in &raw {
                let time = match event {
                    Event::XinputRawKeyPress(raw) | Event::XinputRawKeyRelease(raw) => raw.time,
                    Event::XinputRawButtonPress(raw) => raw.time,
                    _ => continue,
                };
                if (time.wrapping_sub(previous) as i32) < 0 {
                    return Err("X11 command input arrived behind its server time watermark".into());
                }
            }
        }
        self.watch.clock = Some((stamp, sent + half));
        let events = raw
            .into_iter()
            .map(|event| {
                let editor = if self.watch.is_command_edge(&event) {
                    self.editor()
                } else {
                    0
                };
                (event, editor)
            })
            .collect::<Vec<_>>();
        let mut keys = Vec::new();
        self.watch.take_all(&events, &mut keys);
        let edge_seen = keys
            .iter()
            .any(|event| matches!(event, KeyEvent::CmdDown(..) | KeyEvent::CmdUp { .. }));
        // The state query can precede an edge in this batch. Compare it only
        // when no such edge could explain a difference.
        if !edge_seen {
            if let Some(cancel) = self.watch.command.reconcile(phys_down) {
                keys.push(cancel);
            } else if phys_down && !self.watch.command.down {
                return Err("X11 reports Right Ctrl held without a press event".into());
            }
        }
        let millisecond = Duration::from_millis(1);
        let through = sent.checked_sub(millisecond).unwrap_or(sent);
        self.certified = self.certified.max(through);
        Ok(Some(KeyBatch {
            events: keys,
            through: self.certified,
            uncertainty: half + millisecond,
            keys_up: Some(!self.watch.command.down && (edge_seen || !phys_down)),
            down: self.watch.command.down,
            fault: false,
        }))
    }

    /// Connect to the accessibility bus. Without it nothing is read back, so
    /// nothing is ever erased.
    pub fn watch_accessibility(&mut self) -> std::result::Result<(), String> {
        self.a11y = Some(A11y::connect()?);
        Ok(())
    }

    /// Look for the focused accessible object afresh.
    pub fn refresh_focus(&self) {
        if let Some(a11y) = &self.a11y {
            a11y.refresh();
        }
    }

    /// The focused editor: the window, and the accessible object in it that
    /// has focus. Two fields of one window are two editors.
    pub fn editor(&self) -> u64 {
        let object = self.a11y.as_ref().map_or(0, A11y::focus);
        u64::from(self.focused()) | u64::from(object) << 32
    }

    /// The window the window manager reports as focused, or 0.
    pub fn focused(&self) -> u32 {
        let read = || -> Result<Option<u32>> {
            let reply = self
                .conn
                .get_property(false, self.root, self.active_window, AtomEnum::WINDOW, 0, 1)?
                .reply()?;
            Ok(reply.value32().and_then(|mut v| v.next()))
        };
        read().ok().flatten().unwrap_or(0)
    }

    /// Grab Ctrl+Shift+Space and Ctrl+Shift+L everywhere, with or without Caps
    /// and Num Lock.
    pub fn grab_hotkeys(&self, language: bool) -> Result<()> {
        let repeat = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
        let no_ctrl = xkb::BoolCtrl::default();
        let reply = self
            .conn
            .xkb_per_client_flags(CORE_KEYBOARD, repeat, repeat, no_ctrl, no_ctrl, no_ctrl)?
            .reply()?;
        if u32::from(reply.value) & u32::from(repeat) == 0 {
            return Err("X11 cannot distinguish hotkey release from key repeat".into());
        }
        let base = ModMask::CONTROL | ModMask::SHIFT;
        let keys = [(self.space, "Space"), (self.watch.l, "L")];
        for (code, name) in &keys[..if language { 2 } else { 1 }] {
            for locks in [
                ModMask::default(),
                ModMask::LOCK,
                ModMask::M2,
                ModMask::LOCK | ModMask::M2,
            ] {
                self.conn
                    .grab_key(
                        false,
                        self.root,
                        base | locks,
                        *code,
                        GrabMode::ASYNC,
                        GrabMode::ASYNC,
                    )?
                    .check()
                    .map_err(|e| format!("cannot grab Ctrl+Shift+{name} (already taken?): {e}"))?;
            }
        }
        Ok(())
    }

    pub fn keys(&mut self) -> Result<Vec<KeyEvent>> {
        Ok(self.key_batch()?.events)
    }

    /// Type `text` into `window`. On failure, returns how many bytes of
    /// `text` were typed, and why it stopped.
    pub fn type_text(
        &mut self,
        window: u32,
        text: &str,
    ) -> std::result::Result<(), (usize, String)> {
        if text.is_empty() {
            return Ok(());
        }
        if window == 0 {
            return Err((0, "no focused window".into()));
        }
        let fail = |at| move |e: Box<dyn std::error::Error>| (at, e.to_string());
        self.wait_released().map_err(fail(0))?;
        let keymap = self.keymap().map_err(fail(0))?;
        // A layout change may have wiped our scratch keys.
        let stale = self.remap.used.iter().any(|&(sym, cell)| {
            let (code, shifted) = self.remap.key(cell);
            keymap
                .keys()
                .any(|(c, syms)| c == code && syms.get(usize::from(shifted)) != Some(&sym))
        });
        if stale {
            self.remap.used.clear();
        }
        let state = self.keyboard_state().map_err(fail(0))?;
        // Caps Lock would flip the case of everything typed.
        let caps = state.locked_mods.contains(ModMask::LOCK);
        if caps {
            self.set_caps_lock(false).map_err(fail(0))?;
        }
        let first_group = u8::from(state.group) == 0;
        let mut result = Ok(());
        // End of the part whose characters all have keys.
        let mut mapped = 0;
        for (at, c) in text.char_indices() {
            if at == mapped {
                match self.map_keys(&text[at..], &keymap, first_group) {
                    Ok(bytes) => mapped += bytes,
                    Err(e) => {
                        result = Err(fail(at)(e));
                        break;
                    }
                }
            }
            result = self
                .type_char(window, c, &keymap, first_group)
                .map_err(fail(at));
            if result.is_err() {
                break;
            }
        }
        if caps {
            let _ = self.set_caps_lock(true);
        }
        result
    }

    fn type_char(
        &mut self,
        window: u32,
        c: char,
        keymap: &Keymap,
        first_group: bool,
    ) -> Result<()> {
        let sym = keysym(c).ok_or_else(|| format!("cannot type control character {c:?}"))?;
        // With another layout group active, the keymap columns we read do not
        // apply; a scratch key types the same in every group.
        let on_keyboard = keymap
            .find(sym, &self.remap.scratch)
            .filter(|_| first_group);
        let (code, shift) = match on_keyboard {
            Some(key) => key,
            None => {
                let cell = self
                    .remap
                    .used
                    .iter()
                    .find(|&&(s, _)| s == sym)
                    .ok_or("no key mapped for this character")?
                    .1;
                self.remap.key(cell)
            }
        };
        // Checked per character: a held Ctrl would turn text into shortcuts,
        // and the user may switch windows halfway through.
        self.wait_released()?;
        if self.focused() != window {
            return Err("focus changed".into());
        }
        let shift = shift
            .then(|| {
                keymap
                    .find(SHIFT_L, &self.remap.scratch)
                    .ok_or("no Shift key")
            })
            .transpose()?;
        if let Some((shift, _)) = shift {
            self.key(KEY_PRESS_EVENT, shift)?;
        }
        self.key(KEY_PRESS_EVENT, code)?;
        self.key(KEY_RELEASE_EVENT, code)?;
        if let Some((shift, _)) = shift {
            self.key(KEY_RELEASE_EVENT, shift)?;
        }
        self.sync()?;
        self.last_key = Instant::now();
        // Before the next key: this one's character must show up first.
        if let Some(a11y) = self.a11y.as_mut() {
            a11y.keyed();
        }
        Ok(())
    }

    /// Borrow keys for the characters at the start of `text` that are not on
    /// the keyboard, as many as there are scratch keys. Mapping them together
    /// costs one wait rather than one per character, which Chinese or Bengali
    /// text would pay on nearly every one. Returns the bytes of `text` covered.
    fn map_keys(&mut self, text: &str, keymap: &Keymap, first_group: bool) -> Result<usize> {
        let mut syms = Vec::new();
        let mut covered = text.len();
        // `type_char` reports characters that have no symbol.
        for (at, sym) in text
            .char_indices()
            .filter_map(|(at, c)| Some((at, keysym(c)?)))
        {
            let on_keyboard = first_group && keymap.find(sym, &self.remap.scratch).is_some();
            if on_keyboard || syms.contains(&sym) {
                continue;
            }
            if syms.len() >= self.remap.cells() && at > 0 {
                covered = at;
                break;
            }
            syms.push(sym);
        }
        let new = self
            .remap
            .batch(&syms)
            .ok_or("no unused keycode to remap")?;
        if new.is_empty() {
            return Ok(covered);
        }
        if new.iter().any(|&(.., reused)| reused) {
            sleep(REUSE_SETTLE.saturating_sub(self.last_key.elapsed()));
        }
        let mut codes: Vec<u8> = new
            .iter()
            .map(|&(_, cell, _)| self.remap.key(cell).0)
            .collect();
        codes.sort_unstable();
        codes.dedup();
        for code in codes {
            // A key with one symbol types it with and without Shift.
            let held = |shifted| {
                self.remap
                    .used
                    .iter()
                    .find(|&&(_, cell)| self.remap.key(cell) == (code, shifted))
                    .map(|&(sym, _)| sym)
            };
            let (plain, shifted) = (held(false), held(true));
            let mut columns = vec![0; keymap.per_key.max(2)];
            columns[0] = plain.or(shifted).unwrap_or_default();
            columns[1] = shifted.or(plain).unwrap_or_default();
            self.conn
                .change_keyboard_mapping(1, code, columns.len() as u8, &columns)?
                .check()?;
        }
        sleep(REMAP_SETTLE);
        Ok(covered)
    }

    /// Give the borrowed keycodes back.
    pub fn restore_keymap(&mut self) -> Result<()> {
        if self.remap.used.is_empty() {
            return Ok(());
        }
        sleep(REUSE_SETTLE);
        let mut codes: Vec<u8> = self
            .remap
            .used
            .iter()
            .map(|&(_, cell)| self.remap.key(cell).0)
            .collect();
        codes.sort_unstable();
        codes.dedup();
        self.remap.used.clear();
        for code in codes {
            self.conn
                .change_keyboard_mapping(1, code, 2, &[0, 0])?
                .check()?;
        }
        self.sync()
    }

    fn keymap(&self) -> Result<Keymap> {
        let setup = self.conn.setup();
        let first = setup.min_keycode;
        let reply = self
            .conn
            .get_keyboard_mapping(first, setup.max_keycode - first + 1)?
            .reply()?;
        Ok(Keymap {
            first,
            per_key: reply.keysyms_per_keycode.into(),
            syms: reply.keysyms,
        })
    }

    fn keyboard_state(&self) -> Result<xkb::GetStateReply> {
        Ok(self.conn.xkb_get_state(CORE_KEYBOARD)?.reply()?)
    }

    fn set_caps_lock(&self, on: bool) -> Result<()> {
        let locked = if on {
            ModMask::LOCK
        } else {
            ModMask::default()
        };
        self.conn
            .xkb_latch_lock_state(
                CORE_KEYBOARD,
                ModMask::LOCK,
                locked,
                false,
                xkb::Group::M1,
                ModMask::default(),
                false,
                0,
            )?
            .check()?;
        Ok(())
    }

    /// Wait until no modifier and no space key is held (the hotkeys included).
    fn wait_released(&self) -> Result<()> {
        let held = ModMask::SHIFT | ModMask::CONTROL | ModMask::M1 | ModMask::M4 | ModMask::M5;
        let space = self.space;
        let start = Instant::now();
        loop {
            let mods = self.keyboard_state()?.mods;
            let keys = self.conn.query_keymap()?.reply()?.keys;
            let space_down = keys[usize::from(space / 8)] & (1 << (space % 8)) != 0;
            if u16::from(mods) & u16::from(held) == 0 && !space_down {
                return Ok(());
            }
            if start.elapsed() > RELEASE_TIMEOUT {
                return Err("a modifier key or Space is still held down".into());
            }
            sleep(Duration::from_millis(10));
        }
    }

    fn key(&self, kind: u8, code: u8) -> Result<()> {
        self.conn
            .xtest_fake_input(kind, code, 0, x11rb::NONE, 0, 0, 0)?;
        Ok(())
    }

    /// Round trip, so that earlier requests have taken effect.
    fn sync(&self) -> Result<()> {
        self.conn.get_input_focus()?.reply()?;
        Ok(())
    }
}

impl Drop for X11 {
    fn drop(&mut self) {
        if let Err(e) = self.restore_keymap() {
            eprintln!("could not restore the keymap: {e}");
        }
    }
}

impl X11 {
    /// Press Shift+Enter in `window`.
    fn shift_enter(&mut self, window: u32) -> Result<()> {
        self.wait_released()?;
        if self.focused() != window {
            return Err("focus changed".into());
        }
        let keymap = self.keymap()?;
        let (shift, _) = keymap
            .find(SHIFT_L, &self.remap.scratch)
            .ok_or("no Shift key")?;
        self.key(KEY_PRESS_EVENT, shift)?;
        self.key(KEY_PRESS_EVENT, self.return_key)?;
        self.key(KEY_RELEASE_EVENT, self.return_key)?;
        self.key(KEY_RELEASE_EVENT, shift)?;
        self.sync()?;
        self.last_key = Instant::now();
        if let Some(a11y) = self.a11y.as_mut() {
            a11y.keyed();
        }
        Ok(())
    }
}

impl talktype_engine::Sink for X11 {
    fn focused(&self) -> u64 {
        self.editor()
    }

    fn type_text(&mut self, editor: u64, text: &str) -> std::result::Result<(), (usize, String)> {
        if let Some(a11y) = self.a11y.as_mut() {
            a11y.begin((editor >> 32) as u32);
        }
        let result = X11::type_text(self, editor as u32, text);
        let sent = match &result {
            Ok(()) => text,
            Err((bytes, _)) => &text[..*bytes],
        };
        if !sent.is_empty() {
            self.typed.insert(editor, sent.to_owned());
        }
        result
    }

    fn typed_before(&self, editor: u64) -> &str {
        self.typed.get(&editor).map_or("", String::as_str)
    }

    fn read_back(&mut self, editor: u64, ledger: &str, typed: &str) -> String {
        let token = (editor >> 32) as u32;
        self.a11y
            .as_mut()
            .map_or_else(String::new, |a11y| a11y.read_back(token, ledger, typed))
    }

    fn edit(&mut self, editor: u64, op: &TextOpKind) -> std::result::Result<(), String> {
        let token = (editor >> 32) as u32;
        let Some(a11y) = self.a11y.as_mut() else {
            return Err(a11y::UNSUPPORTED.into());
        };
        match op {
            TextOpKind::Erase { expected, .. } => a11y.erase(token, expected),
            TextOpKind::Reinsert { text, after } => a11y.reinsert(token, text, after),
            TextOpKind::Key(Key::ShiftEnter) => {
                a11y.begin(token);
                self.shift_enter(editor as u32).map_err(|e| e.to_string())
            }
            _ => Err("not an edit".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_event(code: u8, time: u32) -> x11rb::protocol::xproto::KeyPressEvent {
        x11rb::protocol::xproto::KeyPressEvent {
            response_type: 2,
            detail: code,
            sequence: 0,
            time,
            root: 0,
            event: 0,
            child: 0,
            root_x: 0,
            root_y: 0,
            event_x: 0,
            event_y: 0,
            state: x11rb::protocol::xproto::KeyButMask::default(),
            same_screen: true,
        }
    }

    fn press(code: u8) -> (Event, u64) {
        (Event::KeyPress(key_event(code, 0)), 0)
    }

    fn release(code: u8, time: u32) -> (Event, u64) {
        (Event::KeyRelease(key_event(code, time)), 0)
    }

    fn hotkey_watch() -> Watch {
        Watch {
            space: 65,
            l: 46,
            control_r: Some(105),
            ..Watch::default()
        }
    }

    #[test]
    fn a_hotkey_pressed_while_the_command_key_is_held_is_still_a_hotkey() {
        // Right Ctrl is down: the drain that follows the keymap query is the
        // one that used to drop the grabbed keys.
        let mut watch = hotkey_watch();
        let now = Instant::now();
        assert_eq!(
            watch.command.pressed(true, now, 7),
            Some(KeyEvent::CmdDown(now, 7))
        );
        let mut keys = Vec::new();
        watch.take_all(&[press(65), press(65), press(46)], &mut keys);
        assert!(keys.is_empty());
        watch.take_all(&[release(65, 0), release(46, 0)], &mut keys);
        assert!(matches!(
            keys[..],
            [
                KeyEvent::Hotkey(Hotkey::Toggle, _),
                KeyEvent::Hotkey(Hotkey::NextLanguage, _)
            ]
        ));
        // The command key is still held, and tracked as before.
        assert!(watch.command.down);
    }

    #[test]
    fn modifiers_released_before_space_do_not_lose_or_invent_the_toggle() {
        const CTRL: u8 = 37;
        const SHIFT: u8 = 50;
        // The grab delivers Ctrl, Shift and Space, in either release order,
        // while Right Ctrl stays down.
        for order in [[SHIFT, CTRL, 65], [CTRL, SHIFT, 65], [SHIFT, 65, CTRL]] {
            let mut watch = hotkey_watch();
            let now = Instant::now();
            watch.command.pressed(true, now, 0);
            let mut keys = Vec::new();
            watch.take_all(&[press(CTRL), press(SHIFT), press(65)], &mut keys);
            let events: Vec<_> = order.map(|code| release(code, 0)).into();
            watch.take_all(&events, &mut keys);
            assert!(
                matches!(keys[..], [KeyEvent::Hotkey(Hotkey::Toggle, _)]),
                "{order:?}: {keys:?}"
            );
            assert!(watch.command.down);
        }
        // Keys that are not hotkeys never are, and a release with no press
        // of the hotkey does nothing.
        let mut watch = hotkey_watch();
        let mut keys = Vec::new();
        watch.take_all(
            &[press(38), release(38, 0), release(65, 0), release(46, 0)],
            &mut keys,
        );
        assert!(keys.is_empty());
    }

    #[test]
    fn a_hotkey_is_stamped_with_the_time_of_its_release() {
        let mut watch = hotkey_watch();
        let now = Instant::now();
        watch.clock = Some((1000, now));
        let mut keys = Vec::new();
        watch.take_all(&[press(65), release(65, 1040)], &mut keys);
        assert_eq!(
            keys,
            [KeyEvent::Hotkey(
                Hotkey::Toggle,
                now + Duration::from_millis(40)
            )]
        );
    }

    #[test]
    fn a_failed_timestamp_request_is_an_error_and_other_events_wait_for_the_batch() {
        use x11rb::protocol::xproto::PropertyNotifyEvent;
        let error = |sequence| {
            Event::Error(x11rb::x11_utils::X11Error {
                error_kind: x11rb::protocol::ErrorKind::Window,
                error_code: 3,
                sequence,
                bad_value: 0,
                minor_opcode: 0,
                major_opcode: 18,
                extension_name: None,
                request_name: None,
            })
        };
        let notify = |window| {
            Event::PropertyNotify(PropertyNotifyEvent {
                response_type: 28,
                sequence: 0,
                window,
                atom: 0,
                time: 777,
                state: x11rb::protocol::xproto::Property::NEW_VALUE,
            })
        };
        let mut raw = Vec::new();
        // The marker is request 65 539: errors name only the low 16 bits.
        assert!(marker_time(error(3), 9, 65_539, &mut raw).is_err());
        assert_eq!(marker_time(error(4), 9, 65_539, &mut raw).unwrap(), None);
        assert_eq!(marker_time(notify(8), 9, 65_539, &mut raw).unwrap(), None);
        assert_eq!(raw.len(), 2);
        assert_eq!(
            marker_time(notify(9), 9, 65_539, &mut raw).unwrap(),
            Some(777)
        );
        assert_eq!(raw.len(), 2);
    }

    #[test]
    fn each_edge_of_the_command_key_keeps_the_editor_it_was_received_in() {
        use x11rb::protocol::xinput::RawKeyPressEvent;
        let raw = |detail| RawKeyPressEvent {
            response_type: 35,
            extension: 0,
            sequence: 0,
            length: 0,
            event_type: 0,
            deviceid: 0,
            time: 0,
            detail,
            sourceid: 0,
            flags: Default::default(),
            valuator_mask: Vec::new(),
            axisvalues: Vec::new(),
            axisvalues_raw: Vec::new(),
        };
        let mut watch = Watch {
            control_r: Some(105),
            ..Watch::default()
        };
        assert!(watch.is_command_edge(&Event::XinputRawKeyPress(raw(105))));
        assert!(!watch.is_command_edge(&Event::XinputRawKeyPress(raw(37))));
        // Both edges were received while field 1 had focus; it is field 2's
        // by the time they are looked at. Each still says field 1.
        let mut keys = Vec::new();
        watch.take_all(
            &[
                (Event::XinputRawKeyPress(raw(105)), 1),
                (Event::XinputRawKeyRelease(raw(105)), 1),
            ],
            &mut keys,
        );
        assert!(matches!(keys[0], KeyEvent::CmdDown(_, 1)));
        assert!(matches!(keys[1], KeyEvent::CmdUp { editor: 1, .. }));
    }

    #[test]
    fn right_ctrl_is_a_command_unless_something_else_happened_while_it_was_held() {
        let at = Instant::now();
        let mut key = CommandKey::default();
        // Nothing is held: other keys and clicks mean nothing.
        assert_eq!(key.pressed(false, at, 0), None);
        key.clicked();
        assert_eq!(key.released(at, 0), None);
        // Key repeat of Right Ctrl is not another press.
        assert_eq!(key.pressed(true, at, 0), Some(KeyEvent::CmdDown(at, 0)));
        assert_eq!(key.pressed(true, at, 0), None);
        assert_eq!(
            key.released(at, 0),
            Some(KeyEvent::CmdUp {
                used: false,
                at,
                editor: 0
            })
        );
        assert_eq!(key.released(at, 0), None);
        // Another key, or a click (Ctrl+click), makes it a shortcut.
        for use_it in [
            |key: &mut CommandKey| {
                key.pressed(false, Instant::now(), 0);
            },
            |key: &mut CommandKey| key.clicked(),
        ] {
            key.pressed(true, at, 0);
            use_it(&mut key);
            assert_eq!(
                key.released(at, 0),
                Some(KeyEvent::CmdUp {
                    used: true,
                    at,
                    editor: 0
                })
            );
            // And the next hold starts clean.
            key.pressed(true, at, 0);
            assert_eq!(
                key.released(at, 0),
                Some(KeyEvent::CmdUp {
                    used: false,
                    at,
                    editor: 0
                })
            );
        }
    }

    #[test]
    fn a_release_that_never_came_cancels_the_command() {
        let at = Instant::now();
        let mut key = CommandKey::default();
        // Up and nothing held: nothing to cancel.
        assert_eq!(key.reconcile(false), None);
        key.pressed(true, at, 0);
        // The server says it is still down: fine.
        assert_eq!(key.reconcile(true), None);
        // It says it is up, and no release was seen: cancel, once.
        assert_eq!(key.reconcile(false), Some(KeyEvent::CmdCancel));
        assert_eq!(key.reconcile(false), None);
        // A release that turns up late is nothing.
        assert_eq!(key.released(at, 0), None);
        // A new press works.
        assert_eq!(key.pressed(true, at, 0), Some(KeyEvent::CmdDown(at, 0)));
    }

    #[test]
    fn keysyms_follow_the_x11_unicode_rule() {
        assert_eq!(keysym('a'), Some(0x61));
        assert_eq!(keysym('é'), Some(0xe9));
        assert_eq!(keysym('€'), Some(0x0100_20ac));
        assert_eq!(keysym('😀'), Some(0x0101_f600));
        assert_eq!(keysym('\n'), Some(0xff0d));
        assert_eq!(keysym('\u{7}'), None);
    }

    #[test]
    fn keymap_finds_shifted_keys_and_unused_codes() {
        let keymap = Keymap {
            first: 8,
            per_key: 2,
            // 8: a/A, 9: unused, 10: 1/!, 11: scratch currently mapped to é.
            syms: vec![0x61, 0x41, 0, 0, 0x31, 0x21, 0xe9, 0xe9],
        };
        assert_eq!(keymap.find(0x61, &[]), Some((8, false)));
        assert_eq!(keymap.find(0x21, &[]), Some((10, true)));
        assert_eq!(keymap.find(0xe9, &[9, 11]), None);
        assert_eq!(keymap.unused(), [9]);
    }

    #[test]
    fn remap_fills_both_columns_then_recycles_the_oldest() {
        let mut remap = Remap {
            scratch: vec![90, 91],
            used: Vec::new(),
        };
        let map = |cell, reused| Some(Slot::Map { cell, reused });
        // Plain columns first, then the Shift columns, with no recycling.
        for (sym, cell) in [(1, 0), (2, 1), (3, 2), (4, 3)] {
            assert_eq!(remap.slot(sym), map(cell, false));
        }
        assert_eq!(
            [0, 1, 2, 3].map(|cell| remap.key(cell)),
            [(90, false), (91, false), (90, true), (91, true)]
        );
        assert_eq!(remap.slot(1), Some(Slot::Ready(0)));
        // 2 is now the least recently used.
        assert_eq!(remap.slot(5), map(1, true));
        assert_eq!(remap.slot(2), map(2, true));
        assert_eq!(remap.slot(5), Some(Slot::Ready(1)));
        remap = Remap {
            scratch: Vec::new(),
            used: Vec::new(),
        };
        assert_eq!(remap.slot(1), None);
    }

    #[test]
    fn a_batch_never_recycles_its_own_cells() {
        let mut remap = Remap {
            scratch: vec![90],
            used: Vec::new(),
        };
        assert_eq!(
            remap.batch(&[1, 2]),
            Some(vec![(1, 0, false), (2, 1, false)])
        );
        // 1 is the oldest, but this batch needs it: 2's cell goes to 3.
        assert_eq!(remap.batch(&[3, 1]), Some(vec![(3, 1, true)]));
        assert_eq!(remap.batch(&[1, 3]), Some(vec![]));
    }
}
