# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
"""F3 built-in viewer: syntax-highlighted text, hex and images."""
import os
import re

import gi
from gi.repository import Gdk, GdkPixbuf, Gio, GLib, Gtk, Pango

from . import dialogs
from .utils import display_name, human_size

try:  # GtkSourceView gives syntax highlighting; fall back to a plain TextView without it.
    gi.require_version("GtkSource", "4")
    from gi.repository import GtkSource
except (ValueError, ImportError):
    GtkSource = None

HEAD = 64 * 1024
MAX_TEXT = 4 * 1024 * 1024
MAX_HEX = 512 * 1024

# Interpreter named in a "#!" line -> GtkSourceView language id
SHEBANG_LANGS = {
    "python": "python3", "python3": "python3", "python2": "python", "pypy": "python3", "pypy3": "python3",
    "sh": "sh", "bash": "sh", "dash": "sh", "zsh": "sh", "ksh": "sh", "mksh": "sh", "ash": "sh",
    "fish": "fish", "perl": "perl", "ruby": "ruby", "node": "js", "nodejs": "js", "deno": "js",
    "bun": "js", "ts-node": "typescript", "php": "php", "lua": "lua", "luajit": "lua", "tclsh": "tcl",
    "wish": "tcl", "awk": "awk", "gawk": "awk", "mawk": "awk", "nawk": "awk", "make": "makefile",
    "rscript": "r", "julia": "julia", "pwsh": "powershell", "groovy": "groovy", "scala": "scala",
    "guile": "scheme", "racket": "scheme", "sbcl": "commonlisp", "octave": "octave", "gnuplot": "gnuplot",
    "runhaskell": "haskell", "elixir": "elixir", "swift": "swift", "kotlin": "kotlin", "dart": "dart",
    "sed": "sh", "expect": "tcl", "osascript": "applescript",
}

# Modeline names that differ from GtkSourceView ids
MODELINE_ALIASES = {
    "python": "python3", "py": "python3", "shell-script": "sh", "bash": "sh", "zsh": "sh", "shell": "sh",
    "javascript": "js", "js2": "js", "c++": "cpp", "cxx": "cpp", "make": "makefile", "yml": "yaml",
    "md": "markdown", "conf": "ini", "dosini": "ini", "text": None,
}

# First-line content heuristics: (regex on the start of the file, language id)
CONTENT_HINTS = [
    (rb"^\s*<\?xml", "xml"),
    (rb"^\s*<!DOCTYPE\s+html|^\s*<html", "html"),
    (rb"^\s*<\?php", "php"),
    (rb"^\s*<svg", "xml"),
    (rb"^\s*[\[{]\s*\"", "json"),
    (rb"^---\s*\n[\w-]+:", "yaml"),
    (rb"^\s*diff --git |^--- .*\n\+\+\+ ", "diff"),
    (rb"^\s*#include\s*[<\"]", "c"),
    (rb"^\s*(?:package\s+[\w.]+;|import\s+java\.)", "java"),
    (rb"^\s*package\s+\w+\s*\n", "go"),
    (rb"^\s*\[[\w .-]+\]\s*\n\s*[\w.-]+\s*=", "ini"),
    (rb"^\s*(?:SELECT|CREATE|INSERT|UPDATE|DROP|ALTER)\s", "sql"),
    (rb"^\s*(?:def|class|import|from)\s+[\w.]+.*:?\s*$", "python3"),
]


def hexdump(data):
    lines = []
    for off in range(0, len(data), 16):
        chunk = data[off:off + 16]
        hexs = " ".join(f"{b:02x}" for b in chunk)
        asc = "".join(chr(b) if 32 <= b < 127 else "." for b in chunk)
        lines.append(f"{off:08x}  {hexs:<47}  {asc}")
    return "\n".join(lines)


def _get_lang(lm, lang_id):
    if not lang_id:
        return None
    lang = lm.get_language(lang_id)
    if lang is None and lang_id == "python3":
        lang = lm.get_language("python")
    return lang


