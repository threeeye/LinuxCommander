# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
"""Small helpers shared by the rest of the app."""
import os
import re
import shutil
import stat

from gi.repository import Gio

HOME = os.path.expanduser("~")
IN_FLATPAK = os.path.exists("/.flatpak-info")
# The desktop's own settings folder (inside Flatpak, XDG_CONFIG_HOME points into the sandbox instead).
HOST_CONFIG = os.path.join(HOME, ".config") if IN_FLATPAK else (os.environ.get("XDG_CONFIG_HOME")
                                                               or os.path.join(HOME, ".config"))


def host_argv(argv, cwd=None):
    """argv that runs a program on the real system. Inside Flatpak, programs (terminal, editor, the command
    line, ssh) live outside the sandbox and are started through flatpak-spawn --host."""
    if not IN_FLATPAK:
        return list(argv)
    pre = ["flatpak-spawn", "--host"]
    if cwd:
        pre.append(f"--directory={cwd}")
    return pre + list(argv)


def host_which(names):
    """The first of these programs that exists on the real system (also from inside Flatpak)."""
    if not IN_FLATPAK:
        return next((n for n in names if shutil.which(n)), None)
    import subprocess
    script = 'for t in "$@"; do command -v "$t" >/dev/null 2>&1 && { echo "$t"; exit 0; }; done; exit 1'
    try:
        r = subprocess.run(host_argv(["sh", "-c", script, "sh", *names]), capture_output=True, text=True,
                           timeout=5, stdin=subprocess.DEVNULL)
        return r.stdout.strip() or None
    except (OSError, subprocess.SubprocessError):
        return None


def display_name(s):
    """Make a (possibly non-UTF-8) file name safe to hand to GTK."""
    try:
        s.encode("utf-8")
        return s
    except UnicodeEncodeError:
        return s.encode("utf-8", "surrogateescape").decode("utf-8", "replace")


def human_size(n):
    n = float(n)
    for unit in ("B", "KB", "MB", "GB", "TB"):
        if abs(n) < 1024 or unit == "TB":
            return f"{int(n)} {unit}" if unit == "B" else f"{n:.1f} {unit}"
        n /= 1024
    return f"{n:.1f} PB"


def group_digits(n):
    return f"{n:,}".replace(",", " ")


def split_ext(name, is_dir=False):
    """'archive.tar.gz' -> ('archive.tar', 'gz'); '.bashrc' -> ('.bashrc', '')."""
    if is_dir:
        return name, ""
    i = name.rfind(".")
    if i <= 0 or i == len(name) - 1:
        return name, ""
    return name[:i], name[i + 1:]


_DIGITS = re.compile(r"([0-9]+)")


def natural_key(s):
    """Sort key so that 'file2' comes before 'file10'."""
    return [int(t) if i % 2 else t for i, t in enumerate(_DIGITS.split(s.lower()))]


def unique_name(path):
    d, base = os.path.split(path)
    stem, ext = split_ext(base, os.path.isdir(path))
    ext = "." + ext if ext else ""
    n = 1
    while True:
        cand = os.path.join(d, f"{stem} (copy){ext}" if n == 1 else f"{stem} (copy {n}){ext}")
        if not os.path.lexists(cand):
            return cand
        n += 1


def tree_size(path, cancel=None):
    """Total bytes and file count below path (symlinks are not followed)."""
    try:
        st = os.lstat(path)
    except OSError:
        return 0, 0
    if not stat.S_ISDIR(st.st_mode):
        return st.st_size, 1
    total = count = 0
    stack = [path]
    while stack:
        if cancel is not None and cancel.is_set():
            break
        d = stack.pop()
        try:
            it = os.scandir(d)
        except OSError:
            continue
        with it:
            for e in it:
                try:
                    if e.is_dir(follow_symlinks=False):
                        stack.append(e.path)
                    else:
                        total += e.stat(follow_symlinks=False).st_size
                        count += 1
                except OSError:
                    pass
    return total, count


# ---------------------------------------------------------------- icons

ICON_FOLDER = Gio.ThemedIcon.new("folder")
ICON_UP = Gio.ThemedIcon.new_with_default_fallbacks("go-up")
_icon_cache = {}


def icon_for_file(name):
    _, ext = split_ext(name)
    key = ext.lower() if ext else name.lower()
    icon = _icon_cache.get(key)
    if icon is None:
        ctype, _ = Gio.content_type_guess(display_name(name), None)
        icon = Gio.content_type_get_icon(ctype)
        _icon_cache[key] = icon
    return icon


# ---------------------------------------------------------------- mounts

def _unescape_mount(s):
    return re.sub(r"\\([0-7]{3})", lambda m: chr(int(m.group(1), 8)), s)


