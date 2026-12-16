//! Verified edits on Windows through UI Automation (plan §4.5, Windows row):
//! the focused element's RuntimeId plus the window identify the editor,
//! `TextPattern` reads back text around the caret, and erases select the exact
//! range through `TextPattern`, verify the selection, send `Delete`, and
//! re-read. Blind backspaces are never sent.
//!
//! All UIA COM calls run on a dedicated MTA worker thread so we never clash
//! with the caller's apartment (such as Tauri's STA main thread) and every call
//! has a bounded timeout against hung applications.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
    mpsc::{self, Receiver, Sender},
};
use std::thread::{self, JoinHandle, sleep};
use std::time::{Duration, Instant};

use talktype_core::commands::is_grapheme_boundary_in_window;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomationElement, IUIAutomationEventHandler,
    IUIAutomationEventHandler_Impl, IUIAutomationFocusChangedEventHandler,
    IUIAutomationFocusChangedEventHandler_Impl, IUIAutomationTextPattern, IUIAutomationTextRange,
    IUIAutomationValuePattern, SupportedTextSelection_None, TextPatternRangeEndpoint_End,
    TextPatternRangeEndpoint_Start, TextUnit_Character, TreeScope_Element, UIA_EVENT_ID,
    UIA_Text_TextChangedEventId, UIA_Text_TextSelectionChangedEventId, UIA_TextPatternId,
    UIA_ValuePatternId,
};
use windows_core::{Ref, Result as WinResult, implement};

/// The messages of plan §4.5.
pub const CHANGED: &str = "Can't erase here: the text changed";
pub const UNSUPPORTED: &str = talktype_engine::UNSUPPORTED;
/// An edit was sent and what happened to it is not known.
pub const UNCERTAIN: &str = "Can't tell whether it was erased: check the text";
pub const REINSERT_UNCERTAIN: &str = "Can't tell whether it was restored: check the text";

/// Per-call timeout to an application that may be busy or gone.
const CALL: Duration = Duration::from_millis(1500);
/// How long typed or edited text may take to appear in UIA.
const SETTLE: Duration = Duration::from_millis(1000);
/// Maximum single-character adjustments when locating the suffix range.
const MAX_ADJUST: i32 = 32;

/// What the keyboard hook reads of the focus: atomics, so the hook callback
/// takes no lock (Windows silently removes a low-level hook that is slow).
#[derive(Default)]
pub struct FocusSnapshot {
    /// The focus epoch's low 32 bits, then the focus token.
    focus: AtomicU64,
    /// Input that was not ours; added to the locked generation.
    external: AtomicU64,
}

impl FocusSnapshot {
    /// The focus token and epoch now.
    pub fn focus_at_key(&self) -> (u32, u64) {
        let packed = self.focus.load(Ordering::Acquire);
        (packed as u32, packed >> 32)
    }

    pub fn external_input(&self) {
        self.external.fetch_add(1, Ordering::AcqRel);
    }
}

/// Shared focus/event state updated by UIA event callbacks.
#[derive(Default)]
pub struct UiaShared {
    snapshot: Arc<FocusSnapshot>,
    /// Distinct UIA RuntimeIds seen so far, numbered from 1.
    // ponytail: grows by one entry per distinct focused control; bound it if a
    // session ever runs for days.
    elements: Vec<Vec<i32>>,
    focused: Option<usize>,
    focus_epoch: u64,
    /// Moves on every focus change and every external text/selection event.
    generation: u64,
    /// True while TalkType is actively typing, selecting, deleting, or undoing.
    in_our_op: bool,
    /// Text/selection events seen on the focused control. Informational only:
    /// Notepad delivers its events for our own typing 150 ms or more after we
    /// finish, so a timed filter is racy. Edits that weren't ours are caught
    /// by the exact before/after text hash re-read in `prepare_erase`.
    text_events: u64,
}

impl UiaShared {
    fn token_for(&mut self, runtime_id: Vec<i32>) -> u32 {
        let at = self
            .elements
            .iter()
            .position(|existing| *existing == runtime_id)
            .unwrap_or_else(|| {
                self.elements.push(runtime_id);
                self.elements.len() - 1
            });
        at as u32 + 1
    }

    pub fn focus_token(&self) -> u32 {
        self.focused.map_or(0, |at| at as u32 + 1)
    }

    /// Moves on every focus change, every external text/selection event and
    /// every key or click that was not ours.
    fn generation(&self) -> u64 {
        self.generation + self.snapshot.external.load(Ordering::Acquire)
    }

    fn focus_changed(&mut self) {
        self.focus_epoch += 1;
        let packed = (self.focus_epoch << 32) | u64::from(self.focus_token());
        self.snapshot.focus.store(packed, Ordering::Release);
        self.bump();
    }

    fn on_focus(&mut self, runtime_id: Vec<i32>) {
        let token = self.token_for(runtime_id);
        if std::env::var_os("TALKTYPE_DEBUG_UIA").is_some() {
            eprintln!(
                "uia: focus event token={token} same={}",
                self.focused == Some(token as usize - 1)
            );
        }
        self.focused = Some(token as usize - 1);
        self.focus_changed();
    }

