# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
"""Help → Check for Updates.

Two cases:
- Running from a git checkout (the usual install: clone + ./install.sh): fetch from GitHub, list the new
  commits, and update in place with a fast-forward `git pull`.
- Any other copy (e.g. a downloaded zip): compare __version__ with the latest GitHub release and offer
  to open its download page.
Nothing personal is sent; GitHub only sees an ordinary anonymous request.
"""
import json
import os
import re
import subprocess
import threading
import urllib.error
import urllib.request

from gi.repository import GLib, Gtk, Pango

from . import APP_ID, APP_NAME, REPO, __version__
from .utils import IN_FLATPAK

SRC_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RELEASES_API = f"https://api.github.com/repos/{REPO}/releases/latest"
RELEASES_PAGE = f"https://github.com/{REPO}/releases"
TIMEOUT = 20


def _git(*args, timeout=TIMEOUT):
    env = dict(os.environ, GIT_TERMINAL_PROMPT="0", LC_ALL="C")
    return subprocess.run(["git", "-C", SRC_DIR, *args], capture_output=True, text=True, timeout=timeout,
                          env=env, stdin=subprocess.DEVNULL)


def is_git_checkout():
    if IN_FLATPAK:
        return False
    # The checkout root is the source folder or its parent (the repo keeps the app in Python/).
    if not any(os.path.exists(os.path.join(d, ".git")) for d in (SRC_DIR, os.path.dirname(SRC_DIR))):
        return False
    try:
        return _git("rev-parse", "--is-inside-work-tree", timeout=5).stdout.strip() == "true"
    except (OSError, subprocess.SubprocessError):
        return False


def version_string():
    """'0.2.0' or, from a git checkout, '0.2.0 (a6cec27)'."""
    if is_git_checkout():
        try:
            h = _git("rev-parse", "--short", "HEAD", timeout=5).stdout.strip()
            if h:
                return f"{__version__} ({h})"
        except (OSError, subprocess.SubprocessError):
            pass
    return __version__


def _vtuple(v):
    return tuple(int(x) for x in re.findall(r"\d+", v)[:3]) or (0,)


def check():
    """Blocking. Returns a dict:
    {"mode": "git", "behind": n, "commits": [...], "branch": b, "dirty": bool, "diverged": bool}
    {"mode": "release", "latest": "1.2.0", "newer": bool, "url": ..., "notes": ...}
    {"error": message}"""
    if is_git_checkout():
        try:
            branch = _git("rev-parse", "--abbrev-ref", "HEAD", timeout=5).stdout.strip()
            upstream = _git("rev-parse", "--abbrev-ref", "@{upstream}", timeout=5).stdout.strip()
            if not upstream:
                return {"error": f"The branch “{branch}” isn't connected to GitHub (no upstream branch)."}
            remote = upstream.split("/", 1)[0]
            r = _git("fetch", "--quiet", remote)
            if r.returncode != 0:
                return {"error": "Could not reach GitHub:\n" + (r.stderr.strip() or "git fetch failed")}
            log = _git("log", "--format=%h  %s", f"HEAD..{upstream}").stdout.strip().splitlines()
            ahead = _git("rev-list", "--count", f"{upstream}..HEAD").stdout.strip()
            dirty = bool(_git("status", "--porcelain", "--untracked-files=no").stdout.strip())
            return {"mode": "git", "behind": len(log), "commits": log, "branch": branch,
                    "upstream": upstream, "dirty": dirty, "diverged": bool(log) and ahead not in ("", "0")}
        except (OSError, subprocess.SubprocessError) as e:
            return {"error": f"git failed: {e}"}
    try:
        req = urllib.request.Request(RELEASES_API, headers={"Accept": "application/vnd.github+json",
                                                            "User-Agent": f"LinuxCommander/{__version__}"})
        with urllib.request.urlopen(req, timeout=TIMEOUT) as resp:
            data = json.load(resp)
    except urllib.error.HTTPError as e:
        if e.code == 404:
            return {"mode": "release", "latest": None, "newer": False, "url": RELEASES_PAGE, "notes": ""}
        return {"error": f"GitHub answered: {e.code} {e.reason}"}
    except (OSError, ValueError) as e:
        return {"error": f"Could not reach GitHub: {getattr(e, 'reason', e)}"}
    latest = str(data.get("tag_name") or "").lstrip("vV")
    return {"mode": "release", "latest": latest, "newer": _vtuple(latest) > _vtuple(__version__),
            "url": data.get("html_url") or RELEASES_PAGE, "notes": data.get("body") or ""}


def pull():
    """Fast-forward to the upstream branch. Returns None or an error message."""
    try:
        r = _git("pull", "--ff-only", "--quiet", timeout=60)
    except (OSError, subprocess.SubprocessError) as e:
        return str(e)
    return None if r.returncode == 0 else (r.stderr.strip() or "git pull failed")


# ---------------------------------------------------------------- UI

