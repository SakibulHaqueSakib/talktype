#!/usr/bin/python3
"""Live check of talktype-dictate, without a human and without touching the desktop.

Runs on a private Xvfb display, types into GTK text views, and "speaks" by
playing FLEURS WAVs into a temporary PipeWire sink whose monitor is the mic.
Unloads the audio modules it loads; the default devices are not changed.

Needs: a release build, Xvfb, python3-gi (GTK 3), pactl, pw-play, xmodmap.
Run: /usr/bin/python3 core/talktype-desktop/tests/live_x11.py
"""
import ctypes
import os
import re
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
BIN = ROOT / "core/target/release/talktype-dictate"
FLEURS = ROOT / "models/cache/fleurs/en_us"
SINK, SOURCE = "talktype_test_sink", "talktype_test_mic"
failures = []


def check(name, ok, detail=""):
    print(f"{'PASS' if ok else 'FAIL'} {name}" + (f"\n     {detail}" if detail else ""), flush=True)
    if not ok:
        failures.append(name)


def run(*args):
    return subprocess.run(args, capture_output=True, text=True, check=True).stdout.strip()


def words(text):
    return re.sub(r"[^a-z0-9' ]", " ", text.lower()).split()


def wer(reference, hypothesis):
    r, h = words(reference), words(hypothesis)
    row = list(range(len(h) + 1))
    for i, a in enumerate(r, 1):
        diagonal, row[0] = row[0], i
        for j, b in enumerate(h, 1):
            diagonal, row[j] = row[j], min(row[j] + 1, row[j - 1] + 1, diagonal + (a != b))
    return row[-1] / len(r)


read_fd, write_fd = os.pipe()
xvfb = subprocess.Popen(["Xvfb", "-displayfd", str(write_fd)], pass_fds=[write_fd],
                        stderr=subprocess.DEVNULL)
os.close(write_fd)
os.environ.update(DISPLAY=":" + os.read(read_fd, 16).decode().strip(),
                  GDK_BACKEND="x11", GTK_IM_MODULE="gtk-im-context-simple", NO_AT_BRIDGE="1")
