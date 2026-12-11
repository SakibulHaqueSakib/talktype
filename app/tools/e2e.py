#!/usr/bin/python3
"""End-to-end check of the desktop app with the real engine, on private displays.

  /usr/bin/python3 app/tools/e2e.py [SHOT_DIR]

Starts the debug build on a private Xvfb with its own session and accessibility buses, a GTK text
window as the target, and a virtual microphone (a PipeWire null sink whose monitor is the default
source for the app). It then:
  1. waits for the models to load (events: loading, then idle),
  2. presses Ctrl+Shift+Space (XTest), plays a FLEURS clip into the virtual mic, and checks the
     text lands in the GTK window, the overlay shows tentative and committed text (events plus
     screenshots of the overlay window), and the level meter moves,
  3. holds Right Ctrl over a `cmd delete that` (fed with --test-feed: there is no speech
     synthesiser here), and checks the last segment is erased and the overlay says so,
  4. presses the hotkey again and checks history.json gained the entry with its delivery status.
Needs: the debug build (cargo tauri build --debug --no-bundle), Xvfb, dbus-daemon, at-spi2-core,
python3-gi (GTK 3), pactl, pw-play, xwininfo. Nothing touches the real data folder or devices.
"""
import ctypes
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from xlib import Display  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
BIN = Path(os.environ.get("TALKTYPE_APP", ROOT / "app/src-tauri/target/debug/talktype-app"))
FLEURS = ROOT / "models/cache/fleurs/en_us"
SHOTS = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / ".agents/results/31-shots"
SINK, SOURCE = f"talktype_e2e_sink_{os.getpid()}", f"talktype_e2e_mic_{os.getpid()}"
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
xvfb = subprocess.Popen(["Xvfb", "-displayfd", str(write_fd), "-screen", "0", "1280x800x24"], pass_fds=[write_fd],
                        stderr=subprocess.DEVNULL)
os.close(write_fd)
display_name = ":" + os.read(read_fd, 16).decode().strip()
os.environ.update(DISPLAY=display_name, GDK_BACKEND="x11", GTK_IM_MODULE="gtk-im-context-simple",
                  XDG_SESSION_TYPE="x11")
for var in ("WAYLAND_DISPLAY", "NO_AT_BRIDGE", "AT_SPI_BUS_ADDRESS"):
    os.environ.pop(var, None)
bus_dir = tempfile.mkdtemp(prefix="talktype-e2e-bus-")
os.chmod(bus_dir, 0o700)
bus_read, bus_write = os.pipe()
session_bus = subprocess.Popen(["dbus-daemon", "--session", "--nofork", f"--print-address={bus_write}"],
                               pass_fds=[bus_write], env={**os.environ, "XDG_RUNTIME_DIR": bus_dir})
