#!/usr/bin/python3
"""Launch a private IBus daemon and exercise TalkType in real GTK 3/4 text views."""
from contextlib import ExitStack
import ctypes
import json
import os
from pathlib import Path
import select
import shlex
import shutil
import subprocess
import sys
import tempfile
import time

from install import install

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BIN = Path(os.environ.get("TALKTYPE_BIN", ROOT / "core/target/release/talktype-dictate"))

SCRIPTS = [
    ("English", "TalkType works."),
    ("Spanish", "¡Buenos días, corazón!"),
    ("Bengali", "বাংলা যুক্তাক্ষর ক্ষুদ্র।"),
    ("Mandarin", "欢迎学习汉语。"),
    ("Cantonese", "今日天氣好好，我哋去公園。"),
]


def wait_for(label, query, timeout=5):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        result = query()
        if result:
            return result
        time.sleep(0.025)
    raise AssertionError(label)


def checked(label, actual, expected):
    assert actual == expected, f"{label}: {actual!r} != {expected!r}"
    print(f"PASS {label}", flush=True)


def gtk_worker(version):
    import gi

    gi.require_version("Gtk", version)
    gi.require_version("GdkX11", version)
    from gi.repository import GLib, Gtk

    app = Gtk.Application()

    def activate(app):
        gtk4 = version == "4.0"
        window = Gtk.ApplicationWindow(application=app)
        window.set_default_size(500, 180)
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        views = [Gtk.TextView(), Gtk.TextView(), Gtk.Entry()]
        preedits = [[], [], []]
        deletions = [[], [], []]
        for view, preedit, removed in zip(views, preedits, deletions):
            view.set_size_request(-1, 70)
            if isinstance(view, Gtk.TextView):
                view.connect("preedit-changed", lambda _, text, log=preedit: log.append(text))
                view.get_buffer().connect("delete-range", lambda b, a, z, log=removed: log.append(
                    b.get_text(a, z, True)))
            else:
                view.connect("delete-text", lambda w, a, z, log=removed: log.append(w.get_chars(a, z)))
            if gtk4:
                box.append(view)
            else:
                box.pack_start(view, True, True, 0)
        if gtk4:
            window.set_child(box)
        else:
            window.add(box)
            window.show_all()
        window.present()
        views[0].grab_focus()
        surface = window.get_surface() if gtk4 else window.get_window()
        print(surface.get_xid(), flush=True)

        def request(fd, condition):
            line = sys.stdin.readline()
            if not line:
                app.quit()
                return False
            cmd, field, value = json.loads(line)
            view = views[field]
            buf = view.get_buffer()
            if cmd == "focus":
                view.grab_focus()
            elif cmd == "set":
                if isinstance(view, Gtk.TextView):
                    buf.set_text(value)
                    buf.place_cursor(buf.get_end_iter())
                else:
                    view.set_text(value)
                    view.set_position(-1)
                preedits[field].clear()
                deletions[field].clear()
            elif cmd == "select":
                if isinstance(view, Gtk.TextView):
                    caret, anchor = map(buf.get_iter_at_offset, value)
                    buf.select_range(caret, anchor)
                else:
                    caret, anchor = value
                    view.select_region(anchor, caret)
            elif cmd == "purpose":
                view.set_input_purpose(getattr(Gtk.InputPurpose, value))
            elif cmd != "state":
                raise ValueError(cmd)
            if isinstance(view, Gtk.TextView):
                text = buf.get_text(*buf.get_bounds(), True)
                caret = buf.props.cursor_position
            else:
                text, caret = view.get_text(), view.get_position()
            info = dict(text=text, caret=caret, preedit=preedits[field], deleted=deletions[field],
                        focus=view.has_focus())
            print(json.dumps(info), flush=True)
            return True

        GLib.io_add_watch(sys.stdin.fileno(), GLib.PRIORITY_DEFAULT, GLib.IO_IN | GLib.IO_HUP, request)

    app.connect("activate", activate)
    app.run([])