def detect_language(path, head, content_type):
    """Work out the programming language: file name/type, then #! line, then modeline, then content."""
    if GtkSource is None:
        return None
    lm = GtkSource.LanguageManager.get_default()
    name = display_name(os.path.basename(path))

    lang = lm.guess_language(name, None)  # by file name / extension (also Makefile, Dockerfile, ...)
    if lang is None and content_type and not Gio.content_type_equals(content_type, "text/plain"):
        lang = lm.guess_language(None, content_type)  # by sniffed MIME type
    if lang is not None:
        if lang.get_id() == "python":  # prefer the Python 3 grammar (f-strings, async, ...)
            lang = lm.get_language("python3") or lang
        return lang

    first = head.split(b"\n", 1)[0]
    if first.startswith(b"#!"):
        parts = first[2:].decode("utf-8", "replace").split()
        if parts:
            interp = os.path.basename(parts[0])
            if interp == "env":  # "#!/usr/bin/env -S python3 -u"
                rest = [p for p in parts[1:] if not p.startswith("-") and "=" not in p]
                interp = os.path.basename(rest[0]) if rest else ""
            interp = interp.lower()
            lang = _get_lang(lm, SHEBANG_LANGS.get(interp) or SHEBANG_LANGS.get(re.sub(r"[\d.]+$", "", interp)))
            if lang is not None:
                return lang

    m = re.search(rb"(?:vim?|ex):.*?\b(?:ft|filetype|syntax)=([\w+#-]+)|-\*-.*?(?:mode:\s*)?([\w+#-]+)\s*(?:;.*)?-\*-",
                  head[:1024] + head[-1024:])
    if m:
        mid = (m.group(1) or m.group(2)).decode().lower()
        lang = _get_lang(lm, MODELINE_ALIASES.get(mid, mid))
        if lang is not None:
            return lang

    for pattern, lang_id in CONTENT_HINTS:
        if re.search(pattern, head[:4096], re.IGNORECASE if lang_id == "sql" else 0):
            lang = _get_lang(lm, lang_id)
            if lang is not None:
                return lang
    return None


def _style_scheme():
    """Use the same color scheme as Xed if it is set, otherwise one that suits the theme."""
    sm = GtkSource.StyleSchemeManager.get_default()
    src = Gio.SettingsSchemaSource.get_default()
    for schema, key in (("org.x.editor.preferences.editor", "scheme"),
                        ("org.gnome.gedit.preferences.editor", "scheme")):
        if src is not None and src.lookup(schema, True):
            scheme = sm.get_scheme(Gio.Settings.new(schema).get_string(key))
            if scheme is not None:
                return scheme
    settings = Gtk.Settings.get_default()
    dark = settings.props.gtk_application_prefer_dark_theme or "dark" in (settings.props.gtk_theme_name or "").lower()
    return sm.get_scheme("oblivion" if dark else "classic")


