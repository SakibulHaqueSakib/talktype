//! IBus TextOps and verified ownership. libibus dispatches the wire protocol.

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::{self, NonNull};
use std::thread::sleep;
use std::time::{Duration, Instant};

use talktype_core::{Key, SinkAck, TextOp, TextOpKind, commands::is_grapheme_boundary_in_window};
use talktype_engine::{Sink, UNSUPPORTED};

use crate::{
    CommandHold, Result, Route,
    a11y::{A11y, CHANGED, IbusPosition},
    x11::{Hotkey, KeyEvent},
};

const UNCONFIRMED: &str = "Can't confirm the IBus edit: check the text";
const SETTLE: Duration = Duration::from_millis(200);

#[repr(C)]
struct Context {
    editor: u64,
    revision: u64,
    text: *const c_char,
    cursor: u32,
    anchor: u32,
    secure: u32,
    gtk_client: u32,
}

#[repr(C)]
#[derive(Default)]
struct Event {
    editor: u64,
    age_us: i64,
    kind: u32,
}

unsafe extern "C" {
    fn tt_ibus_new(language_hotkey: u32, error: *mut *const c_char) -> *mut c_void;
    fn tt_ibus_free(service: *mut c_void);
    fn tt_ibus_poll(service: *mut c_void) -> u32;
    fn tt_ibus_key(service: *mut c_void, out: *mut Event) -> u32;
    fn tt_ibus_context(service: *mut c_void, out: *mut Context);
    fn tt_ibus_request_surrounding(service: *mut c_void, editor: u64) -> u32;
    fn tt_ibus_preedit(service: *mut c_void, editor: u64, text: *const c_char) -> u32;
    fn tt_ibus_commit(
        service: *mut c_void,
        editor: u64,
        text: *const c_char,
        rest: *const c_char,
    ) -> u32;
    fn tt_ibus_erase(service: *mut c_void, editor: u64, count: u32) -> u32;
    fn tt_ibus_shift_enter(service: *mut c_void, editor: u64) -> u32;
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    editor: u64,
    revision: u64,
}

struct Snapshot {
    stamp: Stamp,
    text: String,
    /// Rust slices use bytes. IBus reports code points.
    caret: usize,
}

impl Snapshot {
    fn before(&self) -> &str {
        &self.text[..self.caret]
    }

    fn replacing(&self, start: usize, inserted: &str) -> String {
        [&self.text[..start], inserted, &self.text[self.caret..]].concat()
    }
}

struct Owned {
    stamp: Stamp,
    bytes: usize,
    /// The GTK client hasn't sent its post-edit IBus snapshot yet. An edit
    /// confirmed over AT-SPI can be used again only when this snapshot arrives.
    pending: Option<(String, usize)>,
}

impl Owned {
    fn matches(&self, snapshot: &Snapshot) -> bool {
        match &self.pending {
            None => snapshot.stamp == self.stamp,
            Some((text, caret)) => {
                snapshot.stamp.editor == self.stamp.editor
                    && snapshot.stamp.revision == self.stamp.revision + 1
                    && snapshot.text == *text
                    && snapshot.caret == *caret
            }
        }
    }
}

pub(crate) struct Ibus {
    // NonNull keeps this on the GLib context's owning thread. Text pointers
    // from the bridge are copied before another poll can replace them.
    service: NonNull<c_void>,
    recording: Option<u64>,
    owned: Option<Owned>,
    a11y: Option<A11y>,
    /// Kept across batches with no dictation: the hold may have begun before.
    hold: CommandHold,
}

impl Ibus {
    pub(crate) fn connect(language_hotkey: bool) -> Result<Self> {
        let mut error = ptr::null();
        let service = unsafe { tt_ibus_new(language_hotkey.into(), &mut error) };
        let service = NonNull::new(service).ok_or_else(|| {
            unsafe { CStr::from_ptr(error) }
                .to_string_lossy()
                .into_owned()
        })?;
        Ok(Self {
            service,
            recording: None,
            owned: None,
            a11y: None,
            hold: CommandHold::default(),
        })
    }

    fn poll(&self) -> bool {
        unsafe { tt_ibus_poll(self.service.as_ptr()) != 0 }
    }

