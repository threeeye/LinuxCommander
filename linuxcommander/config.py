# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
"""Persistent settings stored as JSON in ~/.config/linuxcommander/config.json."""
import copy
import json
import os

HOME = os.path.expanduser("~")
CONFIG_DIR = os.path.join(os.environ.get("XDG_CONFIG_HOME") or os.path.join(HOME, ".config"), "linuxcommander")
CONFIG_FILE = os.path.join(CONFIG_DIR, "config.json")

DEFAULTS = {
    "tabs": [[{"path": HOME}], [{"path": HOME}]],
    "current_tab": [0, 0],
    "active_side": 0,
    "show_hidden": False,
    "window_size": [1200, 760],
    "maximized": False,
    "pane_ratio": 0.5,
    "hotlist": [],
    "cmd_history": [],
    # File list colors; a missing/None entry means "use the GTK theme's color".
    # Keys: bg, fg, cursor_bg, cursor_fg, cursor_frame, marked_fg
    "colors": {},
    "cursor_style": "filled",  # "filled" (theme) or "frame" (outline only, like Total Commander)
    "minimize_to_tray": False,
    "tray_always": False,  # True: tray icon always visible; False: only while minimized
    "right_click_selects": False,  # TC/Norton style: right button marks, drag marks more, hold for menu
    "click_rename": True,  # slow click on the focused file's name renames it in place
    "rename_select_stem": True,  # when renaming, pre-select only the name, not the extension
    "mark_group_dirs": False,  # Num + / Num - also (un)mark folders
    "quick_search": "ctrl_alt",  # "off" | "ctrl_alt" | "alt" | "letters"
    "themes": {},  # user color themes: name -> {"colors": {...}, "cursor_style": ...}
    # Sections of the folder menu (double-click on the path bar) / hotlist menu
    "menu_show_parents": True,
    "menu_show_recent": True,
    "menu_show_bookmarks": True,
    # Saved SSH/SFTP sites: {"name", "host", "port", "user", "path"}. Passwords are never stored here.
    "sites": [],
    "show_ssh_config_hosts": True,  # list ~/.ssh/config hosts in Connect to Server and the drive menu
    "disconnect_on_exit": True,  # disconnect servers this app connected when it closes
}


def load():
    cfg = copy.deepcopy(DEFAULTS)
    try:
        with open(CONFIG_FILE, encoding="utf-8") as f:
            data = json.load(f)
        if isinstance(data, dict):
            for key, value in data.items():
                if key in DEFAULTS and type(value) is type(DEFAULTS[key]):
                    cfg[key] = value
    except (OSError, ValueError):
        pass
    # sanity checks
    tabs = cfg["tabs"]
    if len(tabs) != 2 or not all(isinstance(t, list) and t for t in tabs):
        cfg["tabs"] = copy.deepcopy(DEFAULTS["tabs"])
    if cfg["active_side"] not in (0, 1):
        cfg["active_side"] = 0
    if cfg["cursor_style"] not in ("filled", "frame"):
        cfg["cursor_style"] = "filled"
    if cfg["quick_search"] not in ("off", "ctrl_alt", "alt", "letters"):
        cfg["quick_search"] = "ctrl_alt"
    # Hotlist entries are {"name": custom name or "", "path": folder}; older versions stored plain paths.
    hotlist = []
    for entry in cfg["hotlist"]:
        if isinstance(entry, str):
            hotlist.append({"name": "", "path": entry})
        elif isinstance(entry, dict) and isinstance(entry.get("path"), str):
            hotlist.append({"name": str(entry.get("name") or ""), "path": entry["path"]})
    cfg["hotlist"] = hotlist
    sites = []
    for s in cfg["sites"]:
        if isinstance(s, dict) and isinstance(s.get("host"), str) and s["host"].strip():
            try:
                port = int(s.get("port") or 22)
            except (TypeError, ValueError):
                port = 22
            sites.append({"name": str(s.get("name") or ""), "host": s["host"].strip(),
                          "port": port if 0 < port < 65536 else 22,
                          "user": str(s.get("user") or ""), "path": str(s.get("path") or "")})
    cfg["sites"] = sites
    return cfg


def save(cfg):
    try:
        os.makedirs(CONFIG_DIR, exist_ok=True)
        tmp = CONFIG_FILE + ".tmp"
        # owner-only (600): the file lists servers, user names and folders
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        os.fchmod(fd, 0o600)  # also if a stale .tmp with other permissions was left behind
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump(cfg, f, indent=2)
        os.replace(tmp, CONFIG_FILE)
    except OSError as e:
        print(f"linuxcommander: could not save config: {e}")
