#!/usr/bin/python3
"""A GTK 4 text view in its own process, for live_x11.py: a toolkit whose offsets
TalkType has not validated, so that it must refuse to erase in it.

Prints its window's X id when it is up; prints the text view's contents on each line
read from stdin; exits when stdin closes."""
import sys

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("GdkX11", "4.0")
from gi.repository import GLib, Gtk  # noqa: E402

app = Gtk.Application(application_id="local.talktype.gtk4field")


def activate(app):
    window = Gtk.ApplicationWindow(application=app)
    view = Gtk.TextView()
    window.set_child(view)
    window.present()
    view.grab_focus()
    GLib.timeout_add(500, lambda: print(window.get_surface().get_xid(), flush=True) and False)

    def on_stdin(fd, condition):
        if condition & GLib.IO_HUP and not condition & GLib.IO_IN:
            app.quit()
            return False
        if not sys.stdin.readline():
            app.quit()
            return False
        buffer = view.get_buffer()
        print(repr(buffer.get_text(*buffer.get_bounds(), True)), flush=True)
        return True

    GLib.io_add_watch(sys.stdin.fileno(), GLib.IO_IN | GLib.IO_HUP, on_stdin)


app.connect("activate", activate)
app.run([])