    fn on_focus_refresh(&mut self, runtime_id: Option<Vec<i32>>) -> u32 {
        match runtime_id {
            Some(rid) => {
                let already = self
                    .focused
                    .is_some_and(|at| self.elements.get(at) == Some(&rid));
                let token = self.token_for(rid);
                self.focused = Some(token as usize - 1);
                if !already {
                    self.focus_changed();
                }
                token
            }
            None => {
                if self.focused.take().is_some() {
                    self.focus_changed();
                }
                0
            }
        }
    }

    fn on_text_event(&mut self) {
        if !self.in_our_op {
            self.text_events += 1;
        }
    }

    fn runtime_id_if_focused(&self, token: u32) -> Option<Vec<i32>> {
        let at = (token as usize).checked_sub(1)?;
        (self.focused == Some(at))
            .then(|| self.elements.get(at).cloned())
            .flatten()
    }

    fn set_in_op(&mut self, active: bool) {
        self.in_our_op = active;
    }

    fn bump(&mut self) {
        self.generation += 1;
    }
}

fn lock_shared(shared: &Mutex<UiaShared>) -> std::sync::MutexGuard<'_, UiaShared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

#[implement(IUIAutomationFocusChangedEventHandler)]
struct FocusHandler {
    shared: Arc<Mutex<UiaShared>>,
}

impl IUIAutomationFocusChangedEventHandler_Impl for FocusHandler_Impl {
    fn HandleFocusChangedEvent(&self, sender: Ref<'_, IUIAutomationElement>) -> WinResult<()> {
        let runtime_id = sender.as_ref().and_then(read_runtime_id);
        let mut shared = lock_shared(&self.shared);
        if let Some(rid) = runtime_id {
            shared.on_focus(rid);
        } else {
            shared.focused = None;
            shared.focus_changed();
        }
        Ok(())
    }
}

#[implement(IUIAutomationEventHandler)]
struct TextEventHandler {
    shared: Arc<Mutex<UiaShared>>,
}

impl IUIAutomationEventHandler_Impl for TextEventHandler_Impl {
    fn HandleAutomationEvent(
        &self,
        sender: Ref<'_, IUIAutomationElement>,
        _event_id: UIA_EVENT_ID,
    ) -> WinResult<()> {
        let runtime_id = sender.as_ref().and_then(read_runtime_id);
        let mut shared = lock_shared(&self.shared);
        let matches = runtime_id.is_none_or(|rid| {
            shared
                .focused
                .is_some_and(|at| shared.elements.get(at) == Some(&rid))
        });
        if matches {
            shared.on_text_event();
        }
        Ok(())
    }
}

/// Snapshot of a TextPattern control around a degenerate caret.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    before: String,
    before_hash: u64,
    before_len: usize,
    after: String,
    after_hash: u64,
    after_len: usize,
    has_selection: bool,
}

impl Snapshot {
    fn new(before: String, after: String, has_selection: bool) -> Self {
        let before = normalize_newlines(&before);
        let after = normalize_newlines(&after);
        Self {
            before_hash: hash64(&before),
            before_len: before.len(),
            before,
            after_hash: hash64(&after),
            after_len: after.len(),
            after,
            has_selection,
        }
    }
}

/// Where our verified text ends in the focused control.
#[derive(Clone, Debug)]
struct Owned {
    runtime_id: Vec<i32>,
    generation: u64,
    before_hash: u64,
    before_len: usize,
    after_hash: u64,
    after_len: usize,
    /// Number of normalized Unicode scalar values before the caret that are ours.
    chars: usize,
}

/// State saved before typing begins so `read_back` can prove continuity.
struct Typing {
    runtime_id: Vec<i32>,
    generation: u64,
    pre: Option<Snapshot>,
}

/// Result of inspecting the focused control before opening the mic.
#[derive(Clone, Copy, Debug)]
pub struct Preflight {
    pub token: u32,
    pub is_password: bool,
}

/// Verified erase ready for `VK_DELETE` to be sent.
pub struct PendingErase {
    owned: Owned,
    expected_before: String,
    expected_before_hash: u64,
    expected_chars: usize,
}

/// Verified undo ready for `SendInput` text reinsertion.
pub struct PendingReinsert {
    owned: Owned,
    expected_before: String,
    expected_before_hash: u64,
    inserted_chars: usize,
}

enum Req {
    Preflight(Sender<Result<Preflight, String>>),
    Refresh(Sender<u32>),
    Snapshot {
        runtime_id: Vec<i32>,
        editing: bool,
        reply: Sender<Result<Snapshot, String>>,
    },
    SelectAndVerify {
        runtime_id: Vec<i32>,
        before: Snapshot,
        expected_norm: String,
        reply: Sender<Result<(), String>>,
    },
    WaitForState {
        runtime_id: Vec<i32>,
        expected_before_hash: u64,
        expected_before_len: usize,
        expected_after_hash: u64,
        expected_after_len: usize,
        reply: Sender<Result<Snapshot, String>>,
    },
    Shutdown,
}

struct WatchedElement {
    runtime_id: Vec<i32>,
    element: IUIAutomationElement,
}

pub struct Uia {
    shared: Arc<Mutex<UiaShared>>,
    tx: Sender<Req>,
    thread: Option<JoinHandle<()>>,
    owned: Option<Owned>,
    typing: Option<Typing>,
}

