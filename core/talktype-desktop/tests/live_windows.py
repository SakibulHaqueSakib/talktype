#!/usr/bin/env python3
"""Live Windows desktop check for talktype-dictate on GitHub Actions windows-latest.

Exercises:
1. Transcribe the repo's wake_clip.wav and send its output into Notepad via `--type`.
2. Direct `SendInput` (`--type`) with ASCII + multi-script Unicode + emoji into Notepad,
   read back via UI Automation (`uiautomation`).
3. Live `talktype-dictate --test-feed` in Notepad (and WordPad if installed):
   - Toggle dictation with real `Ctrl+Shift+Space` (`RegisterHotKey`);
   - Dictate a FLEURS English clip's transcript through the real `SendInput` path;
   - Read it back through UIA and check exact text;
   - Run "delete last word", "delete that", and "undo" via real `Right Ctrl` hold
     (`WH_KEYBOARD_LL`), verifying each via UIA;
   - Verify Right Ctrl + another key is treated as a shortcut (not a command);
   - Simulate a manual edit and verify the next erase is REFUSED with zero text deleted;
   - Stop and start dictation during a Right Ctrl hold: the release runs no command, and a
     clean hold works afterwards.
4. Password field refusal: opens a WinForms window with `UseSystemPasswordChar = true`
   (UIA `IsPassword == True`), focuses it, presses `Ctrl+Shift+Space`, and verifies
   `talktype-dictate` refuses BEFORE opening the mic (and `--type` also refuses).
"""
from __future__ import annotations

import ctypes
import os
import shutil
import subprocess
import sys
import tempfile
import time
from ctypes import wintypes
from pathlib import Path

import uiautomation as auto

ROOT = Path(__file__).resolve().parents[3]
BIN = Path(os.environ.get("TALKTYPE_BIN", ROOT / "core/target/release/talktype-dictate.exe"))
WAKE_WAV = ROOT / "core/talktype-engine/tests/data/wake_clip.wav"

# Real FLEURS en_us sentences (from models/cache/fleurs/en_us/references.tsv).
FLEURS_1 = (
    "However, due to the slow communication channels, "
    "styles in the west could lag behind by 25 to 30 year."
)
FLEURS_2 = "All nouns begin with a capital letter."

# Win32 SendInput structures (explicitly sized for 64-bit Windows).
INPUT_KEYBOARD = 1
KEYEVENTF_EXTENDEDKEY = 0x0001
KEYEVENTF_KEYUP = 0x0002
KEYEVENTF_UNICODE = 0x0004

VK_CONTROL = 0x11
VK_SHIFT = 0x10
VK_SPACE = 0x20
VK_RCONTROL = 0xA3
VK_HOME = 0x24
VK_END = 0x23
VK_LEFT = 0x25

ULONG_PTR = ctypes.c_uint64 if ctypes.sizeof(ctypes.c_void_p) == 8 else ctypes.c_uint32


class KEYBDINPUT(ctypes.Structure):
    _fields_ = [
        ("wVk", wintypes.WORD),
        ("wScan", wintypes.WORD),
        ("dwFlags", wintypes.DWORD),
        ("time", wintypes.DWORD),
        ("dwExtraInfo", ULONG_PTR),
    ]


class MOUSEINPUT(ctypes.Structure):
    _fields_ = [
        ("dx", wintypes.LONG),
        ("dy", wintypes.LONG),
        ("mouseData", wintypes.DWORD),
        ("dwFlags", wintypes.DWORD),
        ("time", wintypes.DWORD),
        ("dwExtraInfo", ULONG_PTR),
    ]


class HARDWAREINPUT(ctypes.Structure):
    _fields_ = [
        ("uMsg", wintypes.DWORD),
        ("wParamL", wintypes.WORD),
        ("wParamH", wintypes.WORD),
    ]


class _INPUT_UNION(ctypes.Union):
    _fields_ = [("ki", KEYBDINPUT), ("mi", MOUSEINPUT), ("hi", HARDWAREINPUT)]


class INPUT(ctypes.Structure):
    _fields_ = [("type", wintypes.DWORD), ("union", _INPUT_UNION)]


