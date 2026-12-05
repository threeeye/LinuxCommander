# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
"""Small modal dialogs."""
import os
import time

from gi.repository import GLib, Gtk

from .utils import display_name, group_digits, split_ext


def ask_text(parent, title, prompt, default="", select_stem=False):
    d = Gtk.Dialog(title=title, transient_for=parent, modal=True)
    d.add_buttons("_Cancel", Gtk.ResponseType.CANCEL, "_OK", Gtk.ResponseType.OK)
    d.set_default_response(Gtk.ResponseType.OK)
    area = d.get_content_area()
    area.set_spacing(6)
    area.set_border_width(10)
    area.add(Gtk.Label(label=prompt, xalign=0))
    entry = Gtk.Entry(text=default, activates_default=True, width_chars=60)
    area.add(entry)
    d.show_all()

    if select_stem and default:
        stem = split_ext(default)[0]

        def select():
            entry.grab_focus()
            entry.select_region(0, len(stem))
            return False

        select()
        GLib.idle_add(select)

    resp = d.run()
    text = entry.get_text()
    d.destroy()
    return text if resp == Gtk.ResponseType.OK else None


def confirm(parent, title, text, ok_label="_OK", secondary=None):
    d = Gtk.MessageDialog(transient_for=parent, modal=True, message_type=Gtk.MessageType.QUESTION,
                          buttons=Gtk.ButtonsType.NONE, text=text)
    d.set_title(title)
    if secondary:
        d.format_secondary_text(secondary)
    d.add_buttons("_Cancel", Gtk.ResponseType.CANCEL, ok_label, Gtk.ResponseType.OK)
    d.set_default_response(Gtk.ResponseType.OK)
    resp = d.run()
    d.destroy()
    return resp == Gtk.ResponseType.OK


def error(parent, text, secondary=None):
    d = Gtk.MessageDialog(transient_for=parent, modal=True, message_type=Gtk.MessageType.ERROR,
                          buttons=Gtk.ButtonsType.OK, text=text)
    if secondary:
        d.format_secondary_text(secondary)
    d.run()
    d.destroy()


def _file_info(path):
    try:
        st = os.stat(path)
    except OSError:
        return "?", 0
    when = time.strftime("%Y-%m-%d %H:%M:%S", time.localtime(st.st_mtime))
    return f"{group_digits(st.st_size)} bytes    {when}", st.st_mtime


CONFLICT_BUTTONS = [
    ("_Overwrite", "overwrite"),
    ("Overwrite _All", "overwrite_all"),
    ("Overwrite All Ol_der", "older"),
    ("_Cancel", "cancel"),
    ("_Skip", "skip"),
    ("S_kip All", "skip_all"),
    ("Auto-_Rename", "rename"),
    ("Auto-Rename A_ll", "rename_all"),
]


def conflict_dialog(parent, src, dst):
    """Ask what to do when dst already exists. Returns one of the codes above."""
    d = Gtk.Dialog(title="File already exists", transient_for=parent, modal=True)
    d.set_border_width(10)
    area = d.get_content_area()
    area.set_spacing(10)

    head = Gtk.Label(xalign=0)
    head.set_markup(f"<b>{GLib.markup_escape_text(display_name(os.path.basename(dst)))}</b>"
                    " already exists in the target folder.")
    area.add(head)

    old_txt, old_m = _file_info(dst)
    new_txt, new_m = _file_info(src)
    grid = Gtk.Grid(column_spacing=12, row_spacing=4)
    rows = [("Existing:", old_txt + ("   (newer)" if old_m > new_m else "")),
            ("Replace with:", new_txt + ("   (newer)" if new_m > old_m else ""))]
    for i, (a, b) in enumerate(rows):
        grid.attach(Gtk.Label(label=a, xalign=0), 0, i, 1, 1)
        grid.attach(Gtk.Label(label=b, xalign=0), 1, i, 1, 1)
    area.add(grid)

    bgrid = Gtk.Grid(column_spacing=6, row_spacing=6, column_homogeneous=True)
    for i, (label, _code) in enumerate(CONFLICT_BUTTONS):
        b = Gtk.Button.new_with_mnemonic(label)
        b.connect("clicked", lambda _b, i=i: d.response(i))
        bgrid.attach(b, i % 4, i // 4, 1, 1)
    area.add(bgrid)
    d.show_all()
    resp = d.run()
    d.destroy()
    if resp is None or resp < 0 or resp >= len(CONFLICT_BUTTONS):
        return "cancel"
    return CONFLICT_BUTTONS[resp][1]