impl Uia {
    pub fn connect() -> Result<Self, String> {
        let shared = Arc::new(Mutex::new(UiaShared::default()));
        let (tx, rx) = mpsc::channel::<Req>();
        let (init_tx, init_rx) = mpsc::channel::<Result<(), String>>();
        let worker_shared = shared.clone();
        let thread = thread::Builder::new()
            .name("talktype-uia".into())
            .spawn(move || worker_main(worker_shared, rx, init_tx))
            .map_err(|e| format!("cannot start UIA worker thread: {e}"))?;
        match init_rx.recv_timeout(CALL) {
            Ok(Ok(())) => Ok(Self {
                shared,
                tx,
                thread: Some(thread),
                owned: None,
                typing: None,
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err("UI Automation initialization timed out".into()),
        }
    }

    pub fn snapshot(&self) -> Arc<FocusSnapshot> {
        lock_shared(&self.shared).snapshot.clone()
    }

    pub fn focus(&self) -> u32 {
        lock_shared(&self.shared).focus_token()
    }

    /// Query focused element freshly and report whether it is a password box.
    pub fn preflight(&self) -> Result<Preflight, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(Req::Preflight(reply_tx))
            .map_err(|_| "UIA worker stopped".to_owned())?;
        reply_rx
            .recv_timeout(CALL)
            .map_err(|_| "UIA preflight timed out".to_owned())?
    }

    pub fn refresh(&self) -> u32 {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self.tx.send(Req::Refresh(reply_tx)).is_err() {
            return 0;
        }
        reply_rx.recv_timeout(CALL).unwrap_or(0)
    }

    /// Snapshot the focused control right before our typing (or Shift+Enter).
    pub fn begin(&mut self, token: u32) {
        let (runtime_id, generation) = {
            let mut state = lock_shared(&self.shared);
            let rid = state.runtime_id_if_focused(token);
            let generation = state.generation();
            state.set_in_op(true);
            (rid, generation)
        };
        let Some(runtime_id) = runtime_id else {
            self.typing = None;
            return;
        };
        let pre = self
            .request_snapshot(&runtime_id, false)
            .ok()
            .filter(|snap| !snap.has_selection);
        self.typing = Some(Typing {
            runtime_id,
            generation,
            pre,
        });
    }

    /// Called when typing failed before `read_back` will run.
    pub fn end_op(&mut self) {
        self.typing = None;
        self.owned = None;
        let mut state = lock_shared(&self.shared);
        state.set_in_op(false);
        state.bump();
    }

    /// After typing `typed`, verify it landed at the recorded caret and return
    /// the confirmed suffix of `ledger`.
    pub fn read_back(&mut self, token: u32, ledger: &str, typed: &str) -> String {
        let typing = self.typing.take();
        let prev_owned = self.owned.take();
        let focused = lock_shared(&self.shared).runtime_id_if_focused(token);
        let Some(Typing {
            runtime_id,
            generation,
            pre: Some(pre),
        }) = typing
        else {
            lock_shared(&self.shared).set_in_op(false);
            return String::new();
        };
        let typed_norm = normalize_newlines(typed);
        if typed_norm.is_empty() || focused.as_ref() != Some(&runtime_id) {
            lock_shared(&self.shared).set_in_op(false);
            return String::new();
        }
        let expected_before = format!("{}{}", pre.before, typed_norm);
        let expected_before_hash = hash64(&expected_before);
        let waited = self.request_wait_for_state(
            &runtime_id,
            expected_before_hash,
            expected_before.len(),
            pre.after_hash,
            pre.after_len,
        );
        let still_quiet = {
            let mut state = lock_shared(&self.shared);
            state.set_in_op(false);
            let ok = state.generation() == generation
                && state
                    .focused
                    .is_some_and(|at| state.elements.get(at) == Some(&runtime_id));
            if !ok || waited.is_err() {
                state.bump();
            }
            ok
        };
        if std::env::var_os("TALKTYPE_DEBUG_UIA").is_some() {
            eprintln!(
                "uia: read_back waited_ok={} still_quiet={still_quiet} typed_chars={}",
                waited.is_ok(),
                typed_norm.chars().count()
            );
        }
        let Ok(seen) = waited else {
            return String::new();
        };
        if !still_quiet {
            return String::new();
        }

        let ledger_norm = normalize_newlines(ledger);
        let common_chars = common_tail_chars(&ledger_norm, &seen.before);
        let typed_chars = typed_norm.chars().count();
        let chars = match prev_owned {
            Some(owned)
                if owned.runtime_id == runtime_id
                    && owned.generation == generation
                    && owned.before_hash == pre.before_hash
                    && owned.before_len == pre.before_len
                    && owned.after_hash == pre.after_hash
                    && owned.after_len == pre.after_len =>
            {
                common_chars.min(owned.chars + typed_chars)
            }
            _ => common_chars.min(typed_chars),
        };
        self.owned = Some(Owned {
            runtime_id,
            generation,
            before_hash: seen.before_hash,
            before_len: seen.before_len,
            after_hash: seen.after_hash,
            after_len: seen.after_len,
            chars,
        });
        tail_chars(ledger, chars)
    }

    /// Step 1 of verified erase: check TextPattern, ownership, grapheme bounds,
    /// select the exact suffix via `TextPattern`, and read back the selection to
    /// verify it matches `expected` byte-for-byte.
    pub fn prepare_erase(&mut self, token: u32, expected: &str) -> Result<PendingErase, String> {
        let runtime_id = lock_shared(&self.shared)
            .runtime_id_if_focused(token)
            .ok_or(CHANGED)?;
        let owned = self.owned.take();

        // Check field capability first so unsupported apps always get the
        // §4.5 "use the app's Undo" message even before any record check.
        let before = self.request_snapshot(&runtime_id, true)?;
        let Some(owned) = owned else {
            if std::env::var_os("TALKTYPE_DEBUG_UIA").is_some() {
                eprintln!("uia: no owned record");
            }
            return Err(CHANGED.into());
        };
        let expected_norm = normalize_newlines(expected);
        let expected_chars = expected_norm.chars().count();
        let generation_ok = {
            let state = lock_shared(&self.shared);
            state.generation() == owned.generation
                && state
                    .focused
                    .is_some_and(|at| state.elements.get(at) == Some(&runtime_id))
        };
        if std::env::var_os("TALKTYPE_DEBUG_UIA").is_some() {
            eprintln!(
                "uia: erase check gen_ok={generation_ok} rid_eq={} chars={}/{} sel={} bh={} bl={}/{} ah={} al={}/{} ends={}",
                owned.runtime_id == runtime_id,
                expected_chars,
                owned.chars,
                before.has_selection,
                before.before_hash == owned.before_hash,
                before.before_len,
                owned.before_len,
                before.after_hash == owned.after_hash,
                before.after_len,
                owned.after_len,
                before.before.ends_with(&expected_norm),
            );
        }
        if !generation_ok
            || owned.runtime_id != runtime_id
            || expected_norm.is_empty()
            || expected_chars > owned.chars
            || before.has_selection
            || before.before_hash != owned.before_hash
            || before.before_len != owned.before_len
            || before.after_hash != owned.after_hash
            || before.after_len != owned.after_len
            || !before.before.ends_with(&expected_norm)
        {
            lock_shared(&self.shared).bump();
            return Err(CHANGED.into());
        }

        let cut = before.before.len() - expected_norm.len();
        let context = [before.before.as_str(), before.after.as_str()].concat();
        if !is_grapheme_boundary_in_window(&context, false, cut)
            || !is_grapheme_boundary_in_window(&context, false, before.before.len())
        {
            lock_shared(&self.shared).bump();
            return Err(CHANGED.into());
        }

        // Select the exact range through TextPattern and verify the selection.
        let expected_before = before.before[..cut].to_owned();
        lock_shared(&self.shared).set_in_op(true);
        let selected = self.request_select_and_verify(&runtime_id, before, &expected_norm);
        if let Err(err) = selected {
            let mut state = lock_shared(&self.shared);
            state.set_in_op(false);
            state.bump();
            return Err(err);
        }

        // Re-check generation after Select() (FocusChanged always bumps it).
        let still_ok = {
            let state = lock_shared(&self.shared);
            state.generation() == owned.generation
                && state
                    .focused
                    .is_some_and(|at| state.elements.get(at) == Some(&runtime_id))
        };
        if !still_ok {
            let mut state = lock_shared(&self.shared);
            state.set_in_op(false);
            state.bump();
            return Err(CHANGED.into());
        }

        let expected_before_hash = hash64(&expected_before);
        Ok(PendingErase {
            owned,
            expected_before,
            expected_before_hash,
            expected_chars,
        })
    }

    pub fn erase_is_current(&self, token: u32, pending: &PendingErase) -> bool {
        let state = lock_shared(&self.shared);
        state.generation() == pending.owned.generation && state.focus_token() == token
    }

    /// Step 2 of verified erase: after `VK_DELETE` was sent, re-read via UIA
    /// until the document equals the exact post-erase state.
    pub fn confirm_erase(&mut self, pending: PendingErase) -> Result<(), String> {
        let waited = self.request_wait_for_state(
            &pending.owned.runtime_id,
            pending.expected_before_hash,
            pending.expected_before.len(),
            pending.owned.after_hash,
            pending.owned.after_len,
        );
        let still_ok = {
            let mut state = lock_shared(&self.shared);
            state.set_in_op(false);
            let ok = state.generation() == pending.owned.generation
                && state
                    .focused
                    .is_some_and(|at| state.elements.get(at) == Some(&pending.owned.runtime_id));
            if !ok || waited.is_err() {
                state.bump();
            }
            ok
        };
        let Ok(seen) = waited else {
            return Err(UNCERTAIN.into());
        };
        if !still_ok {
            return Err(UNCERTAIN.into());
        }
        self.owned = Some(Owned {
            before_hash: seen.before_hash,
            before_len: seen.before_len,
            after_hash: seen.after_hash,
            after_len: seen.after_len,
            chars: pending.owned.chars.saturating_sub(pending.expected_chars),
            ..pending.owned
        });
        Ok(())
    }

    /// Step 1 of verified undo (`Reinsert`): verify field and ownership match.
    pub fn prepare_reinsert(
        &mut self,
        token: u32,
        text: &str,
        after: &str,
    ) -> Result<PendingReinsert, String> {
        let runtime_id = lock_shared(&self.shared)
            .runtime_id_if_focused(token)
            .ok_or(CHANGED)?;
        let owned = self.owned.take();

        let now = self.request_snapshot(&runtime_id, true)?;
        let Some(owned) = owned else {
            return Err(CHANGED.into());
        };
        let after_norm = normalize_newlines(after);
        let text_norm = normalize_newlines(text);
        let generation_ok = {
            let state = lock_shared(&self.shared);
            state.generation() == owned.generation
                && state
                    .focused
                    .is_some_and(|at| state.elements.get(at) == Some(&runtime_id))
        };
        if !generation_ok
            || owned.runtime_id != runtime_id
            || now.has_selection
            || now.before_hash != owned.before_hash
            || now.before_len != owned.before_len
            || now.after_hash != owned.after_hash
            || now.after_len != owned.after_len
            || !now.before.ends_with(&after_norm)
        {
            lock_shared(&self.shared).bump();
            return Err(CHANGED.into());
        }

        lock_shared(&self.shared).set_in_op(true);
        let expected_before = format!("{}{}", now.before, text_norm);
        let expected_before_hash = hash64(&expected_before);
        Ok(PendingReinsert {
            owned,
            expected_before,
            expected_before_hash,
            inserted_chars: text_norm.chars().count(),
        })
    }

    pub fn reinsert_is_current(&self, token: u32, pending: &PendingReinsert) -> bool {
        let state = lock_shared(&self.shared);
        state.generation() == pending.owned.generation && state.focus_token() == token
    }

    /// Step 2 of verified undo: after `SendInput` typed `text`, confirm via UIA.
    pub fn confirm_reinsert(&mut self, pending: PendingReinsert) -> Result<(), String> {
        let waited = self.request_wait_for_state(
            &pending.owned.runtime_id,
            pending.expected_before_hash,
            pending.expected_before.len(),
            pending.owned.after_hash,
            pending.owned.after_len,
        );
        let still_ok = {
            let mut state = lock_shared(&self.shared);
            state.set_in_op(false);
            let ok = state.generation() == pending.owned.generation
                && state
                    .focused
                    .is_some_and(|at| state.elements.get(at) == Some(&pending.owned.runtime_id));
            if !ok || waited.is_err() {
                state.bump();
            }
            ok
        };
        let Ok(seen) = waited else {
            return Err(REINSERT_UNCERTAIN.into());
        };
        if !still_ok {
            return Err(REINSERT_UNCERTAIN.into());
        }
        self.owned = Some(Owned {
            before_hash: seen.before_hash,
            before_len: seen.before_len,
            after_hash: seen.after_hash,
            after_len: seen.after_len,
            chars: pending.owned.chars + pending.inserted_chars,
            ..pending.owned
        });
        Ok(())
    }

    fn request_snapshot(&self, runtime_id: &[i32], editing: bool) -> Result<Snapshot, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(Req::Snapshot {
                runtime_id: runtime_id.to_vec(),
                editing,
                reply: reply_tx,
            })
            .map_err(|_| UNSUPPORTED.to_owned())?;
        reply_rx
            .recv_timeout(CALL)
            .map_err(|_| "the application did not answer".to_owned())?
    }

