#!/usr/bin/python3
"""Live check of talktype-dictate, without a human and without touching the desktop.

Runs on a private Xvfb display, types into GTK text views, and "speaks" by
playing FLEURS WAVs into a temporary PipeWire sink whose monitor is the mic.
Unloads the audio modules it loads; the default devices are not changed.

English gets the detailed checks; then one clip in each of the five languages
(with its error rate and the process's peak memory), then language switching,
then translation mode: en→es, en→zh, es→en, switching while translating, and
the refusal of Cantonese.

Also, on a private session bus with its own accessibility bus (AT-SPI), the
G8 checks of plan §4.5 for erase on X11: voice commands (hold Right Ctrl) that
delete words and segments, undo, and break lines, in all five scripts, in GTK
text views; and the refusals, which must leave the text alone. Dictated text and
commands are fed through `--test-feed`, so that the text is known; one check
holds the command key over real speech. Erasing is also tried where it must
refuse or can't be sure: text that merely looks like ours, an app that changes
the text or switches documents under it, focus that goes away and comes back, a
hung app, a toolkit it hasn't validated (GTK 4, tests/gtk4_field.py), and more
than 4096 characters of text. --only-g8 runs just these.

Needs: a release build, all models, Xvfb, dbus-daemon, at-spi2-core,
python3-gi (GTK 3), pactl, pw-play, xmodmap, uconv.
Run: /usr/bin/python3 core/talktype-desktop/tests/live_x11.py [--latency N]
--latency N also times N clips, from end of speech to the last text appearing
in the window, against plan gate G1's bars, in each of --modes (default
en,en:es,en:zh,es,zh: a source language, or source:target to translate; about
15 s per clip per mode). --only-latency skips everything else. The
clips end in digital silence, on which Silero VAD is slow to call speech over,
so p95 is pessimistic. --only-memory runs just the peak-memory checks: switching through all five
languages with Spanish dictated, and Spanish dictation translated to en and zh.
TALKTYPE_BIN runs another build.
"""
import array
import ast
import ctypes
import os
import re
import shutil
import signal
import statistics
import struct
import subprocess
import sys
import tempfile
import time
import unicodedata
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
BIN = Path(os.environ.get("TALKTYPE_BIN", ROOT / "core/target/release/talktype-dictate"))
CORPORA = ROOT / "models/cache/fleurs"
FLEURS = CORPORA / "en_us"
# In the order Ctrl+Shift+L cycles. The error bar only catches a broken
# pipeline: one clip says little about accuracy.
LANGUAGES = {  # code: (FLEURS subset, name, highest error rate)
    "en": ("en_us", "English", 0.35),
    "bn": ("bn_in", "Bengali", 0.50),
    "es": ("es_419", "Spanish", 0.35),
    "zh": ("cmn_hans_cn", "Mandarin", 0.40),
    "yue": ("yue_hant_hk", "Cantonese", 0.60),
}
# Per process, so that two runs of this test don't share an audio device.
SINK, SOURCE = f"talktype_test_sink_{os.getpid()}", f"talktype_test_mic_{os.getpid()}"
# Plan gate G1, text typed after a pause: the pause rule plus its allowance.
PAUSE_MS = 600
DICTATION_BARS = {"p50": PAUSE_MS + 150, "p95": PAUSE_MS + 300}
TRANSLATION_BARS = {"p95": PAUSE_MS + 500}
failures = []


def check(name, ok, detail=""):
    print(f"{'PASS' if ok else 'FAIL'} {name}" + (f"\n     {detail}" if detail else ""), flush=True)
    if not ok:
        failures.append(name)


def run(*args):
    return subprocess.run(args, capture_output=True, text=True, check=True).stdout.strip()


def cut_at_speech_end(path, to):
    """Copy a FLEURS WAV (16 kHz mono float), ending it where the speech does:
    after the last 10 ms louder than a tenth of the clip's loud parts. Only
    silence follows when it is played, so the end is known exactly. Returns the
    copy's length in seconds."""
    data = path.read_bytes()
    at = 12
    while data[at:at + 4] != b"data":
        if data[at:at + 4] == b"fmt ":
            assert struct.unpack_from("<HHI", data, at + 8) == (3, 1, 16000), path
        at += 8 + int.from_bytes(data[at + 4:at + 8], "little")
    samples = array.array("f", data[at + 8:at + 8 + int.from_bytes(data[at + 4:at + 8], "little")])
    levels = [sum(s * s for s in samples[i:i + 160]) ** 0.5 for i in range(0, len(samples), 160)]
    loud = sorted(levels)[int(len(levels) * 0.95)]
    end = (max(i for i, level in enumerate(levels) if level > loud / 10) + 1) * 160
    body = samples[:end].tobytes()
    chunks = data[8:at] + b"data" + len(body).to_bytes(4, "little") + body
    to.write_bytes(b"RIFF" + len(chunks).to_bytes(4, "little") + chunks)
    return len(body) / 4 / 16000


