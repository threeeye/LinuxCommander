# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
"""Main window: two tabbed panels, command line, function-key bar."""
import os
import shlex
import sys
import subprocess
import threading

from gi.repository import Gdk, GdkPixbuf, Gio, GLib, Gtk, Pango

from . import APP_NAME, REPO, __version__, config, dialogs, remote, updates
from .fileops import FileOperation
from .panel import Panel
from .prefs import PreferencesDialog, build_css
from .sites import SiteManager
from .tray import TrayIcon

ICON_FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "data", "linux-commander.svg")
from .utils import (HOME, IN_FLATPAK, display_name, host_argv, hotlist_label, physical_keys_down,
                    read_gtk_bookmarks, terminal_argv)
from .viewer import Viewer

CSS = b"""
entry.lc-path { font-weight: bold; }
entry.lc-path.lc-active {
    background-image: none;
    background-color: @theme_selected_bg_color;
    color: @theme_selected_fg_color;
}
.lc-status { padding: 1px 4px; }
.lc-fkeys button { padding: 2px 4px; }
.lc-quicksearch {
    background-color: @theme_bg_color;
    color: @theme_fg_color;
    border: 1px solid @theme_selected_bg_color;
    border-radius: 4px;
    padding: 3px 8px;
}
"""

CTRL = Gdk.ModifierType.CONTROL_MASK
SHIFT = Gdk.ModifierType.SHIFT_MASK
ALT = Gdk.ModifierType.MOD1_MASK


def _spawn(argv, cwd, shell=False):
    if IN_FLATPAK:  # run it on the real system, not inside the sandbox
        argv, shell = host_argv(["sh", "-c", argv] if shell else argv, cwd), False
    proc = subprocess.Popen(argv, cwd=cwd, shell=shell, start_new_session=True, stdin=subprocess.DEVNULL)
    threading.Thread(target=proc.wait, daemon=True).start()  # reap the child


def _is_program(path):
    """A compiled program (ELF). Scripts are opened like documents, as the desktop does."""
    try:
        with open(path, "rb") as f:
            return f.read(4) == b"\x7fELF"
    except OSError:
        return False


def _portal_open_file(parent, path, ask=False):
    """Open a file with the desktop's apps through the OpenURI portal (used inside Flatpak).
    ask=True shows the desktop's application chooser."""
    try:
        fd = os.open(path, os.O_PATH | os.O_CLOEXEC)
    except OSError as e:
        dialogs.error(parent, "Could not open file", e.strerror)
        return
    try:
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        fds = Gio.UnixFDList.new()
        idx = fds.append(fd)
        args = GLib.Variant("(sha{sv})", ("", idx, {"ask": GLib.Variant("b", ask),
                                                     "writable": GLib.Variant("b", True)}))
        bus.call_with_unix_fd_list_sync("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop",
                                        "org.freedesktop.portal.OpenURI", "OpenFile", args,
                                        GLib.VariantType("(o)"), Gio.DBusCallFlags.NONE, -1, fds, None)
    except GLib.Error as e:
        dialogs.error(parent, "Could not open file", e.message)
    finally:
        os.close(fd)


