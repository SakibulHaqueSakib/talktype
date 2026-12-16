//! Windows desktop route (plan §3.5, §3.8, §4.5):
//! - Global hotkeys (`Ctrl+Shift+Space`, optionally `Ctrl+Shift+L`) via `RegisterHotKey`.
//! - Command key (`Right Ctrl` hold, press/release with shortcut detection) via
//!   `WH_KEYBOARD_LL` + `WH_MOUSE_LL`, recording the focused editor at key receipt.
//! - Preflight before opening the microphone: refuses elevated/UIPI-blocked targets
//!   and UI Automation `IsPassword` elements.
//! - Layout-independent typing via `SendInput` with `KEYEVENTF_UNICODE`, treating any
//!   short `SendInput` return count as a partial delivery failure (§3.1, §3.5).
//! - Verified erase and undo via UI Automation `TextPattern` (`uia.rs`).

use std::collections::HashMap;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, TryLockError, mpsc};
use std::thread::{self, JoinHandle, sleep};
use std::time::{Duration, Instant};

use talktype_core::{Key, TextOpKind};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_ELEVATION_TYPE,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenElevationType, TokenElevationTypeFull,
    TokenIntegrityLevel, TokenUIAccess,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
    SendInput, UnregisterHotKey, VIRTUAL_KEY, VK_CONTROL, VK_DELETE, VK_LCONTROL, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RETURN, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
    VK_SPACE, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo, GetMessageW,
    GetWindowThreadProcessId, KBDLLHOOKSTRUCT, KillTimer, MSG, PostThreadMessageW, SetTimer,
    SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_HOTKEY, WM_KEYDOWN,
    WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEWHEEL, WM_QUIT,
    WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WM_XBUTTONDOWN,
};

use crate::hookbatch::{BEAT_MAX, CAP, KeyQueue, SETTLE, paired_lag};
use crate::uia::{self, FocusSnapshot, Uia};
use crate::{Hotkey, KeyBatch, KeyEvent, Result, Route};

const HOTKEY_TOGGLE_ID: i32 = 1;
const HOTKEY_LANG_ID: i32 = 2;
/// Tag placed in `KEYBDINPUT.dwExtraInfo` on TalkType's own synthetic input so
/// `WH_KEYBOARD_LL` ignores our own typing/Delete/Shift+Enter while still seeing
/// real user input and test-harness `SendInput` events.
const TALKTYPE_EXTRA_INFO: usize = 0x5454_5950;
/// How long typing waits for the user to release Ctrl, Shift, Alt, Win, or Space.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
const SECURITY_MANDATORY_MEDIUM_RID: u32 = 0x2000;

/// Everything the hook callbacks and the capture thread share. Edges are stamped,
/// queued, and drained while holding this lock (see `hookbatch`).
struct HookContext {
    focus: Option<Arc<FocusSnapshot>>,
    queue: KeyQueue,
    command_focus: Option<(u64, u32)>,
}

impl HookContext {
    fn external_input(&self) {
        if let Some(focus) = &self.focus {
            focus.external_input();
        }
    }
}

static HOOK_CTX: OnceLock<Mutex<Option<HookContext>>> = OnceLock::new();
/// A hook callback could not publish what it saw. Taken by the next drain,
/// which treats it as an ordering fault.
static HOOK_MISSED: AtomicBool = AtomicBool::new(false);
/// How often a callback retries a busy lock. The lock is held for microseconds.
const HOOK_SPINS: u32 = 2_000;

fn hook_ctx() -> &'static Mutex<Option<HookContext>> {
    HOOK_CTX.get_or_init(|| Mutex::new(None))
}

/// Run `f` on the hook context from a hook callback. Never blocks past a short
/// spin and never panics: Windows silently removes a low-level hook that is
/// slow. A busy or poisoned lock is recorded for the next drain to fault on.
fn publish(f: impl FnOnce(&mut HookContext)) {
    for _ in 0..HOOK_SPINS {
        match hook_ctx().try_lock() {
            Ok(mut guard) => {
                if let Some(ctx) = guard.as_mut() {
                    f(ctx);
                }
                return;
            }
            Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
            Err(TryLockError::Poisoned(_)) => break,
        }
    }
    HOOK_MISSED.store(true, Ordering::Release);
}

