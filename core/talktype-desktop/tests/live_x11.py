#!/usr/bin/python3
"""Live check of talktype-dictate, without a human and without touching the desktop.

Runs on a private Xvfb display, types into GTK text views, and "speaks" by
playing FLEURS WAVs into a temporary PipeWire sink whose monitor is the mic.
Unloads the audio modules it loads; the default devices are not changed.

English gets the detailed checks; then one clip in each of the five languages
(with its error rate and the process's peak memory), then language switching,
then translation mode: en→es, en→zh, es→en, switching while translating, and
the refusal of Cantonese.

Needs: a release build, all models, Xvfb, python3-gi (GTK 3), pactl, pw-play,
xmodmap, uconv.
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
                  GDK_BACKEND="x11", GTK_IM_MODULE="gtk-im-context-simple", NO_AT_BRIDGE="1")
os.environ.pop("WAYLAND_DISPLAY", None)
modules, processes = [], []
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

    def option(name, default):
        return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else default

    latency_clips = int(option("--latency", 0))
    latency_modes = option("--modes", "en,en:es,en:zh,es,zh").split(",")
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

sys.exit(f"failed: {failures}" if failures else 0)