    fn context(&self) -> Context {
        let mut context = std::mem::MaybeUninit::uninit();
        unsafe {
            tt_ibus_context(self.service.as_ptr(), context.as_mut_ptr());
            context.assume_init()
        }
    }

    fn snapshot(&self, editor: u64) -> std::result::Result<Snapshot, &'static str> {
        let context = self.context();
        if editor == 0 || editor != context.editor || context.secure != 0 {
            return Err(CHANGED);
        }
        if context.text.is_null() {
            return Err(UNSUPPORTED);
        }
        if context.cursor != context.anchor {
            return Err(CHANGED);
        }
        let text = unsafe { CStr::from_ptr(context.text) }
            .to_str()
            .map_err(|_| UNSUPPORTED)?;
        let caret = text
            .char_indices()
            .map(|(at, _)| at)
            .chain([text.len()])
            .nth(context.cursor as usize)
            .ok_or(UNSUPPORTED)?;
        Ok(Snapshot {
            stamp: Stamp {
                editor,
                revision: context.revision,
            },
            text: text.to_owned(),
            caret,
        })
    }

    fn verified(&self, editor: u64) -> std::result::Result<(Snapshot, usize), String> {
        let snapshot = self.snapshot(editor)?;
        let owned = self
            .owned
            .as_ref()
            .filter(|owned| owned.matches(&snapshot))
            .ok_or(CHANGED)?;
        Ok((snapshot, owned.bytes))
    }

    fn request_surrounding(&self, editor: u64) -> bool {
        unsafe { tt_ibus_request_surrounding(self.service.as_ptr(), editor) != 0 }
    }

    fn refresh_for_edit(&self, editor: u64) -> std::result::Result<(Snapshot, usize), String> {
        self.verified(editor)?;
        if !self.request_surrounding(editor) {
            return Err(UNSUPPORTED.into());
        }
        // The IBus daemon only forwards changed snapshots. Give the client a
        // chance to report a change before using the last observed snapshot.
        let deadline = Instant::now() + Duration::from_millis(30);
        while self.poll() && Instant::now() < deadline {
            sleep(Duration::from_millis(2));
        }
        self.verified(editor)
    }

    fn guard_gtk(
        &mut self,
        snapshot: &Snapshot,
    ) -> std::result::Result<Option<IbusPosition>, String> {
        if self.context().gtk_client == 0 {
            return Ok(None);
        }
        if self.a11y.is_none() {
            self.a11y = A11y::connect_for_ibus().ok();
        }
        let position = self
            .a11y
            .as_ref()
            .ok_or(UNSUPPORTED)?
            .read_ibus_position(snapshot.before(), &snapshot.text[snapshot.caret..])?;
        self.poll();
        self.verified(snapshot.stamp.editor)?;
        Ok(Some(position))
    }

    fn confirm(
        &mut self,
        original: Snapshot,
        start: usize,
        inserted: &str,
        owned: usize,
        gtk_position: Option<IbusPosition>,
    ) -> bool {
        let expected = original.replacing(start, inserted);
        let caret = start + inserted.len();
        let deadline = Instant::now() + SETTLE;
        while self.poll() && self.focused() == original.stamp.editor {
            if let Ok(snapshot) = self.snapshot(original.stamp.editor)
                && snapshot.stamp != original.stamp
                && snapshot.caret == caret
                && snapshot.text == expected
            {
                self.owned = Some(Owned {
                    stamp: snapshot.stamp,
                    bytes: owned,
                    pending: None,
                });
                return true;
            }
            if Instant::now() >= deadline {
                break;
            }
            sleep(Duration::from_millis(2));
        }

        // GTK's IBus module may wait for another key before reporting a
        // deletion. Re-read the same GTK widget through AT-SPI in that case.
        if let (Some(mut position), Some(a11y)) = (gtk_position, &self.a11y)
            && self.focused() == original.stamp.editor
            && self.context().revision == original.stamp.revision
        {
            let delta = inserted.chars().count() as i64
                - original.text[start..original.caret].chars().count() as i64;
            let Ok(delta) = i32::try_from(delta) else {
                return false;
            };
            let (Some(next_caret), Some(next_count)) = (
                position.caret.checked_add(delta),
                position.count.checked_add(delta),
            ) else {
                return false;
            };
            position.caret = next_caret;
            position.count = next_count;
            if a11y
                .read_ibus_position(&expected[..caret], &expected[caret..])
                .ok()
                == Some(position)
            {
                self.poll();
                if self.focused() == original.stamp.editor {
                    self.owned = Some(Owned {
                        stamp: original.stamp,
                        bytes: owned,
                        pending: Some((expected, caret)),
                    });
                    return true;
                }
            }
        }
        false
    }

    fn preedit(&mut self, editor: u64, text: &str) -> std::result::Result<(), String> {
        let text = CString::new(text).map_err(|_| "preedit contains a NUL character")?;
        let sent = unsafe { tt_ibus_preedit(self.service.as_ptr(), editor, text.as_ptr()) };
        (sent != 0).then_some(()).ok_or_else(|| CHANGED.into())
    }

    fn commit_text(&self, editor: u64, text: &str, rest: &str) -> std::result::Result<(), String> {
        let text = CString::new(text).map_err(|_| "commit contains a NUL character")?;
        let rest = CString::new(rest).map_err(|_| "preedit contains a NUL character")?;
        let sent =
            unsafe { tt_ibus_commit(self.service.as_ptr(), editor, text.as_ptr(), rest.as_ptr()) };
        (sent != 0).then_some(()).ok_or_else(|| CHANGED.into())
    }

    fn insert(&mut self, editor: u64, text: &str, rest: &str) -> std::result::Result<(), String> {
        let before = self.snapshot(editor).ok();
        let owned = self.owned.take();
        self.commit_text(editor, text, rest)?;
        if let Some(before) = before {
            let carry = owned
                .filter(|owned| owned.matches(&before))
                .map_or(0, |owned| owned.bytes);
            let caret = before.caret;
            self.confirm(before, caret, text, carry + text.len(), None);
        }
        Ok(())
    }

    fn edit_at(&mut self, editor: u64, op: &TextOpKind) -> std::result::Result<(), String> {
        if matches!(op, TextOpKind::Key(Key::ShiftEnter)) {
            let before = self.snapshot(editor).ok();
            let owned = self.owned.take();
            if unsafe { tt_ibus_shift_enter(self.service.as_ptr(), editor) } == 0 {
                return Err(CHANGED.into());
            }
            if let Some(before) = before {
                let carry = owned
                    .filter(|owned| owned.matches(&before))
                    .map_or(0, |owned| owned.bytes);
                let caret = before.caret;
                self.confirm(before, caret, "\n", carry + 1, None);
            }
            return Ok(());
        }

        let (before, owned) = self.refresh_for_edit(editor)?;
        let gtk_position = self.guard_gtk(&before)?;
        let (start, inserted, still_owned) = match op {
            TextOpKind::Erase { expected, .. } => {
                if expected.is_empty()
                    || owned < expected.len()
                    || !before.before().ends_with(expected)
                {
                    return Err(CHANGED.into());
                }
                let start = before.caret - expected.len();
                // The actual editor context can have joined a cluster to the
                // ledger's first character or to text after the caret.
                if !is_grapheme_boundary_in_window(&before.text, false, start)
                    || !is_grapheme_boundary_in_window(&before.text, false, before.caret)
                {
                    return Err(CHANGED.into());
                }
                let count = i32::try_from(expected.chars().count()).map_err(|_| UNSUPPORTED)?;
                if unsafe { tt_ibus_erase(self.service.as_ptr(), editor, count as u32) } == 0 {
                    return Err(CHANGED.into());
                }
                (start, "", owned - expected.len())
            }
            TextOpKind::Reinsert { text, after } => {
                if !before.before().ends_with(after) {
                    return Err(CHANGED.into());
                }
                self.commit_text(editor, text, "")?;
                (before.caret, text.as_str(), owned + text.len())
            }
            _ => return Err(UNSUPPORTED.into()),
        };
        self.owned = None;
        self.request_surrounding(editor);
        self.confirm(before, start, inserted, still_owned, gtk_position)
            .then_some(())
            .ok_or_else(|| UNCONFIRMED.into())
    }
}