class Keyboard:
    def __init__(self):
        pointer, uint, ulong = ctypes.c_void_p, ctypes.c_uint, ctypes.c_ulong
        self.x = ctypes.CDLL("libX11.so.6")
        self.xtest = ctypes.CDLL("libXtst.so.6")
        self.x.XOpenDisplay.restype = pointer
        self.x.XSetInputFocus.argtypes = [pointer, ulong, ctypes.c_int, ulong]
        self.x.XCloseDisplay.argtypes = [pointer]
        self.x.XFlush.argtypes = [pointer]
        self.x.XStringToKeysym.argtypes = [ctypes.c_char_p]
        self.x.XStringToKeysym.restype = ulong
        self.x.XKeysymToKeycode.argtypes = [pointer, ulong]
        self.x.XKeysymToKeycode.restype = ctypes.c_ubyte
        self.xtest.XTestFakeKeyEvent.argtypes = [pointer, uint, ctypes.c_int, ulong]
        self.display = self.x.XOpenDisplay(None)
        assert self.display

    def close(self):
        self.x.XCloseDisplay(self.display)

    def focus(self, window):
        self.x.XSetInputFocus(self.display, window, 1, 0)
        self.x.XFlush(self.display)

    def edge(self, name, down):
        key = self.x.XStringToKeysym(name.encode())
        code = self.x.XKeysymToKeycode(self.display, key)
        assert code and self.xtest.XTestFakeKeyEvent(self.display, code, down, 0)
        self.x.XFlush(self.display)

    def chord(self, *names):
        for name in names:
            self.edge(name, True)
        for name in reversed(names):
            self.edge(name, False)

    def toggle(self):
        self.chord("Control_L", "Shift_L", "space")


def line_from(child):
    readable, _, _ = select.select([child.stdout], [], [], 5)
    assert readable, "subprocess did not answer"
    line = child.stdout.readline()
    assert line, f"GTK worker closed its output (status {child.poll()})"
    return line


class Field:
    def __init__(self, child, keys):
        self.child = child
        self.window = int(line_from(child))
        keys.focus(self.window)
        wait_for("GTK field focused", lambda: self.ask()["focus"])

    def ask(self, cmd="state", field=0, value=None):
        print(json.dumps([cmd, field, value]), file=self.child.stdin, flush=True)
        return json.loads(line_from(self.child))

    def set(self, text, field=0):
        self.ask("set", field, text)

    def assert_text(self, label, expected, field=0):
        checked(label, self.ask(field=field)["text"].encode(), expected.encode())


class Dictation:
    def __init__(self, feed, log, keys):
        self.feed = feed
        self.log = log
        self.keys = keys

    def output(self):
        return self.log.read_text(errors="replace")

    def append(self, op, text):
        with self.feed.open("a") as out:
            print(op, text, file=out)

    def after(self, marker, offset):
        wait_for(f"IBus engine did not log {marker!r}\n{self.output()}",
                 lambda: marker in self.output()[offset:])

    def toggle(self, marker):
        offset = len(self.output())
        self.keys.toggle()
        self.after(marker, offset)

    def say(self, text):
        offset = len(self.output())
        self.append("say", text)
        self.after("typed:", offset)

    def command(self, text, marker, shortcut=False):
        offset = len(self.output())
        self.append("cmd", text)
        self.keys.edge("Control_R", True)
        # The shared engine emits its command result on release only.
        time.sleep(0.08)
        before_up = self.output()[offset:]
        assert "heard:" not in before_up and marker not in before_up, before_up
        if shortcut:
            self.keys.chord("Shift_L")
        self.keys.edge("Control_R", False)
        if shortcut:
            time.sleep(0.12)
            assert "heard:" not in self.output()[offset:], self.output()[offset:]
        else:
            self.after(marker, offset)


def script_checks(version, field, dictate):
    for lang, sample in SCRIPTS:
        field.set("")
        dictate.toggle("dictation on")
        dictate.say(sample)
        field.assert_text(f"GTK {version} {lang} commit", sample)
        event = field.ask()["preedit"]
        checked(f"GTK {version} {lang} preedit and clear",
                [text.encode() for text in event], [sample.encode(), b""])
        dictate.toggle("dictation off")


