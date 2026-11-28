# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
"""One file panel: drive bar, path bar, file list and status line."""
import fnmatch
import os
import re
import stat
import threading
import time

from gi.repository import Gdk, Gio, GLib, Gtk, Pango

from . import dialogs, remote
from .utils import (HOME, ICON_FOLDER, ICON_UP, display_name, group_digits, human_size,
                    icon_for_file, mount_point_of, natural_key, split_ext, tree_size)

C_ICON, C_NAME, C_EXT, C_SIZE, C_DATE, C_ATTR, C_INDEX, C_MARKED, C_WEIGHT = range(9)
DEFAULT_MARK_COLOR = "#e01b24"
LONG_PRESS_MS = 800  # "right button selects" mode: hold this long for the context menu
MODIFIER_KEYS = {Gdk.KEY_Shift_L, Gdk.KEY_Shift_R, Gdk.KEY_Control_L, Gdk.KEY_Control_R, Gdk.KEY_Alt_L,
                 Gdk.KEY_Alt_R, Gdk.KEY_Meta_L, Gdk.KEY_Meta_R, Gdk.KEY_Super_L, Gdk.KEY_Super_R,
                 Gdk.KEY_ISO_Level3_Shift, Gdk.KEY_Caps_Lock, Gdk.KEY_Num_Lock}


def _tp(row):
    return Gtk.TreePath.new_from_indices([row])


class Item:
    __slots__ = ("name", "is_dir", "is_link", "size", "mtime", "mode")

    def __init__(self, name, is_dir, is_link, size, mtime, mode):
        self.name, self.is_dir, self.is_link = name, is_dir, is_link
        self.size, self.mtime, self.mode = size, mtime, mode


