#!/usr/bin/env python3
"""Scripted AVD check (task 48): does dictation keep listening, and lose no words, across pauses and HOLD CMD?

Joins FLEURS English clips with silences (and, for `hold`, a spoken "command" clip that sits between two HOLD edges),
plays the result into the debug IME through the mic feed at real time, and compares what reached the editor with what the
desktop recogniser (`talktype-dictate --transcribe`) hears from the very same audio.

    app/tools/continuous_check.py --serial emulator-5574 --scenario paused --trials 10
    app/tools/continuous_check.py --serial emulator-5574 --scenario hold   --trials 4
    app/tools/continuous_check.py --serial emulator-5574 --scenario flap   --trials 4

Needs a debuggable build installed (`cargo tauri android build --debug --target x86_64 --apk`, `adb install -r -g`), the English
models pushed with `app/tools/android-push.sh`, and TalkType selected as the input method. Exit status 1 if any trial
stops by itself, delivers under `--min-delivered` of the desktop words, or the command recogniser got under 95% of a hold.
"""
from __future__ import annotations

import argparse
import re
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PKG = "org.talktype.app"
RATE = 16000
CLIPS = ROOT / "models/cache/fleurs/en_us"
DICTATE = ROOT / "core/target/release/talktype-dictate"  # cargo build --release -p talktype-desktop (it bakes in this tree's models/cache)


def read_wav(path: Path) -> list[float]:
    raw = path.read_bytes()
    pos = 12
    fmt = bits = None
    while pos + 8 <= len(raw):
        ident, size = raw[pos:pos + 4], struct.unpack_from("<I", raw, pos + 4)[0]
        body = pos + 8
        if ident == b"fmt ":
            fmt, _, rate, _, _, bits = struct.unpack_from("<HHIIHH", raw, body)
            assert rate == RATE, rate
        elif ident == b"data":
            data = raw[body:body + size]
            if fmt == 3:
                return list(struct.unpack(f"<{len(data) // 4}f", data))
            return [s / 32768 for s in struct.unpack(f"<{len(data) // 2}h", data)]
        pos = body + size + (size & 1)
    raise ValueError(path)


def write_wav(path: Path, samples: list[float]) -> None:
    data = struct.pack(f"<{len(samples)}f", *samples)
    head = b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVEfmt " + struct.pack("<IHHIIHH", 16, 3, 1, RATE, RATE * 4, 4, 32)
    path.write_bytes(head + b"data" + struct.pack("<I", len(data)) + data)


def words(text: str) -> list[str]:
    return re.sub(r"[^a-z0-9' ]", " ", text.lower()).split()


def edit_distance(a: list[str], b: list[str]) -> int:
    row = list(range(len(b) + 1))
    for i, x in enumerate(a, 1):
        diag, row[0] = row[0], i
        for j, y in enumerate(b, 1):
            diag, row[j] = row[j], min(row[j] + 1, row[j - 1] + 1, diag + (x != y))
    return row[-1]


def lcs(a: list[str], b: list[str]) -> int:
    row = [0] * (len(b) + 1)
    for x in a:
        diag = 0
        for j, y in enumerate(b, 1):
            diag, row[j] = row[j], (diag + 1 if x == y else max(row[j], row[j - 1]))
    return row[-1]


class Device:
    def __init__(self, serial: str):
        self.serial = serial

    def adb(self, *args: str, check=True, **kw) -> str:
        out = subprocess.run(["adb", "-s", self.serial, *args], capture_output=True, text=True, check=check, **kw)
        return out.stdout

    def shell(self, *args: str) -> str:
        return self.adb("shell", *args)

    def push(self, local: Path, name: str) -> str:
        tmp = f"/data/local/tmp/tt-{name}"
        self.adb("push", str(local), tmp)
        self.shell(f"chmod a+r {tmp}; run-as {PKG} sh -c 'mkdir -p files/clips && cp {tmp} files/clips/{name} && chmod a+r files/clips/{name}'; rm {tmp}")
        return f"/data/data/{PKG}/files/clips/{name}"

    def broadcast(self, *extras: str) -> None:
        self.shell("am", "broadcast", "-a", "org.talktype.ime.DEBUG", "-p", PKG, *extras)