user32 = ctypes.WinDLL("user32", use_last_error=True)
user32.SendInput.argtypes = [wintypes.UINT, ctypes.POINTER(INPUT), ctypes.c_int]
user32.SendInput.restype = wintypes.UINT
user32.SetForegroundWindow.argtypes = [wintypes.HWND]
user32.SetForegroundWindow.restype = wintypes.BOOL
user32.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
user32.ShowWindow.restype = wintypes.BOOL
user32.GetForegroundWindow.argtypes = []
user32.GetForegroundWindow.restype = wintypes.HWND

passed = 0
failed = 0
skipped = 0
failures: list[str] = []


# Shorter than the 5 s modifier wait in typing: a toggle that waited for
# modifiers before delivery would miss this.
MODIFIER_WAIT_BEFORE = 2.5


def check(name: str, ok: bool, detail: str = "") -> None:
    global passed, failed
    if ok:
        passed += 1
        print(f"PASS {name}", flush=True)
    else:
        failed += 1
        failures.append(name)
        print(f"FAIL {name}" + (f"\n     {detail}" if detail else ""), flush=True)


def skip(name: str, reason: str) -> None:
    global skipped
    skipped += 1
    print(f"SKIP {name}: {reason}", flush=True)


def send_inputs(items: list[INPUT]) -> None:
    arr = (INPUT * len(items))(*items)
    sent = user32.SendInput(len(items), arr, ctypes.sizeof(INPUT))
    if sent != len(items):
        raise RuntimeError(f"SendInput sent {sent}/{len(items)} (err={ctypes.get_last_error()})")


def vk_input(vk: int, down: bool, extended: bool = False) -> INPUT:
    flags = 0 if down else KEYEVENTF_KEYUP
    if extended:
        flags |= KEYEVENTF_EXTENDEDKEY
    return INPUT(
        type=INPUT_KEYBOARD,
        union=_INPUT_UNION(ki=KEYBDINPUT(wVk=vk, wScan=0, dwFlags=flags, time=0, dwExtraInfo=0)),
    )


def send_hotkey_toggle() -> None:
    send_inputs([vk_input(VK_CONTROL, True), vk_input(VK_SHIFT, True), vk_input(VK_SPACE, True)])
    time.sleep(0.08)
    send_inputs([vk_input(VK_SPACE, False), vk_input(VK_SHIFT, False), vk_input(VK_CONTROL, False)])
    time.sleep(0.15)


def hold_right_ctrl(duration: float = 0.25, shortcut_vk: int | None = None) -> None:
    send_inputs([vk_input(VK_RCONTROL, True, extended=True)])
    time.sleep(duration / 2)
    if shortcut_vk is not None:
        send_inputs([vk_input(shortcut_vk, True), vk_input(shortcut_vk, False)])
        time.sleep(0.05)
    time.sleep(duration / 2)
    send_inputs([vk_input(VK_RCONTROL, False, extended=True)])
    time.sleep(0.15)


def send_manual_unicode(text: str) -> None:
    items = []
    for ch in text:
        raw = ch.encode("utf-16-le")
        for i in range(0, len(raw), 2):
            code = int.from_bytes(raw[i : i + 2], "little")
            items.append(
                INPUT(
                    type=INPUT_KEYBOARD,
                    union=_INPUT_UNION(
                        ki=KEYBDINPUT(wVk=0, wScan=code, dwFlags=KEYEVENTF_UNICODE, time=0, dwExtraInfo=0)
                    ),
                )
            )
            items.append(
                INPUT(
                    type=INPUT_KEYBOARD,
                    union=_INPUT_UNION(
                        ki=KEYBDINPUT(
                            wVk=0,
                            wScan=code,
                            dwFlags=KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                            time=0,
                            dwExtraInfo=0,
                        )
                    ),
                )
            )
    send_inputs(items)


def wait_until(cond, timeout: float = 10.0, step: float = 0.05) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if cond():
            return True
        time.sleep(step)
    return bool(cond())


def normalize(s: str) -> str:
    return s.replace("\r\n", "\n").replace("\r", "\n")


