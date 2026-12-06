#!/usr/bin/python3
"""A window that takes dropped files and writes down what it was given, for
the drag tests on Linux (see linux-test.sh). Made with GTK 3, under X11 or
Wayland as GDK_BACKEND says.

    drop_target_gtk.py <file to write to> <x> <y> [nothing]

With "nothing" it is a window that takes no drops at all. The place is only
kept where windows may place themselves (X11).

Written down, one line each:
    over            files are being dragged over the window
    left            ... and went away again, or were dropped
    uri <address>   a file that was dropped
    action <what>   what the drop is to do with the files
    forms <names>   the forms the files were offered in
"""
import sys

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, Gtk  # noqa: E402

out, x, y = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
takes_nothing = len(sys.argv) > 4


def note(line):
    with open(out, "a", encoding="utf-8") as notes:
        notes.write(line + "\n")


window = Gtk.Window(title="DropTarget")
window.set_default_size(300, 300)
window.add(Gtk.Label(label="drop here"))

if not takes_nothing:
    window.drag_dest_set(
        Gtk.DestDefaults.ALL,
        [],
        Gdk.DragAction.COPY | Gdk.DragAction.LINK | Gdk.DragAction.MOVE,
    )
    window.drag_dest_add_uri_targets()

    def received(_widget, context, _x, _y, data, _info, _time):
        for uri in data.get_uris():
            note("uri " + uri)
        nicks = context.get_selected_action().value_nicks
        note("action " + (nicks[0] if nicks else "none"))
        note("forms " + " ".join(sorted(form.name() for form in context.list_targets())))

    def over(*_):
        note("over")
        return False

    window.connect("drag-data-received", received)
    window.connect("drag-motion", over)
    window.connect("drag-leave", lambda *_: note("left"))

window.connect("destroy", Gtk.main_quit)
window.show_all()
window.move(x, y)
Gtk.main()