    fn request_select_and_verify(
        &self,
        runtime_id: &[i32],
        before: Snapshot,
        expected_norm: &str,
    ) -> Result<(), String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(Req::SelectAndVerify {
                runtime_id: runtime_id.to_vec(),
                before,
                expected_norm: expected_norm.to_owned(),
                reply: reply_tx,
            })
            .map_err(|_| CHANGED.to_owned())?;
        reply_rx
            .recv_timeout(CALL)
            .map_err(|_| "the application did not answer".to_owned())?
    }

    fn request_wait_for_state(
        &self,
        runtime_id: &[i32],
        expected_before_hash: u64,
        expected_before_len: usize,
        expected_after_hash: u64,
        expected_after_len: usize,
    ) -> Result<Snapshot, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(Req::WaitForState {
                runtime_id: runtime_id.to_vec(),
                expected_before_hash,
                expected_before_len,
                expected_after_hash,
                expected_after_len,
                reply: reply_tx,
            })
            .map_err(|_| UNCERTAIN.to_owned())?;
        reply_rx
            .recv_timeout(SETTLE + CALL)
            .map_err(|_| UNCERTAIN.to_owned())?
    }
}

impl Drop for Uia {
    fn drop(&mut self) {
        let _ = self.tx.send(Req::Shutdown);
        if let Some(handle) = self.thread.take()
            && handle.is_finished()
        {
            let _ = handle.join();
        }
    }
}