def read_uia_text(ctrl: auto.Control, strip_trailing_cr: bool = False) -> str:
    try:
        tp = ctrl.GetTextPattern()
        if tp is not None:
            txt = tp.DocumentRange.GetText(-1)
            if strip_trailing_cr and txt.endswith("\r"):
                txt = txt[:-1]
            return normalize(txt)
    except Exception:
        pass
    try:
        vp = ctrl.GetValuePattern()
        if vp is not None:
            return normalize(vp.Value)
    except Exception:
        pass
    raise RuntimeError(f"control {ctrl} exposes neither TextPattern nor ValuePattern")


def clear_editor_uia(ctrl: auto.Control) -> None:
    ctrl.SetFocus()
    time.sleep(0.1)
    send_inputs([vk_input(VK_CONTROL, True), vk_input(ord("A"), True), vk_input(ord("A"), False), vk_input(VK_CONTROL, False)])
    time.sleep(0.05)
    send_inputs([vk_input(0x2E, True), vk_input(0x2E, False)])  # VK_DELETE
    time.sleep(0.1)


def focus_window_and_edit(win: auto.Control, edit: auto.Control) -> None:
    hwnd = win.NativeWindowHandle
    if hwnd:
        user32.ShowWindow(hwnd, 9)  # SW_RESTORE
        user32.SetForegroundWindow(hwnd)
    edit.SetFocus()
    time.sleep(0.25)


def find_notepad_window(pid: int) -> tuple[auto.Control, auto.Control]:
    win = auto.WindowControl(searchDepth=1, Compare=lambda control, depth: control.ProcessId == pid)
    if not win.Exists(10, 0.2):
        win = auto.WindowControl(searchDepth=1, ClassName="Notepad")
        if not win.Exists(5, 0.2):
            raise RuntimeError("Notepad window did not appear")
    # Classic Notepad uses Edit; Win11 Notepad uses Document (RichEditD2DPT).
    edit = win.EditControl(searchDepth=4)
    if not edit.Exists(2, 0.1):
        edit = win.DocumentControl(searchDepth=4)
        if not edit.Exists(3, 0.1):
            raise RuntimeError("Notepad text control not found")
    return win, edit


def find_wordpad_window(pid: int) -> tuple[auto.Control, auto.Control]:
    win = auto.WindowControl(searchDepth=1, Compare=lambda control, depth: control.ProcessId == pid)
    if not win.Exists(10, 0.2):
        win = auto.WindowControl(searchDepth=1, ClassName="WordPadClass")
        if not win.Exists(5, 0.2):
            raise RuntimeError("WordPad window did not appear")
    doc = win.DocumentControl(searchDepth=4)
    if not doc.Exists(3, 0.1):
        doc = win.EditControl(searchDepth=4)
        if not doc.Exists(3, 0.1):
            raise RuntimeError("WordPad document control not found")
    return win, doc


def start_dictate(feed_path: Path, log_path: Path) -> subprocess.Popen:
    log_f = log_path.open("w", encoding="utf-8")
    proc = subprocess.Popen(
        [str(BIN), "--test-feed", str(feed_path)],
        stderr=log_f,
        stdout=subprocess.PIPE,
        env={**os.environ, "TALKTYPE_DEBUG_UIA": "1"},
    )
    proc._talktype_log_file = log_f  # type: ignore[attr-defined]
    ok = wait_until(lambda: "ready:" in read_log(log_path) or proc.poll() is not None, timeout=60.0)
    if not ok or proc.poll() is not None:
        raise RuntimeError(f"talktype-dictate failed to become ready:\n{read_log(log_path)}")
    return proc


def read_log(path: Path) -> str:
    if not path.exists():
        return ""
    return path.read_text(encoding="utf-8", errors="replace")


def append_feed(path: Path, line: str) -> None:
    with path.open("a", encoding="utf-8", newline="\n") as f:
        f.write(line + "\n")
        f.flush()


def stop_proc(proc: subprocess.Popen | None) -> None:
    if proc is None:
        return
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)
    log_f = getattr(proc, "_talktype_log_file", None)
    if log_f is not None:
        log_f.close()