/// SAFETY: Win32 `WH_KEYBOARD_LL` callback invoked on our dedicated hook thread.
/// Takes no UIA lock or COM call, waits on nothing, allocates nothing.
unsafe extern "system" fn keyboard_proc(n_code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
    if n_code >= 0 && l_param.0 != 0 {
        let kb = unsafe { *(l_param.0 as *const KBDLLHOOKSTRUCT) };
        if kb.dwExtraInfo != TALKTYPE_EXTRA_INFO {
            let msg = w_param.0 as u32;
            let is_down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
            let is_up = matches!(msg, WM_KEYUP | WM_SYSKEYUP);
            if is_down || is_up {
                let is_rctrl = kb.vkCode == u32::from(VK_RCONTROL.0);
                publish(|ctx| {
                    // Both clocks are read under the lock, close together, so a
                    // drain that has run has not missed an edge stamped earlier.
                    let before = Instant::now();
                    let tick = unsafe { GetTickCount() };
                    let at = Instant::now();
                    let lag = paired_lag(before, at, tick, kb.time);
                    if is_down
                        && !matches!(
                            VIRTUAL_KEY(kb.vkCode as u16),
                            VK_CONTROL
                                | VK_LCONTROL
                                | VK_RCONTROL
                                | VK_SHIFT
                                | VK_LSHIFT
                                | VK_RSHIFT
                                | VK_MENU
                                | VK_LMENU
                                | VK_RMENU
                                | VK_LWIN
                                | VK_RWIN
                        )
                    {
                        ctx.external_input();
                    }
                    if is_rctrl {
                        let (token, epoch) =
                            ctx.focus.as_ref().map_or((0, 0), |f| f.focus_at_key());
                        let mut editor = encode_editor(foreground_hwnd_u32(), token);
                        let focus = (epoch, native_focus());
                        if !is_down && ctx.command_focus.take() != Some(focus) {
                            editor = 0;
                        }
                        if ctx.queue.command_edge(at, lag, is_down, editor) && is_down {
                            ctx.command_focus = Some(focus);
                        }
                    } else if is_down {
                        ctx.queue.other_key();
                    }
                });
            }
        }
    }
    unsafe { CallNextHookEx(None, n_code, w_param, l_param) }
}

/// SAFETY: Win32 `WH_MOUSE_LL` callback. Marks Right Ctrl as a shortcut on any
/// mouse click while Right Ctrl is held.
unsafe extern "system" fn mouse_proc(n_code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
    if n_code >= 0 {
        let msg = w_param.0 as u32;
        if matches!(
            msg,
            WM_LBUTTONDOWN
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
                | WM_XBUTTONDOWN
                | WM_MOUSEWHEEL
                | WM_MOUSEHWHEEL
        ) {
            publish(|ctx| {
                ctx.queue.click();
                ctx.external_input();
            });
        }
    }
    unsafe { CallNextHookEx(None, n_code, w_param, l_param) }
}

struct HookThread {
    tid: u32,
    handle: Option<JoinHandle<()>>,
}

