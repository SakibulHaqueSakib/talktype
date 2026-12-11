#!/usr/bin/env python3
"""Screenshots of every screen and overlay state under private Xvfb displays, plus the focus check.

  python3 tools/shots.py [OUT_DIR]        # default ../.agents/results/29-shots

Needs the debug build (cargo tauri build --debug --no-bundle) and Xvfb. Everything runs on private
displays, with data in a temp dir; nothing touches the real data directory."""
import json, os, shutil, signal, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from xlib import Display  # noqa: E402

APP = Path(__file__).resolve().parent.parent
BIN = APP / "src-tauri/target/debug/talktype-app"
OUT = Path(sys.argv[1]) if len(sys.argv) > 1 else APP.parent / ".agents/results/29-shots"
NOW = int(time.time() * 1000)
THEMES = ["light", "dark", "hc-light", "hc-dark"]
PAGES = ["home", "languages", "models", "history", "words", "settings", "onboarding/1", "onboarding/2", "onboarding/3"]
STATES = ["loading", "listening", "committed", "command", "erased", "refused", "not-command", "no-command", "finishing", "rescue",
          "error-mic", "translation", "translation-bn", "translation-command", "translation-loading"]

HISTORY = [
    dict(id=1, startedAt=NOW - 4 * 60_000, endedAt=NOW - 4 * 60_000 + 6000, appId="Firefox", mode="dictation", srcLang="en", dstLang=None,
         originalText="send the draft tomorrow it is on Thursday", typedText="Send the draft tomorrow. It is on Thursday.", delivery="delivered"),
    dict(id=2, startedAt=NOW - 50 * 60_000, endedAt=NOW - 50 * 60_000 + 5000, appId="Slack", mode="translation", srcLang="es", dstLang="en",
         originalText="Necesito cambiar la reunión a las cuatro.", typedText="I need to move the meeting to four.", delivery="delivered"),
    dict(id=3, startedAt=NOW - 3 * 3600_000, endedAt=NOW - 3 * 3600_000 + 5000, appId="Terminal", mode="translation", srcLang="bn", dstLang="en",
         originalText="কালকে সকালে আমাদের মিটিং আছে।", typedText="", delivery="failed", undeliveredText="We have a meeting tomorrow morning."),
    dict(id=4, startedAt=NOW - 26 * 3600_000, endedAt=NOW - 26 * 3600_000 + 5000, appId="Gedit", mode="dictation", srcLang="zh", dstLang=None,
         originalText="我们明天下午三点开会，请准时参加。", typedText="我们明天下午三点开会，请准时参加。", delivery="delivered"),
    dict(id=5, startedAt=NOW - 3 * 86400_000, endedAt=NOW - 3 * 86400_000 + 5000, appId="Notes", mode="dictation", srcLang="yue", dstLang=None,
         originalText="你今日有冇時間同我食飯呀？", typedText="你今日有冇時間同我食", delivery="partial", undeliveredText="飯呀？"),
]
WORDS = [("TalkType", [], []), ("iPhone", ["eye phone"], []), ("Herdr", ["herder"], ["en"]), ("Chattogram", ["chittagong", "chatgaon"], ["bn", "en"]),
         ("Siu Mei", ["siu mai"], ["yue"]), ("Zaragoza", ["saragosa"], ["es"])]


def seed(root: Path, settings: dict):
    root.mkdir(parents=True, exist_ok=True)
    s = {"onboarded": True, **settings}
    (root / "settings.json").write_text(json.dumps(s))
    (root / "history.json").write_text(json.dumps({"entries": HISTORY}))
    (root / "words.json").write_text(json.dumps({"words": [dict(id=i + 1, written=w, soundsLike=sl, langs=lg, createdAt=NOW - i * 1000) for i, (w, sl, lg) in enumerate(WORDS)]}))
    for name, mb in [("core", 70), ("asr-en", 120), ("asr-es", 200), ("mt-es-en", 18)]:
        d = root / "models" / name / "1.0.0"
        d.mkdir(parents=True, exist_ok=True)
        with open(d / "model.onnx", "wb") as f:
            f.truncate(mb * 1024 * 1024)


