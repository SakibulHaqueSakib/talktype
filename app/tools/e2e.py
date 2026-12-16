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
  4. verifies spoken Stop with unknown focus and checks the exact dictation history entry,
  5. stops by hotkey during a hold in translation mode and checks the translation and its history.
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
MODELS = Path(os.environ.get("TALKTYPE_MODELS_DIR", ROOT / "models/cache"))
FLEURS = MODELS / "fleurs/en_us"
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
    gi.require_version("Gdk", "3.0")
    gi.require_version("GdkX11", "3.0")
    from gi.repository import Gdk, GdkX11, Gtk  # noqa: F401  (GdkX11 adds get_xid)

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

    def hold_right_ctrl(seconds=0.4, during=None):
        code = x11.XKeysymToKeycode(display, 0xffe4)
        xtst.XTestFakeKeyEvent(display, code, 1, 0)
        x11.XFlush(display)
        pump(seconds)
        if during is not None:
            during()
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

    settings = {"onboarded": True, "theme": "light", "sourceLang": "en", "mode": "dictation",
                "wakeWord": True}
    (data / "settings.json").write_text(json.dumps(settings))
    events_path, feed_path, log_path = data / "events.jsonl", data / "feed.txt", data / "app.log"
    feed_path.write_text("")
    env = {**os.environ, "TALKTYPE_DATA_DIR": str(data), "TALKTYPE_EVENT_LOG": str(events_path),
           "PIPEWIRE_NODE": SOURCE, "WEBKIT_DISABLE_DMABUF_RENDERER": "1",
           "WEBKIT_DISABLE_COMPOSITING_MODE": "1", "LIBGL_ALWAYS_SOFTWARE": "1"}
    env["TALKTYPE_MODELS_DIR"] = str(MODELS)
    def launch():
        with open(log_path, "a") as log:
            return subprocess.Popen([str(BIN), "--hide-main", f"--test-feed={feed_path}"], env=env,
                                    stdout=subprocess.DEVNULL, stderr=log, start_new_session=True)

    app = launch()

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
    clip = "10471564175308895403.wav"  # A short, audible fixture for the level check.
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
    check("what the overlay was told was committed is what was typed", committed == typed,
          f"{committed!r} vs {typed!r}")
    levels = [e["level"] for e in events() if e["type"] == "level"]
    check("the level meter moved", bool(levels) and max(levels) > 0.3 and min(levels) < 0.2,
          f"{len(levels)} events, min {min(levels, default=0):.2f}, max {max(levels, default=0):.2f}")
    shot("overlay-real-after-speech")

    # Exercise the saved wake flag with the wake model installed.
    wake_clip = MODELS / "wake/live/am_michael_hey_banana.wav"
    check("wake model is installed", (MODELS / "wake/wake.bin").is_file())
    wake_start = len(events())
    wake_player = subprocess.Popen(["pw-play", f"--target={SINK}", str(wake_clip)])
    check("the wake fixture plays", wait(lambda: wake_player.poll() is not None, 15)
          and wake_player.returncode == 0)
    def wake_heard():
        return "".join(e["text"] for e in events()[wake_start:] if e["type"] == "commit")

    check("the wake phrase is dictated with the saved flag on",
          wait(lambda: bool({"hey", "he"} & set(words(wake_heard())))
               and {"talk", "banana"} <= set(words(wake_heard())), 15), wake_heard())
    check("ordinary dictation never enters command mode for the wake phrase",
          not any(e["type"] == "commandResult" or
                  (e["type"] == "state" and e["state"]["kind"] == "command")
                  for e in events()[wake_start:]))

    def commits():
        return "".join(e["text"] for e in events() if e["type"] == "commit")

    def command_results(start):
        return [e["result"] for e in events()[start:] if e["type"] == "commandResult"]

    # Seed a known utterance so an ASR-dependent prefix cannot pass the erase test.
    prefix = text()
    segment = " Boundary fixture."
    with open(feed_path, "a") as feed:
        feed.write("say Boundary fixture.\n")
    before = prefix + segment
    check("the known utterance and caret land exactly", wait(lambda: text() == before, 10)
          and view.get_buffer().get_property("cursor-position") == len(before))
    check("the GTK selection starts empty", not view.get_buffer().get_has_selection())
    clipboard = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
    clipboard.set_text("TalkType clipboard fixture", -1)

    erase_start = len(events())
    with open(feed_path, "a") as feed:
        feed.write("cmd delete that\n")
    pump(0.2)
    hold_right_ctrl()
    check("Right Ctrl + 'delete that' erases exactly the known utterance",
          wait(lambda: bool(command_results(erase_start)), 20)
          and text() == prefix
          and command_results(erase_start) == [{"kind": "erased", "text": segment}],
          f"{text()!r} {command_results(erase_start)!r} {log_path.read_text()[-800:]}")
    check("the erase leaves the exact caret, an empty selection and the clipboard",
          view.get_buffer().get_property("cursor-position") == len(prefix)
          and not view.get_buffer().get_has_selection()
          and clipboard.wait_for_text() == "TalkType clipboard fixture")
    shot("overlay-real-erased")

    committed = commits()
    held_start = len(events())
    # What the held fixture really says. "Hey TalkType, banana split" must not show up anywhere
    # after the hold, whatever the preview, commits, text or history say.
    played = {"banana", "split"}

    def heard_since(start):
        """Events after `start` that carry words: previews, commits, translation drafts."""
        return [e for e in events()[start:]
                if e["type"] in {"tentative", "commit", "translationPreview"}
                and any(isinstance(v, str) and v.strip() for k, v in e.items() if k != "type")]
    with open(feed_path, "a") as feed:
        feed.write("cmd held sentinel\n")
    pump(0.2)
    def play_held_fixture():
        player = subprocess.Popen(["pw-play", f"--target={SINK}", str(wake_clip)])
        check("audio plays entirely inside the hold", wait(lambda: player.poll() is not None, 15)
              and player.returncode == 0)
        pump(0.5)

    hold_right_ctrl(during=play_held_fixture)
    check("an unrecognized hold appears only in its command result",
          wait(lambda: bool(command_results(held_start)), 20)
          and command_results(held_start) == [{"kind": "notACommand", "heard": "held sentinel"}]
          and all("held sentinel" not in e.get("text", "") for e in events()[held_start:])
          and commits() == committed and text() == prefix)
    check("the audio played during the hold is in no preview, commit or text",
          not heard_since(held_start) and not played & set(words(text())) - set(words(prefix))
          and not any(played & set(words(json.dumps(e))) for e in events()[held_start:]
                      if e["type"] not in {"level", "state"}),
          f"{heard_since(held_start)!r}")

    # Stop must resolve in an unknown editor as well.
    stop_start = len(events())
    def clear_focus():
        unknown = ctypes.c_ulong(0)
        x11.XChangeProperty(display, x11.XDefaultRootWindow(display), active_window, 33, 32, 0,
                            ctypes.byref(unknown), 1)
        x11.XFlush(display)
        pump(0.1)

    with open(feed_path, "a") as feed:
        feed.write("cmd stop listening\n")
    pump(0.2)
    hold_right_ctrl(during=clear_focus)
    check("Stop with unknown focus ends capture", wait(lambda: states()[-1:] == ["idle"], 15)
          and command_results(stop_start) == [{"kind": "executed", "name": "Stop listening"}],
          f"{command_results(stop_start)!r} {log_path.read_text()[-800:]}")
    history_path = data / "history.json"
    check("history has the dictation", wait(history_path.exists, 10))
    entries = json.loads(history_path.read_text())["entries"] if history_path.exists() else []
    check("through Idle, the held audio is in no preview, commit, text or history",
          not heard_since(held_start) and text() == prefix
          and not any(played & set(words(json.dumps(e))) for e in events()[held_start:]
                      if e["type"] not in {"level", "state"})
          and all(words(entry["typedText"]).count("banana") == words(committed).count("banana")
                  and words(entry["originalText"]).count("banana") == words(committed).count("banana")
                  for entry in entries),
          f"{heard_since(held_start)!r} {entries!r}")
    check("the entry has the typed text, its language and delivery status",
          len(entries) == 1 and entries[0]["delivery"] == "delivered" and entries[0]["srcLang"] == "en"
          and entries[0]["mode"] == "dictation" and entries[0]["typedText"] == committed.strip()
          and entries[0]["originalText"] == committed.strip(),
          f"{entries}")
    # Repeat the sample isolation check on the translation path. This time
    # stop capture while Right Ctrl is still down.
    os.killpg(app.pid, signal.SIGTERM)
    app.wait(timeout=10)
    events_path.write_text("")
    feed_path.write_text("")
    settings.update(mode="translation", targetLang="es")
    (data / "settings.json").write_text(json.dumps(settings))
    view.get_buffer().set_text("")
    x11.XChangeProperty(display, x11.XDefaultRootWindow(display), active_window, 33, 32, 0,
                        ctypes.byref(xid), 1)
    x11.XFlush(display)
    app = launch()
    check("the translation app loads", wait(lambda: states()[-1:] == ["idle"], 90),
          log_path.read_text()[-600:])
    press(0xffe3, 0xffe1, 0x20)
    check("the translation session starts", wait(lambda: states()[-1:] == ["listening"], 10))
    source = "This is a test"
    with open(feed_path, "a") as feed:
        feed.write(f"say {source}\n")
    def translation_final():
        return [e for e in events() if e["type"] == "translationPreview" and e["isFinal"]]

    check("the source utterance is translated and delivered",
          wait(lambda: translation_final() and bool(text())
               and translation_final()[-1]["draft"] == text().strip(), 15))
    translated = first_translation = text()
    # An ordinary release in translation mode runs its command, in order, after the delivery.
    normal_start = len(events())
    with open(feed_path, "a") as feed:
        feed.write("cmd delete that\n")
    pump(0.2)
    hold_right_ctrl()
    check("a normal command release in translation mode erases the translated segment",
          wait(lambda: bool(command_results(normal_start)), 20)
          and command_results(normal_start) == [{"kind": "erased", "text": translated}]
          and text() == "",
          f"{text()!r} {command_results(normal_start)!r} {log_path.read_text()[-800:]}")
    with open(feed_path, "a") as feed:
        feed.write(f"say {source}\n")
    check("translation carries on after the command",
          wait(lambda: bool(text()) and translation_final()[-1]["draft"] == text().strip(), 15),
          f"{text()!r}")
    translated = text()
    translated_start = len(events())
    log_start = log_path.stat().st_size
    with open(feed_path, "a") as feed:
        feed.write("cmd stop listening\n")

    def stop_during_hold():
        play_held_fixture()
        press(0xffe3, 0xffe1, 0x20)
        check("the hotkey stops capture while Right Ctrl is still held",
              wait(lambda: states()[-1:] == ["idle"], 15))

    hold_right_ctrl(during=stop_during_hold)
    check("stopping during a hold emits no new text, translation or decoded command",
          text() == translated
          and not any(e["type"] in {"commit", "tentative", "translationPreview"}
                      for e in events()[translated_start:])
          and [r["kind"] for r in command_results(translated_start)] == ["refused"],
          f"{command_results(translated_start)!r} {log_path.read_text()[-1000:]}")
    # The fixture's trace prints each edge that reaches the engine. The hold's Down did; its Up
    # (and so its decode) never did, because the stop came first.
    hold_trace = log_path.read_text()[log_start:]
    check("the decoder is never invoked for a hold still open at Stop",
          "test input: Down" in hold_trace and "test input: Up" not in hold_trace
          and "stop listening" not in hold_trace, hold_trace[-800:])
    entries = json.loads(history_path.read_text())["entries"]
    translation = [entry for entry in entries if entry["mode"] == "translation"]
    # History records what was dictated, so the erased utterance is still in it. Nothing else is: the
    # audio played during the holds is not.
    check("translation history contains only the two source utterances and their delivered translations",
          len(translation) == 1 and words(translation[0]["originalText"]) == words(source) * 2
          and translation[0]["typedText"] == first_translation.strip() + translated.strip()
          and translation[0]["delivery"] == "delivered", f"{translation!r}")
    check("no panic in the app log", "panicked" not in log_path.read_text(), log_path.read_text()[-600:])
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