impl HookThread {
    fn start(language_hotkey: bool, focus: Option<Arc<FocusSnapshot>>) -> Result<Self> {
        let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<u32, String>>();
        // Set by `start` when it gives up waiting. The thread reports ready
        // only while holding this lock, so a late start either is seen by the
        // final check below or sees the flag and releases the hotkeys itself,
        // instead of keeping them registered for nobody.
        let abandoned = Arc::new(Mutex::new(false));
        let gave_up = Arc::clone(&abandoned);
        let handle = thread::Builder::new()
            .name("talktype-win-hooks".into())
            .spawn(move || {
                let tid = unsafe { GetCurrentThreadId() };
                let mods = MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT;
                if let Err(e) =
                    unsafe { RegisterHotKey(None, HOTKEY_TOGGLE_ID, mods, u32::from(VK_SPACE.0)) }
                {
                    let _ = ready_tx.send(Err(format!(
                        "cannot register Ctrl+Shift+Space (already taken?): {e}"
                    )));
                    return;
                }
                let lang_registered = if language_hotkey {
                    match unsafe { RegisterHotKey(None, HOTKEY_LANG_ID, mods, u32::from(b'L')) } {
                        Ok(()) => true,
                        Err(e) => {
                            let _ = unsafe { UnregisterHotKey(None, HOTKEY_TOGGLE_ID) };
                            let _ = ready_tx.send(Err(format!(
                                "cannot register Ctrl+Shift+L (already taken?): {e}"
                            )));
                            return;
                        }
                    }
                } else {
                    false
                };

                let ctx = HookContext {
                    focus,
                    queue: KeyQueue::new(Instant::now()),
                    command_focus: None,
                };
                *hook_ctx().lock().unwrap_or_else(|e| e.into_inner()) = Some(ctx);

                let (kb_hook, kb_err) = match unsafe {
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0)
                } {
                    Ok(h) => (Some(h), None),
                    Err(e) => (None, Some(e)),
                };
                let (mouse_hook, mouse_err) = match unsafe {
                    SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), None, 0)
                } {
                    Ok(h) => (Some(h), None),
                    Err(e) => (None, Some(e)),
                };

                let reported = kb_hook.is_some()
                    && mouse_hook.is_some()
                    && {
                        let gave_up = gave_up.lock().unwrap_or_else(|e| e.into_inner());
                        !*gave_up && ready_tx.send(Ok(tid)).is_ok()
                    };
                if reported {
                    // A timer message is handled only after every hook call
                    // already sent to this thread, so each one tells the queue
                    // that nothing older is still waiting here.
                    let timer = unsafe { SetTimer(None, 0, 10, None) };
                    let mut msg = MSG::default();
                    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                        if msg.message == WM_TIMER {
                            let at = Instant::now();
                            if let Ok(mut guard) = hook_ctx().lock()
                                && let Some(ctx) = guard.as_mut()
                            {
                                ctx.queue.beat(at);
                            }
                        } else if msg.message == WM_HOTKEY {
                            let hotkey = match msg.wParam.0 as i32 {
                                HOTKEY_TOGGLE_ID => Hotkey::Toggle,
                                HOTKEY_LANG_ID => Hotkey::NextLanguage,
                                _ => continue,
                            };
                            if let Ok(mut guard) = hook_ctx().lock()
                                && let Some(ctx) = guard.as_mut()
                            {
                                ctx.queue.hotkey(hotkey, Instant::now());
                            }
                        }
                    }
                    if timer != 0 {
                        let _ = unsafe { KillTimer(None, timer) };
                    }
                } else if kb_hook.is_none() || mouse_hook.is_none() {
                    let detail = kb_err
                        .or(mouse_err)
                        .map_or_else(|| "unknown error".into(), |e| e.to_string());
                    let _ = ready_tx.send(Err(format!(
                        "cannot install Windows input hooks: {detail}"
                    )));
                }

                if let Some(h) = mouse_hook {
                    let _ = unsafe { UnhookWindowsHookEx(h) };
                }
                if let Some(h) = kb_hook {
                    let _ = unsafe { UnhookWindowsHookEx(h) };
                }
                *hook_ctx().lock().unwrap_or_else(|e| e.into_inner()) = None;
                if lang_registered {
                    let _ = unsafe { UnregisterHotKey(None, HOTKEY_LANG_ID) };
                }
                let _ = unsafe { UnregisterHotKey(None, HOTKEY_TOGGLE_ID) };
            })?;

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(tid)) => Ok(Self {
                tid,
                handle: Some(handle),
            }),
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(e.into())
            }
            Err(_) => {
                let mut gave_up = abandoned.lock().unwrap_or_else(|e| e.into_inner());
                match ready_rx.try_recv() {
                    Ok(Ok(tid)) => Ok(Self {
                        tid,
                        handle: Some(handle),
                    }),
                    Ok(Err(e)) => Err(e.into()),
                    Err(_) => {
                        *gave_up = true;
                        Err("Windows hotkey thread timed out during startup".into())
                    }
                }
            }
        }
    }
}