os.environ.pop("WAYLAND_DISPLAY", None)
modules, dictate = [], None
try:
    import gi
    gi.require_version("Gtk", "3.0")
    gi.require_version("GdkX11", "3.0")
    from gi.repository import GdkX11, Gtk  # noqa: F401  (GdkX11 adds get_xid)

    x11 = ctypes.CDLL("libX11.so.6")
    xtst = ctypes.CDLL("libXtst.so.6")
    x11.XOpenDisplay.restype = ctypes.c_void_p
    x11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    x11.XFlush.argtypes = [ctypes.c_void_p]
    xtst.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
    x11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
    x11.XDefaultRootWindow.restype = ctypes.c_ulong
    x11.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
    x11.XInternAtom.restype = ctypes.c_ulong
    x11.XChangeProperty.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong,
                                    ctypes.c_int, ctypes.c_int, ctypes.c_void_p, ctypes.c_int]
    display = x11.XOpenDisplay(None)
    active_window = x11.XInternAtom(display, b"_NET_ACTIVE_WINDOW", 0)

    def pump(seconds):
        end = time.time() + seconds
        while time.time() < end:
            while Gtk.events_pending():
                Gtk.main_iteration_do(False)
            time.sleep(0.005)

    def press(*keysyms):
        codes = [x11.XKeysymToKeycode(display, k) for k in keysyms]
        for code in codes:
            xtst.XTestFakeKeyEvent(display, code, 1, 0)
        x11.XFlush(display)
        pump(0.1)
        for code in reversed(codes):
            xtst.XTestFakeKeyEvent(display, code, 0, 0)
        x11.XFlush(display)
        pump(0.1)

    def hotkey():
        press(0xffe3, 0xffe1, 0x20)  # Ctrl+Shift+Space

    def editor():
        window = Gtk.Window()
        window.set_default_size(600, 300)
        view = Gtk.TextView()
        view.set_wrap_mode(Gtk.WrapMode.WORD)
        window.add(view)
        window.show_all()
        pump(0.5)
        return window, view

    def focus(target):
        window, view = target
        window.get_window().focus(0)
        view.grab_focus()
        # There is no window manager here, so play its part.
        xid = ctypes.c_ulong(window.get_window().get_xid())
        x11.XChangeProperty(display, x11.XDefaultRootWindow(display), active_window,
                            33, 32, 0, ctypes.byref(xid), 1)  # type WINDOW, replace
        x11.XFlush(display)
        pump(0.5)

    def text(target):
        buffer = target[1].get_buffer()
        return buffer.get_text(*buffer.get_bounds(), True)

    def clear(target):
        target[1].get_buffer().set_text("")

    first, second = editor(), editor()
    focus(first)
    keymap_before = run("xmodmap", "-pke")

    def type_check(name, sample):
        clear(first)
        child = subprocess.Popen([BIN, "--type", sample])
        while child.poll() is None:
            pump(0.05)
        pump(0.5)
        check(name, child.returncode == 0 and text(first) == sample,
              f"sent {sample!r}\n     got  {text(first)!r}")

    type_check("type ASCII, shifted and Unicode",
               "Hello, World! (a+b) @#$% héllo ñ É € ✓ 中文 বাংলা Ωω 😀")
    type_check("type more distinct characters than there are spare keycodes",
               "".join(chr(c) for c in range(0x430, 0x450)) + "".join(chr(c) for c in range(0x3b1, 0x3ca)) * 2)
    press(0xffe5)  # Caps Lock on
    type_check("type with Caps Lock on", "Mixed Case é É")
    press(0xffe5)
    check("keymap restored afterwards", run("xmodmap", "-pke") == keymap_before)

    # --- Dictation through a virtual microphone ---
    defaults = (run("pactl", "get-default-sink"), run("pactl", "get-default-source"))
    modules.append(run("pactl", "load-module", "module-null-sink", f"sink_name={SINK}"))
    modules.append(run("pactl", "load-module", "module-remap-source",
                       f"source_name={SOURCE}", f"master={SINK}.monitor"))
    log = tempfile.NamedTemporaryFile("w+", suffix=".log", delete=False)
    dictate = subprocess.Popen([BIN], stderr=log, env={**os.environ, "PIPEWIRE_NODE": SOURCE})

    def output():
        return Path(log.name).read_text()

    deadline = time.time() + 30
    while "ready:" not in output() and time.time() < deadline and dictate.poll() is None:
        pump(0.1)
    check("starts and grabs the hotkey", "ready:" in output(), output())

    def play(name):
        child = subprocess.Popen(["pw-play", f"--target={SINK}", str(FLEURS / name)])
        while child.poll() is None:
            pump(0.05)

    references = dict(line.split("\t")[:2] for line in (FLEURS / "references.tsv").read_text().splitlines())
    clips = ["10471564175308895403.wav", "10492135991603561867.wav"]

    focus(first)
    clear(first)
    hotkey()
    pump(1.0)
    links = run("pw-link", "-l")
    check("captures from the virtual source", SOURCE in links and "talktype" in links.lower())
    play(clips[0])
    pump(1.5)  # a pause: the first utterance should be typed before stop
    at_pause = text(first)
    play(clips[1])
    hotkey()  # stop right away: stop has to flush the last words
    pump(3.0)
    typed = text(first)
    logged = "".join(eval(m) for m in re.findall(r"typed: ('.*?'|\".*?\")\n", output()))
    reference = " ".join(references[c] for c in clips)
    print(f"     reference: {reference}\n     typed:     {typed}")
    check("types during dictation, before stop", len(at_pause.split()) > 5, repr(at_pause))
    check("window text equals the committed transcript", typed == logged, f"committed {logged!r}")
    check("transcript is close to the reference", wer(reference, typed) <= 0.35,
          f"WER {wer(reference, typed):.0%}")
    check("starts with a capital, no leading space", typed[:1].isupper(), repr(typed[:20]))
    check("has punctuation", re.search(r"[.?!]", typed) and not typed.isupper(), repr(typed))
    check("dictation turned off", "dictation off" in output())

    play(clips[0])
    pump(1.0)
    check("nothing is typed while off", text(first) == typed)

    # A second session in the same window carries on after the first.
    hotkey()
    pump(1.0)
    play(clips[0])
    hotkey()
    pump(3.0)
    added = text(first)[len(typed):]
    check("next session adds a space after the earlier text",
          text(first).startswith(typed) and added.startswith(" ") and not added.startswith("  "),
          repr(added))
    if typed.endswith((".", "?", "!")):
        check("and starts a new sentence with a capital", added[1:2].isupper(), repr(added))

    # Focus change in the middle of dictation.
    clear(first)
    hotkey()
    pump(1.0)
    play(clips[0])
    pump(1.5)
    before = text(first)
    focus(second)
    clear(second)
    play(clips[1])
    pump(1.5)
    hotkey()
    pump(3.0)
    print(f"     window 1: {text(first)}\n     window 2: {text(second)}")
    check("old window gets nothing after losing focus", text(first) == before)
    check("new window gets only the new speech",
          wer(references[clips[1]], text(second)) <= 0.45,
          f"WER {wer(references[clips[1]], text(second)):.0%}")

    # Ctrl+C in the middle of dictation, right as the speech ends.
    focus(first)
    clear(first)
    hotkey()
    pump(1.0)
    play(clips[0])
    dictate.send_signal(signal.SIGINT)
    deadline = time.time() + 10
    while dictate.poll() is None and time.time() < deadline:
        pump(0.05)
    pump(0.5)
    code = dictate.poll()
    flushed = text(first).strip()
    print(f"     flushed:   {flushed}")
    check("Ctrl+C during dictation types the last words",
          wer(references[clips[0]], flushed) <= 0.35 and words(flushed)[-1:] == words(references[clips[0]])[-1:],
          f"WER {wer(references[clips[0]], flushed):.0%}")
    check("Ctrl+C quits cleanly", code == 0, f"exit {code}")
    check("keymap still intact", run("xmodmap", "-pke") == keymap_before)
    print("\n--- talktype-dictate output ---\n" + output().replace("\r\x1b[K", "\n"))
finally:
    if dictate and dictate.poll() is None:
        dictate.kill()
    for module in reversed(modules):
        subprocess.run(["pactl", "unload-module", module])
    if modules:
        check("default audio devices unchanged",
              (run("pactl", "get-default-sink"), run("pactl", "get-default-source")) == defaults)
    xvfb.terminate()
    xvfb.wait()

sys.exit(f"failed: {failures}" if failures else 0)