def edit_checks(version, field, dictate):
    keep, suffix = "Keep • ", "বাংলা ক্ষুদ্র 👨‍👩‍👧"
    entire = keep + suffix

    def start():
        field.set(keep)
        dictate.toggle("dictation on")
        dictate.say(suffix)

    start()
    dictate.command("delete that", "erased:", shortcut=True)
    field.assert_text(f"GTK {version} shortcut cancels command", entire)
    dictate.command("delete that", "erased:")
    field.assert_text(f"GTK {version} erase exact Unicode", keep)
    checked(f"GTK {version} erase deletes the owned span once", field.ask()["deleted"], [suffix])
    dictate.command("undo", "put back:")
    field.assert_text(f"GTK {version} undo exact Unicode", entire)
    dictate.toggle("dictation off")

    for label, position in [
        ("moved caret", (len(keep), len(keep))),
        ("selection with caret still at ledger end", (len(entire), len(keep))),
    ]:
        start()
        field.ask("select", value=position)
        dictate.command("delete that", "text changed")
        field.assert_text(f"GTK {version} {label} refusal", entire)
        checked(f"GTK {version} {label} performs zero deletions", field.ask()["deleted"], [])
        dictate.toggle("dictation off")

    field.set(entire)
    dictate.toggle("dictation on")
    dictate.say(suffix)
    field.ask("select", value=(len(entire), len(entire)))
    dictate.command("delete that", "text changed")
    field.assert_text(f"GTK {version} refuses identical text at the wrong caret", entire + suffix)
    checked(f"GTK {version} duplicate text performs zero deletions", field.ask()["deleted"], [])
    dictate.toggle("dictation off")

    field.ask("focus", 2)
    field.set(keep, 2)
    dictate.toggle("dictation on")
    dictate.say(suffix)
    field.ask("select", 2, [len(entire), len(keep)])
    dictate.command("delete that", "text changed")
    field.assert_text(f"GTK {version} entry selection refusal", entire, field=2)
    checked(f"GTK {version} entry selection performs zero deletions", field.ask(field=2)["deleted"], [])
    dictate.toggle("dictation off")
    field.ask("focus", 0)

    start()
    dictate.command("new line", "line break")
    field.assert_text(f"GTK {version} Shift+Enter", entire + "\n")
    dictate.toggle("dictation off")

    start()
    draft = "uncommitted draft"
    dictate.append("draft", draft)
    wait_for("GTK field did not show the draft", lambda: any(
        text.endswith(draft) for text in field.ask()["preedit"]))
    offset = len(dictate.output())
    field.ask("focus", 1)
    dictate.after("dictation off: IBus input context changed", offset)
    dictate.after("not typed (copy it from here)", offset)
    field.assert_text(f"GTK {version} focus change preserves original field", entire)
    field.assert_text(f"GTK {version} focus change preserves destination field", "", field=1)
    field.ask("focus", 0)
    checked(f"GTK {version} clears preedit on focus loss", field.ask()["preedit"][-1], "")

    for purpose in ["PASSWORD", "PIN"]:
        field.ask("purpose", value=purpose)
        dictate.toggle("can't type here: password or PIN input")
        field.assert_text(f"GTK {version} {purpose} preflight", entire)
    field.ask("purpose", value="FREE_FORM")


def no_surrounding_checks(dictate):
    import gi

    gi.require_version("IBus", "1.0")
    from gi.repository import GLib, IBus

    IBus.init()
    bus = IBus.Bus.new()
    client = bus.create_input_context("gtk4-im:talktype-test-no-surrounding")
    client.set_capabilities(IBus.Capabilite.FOCUS | IBus.Capabilite.PREEDIT_TEXT)
    committed, deleted = [], []
    client.connect("commit-text", lambda _, text: committed.append(text.get_text()))
    client.connect("delete-surrounding-text", lambda *args: deleted.append(args[1:]))
    client.focus_in()

    def toggle(marker):
        offset = len(dictate.output())
        assert client.process_key_event(IBus.KEY_space, 0,
                                        IBus.ModifierType.CONTROL_MASK | IBus.ModifierType.SHIFT_MASK)
        client.process_key_event(IBus.KEY_space, 0, IBus.ModifierType.RELEASE_MASK)
        dictate.after(marker, offset)

    toggle("dictation on")
    dictate.say("Surrounding text unavailable.")
    offset = len(dictate.output())
    dictate.append("cmd", "delete that")
    client.process_key_event(IBus.KEY_Control_R, 0, 0)
    time.sleep(0.08)
    client.process_key_event(IBus.KEY_Control_R, 0, IBus.ModifierType.RELEASE_MASK)
    dictate.after("can't be confirmed", offset)
    loop = GLib.MainContext.default()
    while loop.pending():
        loop.iteration(False)
    checked("no surrounding text still permits commit", committed, ["Surrounding text unavailable."])
    checked("no surrounding text performs zero deletions", deleted, [])
    toggle("dictation off")
    client.focus_out()


def stop(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=3)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()