impl Drop for HookThread {
    fn drop(&mut self) {
        let _ = unsafe { PostThreadMessageW(self.tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Process privilege summary used to predict Windows UIPI `SendInput` blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProcessPrivilege {
    integrity_rid: u32,
    is_elevated: bool,
    ui_access: bool,
}

impl ProcessPrivilege {
    fn current() -> Self {
        let mut token = HANDLE::default();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
            return Self {
                integrity_rid: SECURITY_MANDATORY_MEDIUM_RID,
                is_elevated: false,
                ui_access: false,
            };
        }
        let privs = query_token_privilege(token);
        let _ = unsafe { CloseHandle(token) };
        privs
    }
}

fn is_blocked_by_uipi(self_priv: ProcessPrivilege, target: ProcessPrivilege) -> bool {
    target.integrity_rid > self_priv.integrity_rid
        || target.is_elevated
        || (target.ui_access && !self_priv.ui_access)
}

fn query_token_privilege(token: HANDLE) -> ProcessPrivilege {
    // Windows uses the default token type when UAC is disabled. Compare its
    // integrity level separately from explicit UAC elevation.
    let mut elevation = TOKEN_ELEVATION_TYPE::default();
    let mut needed = 0u32;
    let is_elevated = unsafe {
        GetTokenInformation(
            token,
            TokenElevationType,
            Some((&mut elevation as *mut TOKEN_ELEVATION_TYPE).cast()),
            size_of::<TOKEN_ELEVATION_TYPE>() as u32,
            &mut needed,
        )
    }
    .is_ok()
        && elevation == TokenElevationTypeFull;

    let mut ui_access_val = 0u32;
    let mut needed = 0u32;
    let ui_access = unsafe {
        GetTokenInformation(
            token,
            TokenUIAccess,
            Some((&mut ui_access_val as *mut u32).cast()),
            size_of::<u32>() as u32,
            &mut needed,
        )
    }
    .is_ok()
        && ui_access_val != 0;

    let mut integrity_rid = SECURITY_MANDATORY_MEDIUM_RID;
    let mut len = 0u32;
    let _ = unsafe { GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut len) };
    if len as usize >= size_of::<TOKEN_MANDATORY_LABEL>() {
        let mut buf = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
        if unsafe {
            GetTokenInformation(
                token,
                TokenIntegrityLevel,
                Some(buf.as_mut_ptr().cast()),
                len,
                &mut len,
            )
        }
        .is_ok()
        {
            let label = unsafe { &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
            let sid = label.Label.Sid;
            if !sid.is_invalid() {
                let count_ptr = unsafe { GetSidSubAuthorityCount(sid) };
                if !count_ptr.is_null() {
                    let count = unsafe { *count_ptr };
                    if count > 0 {
                        let rid_ptr = unsafe { GetSidSubAuthority(sid, u32::from(count - 1)) };
                        if !rid_ptr.is_null() {
                            integrity_rid = unsafe { *rid_ptr };
                        }
                    }
                }
            }
        }
    }

    ProcessPrivilege {
        integrity_rid,
        is_elevated,
        ui_access,
    }
}

fn check_target_privilege(
    hwnd: HWND,
    self_priv: ProcessPrivilege,
) -> std::result::Result<(), &'static str> {
    const ELEVATED_MSG: &str = "can't type here: target window is running as administrator";
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return Err("can't type here: no focused window");
    }
    let proc = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(h) => h,
        Err(_) => {
            return if foreground_hwnd() != hwnd {
                Err("can't type here: no focused window")
            } else {
                Err(ELEVATED_MSG)
            };
        }
    };
    let mut token = HANDLE::default();
    let token_res = unsafe { OpenProcessToken(proc, TOKEN_QUERY, &mut token) };
    let _ = unsafe { CloseHandle(proc) };
    let Ok(()) = token_res else {
        return Err(ELEVATED_MSG);
    };
    let target_priv = query_token_privilege(token);
    let _ = unsafe { CloseHandle(token) };
    if is_blocked_by_uipi(self_priv, target_priv) {
        return Err(ELEVATED_MSG);
    }
    Ok(())
}

fn foreground_hwnd() -> HWND {
    unsafe { GetForegroundWindow() }
}

fn native_focus() -> u32 {
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(0, &mut gui) }.is_ok() {
        hwnd_to_u32(gui.hwndFocus)
    } else {
        0
    }
}