impl Drop for Ibus {
    fn drop(&mut self) {
        unsafe { tt_ibus_free(self.service.as_ptr()) };
    }
}

impl Sink for Ibus {
    fn focused(&self) -> u64 {
        let context = self.context();
        if context.secure != 0
            || self
                .recording
                .is_some_and(|editor| editor != context.editor)
        {
            return 0;
        }
        context.editor
    }

    fn type_text(&mut self, editor: u64, text: &str) -> std::result::Result<(), (usize, String)> {
        if !self.poll() || self.focused() != editor {
            return Err((0, CHANGED.into()));
        }
        self.insert(editor, text, "").map_err(|reason| (0, reason))
    }

    fn typed_before(&self, _editor: u64) -> &str {
        // An IBus snapshot proves ownership only within this dictation.
        ""
    }

    fn read_back(&mut self, editor: u64, ledger: &str, typed: &str) -> String {
        let Ok((snapshot, bytes)) = self.verified(editor) else {
            return String::new();
        };
        let suffix = ledger
            .get(ledger.len().saturating_sub(bytes)..)
            .unwrap_or_default();
        if suffix.ends_with(typed) && snapshot.before().ends_with(suffix) {
            suffix.to_owned()
        } else {
            String::new()
        }
    }

    fn apply(&mut self, op: &TextOp) -> Option<SinkAck> {
        let editor = op.editor;
        let result = if !self.poll() || editor == 0 || self.focused() != editor {
            Err(CHANGED.to_owned())
        } else {
            match &op.kind {
                TextOpKind::Tentative(text) => self.preedit(editor, text),
                TextOpKind::Clear => self.preedit(editor, ""),
                TextOpKind::Commit { stable, rest } => self.insert(editor, stable, rest),
                edit => self.edit_at(editor, edit),
            }
        };
        Some(match result {
            Ok(()) => SinkAck::Ack {
                seq: op.seq,
                delivered: match &op.kind {
                    TextOpKind::Commit { stable, .. } | TextOpKind::Tentative(stable) => {
                        stable.clone()
                    }
                    _ => String::new(),
                },
            },
            Err(reason) => SinkAck::Fail {
                seq: op.seq,
                delivered_prefix: String::new(),
                reason,
            },
        })
    }
}