class Worker:
    def __init__(self, n):
        self.n, self.disp = n, f":{90 + n}"
        self.xvfb = subprocess.Popen(["Xvfb", self.disp, "-screen", "0", "1280x800x24", "-nolisten", "tcp"], stderr=subprocess.DEVNULL)
        time.sleep(1.0)
        self.d = Display(self.disp)

    def close(self):
        self.xvfb.terminate()

    def launch(self, args, settings, wait):
        tmp = Path(tempfile.mkdtemp(prefix="talktype-shot-"))
        seed(tmp / "data", settings)
        env = dict(os.environ, DISPLAY=self.disp, GDK_BACKEND="x11", XDG_SESSION_TYPE="x11", NO_AT_BRIDGE="1",
                   WEBKIT_DISABLE_DMABUF_RENDERER="1", WEBKIT_DISABLE_COMPOSITING_MODE="1", LIBGL_ALWAYS_SOFTWARE="1",
                   TALKTYPE_DATA_DIR=str(tmp / "data"), TALKTYPE_MODELS_DIR=str(tmp / "data/models"))
        p = subprocess.Popen([str(BIN), *args], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, start_new_session=True)
        time.sleep(wait)
        return p, tmp

    def stop(self, p, tmp):
        try:
            os.killpg(p.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        p.wait(timeout=10)
        shutil.rmtree(tmp, ignore_errors=True)

    def shot(self, path, args, settings, title, wait=4.0, pad=0):
        p, tmp = self.launch(args, settings, wait)
        try:
            wins = [w for w in self.d.windows() if w[1] == title]
            if not wins:
                return f"MISSING {path.name}: no window {title!r}"
            _, _, x, y, w, h, _ = wins[0]
            self.d.png(path, (x - pad, y - pad, w + 2 * pad, h + 2 * pad))
            return None
        finally:
            self.stop(p, tmp)


def jobs():
    for theme in THEMES:
        for page in PAGES:
            yield (f"app-{page.replace('/', '-')}-{theme}", ["--hide-main=false", f"--page={page}"], {"theme": theme}, "TalkType", 0)
    for theme in ("light", "dark", "hc-light"):
        for page in ("home", "settings", "history", "languages"):
            yield (f"app-{page}-zoom200-{theme}", [f"--page={page}"], {"theme": theme, "uiZoom": 2.0}, "TalkType", 0)
    yield ("app-home-rescue-light", ["--demo-state=rescue", "--page=home"], {"theme": "light"}, "TalkType", 0)
    for theme in THEMES:
        for st in STATES:
            yield (f"overlay-{st}-{theme}", ["--hide-main", f"--demo-state={st}"], {"theme": theme}, "TalkType overlay", 0)
    yield ("overlay-translation-bn-large-light", ["--hide-main", "--demo-state=translation-bn"], {"theme": "light", "previewSize": "large"}, "TalkType overlay", 0)
    yield ("overlay-listening-large-dark", ["--hide-main", "--demo-state=listening"], {"theme": "dark", "previewSize": "large"}, "TalkType overlay", 0)
    yield ("overlay-translation-bn-compact-light", ["--hide-main", "--demo-state=translation-bn"], {"theme": "light", "previewSize": "compact"}, "TalkType overlay", 0)


def run_all(only=None):
    OUT.mkdir(parents=True, exist_ok=True)
    todo = [j for j in jobs() if not only or only in j[0]]
    todo = [(n, [a for a in args if a != "--hide-main=false"], s, t, pd) for n, args, s, t, pd in todo]
    workers = [Worker(i) for i in range(4)]
    errs = []

    def work(i):
        w = workers[i]
        for k, (name, args, settings, title, pad) in enumerate(todo):
            if k % len(workers) == i:
                wait = 4.5 if title == "TalkType overlay" else 3.5
                r = w.shot(OUT / f"{name}.png", args, settings, title, wait, pad)
                print(("ok   " if not r else "FAIL ") + name, flush=True)
                if r:
                    errs.append(r)

    with ThreadPoolExecutor(len(workers)) as ex:
        list(ex.map(work, range(len(workers))))
    for w in workers:
        w.close()
    print(f"{len(todo) - len(errs)}/{len(todo)} screenshots in {OUT}")
    return errs


def focus_check():
    """The focused window must not change when the overlay appears, nor when its buttons are clicked."""
    w = Worker(8)
    d = w.d
    holder = d.make_window(700, 100, 300, 200)
    d.set_focus(holder)
    before = d.focus()
    p, tmp = w.launch(["--hide-main", "--demo-state=listening"], {"theme": "light"}, 4.5)
    lines = []
    try:
        ov = [x for x in d.windows() if x[1] == "TalkType overlay"]
        lines.append(f"overlay mapped: {bool(ov)}; override-redirect: {ov[0][6] if ov else None}")
        after = d.focus()
        lines.append(f"focus before {hex(before)} (holder {hex(holder)}), after overlay appeared {hex(after)}: {'UNCHANGED' if before == after else 'CHANGED'}")
        if ov:
            _, _, x, y, ww, hh, _ = ov[0]
            # click the Stop button (right end of the pill) and the CMD button
            for label, cx in (("CMD", x + ww - 16 - 10 - 36 - 40), ("Stop", x + ww - 16 - 8 - 18)):
                d.click(cx, y + hh // 2)
                time.sleep(0.4)
                f2 = d.focus()
                lines.append(f"focus after clicking {label} at ({cx},{y + hh // 2}): {hex(f2)} {'UNCHANGED' if f2 == before else 'CHANGED'}")
    finally:
        w.stop(p, tmp)
        w.close()
    print("\n".join(lines))
    return lines


if __name__ == "__main__":
    mode = os.environ.get("SHOTS_MODE", "all")
    if mode == "focus":
        focus_check()
    else:
        errs = run_all(os.environ.get("SHOTS_ONLY"))
        for e in errs:
            print(e)