fn hwnd_to_u32(hwnd: HWND) -> u32 {
    hwnd.0 as usize as u32
}

fn hwnd_from_u32(raw: u32) -> HWND {
    HWND(raw as usize as *mut core::ffi::c_void)
}

fn foreground_hwnd_u32() -> u32 {
    hwnd_to_u32(foreground_hwnd())
}

pub(crate) fn encode_editor(hwnd: u32, uia_token: u32) -> u64 {
    u64::from(hwnd) | (u64::from(uia_token) << 32)
}

fn is_vk_down(vk: VIRTUAL_KEY) -> bool {
    (unsafe { GetAsyncKeyState(i32::from(vk.0)) } as u16 & 0x8000) != 0
}

fn wait_released() -> std::result::Result<(), String> {
    let start = Instant::now();
    loop {
        let held = [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_SPACE]
            .into_iter()
            .any(is_vk_down);
        if !held {
            return Ok(());
        }
        if start.elapsed() > RELEASE_TIMEOUT {
            return Err("a modifier key or Space is still held down".into());
        }
        sleep(Duration::from_millis(10));
    }
}

fn key_input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: TALKTYPE_EXTRA_INFO,
            },
        },
    }
}

/// Encode a single Unicode character into `SendInput` events using
/// `KEYEVENTF_UNICODE` (or `VK_RETURN`/`VK_TAB` for newline/tab).
fn encode_char_inputs(c: char) -> std::result::Result<Vec<INPUT>, String> {
    match c {
        '\n' => Ok(vec![
            key_input(VK_RETURN, 0, KEYBD_EVENT_FLAGS(0)),
            key_input(VK_RETURN, 0, KEYEVENTF_KEYUP),
        ]),
        '\t' => Ok(vec![
            key_input(VK_TAB, 0, KEYBD_EVENT_FLAGS(0)),
            key_input(VK_TAB, 0, KEYEVENTF_KEYUP),
        ]),
        c if c.is_control() => Err(format!("cannot type control character {c:?}")),
        c => {
            let mut buf = [0u16; 2];
            let units = c.encode_utf16(&mut buf);
            let mut inputs = Vec::with_capacity(units.len() * 2);
            for &unit in units.iter() {
                inputs.push(key_input(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE));
                inputs.push(key_input(
                    VIRTUAL_KEY(0),
                    unit,
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                ));
            }
            Ok(inputs)
        }
    }
}

fn check_send_count(sent: u32, expected: usize) -> std::result::Result<(), String> {
    if sent as usize == expected {
        Ok(())
    } else {
        Err(format!(
            "SendInput inserted {sent} of {expected} events (partial or blocked delivery)"
        ))
    }
}

fn send_unicode_text(
    hwnd: HWND,
    text: &str,
    still_focused: impl Fn() -> bool,
) -> std::result::Result<(), (usize, String)> {
    if text.is_empty() {
        return Ok(());
    }
    if hwnd.0.is_null() {
        return Err((0, "no focused window".into()));
    }
    wait_released().map_err(|e| (0, e))?;
    for (at, c) in text.char_indices() {
        wait_released().map_err(|e| (at, e))?;
        if foreground_hwnd() != hwnd || !still_focused() {
            return Err((at, "focus changed".into()));
        }
        let inputs = encode_char_inputs(c).map_err(|e| (at, e))?;
        let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
        check_send_count(sent, inputs.len()).map_err(|e| (at, e))?;
    }
    Ok(())
}

/// Result of attempting to send `VK_DELETE`: distinguishes a pre-dispatch abort
/// (nothing was sent) from a dispatched or partial send (outcome uncertain).
enum DeleteOutcome {
    Sent,
    NotSent,
    Uncertain,
}

fn send_delete(hwnd: HWND) -> DeleteOutcome {
    if [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_SPACE]
        .into_iter()
        .any(is_vk_down)
        || foreground_hwnd() != hwnd
    {
        return DeleteOutcome::NotSent;
    }
    let inputs = [
        key_input(VK_DELETE, 0, KEYBD_EVENT_FLAGS(0)),
        key_input(VK_DELETE, 0, KEYEVENTF_KEYUP),
    ];
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    if sent == 0 {
        DeleteOutcome::NotSent
    } else if sent as usize == inputs.len() {
        DeleteOutcome::Sent
    } else {
        DeleteOutcome::Uncertain
    }
}