class Panel(Gtk.Box):
    def __init__(self, win, side, path, sort_key="name", sort_rev=False):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        self.win = win
        self.side = side
        self.path = None
        self.items = []
        self.row_of = {}
        self.marked = set()
        self.dir_sizes = {}
        self.history, self.hist_idx = [], -1
        self.sort_key = sort_key if sort_key in ("name", "ext", "size", "date", "attr") else "name"
        self.sort_rev = bool(sort_rev)
        self.monitor = None
        self._reload_pending = False
        self._menu = None
        self._size_job = 0  # bumped to cancel a running "calculate all folder sizes"
        self._text_renderers = []
        self.qs_active, self.qs_text = False, ""  # quick search
        self._rdrag = None  # right-button selecting / dragging state
        self._rename_timer = 0
        self._rename_row = None
        self._renaming = None  # Item being renamed inline
        # Tab label: an EventBox so a middle click on the tab can close it.
        self.tab_label = Gtk.Label()
        self.tab_widget = Gtk.EventBox(visible_window=False)
        self.tab_widget.add(self.tab_label)
        self.tab_widget.connect("button-press-event", self._on_tab_click)
        self.tab_widget.show_all()
        self._build()
        self._update_sort_indicators()
        for p in (path, HOME, "/"):
            if p and self.chdir(p, quiet=True):
                break

    # ------------------------------------------------------------ UI

    def _build(self):
        header = Gtk.Box(spacing=6)
        self.drive_btn = Gtk.Button(relief=Gtk.ReliefStyle.NONE, focus_on_click=False)
        self.drive_btn.set_tooltip_text("Drives and mounts (Alt+F1 / Alt+F2)")
        bb = Gtk.Box(spacing=4)
        bb.pack_start(Gtk.Image.new_from_icon_name("drive-harddisk", Gtk.IconSize.MENU), False, False, 0)
        self.drive_label = Gtk.Label()
        bb.pack_start(self.drive_label, False, False, 0)
        bb.pack_start(Gtk.Image.new_from_icon_name("pan-down-symbolic", Gtk.IconSize.MENU), False, False, 0)
        self.drive_btn.add(bb)
        self.drive_btn.connect("clicked", lambda *_: self.show_drive_menu())
        header.pack_start(self.drive_btn, False, False, 0)
        self.free_label = Gtk.Label(xalign=0, ellipsize=Pango.EllipsizeMode.END)
        self.free_label.get_style_context().add_class("dim-label")
        header.pack_start(self.free_label, True, True, 0)
        self.pack_start(header, False, False, 0)

        self.path_entry = Gtk.Entry()
        self.path_entry.get_style_context().add_class("lc-path")
        self.path_entry.connect("activate", self._on_path_activate)
        self.path_entry.connect("key-press-event", self._on_path_key)
        self.path_entry.connect("focus-in-event", lambda *_: self.win.on_panel_focus(self) or False)
        self.path_entry.connect("button-press-event", self._on_path_click)
        self.path_entry.set_tooltip_text("Double-click for the folder menu (parents, history, hotlist)")
        self.pack_start(self.path_entry, False, False, 0)

        # icon, name, ext, size, date, attr, item index, marked, weight
        self.store = Gtk.ListStore(Gio.Icon, str, str, str, str, str, int, bool, int)
        self.tree = Gtk.TreeView(model=self.store, enable_search=False)
        self.tree.get_selection().set_mode(Gtk.SelectionMode.SINGLE)
        self.tree.get_style_context().add_class("lc-list")
        mark_color = self.win.config["colors"].get("marked_fg") or DEFAULT_MARK_COLOR
        self.tree.connect("row-activated", lambda _t, path, _c: self.activate_row(path))
        self.tree.connect("focus-in-event", lambda *_: self.win.on_panel_focus(self) or False)
        self.tree.connect("button-press-event", self._on_button_press)
        self.tree.connect_after("draw", self._draw_cursor_frame)
        self.tree.connect("cursor-changed", lambda t: t.queue_draw())
        self.tree.connect("focus-out-event", self._on_tree_focus_out)
        self.tree.connect("button-release-event", self._on_button_release)
        self.tree.connect("motion-notify-event", self._on_motion)
        self.columns = {}

        col = Gtk.TreeViewColumn(title="Name")
        pix = Gtk.CellRendererPixbuf(stock_size=Gtk.IconSize.MENU)
        col.pack_start(pix, False)
        col.add_attribute(pix, "gicon", C_ICON)
        txt = Gtk.CellRendererText(ellipsize=Pango.EllipsizeMode.END, foreground=mark_color)
        self._text_renderers.append(txt)
        self.name_renderer = txt
        txt.connect("editing-started", self._on_edit_started)
        txt.connect("edited", self._on_edited)
        txt.connect("editing-canceled", self._on_edit_canceled)
        col.pack_start(txt, True)
        for attr, idx in (("text", C_NAME), ("foreground-set", C_MARKED), ("weight", C_WEIGHT)):
            col.add_attribute(txt, attr, idx)
        col.set_sizing(Gtk.TreeViewColumnSizing.FIXED)
        col.set_fixed_width(220)
        col.set_expand(True)
        col.set_resizable(True)
        col.set_clickable(True)
        col.connect("clicked", self._on_header_clicked, "name")
        self.tree.append_column(col)
        self.columns["name"] = col

        self._add_col("Ext", C_EXT, "ext", 60, mark_color)
        self._add_col("Size", C_SIZE, "size", 105, mark_color, 1.0)
        self._add_col("Date", C_DATE, "date", 128, mark_color)
        self._add_col("Attr", C_ATTR, "attr", 92, mark_color)
        self.tree.set_fixed_height_mode(True)

        sw = Gtk.ScrolledWindow()
        sw.add(self.tree)
        self.scroller = sw
        # Quick search box floats over the bottom-left corner of the list
        overlay = Gtk.Overlay()
        overlay.add(sw)
        self.qs_box = Gtk.Box(spacing=6, halign=Gtk.Align.START, valign=Gtk.Align.END, margin=8)
        self.qs_box.get_style_context().add_class("lc-quicksearch")
        img = Gtk.Image.new_from_icon_name("edit-find-symbolic", Gtk.IconSize.MENU)
        self.qs_label = Gtk.Label()
        for w in (img, self.qs_label):
            w.show()
            self.qs_box.pack_start(w, False, False, 0)
        self.qs_box.set_no_show_all(True)
        overlay.add_overlay(self.qs_box)
        self.pack_start(overlay, True, True, 0)

        self.status = Gtk.Label(xalign=0, ellipsize=Pango.EllipsizeMode.END)
        self.status.get_style_context().add_class("lc-status")
        self.pack_start(self.status, False, False, 0)

    def _add_col(self, title, idx, key, width, mark_color, xalign=0.0):
        r = Gtk.CellRendererText(xalign=xalign, foreground=mark_color)
        self._text_renderers.append(r)
        col = Gtk.TreeViewColumn(title=title)
        col.pack_start(r, True)
        for attr, i in (("text", idx), ("foreground-set", C_MARKED), ("weight", C_WEIGHT)):
            col.add_attribute(r, attr, i)
        col.set_sizing(Gtk.TreeViewColumnSizing.FIXED)
        col.set_fixed_width(width)
        col.set_resizable(True)
        col.set_clickable(True)
        col.set_alignment(xalign)
        col.connect("clicked", self._on_header_clicked, key)
        self.tree.append_column(col)
        self.columns[key] = col

    def set_mark_color(self, color):
        for r in self._text_renderers:
            r.set_property("foreground", color or DEFAULT_MARK_COLOR)
        self.tree.queue_draw()

    def _on_tab_click(self, _w, ev):
        if ev.type == Gdk.EventType.BUTTON_PRESS and ev.button == 2:
            self.win.close_tab(self)
            return True
        return False

    def set_active_look(self, active):
        ctx = self.path_entry.get_style_context()
        (ctx.add_class if active else ctx.remove_class)("lc-active")
        self._is_active = active
        self.tree.queue_draw()

    def _draw_cursor_frame(self, tree, cr):
        """'Frame' cursor style: outline the cursor row instead of filling it.
        Solid frame in the active panel, dashed in the inactive one."""
        if self.win.config["cursor_style"] != "frame":
            return False
        tp, _ = tree.get_cursor()
        if tp is None:
            return False
        rect = tree.get_background_area(tp, None)
        _x, y = tree.convert_bin_window_to_widget_coords(0, rect.y)
        header_h = tree.convert_bin_window_to_widget_coords(0, 0)[1] if tree.get_headers_visible() else 0
        if y + rect.height <= header_h:
            return False  # scrolled out of view, under the column headers
        color = self.win.config["colors"].get("cursor_frame")
        rgba = Gdk.RGBA()
        if not (color and rgba.parse(color)):
            found, rgba = tree.get_style_context().lookup_color("theme_selected_bg_color")
            if not found:
                rgba.parse("#3584e4")
        cr.save()
        cr.rectangle(0, header_h, tree.get_allocated_width(), tree.get_allocated_height() - header_h)
        cr.clip()
        Gdk.cairo_set_source_rgba(cr, rgba)
        cr.set_line_width(1.5)
        if not getattr(self, "_is_active", True):
            cr.set_dash([3.0, 3.0])
        cr.rectangle(1.5, y + 1.0, tree.get_allocated_width() - 3.0, rect.height - 2.0)
        cr.stroke()
        cr.restore()
        return False

    def _on_path_click(self, entry, ev):
        if ev.type == Gdk.EventType._2BUTTON_PRESS and ev.button == 1:
            self.win.show_dir_menu(self)
            return True
        return False

    def tab_title(self):
        if not self.path:
            return "?"
        info = remote.remote_info(self.path)
        if info and self.path == info["root"]:
            return info["host"]
        return display_name(os.path.basename(self.path) or "/")

    def shown_path(self, path=None):
        """The folder as the user sees it (remote folders as sftp://user@host/folder)."""
        return display_name(remote.pretty_path(self.path if path is None else path))

    def remote_root(self):
        info = remote.remote_info(self.path)
        return info["root"] if info else None

    # ------------------------------------------------------------ navigation

    def full(self, name):
        return os.path.join(self.path, name)

    def chdir(self, path, select=None, add_history=True, quiet=False, keep_scroll=False):
        uri = remote.normalize_uri(path)
        if uri is not None:  # sftp://… / ssh://… : connect first, then come back here with the local path
            if not quiet:
                self.win.connect_uri(uri, self, select=select)
            return False
        path = os.path.normpath(os.path.abspath(os.path.expanduser(path)))
        info = remote.remote_info(path)
        if info and not quiet and not os.path.isdir(info["root"]):
            # a folder on a server that is no longer connected (hotlist, history, saved tab): reconnect
            self.win.connect_uri(remote.info_uri(info), self, select=select)
            return False
        if path != self.path:
            self.qs_close()
        if self._renaming is not None:
            return False  # don't pull the list away from under an inline rename (auto-refresh)
        items = self._read_dir(path, quiet)
        if items is None:
            return False
        same = path == self.path
        prev_row = self.cursor_row_index()
        scroll = self.scroller.get_vadjustment().get_value() if (same and keep_scroll) else None
        if select is None and same:
            select = self.cursor_name()
        if same:
            names = {it.name for it in items}
            self.marked &= names
            self.dir_sizes = {k: v for k, v in self.dir_sizes.items() if k in names}
        else:
            self.marked.clear()
            self.dir_sizes.clear()
            self._size_job += 1  # stop any size calculation for the old folder
            prev_row = 0
        self.path = path
        if add_history and (not self.history or self.history[self.hist_idx] != path):
            del self.history[self.hist_idx + 1:]
            self.history.append(path)
            self.hist_idx = len(self.history) - 1
        self.items = items
        self._populate(select, prev_row)
        if scroll is not None:
            GLib.idle_add(self.scroller.get_vadjustment().set_value, scroll)
        if not self.path_entry.has_focus():
            self.path_entry.set_text(self.shown_path())
        if not same:
            self._update_header()
            self._watch()
            self._update_tab()
            self.win.on_panel_path_changed(self)
        return True

    def reload(self, select=None):
        p = self.path
        root = self.remote_root()
        if root and not os.path.isdir(root):  # the server was disconnected
            p = HOME
        while p != "/" and not os.path.isdir(p):
            p = os.path.dirname(p)
        if p != self.path:
            self.chdir(p, quiet=True)
        else:
            self.chdir(p, select=select, add_history=False, quiet=True, keep_scroll=True)
            self._update_header()

    def go_up(self):
        if self.path == "/" or self.path == self.remote_root():
            return
        self.chdir(os.path.dirname(self.path), select=os.path.basename(self.path))

    def go_history(self, delta):
        i = self.hist_idx + delta
        if 0 <= i < len(self.history):
            if self.chdir(self.history[i], add_history=False):
                self.hist_idx = i

    def activate_row(self, tpath):
        idx = self.store[tpath][C_INDEX]
        if idx < 0:
            self.go_up()
            return
        it = self.items[idx]
        if it.is_dir:
            self.chdir(self.full(it.name))
        else:
            self.win.open_file(self.full(it.name))

    def _read_dir(self, path, quiet):
        try:
            with os.scandir(path) as it:
                entries = list(it)
        except OSError as e:
            if not quiet:
                dialogs.error(self.win, "Cannot open folder", f"{self.shown_path(path)}\n{e.strerror}")
            return None
        show_hidden = self.win.config["show_hidden"]
        items = []
        for e in entries:
            name = e.name
            if not show_hidden and name.startswith("."):
                continue
            try:
                is_link = e.is_symlink()
            except OSError:
                is_link = False
            try:
                st = e.stat()
            except OSError:
                try:
                    st = e.stat(follow_symlinks=False)  # broken symlink
                except OSError:
                    continue
            mode = st.st_mode
            is_dir = stat.S_ISDIR(mode)
            if is_link:
                try:
                    mode = e.stat(follow_symlinks=False).st_mode
                except OSError:
                    pass
            items.append(Item(name, is_dir, is_link, st.st_size, st.st_mtime, mode))
        return items

    def _on_path_activate(self, entry):
        text = os.path.expanduser(entry.get_text().strip())
        if remote.normalize_uri(text) is not None:
            entry.set_text(self.shown_path())
            self.chdir(text)
            self.tree.grab_focus()
            return
        if not os.path.isabs(text):
            text = os.path.join(self.path, text)
        if os.path.isdir(text):
            self.chdir(text)
        elif os.path.lexists(text):
            self.chdir(os.path.dirname(text), select=os.path.basename(text))
        else:
            dialogs.error(self.win, "Folder not found", display_name(text))
            entry.set_text(self.shown_path())
            return
        entry.set_text(self.shown_path())
        self.tree.grab_focus()

    def _on_path_key(self, entry, ev):
        if ev.keyval == Gdk.KEY_Escape:
            entry.set_text(self.shown_path())
            self.tree.grab_focus()
            return True
        return False

    # ------------------------------------------------------------ list

    def _sorted(self, items):
        key, rev = self.sort_key, self.sort_rev
        if key == "ext":
            fk = lambda i: (split_ext(i.name, i.is_dir)[1].lower(), natural_key(i.name))
        elif key == "size":
            fk = lambda i: (self.dir_sizes.get(i.name, -1) if i.is_dir else i.size, natural_key(i.name))
        elif key == "date":
            fk = lambda i: (i.mtime, natural_key(i.name))
        elif key == "attr":
            fk = lambda i: (i.mode, natural_key(i.name))
        else:
            fk = lambda i: natural_key(i.name)
        dir_key = (lambda i: natural_key(i.name)) if key == "ext" else fk
        dirs = sorted((i for i in items if i.is_dir), key=dir_key, reverse=rev)
        files = sorted((i for i in items if not i.is_dir), key=fk, reverse=rev)
        return dirs + files

    def _row(self, idx, it):
        stem, ext = split_ext(it.name, it.is_dir)
        if it.is_dir:
            size = group_digits(self.dir_sizes[it.name]) if it.name in self.dir_sizes else "<DIR>"
            icon = ICON_FOLDER
        else:
            size = group_digits(it.size)
            icon = icon_for_file(it.name)
        marked = it.name in self.marked
        return [icon, display_name(stem), display_name(ext), size,
                time.strftime("%Y-%m-%d %H:%M", time.localtime(it.mtime)),
                stat.filemode(it.mode), idx, marked, 700 if marked else 400]

    def _populate(self, select=None, fallback_row=0):
        self.items = self._sorted(self.items)
        self.row_of = {}
        has_up = self.path != "/" and self.path != self.remote_root()
        self.tree.set_model(None)
        self.store.clear()
        if has_up:
            self.store.append([ICON_UP, "..", "", "<UP>", "", "", -1, False, 400])
        for i, it in enumerate(self.items):
            self.store.append(self._row(i, it))
            self.row_of[it.name] = i + has_up
        self.tree.set_model(self.store)
        self._update_sort_indicators()  # GTK clears the header arrows when the model is detached
        n = len(self.store)
        if n:
            row = self.row_of.get(select) if select is not None else None
            if row is None:
                row = min(max(fallback_row, 0), n - 1)
            tp = Gtk.TreePath.new_from_indices([row])
            self.tree.set_cursor(tp, None, False)
            self.tree.scroll_to_cell(tp, None, False, 0, 0)
        self._update_status()

    def cursor_row_index(self):
        tp, _ = self.tree.get_cursor()
        return tp.get_indices()[0] if tp is not None else 0

    def cursor_item(self):
        """Item under the cursor, or None for '..' / empty list."""
        tp, _ = self.tree.get_cursor()
        if tp is None:
            return None
        idx = self.store[tp][C_INDEX]
        return self.items[idx] if idx >= 0 else None

    def cursor_is_parent(self):
        tp, _ = self.tree.get_cursor()
        return tp is not None and self.store[tp][C_INDEX] < 0

    def cursor_name(self):
        it = self.cursor_item()
        return it.name if it else None

    def selected_names(self):
        """Marked items, or the item under the cursor when nothing is marked."""
        if self.marked:
            return [it.name for it in self.items if it.name in self.marked]
        name = self.cursor_name()
        return [name] if name else []

    def move_cursor(self, delta):
        n = len(self.store)
        if not n:
            return
        row = min(max(self.cursor_row_index() + delta, 0), n - 1)
        tp = Gtk.TreePath.new_from_indices([row])
        self.tree.set_cursor(tp, None, False)
        self.tree.scroll_to_cell(tp, None, False, 0, 0)

    # ------------------------------------------------------------ sorting

    def _on_header_clicked(self, _col, key):
        self.set_sort(key)

    def set_sort(self, key):
        if self.sort_key == key:
            self.sort_rev = not self.sort_rev
        else:
            self.sort_key, self.sort_rev = key, False
        self._update_sort_indicators()
        self._populate(self.cursor_name())

    def _update_sort_indicators(self):
        for key, col in self.columns.items():
            col.set_sort_indicator(key == self.sort_key)
            col.set_sort_order(Gtk.SortType.DESCENDING if self.sort_rev else Gtk.SortType.ASCENDING)

    # ------------------------------------------------------------ marking

    def _set_row_mark(self, row, marked):
        r = self.store[Gtk.TreePath.new_from_indices([row])]
        r[C_MARKED] = marked
        r[C_WEIGHT] = 700 if marked else 400

    def toggle_mark_at(self, tpath):
        idx = self.store[tpath][C_INDEX]
        if idx < 0:
            return None
        name = self.items[idx].name
        state = name not in self.marked
        (self.marked.add if state else self.marked.discard)(name)
        self._set_row_mark(tpath.get_indices()[0], state)
        self._update_status()
        return state

    def toggle_cursor(self, move=0, calc_size=False):
        tp, _ = self.tree.get_cursor()
        if tp is None:
            return
        state = self.toggle_mark_at(tp)
        it = self.cursor_item()
        if calc_size and state and it and it.is_dir:
            self.calc_dir_size(it.name)
        if move:
            self.move_cursor(move)

    def _refresh_marks(self):
        for row in self.store:
            idx = row[C_INDEX]
            m = idx >= 0 and self.items[idx].name in self.marked
            if row[C_MARKED] != m:
                row[C_MARKED] = m
                row[C_WEIGHT] = 700 if m else 400
        self._update_status()

    def mark_all(self, state=True):
        self.marked = {it.name for it in self.items} if state else set()
        self._refresh_marks()

    def unmark_all(self):
        self.mark_all(False)

    def invert_marks(self):
        """Num *: every file and folder flips (marked <-> unmarked)."""
        self.marked = {it.name for it in self.items if it.name not in self.marked}
        self._refresh_marks()

    def mark_pattern(self, pattern, state=True):
        pats = [p.lower() for p in re.split(r"[;\s]+", pattern) if p]
        pats = ["*" if p == "*.*" else p for p in pats]
        with_dirs = self.win.config["mark_group_dirs"]
        for it in self.items:
            if it.is_dir and not with_dirs:
                continue
            if any(fnmatch.fnmatchcase(it.name.lower(), p) for p in pats):
                (self.marked.add if state else self.marked.discard)(it.name)
        self._refresh_marks()

    def mark_range(self, a, b):
        for row in range(min(a, b), max(a, b) + 1):
            idx = self.store[Gtk.TreePath.new_from_indices([row])][C_INDEX]
            if idx >= 0:
                self.marked.add(self.items[idx].name)
        self._refresh_marks()

    # ------------------------------------------------------------ folder sizes

    def calc_dir_size(self, name):
        path, full = self.path, self.full(name)

        def work():
            size, _ = tree_size(full)
            GLib.idle_add(self._set_dir_size, path, name, size)

        threading.Thread(target=work, daemon=True).start()

    def calc_all_dir_sizes(self):
        """Calculate the size of every folder shown in this panel, one after another."""
        names = [it.name for it in self.items if it.is_dir]
        if not names:
            return
        self._size_job += 1
        job, path = self._size_job, self.path
        cancel = threading.Event()
        for name in names:
            row = self.row_of.get(name)
            if row is not None and name not in self.dir_sizes:
                self.store[Gtk.TreePath.new_from_indices([row])][C_SIZE] = "…"

        def work():
            for name in names:
                if self._size_job != job:
                    cancel.set()
                    return
                size, _ = tree_size(os.path.join(path, name), cancel)
                GLib.idle_add(self._set_dir_size, path, name, size)
            GLib.idle_add(self._sizes_done, path, job)

        threading.Thread(target=work, daemon=True).start()

    def _sizes_done(self, path, job):
        if path == self.path and job == self._size_job and self.sort_key == "size":
            self._populate(self.cursor_name(), self.cursor_row_index())
        return False

    def _set_dir_size(self, path, name, size):
        if path != self.path or name not in self.row_of:
            return False
        self.dir_sizes[name] = size
        self.store[Gtk.TreePath.new_from_indices([self.row_of[name]])][C_SIZE] = group_digits(size)
        self._update_status()
        return False

    # ------------------------------------------------------------ status / header

    def _update_status(self):
        files = [i for i in self.items if not i.is_dir]
        dirs = [i for i in self.items if i.is_dir]
        mf = [i for i in files if i.name in self.marked]
        md = [i for i in dirs if i.name in self.marked]
        total = sum(i.size for i in files)
        marked = sum(i.size for i in mf) + sum(self.dir_sizes.get(i.name, 0) for i in md)
        self.status.set_text(f"{human_size(marked)} / {human_size(total)} in "
                             f"{len(mf)} / {len(files)} files, {len(md)} / {len(dirs)} folders")

    def _update_header(self):
        mp = mount_point_of(self.path)
        name = mp
        try:
            mount = Gio.File.new_for_path(self.path).find_enclosing_mount(None)
            name = mount.get_name()
        except GLib.Error:
            pass
        self.drive_label.set_text(display_name(name if mp != "/" else "/"))
        try:
            sv = os.statvfs(self.path)
            free, total = sv.f_bavail * sv.f_frsize, sv.f_blocks * sv.f_frsize
            self.free_label.set_text(f"{human_size(free)} free of {human_size(total)}")
        except OSError:
            self.free_label.set_text("")

    def _update_tab(self):
        self.tab_label.set_text(self.tab_title())
        self.tab_widget.set_tooltip_text(f"{self.shown_path()}\nMiddle-click to close")

    # ------------------------------------------------------------ watching

    def _watch(self):
        self.stop_watching()
        try:
            self.monitor = Gio.File.new_for_path(self.path).monitor_directory(Gio.FileMonitorFlags.WATCH_MOVES, None)
            self.monitor.connect("changed", self._on_dir_changed)
        except GLib.Error:
            self.monitor = None

    def stop_watching(self):
        if self.monitor is not None:
            self.monitor.cancel()
            self.monitor = None

    def _on_dir_changed(self, *_):
        if not self._reload_pending:
            self._reload_pending = True
            GLib.timeout_add(400, self._auto_reload)

    def _auto_reload(self):
        self._reload_pending = False
        self.reload()
        return False

    # ------------------------------------------------------------ mouse

    def _on_button_press(self, tree, ev):
        if ev.type == Gdk.EventType._2BUTTON_PRESS:
            self._cancel_click_rename()  # a double click opens, it doesn't rename
            return False
        if ev.type != Gdk.EventType.BUTTON_PRESS:
            return False
        self.qs_close()
        if ev.button == 8:
            self.go_history(-1)
            return True
        if ev.button == 9:
            self.go_history(1)
            return True
        if ev.window != tree.get_bin_window():
            return False
        hit = tree.get_path_at_pos(int(ev.x), int(ev.y))
        mods = ev.state & Gtk.accelerator_get_default_mod_mask()
        cfg = self.win.config
        if ev.button == 3:
            tree.grab_focus()
            self._cancel_click_rename()
            if not cfg["right_click_selects"]:
                if hit:
                    tree.set_cursor(hit[0], None, False)
                self.win.show_context_menu(self, ev)
                return True
            # Total Commander style: right button marks; drag to mark more; hold for the context menu.
            self._rdrag = {"state": None, "last": None, "start": ev.time, "moved": False}
            if hit:
                self._rdrag_apply(hit[0].get_indices()[0])
            return True
        if ev.button == 1 and hit:
            if not mods and cfg["click_rename"]:
                cur = tree.get_cursor()[0]
                # A click on the name of the file that already has the cursor (in the focused panel) renames it.
                if (tree.has_focus() and cur is not None and cur.compare(hit[0]) == 0
                        and hit[1] is self.columns["name"] and self.store[hit[0]][C_INDEX] >= 0):
                    self._schedule_click_rename(cur.get_indices()[0])
                else:
                    self._cancel_click_rename()
            if mods == Gdk.ModifierType.CONTROL_MASK:
                tree.grab_focus()
                self.toggle_mark_at(hit[0])
                tree.set_cursor(hit[0], None, False)
                return True
            if mods == Gdk.ModifierType.SHIFT_MASK:
                tree.grab_focus()
                self.mark_range(self.cursor_row_index(), hit[0].get_indices()[0])
                tree.set_cursor(hit[0], None, False)
                return True
        return False

    # ------------------------------------------------------------ right-button selecting

    def _rdrag_apply(self, row):
        """Mark/unmark every row from the last one touched up to row. The first row decides
        whether this drag marks or unmarks (like Total Commander)."""
        d = self._rdrag
        last = d["last"]
        rows = [row] if last is None else range(min(last, row), max(last, row) + 1)
        for r in rows:
            if r == last:
                continue
            idx = self.store[_tp(r)][C_INDEX]
            if idx < 0:
                continue
            name = self.items[idx].name
            if d["state"] is None:
                d["state"] = name not in self.marked
            (self.marked.add if d["state"] else self.marked.discard)(name)
            self._set_row_mark(r, d["state"])
        d["last"] = row
        self.tree.set_cursor(_tp(row), None, False)
        self.tree.scroll_to_cell(_tp(row), None, False, 0, 0)
        self._update_status()

    def _on_motion(self, tree, ev):
        d = self._rdrag
        if d is None or ev.window != tree.get_bin_window():
            return False
        if not ev.state & Gdk.ModifierType.BUTTON3_MASK:
            self._rdrag = None
            return False
        n = len(self.store)
        hit = tree.get_path_at_pos(int(ev.x), int(ev.y))
        if hit:
            row = hit[0].get_indices()[0]
        elif d["last"] is not None and ev.y < 0:
            row = max(d["last"] - 1, 0)  # dragged above the list: scroll up
        elif d["last"] is not None and ev.y >= tree.get_visible_rect().height:
            row = min(d["last"] + 1, n - 1)  # dragged below the list: scroll down
        else:
            return False
        if row != d["last"]:
            d["moved"] = True
            self._rdrag_apply(row)
        return True

    def _on_button_release(self, tree, ev):
        if ev.button != 3 or self._rdrag is None:
            return False
        d, self._rdrag = self._rdrag, None
        if not d["moved"] and ev.time - d["start"] >= LONG_PRESS_MS:
            # Long right click: keep the clicked item marked so the menu acts on it, then show the menu.
            if d["last"] is not None:
                idx = self.store[_tp(d["last"])][C_INDEX]
                if idx >= 0:
                    self.marked.add(self.items[idx].name)
                    self._set_row_mark(d["last"], True)
                    self._update_status()
            self.win.show_context_menu(self, ev)
        return True

    # ------------------------------------------------------------ quick search

    @staticmethod
    def _qs_match(name, text):
        name, text = name.lower(), text.lower()
        if "*" in text or "?" in text:
            return fnmatch.fnmatchcase(name, text + "*")
        return name.startswith(text)

    def _qs_find(self, text, start, step, skip_current):
        n = len(self.store)
        for k in range(n):
            r = (start + (k + (1 if skip_current else 0)) * step) % n
            idx = self.store[_tp(r)][C_INDEX]
            if idx >= 0 and self._qs_match(display_name(self.items[idx].name), text):
                return r
        return None

    def _goto_row(self, row):
        self.tree.set_cursor(_tp(row), None, False)
        self.tree.scroll_to_cell(_tp(row), None, True, 0.5, 0)

    def qs_start(self, ch=""):
        self.qs_active, self.qs_text = True, ""
        self._qs_show()
        if ch:
            self.qs_type(ch)

    def qs_type(self, ch):
        cand = self.qs_text + ch
        row = self._qs_find(cand, self.cursor_row_index(), 1, False)
        if row is None:
            return  # like Total Commander: a letter that matches nothing is not accepted
        self.qs_text = cand
        self._goto_row(row)
        self._qs_show()

    def _qs_show(self):
        self.qs_label.set_text(self.qs_text or " ")
        self.qs_box.show()

    def qs_close(self):
        if self.qs_active:
            self.qs_active = False
            self.qs_box.hide()

    def qs_key(self, ev):
        """Handle a key while quick search is open. False = search closed, process the key normally."""
        kv = ev.keyval
        if kv in MODIFIER_KEYS:
            return True
        mods = ev.state & Gtk.accelerator_get_default_mod_mask()
        if kv == Gdk.KEY_Escape:
            self.qs_close()
            return True
        if kv == Gdk.KEY_BackSpace:
            self.qs_text = self.qs_text[:-1]
            self._qs_show()
            return True
        if kv in (Gdk.KEY_Up, Gdk.KEY_Down) and not mods:
            if self.qs_text:
                row = self._qs_find(self.qs_text, self.cursor_row_index(), -1 if kv == Gdk.KEY_Up else 1, True)
                if row is not None:
                    self._goto_row(row)
            return True
        uc = Gdk.keyval_to_unicode(kv)
        ctrl_only = mods & Gdk.ModifierType.CONTROL_MASK and not mods & Gdk.ModifierType.MOD1_MASK
        if uc >= 32 and chr(uc).isprintable() and not ctrl_only:
            self.qs_type(chr(uc))
            return True
        self.qs_close()
        return False

    def _on_tree_focus_out(self, tree, _ev):
        self.qs_close()
        self._cancel_click_rename()
        tree.queue_draw()
        return False

    # ------------------------------------------------------------ inline rename

    def _schedule_click_rename(self, row):
        self._cancel_click_rename()
        self._rename_row = row
        delay = Gtk.Settings.get_default().props.gtk_double_click_time + 150
        self._rename_timer = GLib.timeout_add(delay, self._click_rename_fire)

    def _cancel_click_rename(self):
        if self._rename_timer:
            GLib.source_remove(self._rename_timer)
            self._rename_timer = 0

    def _click_rename_fire(self):
        self._rename_timer = 0
        if self.tree.has_focus() and self.cursor_row_index() == self._rename_row:
            self.start_rename()
        return False

    def start_rename(self):
        """Edit the focused file's name in place (F2 / Shift+F6 / slow click)."""
        it = self.cursor_item()
        tp, _ = self.tree.get_cursor()
        if it is None or tp is None:
            return
        self._cancel_click_rename()
        self.qs_close()
        self._renaming = it
        self.name_renderer.set_property("editable", True)
        self.tree.grab_focus()
        self.tree.set_cursor_on_cell(tp, self.columns["name"], self.name_renderer, True)

    def _on_edit_started(self, _renderer, editable, _path):
        it = self._renaming
        if it is None or not isinstance(editable, Gtk.Entry):
            return
        name = display_name(it.name)
        editable.set_text(name)
        stem_only = self.win.config["rename_select_stem"] and not it.is_dir
        end = len(split_ext(name)[0]) if stem_only else len(name)

        def select():
            editable.select_region(0, end)
            return False

        GLib.idle_add(select)

    def _on_edited(self, renderer, _path, new_text):
        renderer.set_property("editable", False)
        it, self._renaming = self._renaming, None
        self.tree.grab_focus()
        if it is not None:
            self.win.rename_item(self, it, new_text)

    def _on_edit_canceled(self, renderer):
        renderer.set_property("editable", False)
        self._renaming = None
        self.tree.grab_focus()

    # ------------------------------------------------------------ drives

    def show_drive_menu(self):
        menu = Gtk.Menu()

        def add(label, icon, cb):
            item = Gtk.MenuItem()
            box = Gtk.Box(spacing=8)
            if isinstance(icon, str):
                img = Gtk.Image.new_from_icon_name(icon, Gtk.IconSize.MENU)
            else:
                img = Gtk.Image.new_from_gicon(icon, Gtk.IconSize.MENU)
            box.pack_start(img, False, False, 0)
            box.pack_start(Gtk.Label(label=label, xalign=0), True, True, 0)
            item.add(box)
            item.connect("activate", lambda *_: cb())
            menu.append(item)

        add("/   File System", "drive-harddisk", lambda: self.chdir("/"))
        add("~   Home", "user-home", lambda: self.chdir(HOME))
        vm = Gio.VolumeMonitor.get()
        mounts = [m for m in vm.get_mounts() if not m.is_shadowed() and m.get_root().get_path()
                  and m.get_root().get_uri_scheme() != "sftp"]
        volumes = [v for v in vm.get_volumes() if v.get_mount() is None and v.can_mount()]
        if mounts or volumes:
            menu.append(Gtk.SeparatorMenuItem())
        for m in mounts:
            root = m.get_root().get_path()
            add(f"{m.get_name()}   ({display_name(root)})", m.get_icon(), lambda r=root: self.chdir(r))
        for v in volumes:
            add(f"Mount “{v.get_name()}”", v.get_icon(), lambda v=v: self._mount_volume(v))

        # --- SSH / SFTP: connected servers, then saved sites
        menu.append(Gtk.SeparatorMenuItem())
        connected = remote.connected_servers()
        live = set()
        for _name, root, info in connected:
            live.add((info["host"], info["user"], info["port"]))
            add(f"{remote.server_label(info)}   (connected)", "network-server", lambda r=root: self.chdir(r))
        cfg_hosts = remote.ssh_config_hosts() if self.win.config["show_ssh_config_hosts"] else []
        sites = self.win.config["sites"] + [s for s in cfg_hosts
                                            if not any(x["host"] == s["host"] for x in self.win.config["sites"])]
        for site in sites:
            key = (site["host"], site.get("user", ""), int(site.get("port") or 22))
            if key in live:
                continue
            add(remote.site_label(site), "network-workgroup", lambda s=site: self.win.connect_site(s, self))
        for _name, root, info in connected:
            add(f"Disconnect {remote.server_label(info)}", "network-offline",
                lambda i=info: self.win.disconnect_server(i))
        add("Connect to Server…   (Ctrl+N)", "network-server", lambda: self.win.act_connect(self))
        menu.show_all()
        menu.attach_to_widget(self.drive_btn, None)
        self._menu = menu
        menu.popup_at_widget(self.drive_btn, Gdk.Gravity.SOUTH_WEST, Gdk.Gravity.NORTH_WEST, None)

    def _mount_volume(self, volume):
        op = Gtk.MountOperation.new(self.win)

        def done(vol, res, _data):
            try:
                vol.mount_finish(res)
                mount = vol.get_mount()
                if mount and mount.get_root().get_path():
                    self.chdir(mount.get_root().get_path())
            except GLib.Error as e:
                dialogs.error(self.win, "Could not mount volume", e.message)

        volume.mount(Gio.MountMountFlags.NONE, op, None, done, None)