def mount_point_of(path):
    best = "/"
    try:
        with open("/proc/self/mounts", encoding="utf-8", errors="replace") as f:
            for line in f:
                parts = line.split()
                if len(parts) < 2:
                    continue
                mp = _unescape_mount(parts[1])
                if (path == mp or path.startswith(mp.rstrip("/") + "/")) and len(mp) > len(best):
                    best = mp
    except OSError:
        pass
    return best


def hotlist_label(entry):
    """A hotlist entry's custom name, or by default the folder's own name (not the whole path)."""
    if entry.get("name"):
        return entry["name"]
    from . import remote
    path = entry["path"]
    if remote.normalize_uri(path) is not None:  # sftp://user@host/folder -> "folder", or "host" for /
        u = remote.urlsplit(remote.normalize_uri(path))
        return display_name(os.path.basename(remote.unquote(u.path).rstrip("/")) or u.hostname or path)
    info = remote.remote_info(path)
    if info and path == info["root"]:
        return info["host"]
    return display_name(os.path.basename(path.rstrip("/")) or "/")


# ---------------------------------------------------------------- physical key state

_x11 = None


def physical_keys_down(keyvals):
    """True/False: is any key that produces one of these keyvals physically held down right now?
    Asks the X server directly, so it works even when the desktop swallowed the key's press event
    (Cinnamon grabs Alt+Shift). Returns None when this isn't available (e.g. Wayland)."""
    global _x11
    try:
        import ctypes
        from gi.repository import Gdk
        if _x11 is None:
            lib = ctypes.CDLL("libX11.so.6")
            lib.XOpenDisplay.restype = ctypes.c_void_p
            lib.XOpenDisplay.argtypes = [ctypes.c_char_p]
            lib.XQueryKeymap.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
            dpy = lib.XOpenDisplay(None)
            _x11 = (lib, dpy) if dpy else False
        if not _x11:
            return None
        lib, dpy = _x11
        keymap = Gdk.Keymap.get_for_display(Gdk.Display.get_default())
        codes = set()
        for kv in keyvals:
            ok, keys = keymap.get_entries_for_keyval(kv)
            if ok:
                codes.update(k.keycode for k in keys)
        buf = ctypes.create_string_buffer(32)
        lib.XQueryKeymap(dpy, buf)
        raw = buf.raw
        return any(0 < c < 256 and raw[c // 8] & (1 << (c % 8)) for c in codes)
    except Exception:
        _x11 = False
        return None


def read_gtk_bookmarks():
    """Bookmarks shared with Nemo / the GTK file chooser."""
    result = []
    fn = os.path.join(HOST_CONFIG, "gtk-3.0", "bookmarks")
    try:
        with open(fn, encoding="utf-8") as f:
            for line in f:
                line = line.strip()
                if not line.startswith("file://"):
                    continue
                uri, _, label = line.partition(" ")
                path = Gio.File.new_for_uri(uri).get_path()
                if path:
                    result.append((label or os.path.basename(path) or path, path))
    except OSError:
        pass
    return result


# ---------------------------------------------------------------- terminal

_terminal = []


def terminal_command():
    if not _terminal:
        _terminal.append(_find_terminal())
    return _terminal[0]


def _find_terminal():
    if IN_FLATPAK:  # the desktop's settings aren't readable from the sandbox; ask the host
        import subprocess
        try:
            r = subprocess.run(host_argv(["gsettings", "get", "org.cinnamon.desktop.default-applications.terminal",
                                          "exec"]), capture_output=True, text=True, timeout=5,
                               stdin=subprocess.DEVNULL)
            term = r.stdout.strip().strip("'")
            if term and host_which([term]):
                return term
        except (OSError, subprocess.SubprocessError):
            pass
        return host_which(["x-terminal-emulator", "gnome-terminal", "xfce4-terminal", "konsole", "xterm"])
    try:
        src = Gio.SettingsSchemaSource.get_default()
        for schema in ("org.cinnamon.desktop.default-applications.terminal",
                       "org.gnome.desktop.default-applications.terminal"):
            if src is not None and src.lookup(schema, True):
                term = Gio.Settings.new(schema).get_string("exec")
                if term and shutil.which(term):
                    return term
    except Exception:
        pass
    for term in ("x-terminal-emulator", "gnome-terminal", "xfce4-terminal", "konsole", "xterm"):
        if shutil.which(term):
            return term
    return None


def terminal_argv(cwd, command=None):
    """argv that opens a terminal in cwd, optionally running a shell command and waiting."""
    term = terminal_command()
    if term is None:
        return None
    name = os.path.basename(term)
    argv = [term]
    if name in ("gnome-terminal", "mate-terminal", "tilix"):
        argv.append(f"--working-directory={cwd}")
    if command is None:
        return argv
    script = f'{command}\necho\nread -r -p "[Press Enter to close]" _'
    if name in ("gnome-terminal", "mate-terminal", "tilix"):
        return argv + ["--", "bash", "-c", script]
    if name == "xfce4-terminal":
        return argv + ["-x", "bash", "-c", script]
    return argv + ["-e", "bash", "-c", script]