fn send_shift_enter(hwnd: HWND) -> std::result::Result<(), String> {
    wait_released()?;
    if foreground_hwnd() != hwnd {
        return Err("focus changed".into());
    }
    let inputs = [
        key_input(VK_SHIFT, 0, KEYBD_EVENT_FLAGS(0)),
        key_input(VK_RETURN, 0, KEYBD_EVENT_FLAGS(0)),
        key_input(VK_RETURN, 0, KEYEVENTF_KEYUP),
        key_input(VK_SHIFT, 0, KEYEVENTF_KEYUP),
    ];
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    check_send_count(sent, inputs.len())
}

pub struct Windows {
    _hooks: HookThread,
    uia: Option<Uia>,
    uia_error: Option<String>,
    self_priv: ProcessPrivilege,
    /// Last text typed into each editor (for inter-utterance spacing).
    typed: HashMap<u64, String>,
}

impl Windows {
    pub fn connect(language_hotkey: bool) -> Result<Self> {
        let (uia, uia_error) = match Uia::connect() {
            Ok(uia) => (Some(uia), None),
            Err(err) => (None, Some(err)),
        };
        let hooks = HookThread::start(language_hotkey, uia.as_ref().map(Uia::snapshot))?;
        Ok(Self {
            _hooks: hooks,
            uia,
            uia_error,
            self_priv: ProcessPrivilege::current(),
            typed: HashMap::new(),
        })
    }

    pub fn uia_error(&self) -> Option<&str> {
        self.uia_error.as_deref()
    }

    fn editor(&self) -> u64 {
        let token = self.uia.as_ref().map_or(0, Uia::focus);
        encode_editor(foreground_hwnd_u32(), token)
    }

    /// What the hooks queued that is settled, with the physical Right Ctrl state
    /// read under the hook lock so no callback runs between the two. Hotkeys
    /// are delivered at once; modifier waits belong to typing and editing.
    fn drain_keys(&mut self) -> Result<KeyBatch> {
        // Allocated here so the drain does none under the lock.
        let events = Vec::with_capacity(CAP);
        let mut guard = hook_ctx()
            .lock()
            .map_err(|_| "Windows input hooks failed")?;
        let ctx = guard
            .as_mut()
            .ok_or("Windows input hooks are not running")?;
        let missed = HOOK_MISSED.swap(false, Ordering::AcqRel);
        Ok(ctx
            .queue
            .drain(Instant::now(), is_vk_down(VK_RCONTROL), missed, events))
    }
}

impl talktype_engine::Sink for Windows {
    fn focused(&self) -> u64 {
        self.editor()
    }

    fn type_text(&mut self, editor: u64, text: &str) -> std::result::Result<(), (usize, String)> {
        let hwnd = hwnd_from_u32(editor as u32);
        let token = (editor >> 32) as u32;
        wait_released().map_err(|err| (0, err))?;
        let uia = self
            .uia
            .as_mut()
            .ok_or_else(|| (0, "can't type here: accessibility check failed".into()))?;
        check_editor(hwnd, token, uia, self.self_priv).map_err(|err| (0, err.into()))?;
        uia.begin(token);
        let result = send_unicode_text(hwnd, text, || uia.focus() == token);
        let sent = match &result {
            Ok(()) => text,
            Err((bytes, _)) => &text[..*bytes],
        };
        if !sent.is_empty() {
            self.typed.insert(editor, sent.to_owned());
        }
        if result.is_err() {
            uia.end_op();
        }
        result
    }

    fn typed_before(&self, editor: u64) -> &str {
        self.typed.get(&editor).map_or("", String::as_str)
    }

    fn read_back(&mut self, editor: u64, ledger: &str, typed: &str) -> String {
        let token = (editor >> 32) as u32;
        self.uia
            .as_mut()
            .map_or_else(String::new, |uia| uia.read_back(token, ledger, typed))
    }

