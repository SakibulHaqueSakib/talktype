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
use std::sync::{
    Arc, Mutex, OnceLock,
    mpsc::{self, Receiver, Sender},
};
use std::thread::{self, JoinHandle, sleep};
use std::time::{Duration, Instant};

use talktype_core::{Key, TextOpKind};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_ELEVATION_TYPE,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenElevationType, TokenElevationTypeFull,
    TokenIntegrityLevel, TokenUIAccess,
};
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
    GetWindowThreadProcessId, KBDLLHOOKSTRUCT, MSG, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN,
};

use crate::uia::{self, Uia, UiaShared};
use crate::{Hotkey, KeyEvent, Result, Route};

const HOTKEY_TOGGLE_ID: i32 = 1;
const HOTKEY_LANG_ID: i32 = 2;
/// Tag placed in `KEYBDINPUT.dwExtraInfo` on TalkType's own synthetic input so
/// `WH_KEYBOARD_LL` ignores our own typing/Delete/Shift+Enter while still seeing
/// real user input and test-harness `SendInput` events.
const TALKTYPE_EXTRA_INFO: usize = 0x5454_5950;
/// How long typing waits for the user to release Ctrl, Shift, Alt, Win, or Space.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
const SECURITY_MANDATORY_MEDIUM_RID: u32 = 0x2000;

/// Right Ctrl hold state, mirroring X11's `CommandKey`.
#[derive(Debug, Default)]
struct CommandKey {
    down: bool,
    used: bool,
    /// When `GetAsyncKeyState` first disagreed with `down` (handles brief
    /// scheduling lag between hardware key-up and the `WH_KEYBOARD_LL` callback).
    missing_since: Option<Instant>,
}

/// How long `GetAsyncKeyState` must report Right Ctrl up without a hook
/// release before treating the release as lost (e.g. released in an admin app).
const RECONCILE_GRACE: Duration = Duration::from_millis(80);

impl CommandKey {
    fn pressed(&mut self, command: bool, at: Instant, editor: u64) -> Option<KeyEvent> {
        if !command {
            self.used |= self.down;
            return None;
        }
        if self.down {
            // Key repeat while Right Ctrl is already held.
            return None;
        }
        *self = Self {
            down: true,
            used: false,
            missing_since: None,
        };
        Some(KeyEvent::CmdDown(at, editor))
    }

    fn clicked(&mut self) {
        self.used |= self.down;
    }

    fn released(&mut self, at: Instant, editor: u64) -> Option<KeyEvent> {
        let used = self.used;
        self.missing_since = None;
        std::mem::take(&mut self.down).then_some(KeyEvent::CmdUp { used, at, editor })
    }

    fn reconcile(&mut self, held: bool, now: Instant) -> Option<KeyEvent> {
        if !self.down || held {
            self.missing_since = None;
            return None;
        }
        match self.missing_since {
            None => {
                self.missing_since = Some(now);
                None
            }
            Some(since) if now.saturating_duration_since(since) >= RECONCILE_GRACE => {
                self.down = false;
                self.missing_since = None;
                Some(KeyEvent::CmdCancel)
            }
            Some(_) => None,
        }
    }
}

struct HookContext {
    tx: Sender<KeyEvent>,
    uia: Option<Arc<Mutex<UiaShared>>>,
    command: CommandKey,
    command_focus: Option<(u64, u32)>,
}

impl HookContext {
    fn external_input(&self) {
        if let Some(uia) = &self.uia {
            uia.lock()
                .unwrap_or_else(|e| e.into_inner())
                .external_input();
        }
    }
}

static HOOK_CTX: OnceLock<Mutex<Option<HookContext>>> = OnceLock::new();

fn hook_ctx() -> &'static Mutex<Option<HookContext>> {
    HOOK_CTX.get_or_init(|| Mutex::new(None))
}