impl Route for Ibus {
    fn keys(&mut self) -> Result<Vec<KeyEvent>> {
        if !self.poll() {
            return Err("the IBus daemon disconnected".into());
        }
        let mut keys = Vec::new();
        let mut event = Event::default();
        while unsafe { tt_ibus_key(self.service.as_ptr(), &mut event) } != 0 {
            let age = Duration::from_micros(event.age_us.max(0) as u64);
            let now = Instant::now();
            let at = now.checked_sub(age).unwrap_or(now);
            keys.push(match event.kind {
                1 if self.context().editor == event.editor => {
                    KeyEvent::Hotkey(Hotkey::ToggleIn(event.editor), at)
                }
                2 if self.focused() == event.editor => KeyEvent::Hotkey(Hotkey::NextLanguage, at),
                3 => KeyEvent::CmdDown(at, event.editor),
                4 | 5 => KeyEvent::CmdUp {
                    used: event.kind == 5,
                    at,
                    editor: event.editor,
                },
                6 => KeyEvent::CmdCancel,
                _ => continue,
            });
        }
        self.hold.observe(&keys);
        Ok(keys)
    }

    fn commands_held(&self) -> bool {
        self.hold.held()
    }

    fn start_editor(&mut self, requested: Option<u64>) -> std::result::Result<u64, &'static str> {
        self.poll();
        let context = self.context();
        if context.editor == 0 || requested.is_some_and(|editor| editor != context.editor) {
            return Err("can't type here: focus a text field with the TalkType IBus engine active");
        }
        if context.secure != 0 {
            return Err("can't type here: password or PIN input");
        }
        Ok(context.editor)
    }

    fn begin(&mut self, editor: u64) -> u64 {
        self.recording = Some(editor);
        editor
    }

    fn lost_editor(&self) -> bool {
        self.recording.is_some() && self.focused() == 0
    }

    fn finish(&mut self) -> Result<()> {
        if let Some(editor) = self.recording.take() {
            let _ = self.preedit(editor, "");
        }
        self.owned = None;
        Ok(())
    }

    fn test_feed_without_mic(&self) -> bool {
        true
    }

    fn start_message(&self, _editor: u64) -> String {
        "dictation on, typing into the IBus input context".into()
    }
}