class Logcat:
    """Collects the tags a trial needs, with arrival times."""

    def __init__(self, dev: Device):
        dev.adb("logcat", "-c")
        self.lines: list[str] = []
        self.proc = subprocess.Popen(
            ["adb", "-s", dev.serial, "logcat", "-v", "epoch", "-s", "TTField", "TTIme", "TTPerf", "TTEngineSink"],
            stdout=subprocess.PIPE, text=True, bufsize=1,
        )
        threading.Thread(target=self._pump, daemon=True).start()

    def _pump(self):
        for line in self.proc.stdout:
            self.lines.append(line.rstrip("\n"))

    def wait_for(self, pattern: str, timeout: float, start: int = 0) -> bool:
        end = time.time() + timeout
        while time.time() < end:
            if any(re.search(pattern, line) for line in self.lines[start:]):
                return True
            time.sleep(0.2)
        return False

    def close(self):
        self.proc.terminate()


def pick_clips(count: int, max_s: float = 11.0) -> list[tuple[str, list[float], str]]:
    refs = {k.removesuffix(".wav"): v for k, v in (line.split("\t", 1) for line in (CLIPS / "references.tsv").read_text().splitlines())}
    picked = []
    for stem in sorted(refs):
        samples = read_wav(CLIPS / f"{stem}.wav")
        if 4.0 <= len(samples) / RATE <= max_s:
            picked.append((stem, samples, refs[stem]))
        if len(picked) == count:
            break
    return picked


def silence(seconds: float) -> list[float]:
    return [0.0] * int(seconds * RATE)


def build_trial(index: int, scenario: str, pool) -> dict:
    """Three dictated clips with 1, 2 and 3 s pauses between them. For `hold`, a spoken command clip sits in the 3 s
    pause between two HOLD edges. Returns the audio, the one with the command silenced (for the desktop reference), the
    reference text and the HOLD edges, in seconds."""
    gaps = [1.0, 2.0, 3.0]
    order = [(index * 3 + k) % len(pool) for k in range(3)]
    clips = [pool[i] for i in order]
    command = pool[(index * 3 + 5) % len(pool)]
    audio: list[float] = []
    quiet: list[float] = []
    holds: list[tuple[float, float]] = []
    command_len = 0.0
    for n, (stem, samples, text) in enumerate(clips):
        audio += samples
        quiet += samples
        if n == 2:
            audio += silence(1.0)
            quiet += silence(1.0)
            break
        gap = gaps[(index + n) % 3] if scenario != "hold" else (1.0 if n == 0 else 3.0)
        if scenario == "hold" and n == 1:
            # pause, HOLD down, command speech, HOLD up, pause: the command is not dictation.
            lead, tail = 0.4, 1.2
            speech = command[1][: int(min(len(command[1]) / RATE, 2.5) * RATE)]
            start = len(audio) / RATE + lead
            holds.append((start, start + len(speech) / RATE + 0.3))
            command_len = len(speech) / RATE + 0.3
            audio += silence(lead) + speech + silence(0.3 + tail)
            quiet += silence(lead + len(speech) / RATE + 0.3 + tail)
        else:
            audio += silence(gap)
            quiet += silence(gap)
    return {
        "audio": audio, "quiet": quiet, "holds": holds, "command_s": command_len,
        "ref": " ".join(text for _, _, text in clips), "stems": [stem for stem, _, _ in clips],
    }


def desktop_words(wav: Path) -> list[str]:
    out = subprocess.run([str(DICTATE), "--transcribe", str(wav)], capture_output=True, text=True, check=True).stdout
    return words(out)