class Viewer(Gtk.Window):
    def __init__(self, parent, path):
        super().__init__(title=f"{display_name(os.path.basename(path))} — Viewer")
        self.failed = False
        self.path = path
        try:
            st = os.stat(path)
            with open(path, "rb") as f:
                head = f.read(HEAD)
        except OSError as e:
            dialogs.error(parent, "Cannot view file", f"{display_name(path)}\n{e.strerror}")
            self.failed = True
            return

        self.set_default_size(980, 720)
        self.connect("key-press-event", self._on_key)

        ctype, _ = Gio.content_type_guess(display_name(path), head)
        vbox = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.add(vbox)
        bar = Gtk.Box(spacing=12)
        bar.set_border_width(4)
        vbox.pack_start(bar, False, False, 0)
        self.info = Gtk.Label(xalign=0, ellipsize=Pango.EllipsizeMode.MIDDLE)
        bar.pack_start(self.info, True, True, 0)
        self.info_base = f"{display_name(path)}   •   {human_size(st.st_size)}"

        sw = Gtk.ScrolledWindow()
        vbox.pack_start(sw, True, True, 0)

        self.tv = None
        if ctype.startswith("image/") and self._add_image(sw, path):
            self.info.set_text(f"{self.info_base}   •   {Gio.content_type_get_description(ctype)}")
        else:
            with open(path, "rb") as f:
                self.data = f.read(MAX_TEXT)
            self.truncated = st.st_size > len(self.data)
            self.binary = b"\0" in head[:8192]
            self.lang = None if self.binary else detect_language(path, head, ctype)
            self.ctype = ctype

            self.wrap_btn = Gtk.CheckButton.new_with_mnemonic("_Wrap (W)")
            self.hex_btn = Gtk.CheckButton.new_with_mnemonic("_Hex (H)")
            self.hex_btn.set_active(self.binary)
            buttons = [self.hex_btn, self.wrap_btn]
            if GtkSource is not None:
                self.lines_btn = Gtk.CheckButton.new_with_mnemonic("_Line numbers (L)")
                self.lines_btn.set_active(self.lang is not None)
                buttons.insert(0, self.lines_btn)
                self.buf = GtkSource.Buffer()
                self.buf.set_max_undo_levels(0)
                self.buf.set_highlight_matching_brackets(False)
                scheme = _style_scheme()
                if scheme is not None:
                    self.buf.set_style_scheme(scheme)
                self.tv = GtkSource.View.new_with_buffer(self.buf)
                self.tv.set_tab_width(4)
            else:
                self.lines_btn = None
                self.tv = Gtk.TextView()
                self.buf = self.tv.get_buffer()
            for b in buttons:
                b.set_can_focus(False)
                b.connect("toggled", lambda *_: self._render())
                bar.pack_end(b, False, False, 0)
            self.tv.set_editable(False)
            self.tv.set_cursor_visible(False)
            self.tv.set_monospace(True)
            self.tv.set_left_margin(6)
            self.tv.set_right_margin(6)
            sw.add(self.tv)
            self._render()
        bar.set_tooltip_text("Esc / F3 / Q: close")
        self.show_all()
        if self.tv:
            self.tv.grab_focus()

    def _add_image(self, sw, path):
        try:
            pix = GdkPixbuf.Pixbuf.new_from_file(path)
        except GLib.Error:
            return False
        display = Gdk.Display.get_default()
        mon = display.get_primary_monitor() or display.get_monitor(0)
        geo = mon.get_workarea() if mon else None
        max_w, max_h = (geo.width - 80, geo.height - 120) if geo else (1600, 1000)
        w, h = pix.get_width(), pix.get_height()
        scale = min(1.0, max_w / w, max_h / h)
        if scale < 1.0:
            img = Gtk.Image.new_from_pixbuf(pix.scale_simple(max(1, int(w * scale)), max(1, int(h * scale)),
                                                             GdkPixbuf.InterpType.BILINEAR))
        else:
            img = Gtk.Image.new_from_file(path)  # keeps animations
        sw.add(img)
        self.resize(min(max_w, max(400, int(w * scale) + 20)), min(max_h, max(300, int(h * scale) + 60)))
        return True

    def _render(self):
        hex_mode = self.hex_btn.get_active()
        if hex_mode:
            text = hexdump(self.data[:MAX_HEX])
            if len(self.data) > MAX_HEX or self.truncated:
                text += f"\n\n[… showing first {human_size(MAX_HEX)} only …]"
        else:
            try:
                text = self.data.decode("utf-8")
            except UnicodeDecodeError:
                text = self.data.decode("latin-1")
            text = text.replace("\0", "·")
            if self.truncated:
                text += f"\n\n[… showing first {human_size(MAX_TEXT)} only …]"

        lang = None if hex_mode else self.lang
        if GtkSource is not None:
            self.buf.set_language(lang)
            self.buf.set_highlight_syntax(lang is not None)
            self.tv.set_show_line_numbers(self.lines_btn.get_active() and not hex_mode)
        self.buf.set_text(text)
        self.buf.place_cursor(self.buf.get_start_iter())
        self.tv.set_wrap_mode(Gtk.WrapMode.WORD_CHAR if self.wrap_btn.get_active() else Gtk.WrapMode.NONE)

        if hex_mode:
            kind = "hex"
        elif lang is not None:
            kind = f"{lang.get_name()} (highlighted)"
        else:
            kind = Gio.content_type_get_description(self.ctype)
        self.info.set_text(f"{self.info_base}   •   {kind}")

    def _on_key(self, _w, ev):
        mods = ev.state & Gtk.accelerator_get_default_mod_mask()
        kv = Gdk.keyval_to_lower(ev.keyval)
        if mods:
            return False
        if kv in (Gdk.KEY_Escape, Gdk.KEY_F3, Gdk.KEY_q):
            self.destroy()
            return True
        if self.tv is not None:
            toggles = {Gdk.KEY_w: self.wrap_btn, Gdk.KEY_h: self.hex_btn, Gdk.KEY_l: self.lines_btn}
            btn = toggles.get(kv)
            if btn is not None:
                btn.set_active(not btn.get_active())
                return True
        return False