fn worker_main(
    shared: Arc<Mutex<UiaShared>>,
    rx: Receiver<Req>,
    init_tx: Sender<Result<(), String>>,
) {
    // SAFETY: Initialize COM as MTA on our dedicated UIA worker thread.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let com_inited = hr.is_ok();

    let automation: IUIAutomation = match unsafe {
        CoCreateInstance::<_, IUIAutomation>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
            .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
    } {
        Ok(a) => a,
        Err(e) => {
            let _ = init_tx.send(Err(format!("CoCreateInstance(CUIAutomation): {e}")));
            if com_inited {
                unsafe { CoUninitialize() };
            }
            return;
        }
    };

    let focus_handler: IUIAutomationFocusChangedEventHandler = FocusHandler {
        shared: shared.clone(),
    }
    .into();
    let text_handler: IUIAutomationEventHandler = TextEventHandler {
        shared: shared.clone(),
    }
    .into();
    if let Err(e) = unsafe { automation.AddFocusChangedEventHandler(None, &focus_handler) } {
        let _ = init_tx.send(Err(format!("AddFocusChangedEventHandler: {e}")));
        drop(focus_handler);
        drop(text_handler);
        drop(automation);
        if com_inited {
            unsafe { CoUninitialize() };
        }
        return;
    }

    let mut watched: Option<WatchedElement> = None;
    refresh_focus(&automation, &shared, &text_handler, &mut watched);
    let _ = init_tx.send(Ok(()));

    while let Ok(req) = rx.recv() {
        match req {
            Req::Shutdown => break,
            Req::Refresh(reply) => {
                let token = refresh_focus(&automation, &shared, &text_handler, &mut watched);
                let _ = reply.send(token);
            }
            Req::Preflight(reply) => {
                let res = preflight_focused(&automation, &shared, &text_handler, &mut watched);
                let _ = reply.send(res);
            }
            Req::Snapshot {
                runtime_id,
                editing,
                reply,
            } => {
                let res = read_snapshot_for(&automation, &runtime_id, editing);
                let _ = reply.send(res);
            }
            Req::SelectAndVerify {
                runtime_id,
                before,
                expected_norm,
                reply,
            } => {
                let res = select_and_verify(&automation, &runtime_id, &before, &expected_norm);
                let _ = reply.send(res);
            }
            Req::WaitForState {
                runtime_id,
                expected_before_hash,
                expected_before_len,
                expected_after_hash,
                expected_after_len,
                reply,
            } => {
                let start = Instant::now();
                let res = loop {
                    if let Ok(snap) = read_snapshot_for(&automation, &runtime_id, false)
                        && !snap.has_selection
                        && snap.before_hash == expected_before_hash
                        && snap.before_len == expected_before_len
                        && snap.after_hash == expected_after_hash
                        && snap.after_len == expected_after_len
                    {
                        break Ok(snap);
                    }
                    if start.elapsed() > SETTLE {
                        break Err(CHANGED.to_owned());
                    }
                    sleep(Duration::from_millis(20));
                };
                let _ = reply.send(res);
            }
        }
    }

    unwatch(&automation, &text_handler, &mut watched);
    let _ = unsafe { automation.RemoveFocusChangedEventHandler(&focus_handler) };
    let _ = unsafe { automation.RemoveAllEventHandlers() };
    drop(focus_handler);
    drop(text_handler);
    drop(automation);
    if com_inited {
        unsafe { CoUninitialize() };
    }
}