    fn edit(&mut self, editor: u64, op: &TextOpKind) -> std::result::Result<(), String> {
        let hwnd = hwnd_from_u32(editor as u32);
        let token = (editor >> 32) as u32;
        let Some(uia) = self.uia.as_mut() else {
            return Err(uia::UNSUPPORTED.into());
        };
        wait_released()?;
        check_editor(hwnd, token, uia, self.self_priv)?;
        match op {
            TextOpKind::Erase { expected, .. } => {
                let pending = uia.prepare_erase(token, expected)?;
                if !uia.erase_is_current(token, &pending) {
                    uia.end_op();
                    return Err(uia::CHANGED.into());
                }
                match send_delete(hwnd) {
                    DeleteOutcome::Sent => uia.confirm_erase(pending),
                    DeleteOutcome::NotSent => {
                        uia.end_op();
                        Err(uia::CHANGED.into())
                    }
                    DeleteOutcome::Uncertain => {
                        uia.end_op();
                        Err(uia::UNCERTAIN.into())
                    }
                }
            }
            TextOpKind::Reinsert { text, after } => {
                let pending = uia.prepare_reinsert(token, text, after)?;
                if !uia.reinsert_is_current(token, &pending) {
                    uia.end_op();
                    return Err(uia::CHANGED.into());
                }
                match send_unicode_text(hwnd, text, || uia.reinsert_is_current(token, &pending)) {
                    Ok(()) => uia.confirm_reinsert(pending),
                    Err(_) => {
                        uia.end_op();
                        Err(uia::REINSERT_UNCERTAIN.into())
                    }
                }
            }
            TextOpKind::Key(Key::ShiftEnter) => {
                uia.begin(token);
                let res = if uia.focus() == token {
                    send_shift_enter(hwnd)
                } else {
                    Err(uia::CHANGED.into())
                };
                if res.is_err() {
                    uia.end_op();
                }
                res
            }
            _ => Err("not an edit".into()),
        }
    }
}

impl Route for Windows {
    fn keys(&mut self) -> Result<Vec<KeyEvent>> {
        Ok(self.drain_keys()?.events)
    }

    fn key_batch(&mut self) -> Result<KeyBatch> {
        self.drain_keys()
    }

    /// Edges are certified a little behind the present, and behind the hook
    /// thread's heartbeat (see `hookbatch`), so a stop waits that long after its
    /// cut before the final batch.
    fn settle(&mut self, cut: Option<Instant>) -> Option<Instant> {
        let cut = cut.unwrap_or_else(Instant::now);
        sleep((cut + SETTLE + BEAT_MAX).saturating_duration_since(Instant::now()));
        Some(cut)
    }

    fn start_editor(&mut self, _requested: Option<u64>) -> std::result::Result<u64, &'static str> {
        let hwnd = foreground_hwnd();
        if hwnd.0.is_null() {
            return Err("can't type here: no focused window");
        }
        check_target_privilege(hwnd, self.self_priv)?;
        let uia = self
            .uia
            .as_ref()
            .ok_or("can't type here: accessibility check failed")?;
        let token = checked_focus(hwnd, uia)?;
        Ok(encode_editor(hwnd_to_u32(hwnd), token))
    }

    fn begin(&mut self, _editor: u64) -> u64 {
        if let Some(uia) = &self.uia {
            uia.refresh();
        }
        self.editor()
    }

    fn finish(&mut self) -> Result<()> {
        Ok(())
    }

    fn start_message(&self, editor: u64) -> String {
        let hwnd = editor as u32;
        format!("dictation on, typing into window {hwnd:#x}")
    }

    fn test_feed_without_mic(&self) -> bool {
        true
    }
}

/// Type `text` into the focused window and return (`talktype-dictate --type`).
pub fn type_once(text: &str) -> Result<()> {
    let hwnd = foreground_hwnd();
    if hwnd.0.is_null() {
        return Err("can't type here: no focused window".into());
    }
    check_target_privilege(hwnd, ProcessPrivilege::current())?;
    let uia = Uia::connect().map_err(|_| "can't type here: accessibility check failed")?;
    let token = checked_focus(hwnd, &uia)?;
    send_unicode_text(hwnd, text, || uia.focus() == token)
        .map_err(|(typed, reason)| format!("typed {typed} bytes, then: {reason}").into())
}