/// SAFETY: Win32 `WH_KEYBOARD_LL` callback invoked on our dedicated hook thread.
/// Reads Win32 focus and the in-memory UIA focus stamp without cross-process COM.
unsafe extern "system" fn keyboard_proc(n_code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
    if n_code >= 0 && l_param.0 != 0 {
        let kb = unsafe { *(l_param.0 as *const KBDLLHOOKSTRUCT) };
        if kb.dwExtraInfo != TALKTYPE_EXTRA_INFO {
            let msg = w_param.0 as u32;
            let is_down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
            let is_up = matches!(msg, WM_KEYUP | WM_SYSKEYUP);
            if is_down || is_up {
                let is_rctrl = kb.vkCode == u32::from(VK_RCONTROL.0);
                let at = Instant::now();
                if let Ok(mut guard) = hook_ctx().lock()
                    && let Some(ctx) = guard.as_mut()
                {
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
                    let (editor, focus) = if is_rctrl {
                        let (token, epoch) = ctx.uia.as_ref().map_or((0, 0), |u| {
                            u.lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .focus_at_key()
                        });
                        (
                            encode_editor(foreground_hwnd_u32(), token),
                            (epoch, native_focus()),
                        )
                    } else {
                        (0, (0, 0))
                    };
                    let event = if is_down {
                        let event = ctx.command.pressed(is_rctrl, at, editor);
                        if event.is_some() {
                            ctx.command_focus = Some(focus);
                        }
                        event
                    } else if is_rctrl {
                        let editor = if ctx.command_focus.take() == Some(focus) {
                            editor
                        } else {
                            0
                        };
                        ctx.command.released(at, editor)
                    } else {
                        None
                    };
                    if let Some(ev) = event {
                        let _ = ctx.tx.send(ev);
                    }
                }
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
        ) && let Ok(mut guard) = hook_ctx().lock()
            && let Some(ctx) = guard.as_mut()
        {
            ctx.command.clicked();
            ctx.external_input();
        }
    }
    unsafe { CallNextHookEx(None, n_code, w_param, l_param) }
}

struct HookThread {
    tid: u32,
    rx: Receiver<KeyEvent>,
    handle: Option<JoinHandle<()>>,
}

impl HookThread {
    fn start(language_hotkey: bool, uia: Option<Arc<Mutex<UiaShared>>>) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<u32, String>>();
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

                *hook_ctx().lock().unwrap_or_else(|e| e.into_inner()) = Some(HookContext {
                    tx: tx.clone(),
                    uia,
                    command: CommandKey::default(),
                    command_focus: None,
                });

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

                if kb_hook.is_some() && mouse_hook.is_some() {
                    let _ = ready_tx.send(Ok(tid));
                    let mut msg = MSG::default();
                    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                        if msg.message == WM_HOTKEY {
                            match msg.wParam.0 as i32 {
                                HOTKEY_TOGGLE_ID => {
                                    let _ =
                                        tx.send(KeyEvent::Hotkey(Hotkey::Toggle, Instant::now()));
                                }
                                HOTKEY_LANG_ID => {
                                    let _ = tx.send(KeyEvent::Hotkey(
                                        Hotkey::NextLanguage,
                                        Instant::now(),
                                    ));
                                }
                                _ => {}
                            }
                        }
                    }
                } else {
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
                rx,
                handle: Some(handle),
            }),
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(e.into())
            }
            Err(_) => Err("Windows hotkey thread timed out during startup".into()),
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
        let uia_shared = uia.as_ref().map(Uia::shared);
        let hooks = HookThread::start(language_hotkey, uia_shared)?;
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

    fn drain_keys(&mut self) -> Vec<KeyEvent> {
        let mut keys = Vec::new();
        while let Ok(ev) = self._hooks.rx.try_recv() {
            keys.push(ev);
        }
        // Reconcile Right Ctrl if its release was missed (e.g. elevated window).
        let held = is_vk_down(VK_RCONTROL);
        while let Ok(ev) = self._hooks.rx.try_recv() {
            keys.push(ev);
        }
        if let Ok(mut guard) = hook_ctx().lock()
            && let Some(ctx) = guard.as_mut()
            && let Some(cancel) = ctx.command.reconcile(held, Instant::now())
        {
            keys.push(cancel);
        }
        if keys.iter().any(|k| matches!(k, KeyEvent::Hotkey(..))) {
            let _ = wait_released();
        }
        keys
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
        Ok(self.drain_keys())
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
    fn command_key_tracks_shortcuts_clicks_and_lost_releases() {
        let at = Instant::now();
        let mut key = CommandKey::default();
        assert_eq!(key.pressed(false, at, 0), None);
        key.clicked();
        assert_eq!(key.released(at, 0), None);

        assert_eq!(key.pressed(true, at, 99), Some(KeyEvent::CmdDown(at, 99)));
        assert_eq!(key.pressed(true, at, 99), None); // key repeat
        assert_eq!(
            key.released(at, 99),
            Some(KeyEvent::CmdUp {
                used: false,
                at,
                editor: 99,
            })
        );

        // Ctrl+C and Ctrl+click mark `used = true`.
        key.pressed(true, at, 5);
        key.pressed(false, at, 0);
        assert_eq!(
            key.released(at, 5),
            Some(KeyEvent::CmdUp {
                used: true,
                at,
                editor: 5,
            })
        );

        key.pressed(true, at, 5);
        key.clicked();
        assert_eq!(
            key.released(at, 5),
            Some(KeyEvent::CmdUp {
                used: true,
                at,
                editor: 5,
            })
        );

        // Lost release reconciles to CmdCancel once after grace period.
        key.pressed(true, at, 5);
        assert_eq!(key.reconcile(true, at), None);
        assert_eq!(key.reconcile(false, at), None);
        assert_eq!(
            key.reconcile(false, at + RECONCILE_GRACE),
            Some(KeyEvent::CmdCancel)
        );
        assert_eq!(key.reconcile(false, at + RECONCILE_GRACE * 2), None);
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