def memory_mb(pid):
    status = Path(f"/proc/{pid}/status").read_text()
    return {key: int(re.search(rf"{key}:\s+(\d+)", status)[1]) // 1024 for key in ("VmRSS", "VmHWM")}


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


def units(lang, text):
    """What an error rate counts, normalised as in talktype-cli: words, or for
    Chinese, characters in Simplified script."""
    text = unicodedata.normalize("NFC", text).lower()
    punctuation = lambda c: unicodedata.category(c).startswith("P")
    if lang in ("zh", "yue"):
        text = subprocess.run(["uconv", "-f", "UTF-8", "-t", "UTF-8", "-x", "Hant-Hans"],
                              input=text, capture_output=True, text=True, check=True).stdout
        return [c for c in text if not c.isspace() and not punctuation(c)]
    return "".join(" " if punctuation(c) and c not in "'’" else c for c in text).split()


def error_rate(lang, reference, hypothesis):
    r, h = units(lang, reference), units(lang, hypothesis)
    row = list(range(len(h) + 1))
    for i, a in enumerate(r, 1):
        diagonal, row[0] = row[0], i
        for j, b in enumerate(h, 1):
            diagonal, row[j] = row[j], min(row[j] + 1, row[j - 1] + 1, diagonal + (a != b))
    return row[-1] / len(r)


def rust_string(literal):
    """The value of a Rust string literal, as {:?} prints it."""
    unicode_escape = lambda m: chr(int(m[1], 16))
    return ast.literal_eval(re.sub(r"\\u\{([0-9a-f]+)\}", unicode_escape, literal))


def committed(log):
    """The text core committed, from the "typed:" lines."""
    return "".join(map(rust_string, re.findall(r'typed: (".*")\n', log)))


def originals(log):
    """The source segments that were translated."""
    return list(map(rust_string, re.findall(r'original: (".*") \(translated in', log)))


read_fd, write_fd = os.pipe()
xvfb = subprocess.Popen(["Xvfb", "-displayfd", str(write_fd)], pass_fds=[write_fd],
                        stderr=subprocess.DEVNULL)
os.close(write_fd)
os.environ.update(DISPLAY=":" + os.read(read_fd, 16).decode().strip(),
                  GDK_BACKEND="x11", GTK_IM_MODULE="gtk-im-context-simple")
os.environ.pop("WAYLAND_DISPLAY", None)
os.environ.pop("NO_AT_BRIDGE", None)
os.environ.pop("AT_SPI_BUS_ADDRESS", None)
# A private session bus, and so a private accessibility bus: the activated
# at-spi-bus-launcher puts its socket under this daemon's XDG_RUNTIME_DIR.
bus_dir = tempfile.mkdtemp(prefix="talktype-test-bus-")
os.chmod(bus_dir, 0o700)
bus_read, bus_write = os.pipe()
session_bus = subprocess.Popen(["dbus-daemon", "--session", "--nofork", f"--print-address={bus_write}"],
                               pass_fds=[bus_write], env={**os.environ, "XDG_RUNTIME_DIR": bus_dir})
os.close(bus_write)
os.environ["DBUS_SESSION_BUS_ADDRESS"] = os.read(bus_read, 256).decode().strip()
modules, processes = [], []
try:
    import gi
    gi.require_version("Gtk", "3.0")
    gi.require_version("GdkX11", "3.0")
    from gi.repository import GdkX11, GLib, Gtk  # noqa: F401  (GdkX11 adds get_xid)

    x11 = ctypes.CDLL("libX11.so.6")
    xtst = ctypes.CDLL("libXtst.so.6")
    x11.XOpenDisplay.restype = ctypes.c_void_p
    x11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    x11.XFlush.argtypes = [ctypes.c_void_p]
    xtst.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
    xtst.XTestFakeButtonEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
    x11.XSetInputFocus.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]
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
    def wait(condition, seconds):
        deadline = time.time() + seconds
        while not condition() and time.time() < deadline:
            pump(0.02)
        return condition()

    def start(*args):
        """Run talktype-dictate; returns it and a function reading its stderr."""
        log = tempfile.NamedTemporaryFile("w+", suffix=".log", delete=False)
        child = subprocess.Popen([BIN, *args], stderr=log,
                                 env={**os.environ, "PIPEWIRE_NODE": SOURCE})
        processes.append(child)
        output = lambda: Path(log.name).read_text()
        wait(lambda: "ready:" in output() or child.poll() is not None, 30)
        return child, output

    def quit(child):
        child.send_signal(signal.SIGINT)
        wait(lambda: child.poll() is not None, 10)
        return child.poll()

    def play(name, corpus=FLEURS):
        child = subprocess.Popen(["pw-play", f"--target={SINK}", str(corpus / name)])
        while child.poll() is None:
            pump(0.05)

    def read_references(corpus):
        lines = (corpus / "references.tsv").read_text().splitlines()
        return dict(line.split("\t")[:2] for line in lines)

    def wake_check():
        """\"Hey TalkType, <command>\" spoken after dictation, through the virtual mic (plan §4.2, G9): the
        phrase is never typed; a command runs; what is not a command is typed as text; the phrase alone does nothing.
        Synthetic clips: tools/wake/make_live_clip.py."""
        live = ROOT / "models/cache/wake/live"
        if not (ROOT / "models/cache/wake/wake.bin").exists() or not live.exists():
            print("SKIP wake word: no models/cache/wake/wake.bin or live clips")
            return
        focus(first)
        for voice in ("am_michael", "bf_emma"):
            clear(first)
            child, log = start("--wake")
            check(f"wake ({voice}): starts with the wake model", "ready:" in log() and child.poll() is None, log())
            hotkey()
            pump(1.0)
            play(clips[0])
            pump(3.0)  # a pause: the dictation is typed before the phrase is said
            before = text(first)
            check(f"wake ({voice}): dictation typed first", len(before.split()) > 5, repr(before))
            play(f"{voice}_hey_delete_that.wav", live)
            pump(5.0)
            after = text(first)
            print(f"     before: {before!r}\n     after:  {after!r}")
            check(f"wake ({voice}): \"Hey TalkType, delete that\" erases the last segment",
                  len(after) < len(before) and before.startswith(after), f"{before!r} -> {after!r}")
            check(f"wake ({voice}): the phrase and the command are not typed",
                  not re.search(r"hey,? talk|talk ?type|delete that", after.lower()), repr(after))
            before = after
            play(f"{voice}_hey_banana.wav", live)
            pump(6.0)
            after = text(first)
            check(f"wake ({voice}): what is not a command is typed as text, without the phrase",
                  "banana" in after.lower()[len(before):] and not re.search(r"hey|talk ?type", after.lower()[len(before):]),
                  repr(after[len(before):]))
            check(f"wake ({voice}): and says so", "No command recognized. Typed as text." in log(), log()[-400:])
            before = after
            play(f"{voice}_hey_nothing.wav", live)
            pump(4.0)
            check(f"wake ({voice}): the phrase alone types nothing", text(first) == before, repr(text(first)[len(before):]))
            play(clips[1])
            pump(3.0)
            check(f"wake ({voice}): dictation carries on afterwards", len(text(first)) > len(before) + 10, repr(text(first)[len(before):]))
            hotkey()
            pump(2.0)
            check(f"wake ({voice}): quits cleanly", quit(child) == 0)
            print("\n--- talktype-dictate output ---\n" + log().replace("\r\x1b[K", "\n")[-7000:])

    def latency(count, modes):
        clip_dir = Path(tempfile.mkdtemp())
        for mode in modes:
            source, _, target = mode.partition(":")
            corpus = CORPORA / LANGUAGES[source][0]
            label = f"{source}→{target}" if target else f"{source} dictation"
            child, output = start("--lang", source, *(["--translate-to", target] if target else []))
            focus(first)
            clear(first)
            hotkey()
            pump(1.0)
            times, silent = [], 0
            for name in sorted(read_references(corpus))[:count]:
                length = cut_at_speech_end(corpus / name, clip_dir / name)
                last, changed, quiet_since = text(first), None, None
                started = time.time()
                player = subprocess.Popen(["pw-play", f"--target={SINK}", str(clip_dir / name)])
                # Until 3 s after the clip has played.
                while quiet_since is None or time.time() - quiet_since < 3:
                    pump(0.01)
                    if text(first) != last:
                        last, changed = text(first), time.time()
                    if quiet_since is None and player.poll() is not None:
                        quiet_since = time.time()
                if changed is None:
                    silent += 1
                    continue
                times.append((changed - started - length) * 1000)
            memory = memory_mb(child.pid)
            hotkey()
            pump(1.0)
            quit(child)
            times.sort()
            rank = lambda percent: times[-(-len(times) * percent // 100) - 1]  # nearest rank
            measured = {"p50": statistics.median(times), "p95": rank(95)}
            print(f"     [{label}] end of speech to typed, {len(times)} clips ({silent} typed nothing): "
                  f"p50 {measured['p50']:.0f} ms, p95 {measured['p95']:.0f} ms, "
                  f"min {times[0]:.0f}, max {times[-1]:.0f}; memory (MB) {memory}")
            print(f"     [{label}] all: {' '.join(f'{t:.0f}' for t in times)}")
            if target:
                mt_ms = sorted(int(m) for m in re.findall(r"translated in (\d+) ms", output()))
                print(f"     [{label}] MT alone, {len(mt_ms)} segments: "
                      f"p50 {statistics.median(mt_ms):.0f} ms, max {mt_ms[-1]} ms")
            for percentile, bar in (TRANSLATION_BARS if target else DICTATION_BARS).items():
                check(f"[{label}] latency {percentile} within {bar} ms",
                      measured[percentile] <= bar, f"{measured[percentile]:.0f} ms")

    def memory_runs():
        """Peak RSS of the worst cases: Spanish, alone and translated, and a switching run."""
        corpus = CORPORA / LANGUAGES["es"][0]
        longest = sorted(corpus.glob("*.wav"), key=lambda p: -p.stat().st_size)[:2]

        def dictate_wav(output, wavs):
            focus(first)
            clear(first)
            stops = output().count("dictation off")
            hotkey()
            pump(1.0)
            for wav in wavs:
                play(wav.name, corpus)
            hotkey()
            wait(lambda: output().count("dictation off") > stops, 90)
            pump(1.0)

        def peak(child):
            return memory_mb(child.pid)["VmHWM"]

        print("\npeak RSS, MiB")
        for options in (["--lang", "es"], ["--lang", "es", "--translate-to", "en"],
                        ["--lang", "es", "--translate-to", "zh"]):
            child, output = start(*options)
            dictate_wav(output, longest)
            print(f"     {' '.join(options[2:]) or 'es'}: {peak(child)}")
            quit(child)
        # en, bn, es (dictated), zh, yue, en again.
        child, output = start()
        for count, lang in enumerate(list(LANGUAGES)[1:] + ["en"], 1):
            press(0xffe3, 0xffe1, 0x6c)
            wait(lambda: output().count("switched in") >= count, 30)
            if lang == "es":
                dictate_wav(output, longest)
                print(f"     switching: after dictating Spanish: {peak(child)}")
        print(f"     switching through all five, Spanish dictated: {peak(child)}")
        quit(child)

    # --- G8: verified erase on X11 (plan §4.5, §8) ---
    CONTROL_R = 0xffe4

    def command_key(seconds=0.4, during=None, used=False):
        """Hold Right Ctrl for a while, as a person speaking a command would."""
        code = x11.XKeysymToKeycode(display, CONTROL_R)
        xtst.XTestFakeKeyEvent(display, code, 1, 0)
        x11.XFlush(display)
        pump(seconds / 2)
        if during:
            during()
        if used:
            press(0x63)  # Ctrl+C: a shortcut, not a command
        pump(seconds / 2)
        xtst.XTestFakeKeyEvent(display, code, 0, 0)
        x11.XFlush(display)
        pump(0.2)

    def new_editor(fields=1):
        """A fresh window (so a fresh editor for the program) and its text view(s)."""
        window = Gtk.Window()
        window.set_default_size(600, 200)
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        views = [Gtk.TextView() for _ in range(fields)]
        for view in views:
            view.set_wrap_mode(Gtk.WrapMode.WORD)
            box.pack_start(view, True, True, 0)
        window.add(box)
        window.show_all()
        pump(0.5)
        return [(window, view) for view in views]

    def focus_view(target):
        focus(target)
        pump(0.3)

    class Live:
        """One talktype-dictate, fed words to dictate and commands to hear."""

        RESULT = re.compile(r"erased:|put back:|line break|Can't|Nothing to|Wait:|Not a command|"
                            r"only \d+ confirmed|dictation off|held too long|Command cancelled")

        def __init__(self, *args):
            self.feed_path = tempfile.NamedTemporaryFile(suffix=".feed", delete=False).name
            self.child, self.output = start(*args, "--test-feed", self.feed_path)

        def send(self, line):
            with open(self.feed_path, "a") as feed:
                feed.write(line + "\n")

        def begin(self):
            hotkey()
            wait(lambda: "dictation on" in self.output(), 10)

        def say(self, words):
            typed = self.output().count("typed:")
            self.send("say " + words)
            wait(lambda: self.output().count("typed:") > typed, 20)
            pump(0.3)

        def command(self, phrase, expect_result=True, **keys):
            """Hold the command key over `phrase`; the log it produced."""
            mark = len(self.output())
            self.send("cmd " + phrase)
            pump(0.2)
            command_key(**keys)
            if expect_result:
                wait(lambda: self.RESULT.search(self.output()[mark:]), 15)
            pump(0.5)
            return self.output()[mark:]

    stats = dict(erases=0, erased_ok=0, refusals=0, refused_ok=0, wrong=0)

    def erase_case(name, target, live, phrase, wanted, **keys):
        """A valid erase, which must leave exactly `wanted`."""
        before = text(target)
        log = live.command(phrase, **keys)
        after = text(target)
        stats["erases"] += 1
        ok = after == wanted
        stats["erased_ok"] += ok
        stats["wrong"] += (not ok) and after != before
        check(name, ok, f"before {before!r}\n     after  {after!r}\n     wanted {wanted!r}\n     log {log!r}")
        return after

    def erase_shape(name, target, live, phrase, shorter):
        """A valid erase of text whose words are the dictionary's (Chinese): what is
        left must be a shorter start of what was there, and a little must go."""
        before = text(target)
        log = live.command(phrase)
        after = text(target)
        stats["erases"] += 1
        ok = before.startswith(after) and 0 < len(before) - len(after) <= shorter
        stats["erased_ok"] += ok
        stats["wrong"] += (not ok) and after != before
        check(name, ok, f"before {before!r}\n     after  {after!r}\n     log {log!r}")
        return after

    def refuse_case(name, target, live, phrase, message, **keys):
        """A command that must be refused, with `message`, and change nothing."""
        before = text(target)
        log = live.command(phrase, **keys)
        after = text(target)
        stats["refusals"] += 1
        ok = after == before and re.search(message, log)
        stats["refused_ok"] += bool(ok)
        stats["wrong"] += after != before
        check(name, bool(ok), f"before {before!r}\n     after  {after!r}\n     log {log!r}")

    # Per language: two utterances, the native command phrases (as recognized: the
    # Cantonese ones in Traditional characters), and whether words are spaces.
    G8_LANGUAGES = {
        "en": dict(say=["Hello brave", "new world."], del1="delete word", del2="delete two words",
                   segment="delete that", undo="undo", line="new line", many="delete 20 words"),
        "bn": dict(say=["আমি বাংলায়", "ব্যবহার করি সংস্কৃতি।"], del1="শব্দ মুছুন", del2="দুটি শব্দ মুছুন",
                   segment="ওটা মুছুন", undo="আনডু", line="নতুন লাইন", many="২০টি শব্দ মুছুন"),
        "es": dict(say=["¿Cómo estás", "hoy amigo?"], del1="Borrar palabra.", del2="borra dos palabras",
                   segment="borra eso", undo="deshacer", line="nueva línea", many="borra veinte palabras"),
        "zh": dict(say=["今天 天气", "很好 我们 去 公园"], del1="删除一个词", del2="删除两个词",
                   segment="删除那个", undo="撤销", line="换行", many="删除二十个词"),
        "yue": dict(say=["今日 天氣", "好好 我哋 去 公園"], del1="刪走一個詞", del2="刪走兩個詞",
                    segment="刪走嗰個", undo="還原", line="換行", many="刪除二十個詞"),
    }

    def g8_language(lang, spec):
        live = Live("--lang", lang)
        spaced = lang not in ("zh", "yue")
        join = (lambda parts: " ".join(parts)) if spaced else (lambda parts: "".join(p.replace(" ", "") for p in parts))
        first, second = spec["say"]
        [target] = new_editor()
        focus_view(target)
        live.begin()
        refuse_case(f"{lang}: erase with nothing typed is refused", target, live, spec["del1"], r"Nothing to erase")
        refuse_case(f"{lang}: undo with nothing to undo is refused", target, live, spec["undo"], r"Nothing to undo")
        live.say(first)
        live.say(second)
        whole = text(target)
        check(f"{lang}: the two utterances are typed as one text", whole == join([first, second]),
              f"{whole!r}")
        refuse_case(f"{lang}: asking for more words than there are is refused", target, live, spec["many"],
                    r"only \d+ confirmed")
        if spaced:
            words = whole.split(" ")
            one = erase_case(f"{lang}: delete word", target, live, spec["del1"], " ".join(words[:-1]))
            two = erase_case(f"{lang}: delete two words", target, live, spec["del2"], " ".join(words[:-3]))
            back2 = erase_case(f"{lang}: undo puts the two words back", target, live, spec["undo"], one)
            erase_case(f"{lang}: undo puts the last word back", target, live, spec["undo"], whole)
        else:
            one = erase_shape(f"{lang}: delete word", target, live, spec["del1"], 6)
            two = erase_shape(f"{lang}: delete two words", target, live, spec["del2"], 12)
            erase_case(f"{lang}: undo puts the two words back", target, live, spec["undo"], one)
            erase_case(f"{lang}: undo puts the last word back", target, live, spec["undo"], whole)
        refuse_case(f"{lang}: nothing is left to undo", target, live, spec["undo"], r"Nothing to undo")
        erase_case(f"{lang}: delete that takes the last utterance", target, live, spec["segment"],
                   join([first]))
        erase_case(f"{lang}: undo puts the utterance back", target, live, spec["undo"], whole)
        erase_case(f"{lang}: new line", target, live, spec["line"], whole + "\n")
        erase_case(f"{lang}: undo removes the line break", target, live, spec["undo"], whole)
        erase_case(f"{lang}: delete that, delete that", target, live, spec["segment"], join([first]))
        erase_case(f"{lang}: the first utterance too", target, live, spec["segment"], "")
        check(f"{lang}: the ledger and the window agree all along (no 'text changed' refusal)",
              "the text changed" not in live.output(), live.output()[-600:])
        check(f"{lang}: quits cleanly", quit(live.child) == 0)

    def g8():
        print("\nG8: verified erase on X11 through AT-SPI")
        for lang, spec in G8_LANGUAGES.items():
            g8_language(lang, spec)

        live = Live()
        # An emoji ZWJ sequence stays whole.
        [target] = new_editor()
        focus_view(target)
        live.begin()
        family = "\U0001F468‍\U0001F469‍\U0001F467"
        live.say(f"family {family} photo")
        check("emoji: typed with the ZWJ sequence", text(target) == f"family {family} photo", repr(text(target)))
        erase_case("emoji: delete word", target, live, "delete word", f"family {family}")
        erase_case("emoji: delete word takes the whole sequence", target, live, "delete word", "family")
        erase_case("emoji: undo", target, live, "undo", f"family {family}")
        erase_case("emoji: undo again", target, live, "undo", f"family {family} photo")
        erase_case("emoji: delete two words", target, live, "delete 2 words", "family")

        # Two fields in one window: after the focus moves, what was typed in the
        # first can't be erased from the second, nor from the first again.
        a, b = new_editor(2)
        focus_view(a)
        live.say("Dictated in the first field.")
        focus_view(b)
        text_b = text(b)
        refuse_case("focus change: delete that in the other field is refused", b, live, "delete that",
                    r"Nothing to erase")
        check("focus change: the first field is untouched", text(a) == "Dictated in the first field.", text(a))
        live.say("Second field words.")
        erase_case("focus change: what is typed in the new field is erasable there", b, live, "delete that", text_b)
        focus_view(a)
        refuse_case("focus change: back in the first field nothing is erasable", a, live, "delete that",
                    r"Nothing to erase")

        # What a person or an app did to the text since: all refused, nothing erased.
        def scenario(name, change, message=r"Can't erase here: the text changed|Nothing to erase|can't be confirmed"):
            [target] = new_editor()
            focus_view(target)
            live.say("Alpha beta gamma delta.")
            buffer = target[1].get_buffer()
            change(buffer)
            pump(0.3)
            refuse_case(f"changed since: {name}: delete word is refused", target, live, "delete word", message)
            refuse_case(f"changed since: {name}: delete that is refused", target, live, "delete that", message)

        scenario("the user typed at the caret", lambda buf: buf.insert_at_cursor("!"))
        scenario("the caret moved to the start", lambda buf: buf.place_cursor(buf.get_start_iter()))
        scenario("the caret moved back a word", lambda buf: buf.place_cursor(buf.get_iter_at_offset(11)))
        scenario("a selection", lambda buf: buf.select_range(buf.get_iter_at_offset(6), buf.get_end_iter()))
        scenario("the whole text selected", lambda buf: buf.select_range(buf.get_start_iter(), buf.get_end_iter()))

        def autocorrect(buf):
            buf.set_text("Alpha beta gamma Delta.")
            buf.place_cursor(buf.get_end_iter())
        scenario("an app changed a word (autocorrect)", autocorrect)

        def deleted_tail(buf):
            end = buf.get_end_iter()
            start = buf.get_iter_at_offset(buf.get_char_count() - 6)
            buf.delete(start, end)
        scenario("the user deleted the tail", deleted_tail)

        def emptied(buf):
            buf.set_text("")
        scenario("the user cleared the field", emptied)

        # Text that only looks like ours, or is not where we left it. Each is refused
        # and nothing is erased, though the text before the caret still ends with it.
        refusal = r"Can't erase here: the text changed|Nothing to erase|can't be confirmed"
        [target] = new_editor()
        focus_view(target)
        buffer = target[1].get_buffer()
        buffer.set_text("alpha ")  # typed by hand
        buffer.place_cursor(buffer.get_end_iter())
        pump(0.3)
        live.say("alpha")
        check("manual duplicate: both copies are there", text(target) == "alpha alpha", repr(text(target)))
        buffer.place_cursor(buffer.get_iter_at_offset(5))  # right after the one typed by hand
        pump(0.3)
        refuse_case("manual duplicate: delete that after the hand-typed copy is refused", target, live,
                    "delete that", refusal)
        refuse_case("manual duplicate: delete word after the hand-typed copy is refused", target, live,
                    "delete word", refusal)

        def rewritten(buf):
            # An app rewrites the first letter: same length, same caret, same end.
            buf.delete(buf.get_start_iter(), buf.get_iter_at_offset(1))
            buf.insert(buf.get_start_iter(), "X")
            buf.place_cursor(buf.get_end_iter())
        scenario("an app rewrote the start (same length, caret and end)", rewritten)

        def prepended(buf):
            buf.insert(buf.get_start_iter(), "Prefix: ")
            buf.place_cursor(buf.get_end_iter())
        scenario("an app put text in front", prepended)

        # The widget is given another document: the text and the caret are as they were.
        [target] = new_editor()
        focus_view(target)
        live.say("Alpha beta.")
        erase_case("document switch: delete that", target, live, "delete that", "")
        buffer = target[1].get_buffer()
        buffer.set_text("another document")
        buffer.set_text("")
        pump(0.3)
        refuse_case("document switch: undo into the other document is refused", target, live, "undo",
                    r"Can't erase here: the text changed|Nothing to undo")
        live.say("Gamma delta.")
        buffer.set_text("x")
        buffer.set_text("")
        pump(0.3)
        buffer.insert_at_cursor("Gamma delta.")  # even the same text, from somewhere else
        pump(0.3)
        refuse_case("document switch: same text, other document: delete that is refused", target, live,
                    "delete that", refusal)

        # Focus leaves and comes back between two looks of the program.
        a, b = new_editor(2)
        focus_view(a)
        live.say("Dictated in the first field.")
        b[1].grab_focus()
        a[1].grab_focus()
        pump(0.4)
        refuse_case("focus A, B, A: delete that is refused", a, live, "delete that", refusal)
        check("focus A, B, A: the second field is untouched", text(b) == "", repr(text(b)))

        # A hung application: the edit may or may not have happened. It is not reported
        # as done, and nothing else is erased on trust.
        [target] = new_editor()
        focus_view(target)
        live.say("Alpha beta gamma.")
        buffer = target[1].get_buffer()
        slow = buffer.connect("delete-range", lambda *args: time.sleep(2.3))
        log = live.command("delete word")
        buffer.disconnect(slow)
        pump(3.0)
        check("hung app: the outcome is reported as uncertain, not as erased",
              "Can't tell whether it was erased" in log and 'erased: "' not in log, log)
        check("hung app: the app did the one erase it was asked for", text(target) == "Alpha beta", repr(text(target)))
        refuse_case("hung app: nothing is erased on trust afterwards", target, live, "delete word", refusal)
        refuse_case("hung app: nor undone", target, live, "undo", refusal + r"|Nothing to undo")

        # Our keys are swallowed, and something else puts the same text there a
        # moment later: it was not typed by us, so it is not erasable.
        [target] = new_editor()
        focus_view(target)
        buffer = target[1].get_buffer()
        fired = []

        def swallow(widget, event):
            if not fired:
                fired.append(True)
                GLib.timeout_add(350, lambda: buffer.insert_at_cursor("alpha") and False)
            return True
        swallowing = target[1].connect("key-press-event", swallow)
        live.say("alpha")
        pump(1.0)
        target[1].disconnect(swallowing)
        check("swallowed keys: the text that came from elsewhere is there", text(target) == "alpha", repr(text(target)))
        refuse_case("swallowed keys: it is not ours to erase: delete that is refused", target, live, "delete that",
                    refusal)
        refuse_case("swallowed keys: nor delete word", target, live, "delete word", refusal)

        # The user's caret, if it moved after an undo put the text back, stays where it is.
        [target] = new_editor()
        focus_view(target)
        live.say("Alpha beta gamma.")
        whole = text(target)
        erase_case("undo caret: delete word", target, live, "delete word", "Alpha beta")
        buffer = target[1].get_buffer()
        moved = buffer.connect_after("insert-text", lambda buf, *args: buf.place_cursor(buf.get_start_iter()))
        erase_case("undo caret: undo puts the word back", target, live, "undo", whole)
        buffer.disconnect(moved)
        check("undo caret: the caret is where the user put it, not moved to the end",
              buffer.get_property("cursor-position") == 0, str(buffer.get_property("cursor-position")))
        refuse_case("undo caret: nothing is erasable from there", target, live, "delete word", refusal)

        # A run of regional indicators longer than the window: where the pairs start is unknown.
        flag_half = "\U0001F1E6"
        [target] = new_editor()
        focus_view(target)
        buffer = target[1].get_buffer()
        buffer.set_text(flag_half * 4097)
        buffer.place_cursor(buffer.get_end_iter())
        pump(0.3)
        live.say(flag_half * 2)
        check("flags: two more indicators are typed", text(target) == flag_half * 4099, str(len(text(target))))
        refuse_case("flags: a cut that may fall inside a flag, past the window, is refused", target, live,
                    "delete word", refusal)

        # A command is for the editor that had focus when its key went down and came up.
        a, b = new_editor(2)
        focus_view(a)
        live.say("Dictated here.")
        log = live.command("delete that", during=lambda: b[1].grab_focus())
        check("command focus: moved while the key was held: cancelled, nothing erased",
              "Command cancelled" in log and text(a) == "Dictated here.", f"{text(a)!r}\n     {log!r}")
        focus_view(a)
        live.send("delay 1500")
        mark = len(live.output())
        live.send("cmd delete that")
        pump(0.2)
        command_key()
        focus_view(b)  # while the command is still being heard
        wait(lambda: live.RESULT.search(live.output()[mark:]), 15)
        pump(0.5)
        live.send("delay 0")
        check("command focus: moved after the key came up: cancelled, nothing erased",
              "Command cancelled: the focus moved" in live.output()[mark:] and text(a) == "Dictated here."
              and text(b) == "", f"{text(a)!r} {text(b)!r}\n     {live.output()[mark:]!r}")
        stats["refusals"] += 2
        stats["refused_ok"] += 2 if text(a) == "Dictated here." else 0
        stats["wrong"] += text(a) != "Dictated here."

        # More than 4096 characters before the caret: the read-back is a window.
        [target] = new_editor()
        focus_view(target)
        buffer = target[1].get_buffer()
        buffer.set_text("lorem ipsum " * 400)
        buffer.place_cursor(buffer.get_end_iter())
        pump(0.3)
        live.say("Alpha beta gamma.")
        whole = text(target)
        check("long text: dictated at the end of 4800 characters", whole == "lorem ipsum " * 400 + "Alpha beta gamma.",
              repr(whole[-60:]))
        erase_case("long text: delete two words", target, live, "delete two words", whole[:-len(" beta gamma.")])
        erase_case("long text: undo puts them back (past 4096 characters)", target, live, "undo", whole)
        check("long text: and the caret is after them",
              target[1].get_buffer().get_property("cursor-position") == len(whole))
        erase_case("long text: delete that takes the utterance", target, live, "delete that", "lorem ipsum " * 400)

        # A field that can't be read back (a password field): typing works, erasing doesn't.
        password_window = Gtk.Window()
        entry = Gtk.Entry()
        entry.set_visibility(False)
        password_window.add(entry)
        password_window.show_all()
        pump(0.5)
        window = password_window.get_window()
        window.focus(0)
        entry.grab_focus()
        xid = ctypes.c_ulong(window.get_xid())
        x11.XChangeProperty(display, x11.XDefaultRootWindow(display), active_window, 33, 32, 0,
                            ctypes.byref(xid), 1)
        x11.XFlush(display)
        pump(0.6)
        live.say("secret words")
        check("unreadable field: the words are typed", entry.get_text() == "secret words", repr(entry.get_text()))
        log = live.command("delete word")
        check("unreadable field: delete word is refused, nothing erased",
              entry.get_text() == "secret words" and re.search(r"can't be confirmed|use the app's Undo", log), log)
        stats["refusals"] += 1
        stats["refused_ok"] += entry.get_text() == "secret words"

        # Not a command; a shortcut; stop.
        [target] = new_editor()
        focus_view(target)
        live.say("Keep these words.")
        refuse_case("not a command: other words are not typed", target, live, "the weather is nice today",
                    r"Not a command")
        refuse_case("not a command: near-miss phrase", target, live, "please delete that", r"Not a command")
        refuse_case("not a command: a phrase with the wrong number", target, live, "delete 21 words",
                    r"Not a command")
        for count in ("-2", "+2", "2.0", "2,0"):
            refuse_case(f"not a command: the count {count} is not an unsigned integer", target, live,
                        f"delete {count} words", r"Not a command")
        refuse_case("command key held too long: nothing is run, nor a prefix of it", target, live,
                    "delete that", r"held too long", seconds=16)
        log = live.command("delete that", used=True, expect_result=False)
        check("Right Ctrl with another key is a shortcut, not a command",
              text(target) == "Keep these words." and "heard" not in log and "erased" not in log, log)

        def click():
            xtst.XTestFakeButtonEvent(display, 1, 1, 0)
            xtst.XTestFakeButtonEvent(display, 1, 0, 0)
            x11.XFlush(display)
        log = live.command("delete that", during=click, expect_result=False)
        check("Right Ctrl with a mouse click is a shortcut, not a command",
              text(target) == "Keep these words." and "heard" not in log and "erased" not in log, log)
        erase_case("a command still works after that", target, live, "delete that", "")
        erase_case("undo after a shortcut", target, live, "undo", "Keep these words.")
        # The command key is watched, not grabbed: Right Ctrl+A still reaches the app.
        press(CONTROL_R, 0x61)
        check("the command key does not steal Ctrl from the app: Right Ctrl+A selected all",
              target[1].get_buffer().get_has_selection())

        # New lines.
        [target] = new_editor()
        focus_view(target)
        live.say("Dear Sam,")
        erase_case("paragraph: new paragraph is two line breaks", target, live, "new paragraph", "Dear Sam,\n\n")
        live.say("Hello.")
        check("paragraph: dictation goes on after the break, without a space",
              text(target) == "Dear Sam,\n\nHello.", repr(text(target)))
        refuse_case("paragraph: undo can't remove a break that has text after it", target, live, "undo",
                    r"Nothing to undo")
        erase_case("paragraph: delete word leaves the breaks", target, live, "delete word", "Dear Sam,\n\n")
        erase_case("paragraph: undo", target, live, "undo", "Dear Sam,\n\nHello.")

        # A line break typed on its own never goes with a word or an utterance.
        [target] = new_editor()
        focus_view(target)
        live.say("Dear Sam,")
        erase_case("line break: new line", target, live, "new line", "Dear Sam,\n")
        refuse_case("line break: delete word would take the break too: refused", target, live, "delete word",
                    r"past a line break")
        refuse_case("line break: delete that would take the break too: refused", target, live, "delete that",
                    r"past a line break")
        live.say("Hello there.")
        erase_case("line break: delete word after the break", target, live, "delete word", "Dear Sam,\nHello")
        refuse_case("line break: two words would reach back over the break: refused", target, live,
                    "delete 3 words", r"past a line break")

        log = live.command("stop listening")
        pump(0.5)
        check("the stop command ends capture", "dictation off" in live.output()[-400:], log)
        check("quits cleanly", quit(live.child) == 0)

        # A toolkit whose offsets are not validated: read, never edited.
        field = subprocess.Popen([sys.executable, str(Path(__file__).with_name("gtk4_field.py"))],
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        processes.append(field)
        try:
            xid = int(field.stdout.readline())
            x11.XSetInputFocus(display, xid, 2, 0)
            xid_value = ctypes.c_ulong(xid)
            x11.XChangeProperty(display, x11.XDefaultRootWindow(display), active_window, 33, 32, 0,
                                ctypes.byref(xid_value), 1)
            x11.XFlush(display)
            pump(1.0)
            live = Live()
            live.begin()
            live.say("alpha beta gamma")

            def gtk4_text():
                field.stdin.write("\n")
                field.stdin.flush()
                return ast.literal_eval(field.stdout.readline())
            check("GTK 4: the words are typed", gtk4_text() == "alpha beta gamma", gtk4_text())
            expected = "alpha beta gamma"
            for phrase in ("delete word", "delete that"):
                log = live.command(phrase)
                stats["refusals"] += 1
                ok = gtk4_text() == expected and "use the app's Undo" in log
                stats["refused_ok"] += ok
                stats["wrong"] += gtk4_text() != expected
                check(f"GTK 4: {phrase} is refused with 'use the app's Undo', nothing erased", ok,
                      f"{gtk4_text()!r}\n     log {log!r}")
                # Dictate again: what is typed is read, so that it is the editing that is refused.
                live.say("again")
                expected += " again"
            check("GTK 4: quits cleanly", quit(live.child) == 0)
        finally:
            field.stdin.close()
            field.wait(timeout=10)

        # Command audio stays out of dictation when dictation stops with the key held.
        live = Live()
        [target] = new_editor()
        focus_view(target)
        live.begin()
        code = x11.XKeysymToKeycode(display, CONTROL_R)
        xtst.XTestFakeKeyEvent(display, code, 1, 0)
        x11.XFlush(display)
        pump(0.5)
        speech = subprocess.Popen(["pw-play", f"--target={SINK}", str(FLEURS / clips[0])])
        pump(3.0)
        hotkey()  # stops dictation, with Right Ctrl still down
        wait(lambda: "dictation off" in live.output(), 15)
        wait(lambda: speech.poll() is not None, 30)
        xtst.XTestFakeKeyEvent(display, code, 0, 0)
        x11.XFlush(display)
        pump(1.5)
        check("stopping with the command key held: the speech heard meanwhile is not typed",
              text(target) == "" and "typed:" not in live.output(), f"{text(target)!r}\n{live.output()[-400:]}")
        check("stopping with the command key held: quits cleanly", quit(live.child) == 0)

        # A translated segment is one segment.
        live = Live("--translate-to", "es")
        [target] = new_editor()
        focus_view(target)
        live.begin()
        live.say("Good morning my friend.")
        translated = text(target)
        check("translation: the translation is typed", bool(translated) and translated != "Good morning my friend.",
              repr(translated))
        live.say("See you tomorrow.")
        both = text(target)
        check("translation: a second segment", both.startswith(translated) and len(both) > len(translated), repr(both))
        erase_case("translation: delete that takes the last translated segment", target, live, "delete that",
                   translated)
        erase_case("translation: undo", target, live, "undo", both)
        erase_case("translation: delete that, delete that", target, live, "delete that", translated)
        erase_case("translation: the first translated segment", target, live, "delete that", "")
        check("translation: quits cleanly", quit(live.child) == 0)

        # Words are those of what was typed (Chinese, here), not of what was said.
        live = Live("--translate-to", "zh")
        [target] = new_editor()
        focus_view(target)
        live.begin()
        live.say("Good morning my friend.")
        chinese = text(target)
        check("translation to Chinese: typed without spaces", bool(chinese) and " " not in chinese.strip(),
              repr(chinese))
        erase_shape("translation to Chinese: delete word takes a word, not the whole sentence", target, live,
                    "delete word", len(chinese) - 1)
        check("translation to Chinese: some of it is left", bool(text(target)), repr(text(target)))
        check("translation to Chinese: quits cleanly", quit(live.child) == 0)

        # Real speech: the command key commits what came before it, listens to
        # what is said while it is down, and a non-command types nothing.
        live = Live()
        [target] = new_editor()
        focus_view(target)
        live.begin()
        # The key goes down in the middle of a sentence: what was said so far is
        # committed (and typed once the key is up), the rest goes to the parser.
        player = subprocess.Popen(["pw-play", f"--target={SINK}", str(FLEURS / clips[0])])
        pump(2.6)
        mark = len(live.output())
        held = {"before": text(target)}

        def speak():
            held["down"] = text(target)
            wait(lambda: player.poll() is not None, 30)
            held["up"] = text(target)
        command_key(seconds=0.4, during=speak)
        wait(lambda: "Not a command" in live.output()[mark:], 40)
        pump(0.5)
        typed_text = text(target)
        print(f"     before the key: {held['before']!r}\n     key down:       {held['down']!r}\n"
              f"     key up:         {held['up']!r}\n     after:          {typed_text!r}")
        check("command key: nothing is typed while it is held",
              held["down"] == held["up"], f"{held['down']!r} then {held['up']!r}")
        check("command key: the words said before it are typed once it is up, and only those",
              len(typed_text) > len(held["up"]) and "dinosaur" not in typed_text.lower()
              and typed_text.lower().startswith(held["before"].lower()),
              repr(typed_text))
        check("command key: real speech that is not a command says so and types nothing",
              "Not a command" in live.output()[mark:] and text(target) == typed_text,
              live.output()[mark:])
        check("command key: quits cleanly", quit(live.child) == 0)

        rate = f"{stats['erased_ok']}/{stats['erases']}"
        print(f"\nG8 on X11: valid erases that succeeded {rate}, refusals correct "
              f"{stats['refused_ok']}/{stats['refusals']}, wrong deletions {stats['wrong']}")
        check("G8: zero wrong deletions", stats["wrong"] == 0, str(stats))
        check("G8: at least 90% of valid erases succeed", stats["erased_ok"] * 10 >= stats["erases"] * 9,
              rate)

    def option(name, default):
        return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else default

    latency_clips = int(option("--latency", 0))
    latency_modes = option("--modes", "en,en:es,en:zh,es,zh").split(",")
    clips = ["10471564175308895403.wav", "10492135991603561867.wav"]
    references = read_references(FLEURS)
    if "--only-wake" in sys.argv:
        wake_check()
        sys.exit(f"failed: {failures}" if failures else 0)
    if "--only-g8" in sys.argv:
        g8()
        sys.exit(f"failed: {failures}" if failures else 0)
    if "--only-memory" in sys.argv:
        memory_runs()
        sys.exit(f"failed: {failures}" if failures else 0)
    if "--only-latency" in sys.argv:
        latency(latency_clips, latency_modes)
        sys.exit(f"failed: {failures}" if failures else 0)

    references = read_references(FLEURS)
    clips = ["10471564175308895403.wav", "10492135991603561867.wav"]

    dictate, output = start()
    check("starts and grabs the hotkey", "ready:" in output(), output())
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
    logged = committed(output())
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
    code = quit(dictate)
    pump(0.5)
    flushed = text(first).strip()
    print(f"     flushed:   {flushed}")
    check("Ctrl+C during dictation types the last words",
          wer(references[clips[0]], flushed) <= 0.35 and words(flushed)[-1:] == words(references[clips[0]])[-1:],
          f"WER {wer(references[clips[0]], flushed):.0%}")
    check("Ctrl+C quits cleanly", code == 0, f"exit {code}")
    check("keymap still intact", run("xmodmap", "-pke") == keymap_before)
    print("\n--- talktype-dictate output ---\n" + output().replace("\r\x1b[K", "\n"))

    # --- One clip in each language ---
    def dictate_clip(output, lang, label):
        """Dictate the language's first FLEURS clip into window 1 and check it."""
        subset, _, bar = LANGUAGES[lang]
        corpus = CORPORA / subset
        name, reference = next(iter(read_references(corpus).items()))
        focus(first)
        clear(first)
        logged_before = len(committed(output()))
        stops = output().count("dictation off")
        hotkey()
        pump(1.0)
        play(name, corpus)
        hotkey()
        stopped = wait(lambda: output().count("dictation off") > stops, 60)
        pump(1.0)
        typed, logged = text(first), committed(output())[logged_before:]
        rate = error_rate(lang, reference, typed)
        metric = "CER" if lang in ("zh", "yue") else "WER"
        print(f"     reference: {reference}\n     typed:     {typed}")
        check(f"{label}: window text is byte for byte what core committed",
              stopped and typed.encode() == logged.encode(), f"committed {logged!r}")
        check(f"{label}: {metric} {rate:.1%} on {name} (bar {bar:.0%})", rate <= bar)
        return typed

    peaks = {}
    for lang, (_, language, _) in LANGUAGES.items():
        child, output = start("--lang", lang)
        check(f"{lang}: starts in {language}", f"language: {language} ({lang})" in output())
        typed = dictate_clip(output, lang, lang)
        if lang == "zh":
            check("zh: Traditional script outside the zh_CN and zh_SG locales",
                  any(c in typed for c in "這個開結"), typed)
        status = Path(f"/proc/{child.pid}/status").read_text()
        peaks[lang] = int(re.search(r"VmHWM:\s+(\d+)", status)[1]) / 1024
        check(f"{lang}: quits cleanly, peak RSS {peaks[lang]:.0f} MiB", quit(child) == 0)

    # --- Switching language with Ctrl+Shift+L ---
    child, output = start()
    order = list(LANGUAGES)[1:] + ["en"]
    switches = []
    for count, lang in enumerate(order, 1):
        pressed = time.time()
        press(0xffe3, 0xffe1, 0x6c)  # Ctrl+Shift+L
        wait(lambda: output().count("switched in") >= count, 30)
        wall = (time.time() - pressed) * 1000
        found = re.findall(r"language: \w+ \((\w+)\), switched in (\d+) ms", output())
        ok = len(found) == count and found[-1][0] == lang
        load = int(found[-1][1]) if ok else -1
        switches.append((lang, load, wall))
        check(f"switch to {lang}: unload and load {load} ms, {wall:.0f} ms from key press", ok, "" if ok else output())
        if lang in ("bn", "zh"):
            dictate_clip(output, lang, f"{lang} after switching")
    # Switching in the middle of dictation types what was said, then switches.
    focus(first)
    clear(first)
    hotkey()
    pump(1.0)
    play(clips[0])
    press(0xffe3, 0xffe1, 0x6c)
    wait(lambda: output().count("switched in") > len(order), 30)
    pump(1.0)
    flushed = text(first)
    check("switching during dictation types the last words first",
          error_rate("en", references[clips[0]], flushed) <= 0.35
          and output().rfind("dictation off") < output().rfind("switched in"), repr(flushed))
    status = Path(f"/proc/{child.pid}/status").read_text()
    cycle_peak = int(re.search(r"VmHWM:\s+(\d+)", status)[1]) / 1024
    check(f"one process through all five languages, peak RSS {cycle_peak:.0f} MiB", quit(child) == 0)
    check("keymap intact after all languages", run("xmodmap", "-pke") == keymap_before)

    print("\nlanguage  peak RSS MiB  switch to it ms (load / from key press)")
    for lang, load, wall in switches:
        print(f"{lang:8}  {peaks[lang]:12.0f}  {load} / {wall:.0f}")

    # --- Translation mode ---
    def mt(source, target, sentences):
        """What the MT API makes of each source segment."""
        result = subprocess.run([BIN, "--lang", source, "--translate-to", target, "--translate"],
                                input="".join(s + "\n" for s in sentences),
                                capture_output=True, text=True, check=True)
        return result.stdout.splitlines()

    def translation_check(source, target, separator):
        subset, _, bar = LANGUAGES[source]
        corpus = CORPORA / subset
        refs = read_references(corpus)
        spoken = clips if source == "en" else list(refs)[:2]
        label = f"{source}→{target}"
        child, output = start("--lang", source, "--translate-to", target)
        check(f"{label}: starts in translation mode", "ready:" in output(), output())
        focus(first)
        clear(first)
        hotkey()
        pump(1.0)
        player = subprocess.Popen(["pw-play", f"--target={SINK}", str(corpus / spoken[0])])
        pump(3.0)  # the clip lasts over 5 s
        mid_speech, preview = text(first), output()
        wait(lambda: player.poll() is not None, 60)
        wait(lambda: text(first), 10)
        at_pause = text(first)
        play(spoken[1], corpus)
        hotkey()  # stop right away: stop has to wait for the last translation
        wait(lambda: "dictation off" in output(), 60)
        pump(1.0)
        typed = text(first)
        sources = originals(output())
        expected = separator.join(mt(source, target, sources))
        print(f"     original: {' '.join(sources)}\n     typed:    {typed}")
        print(f"     memory, ASR + MT (MB): {memory_mb(child.pid)}")
        check(f"{label}: original shows in the terminal while speaking", "\u2026 " in preview, preview)
        check(f"{label}: nothing is typed until a segment ends", mid_speech == "", repr(mid_speech))
        check(f"{label}: types at the pause, before stop", bool(at_pause), repr(at_pause))
        rate = error_rate(source, " ".join(refs[c] for c in spoken), " ".join(sources))
        check(f"{label}: the original is what was said (error {rate:.0%})", rate <= bar, repr(sources))
        check(f"{label}: only translation text is typed, as the MT API returns it",
              bool(typed) and typed == expected, f"expected {expected!r}\n     got      {typed!r}")

        # Ctrl+C as the speech ends: the translation still arrives.
        clear(first)
        before = len(originals(output()))
        hotkey()
        pump(1.0)
        play(spoken[0], corpus)
        code = quit(child)
        pump(0.5)
        expected = separator.join(mt(source, target, originals(output())[before:]))
        # The window already ends in text from this program, so a space may lead.
        check(f"{label}: Ctrl+C types the last translation and quits",
              code == 0 and bool(expected) and text(first).strip() == expected,
              f"exit {code}, expected {expected!r}, got {text(first)!r}")

    translation_check("en", "es", " ")
    translation_check("en", "zh", "")
    translation_check("es", "en", " ")  # Canary, which punctuates itself

    # Switching language reloads the translator for the new source. Spanish
    # (the target) and Cantonese are skipped.
    child, output = start("--translate-to", "es")

    def translator_threads():
        names = [(task / "comm").read_text().strip() for task in Path(f"/proc/{child.pid}/task").iterdir()]
        return names.count("translate")

    print(f"     memory, en→es (MB): {memory_mb(child.pid)}")
    stops = (("bn", None),
             ("zh", "cannot switch to Spanish: cannot translate a language into itself"),
             ("en", "cannot switch to Cantonese: Cantonese translation is not available yet"))
    for count, (lang, skipped) in enumerate(stops, 1):
        press(0xffe3, 0xffe1, 0x6c)  # Ctrl+Shift+L
        wait(lambda: output().count("switched in") >= count, 30)
        found = re.findall(r"language: \w+ \((\w+)\), switched in", output())
        check(f"translating to es: switches to {lang}", found[count - 1:] == [lang], output())
        if skipped:
            check(f"translating to es: says why it skipped a language before {lang}", skipped in output(), output())
        check(f"translating to es, {lang}: one translator is loaded", translator_threads() == 1,
              f"{translator_threads()} translator threads")
        corpus = CORPORA / LANGUAGES[lang][0]
        focus(first)
        clear(first)
        before = len(originals(output()))
        stopped = output().count("dictation off")
        hotkey()
        pump(1.0)
        play(next(iter(read_references(corpus))), corpus)
        hotkey()
        wait(lambda: output().count("dictation off") > stopped, 60)
        pump(1.0)
        typed = text(first).strip()
        expected = " ".join(mt(lang, "es", originals(output())[before:]))
        print(f"     {lang}→es: {typed}\n     memory (MB): {memory_mb(child.pid)}")
        check(f"{lang}→es after switching: types the translation", bool(typed) and typed == expected,
              f"expected {expected!r}\n     got      {typed!r}")
    check("translating: quits cleanly after switching", quit(child) == 0)

    # Cantonese translation has not passed its quality gate.
    for options in (["--lang", "yue", "--translate-to", "en"], ["--translate-to", "yue"]):
        result = subprocess.run([BIN, *options], capture_output=True, text=True, timeout=60)
        check(f"refuses {' '.join(options)}",
              result.returncode != 0 and "Cantonese translation is not available yet" in result.stderr,
              repr(result.stderr))
        child, output = start(*options, "--allow-unvalidated")
        check(f"allows it with --allow-unvalidated", "ready:" in output() and quit(child) == 0, output())
    check("keymap intact after translation", run("xmodmap", "-pke") == keymap_before)

    wake_check()
    g8()

    if latency_clips:
        latency(latency_clips, latency_modes)
finally:
    for child in processes:
        if child.poll() is None:
            child.kill()
    for module in reversed(modules):
        subprocess.run(["pactl", "unload-module", module])
    if modules:
        check("default audio devices unchanged",
              (run("pactl", "get-default-sink"), run("pactl", "get-default-source")) == defaults)
    xvfb.terminate()
    xvfb.wait()
    session_bus.terminate()
    session_bus.wait()
    shutil.rmtree(bus_dir, ignore_errors=True)

sys.exit(f"failed: {failures}" if failures else 0)