def live():
    assert BIN.is_file(), f"Build the release binary first: {BIN}"
    with tempfile.TemporaryDirectory(prefix="talktype-ibus-") as directory, ExitStack() as stack:
        root = Path(directory)
        feed, log = root / "feed", root / "engine.log"
        feed.touch()
        log.touch()
        wrapper = root / "talktype runner"
        wrapper.write_text("#!/bin/sh\nexec " + shlex.join(
            [str(BIN), "--test-feed", str(feed)]
        ) + ' "$@" >> ' + shlex.quote(str(log)) + " 2>&1\n")
        wrapper.chmod(0o700)
        install(wrapper, root / "component")
        runtime = root / "runtime"
        runtime.mkdir(mode=0o700)
        os.environ.update(XDG_RUNTIME_DIR=str(runtime), XDG_CONFIG_HOME=str(root / "config"),
                          XDG_CACHE_HOME=str(root / "cache"), IBUS_COMPONENT_PATH=str(root / "component"),
                          IBUS_ADDRESS=f"unix:path={root / 'ibus.sock'}", GTK_IM_MODULE="ibus",
                          GDK_BACKEND="x11", XDG_SESSION_TYPE="x11", GSK_RENDERER="cairo",
                          IBUS_DISCARD_PASSWORD="0", GTK_A11Y="atspi", LIBGL_ALWAYS_SOFTWARE="1",
                          GIO_USE_VFS="local", GSETTINGS_BACKEND="keyfile")
        for inherited in ("WAYLAND_DISPLAY", "NO_AT_BRIDGE", "AT_SPI_BUS_ADDRESS"):
            os.environ.pop(inherited, None)

        def spawn(args, **kwargs):
            child = subprocess.Popen(args, **kwargs)
            stack.callback(stop, child)
            return child

        # Permit only AT-SPI activation on the private session bus.
        services = root / "services"
        services.mkdir()
        shutil.copyfile("/usr/share/dbus-1/services/org.a11y.Bus.service",
                        services / "org.a11y.Bus.service")
        config = root / "session.conf"
        config.write_text(f"""<busconfig>
          <type>session</type>
          <listen>unix:path={root / 'session.sock'}</listen>
          <servicedir>{services}</servicedir>
          <policy context="default">
            <allow send_destination="*"/>
            <allow receive_sender="*"/>
            <allow own="*"/>
          </policy>
        </busconfig>""")
        read_fd, write_fd = os.pipe()
        try:
            spawn(["Xvfb", "-displayfd", str(write_fd), "-nolisten", "tcp"],
                  pass_fds=[write_fd], stderr=subprocess.DEVNULL)
        finally:
            os.close(write_fd)
        try:
            display = os.read(read_fd, 16).decode().strip()
        finally:
            os.close(read_fd)
        assert display, "Xvfb did not start"
        os.environ["DISPLAY"] = f":{display}"
        bus = spawn(["dbus-daemon", "--nofork", "--print-address=1", "--config-file", str(config)],
                    stdout=subprocess.PIPE, text=True)
        os.environ["DBUS_SESSION_BUS_ADDRESS"] = line_from(bus).strip()
        spawn(["ibus-daemon", "--panel=disable", "--config=disable", "--emoji-extension=disable",
               "--cache=none", "--address", os.environ["IBUS_ADDRESS"]])
        wait_for("private IBus did not start", (root / "ibus.sock").exists)
        subprocess.run(["gsettings", "set", "org.freedesktop.ibus.general",
                        "use-system-keyboard-layout", "true"], check=True)
        registered = subprocess.check_output(["ibus", "list-engine", "--name-only"], text=True)
        assert "talktype" in registered.split(), registered
        keys = Keyboard()
        stack.callback(keys.close)
        dictate = Dictation(feed, log, keys)

        try:
            for version in ("3.0", "4.0"):
                child = spawn([sys.executable, str(HERE / "live_ibus.py"), "--gtk", version],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
                field = Field(child, keys)
                subprocess.run(["ibus", "engine", "talktype"], check=True, timeout=20)
                dictate.after("ready:", 0)
                # The daemon queries FocusId asynchronously after activation.
                # Give it time to learn the property, then refocus a field so
                # verified edits can use a named input context.
                time.sleep(0.15)
                field.ask("focus", 1)
                wait_for("alternate field did not get focus", lambda: field.ask(field=1)["focus"])
                time.sleep(0.05)
                field.ask("focus", 0)
                wait_for("test field did not regain focus", lambda: field.ask()["focus"])
                script_checks(version, field, dictate)
                edit_checks(version, field, dictate)
                stop(child)
            no_surrounding_checks(dictate)
        except Exception:
            print(f"\nTalkType log\n{dictate.output()}", file=sys.stderr)
            raise


if __name__ == "__main__":
    if sys.argv[1:2] == ["--gtk"]:
        gtk_worker(sys.argv[2])
    else:
        live()