class MainWindow(Gtk.ApplicationWindow):
    def __init__(self, app):
        super().__init__(application=app, title=APP_NAME)
        self.ready = False
        self.config = config.load()
        self.active_side = self.config["active_side"]
        self.actions = {}
        self.key_table = {"global": [], "tree": []}
        self._menus = []
        self._syncing = False
        self._pane_set = False
        self._cmd_hist_pos = None
        self._last_mask = "*.*"
        self._held = set()  # keyvals currently held down (to tell right Alt/Shift from left)
        self._my_servers = []  # servers this app connected (remote_info dicts), disconnected on exit
        self._closing = False

        screen = Gdk.Screen.get_default()
        provider = Gtk.CssProvider()
        provider.load_from_data(CSS)
        Gtk.StyleContext.add_provider_for_screen(screen, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
        self.color_css = Gtk.CssProvider()
        self.color_css.load_from_data(build_css(self.config["colors"], self.config["cursor_style"]))
        Gtk.StyleContext.add_provider_for_screen(screen, self.color_css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1)
        try:
            Gtk.Window.set_default_icon_from_file(ICON_FILE)  # main window, viewer and dialogs
        except GLib.Error:
            Gtk.Window.set_default_icon_name("system-file-manager")
        self.tray = None
        self._hidden_pos = None
        self._restoring = False
        self.connect("window-state-event", self._on_window_state)
        w, h = self.config["window_size"]
        self.set_default_size(w, h)
        if self.config["maximized"]:
            self.maximize()

        self._define_actions()

        vbox = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.add(vbox)
        vbox.pack_start(self._build_menubar(), False, False, 0)
        vbox.pack_start(self._build_toolbar(), False, False, 0)

        self.paned = Gtk.Paned(orientation=Gtk.Orientation.HORIZONTAL, wide_handle=True)
        self.paned.connect("size-allocate", self._on_paned_alloc)
        self.notebooks = [Gtk.Notebook(), Gtk.Notebook()]
        for side, nb in enumerate(self.notebooks):
            nb.set_scrollable(True)
            nb.set_show_border(False)
            nb.set_can_focus(False)
            nb.connect("switch-page", self._on_switch_page)
            for tab in self.config["tabs"][side]:
                if isinstance(tab, dict):
                    self.add_tab(side, tab.get("path"), tab.get("sort", "name"), tab.get("rev", False), switch=False)
            if nb.get_n_pages() == 0:
                self.add_tab(side, HOME, switch=False)
            cur = self.config["current_tab"][side] if len(self.config["current_tab"]) == 2 else 0
            nb.set_current_page(min(max(cur, 0), nb.get_n_pages() - 1))
        self.paned.pack1(self.notebooks[0], True, False)
        self.paned.pack2(self.notebooks[1], True, False)
        vbox.pack_start(self.paned, True, True, 0)

        cmd_row = Gtk.Box(spacing=6)
        cmd_row.set_border_width(3)
        self.cmd_label = Gtk.Label(xalign=1, ellipsize=Pango.EllipsizeMode.START, max_width_chars=45)
        self.cmd_entry = Gtk.Entry(placeholder_text="Command line  (Enter: run · Shift+Enter: run in terminal · "
                                                    "cd <dir>: change folder)")
        self.cmd_entry.connect("activate", lambda *_: self.run_command(False))
        cmd_row.pack_start(self.cmd_label, False, False, 0)
        cmd_row.pack_start(self.cmd_entry, True, True, 0)
        vbox.pack_start(cmd_row, False, False, 0)
        vbox.pack_start(self._build_fkeys(), False, False, 0)

        self.connect("key-press-event", self._on_key)
        self.connect("key-release-event", self._on_key_release)
        self.connect("focus-out-event", lambda *_: self._held.clear() or False)
        self.connect("delete-event", self._on_delete)
        self.show_all()
        for side in (0, 1):
            self._update_tabs_visible(side)
        self.ready = True
        self.focus_panel(self.panel_for_side(self.active_side))
        self.set_tray_enabled(self.config["minimize_to_tray"])

    # ================================================================ actions

    def _act(self, aid, label, accels, fn, scope="global"):
        parsed = []
        for a in accels:
            kv, mods = Gtk.accelerator_parse(a)
            if kv:
                parsed.append((kv, mods))
                self.key_table[scope].append((kv, mods, fn))
        self.actions[aid] = (label, parsed, fn)

    def _define_actions(self):
        A = self._act
        ap = self.active_panel
        # --- work everywhere (also while typing in the command line)
        A("view", "_View", ["F3"], self.act_view)
        A("edit", "_Edit", ["F4"], self.act_edit)
        A("newfile", "New _File…", ["<Shift>F4"], self.act_newfile)
        A("copy", "_Copy…", ["F5"], lambda: self.copy_move(False))
        A("move", "_Move…", ["F6"], lambda: self.copy_move(True))
        A("rename", "_Rename…", ["<Shift>F6", "F2"], self.act_rename)
        A("mkdir", "New F_older…", ["F7"], self.act_mkdir)
        A("delete", "Move to _Trash", ["F8"], lambda: self.act_delete(False))
        A("delete_perm", "_Delete Permanently", ["<Shift>F8"], lambda: self.act_delete(True))
        A("terminal", "Open _Terminal Here", ["F9"], self.act_terminal)
        A("quit", "_Quit", ["<Ctrl>q"], self.close)
        A("hidden", "Show _Hidden Files", ["<Ctrl>h"], lambda: self.set_show_hidden(not self.config["show_hidden"]))
        A("refresh", "_Refresh", ["<Ctrl>r"], lambda: self.refresh_all(True))
        A("newtab", "_New Tab", ["<Ctrl>t"], self.act_newtab)
        A("closetab", "_Close Tab", ["<Ctrl>w"], self.act_closetab)
        A("nexttab", "Ne_xt Tab", ["<Ctrl>Tab"], lambda: self.cycle_tab(1))
        A("prevtab", "Pre_vious Tab", ["<Ctrl><Shift>ISO_Left_Tab"], lambda: self.cycle_tab(-1))
        A("swap", "_Swap Panels", ["<Ctrl>u"], self.act_swap)
        A("target_eq", "_Target = Source", ["<Alt>equal"], lambda: self.other_panel().chdir(ap().path))
        A("hotlist", "Directory _Hotlist…", ["<Ctrl>d"], self.act_hotlist)
        A("drives_left", "Drives (_Left)…", ["<Alt>F1"], lambda: self.panel_for_side(0).show_drive_menu())
        A("drives_right", "Drives (_Right)…", ["<Alt>F2"], lambda: self.panel_for_side(1).show_drive_menu())
        A("sort_name", "Sort by _Name", ["<Ctrl>F3"], lambda: ap().set_sort("name"))
        A("sort_ext", "Sort by _Extension", ["<Ctrl>F4"], lambda: ap().set_sort("ext"))
        A("sort_date", "Sort by _Date", ["<Ctrl>F5"], lambda: ap().set_sort("date"))
        A("sort_size", "Sort by _Size", ["<Ctrl>F6"], lambda: ap().set_sort("size"))
        A("back", "_Back", ["<Alt>Left"], lambda: ap().go_history(-1))
        A("forward", "_Forward", ["<Alt>Right"], lambda: ap().go_history(1))
        A("home", "_Home Folder", ["<Alt>Home"], lambda: ap().chdir(HOME))
        A("focus_path", "Edit _Path", ["<Ctrl>l"], lambda: ap().path_entry.grab_focus())
        A("copy_paths", "Copy Full _Path(s)", ["<Ctrl><Shift>c"], self.act_copy_paths)
        A("help", "_Keyboard Shortcuts", ["F1"], self.act_help)
        A("prefs", "_Preferences…", [], self.act_prefs)
        A("connect", "_Connect to Server…", ["<Ctrl>n"], lambda: self.act_connect())
        A("disconnect", "_Disconnect", ["<Ctrl><Shift>n"], self.act_disconnect)
        A("calc_all", "Calculate All Folder _Sizes   (Right Alt+Right Shift+Enter)", [],
          lambda: ap().calc_all_dir_sizes())
        # --- only while the file list has focus
        T = lambda *a: A(*a, scope="tree")
        T("switch", "Switch Panel", ["Tab", "<Shift>ISO_Left_Tab"], lambda: self.focus_panel(self.other_panel()))
        T("up", "_Parent Folder", ["BackSpace", "<Ctrl>Page_Up"], lambda: ap().go_up())
        T("root", "_Root Folder", ["<Ctrl>backslash"], lambda: ap().chdir("/"))
        T("mark_down", "Mark && Move Down", ["Insert"], lambda: ap().toggle_cursor(1))
        T("mark", "Mark (Folders: Calculate Size)", ["space"], lambda: ap().toggle_cursor(0, True))
        T("mark_up_sel", "Mark && Move Up", ["<Shift>Up"], lambda: ap().toggle_cursor(-1))
        T("mark_dn_sel", "Mark && Move Down", ["<Shift>Down"], lambda: ap().toggle_cursor(1))
        T("mark_group", "_Mark Group…", ["KP_Add"], lambda: self.act_mark_group(True))
        T("unmark_group", "_Unmark Group…", ["KP_Subtract"], lambda: self.act_mark_group(False))
        T("invert", "_Invert Marks", ["KP_Multiply"], lambda: ap().invert_marks())
        T("mark_all", "Mark _All", ["<Ctrl>a"], lambda: ap().mark_all())
        T("unmark_all", "Unmark A_ll", ["<Ctrl><Shift>a", "<Ctrl>KP_Subtract"], lambda: ap().unmark_all())
        T("trash_del", "Move to Trash", ["Delete"], lambda: self.act_delete(False))
        T("perm_del", "Delete Permanently", ["<Shift>Delete"], lambda: self.act_delete(True))
        T("open_left", "Open in _Left Panel", ["<Ctrl>Left"], lambda: self.act_open_in(0))
        T("open_right", "Open in _Right Panel", ["<Ctrl>Right"], lambda: self.act_open_in(1))
        T("insert_name", "Name → Command Line", ["<Ctrl>Return", "<Ctrl>KP_Enter"], self.act_insert_name)
        T("insert_path", "Path → Command Line", ["<Ctrl>p"], self.act_insert_path)
        T("quick_search", "_Quick Search", ["<Ctrl>f"], lambda: ap().qs_start())
        T("context_menu", "Context Menu", ["Menu", "<Shift>F10"], lambda: self.show_context_menu(ap(), None))

    # ================================================================ building

    def _menu_item(self, label, accel=None, cb=None, mnemonic=True):
        item = Gtk.MenuItem.new_with_mnemonic(label) if mnemonic else Gtk.MenuItem.new_with_label(label)
        if accel:
            item.get_child().set_accel(*accel)
        if cb:
            item.connect("activate", lambda *_: cb())
        return item

    def _action_item(self, aid):
        label, accels, fn = self.actions[aid]
        return self._menu_item(label, accels[0] if accels else None, fn)

    def _build_menubar(self):
        mb = Gtk.MenuBar()

        def menu(title, entries):
            top = Gtk.MenuItem.new_with_mnemonic(title)
            m = Gtk.Menu()
            top.set_submenu(m)
            for e in entries:
                if e is None:
                    m.append(Gtk.SeparatorMenuItem())
                elif isinstance(e, Gtk.MenuItem):
                    m.append(e)
                else:
                    m.append(self._action_item(e))
            mb.append(top)

        menu("_Files", ["view", "edit", "newfile", None, "copy", "move", "rename", "mkdir", None,
                        "delete", "delete_perm", None, "terminal", None, "quit"])
        menu("_Mark", ["mark_group", "unmark_group", "mark_all", "unmark_all", "invert", None, "copy_paths"])
        menu("_Navigate", ["back", "forward", "up", "root", "home", "focus_path", None, "hotlist",
                           "drives_left", "drives_right", None, "swap", "target_eq", "open_left", "open_right"])
        menu("N_et", ["connect", "disconnect"])
        self.hidden_mi = Gtk.CheckMenuItem.new_with_mnemonic(self.actions["hidden"][0])
        self.hidden_mi.get_child().set_accel(*self.actions["hidden"][1][0])
        self.hidden_mi.set_active(self.config["show_hidden"])
        self.hidden_mi.connect("toggled", lambda w: self.set_show_hidden(w.get_active()))
        menu("_View", [self.hidden_mi, None, "sort_name", "sort_ext", "sort_size", "sort_date", None,
                       "calc_all", "refresh", None, "newtab", "closetab", "nexttab", "prevtab", None, "prefs"])
        menu("_Help", ["help", None, self._menu_item("Check for _Updates…", cb=self.act_check_updates),
                       self._menu_item("_About", cb=self.act_about)])
        return mb

    def _build_toolbar(self):
        tb = Gtk.Toolbar()
        tb.set_style(Gtk.ToolbarStyle.BOTH_HORIZ)
        tb.set_icon_size(Gtk.IconSize.SMALL_TOOLBAR)
        theme = Gtk.IconTheme.get_default()

        def icon(*names):
            return next((n for n in names if theme.has_icon(n)), names[-1])

        def btn(icon_name, aid, important=False):
            label, accels, fn = self.actions[aid]
            b = Gtk.ToolButton(icon_name=icon_name, label=label.replace("_", "").rstrip("…"))
            b.set_is_important(important)
            tip = label.replace("_", "")
            if accels:
                tip += f"   ({Gtk.accelerator_get_label(*accels[0])})"
            b.set_tooltip_text(tip)
            b.connect("clicked", lambda *_: fn())
            tb.insert(b, -1)

        btn(icon("go-previous"), "back")
        btn(icon("go-next"), "forward")
        btn(icon("go-up"), "up")
        btn(icon("go-home", "user-home"), "home")
        btn(icon("view-refresh"), "refresh")
        tb.insert(Gtk.SeparatorToolItem(), -1)
        btn(icon("bookmarks", "user-bookmarks", "bookmark-new"), "hotlist")
        btn(icon("object-flip-horizontal", "view-dual", "view-refresh"), "swap")
        btn(icon("tab-new", "list-add"), "newtab")
        tb.insert(Gtk.SeparatorToolItem(), -1)
        btn(icon("network-server", "network-workgroup"), "connect", important=True)
        btn(icon("utilities-terminal"), "terminal")
        tb.insert(Gtk.SeparatorToolItem(), -1)
        self.hidden_tb = Gtk.ToggleToolButton(icon_name=icon("view-reveal-symbolic", "view-hidden", "dialog-information"),
                                              label="Hidden")
        self.hidden_tb.set_is_important(True)
        self.hidden_tb.set_tooltip_text("Show hidden files   (Ctrl+H)")
        self.hidden_tb.set_active(self.config["show_hidden"])
        self.hidden_tb.connect("toggled", lambda w: self.set_show_hidden(w.get_active()))
        tb.insert(self.hidden_tb, -1)
        return tb

    def _build_fkeys(self):
        box = Gtk.Box(homogeneous=True, spacing=2)
        box.set_border_width(2)
        box.get_style_context().add_class("lc-fkeys")
        for label, aid in (("F3 View", "view"), ("F4 Edit", "edit"), ("F5 Copy", "copy"), ("F6 Move", "move"),
                           ("F7 New Folder", "mkdir"), ("F8 Delete", "delete"), ("F9 Terminal", "terminal"),
                           ("Ctrl+Q Exit", "quit")):
            b = Gtk.Button(label=label, focus_on_click=False, can_focus=False)
            fn = self.actions[aid][2]
            b.connect("clicked", lambda *_, fn=fn: fn())
            box.pack_start(b, True, True, 0)
        return box

    def _on_paned_alloc(self, paned, alloc):
        if not self._pane_set and alloc.width > 1:
            self._pane_set = True
            ratio = min(max(float(self.config["pane_ratio"]), 0.1), 0.9)
            GLib.idle_add(paned.set_position, int(alloc.width * ratio))

    # ================================================================ panels & tabs

    def panel_for_side(self, side):
        nb = self.notebooks[side]
        return nb.get_nth_page(nb.get_current_page())

    def active_panel(self):
        return self.panel_for_side(self.active_side)

    def other_panel(self):
        return self.panel_for_side(1 - self.active_side)

    def all_panels(self):
        for nb in self.notebooks:
            for i in range(nb.get_n_pages()):
                yield nb.get_nth_page(i)

    def add_tab(self, side, path, sort="name", rev=False, switch=True):
        panel = Panel(self, side, path, sort, rev)
        nb = self.notebooks[side]
        idx = nb.append_page(panel, panel.tab_widget)
        nb.set_tab_reorderable(panel, True)
        panel.show_all()
        if self.ready:
            self._update_tabs_visible(side)
        if switch:
            nb.set_current_page(idx)
        return panel

    def _update_tabs_visible(self, side):
        nb = self.notebooks[side]
        nb.set_show_tabs(nb.get_n_pages() > 1)

    def _on_switch_page(self, nb, page, _num):
        if self.ready:
            GLib.idle_add(self.focus_panel, page)

    def focus_panel(self, panel):
        if panel is None:
            return False
        self.active_side = panel.side
        panel.tree.grab_focus()
        self._update_active_looks()
        return False

    def on_panel_focus(self, panel):
        nb = self.notebooks[panel.side]
        if nb.get_nth_page(nb.get_current_page()) is panel and self.ready:
            self.active_side = panel.side
            self._update_active_looks()

    def on_panel_path_changed(self, panel):
        if self.ready and panel is self.active_panel():
            self._update_active_looks()

    def _update_active_looks(self):
        for side in (0, 1):
            p = self.panel_for_side(side)
            if p is not None:
                p.set_active_look(side == self.active_side)
        p = self.active_panel()
        if p is not None and p.path:
            self.cmd_label.set_text(p.shown_path() + " >")
            self.set_title(f"{p.shown_path()} — {APP_NAME}")

    def act_newtab(self):
        p = self.active_panel()
        self.add_tab(self.active_side, p.path, p.sort_key, p.sort_rev)

    def act_closetab(self):
        self.close_tab(self.active_panel())

    def close_tab(self, panel):
        """Close a tab (Ctrl+W, or middle-click on any tab). The last tab of a side stays open."""
        side = panel.side
        nb = self.notebooks[side]
        if nb.get_n_pages() <= 1:
            return
        panel.stop_watching()
        nb.remove_page(nb.page_num(panel))
        panel.destroy()
        self._update_tabs_visible(side)
        self.focus_panel(self.active_panel())

    def cycle_tab(self, delta):
        nb = self.notebooks[self.active_side]
        n = nb.get_n_pages()
        if n > 1:
            nb.set_current_page((nb.get_current_page() + delta) % n)

    def refresh_all(self, all_tabs=False):
        for side in (0, 1):
            if all_tabs:
                for p in [self.notebooks[side].get_nth_page(i) for i in range(self.notebooks[side].get_n_pages())]:
                    p.reload()
            else:
                self.panel_for_side(side).reload()

    def set_show_hidden(self, value):
        if self._syncing:
            return
        self._syncing = True
        self.config["show_hidden"] = value
        self.hidden_tb.set_active(value)
        self.hidden_mi.set_active(value)
        self._syncing = False
        self.refresh_all(True)

    # ================================================================ keyboard

    RIGHT_ALT_KEYS = (Gdk.KEY_Alt_R, Gdk.KEY_ISO_Level3_Shift, Gdk.KEY_Meta_R)  # AltGr is ISO_Level3_Shift

    def _on_key_release(self, _w, ev):
        self._held.discard(ev.keyval)
        return False

    def _right_alt_shift_held(self, state):
        """GTK's modifier state only says "Shift" and "Alt", not which side. Cinnamon also swallows the
        Shift press while Alt is held (Alt+Shift is a system combination), so the app can't track it from
        key events. Instead ask the X server which physical keys are down."""
        if not (state & SHIFT and state & (ALT | Gdk.ModifierType.MOD5_MASK)):
            return False
        shift_r = physical_keys_down([Gdk.KEY_Shift_R])
        alt_r = physical_keys_down(self.RIGHT_ALT_KEYS)
        if shift_r is None or alt_r is None:  # no X11 (Wayland): fall back to the key events we did see
            return Gdk.KEY_Shift_R in self._held and any(k in self._held for k in self.RIGHT_ALT_KEYS)
        return shift_r and alt_r

    def _on_key(self, _w, ev):
        self._held.add(ev.keyval)
        kv = Gdk.keyval_to_lower(ev.keyval)
        mods = ev.state & Gtk.accelerator_get_default_mod_mask()
        focus = self.get_focus()
        p = self.active_panel()

        # Right Alt + Right Shift + Enter: calculate the size of every folder in the active panel.
        if kv in (Gdk.KEY_Return, Gdk.KEY_KP_Enter) and self._right_alt_shift_held(ev.state):
            p.calc_all_dir_sizes()
            return True

        for k, m, fn in self.key_table["global"]:
            if k == kv and m == mods:
                fn()
                return True

        if focus is self.cmd_entry:
            if kv == Gdk.KEY_Escape:
                self.cmd_entry.set_text("")
                p.tree.grab_focus()
                return True
            if kv in (Gdk.KEY_Return, Gdk.KEY_KP_Enter) and mods == SHIFT:
                self.run_command(True)
                return True
            if kv in (Gdk.KEY_Up, Gdk.KEY_Down) and not mods:
                self._cmd_history_step(-1 if kv == Gdk.KEY_Up else 1)
                return True
            return False

        if focus is not p.tree:
            return False

        p._cancel_click_rename()
        if p.qs_active and p.qs_key(ev):
            return True

        cmd_text = self.cmd_entry.get_text()
        if kv in (Gdk.KEY_Return, Gdk.KEY_KP_Enter) and cmd_text.strip():
            self.run_command(mods == SHIFT)
            return True
        if kv == Gdk.KEY_space and not mods and cmd_text:
            self._cmd_append(" ")
            return True
        if kv == Gdk.KEY_Escape and cmd_text:
            self.cmd_entry.set_text("")
            return True

        for k, m, fn in self.key_table["tree"]:
            if k == kv and m == mods:
                fn()
                return True

        # Typed characters start a quick search (depending on the setting) or go to the command line.
        uc = Gdk.keyval_to_unicode(ev.keyval)
        if uc > 32 and uc != 127 and chr(uc).isprintable():
            qs = self.config["quick_search"]
            ctrl, alt = bool(mods & CTRL), bool(mods & ALT)
            if ((qs == "ctrl_alt" and ctrl and alt) or (qs == "alt" and alt and not ctrl)
                    or (qs == "letters" and not ctrl and not alt)):
                p.qs_start(chr(uc))
                return True
            if not ctrl and not alt:
                self._cmd_append(chr(uc))
                return True
        return False

    def _cmd_append(self, text, focus=True):
        e = self.cmd_entry
        e.set_text(e.get_text() + text)
        if focus:
            e.grab_focus_without_selecting()
        e.set_position(-1)

    # ================================================================ command line

    def run_command(self, in_terminal):
        cmd = self.cmd_entry.get_text().strip()
        p = self.active_panel()
        if not cmd:
            if in_terminal:
                self.act_terminal()
            return
        hist = self.config["cmd_history"]
        if cmd in hist:
            hist.remove(cmd)
        hist.append(cmd)
        del hist[:-100]
        self._cmd_hist_pos = None
        self.cmd_entry.set_text("")

        if cmd == "cd" or cmd.startswith("cd "):
            arg = cmd[2:].strip()
            try:
                arg = shlex.split(arg)[0] if arg else "~"
            except ValueError:
                pass
            target = os.path.expanduser(arg)
            if not os.path.isabs(target):
                target = os.path.join(p.path, target)
            p.chdir(target)
        else:
            try:
                if in_terminal:
                    argv = terminal_argv(p.path, cmd)
                    if argv is None:
                        raise OSError("No terminal emulator found")
                    _spawn(argv, p.path)
                else:
                    _spawn(cmd, p.path, shell=True)
            except OSError as e:
                dialogs.error(self, "Could not run command", str(e))
        p.tree.grab_focus()

    def _cmd_history_step(self, delta):
        hist = self.config["cmd_history"]
        if not hist:
            return
        pos = len(hist) if self._cmd_hist_pos is None else self._cmd_hist_pos
        pos = min(max(pos + delta, 0), len(hist))
        self._cmd_hist_pos = pos
        self.cmd_entry.set_text(hist[pos] if pos < len(hist) else "")
        self.cmd_entry.set_position(-1)

    def act_insert_name(self):
        name = self.active_panel().cursor_name()
        if name:
            cur = self.cmd_entry.get_text()
            sep = " " if cur and not cur.endswith(" ") else ""
            self._cmd_append(sep + shlex.quote(display_name(name)) + " ", focus=False)

    def act_insert_path(self):
        cur = self.cmd_entry.get_text()
        sep = " " if cur and not cur.endswith(" ") else ""
        self._cmd_append(sep + shlex.quote(display_name(self.active_panel().path)) + " ", focus=False)

    # ================================================================ opening files

    def _launch_ctx(self):
        return Gdk.Display.get_default().get_app_launch_context()

    def open_file(self, path):
        gfile = Gio.File.new_for_path(path)
        if IN_FLATPAK:  # the sandbox doesn't know the desktop's apps: let the real system open it
            if os.access(path, os.X_OK) and not os.path.isdir(path) and _is_program(path):
                _spawn([path], os.path.dirname(path))
            else:
                _spawn(["xdg-open", path], os.path.dirname(path))
            return
        try:
            Gio.AppInfo.launch_default_for_uri(gfile.get_uri(), self._launch_ctx())
        except GLib.Error as e:
            if os.access(path, os.X_OK):
                try:
                    _spawn([path], os.path.dirname(path))
                except OSError as e2:
                    dialogs.error(self, "Could not run program", str(e2))
            else:
                self.open_with(path)

    def open_with(self, path):
        gfile = Gio.File.new_for_path(path)
        if IN_FLATPAK:
            _portal_open_file(self, path, ask=True)  # the desktop's own "Open With" chooser
            return
        d = Gtk.AppChooserDialog.new(self, Gtk.DialogFlags.MODAL, gfile)
        if d.run() == Gtk.ResponseType.OK:
            app = d.get_app_info()
            d.destroy()
            if app:
                try:
                    app.launch([gfile], self._launch_ctx())
                except GLib.Error as e:
                    dialogs.error(self, "Could not open file", e.message)
        else:
            d.destroy()

    def edit_file(self, path):
        gfile = Gio.File.new_for_path(path)
        if IN_FLATPAK:  # the desktop's default text editor, on the real system
            script = ('app=$(xdg-mime query default text/plain 2>/dev/null); '
                      'if [ -n "$app" ] && command -v gtk-launch >/dev/null; then exec gtk-launch "$app" "$1"; '
                      'else exec xdg-open "$1"; fi')
            _spawn(["sh", "-c", script, "sh", path], os.path.dirname(path))
            return
        app = Gio.AppInfo.get_default_for_type("text/plain", False)
        try:
            if app:
                app.launch([gfile], self._launch_ctx())
            else:
                _spawn(["xdg-open", path], os.path.dirname(path))
        except (GLib.Error, OSError) as e:
            dialogs.error(self, "Could not start editor", str(e))

    def act_view(self):
        p = self.active_panel()
        it = p.cursor_item()
        if not it:
            return
        if it.is_dir:
            p.calc_dir_size(it.name)
            return
        v = Viewer(self, p.full(it.name))
        if v.failed:
            v.destroy()

    def act_edit(self):
        p = self.active_panel()
        it = p.cursor_item()
        if it and not it.is_dir:
            self.edit_file(p.full(it.name))

    def act_newfile(self):
        p = self.active_panel()
        name = dialogs.ask_text(self, "New File", "File name:", "new.txt", select_stem=True)
        if not name:
            return
        path = os.path.join(p.path, os.path.expanduser(name.strip()))
        if not os.path.lexists(path):
            try:
                open(path, "x").close()
            except OSError as e:
                dialogs.error(self, "Could not create file", e.strerror)
                return
        p.reload(select=os.path.basename(path))
        self.edit_file(path)

    def act_terminal(self):
        p = self.active_panel()
        info = remote.remote_info(p.path)
        cwd = HOME if info else p.path
        # on a server: open an SSH session in the same folder (like WinSCP's "Open in PuTTY")
        argv = terminal_argv(cwd, remote.ssh_terminal_command(info) if info else None)
        if argv is None:
            dialogs.error(self, "No terminal emulator found")
            return
        try:
            _spawn(argv, cwd)
        except OSError as e:
            dialogs.error(self, "Could not start terminal", str(e))

    # ================================================================ SSH / SFTP

    def act_connect(self, panel=None):
        panel = panel or self.active_panel()
        site = SiteManager(self).run_dialog()
        if site:
            self.connect_site(site, panel)

    def connect_site(self, site, panel):
        self.connect_uri(remote.site_uri(site), panel)

    def connect_uri(self, uri, panel, select=None):
        """Connect to an sftp:// URI and show it in panel once connected."""
        panel.status.set_text(f"Connecting to {display_name(remote.pretty_path(uri))} …")
        self.focus_panel(panel)

        def done(path, error, new=False):
            info = remote.remote_info(path) if path else None
            if new and info and not any(remote.same_server(info, s) for s in self._my_servers):
                self._my_servers.append(info)
            if path is None:
                panel._update_status()
                if error:
                    dialogs.error(self, "Could not connect", f"{remote.pretty_path(uri)}\n\n{error}")
                return
            # the FUSE folder can take a moment to appear after the mount completes
            def go(tries=[0]):
                if os.path.isdir(path) or tries[0] >= 20:
                    if not panel.chdir(path, select=select):
                        panel._update_status()
                    self.focus_panel(panel)
                    return False
                tries[0] += 1
                return True
            if go():
                GLib.timeout_add(100, go)

        remote.connect(self, uri, done)

    def act_disconnect(self):
        info = remote.remote_info(self.active_panel().path)
        if info is None:
            servers = remote.connected_servers()
            if len(servers) != 1:
                dialogs.error(self, "Not connected", "The active panel isn't showing a server. "
                              "Use the drive menu to disconnect a specific server.")
                return
            info = servers[0][2]
        self.disconnect_server(info)

    def disconnect_server(self, info):
        """Leave every tab that shows this server (to its last local folder), then disconnect."""
        for p in list(self.all_panels()):
            if remote.same_server(remote.remote_info(p.path), info):
                back = next((h for h in reversed(p.history) if remote.remote_info(h) is None
                             and os.path.isdir(h)), HOME)
                p.chdir(back, quiet=True)

        self._my_servers = [s for s in self._my_servers if not remote.same_server(s, info)]

        def done(error):
            if error:
                dialogs.error(self, "Could not disconnect", error)
        remote.disconnect(self, info, done)

    # ================================================================ file operations

    @staticmethod
    def _describe(names):
        return f"“{display_name(names[0])}”" if len(names) == 1 else f"{len(names)} items"

    def _after_op(self, panel):
        panel.unmark_all()
        self.refresh_all()

    def copy_move(self, move):
        src, dst = self.active_panel(), self.other_panel()
        names = src.selected_names()
        if not names:
            return
        verb = "Move" if move else "Copy"
        default = dst.path if dst.path.endswith("/") else dst.path + "/"
        target = dialogs.ask_text(self, verb, f"{verb} {self._describe(names)} to:", display_name(default))
        if not target or not target.strip():
            return
        target = os.path.expanduser(target.strip())
        if not os.path.isabs(target):
            target = os.path.join(src.path, target)
        FileOperation(self, "move" if move else "copy", [src.full(n) for n in names], target,
                      on_done=lambda: self._after_op(src)).start()

    def act_rename(self):
        self.active_panel().start_rename()  # inline, in the file list (like Total Commander's Shift+F6)

    def rename_item(self, p, it, new):
        new = new.strip()
        if not new or new == display_name(it.name):
            return
        src = p.full(it.name)
        dst = os.path.join(p.path, os.path.expanduser(new))
        if os.path.lexists(dst):
            try:
                same = os.path.samestat(os.lstat(src), os.lstat(dst))  # e.g. case-only rename
            except OSError:
                same = False
            if not same:
                dialogs.error(self, "Cannot rename", f"“{display_name(new)}” already exists.")
                return
        try:
            os.rename(src, dst)
        except OSError as e:
            dialogs.error(self, "Cannot rename", e.strerror)
            return
        p.reload(select=os.path.basename(dst) if os.path.dirname(dst) == p.path else None)

    def act_mkdir(self):
        p = self.active_panel()
        name = dialogs.ask_text(self, "New Folder", "Folder name (use / for nested folders):", "")
        if not name or not name.strip():
            return
        path = os.path.join(p.path, os.path.expanduser(name.strip()))
        try:
            os.makedirs(path)
        except FileExistsError:
            dialogs.error(self, "Cannot create folder", f"“{display_name(name)}” already exists.")
            return
        except OSError as e:
            dialogs.error(self, "Cannot create folder", e.strerror)
            return
        rel = os.path.relpath(path, p.path)
        p.reload(select=rel.split(os.sep)[0] if not rel.startswith("..") else None)

    def act_delete(self, permanent):
        p = self.active_panel()
        names = p.selected_names()
        if not names:
            return
        what = self._describe(names)
        if permanent:
            ok = dialogs.confirm(self, "Delete", f"Permanently delete {what}?", "_Delete",
                                 "This cannot be undone.")
        else:
            ok = dialogs.confirm(self, "Move to Trash", f"Move {what} to the Trash?", "_Move to Trash")
        if ok:
            FileOperation(self, "delete" if permanent else "trash", [p.full(n) for n in names],
                          on_done=lambda: self._after_op(p)).start()

    def act_mark_group(self, state):
        mask = dialogs.ask_text(self, "Mark" if state else "Unmark",
                                ("Mark" if state else "Unmark") + " files matching (separate masks with ; ):",
                                self._last_mask)
        if mask:
            self._last_mask = mask
            self.active_panel().mark_pattern(mask, state)

    def act_copy_paths(self):
        p = self.active_panel()
        names = p.selected_names()
        text = "\n".join(display_name(p.full(n)) for n in names) if names else display_name(p.path)
        Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).set_text(text, -1)

    def act_open_in(self, side):
        p = self.active_panel()
        it = p.cursor_item()
        if it and it.is_dir:
            target = p.full(it.name)
        elif p.cursor_is_parent():
            target = os.path.dirname(p.path)
        else:
            target = p.path
        self.panel_for_side(side).chdir(target)

    def act_swap(self):
        a, b = self.panel_for_side(0), self.panel_for_side(1)
        pa, pb = a.path, b.path
        a.chdir(pb)
        b.chdir(pa)

    # ================================================================ hotlist & menus

    def _menu_heading(self, menu, text):
        head = Gtk.MenuItem.new_with_label(text)
        head.set_sensitive(False)
        menu.append(head)

    def _folder_item(self, label, path, p):
        """Menu entry that opens path; it shows a check mark when the panel is already in that folder."""
        item = Gtk.CheckMenuItem.new_with_label(label)
        item.set_active(remote.same_folder(path, p.path))
        item.connect("activate", lambda *_: p.chdir(path))
        return item

    def _add_hotlist_items(self, menu, p):
        hot = self.config["hotlist"]
        entry_of = {}  # menu item -> hotlist entry, for right-click editing
        if hot:
            self._menu_heading(menu, "Hotlist   (right-click an entry to edit it)")
            for entry in hot:
                item = self._folder_item(hotlist_label(entry), entry["path"], p)
                item.set_tooltip_text(display_name(remote.pretty_path(entry["path"])))
                entry_of[item] = entry
                menu.append(item)
        bookmarks = read_gtk_bookmarks() if self.config["menu_show_bookmarks"] else []
        if bookmarks:
            if hot:
                menu.append(Gtk.SeparatorMenuItem())
            self._menu_heading(menu, "Bookmarks (shared with Nemo)")
            for label, path in bookmarks:
                menu.append(self._folder_item(label, path, p))
        if hot or bookmarks:
            menu.append(Gtk.SeparatorMenuItem())
        current = next((e for e in hot if remote.same_folder(e["path"], p.path)), None)
        if current is not None:
            menu.append(self._menu_item("_Remove current folder from hotlist",
                                        cb=lambda: (hot.remove(current), self.save_config())))
        else:
            menu.append(self._menu_item("_Add current folder to hotlist",
                                        cb=lambda: (hot.append({"name": "", "path": remote.storable_path(p.path)}),
                                                    self.save_config())))
        menu.append(self._menu_item("_Edit hotlist…", cb=lambda: self.act_prefs("hotlist")))

        def on_release(m, ev):
            # GTK menus activate on any mouse button; catch the right button to edit instead of open.
            if ev.button != 3:
                return False
            entry = entry_of.get(m.get_selected_item())
            if entry is None:
                return False
            m.popdown()
            GLib.idle_add(lambda: self.edit_hotlist_entry(entry) and False)
            return True

        if entry_of:
            menu.connect("button-release-event", on_release)

    def edit_hotlist_entry(self, entry):
        d = Gtk.Dialog(title="Edit Hotlist Entry", transient_for=self, modal=True)
        d.add_buttons("_Remove", 1, "_Cancel", Gtk.ResponseType.CANCEL, "_Save", Gtk.ResponseType.OK)
        d.set_default_response(Gtk.ResponseType.OK)
        area = d.get_content_area()
        area.set_border_width(12)
        grid = Gtk.Grid(column_spacing=12, row_spacing=8)
        default_name = hotlist_label({"name": "", "path": entry["path"]})
        name = Gtk.Entry(text=entry["name"], activates_default=True, width_chars=40,
                         placeholder_text=f"{default_name}  (folder name)")
        path = Gtk.Entry(text=display_name(remote.pretty_path(entry["path"])), activates_default=True,
                         width_chars=40)
        grid.attach(Gtk.Label(label="Name:", xalign=0), 0, 0, 1, 1)
        grid.attach(name, 1, 0, 1, 1)
        grid.attach(Gtk.Label(label="Folder:", xalign=0), 0, 1, 1, 1)
        grid.attach(path, 1, 1, 1, 1)
        hint = Gtk.Label(label="Leave the name empty to show the folder's own name.", xalign=0)
        hint.get_style_context().add_class("dim-label")
        grid.attach(hint, 1, 2, 1, 1)
        area.add(grid)
        d.show_all()
        resp = d.run()
        new_name, new_path = name.get_text().strip(), path.get_text().strip()
        d.destroy()
        hot = self.config["hotlist"]
        if resp == 1:
            if entry in hot:
                hot.remove(entry)
        elif resp == Gtk.ResponseType.OK and new_path:
            new_path = remote.storable_path(new_path)
            entry["path"] = new_path
            entry["name"] = "" if new_name == hotlist_label({"name": "", "path": new_path}) else new_name
        else:
            return
        self.save_config()

    def act_hotlist(self):
        p = self.active_panel()
        menu = Gtk.Menu()
        self._add_hotlist_items(menu, p)
        self._popup(menu, p.path_entry)

    def show_dir_menu(self, p):
        """Folder menu shown on double-click of a panel's path bar: parent folders, history, hotlist."""
        self.focus_panel(p)
        menu = Gtk.Menu()
        cfg = self.config
        go = lambda path: (lambda: p.chdir(path, select=None))

        if cfg["menu_show_parents"]:
            self._menu_heading(menu, "Parent folders")
            parts, cur, root = [], p.path, p.remote_root()
            while True:
                parts.append(cur)
                parent = os.path.dirname(cur)
                if parent == cur or cur == root:
                    break
                cur = parent
            for depth, path in enumerate(reversed(parts)):
                name = p.shown_path(path) if path == root else (display_name(os.path.basename(path)) or "/")
                label = "  " + "   " * depth + name
                item = self._menu_item(label, cb=go(path), mnemonic=False)
                if path == p.path:
                    item.get_child().set_markup(f"<b>{GLib.markup_escape_text(label)}</b>")
                menu.append(item)
            menu.append(Gtk.SeparatorMenuItem())

        if cfg["menu_show_recent"]:
            recent, seen = [], {p.path}
            for path in reversed(p.history):
                if path not in seen and os.path.isdir(path):
                    seen.add(path)
                    recent.append(path)
                if len(recent) >= 15:
                    break
            if recent:
                self._menu_heading(menu, "Recent folders")
                for path in recent:
                    menu.append(self._menu_item(f"  {p.shown_path(path)}", cb=go(path), mnemonic=False))
                menu.append(Gtk.SeparatorMenuItem())

        self._add_hotlist_items(menu, p)
        self._popup(menu, p.path_entry)

    def _popup(self, menu, widget, event=None):
        menu.show_all()
        menu.attach_to_widget(widget, None)
        self._menus = [menu]
        if event is not None:
            menu.popup_at_pointer(event)
        elif isinstance(widget, Gtk.TreeView) and widget.get_cursor()[0] is not None:
            # Menu key / Shift+F10: open under the start of the cursor row's name
            rect = widget.get_background_area(widget.get_cursor()[0], None)
            x, y = widget.convert_bin_window_to_widget_coords(rect.x, rect.y)
            anchor = Gdk.Rectangle()
            anchor.x, anchor.y, anchor.width, anchor.height = x + 24, y, 1, rect.height
            menu.popup_at_rect(widget.get_window(), anchor, Gdk.Gravity.SOUTH_WEST, Gdk.Gravity.NORTH_WEST, None)
        else:
            menu.popup_at_widget(widget, Gdk.Gravity.SOUTH_WEST, Gdk.Gravity.NORTH_WEST, None)

    def show_context_menu(self, panel, event):
        it = panel.cursor_item()
        menu = Gtk.Menu()
        ai = self._action_item
        if it:
            full = panel.full(it.name)
            menu.append(self._menu_item("_Open", cb=lambda: panel.activate_row(panel.tree.get_cursor()[0])))
            if not it.is_dir:
                menu.append(self._menu_item("Open _With…", cb=lambda: self.open_with(full)))
                menu.append(ai("view"))
                menu.append(ai("edit"))
            menu.append(Gtk.SeparatorMenuItem())
            for aid in ("copy", "move", "rename", "delete", "delete_perm"):
                menu.append(ai(aid))
            menu.append(Gtk.SeparatorMenuItem())
            menu.append(ai("copy_paths"))
            menu.append(Gtk.SeparatorMenuItem())
        menu.append(ai("mkdir"))
        menu.append(ai("newfile"))
        menu.append(Gtk.SeparatorMenuItem())
        menu.append(ai("terminal"))
        menu.append(self._menu_item("Open Folder in File _Manager", cb=lambda: self._open_in_fm(panel.path)))
        menu.append(ai("refresh"))
        self._popup(menu, panel.tree, event)

    def _open_in_fm(self, path):
        if IN_FLATPAK:
            _spawn(["xdg-open", path], path)
            return
        try:
            Gio.AppInfo.launch_default_for_uri(Gio.File.new_for_path(path).get_uri(), self._launch_ctx())
        except GLib.Error as e:
            dialogs.error(self, "Could not open file manager", e.message)

    # ================================================================ help

    def act_help(self):
        d = Gtk.Dialog(title="Keyboard Shortcuts", transient_for=self, modal=True)
        d.add_button("_Close", Gtk.ResponseType.CLOSE)
        d.set_default_size(560, 640)
        sw = Gtk.ScrolledWindow(vexpand=True)
        grid = Gtk.Grid(column_spacing=24, row_spacing=3, margin=12)
        row = 0
        extra = [("Enter", "Open folder / file with default app"), ("Ctrl+F", "Quick search in list"),
                 ("Right Alt+Right Shift+Enter", "Calculate size of all folders shown"),
                 ("Middle click on tab", "Close tab"),
                 ("Slow click on focused name", "Rename in place (option)"),
                 ("Right click / right drag", "Mark files; hold for context menu (option)"),
                 ("Ctrl+Alt+letters", "Quick search (configurable)"),
                 ("W / H / L (viewer)", "Wrap / hex / line numbers"),
                 ("Type text", "Goes to the command line"), ("Ctrl+click / Shift+click", "Mark / mark range"),
                 ("Right click", "Context menu"), ("Esc (viewer)", "Close viewer")]
        entries = [(", ".join(Gtk.accelerator_get_label(k, m) for k, m in accels), label.replace("_", ""))
                   for label, accels, _fn in self.actions.values() if accels] + extra
        for keys, label in entries:
            k = Gtk.Label(xalign=0)
            k.set_markup(f"<b>{GLib.markup_escape_text(keys)}</b>")
            grid.attach(k, 0, row, 1, 1)
            grid.attach(Gtk.Label(label=label.replace("&&", "&"), xalign=0), 1, row, 1, 1)
            row += 1
        sw.add(grid)
        d.get_content_area().pack_start(sw, True, True, 0)
        d.show_all()
        d.run()
        d.destroy()

    def act_prefs(self, page=None):
        PreferencesDialog(self, page).run_and_apply()

    def apply_appearance(self, colors, cursor_style):
        self.config["colors"] = dict(colors)
        self.config["cursor_style"] = cursor_style
        self.color_css.load_from_data(build_css(colors, cursor_style))
        for p in self.all_panels():
            p.set_mark_color(colors.get("marked_fg"))
            p.tree.queue_draw()

    # ================================================================ tray

    def set_tray_enabled(self, enabled, always=None):
        self.config["minimize_to_tray"] = enabled
        if always is not None:
            self.config["tray_always"] = always
        if enabled and self.tray is None:
            menu = Gtk.Menu()
            menu.append(self._menu_item("_Show / Hide", cb=self.toggle_from_tray))
            menu.append(Gtk.SeparatorMenuItem())
            menu.append(self._menu_item("_Quit", cb=self._quit_from_tray))
            self.tray = TrayIcon(ICON_FILE, APP_NAME, self.toggle_from_tray, menu)
        if not enabled and self.tray is not None and not self.get_visible():
            self.restore_from_tray()
        self._update_tray_visibility()

    def _update_tray_visibility(self):
        if self.tray is not None:
            cfg = self.config
            self.tray.set_visible(cfg["minimize_to_tray"] and (cfg["tray_always"] or not self.get_visible()))

    def _open_dialogs(self, modal_only=False):
        """Visible windows that belong to this one (dialogs, and dialogs opened from those dialogs)."""
        result, parents = [], {self}
        changed = True
        while changed:
            changed = False
            for w in Gtk.Window.list_toplevels():
                if w not in parents and w.get_transient_for() in parents and w.get_visible():
                    parents.add(w)
                    result.append(w)
                    changed = True
        return [w for w in result if w.get_modal()] if modal_only else result

    def _raise_dialogs(self, dialogs_=None):
        for d in dialogs_ if dialogs_ is not None else self._open_dialogs():
            d.show()
            d.deiconify()
            d.present()

    def _on_window_state(self, _w, ev):
        if (ev.changed_mask & Gdk.WindowState.ICONIFIED and not ev.new_window_state & Gdk.WindowState.ICONIFIED
                and self._open_dialogs()):
            # restored from the taskbar: bring back dialogs the window manager minimized with us
            GLib.idle_add(lambda: self._raise_dialogs() and False)
        if (self.config["minimize_to_tray"] and self.tray is not None and not self._restoring
                and ev.changed_mask & Gdk.WindowState.ICONIFIED
                and ev.new_window_state & Gdk.WindowState.ICONIFIED):
            GLib.idle_add(self._hide_if_still_minimized)
        return False

    def _hide_if_still_minimized(self):
        gdk_win = self.get_window()
        if not self._restoring and gdk_win is not None and gdk_win.get_state() & Gdk.WindowState.ICONIFIED:
            self._hide_to_tray()
        return False

    def _hide_to_tray(self):
        if self._open_dialogs():
            # A dialog is open (e.g. Connect to Server). Hiding it would cancel it, and hiding only the
            # main window leaves the dialog minimized out of sight, blocking the window. So stay on the
            # taskbar this time; restoring brings the dialog back too.
            self.iconify()
            return False
        self._hidden_pos = self.get_position()
        self.hide()
        self._update_tray_visibility()
        return False

    def restore_from_tray(self):
        # While mapping again the window manager may still report "minimized" for a moment;
        # ignore that so the window doesn't bounce straight back into the tray.
        self._restoring = True
        self.show()
        if self._hidden_pos:
            self.move(*self._hidden_pos)
        self.deiconify()
        self.present()
        self._raise_dialogs()
        self._update_tray_visibility()

        def done():
            self._restoring = False
            return False

        GLib.timeout_add(800, done)

    def toggle_from_tray(self):
        if self.get_visible() and self._open_dialogs():
            self.restore_from_tray()  # minimized to the taskbar with a dialog open: bring both back
        elif self.get_visible():
            self._hide_to_tray()
        else:
            self.restore_from_tray()

    def _quit_from_tray(self):
        if not self.get_visible():
            self.restore_from_tray()
        # Close open dialogs first; a running modal dialog would otherwise block closing the window.
        modal = self._open_dialogs(modal_only=True)
        for d in reversed(modal):
            if isinstance(d, Gtk.Dialog):
                d.response(Gtk.ResponseType.DELETE_EVENT)
            else:
                d.destroy()
        if modal:
            GLib.timeout_add(150, lambda: self._quit_from_tray() and False)
        else:
            self.close()

    def act_check_updates(self):
        updates.UpdateDialog(self)

    def restart(self):
        """Close normally (saving settings, disconnecting servers), then start again. The new process waits
        until this one has exited, because only one instance can run at a time."""
        launcher = os.path.join(updates.SRC_DIR, "linux-commander")
        script = 'while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; exec "$2" "$3"'
        subprocess.Popen(["sh", "-c", script, "sh", str(os.getpid()), sys.executable, launcher],
                         start_new_session=True, stdin=subprocess.DEVNULL)
        self._quit_from_tray()  # same as Quit: closes open dialogs first

    def act_about(self):
        d = Gtk.AboutDialog(transient_for=self, modal=True, program_name=APP_NAME,
                            version=updates.version_string(), website=f"https://github.com/{REPO}",
                            website_label="GitHub page", license_type=Gtk.License.GPL_3_0,
                            copyright="Copyright © 2026 threeeye",
                            logo=GdkPixbuf.Pixbuf.new_from_file_at_size(ICON_FILE, 128, 128),
                            comments="A dual-pane, keyboard-driven file manager\ninspired by Total Commander.")
        d.run()
        d.destroy()

    # ================================================================ shutdown

    def _on_delete(self, *_):
        modal = self._open_dialogs(modal_only=True)
        if modal:
            self._raise_dialogs(modal)  # answer the open dialog first (it may be minimized or behind)
            return True
        if not self._closing and self.config["disconnect_on_exit"] and self._disconnect_all_then_close():
            return True  # closes once the servers are disconnected
        self.save_config()
        for p in self.all_panels():
            p.stop_watching()
        if self.tray is not None:
            self.tray.set_visible(False)
        return False

    def _disconnect_all_then_close(self):
        """Disconnect the servers this app connected, then close the window. False if there are none."""
        live = [i for _n, _r, i in remote.connected_servers()]
        servers = [s for s in self._my_servers if any(remote.same_server(s, i) for i in live)]
        if not servers:
            return False
        self.save_config()  # remember tabs before the panels leave the remote folders
        self._closing = True
        for p in list(self.all_panels()):
            if remote.remote_info(p.path):
                p.stop_watching()
        self.hide()
        pending = [len(servers)]

        def finish():
            if pending[0] >= 0:
                pending[0] = -1
                self.close()
            return False

        def done(_error):
            pending[0] -= 1
            if pending[0] == 0:
                finish()

        for s in servers:
            remote.disconnect(None, s, done)
        GLib.timeout_add(5000, finish)  # don't hang on an unreachable server
        return True

    def save_config(self):
        cfg = self.config
        for side in (0, 1):
            nb = self.notebooks[side]
            cfg["tabs"][side] = [{"path": p.path, "sort": p.sort_key, "rev": p.sort_rev}
                                 for p in (nb.get_nth_page(i) for i in range(nb.get_n_pages()))]
            cfg["current_tab"][side] = nb.get_current_page()
        cfg["active_side"] = self.active_side
        if self.get_visible():
            cfg["maximized"] = self.is_maximized()
            if not cfg["maximized"]:
                cfg["window_size"] = list(self.get_size())
            width = self.paned.get_allocated_width()
            if width > 0:
                cfg["pane_ratio"] = self.paned.get_position() / width
        config.save(cfg)