def run_editor_suite(
    app_name: str,
    win: auto.Control,
    edit: auto.Control,
    strip_trailing_cr: bool,
    feed_path: Path,
    log_path: Path,
) -> None:
    focus_window_and_edit(win, edit)
    clear_editor_uia(edit)
    focus_window_and_edit(win, edit)

    # Toggle dictation ON via real Ctrl+Shift+Space hotkey.
    before_on = read_log(log_path).count("dictation on")
    send_hotkey_toggle()
    started = wait_until(lambda: read_log(log_path).count("dictation on") > before_on, timeout=8.0)
    check(f"{app_name}: Ctrl+Shift+Space starts dictation", started, read_log(log_path)[-500:])
    if not started:
        return

    # Dictate FLEURS English transcript via --test-feed through real SendInput.
    append_feed(feed_path, f"say {FLEURS_1}")
    typed1 = wait_until(
        lambda: read_uia_text(edit, strip_trailing_cr) == FLEURS_1,
        timeout=8.0,
    )
    got1 = read_uia_text(edit, strip_trailing_cr)
    check(
        f"{app_name}: FLEURS sentence typed via SendInput and read back via UIA",
        typed1,
        f"expected={FLEURS_1!r}\n     got     ={got1!r}",
    )

    # Dictate second utterance.
    expected_both = f"{FLEURS_1} {FLEURS_2}"
    append_feed(feed_path, f"say {FLEURS_2}")
    typed2 = wait_until(
        lambda: read_uia_text(edit, strip_trailing_cr) == expected_both,
        timeout=8.0,
    )
    got2 = read_uia_text(edit, strip_trailing_cr)
    check(
        f"{app_name}: second utterance typed and read back via UIA",
        typed2,
        f"expected={expected_both!r}\n     got     ={got2!r}",
    )

    # 1) "delete last word" via real Right Ctrl hold (WH_KEYBOARD_LL -> UIA select + Delete + re-read).
    erased_before = read_log(log_path).count("erased:")
    append_feed(feed_path, "cmd delete last word")
    time.sleep(0.15)
    hold_right_ctrl()
    after_word = f"{FLEURS_1} All nouns begin with a capital"
    ok_word = wait_until(
        lambda: read_log(log_path).count("erased:") > erased_before
        and read_uia_text(edit, strip_trailing_cr) == after_word,
        timeout=8.0,
    )
    check(
        f"{app_name}: 'delete last word' erases last word via UIA",
        ok_word,
        f"expected={after_word!r}\n     got={read_uia_text(edit, strip_trailing_cr)!r}\n     log={read_log(log_path)[-400:]}",
    )

    # 2) "delete that" erases the remainder of the second utterance.
    erased_before = read_log(log_path).count("erased:")
    append_feed(feed_path, "cmd delete that")
    time.sleep(0.15)
    hold_right_ctrl()
    ok_seg = wait_until(
        lambda: read_log(log_path).count("erased:") > erased_before
        and read_uia_text(edit, strip_trailing_cr) == FLEURS_1,
        timeout=8.0,
    )
    check(
        f"{app_name}: 'delete that' erases last segment via UIA",
        ok_seg,
        f"expected={FLEURS_1!r}\n     got={read_uia_text(edit, strip_trailing_cr)!r}\n     log={read_log(log_path)[-400:]}",
    )

    # 3) "undo" restores the erased segment.
    putback_before = read_log(log_path).count("put back:")
    append_feed(feed_path, "cmd undo")
    time.sleep(0.15)
    hold_right_ctrl()
    ok_undo = wait_until(
        lambda: read_log(log_path).count("put back:") > putback_before
        and read_uia_text(edit, strip_trailing_cr) == after_word,
        timeout=8.0,
    )
    check(
        f"{app_name}: 'undo' reinserts erased segment and confirms via UIA",
        ok_undo,
        f"expected={after_word!r}\n     got={read_uia_text(edit, strip_trailing_cr)!r}\n     log={read_log(log_path)[-400:]}",
    )

    # 4) Right Ctrl + another key is a shortcut, not a command (text untouched).
    append_feed(feed_path, "cmd delete that")
    time.sleep(0.15)
    hold_right_ctrl(shortcut_vk=VK_SHIFT)
    time.sleep(0.5)
    check(
        f"{app_name}: Right Ctrl + another key is a shortcut (nothing erased)",
        read_uia_text(edit, strip_trailing_cr) == after_word,
        f"got={read_uia_text(edit, strip_trailing_cr)!r}",
    )

    # 5) Simulate manual text edit -> next erase MUST be refused with zero deletion!
    # Wait past the 120 ms async UIA event grace window, then type manually at the start.
    time.sleep(0.25)
    send_inputs([vk_input(VK_HOME, True, extended=True), vk_input(VK_HOME, False, extended=True)])
    time.sleep(0.05)
    send_manual_unicode("X")
    time.sleep(0.05)
    send_inputs([vk_input(VK_END, True, extended=True), vk_input(VK_END, False, extended=True)])
    time.sleep(0.25)
    manual_text = read_uia_text(edit, strip_trailing_cr)
    check(
        f"{app_name}: simulated manual edit landed before caret",
        manual_text != after_word and manual_text.endswith("capital"),
        f"got={manual_text!r}",
    )

    refusal_before = read_log(log_path).count("Can't erase")
    append_feed(feed_path, "cmd delete that")
    time.sleep(0.15)
    hold_right_ctrl()
    refused = wait_until(
        lambda: read_log(log_path).count("Can't erase") > refusal_before,
        timeout=8.0,
    )
    after_refusal = read_uia_text(edit, strip_trailing_cr)
    check(
        f"{app_name}: erase after manual edit is refused and text is untouched",
        refused and after_refusal == manual_text,
        f"refused={refused}\n     before={manual_text!r}\n     after ={after_refusal!r}\n     log={read_log(log_path)[-400:]}",
    )

    # 6) Stop during a hold: the release that follows must not run a command,
    # and no later session may inherit the hold.
    append_feed(feed_path, "cmd delete that")
    time.sleep(0.15)
    erased_before = read_log(log_path).count("erased:")
    text_before_stop = read_uia_text(edit, strip_trailing_cr)
    send_inputs([vk_input(VK_RCONTROL, True, extended=True)])
    time.sleep(0.3)
    off_before = read_log(log_path).count("dictation off")
    send_hotkey_toggle()
    # Right Ctrl is still down. The toggle must not wait for modifiers (the
    # typing wait is 5 s), so the transition is seen well before that.
    stopped_in_hold = wait_until(
        lambda: read_log(log_path).count("dictation off") > off_before, timeout=MODIFIER_WAIT_BEFORE
    )
    time.sleep(0.2)
    send_inputs([vk_input(VK_RCONTROL, False, extended=True)])
    time.sleep(0.5)
    check(
        f"{app_name}: Ctrl+Shift+Space stops dictation during a Right Ctrl hold",
        stopped_in_hold,
        read_log(log_path)[-500:],
    )
    check(
        f"{app_name}: the release after a stop runs no command",
        read_log(log_path).count("erased:") == erased_before
        and read_uia_text(edit, strip_trailing_cr) == text_before_stop,
        f"text={read_uia_text(edit, strip_trailing_cr)!r}\n     log={read_log(log_path)[-400:]}",
    )

    # 7) Start during a hold: audio and the release of a hold that began before
    # dictation are not a command. Then commands work again.
    focus_window_and_edit(win, edit)
    append_feed(feed_path, "cmd delete that")
    time.sleep(0.15)
    on_before = read_log(log_path).count("dictation on")
    send_inputs([vk_input(VK_RCONTROL, True, extended=True)])
    time.sleep(0.3)
    send_hotkey_toggle()
    # Right Ctrl is still down: see the start before the modifier wait could end.
    started_in_hold = wait_until(
        lambda: read_log(log_path).count("dictation on") > on_before, timeout=MODIFIER_WAIT_BEFORE
    )
    time.sleep(0.2)
    send_inputs([vk_input(VK_RCONTROL, False, extended=True)])
    time.sleep(0.6)
    check(
        f"{app_name}: Ctrl+Shift+Space starts dictation during a Right Ctrl hold",
        started_in_hold,
        read_log(log_path)[-500:],
    )
    check(
        f"{app_name}: the release of a hold that began before the start runs no command",
        read_log(log_path).count("erased:") == erased_before
        and read_uia_text(edit, strip_trailing_cr) == text_before_stop,
        f"text={read_uia_text(edit, strip_trailing_cr)!r}\n     log={read_log(log_path)[-400:]}",
    )
    if not started_in_hold:
        return
    append_feed(feed_path, f"say {FLEURS_2}")
    typed_again = wait_until(
        lambda: read_uia_text(edit, strip_trailing_cr).endswith(FLEURS_2), timeout=8.0
    )
    check(f"{app_name}: dictation after a start during a hold types", typed_again, read_uia_text(edit, strip_trailing_cr))
    append_feed(feed_path, "cmd delete that")
    time.sleep(0.15)
    hold_right_ctrl()
    ok_again = wait_until(
        lambda: read_log(log_path).count("erased:") > erased_before
        and FLEURS_2 not in read_uia_text(edit, strip_trailing_cr),
        timeout=8.0,
    )
    check(
        f"{app_name}: a clean Right Ctrl hold runs a command after a start during a hold",
        ok_again,
        f"text={read_uia_text(edit, strip_trailing_cr)!r}\n     log={read_log(log_path)[-400:]}",
    )

    # Stop dictation via Ctrl+Shift+Space.
    off_before = read_log(log_path).count("dictation off")
    send_hotkey_toggle()
    stopped = wait_until(lambda: read_log(log_path).count("dictation off") > off_before, timeout=8.0)
    check(f"{app_name}: Ctrl+Shift+Space stops dictation", stopped, read_log(log_path)[-400:])