os.close(bus_write)
os.environ["DBUS_SESSION_BUS_ADDRESS"] = os.read(bus_read, 256).decode().strip()
modules, app = [], None
data = Path(tempfile.mkdtemp(prefix="talktype-e2e-data-"))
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
    screen = Display(display_name)

    def pump(seconds):
        end = time.time() + seconds
        while time.time() < end:
            while Gtk.events_pending():
                Gtk.main_iteration_do(False)
            time.sleep(0.005)

    def wait(condition, seconds):
        deadline = time.time() + seconds
        while not condition() and time.time() < deadline:
            pump(0.02)
        return condition()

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

    def hold_right_ctrl(seconds=0.4):
        code = x11.XKeysymToKeycode(display, 0xffe4)
        xtst.XTestFakeKeyEvent(display, code, 1, 0)
        x11.XFlush(display)
        pump(seconds)
        xtst.XTestFakeKeyEvent(display, code, 0, 0)
        x11.XFlush(display)
        pump(0.2)

    # The target: a GTK text window, focused the way a window manager would.
    window = Gtk.Window()
    window.set_title("e2e target")
    window.set_default_size(600, 300)
    view = Gtk.TextView()
    view.set_wrap_mode(Gtk.WrapMode.WORD)
    window.add(view)
    window.show_all()
    pump(0.5)
    window.get_window().focus(0)
    view.grab_focus()
    xid = ctypes.c_ulong(window.get_window().get_xid())
    x11.XChangeProperty(display, x11.XDefaultRootWindow(display), active_window, 33, 32, 0, ctypes.byref(xid), 1)
    x11.XFlush(display)
    pump(0.5)

    def text():
        buffer = view.get_buffer()
        return buffer.get_text(*buffer.get_bounds(), True)

    modules.append(run("pactl", "load-module", "module-null-sink", f"sink_name={SINK}"))
    modules.append(run("pactl", "load-module", "module-remap-source", f"source_name={SOURCE}",
                       f"master={SINK}.monitor"))

    settings = {"onboarded": True, "theme": "light", "sourceLang": "en", "mode": "dictation"}
    (data / "settings.json").write_text(json.dumps(settings))
    events_path, feed_path, log_path = data / "events.jsonl", data / "feed.txt", data / "app.log"
    feed_path.write_text("")
    env = {**os.environ, "TALKTYPE_DATA_DIR": str(data), "TALKTYPE_EVENT_LOG": str(events_path),
           "PIPEWIRE_NODE": SOURCE, "WEBKIT_DISABLE_DMABUF_RENDERER": "1",
           "WEBKIT_DISABLE_COMPOSITING_MODE": "1", "LIBGL_ALWAYS_SOFTWARE": "1"}
    env.pop("TALKTYPE_MODELS_DIR", None)
    app = subprocess.Popen([str(BIN), "--hide-main", f"--test-feed={feed_path}"], env=env,
                           stdout=subprocess.DEVNULL, stderr=open(log_path, "w"), start_new_session=True)

    def events():
        if not events_path.exists():
            return []
        return [json.loads(line) for line in events_path.read_text().splitlines() if line.strip()]

    def states():
        return [e["state"]["kind"] for e in events() if e["type"] == "state"]

    def shot(name):
        wins = [w for w in screen.windows() if w[1] == "TalkType overlay"]
        if not wins:
            print(f"     no overlay window to shoot for {name}")
            return False
        _, _, x, y, w, h, _ = wins[0]
        SHOTS.mkdir(parents=True, exist_ok=True)
        screen.png(SHOTS / f"{name}.png", (x, y, w, h))
        return True

    # 1. Models load, then it is idle.
    check("the app loads the models and goes idle", wait(lambda: states()[-1:] == ["idle"], 90),
          f"{states()}\n{log_path.read_text()[-800:]}")
    check("the overlay showed 'Loading English model…' while it loaded",
          any(e["type"] == "state" and e["state"]["kind"] == "loading" and "English" in e["state"]["message"]
              for e in events()))

    # 2. Dictate a clip through the virtual mic.
    references = dict(line.split("\t")[:2] for line in (FLEURS / "references.tsv").read_text().splitlines())
    clip = sorted(references)[0]
    press(0xffe3, 0xffe1, 0x20)  # Ctrl+Shift+Space
    check("the hotkey starts dictation (state: listening)", wait(lambda: states()[-1:] == ["listening"], 15),
          f"{states()}\n{log_path.read_text()[-600:]}")
    player = subprocess.Popen(["pw-play", f"--target={SINK}", str(FLEURS / clip)])
    pump(0.1)
    shots = 0
    started = time.time()
    while player.poll() is None and time.time() - started < 60:
        pump(0.2)
        seen = [e for e in events() if e["type"] == "tentative" and e["text"].strip()]
        if seen and shots == 0 and time.time() - started > 3.0:
            shots += shot("overlay-real-listening-tentative")
        if shots == 1 and any(e["type"] == "commit" for e in events()) and time.time() - started > 6.0:
            shots += shot("overlay-real-listening-committed")
    wait(lambda: False, 2.5)
    typed = text()
    print(f"     typed: {typed!r}")
    check("the text lands in the GTK window", wer(references[clip], typed) <= 0.35,
          f"WER {wer(references[clip], typed):.0%} against {references[clip]!r}")
    kinds = {e["type"] for e in events()}
    check("the overlay got tentative text", "tentative" in kinds)
    check("the overlay got committed text", "commit" in kinds)
    committed = "".join(e["text"] for e in events() if e["type"] == "commit")
    check("what the overlay was told was committed is what was typed", committed.strip() == typed.strip(),
          f"{committed!r} vs {typed!r}")
    levels = [e["level"] for e in events() if e["type"] == "level"]
    check("the level meter moved", bool(levels) and max(levels) > 0.3 and min(levels) < 0.2,
          f"{len(levels)} events, min {min(levels, default=0):.2f}, max {max(levels, default=0):.2f}")
    shot("overlay-real-after-speech")

    # 3. Right Ctrl and "delete that".
    before = text()
    with open(feed_path, "a") as feed:
        feed.write("cmd delete that\n")
    pump(0.2)
    hold_right_ctrl()
    check("a command result arrives", wait(lambda: any(e["type"] == "commandResult" for e in events()), 20),
          log_path.read_text()[-800:])
    pump(0.5)  # the webview draws the toast a moment after the event
    shot("overlay-real-erased")
    after = text()
    erased = [e["result"] for e in events() if e["type"] == "commandResult" and e["result"]["kind"] == "erased"]
    print(f"     before: {before!r}\n     after:  {after!r}")
    check("Right Ctrl + 'delete that' erases the last segment from the window",
          len(after) < len(before) and before.startswith(after) and bool(erased), f"{erased}")
    check("the overlay was told what was erased", bool(erased) and before.endswith(erased[0]["text"]), f"{erased}")

    # 4. Stop; the dictation lands in history.
    press(0xffe3, 0xffe1, 0x20)
    check("the hotkey stops dictation (state: idle)", wait(lambda: states()[-1:] == ["idle"], 15), f"{states()}")
    history_path = data / "history.json"
    check("history has the dictation", wait(history_path.exists, 10))
    entries = json.loads(history_path.read_text())["entries"] if history_path.exists() else []
    check("the entry has the typed text, its language and delivery status",
          len(entries) == 1 and entries[0]["delivery"] == "delivered" and entries[0]["srcLang"] == "en"
          and entries[0]["mode"] == "dictation" and words(entries[0]["typedText"]) == words(committed),
          f"{entries}")
    check("no panic or error in the app log", "panicked" not in log_path.read_text(), log_path.read_text()[-600:])
finally:
    if app is not None:
        try:
            os.killpg(app.pid, signal.SIGTERM)
            app.wait(timeout=10)
        except (ProcessLookupError, subprocess.TimeoutExpired):
            pass
    for module in modules:
        subprocess.run(["pactl", "unload-module", module], capture_output=True)
    session_bus.terminate()
    xvfb.terminate()
    shutil.rmtree(bus_dir, ignore_errors=True)
    shutil.rmtree(data, ignore_errors=True)

print(f"\n{len(failures)} failed" if failures else "\nall passed")
sys.exit(1 if failures else 0)
