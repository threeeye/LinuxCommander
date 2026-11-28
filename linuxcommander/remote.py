# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
"""SSH / SFTP connections, WinSCP style.

Connections go through GVFS (the same SFTP backend Nemo's "Connect to Server" uses). GVFS also exposes every
connected server as a normal folder under $XDG_RUNTIME_DIR/gvfs, so once a server is connected the panels,
copy/move, the viewer and the editor all work on it with ordinary file paths. Authentication is done by the
system's own ssh: keys, ssh-agent and ~/.ssh/config (Host aliases, User, Port, IdentityFile) all apply.
Passwords are asked for by GTK's standard dialog, which can remember them in the GNOME keyring; this app
never stores passwords.
"""
import os
import re
import shlex
from urllib.parse import quote, unquote, urlsplit

from gi.repository import Gio, GLib, Gtk

from .utils import HOME

SCHEMES = ("sftp", "ssh")


def gvfs_root():
    return os.path.join(GLib.get_user_runtime_dir(), "gvfs")


# ---------------------------------------------------------------- sites

def site_label(site):
    if site.get("name"):
        return site["name"]
    user = site.get("user") or ""
    return f"{user}@{site.get('host', '')}" if user else site.get("host", "")


def site_uri(site):
    """sftp://user@host:port/folder for a saved site."""
    host = (site.get("host") or "").strip()
    if ":" in host and not host.startswith("["):
        host = f"[{host}]"  # IPv6 literal
    user = (site.get("user") or "").strip()
    auth = quote(user, safe="") + "@" if user else ""
    port = int(site.get("port") or 22)
    port_s = f":{port}" if port != 22 else ""
    folder = (site.get("path") or "").strip()
    if folder and not folder.startswith("/"):
        folder = "/" + folder  # GVFS paths are absolute; "~" is not understood
    return f"sftp://{auth}{host}{port_s}{quote(folder or '/', safe='/')}"


def normalize_uri(text):
    """'ssh://…' -> 'sftp://…'. Returns None if text isn't an SFTP/SSH URI."""
    text = text.strip()
    m = re.match(r"^([a-zA-Z][a-zA-Z0-9+.-]*)://", text)
    if not m or m.group(1).lower() not in SCHEMES:
        return None
    rest = text[m.end():]
    if "/" not in rest:
        rest += "/"
    return "sftp://" + rest


def ssh_config_hosts():
    """Host aliases from ~/.ssh/config (without wildcards) as site dicts, so they appear in the site list."""
    hosts, cur = [], []
    fn = os.path.join(HOME, ".ssh", "config")
    try:
        with open(fn, encoding="utf-8", errors="replace") as f:
            lines = f.readlines()
    except OSError:
        return []
    for line in lines:
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        parts = re.split(r"\s*=\s*|\s+", line, maxsplit=1)
        if len(parts) != 2:
            continue
        key, value = parts[0].lower(), parts[1].strip()
        if key == "match":
            cur = []
        elif key == "host":
            cur = []
            for alias in value.split():
                if not any(c in alias for c in "*?!"):
                    entry = {"name": alias, "host": alias, "user": "", "port": 22, "path": "",
                             "ssh_config": True, "hostname": ""}
                    hosts.append(entry)
                    cur.append(entry)
        elif cur and key == "hostname":
            for e in cur:
                e["hostname"] = value
    return hosts


# ---------------------------------------------------------------- remote paths

def remote_info(path):
    """For a folder inside a connected (or once connected) SFTP server, return
    {"host", "user", "port", "remote", "root"} (remote = the path on the server), else None."""
    if not path:
        return None
    root = gvfs_root()
    if not path.startswith(root + "/"):
        return None
    rel = path[len(root) + 1:]
    top, _, rest = rel.partition("/")
    if not top.startswith("sftp:"):
        return None
    info = {"host": "", "user": "", "port": 22}
    for kv in top[len("sftp:"):].split(","):
        k, _, v = kv.partition("=")
        v = unquote(v)
        if k == "host":
            info["host"] = v
        elif k == "user":
            info["user"] = v
        elif k == "port":
            try:
                info["port"] = int(v)
            except ValueError:
                pass
    if not info["host"]:
        return None
    info["remote"] = "/" + rest
    info["root"] = os.path.join(root, top)
    return info


def info_uri(info, remote=None):
    host = info["host"]
    if ":" in host and not host.startswith("["):
        host = f"[{host}]"
    auth = quote(info["user"], safe="") + "@" if info["user"] else ""
    port = f":{info['port']}" if info["port"] != 22 else ""
    return f"sftp://{auth}{host}{port}{quote(remote if remote is not None else info['remote'], safe='/')}"