def run_password_test(log_path: Path) -> None:
    ps_script = r"""
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object System.Windows.Forms.Form
$form.Text = "TalkTypePasswordTest"
$form.Width = 360
$form.Height = 140
$form.TopMost = $true
$box = New-Object System.Windows.Forms.TextBox
$box.UseSystemPasswordChar = $true
$box.Width = 300
$box.Left = 20
$box.Top = 30
$form.Controls.Add($box)
$form.Add_Shown({
    $form.Activate()
    $box.Focus() | Out-Null
})
[void]$form.ShowDialog()
"""
    pw_proc = subprocess.Popen(
        ["powershell", "-NoProfile", "-STA", "-Command", ps_script],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        win = auto.WindowControl(searchDepth=1, Name="TalkTypePasswordTest")
        found = win.Exists(10, 0.2)
        check("Password window: WinForms password dialog opened", found)
        if not found:
            return
        pw_edit = win.EditControl(searchDepth=3)
        edit_found = pw_edit.Exists(5, 0.2)
        check("Password window: UIA finds password Edit control", edit_found)
        if not edit_found:
            return
        focus_window_and_edit(win, pw_edit)
        check(
            "Password window: UIA reports IsPassword == True",
            bool(pw_edit.IsPassword),
            f"IsPassword={pw_edit.IsPassword}",
        )

        # 1) Pressing Ctrl+Shift+Space must refuse BEFORE opening the mic.
        before_on = read_log(log_path).count("dictation on")
        before_pw = read_log(log_path).count("password field")
        send_hotkey_toggle()
        refused_live = wait_until(
            lambda: read_log(log_path).count("password field") > before_pw,
            timeout=6.0,
        )
        no_mic = read_log(log_path).count("dictation on") == before_on
        check(
            "Password window: hotkey refuses dictation before mic opens",
            refused_live and no_mic,
            f"refused={refused_live} no_mic={no_mic}\n     log={read_log(log_path)[-400:]}",
        )

        # 2) Direct `--type` also refuses password fields.
        focus_window_and_edit(win, pw_edit)
        res = subprocess.run(
            [str(BIN), "--type", "secret123"],
            capture_output=True,
            text=True,
            timeout=10,
        )
        check(
            "Password window: --type refuses password field",
            res.returncode != 0 and "password field" in res.stderr.lower(),
            f"rc={res.returncode} stderr={res.stderr!r}",
        )
    finally:
        stop_proc(pw_proc)


def main() -> int:
    if not BIN.is_file():
        raise SystemExit(f"talktype-dictate binary not found at {BIN}")

    # 1. Real WAV transcription using the repo's fixture (`wake_clip.wav`).
    fixture_transcript = ""
    check("WAV fixture exists", WAKE_WAV.is_file(), str(WAKE_WAV))
    if WAKE_WAV.is_file():
        tr = subprocess.run(
            [str(BIN), "--transcribe", str(WAKE_WAV)],
            capture_output=True,
            encoding="utf-8",
            timeout=60,
        )
        _, _, fixture_transcript = tr.stdout.strip().partition("\t")
        check(
            "WAV fixture: --transcribe runs sherpa-onnx + Silero VAD + Punct47 on Windows",
            tr.returncode == 0 and bool(fixture_transcript),
            f"rc={tr.returncode} stdout={tr.stdout!r} stderr={tr.stderr[-400:]!r}",
        )

    tmpdir = Path(tempfile.mkdtemp(prefix="talktype-win-test-"))
    feed_path = tmpdir / "feed.txt"
    feed_path.write_text("", encoding="utf-8")
    log_path = tmpdir / "dictate.log"

    notepad: subprocess.Popen | None = None
    wordpad: subprocess.Popen | None = None
    dictate: subprocess.Popen | None = None
    try:
        # 2. Direct --type Unicode check in Notepad.
        notepad = subprocess.Popen(["notepad.exe"])
        np_win, np_edit = find_notepad_window(notepad.pid)
        focus_window_and_edit(np_win, np_edit)
        clear_editor_uia(np_edit)
        if fixture_transcript:
            res = subprocess.run(
                [str(BIN), "--type", fixture_transcript], capture_output=True, text=True, timeout=15
            )
            check(
                "Notepad: the WAV transcription reaches the editor through SendInput",
                res.returncode == 0 and wait_until(lambda: read_uia_text(np_edit) == fixture_transcript),
                f"rc={res.returncode} stderr={res.stderr!r}",
            )
            clear_editor_uia(np_edit)
        sample = "Hello, World! héllo ñ € 中文 বাংলা 😀"
        res = subprocess.run([str(BIN), "--type", sample], capture_output=True, text=True, timeout=15)
        ok_type = wait_until(lambda: read_uia_text(np_edit) == sample, timeout=5.0)
        check(
            "Notepad: --type sends ASCII, multi-script Unicode, and emoji via SendInput",
            res.returncode == 0 and ok_type,
            f"rc={res.returncode} stderr={res.stderr!r} got={read_uia_text(np_edit)!r}",
        )

        # 3. Live talktype-dictate session in Notepad.
        dictate = start_dictate(feed_path, log_path)
        run_editor_suite("Notepad", np_win, np_edit, False, feed_path, log_path)

        # 4. WordPad (if present on this Windows runner).
        wordpad_candidates = [
            Path(r"C:\Program Files\Windows NT\Accessories\wordpad.exe"),
            *( [Path(p)] if (p := shutil.which("wordpad.exe")) else [] ),
        ]
        wordpad_exe = next((p for p in wordpad_candidates if p.is_file()), None)
        if wordpad_exe is not None:
            wordpad = subprocess.Popen([str(wordpad_exe)])
            wp_win, wp_edit = find_wordpad_window(wordpad.pid)
            run_editor_suite("WordPad", wp_win, wp_edit, True, feed_path, log_path)
        else:
            skip("WordPad", "wordpad.exe is not installed on this Windows runner")

        # 5. Password field refusal.
        run_password_test(log_path)
    except Exception as exc:
        check("Desktop test completed", False, str(exc))
    finally:
        stop_proc(dictate)
        stop_proc(wordpad)
        stop_proc(notepad)
        print("\n--- talktype-dictate stderr ---", flush=True)
        print(read_log(log_path).replace("\r\x1b[K", "\n")[-6000:], flush=True)
        shutil.rmtree(tmpdir, ignore_errors=True)

    print(f"\nSUMMARY: {passed} passed, {failed} failed, {skipped} skipped", flush=True)
    if failures:
        print("FAILED:", ", ".join(failures), flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