class UpdateDialog(Gtk.Dialog):
    RESP_UPDATE, RESP_OPEN, RESP_RESTART = 1, 2, 3

    def __init__(self, win):
        super().__init__(title="Check for Updates", transient_for=win, modal=True)
        self.win = win
        self.result = None
        self.set_default_size(520, -1)
        area = self.get_content_area()
        area.set_border_width(14)
        area.set_spacing(10)
        top = Gtk.Box(spacing=12)
        self.spinner = Gtk.Spinner(active=True)
        top.pack_start(self.spinner, False, False, 0)
        self.title = Gtk.Label(xalign=0, wrap=True)
        self.title.set_markup("<b>Checking GitHub for updates…</b>")
        top.pack_start(self.title, True, True, 0)
        area.pack_start(top, False, False, 0)
        self.detail = Gtk.Label(xalign=0, wrap=True, max_width_chars=70, selectable=True)
        area.pack_start(self.detail, False, False, 0)
        self.listing = Gtk.TextView(editable=False, cursor_visible=False, monospace=True,
                                    wrap_mode=Gtk.WrapMode.WORD_CHAR, left_margin=6, top_margin=4)
        self.list_sw = Gtk.ScrolledWindow(shadow_type=Gtk.ShadowType.IN, min_content_height=140,
                                          max_content_height=280, propagate_natural_height=True)
        self.list_sw.add(self.listing)
        self.list_sw.set_no_show_all(True)
        area.pack_start(self.list_sw, True, True, 0)
        self.close_btn = self.add_button("_Close", Gtk.ResponseType.CLOSE)
        self.connect("response", self._on_response)
        self.show_all()
        self._run_bg(check, self._show_result)

    def _run_bg(self, fn, then):
        def work():
            res = fn()
            GLib.idle_add(lambda: then(res) and False)
        threading.Thread(target=work, daemon=True).start()

    def _set(self, title, detail="", lines=None):
        self.spinner.stop()
        self.spinner.hide()
        self.title.set_markup(f"<b>{GLib.markup_escape_text(title)}</b>")
        self.detail.set_text(detail)
        self.detail.set_visible(bool(detail))
        if lines:
            self.listing.get_buffer().set_text("\n".join(lines))
            self.list_sw.set_no_show_all(False)
            self.list_sw.show_all()
        else:
            self.list_sw.hide()

    def _show_result(self, res):
        if self.get_window() is None:
            return  # closed while checking
        self.result = res
        here = f"You have version {version_string()}."
        if "error" in res:
            self._set("Couldn't check for updates", res["error"])
        elif res["mode"] == "git":
            n = res["behind"]
            if n == 0:
                self._set(f"{APP_NAME} is up to date.", here)
            elif res["diverged"]:
                self._set(f"{n} new change{'s' * (n != 1)} on GitHub",
                          here + " This copy also has local commits that aren't on GitHub, so it can't be "
                          "updated automatically. Run “git pull” in the program folder:\n" + SRC_DIR,
                          res["commits"])
            elif res["dirty"]:
                self._set(f"{n} new change{'s' * (n != 1)} on GitHub",
                          here + " Files in the program folder were changed locally, so it can't be updated "
                          "automatically. Commit or undo those changes first:\n" + SRC_DIR, res["commits"])
            else:
                self._set(f"An update is available: {n} new change{'s' * (n != 1)}", here, res["commits"])
                self.add_button("_Update Now", self.RESP_UPDATE).get_style_context().add_class("suggested-action")
        elif res["latest"] is None:
            self._set("No releases published yet.", here + f" See {RELEASES_PAGE}")
        elif res["newer"] and IN_FLATPAK:
            self._set(f"Version {res['latest']} is available.",
                      here + " Install it with Update Manager or Software Manager, or run:\n"
                      f"flatpak update {APP_ID}", res["notes"].splitlines()[:40] if res["notes"] else None)
        elif res["newer"]:
            self._set(f"Version {res['latest']} is available.", here,
                      res["notes"].splitlines()[:40] if res["notes"] else None)
            self.add_button("_Open Download Page", self.RESP_OPEN).get_style_context().add_class("suggested-action")
        else:
            self._set(f"{APP_NAME} is up to date.", here + f" The latest release is {res['latest']}.")

    def _on_response(self, _d, resp):
        if resp == self.RESP_UPDATE:
            self.stop_emission_by_name("response")
            for b in self.get_action_area().get_children():
                b.set_sensitive(False)
            self.spinner.show()
            self.spinner.start()
            self.title.set_markup("<b>Updating…</b>")
            self._run_bg(pull, self._pulled)
        elif resp == self.RESP_OPEN:
            self.stop_emission_by_name("response")
            Gtk.show_uri_on_window(self.win, self.result["url"], Gtk.get_current_event_time())
        elif resp == self.RESP_RESTART:
            self.destroy()
            self.win.restart()
        else:
            self.destroy()

    def _pulled(self, error):
        if self.get_window() is None:
            return
        for b in self.get_action_area().get_children():
            if b is not self.close_btn:
                b.destroy()
        self.close_btn.set_sensitive(True)
        if error:
            self._set("The update failed", error)
            return
        self._set("Updated.", f"Now at {version_string()}. Restart {APP_NAME} to use the new version.")
        self.add_button("_Restart Now", self.RESP_RESTART).get_style_context().add_class("suggested-action")
