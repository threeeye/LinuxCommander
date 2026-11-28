# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
"""Preferences window: Appearance, Behavior, Folder Menu and Hotlist pages."""
import os

from gi.repository import Gdk, Gtk, Pango

from .panel import DEFAULT_MARK_COLOR, LONG_PRESS_MS
from .utils import display_name, hotlist_label

# (config key, label, fallback shown in the color button when the theme color is used)
COLOR_SETTINGS = [
    ("bg", "List background", "#ffffff"),
    ("fg", "List text", "#000000"),
    ("cursor_bg", "Focused file background (filled style)", "#3584e4"),
    ("cursor_fg", "Focused file text (filled style)", "#ffffff"),
    ("cursor_frame", "Focused file frame (frame style)", "#3584e4"),
    ("marked_fg", "Selected (marked) file text", DEFAULT_MARK_COLOR),
]

CURSOR_STYLES = [("filled", "Filled row (theme default)"), ("frame", "Frame only, like Total Commander")]

# Built-in color themes: id -> (label, colors, cursor style)
BUILTIN_THEMES = {
    "gtk": ("System (follow the GTK theme)", {}, "filled"),
    "standard": ("Standard (classic Total Commander blue)",
                 {"bg": "rgb(0,0,128)", "fg": "rgb(255,255,255)", "marked_fg": "rgb(0,255,0)",
                  "cursor_frame": "rgb(0,255,0)"}, "frame"),
}

QUICK_SEARCH_MODES = [
    ("off", "Off (typing goes to the command line)"),
    ("ctrl_alt", "Ctrl+Alt+letters"),
    ("alt", "Alt+letters"),
    ("letters", "Letters only (click the command line to type commands)"),
]

MENU_SECTIONS = [
    ("menu_show_parents", "Show “Parent folders”"),
    ("menu_show_recent", "Show “Recent folders”"),
    ("menu_show_bookmarks", "Show “Bookmarks (shared with Nemo)”"),
]


def build_css(colors, cursor_style="filled"):
    """CSS for the file lists from the colors dict."""
    c = {k: v for k, v in colors.items() if v}
    css = []
    rule = []
    if "bg" in c:
        rule.append(f"background-color: {c['bg']};")
    if "fg" in c:
        rule.append(f"color: {c['fg']};")
    if rule:
        css.append("treeview.view.lc-list { %s }" % " ".join(rule))

    sel = "treeview.view.lc-list:selected, treeview.view.lc-list:selected:focus"
    if cursor_style == "frame":
        # Paint the cursor row exactly like a normal row (a 'transparent' fill makes some themes, e.g. Mint-Y,
        # paint it white); the panel then draws a frame around it (Panel._draw_cursor_frame).
        bg = c.get("bg", "@theme_base_color")
        fg = c.get("fg", "@theme_text_color")
        css.append(f"{sel} {{ background-color: {bg}; background-image: none; color: {fg}; }}")
        css.append("treeview.view.lc-list { outline-width: 0; }")
    else:
        rule = []
        if "cursor_bg" in c:
            rule.append(f"background-color: {c['cursor_bg']}; background-image: none;")
        if "cursor_fg" in c:
            rule.append(f"color: {c['cursor_fg']};")
        if rule:
            css.append(f"{sel} {{ {' '.join(rule)} }}")
    return "\n".join(css).encode()


def _rgba(text):
    rgba = Gdk.RGBA()
    rgba.parse(text)
    return rgba


def _page(title):
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, margin=16)
    head = Gtk.Label(xalign=0)
    head.set_markup(f"<big><b>{title}</b></big>")
    box.pack_start(head, False, False, 0)
    return box


def _note(text):
    lbl = Gtk.Label(label=text, xalign=0, wrap=True, max_width_chars=60)
    lbl.get_style_context().add_class("dim-label")
    return lbl