fn checked_focus(hwnd: HWND, uia: &Uia) -> std::result::Result<u32, &'static str> {
    let preflight = uia
        .preflight()
        .map_err(|_| "can't type here: accessibility check failed")?;
    if preflight.is_password {
        return Err("can't type here: password field");
    }
    if preflight.token == 0 || foreground_hwnd() != hwnd {
        return Err("can't type here: focus changed");
    }
    Ok(preflight.token)
}

fn check_editor(
    hwnd: HWND,
    token: u32,
    uia: &Uia,
    self_priv: ProcessPrivilege,
) -> std::result::Result<(), &'static str> {
    check_target_privilege(hwnd, self_priv)?;
    if checked_focus(hwnd, uia)? != token {
        return Err("can't type here: focus changed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uipi_blocks_elevated_higher_integrity_or_uiaccess_targets() {
        let medium = ProcessPrivilege {
            integrity_rid: 0x2000,
            is_elevated: false,
            ui_access: false,
        };
        let high = ProcessPrivilege {
            integrity_rid: 0x3000,
            is_elevated: true,
            ui_access: false,
        };
        let medium_uiaccess = ProcessPrivilege {
            integrity_rid: 0x2000,
            is_elevated: false,
            ui_access: true,
        };
        assert!(!is_blocked_by_uipi(medium, medium));
        assert!(is_blocked_by_uipi(medium, high));
        assert!(is_blocked_by_uipi(medium, medium_uiaccess));
        assert!(!is_blocked_by_uipi(high, medium));
        assert!(is_blocked_by_uipi(high, high));
        let high_without_uac = ProcessPrivilege {
            is_elevated: false,
            ..high
        };
        assert!(is_blocked_by_uipi(medium, high_without_uac));
        assert!(!is_blocked_by_uipi(high_without_uac, high_without_uac));
    }

    #[test]
    fn encodes_ascii_bmp_surrogate_and_control_characters() {
        let a = encode_char_inputs('A').unwrap();
        assert_eq!(a.len(), 2);
        unsafe {
            assert_eq!(a[0].Anonymous.ki.wScan, 'A' as u16);
            assert_eq!(a[0].Anonymous.ki.dwFlags, KEYEVENTF_UNICODE);
            assert_eq!(
                a[1].Anonymous.ki.dwFlags,
                KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
            );
            assert_eq!(a[0].Anonymous.ki.dwExtraInfo, TALKTYPE_EXTRA_INFO);
        }

        // Non-ASCII BMP (Bengali / Han) uses 2 KEYEVENTF_UNICODE events.
        let han = encode_char_inputs('中').unwrap();
        assert_eq!(han.len(), 2);
        unsafe {
            assert_eq!(han[0].Anonymous.ki.wScan, '中' as u16);
        }

        // Astral emoji encodes as surrogate pair: 4 events.
        let emoji = encode_char_inputs('😀').unwrap();
        assert_eq!(emoji.len(), 4);
        let mut expected = [0u16; 2];
        '😀'.encode_utf16(&mut expected);
        unsafe {
            assert_eq!(emoji[0].Anonymous.ki.wScan, expected[0]);
            assert_eq!(emoji[2].Anonymous.ki.wScan, expected[1]);
        }

        // Newline and tab use virtual keys; other control chars fail.
        assert_eq!(encode_char_inputs('\n').unwrap().len(), 2);
        assert_eq!(encode_char_inputs('\t').unwrap().len(), 2);
        assert!(encode_char_inputs('\u{7}').is_err());
    }

    #[test]
    fn partial_send_input_counts_as_failure() {
        assert!(check_send_count(2, 2).is_ok());
        assert!(check_send_count(1, 2).is_err());
        assert!(check_send_count(0, 2).is_err());
        assert!(check_send_count(2, 4).is_err());
    }

    #[test]
    fn editor_id_combines_window_and_uia_token() {
        let a = encode_editor(0x0001_0203, 1);
        let b = encode_editor(0x0001_0203, 2);
        let c = encode_editor(0x0004_0506, 1);
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_eq!(a as u32, 0x0001_0203);
        assert_eq!((a >> 32) as u32, 1);
    }
}