def run_trial(dev: Device, scenario: str, trial: dict, name: str, speed: float, workdir: Path, flap_ms: int) -> dict:
    wav = workdir / f"{name}.wav"
    write_wav(wav, trial["audio"])
    quiet = workdir / f"{name}-ref.wav"
    write_wav(quiet, trial["quiet"])
    device_path = dev.push(wav, f"{name}.wav")
    expected = desktop_words(quiet)

    # Never force-stop the app: Android drops its keyboard from the active input method when it is.
    dev.shell(f"ime enable {PKG}/org.talktype.ime.TalkTypeIme; ime set {PKG}/org.talktype.ime.TalkTypeIme; input keyevent KEYCODE_HOME")
    log = Logcat(dev)
    extras = ["--ei", "flap_ms", str(flap_ms), "--ez", "flap_type", "true"] if scenario == "flap" else []
    dev.shell("am", "start", "-f", "0x10008000", "-n", f"{PKG}/org.talktype.ime.debug.TestFieldActivity", *extras)
    time.sleep(3.5)
    dev.broadcast("--ez", "load", "true")  # models are loaded before the clock starts
    time.sleep(6)
    mark = len(log.lines)
    feed = ["--es", "feed", device_path, "--ef", "rt", str(speed), "--ez", "keep", "true"]
    if trial["holds"]:
        feed += ["--es", "holds", ",".join(f"{a:.3f}:{b:.3f}" for a, b in trial["holds"])]
    started = time.time()
    dev.broadcast(*feed)
    total = len(trial["audio"]) / RATE / speed
    finished = log.wait_for(r"clip done", total + 60, mark)
    time.sleep(3.0)  # the last endpoint, then what the pause committed
    ended_alone = [ln for ln in log.lines[mark:] if "session end:" in ln and "clip finished" not in ln]
    dev.broadcast("--ez", "stop", "true")
    time.sleep(2.0)
    texts = [m.group(1) for ln in log.lines[mark:] if (m := re.search(r"TTField.*? text=(.*)$", ln))]
    typed = words(texts[-1].replace("\\n", " ")) if texts else []
    command_samples = [int(m.group(1)) for ln in log.lines[mark:] if (m := re.search(r"command samples=(\d+)", ln))]
    idle = sum(1 for ln in log.lines[mark:] if "status State(state=Idle)" in ln)
    log.close()
    (workdir / f"{name}.log").write_text("\n".join(log.lines))
    ref = words(trial["ref"])
    return {
        "name": name, "finished": finished, "wall_s": time.time() - started, "spoken": len(ref),
        "desktop": len(expected), "typed": len(typed),
        "delivered": lcs(typed, expected) / max(1, len(expected)),
        "wer_device": edit_distance(ref, typed) / len(ref), "wer_desktop": edit_distance(ref, expected) / len(ref),
        "stops": ended_alone, "idle_events": idle, "command_samples": command_samples,
        "command_s": trial["command_s"], "typed_text": " ".join(typed), "desktop_text": " ".join(expected),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--serial", required=True)
    ap.add_argument("--scenario", choices=["paused", "hold", "flap"], default="paused")
    ap.add_argument("--trials", type=int, default=10)
    ap.add_argument("--speed", type=float, default=1.0, help="multiple of real time for the mic feed")
    ap.add_argument("--flap-ms", type=int, default=2500)
    ap.add_argument("--min-delivered", type=float, default=0.97)
    ap.add_argument("--out", type=Path, default=None, help="keep the per-trial logs and audio here")
    args = ap.parse_args()
    dev = Device(args.serial)
    pool = pick_clips(max(12, args.trials * 3))
    workdir = args.out or Path(tempfile.mkdtemp(prefix="tt-cont-"))
    workdir.mkdir(parents=True, exist_ok=True)
    bad = 0
    results = []
    for i in range(args.trials):
        r = run_trial(dev, args.scenario, build_trial(i, args.scenario, pool), f"{args.scenario}{i}", args.speed, workdir, args.flap_ms)
        results.append(r)
        hold_ok = not r["command_s"] or (r["command_samples"] and max(r["command_samples"]) >= 0.95 * r["command_s"] * RATE)
        ok = r["finished"] and not r["stops"] and r["delivered"] >= args.min_delivered and hold_ok
        bad += not ok
        print(f"{r['name']}: typed {r['typed']}/{r['desktop']} desktop words, delivered {r['delivered']:.0%}, "
              f"WER device {r['wer_device']:.1%} desktop {r['wer_desktop']:.1%}, unexpected stops {len(r['stops'])}"
              + (f", command audio {max(r['command_samples'], default=0)}/{int(r['command_s'] * RATE)} samples" if r["command_s"] else "")
              + ("" if ok else "  <-- FAIL"), flush=True)
        for stop in r["stops"]:
            print("   ", stop.split("TTIme")[-1].strip())
    total_desktop = sum(r["desktop"] for r in results)
    total_hit = sum(lcs(words(r["typed_text"]), words(r["desktop_text"])) for r in results)
    print(f"{args.scenario}: {len(results)} trials, delivered {total_hit}/{total_desktop} = {total_hit / max(1, total_desktop):.1%}, "
          f"unexpected stops {sum(len(r['stops']) for r in results)}, failed trials {bad}; logs in {workdir}")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