fn unwatch(
    automation: &IUIAutomation,
    text_handler: &IUIAutomationEventHandler,
    watched: &mut Option<WatchedElement>,
) {
    if let Some(prev) = watched.take() {
        let _ = unsafe {
            automation.RemoveAutomationEventHandler(
                UIA_Text_TextChangedEventId,
                &prev.element,
                text_handler,
            )
        };
        let _ = unsafe {
            automation.RemoveAutomationEventHandler(
                UIA_Text_TextSelectionChangedEventId,
                &prev.element,
                text_handler,
            )
        };
    }
}

fn watch_element(
    automation: &IUIAutomation,
    text_handler: &IUIAutomationEventHandler,
    watched: &mut Option<WatchedElement>,
    runtime_id: &[i32],
    element: &IUIAutomationElement,
) {
    if watched
        .as_ref()
        .is_some_and(|w| w.runtime_id.as_slice() == runtime_id)
    {
        return;
    }
    unwatch(automation, text_handler, watched);
    let ok_text = unsafe {
        automation.AddAutomationEventHandler(
            UIA_Text_TextChangedEventId,
            element,
            TreeScope_Element,
            None,
            text_handler,
        )
    }
    .is_ok();
    let ok_sel = unsafe {
        automation.AddAutomationEventHandler(
            UIA_Text_TextSelectionChangedEventId,
            element,
            TreeScope_Element,
            None,
            text_handler,
        )
    }
    .is_ok();
    if ok_text || ok_sel {
        *watched = Some(WatchedElement {
            runtime_id: runtime_id.to_vec(),
            element: element.clone(),
        });
    }
}

fn refresh_focus(
    automation: &IUIAutomation,
    shared: &Mutex<UiaShared>,
    text_handler: &IUIAutomationEventHandler,
    watched: &mut Option<WatchedElement>,
) -> u32 {
    let elem = unsafe { automation.GetFocusedElement() }.ok();
    let rid = elem.as_ref().and_then(read_runtime_id);
    if let (Some(elem), Some(rid)) = (&elem, &rid) {
        watch_element(automation, text_handler, watched, rid, elem);
    }
    lock_shared(shared).on_focus_refresh(rid)
}

fn preflight_focused(
    automation: &IUIAutomation,
    shared: &Mutex<UiaShared>,
    text_handler: &IUIAutomationEventHandler,
    watched: &mut Option<WatchedElement>,
) -> Result<Preflight, String> {
    let elem = unsafe { automation.GetFocusedElement() }.map_err(|err| err.to_string())?;
    let is_password = unsafe { elem.CurrentIsPassword() }
        .map_err(|err| err.to_string())?
        .as_bool();
    let rid = read_runtime_id(&elem);
    if let Some(rid) = &rid {
        watch_element(automation, text_handler, watched, rid, &elem);
    }
    let token = lock_shared(shared).on_focus_refresh(rid);
    Ok(Preflight { token, is_password })
}