def pretty_path(path):
    """What the path bar shows: sftp://user@host/folder for remote folders, the path itself otherwise."""
    if normalize_uri(path) is not None:
        return unquote(normalize_uri(path))
    info = remote_info(path)
    if info is None:
        return path
    host = info["host"]
    auth = info["user"] + "@" if info["user"] else ""
    port = f":{info['port']}" if info["port"] != 22 else ""
    return f"sftp://{auth}{host}{port}{info['remote']}"


def server_label(info):
    return f"{info['user']}@{info['host']}" if info["user"] else info["host"]


def same_server(a, b):
    return bool(a and b) and (a["host"], a["user"], a["port"]) == (b["host"], b["user"], b["port"])


def storable_path(text):
    """How a folder is kept in the hotlist: remote folders as sftp:// URIs (they still work after the
    server was disconnected), local folders as normalized paths."""
    uri = normalize_uri(text)
    if uri is not None:
        return uri
    path = os.path.normpath(os.path.expanduser(text))
    info = remote_info(path)
    return info_uri(info) if info else path


def same_folder(stored, path):
    """Is the hotlist/bookmark entry `stored` (a path or sftp:// URI) the folder `path`?"""
    if not stored or not path:
        return False
    if normalize_uri(stored) is None:
        return os.path.normpath(os.path.expanduser(stored)) == path
    info = remote_info(path)
    if info is None:
        return False
    u = urlsplit(normalize_uri(stored))
    remote_path = os.path.normpath(unquote(u.path) or "/")
    try:
        port = u.port or 22
    except ValueError:
        port = 22
    user = unquote(u.username or "")
    return ((u.hostname or "").lower() == info["host"].lower() and (not user or user == info["user"])
            and port == info["port"] and remote_path == os.path.normpath(info["remote"]))


# ---------------------------------------------------------------- connect / disconnect

def connect(parent, uri, done):
    """Connect (mount) uri, then call done(local_path, None, new) or done(None, error message, False).
    local_path is the folder under the GVFS mount that corresponds to uri; new is False when the server
    was already connected (by us earlier, or by another program such as Nemo)."""
    f = Gio.File.new_for_uri(uri)
    op = Gtk.MountOperation.new(parent)
    try:
        f.find_enclosing_mount(None)
        already = True
    except GLib.Error:
        already = False

    def finish(path_file):
        path = path_file.get_path()
        if not path:
            done(None, "The server is connected, but no local folder is available for it.\n"
                       "Make sure the gvfs-fuse package is installed.", False)
        else:
            done(path, None, not already)

    def mounted(fobj, res, _data):
        try:
            fobj.mount_enclosing_volume_finish(res)
        except GLib.Error as e:
            if e.matches(Gio.io_error_quark(), Gio.IOErrorEnum.ALREADY_MOUNTED):
                pass
            elif e.matches(Gio.io_error_quark(), Gio.IOErrorEnum.FAILED_HANDLED):
                done(None, "", False)  # the user cancelled the password dialog
                return
            else:
                done(None, e.message, False)
                return
        finish(fobj)

    f.mount_enclosing_volume(Gio.MountMountFlags.NONE, op, None, mounted, None)


def find_mount(info):
    try:
        return Gio.File.new_for_uri(info_uri(info, "/")).find_enclosing_mount(None)
    except GLib.Error:
        return None


def disconnect(parent, info, done):
    """Disconnect the server that info belongs to; done(error message or None)."""
    mount = find_mount(info)
    if mount is None:
        done(None)
        return
    op = Gtk.MountOperation.new(parent)

    def unmounted(m, res, _data):
        try:
            m.unmount_with_operation_finish(res)
            done(None)
        except GLib.Error as e:
            done(e.message)

    mount.unmount_with_operation(Gio.MountUnmountFlags.NONE, op, None, unmounted, None)


def connected_servers():
    """[(label, local root path, info)] for every SFTP server currently connected."""
    result = []
    for m in Gio.VolumeMonitor.get().get_mounts():
        root = m.get_root()
        if root.get_uri_scheme() != "sftp":
            continue
        path = root.get_path()
        info = remote_info(path) if path else None
        if info:
            result.append((m.get_name(), path, info))
    return result


def ssh_terminal_command(info):
    """Shell command that opens an interactive ssh session in the remote folder."""
    argv = ["ssh", "-t"]
    if info["port"] != 22:
        argv += ["-p", str(info["port"])]
    target = f"{info['user']}@{info['host']}" if info["user"] else info["host"]
    remote_cmd = f"cd {shlex.quote(info['remote'])} 2>/dev/null; exec \"$SHELL\" -l"
    return shlex.join(argv + [target, remote_cmd])