class PreferencesDialog(Gtk.Dialog):
    """Appearance changes are previewed live; Cancel restores everything."""

    def __init__(self, win, page=None):
        super().__init__(title="Preferences", transient_for=win, modal=True)
        self.win = win
        cfg = win.config
        self.orig_colors = dict(cfg["colors"])
        self.orig_style = cfg["cursor_style"]
        self.themes = {k: dict(v) for k, v in cfg["themes"].items() if isinstance(v, dict)}
        self._loading = False
        self.add_buttons("_Cancel", Gtk.ResponseType.CANCEL, "_Save", Gtk.ResponseType.OK)
        self.set_default_response(Gtk.ResponseType.OK)
        self.set_default_size(760, 480)

        self.stack = Gtk.Stack(transition_type=Gtk.StackTransitionType.CROSSFADE)
        sidebar = Gtk.StackSidebar(stack=self.stack)
        sidebar.set_size_request(160, -1)
        body = Gtk.Box()
        body.pack_start(sidebar, False, False, 0)
        body.pack_start(Gtk.Separator(orientation=Gtk.Orientation.VERTICAL), False, False, 0)
        body.pack_start(self.stack, True, True, 0)
        area = self.get_content_area()
        area.pack_start(body, True, True, 0)

        self.stack.add_titled(self._build_appearance(), "appearance", "Appearance")
        behavior = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER)
        behavior.add(self._build_behavior())
        self.stack.add_titled(behavior, "behavior", "Behavior")
        self.stack.add_titled(self._build_folder_menu(), "folder_menu", "Folder Menu")
        self.stack.add_titled(self._build_hotlist(), "hotlist", "Hotlist")
        self.stack.add_titled(self._build_connections(), "connections", "Connections")
        self.show_all()
        if page:
            self.stack.set_visible_child_name(page)

    # ------------------------------------------------------------ pages

    def _build_appearance(self):
        box = _page("Appearance")
        theme_box = Gtk.Box(spacing=8)
        theme_box.pack_start(Gtk.Label(label="Theme:"), False, False, 0)
        self.theme_combo = Gtk.ComboBoxText()
        self.theme_combo.connect("changed", self._on_theme_selected)
        theme_box.pack_start(self.theme_combo, False, False, 0)
        save_btn = Gtk.Button.new_with_mnemonic("Save as _Theme…")
        save_btn.connect("clicked", self._on_save_theme)
        theme_box.pack_start(save_btn, False, False, 0)
        self.del_theme_btn = Gtk.Button.new_with_mnemonic("_Delete Theme")
        self.del_theme_btn.connect("clicked", self._on_delete_theme)
        theme_box.pack_start(self.del_theme_btn, False, False, 0)
        box.pack_start(theme_box, False, False, 0)
        self._fill_theme_combo()

        style_box = Gtk.Box(spacing=12)
        style_box.pack_start(Gtk.Label(label="Focused file style:"), False, False, 0)
        self.style_combo = Gtk.ComboBoxText()
        for sid, label in CURSOR_STYLES:
            self.style_combo.append(sid, label)
        self.style_combo.set_active_id(self.orig_style)
        self.style_combo.connect("changed", self._on_change)
        style_box.pack_start(self.style_combo, False, False, 0)
        box.pack_start(style_box, False, False, 0)

        sub = Gtk.Label(xalign=0)
        sub.set_markup("<b>File list colors</b>")
        box.pack_start(sub, False, False, 6)
        box.pack_start(_note("Tick a box to use your own color; untick it to follow the theme."), False, False, 0)
        grid = Gtk.Grid(column_spacing=12, row_spacing=6)
        self.rows = {}
        for i, (key, label, fallback) in enumerate(COLOR_SETTINGS):
            current = self.orig_colors.get(key)
            check = Gtk.CheckButton(label=label)
            check.set_active(bool(current))
            button = Gtk.ColorButton.new_with_rgba(_rgba(current or fallback))
            button.set_title(label)
            button.set_sensitive(bool(current))
            check.connect("toggled", self._on_change)
            button.connect("color-set", self._on_change)
            grid.attach(check, 0, i, 1, 1)
            grid.attach(button, 1, i, 1, 1)
            self.rows[key] = (check, button)
        box.pack_start(grid, False, False, 0)
        reset = Gtk.Button.new_with_mnemonic("_Reset to theme colors")
        reset.connect("clicked", self._on_reset)
        rbox = Gtk.Box()
        rbox.pack_start(reset, False, False, 0)
        box.pack_start(rbox, False, False, 6)
        return box

    def _build_behavior(self):
        cfg = self.win.config
        box = _page("Behavior")
        self.bool_checks = {}

        def section(title):
            lbl = Gtk.Label(xalign=0, margin_top=6)
            lbl.set_markup(f"<b>{title}</b>")
            box.pack_start(lbl, False, False, 0)

        def check(key, label, note=None):
            c = Gtk.CheckButton.new_with_mnemonic(label)
            c.set_active(cfg[key])
            c.set_margin_start(12)
            box.pack_start(c, False, False, 0)
            if note:
                n = _note(note)
                n.set_margin_start(40)
                box.pack_start(n, False, False, 0)
            self.bool_checks[key] = c
            return c

        def combo(label, options, current):
            row = Gtk.Box(spacing=8, margin_start=12)
            row.pack_start(Gtk.Label(label=label), False, False, 0)
            cb = Gtk.ComboBoxText()
            for oid, text in options:
                cb.append(oid, text)
            cb.set_active_id(current)
            row.pack_start(cb, False, False, 0)
            box.pack_start(row, False, False, 0)
            return cb

        section("Mouse")
        check("right_click_selects", "_Right mouse button selects files (like Norton / Total Commander)",
              f"Right-click marks a file; drag with the right button held to mark several. "
              f"Hold the right button about {LONG_PRESS_MS / 1000:g} s for the context menu.")
        check("click_rename", "Rename by _clicking the name of the focused file",
              "Click once on a file to put the cursor on it, click its name again to rename it in place. "
              "F2 and Shift+F6 rename too.")

        section("Renaming")
        check("rename_select_stem", "_Select only the file name when renaming (not the extension)")

        section("Selection")
        check("mark_group_dirs", "Num + and Num − also select / unselect _folders",
              "Num * always inverts the selection of both files and folders.")

        section("Quick search")
        self.qs_combo = combo("Jump to a file by typing its name:", QUICK_SEARCH_MODES, cfg["quick_search"])
        n = _note("Ctrl+F also opens quick search. Use ↑/↓ for the previous/next match, Esc to close. "
                  "Wildcards * and ? work. Note: Cinnamon uses some Ctrl+Alt keys itself (e.g. Ctrl+Alt+T).")
        n.set_margin_start(12)
        box.pack_start(n, False, False, 0)

        section("System tray")
        self.tray_check = Gtk.CheckButton.new_with_mnemonic("_Minimize to system tray")
        self.tray_check.set_active(cfg["minimize_to_tray"])
        self.tray_check.set_margin_start(12)
        box.pack_start(self.tray_check, False, False, 0)
        self.tray_mode = combo("Show the tray icon:", [("min", "Only when minimized"), ("always", "Always")],
                               "always" if cfg["tray_always"] else "min")
        self.tray_mode.set_sensitive(cfg["minimize_to_tray"])
        self.tray_check.connect("toggled", lambda c: self.tray_mode.set_sensitive(c.get_active()))
        n = _note("Click the tray icon to show or hide the window; right-click it for Quit.")
        n.set_margin_start(12)
        box.pack_start(n, False, False, 0)
        return box

    # ------------------------------------------------------------ themes

    def _fill_theme_combo(self):
        self._loading = True
        self.theme_combo.remove_all()
        self.theme_combo.append("", "— custom —")
        for tid, (label, _c, _s) in BUILTIN_THEMES.items():
            self.theme_combo.append("builtin:" + tid, label)
        for name in sorted(self.themes, key=str.lower):
            self.theme_combo.append("user:" + name, name)
        self.theme_combo.set_active_id(self._matching_theme(self.orig_colors, self.orig_style))
        self._loading = False
        self._update_theme_buttons()

    def _all_themes(self):
        for tid, (_label, colors, style) in BUILTIN_THEMES.items():
            yield "builtin:" + tid, colors, style
        for name, t in self.themes.items():
            yield "user:" + name, t.get("colors", {}), t.get("cursor_style", "filled")

    def _matching_theme(self, colors, style):
        norm = lambda c: {k: _rgba(v).to_string() for k, v in c.items() if v}
        for tid, tcolors, tstyle in self._all_themes():
            if norm(tcolors) == norm(colors) and tstyle == style:
                return tid
        return ""

    def _update_theme_buttons(self):
        self.del_theme_btn.set_sensitive((self.theme_combo.get_active_id() or "").startswith("user:"))

    def _on_theme_selected(self, combo):
        self._update_theme_buttons()
        tid = combo.get_active_id()
        if self._loading or not tid:
            return
        colors, style = next((c, s) for t, c, s in self._all_themes() if t == tid)
        self._loading = True
        self.style_combo.set_active_id(style)
        for key, (check, button) in self.rows.items():
            value = colors.get(key)
            check.set_active(bool(value))
            if value:
                button.set_rgba(_rgba(value))
        self._loading = False
        self._on_change()

    def _on_save_theme(self, *_):
        current = self.theme_combo.get_active_id() or ""
        default = current[5:] if current.startswith("user:") else ""
        d = Gtk.Dialog(title="Save Theme", transient_for=self, modal=True)
        d.add_buttons("_Cancel", Gtk.ResponseType.CANCEL, "_Save", Gtk.ResponseType.OK)
        d.set_default_response(Gtk.ResponseType.OK)
        area = d.get_content_area()
        area.set_border_width(12)
        area.set_spacing(6)
        area.add(Gtk.Label(label="Theme name:", xalign=0))
        entry = Gtk.Entry(text=default, activates_default=True, width_chars=30)
        area.add(entry)
        d.show_all()
        resp = d.run()
        name = entry.get_text().strip()
        d.destroy()
        if resp != Gtk.ResponseType.OK or not name:
            return
        self.themes[name] = {"colors": self._collect(), "cursor_style": self.style_combo.get_active_id()}
        self._fill_theme_combo()
        self._loading = True
        self.theme_combo.set_active_id("user:" + name)
        self._loading = False
        self._update_theme_buttons()

    def _on_delete_theme(self, *_):
        tid = self.theme_combo.get_active_id() or ""
        if tid.startswith("user:"):
            self.themes.pop(tid[5:], None)
            self._fill_theme_combo()
            self._loading = True
            self.theme_combo.set_active_id(self._matching_theme(self._collect(), self.style_combo.get_active_id()))
            self._loading = False
            self._update_theme_buttons()

    def _build_folder_menu(self):
        box = _page("Folder Menu")
        box.pack_start(_note("The folder menu opens when you double-click a panel's path bar. "
                             "The hotlist (Ctrl+D) uses the same bookmarks setting."), False, False, 0)
        self.menu_checks = {}
        for key, label in MENU_SECTIONS:
            check = Gtk.CheckButton(label=label)
            check.set_active(self.win.config[key])
            box.pack_start(check, False, False, 0)
            self.menu_checks[key] = check
        box.pack_start(_note("The hotlist is always shown. A check mark marks the folder the panel is in."),
                       False, False, 6)
        return box

    def _build_connections(self):
        cfg = self.win.config
        box = _page("Connections")
        box.pack_start(_note("SSH / SFTP servers (Net → Connect to Server, Ctrl+N)."), False, False, 0)
        for key, label, note in (
                ("show_ssh_config_hosts", "_Show hosts from ~/.ssh/config",
                 "Lists the hosts from your SSH config in the Connect to Server window and in the "
                 "“Drives and mounts” menu. Your saved sites are always shown."),
                ("disconnect_on_exit", "_Disconnect servers when Linux Commander closes",
                 "Only servers connected from Linux Commander; connections made in Nemo stay open.")):
            c = Gtk.CheckButton.new_with_mnemonic(label)
            c.set_active(cfg[key])
            box.pack_start(c, False, False, 0)
            n = _note(note)
            n.set_margin_start(28)
            box.pack_start(n, False, False, 0)
            self.bool_checks[key] = c
        return box

    def _build_hotlist(self):
        box = _page("Hotlist")
        box.pack_start(_note("Double-click a name or path to edit it. Leave the name empty to show the folder's "
                             "own name. You can also right-click an entry in the hotlist menu to edit it."),
                       False, False, 0)
        # columns: custom name ('' = default), path
        self.hot_store = Gtk.ListStore(str, str)
        for entry in self.win.config["hotlist"]:
            self.hot_store.append([entry["name"], entry["path"]])
        self.hot_view = Gtk.TreeView(model=self.hot_store, reorderable=True)

        name_r = Gtk.CellRendererText(editable=True)
        name_r.connect("editing-started", self._on_name_edit_start)
        name_r.connect("edited", self._on_name_edited)
        name_col = Gtk.TreeViewColumn("Name", name_r)
        name_col.set_cell_data_func(name_r, self._name_cell)
        name_col.set_resizable(True)
        name_col.set_min_width(180)
        self.hot_view.append_column(name_col)

        path_r = Gtk.CellRendererText(editable=True, ellipsize=Pango.EllipsizeMode.MIDDLE)
        path_r.connect("edited", self._on_path_edited)
        path_col = Gtk.TreeViewColumn("Folder", path_r, text=1)
        path_col.set_expand(True)
        self.hot_view.append_column(path_col)

        sw = Gtk.ScrolledWindow(shadow_type=Gtk.ShadowType.IN)
        sw.add(self.hot_view)
        box.pack_start(sw, True, True, 0)

        buttons = Gtk.Box(spacing=6)
        for label, cb in (("_Add Folder…", self._hot_add), ("_Remove", self._hot_remove),
                          ("Move _Up", lambda *_: self._hot_move(-1)), ("Move _Down", lambda *_: self._hot_move(1))):
            b = Gtk.Button.new_with_mnemonic(label)
            b.connect("clicked", cb)
            buttons.pack_start(b, False, False, 0)
        box.pack_start(buttons, False, False, 0)
        return box

    # ------------------------------------------------------------ hotlist editing

    def _name_cell(self, _col, cell, model, it, _data):
        name, path = model[it][0], model[it][1]
        if name:
            cell.set_property("text", name)
            cell.set_property("foreground-set", False)
        else:
            cell.set_property("text", hotlist_label({"name": "", "path": path}))
            cell.set_property("foreground", "gray")
            cell.set_property("foreground-set", True)

    def _on_name_edit_start(self, _cell, editable, tpath):
        row = self.hot_store[tpath]
        editable.set_text(row[0] or hotlist_label({"name": "", "path": row[1]}))

    def _on_name_edited(self, _cell, tpath, text):
        row = self.hot_store[tpath]
        text = text.strip()
        row[0] = "" if text == hotlist_label({"name": "", "path": row[1]}) else text

    def _on_path_edited(self, _cell, tpath, text):
        text = os.path.expanduser(text.strip())
        if text:
            self.hot_store[tpath][1] = os.path.normpath(text)

    def _hot_add(self, *_):
        d = Gtk.FileChooserDialog(title="Add Folder to Hotlist", transient_for=self,
                                  action=Gtk.FileChooserAction.SELECT_FOLDER)
        d.add_buttons("_Cancel", Gtk.ResponseType.CANCEL, "_Add", Gtk.ResponseType.OK)
        d.set_current_folder(self.win.active_panel().path)
        if d.run() == Gtk.ResponseType.OK and d.get_filename():
            self.hot_store.append(["", d.get_filename()])
        d.destroy()

    def _hot_remove(self, *_):
        model, it = self.hot_view.get_selection().get_selected()
        if it is not None:
            model.remove(it)

    def _hot_move(self, delta):
        model, it = self.hot_view.get_selection().get_selected()
        if it is None:
            return
        other = model.iter_previous(it) if delta < 0 else model.iter_next(it)
        if other is not None:
            model.swap(it, other)

    # ------------------------------------------------------------ apply

    def _collect(self):
        colors = {}
        for key, (check, button) in self.rows.items():
            button.set_sensitive(check.get_active())
            if check.get_active():
                colors[key] = button.get_rgba().to_string()
        return colors

    def _on_change(self, *_):
        if self._loading:
            return
        colors, style = self._collect(), self.style_combo.get_active_id()
        self.win.apply_appearance(colors, style)
        if hasattr(self, "theme_combo"):  # show which theme (if any) the current colors match
            self._loading = True
            self.theme_combo.set_active_id(self._matching_theme(colors, style))
            self._loading = False
            self._update_theme_buttons()

    def _on_reset(self, *_):
        for check, _button in self.rows.values():
            check.set_active(False)
        self._on_change()

    def run_and_apply(self):
        resp = self.run()
        if resp == Gtk.ResponseType.OK:
            cfg = self.win.config
            self.win.apply_appearance(self._collect(), self.style_combo.get_active_id())
            self.win.set_tray_enabled(self.tray_check.get_active(), self.tray_mode.get_active_id() == "always")
            for key, check in list(self.menu_checks.items()) + list(self.bool_checks.items()):
                cfg[key] = check.get_active()
            cfg["quick_search"] = self.qs_combo.get_active_id()
            cfg["themes"] = self.themes
            cfg["hotlist"] = [{"name": name, "path": path} for name, path in self.hot_store if path]
            self.win.save_config()
        else:
            self.win.apply_appearance(self.orig_colors, self.orig_style)
        self.destroy()