fn focused_text_pattern(
    automation: &IUIAutomation,
    expected_rid: &[i32],
    editing: bool,
) -> Result<(IUIAutomationElement, IUIAutomationTextPattern), String> {
    let elem = unsafe { automation.GetFocusedElement() }.map_err(|_| CHANGED.to_owned())?;
    let rid = read_runtime_id(&elem).ok_or_else(|| UNSUPPORTED.to_owned())?;
    if rid.as_slice() != expected_rid {
        return Err(CHANGED.to_owned());
    }
    if unsafe { elem.CurrentIsPassword() }.map_or(true, |b| b.as_bool()) {
        return Err(UNSUPPORTED.to_owned());
    }
    let pattern: IUIAutomationTextPattern = unsafe { elem.GetCurrentPatternAs(UIA_TextPatternId) }
        .map_err(|_| UNSUPPORTED.to_owned())?;
    if unsafe { pattern.SupportedTextSelection() }
        .map_or(true, |sel| sel == SupportedTextSelection_None)
    {
        return Err(UNSUPPORTED.to_owned());
    }
    if editing
        && let Ok(val) =
            unsafe { elem.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
        && unsafe { val.CurrentIsReadOnly() }.is_ok_and(|ro| ro.as_bool())
    {
        return Err(UNSUPPORTED.to_owned());
    }
    Ok((elem, pattern))
}

fn read_snapshot_for(
    automation: &IUIAutomation,
    expected_rid: &[i32],
    editing: bool,
) -> Result<Snapshot, String> {
    let (_elem, pattern) = focused_text_pattern(automation, expected_rid, editing)?;
    let sel = single_selection(&pattern)?;
    snapshot_at(&pattern, &sel)
}

fn snapshot_at(
    pattern: &IUIAutomationTextPattern,
    sel: &IUIAutomationTextRange,
) -> Result<Snapshot, String> {
    let has_selection = unsafe {
        sel.CompareEndpoints(
            TextPatternRangeEndpoint_Start,
            sel,
            TextPatternRangeEndpoint_End,
        )
    }
    .map_err(|_| UNSUPPORTED.to_owned())?
        != 0;
    let doc = unsafe { pattern.DocumentRange() }.map_err(|_| UNSUPPORTED.to_owned())?;

    let before_range = unsafe { doc.Clone() }.map_err(|_| UNSUPPORTED.to_owned())?;
    unsafe {
        before_range.MoveEndpointByRange(
            TextPatternRangeEndpoint_End,
            sel,
            TextPatternRangeEndpoint_Start,
        )
    }
    .map_err(|_| UNSUPPORTED.to_owned())?;
    let before = unsafe { before_range.GetText(-1) }
        .map_err(|_| UNSUPPORTED.to_owned())?
        .to_string();

    let after_range = unsafe { doc.Clone() }.map_err(|_| UNSUPPORTED.to_owned())?;
    unsafe {
        after_range.MoveEndpointByRange(
            TextPatternRangeEndpoint_Start,
            sel,
            TextPatternRangeEndpoint_End,
        )
    }
    .map_err(|_| UNSUPPORTED.to_owned())?;
    let after = unsafe { after_range.GetText(-1) }
        .map_err(|_| UNSUPPORTED.to_owned())?
        .to_string();

    Ok(Snapshot::new(before, after, has_selection))
}

fn select_and_verify(
    automation: &IUIAutomation,
    expected_rid: &[i32],
    before: &Snapshot,
    expected_norm: &str,
) -> Result<(), String> {
    let (_elem, pattern) = focused_text_pattern(automation, expected_rid, true)?;
    let caret = single_selection(&pattern)?;
    if snapshot_at(&pattern, &caret)? != *before {
        return Err(chg(line!()));
    }

    // Build the candidate suffix range ending at `caret`.
    let target = unsafe { caret.Clone() }.map_err(|_| chg(line!()))?;
    let initial_units =
        i32::try_from(expected_norm.encode_utf16().count()).map_err(|_| UNSUPPORTED)?;
    unsafe {
        target.MoveEndpointByUnit(
            TextPatternRangeEndpoint_Start,
            TextUnit_Character,
            -initial_units,
        )
    }
    .map_err(|_| chg(line!()))?;

    // Fine-tune Start to handle providers whose TextUnit_Character counts
    // UTF-16 code units vs code points vs CRLF pairs.
    let mut matched = false;
    for _ in 0..=MAX_ADJUST {
        let got = normalize_newlines(
            &unsafe { target.GetText(-1) }
                .map_err(|_| chg(line!()))?
                .to_string(),
        );
        if got == expected_norm {
            matched = true;
            break;
        }
        let step = if got.len() < expected_norm.len() {
            -1
        } else {
            1
        };
        let moved = unsafe {
            target.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, step)
        }
        .map_err(|_| chg(line!()))?;
        if moved == 0 {
            break;
        }
    }
    if !matched {
        return Err(chg(line!()));
    }
    let end_matches_caret = unsafe {
        target.CompareEndpoints(
            TextPatternRangeEndpoint_End,
            &caret,
            TextPatternRangeEndpoint_Start,
        )
    }
    .map_err(|_| chg(line!()))?
        == 0;
    if !end_matches_caret {
        return Err(chg(line!()));
    }

    // Select the range via TextPattern, then read back and verify the selection.
    unsafe { target.Select() }.map_err(|_| UNSUPPORTED.to_owned())?;
    let actual = single_selection(&pattern)?;
    let same_range = unsafe { actual.Compare(&target) }
        .map_err(|_| chg(line!()))?
        .as_bool();
    let actual_text = normalize_newlines(
        &unsafe { actual.GetText(-1) }
            .map_err(|_| chg(line!()))?
            .to_string(),
    );
    let selected = snapshot_at(&pattern, &actual)?;
    if !same_range
        || actual_text != expected_norm
        || !selected.has_selection
        || before.before.strip_suffix(expected_norm) != Some(selected.before.as_str())
        || before.after != selected.after
    {
        return Err(chg(line!()));
    }
    focused_text_pattern(automation, expected_rid, true)?;
    Ok(())
}

/// Diagnostic: with TALKTYPE_DEBUG_UIA set, say which UIA step refused.
fn chg(line: u32) -> String {
    if std::env::var_os("TALKTYPE_DEBUG_UIA").is_some() {
        eprintln!("uia: refused at uia.rs:{line}");
    }
    CHANGED.to_owned()
}

fn single_selection(pattern: &IUIAutomationTextPattern) -> Result<IUIAutomationTextRange, String> {
    let arr = unsafe { pattern.GetSelection() }.map_err(|_| UNSUPPORTED.to_owned())?;
    let len = unsafe { arr.Length() }.map_err(|_| UNSUPPORTED.to_owned())?;
    if len != 1 {
        return Err(CHANGED.to_owned());
    }
    unsafe { arr.GetElement(0) }.map_err(|_| UNSUPPORTED.to_owned())
}

fn read_runtime_id(elem: &IUIAutomationElement) -> Option<Vec<i32>> {
    // SAFETY: GetRuntimeId returns a caller-owned SAFEARRAY of VT_I4.
    let psa: *mut SAFEARRAY = unsafe { elem.GetRuntimeId() }.ok()?;
    if psa.is_null() {
        return None;
    }
    let out = (|| -> Option<Vec<i32>> {
        let (dims, elem_size) = unsafe { ((*psa).cDims, (*psa).cbElements) };
        if dims != 1 || elem_size as usize != std::mem::size_of::<i32>() {
            return None;
        }
        let lo = unsafe { SafeArrayGetLBound(psa, 1) }.ok()?;
        let hi = unsafe { SafeArrayGetUBound(psa, 1) }.ok()?;
        if hi < lo {
            return None;
        }
        let len = usize::try_from(i64::from(hi) - i64::from(lo) + 1).ok()?;
        if len == 0 || len > 1024 {
            return None;
        }
        let mut ptr = std::ptr::null_mut();
        unsafe { SafeArrayAccessData(psa, &mut ptr) }.ok()?;
        let data = ptr as *const i32;
        let rid = if !data.is_null() && data.is_aligned() {
            let slice = unsafe { std::slice::from_raw_parts(data, len) };
            Some(slice.to_vec())
        } else {
            None
        };
        let _ = unsafe { SafeArrayUnaccessData(psa) };
        rid
    })();
    let _ = unsafe { SafeArrayDestroy(psa) };
    out.filter(|v| !v.is_empty())
}

pub(crate) fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn hash64(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn common_tail_chars(ledger: &str, seen: &str) -> usize {
    ledger
        .chars()
        .rev()
        .zip(seen.chars().rev())
        .take_while(|(a, b)| a == b)
        .count()
}

fn tail_chars(text: &str, count: usize) -> String {
    let total = text.chars().count();
    text.chars().skip(total.saturating_sub(count)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_windows_line_endings_and_computes_common_tail() {
        assert_eq!(normalize_newlines("a\r\nb\rc\n"), "a\nb\nc\n");
        assert_eq!(common_tail_chars("Hello world", "xx Hello world"), 11);
        assert_eq!(common_tail_chars("Hello world", "Hello worle"), 0);
        assert_eq!(tail_chars("Hello world", 5), "world");
        assert_eq!(tail_chars("আমি ব্যবহার", 7), "ব্যবহার");
    }

    #[test]
    fn focus_changes_bump_generation_text_events_do_not() {
        let mut shared = UiaShared::default();
        assert_eq!(shared.focus_token(), 0);
        shared.on_focus(vec![42, 100, 1]);
        let g1 = shared.generation();
        assert_eq!(shared.focus_token(), 1);
        assert_eq!(shared.runtime_id_if_focused(1), Some(vec![42, 100, 1]));

        // Focus change ALWAYS bumps generation even during an op.
        shared.on_focus(vec![42, 100, 2]);
        assert!(shared.generation() > g1);
        assert_eq!(shared.focus_token(), 2);
        assert_eq!(shared.runtime_id_if_focused(1), None);

        // Text events are informational; content hashes are the authority.
        let g2 = shared.generation();
        shared.on_text_event();
        assert_eq!(shared.generation(), g2);
        assert_eq!(shared.text_events, 1);
    }
}
