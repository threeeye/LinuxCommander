# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
"""Background file operations (copy / move / trash / delete) with a progress window."""
import errno
import os
import shutil
import stat
import threading
import time

from gi.repository import Gdk, Gio, GLib, Gtk, Pango

from . import dialogs
from .utils import display_name, human_size, tree_size, unique_name

CHUNK = 1024 * 1024


class Cancelled(Exception):
    pass


class ProgressDialog(Gtk.Window):
    def __init__(self, parent, title, on_cancel):
        super().__init__(title=title, transient_for=parent, type_hint=Gdk.WindowTypeHint.DIALOG)
        self.set_resizable(False)
        self.set_default_size(540, -1)
        self.set_border_width(12)
        self.set_position(Gtk.WindowPosition.CENTER_ON_PARENT)

        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.add(box)

        def label():
            lbl = Gtk.Label(xalign=0, ellipsize=Pango.EllipsizeMode.MIDDLE, max_width_chars=70)
            box.pack_start(lbl, False, False, 0)
            return lbl

        self.lbl_from = label()
        self.lbl_to = label()
        self.pb_file = Gtk.ProgressBar()
        box.pack_start(self.pb_file, False, False, 0)
        self.pb_total = Gtk.ProgressBar(show_text=True)
        box.pack_start(self.pb_total, False, False, 0)
        self.lbl_stats = label()
        self.lbl_stats.get_style_context().add_class("dim-label")

        btn = Gtk.Button.new_with_mnemonic("_Cancel")
        btn.connect("clicked", lambda *_: on_cancel())
        bb = Gtk.Box()
        bb.pack_end(btn, False, False, 0)
        box.pack_start(bb, False, False, 4)
        self.connect("delete-event", lambda *_: on_cancel() or True)


class FileOperation:
    TITLES = {"copy": "Copying", "move": "Moving", "trash": "Moving to Trash", "delete": "Deleting"}

    def __init__(self, win, kind, sources, dest=None, on_done=None):
        self.win = win
        self.kind = kind
        self.sources = list(sources)
        self.dest = dest
        self.on_done = on_done
        self.cancel_ev = threading.Event()
        self.cancelled = False
        self.policy = None
        self.errors = []
        self.trash_failed = []
        self.total_bytes = self.done_bytes = 0
        self.total_items, self.done_items = len(self.sources), 0
        self.cur_src = self.cur_dst = ""
        self.cur_size = self.cur_done = 0
        self.phase = "Preparing…"
        self.finished = False
        self.started = 0.0
        self.dialog = None

    # ------------------------------------------------------------ control

    def start(self):
        self.started = time.monotonic()
        self.dialog = ProgressDialog(self.win, self.TITLES[self.kind], self.cancel)
        threading.Thread(target=self._run, daemon=True).start()
        GLib.timeout_add(150, self._tick)

    def cancel(self):
        self.cancel_ev.set()

    def _check(self):
        if self.cancel_ev.is_set():
            raise Cancelled()

    def _tick(self):
        if self.finished:
            return False
        elapsed = time.monotonic() - self.started
        d = self.dialog
        if not d.get_visible() and elapsed > 0.4:
            d.show_all()
        d.lbl_from.set_text(f"From: {display_name(self.cur_src)}" if self.cur_src else self.phase)
        d.lbl_to.set_text(f"To:     {display_name(self.cur_dst)}" if self.cur_dst else "")
        if self.kind in ("copy", "move"):
            d.pb_file.set_fraction(self.cur_done / self.cur_size if self.cur_size else 0)
            if self.total_bytes:
                frac = self.done_bytes / self.total_bytes
            else:
                frac = self.done_items / max(1, self.total_items)
            speed = self.done_bytes / elapsed if elapsed > 0 else 0
            d.lbl_stats.set_text(f"{human_size(self.done_bytes)} of {human_size(self.total_bytes)}"
                                 f"   •   {human_size(speed)}/s")
        else:
            frac = self.done_items / max(1, self.total_items)
            d.pb_file.set_fraction(0)
            d.lbl_stats.set_text(f"{self.done_items} of {self.total_items} items")
        frac = min(1.0, frac)
        d.pb_total.set_fraction(frac)
        d.pb_total.set_text(f"{int(frac * 100)} %")
        return True

    def _run(self):
        try:
            if self.kind in ("copy", "move"):
                self._copy_move()
            elif self.kind == "trash":
                self._trash()
            else:
                self._delete()
        except Cancelled:
            self.cancelled = True
        except Exception as e:  # keep the UI alive whatever happens
            self.errors.append(str(e))
        finally:
            GLib.idle_add(self._finish)

    def _finish(self):
        self.finished = True
        self.dialog.destroy()
        if self.errors:
            shown = "\n".join(self.errors[:15])
            if len(self.errors) > 15:
                shown += f"\n… and {len(self.errors) - 15} more"
            dialogs.error(self.win, f"{self.TITLES[self.kind]} finished with {len(self.errors)} error(s)", shown)
        if self.trash_failed and not self.cancelled:
            n = len(self.trash_failed)
            if dialogs.confirm(self.win, "Trash not available",
                               f"{n} item(s) could not be moved to the Trash.",
                               "_Delete Permanently",
                               "The file system probably has no Trash (e.g. a USB stick or network share). "
                               "Delete them permanently instead?"):
                FileOperation(self.win, "delete", self.trash_failed, on_done=self.on_done).start()
                return False
        if self.on_done:
            self.on_done()
        return False

    # ------------------------------------------------------------ helpers

    def _err(self, path, e):
        msg = e.strerror if isinstance(e, OSError) and e.strerror else str(e)
        self.errors.append(f"{display_name(path)}: {msg}")

    @staticmethod
    def _same_dev(src, target_dir):
        try:
            return os.lstat(src).st_dev == os.stat(target_dir).st_dev
        except OSError:
            return False

    def _resolve(self, src, dst):
        p = self.policy
        if p == "overwrite_all":
            return "overwrite"
        if p == "skip_all":
            return "skip"
        if p == "rename_all":
            return "rename"
        if p == "older":
            try:
                return "overwrite" if os.stat(src).st_mtime > os.stat(dst).st_mtime else "skip"
            except OSError:
                return "overwrite"
        ev, box = threading.Event(), {}

        def ask():
            box["r"] = dialogs.conflict_dialog(self.win, src, dst)
            ev.set()
            return False

        GLib.idle_add(ask)
        ev.wait()
        r = box["r"]
        if r == "cancel":
            self.cancel_ev.set()
            raise Cancelled()
        if r in ("overwrite_all", "skip_all", "rename_all", "older"):
            self.policy = r
            return self._resolve(src, dst)
        return r

    # ------------------------------------------------------------ copy / move

    def _copy_move(self):
        move = self.kind == "move"
        dest = self.dest
        if os.path.isdir(dest):
            pairs = [(s, os.path.join(dest, os.path.basename(s))) for s in self.sources]
        elif len(self.sources) == 1 and not dest.endswith(os.sep):
            parent = os.path.dirname(dest.rstrip(os.sep)) or "/"
            if not os.path.isdir(parent):
                raise OSError(errno.ENOENT, f"Target folder does not exist: {parent}")
            pairs = [(self.sources[0], dest)]
        else:
            if os.path.lexists(dest):
                raise OSError(errno.ENOTDIR, f"Target is not a folder: {dest}")
            os.makedirs(dest)
            pairs = [(s, os.path.join(dest, os.path.basename(s))) for s in self.sources]

        self.phase = "Scanning…"
        for s, t in pairs:
            self._check()
            if move and self._same_dev(s, os.path.dirname(t)):
                continue  # will be a fast rename
            self.total_bytes += tree_size(s, self.cancel_ev)[0]

        for s, t in pairs:
            self._check()
            s_real = os.path.realpath(s)
            t_real = os.path.join(os.path.realpath(os.path.dirname(t)), os.path.basename(t))
            if s_real == t_real:
                if move:
                    self.done_items += 1
                    continue
                t = unique_name(t)  # copy into the same folder -> "name (copy)"
            elif os.path.isdir(s) and not os.path.islink(s) and (t_real + "/").startswith(s_real + "/"):
                self.errors.append(f"{display_name(s)}: cannot copy a folder into itself")
                continue
            self._transfer(s, t, move)
            self.done_items += 1

    def _transfer(self, s, t, move):
        """Copy or move s to t. Returns True if everything below s was transferred."""
        self._check()
        self.cur_src, self.cur_dst = s, t
        try:
            st = os.lstat(s)
        except OSError as e:
            self._err(s, e)
            return False
        is_link = stat.S_ISLNK(st.st_mode)
        is_dir = stat.S_ISDIR(st.st_mode)
        same_dev = move and self._same_dev(s, os.path.dirname(t))
        try:
            if same_dev and not os.path.lexists(t):
                try:
                    os.rename(s, t)
                    return True
                except OSError as e:
                    if e.errno != errno.EXDEV:
                        raise
                    same_dev = False

            if is_dir:
                if os.path.lexists(t):
                    if os.path.islink(t) or not os.path.isdir(t):
                        raise OSError(errno.EEXIST, "a file with this name already exists in the target")
                else:
                    os.mkdir(t)
                with os.scandir(s) as it:
                    names = sorted(e.name for e in it)
                ok = True
                for n in names:
                    ok = self._transfer(os.path.join(s, n), os.path.join(t, n), move) and ok
                try:
                    shutil.copystat(s, t)
                except OSError:
                    pass
                if move and ok:
                    os.rmdir(s)
                return ok

            if os.path.lexists(t):
                if os.path.isdir(t) and not os.path.islink(t):
                    raise OSError(errno.EISDIR, "a folder with this name already exists in the target")
                action = self._resolve(s, t)
                if action == "skip":
                    if not same_dev and not is_link:
                        self.done_bytes += st.st_size
                    return False
                if action == "rename":
                    t = unique_name(t)
                    self.cur_dst = t

            if same_dev:
                os.replace(s, t)
                return True
            if is_link:
                if os.path.lexists(t):
                    os.remove(t)
                os.symlink(os.readlink(s), t)
            elif stat.S_ISREG(st.st_mode):
                self._copy_file(s, t, st.st_size)
            else:
                raise OSError(errno.EPERM, "special file (device/fifo/socket) skipped")
            if move:
                os.remove(s)
            return True
        except Cancelled:
            raise
        except OSError as e:
            self._err(s, e)
            return False

    def _copy_file(self, s, t, size):
        self.cur_size, self.cur_done = size, 0
        if os.path.islink(t):
            os.remove(t)  # never write through a symlink at the target
        try:
            with open(s, "rb") as fi, open(t, "wb") as fo:
                while True:
                    if self.cancel_ev.is_set():
                        raise Cancelled()
                    buf = fi.read(CHUNK)
                    if not buf:
                        break
                    fo.write(buf)
                    self.cur_done += len(buf)
                    self.done_bytes += len(buf)
        except BaseException:
            try:
                os.remove(t)
            except OSError:
                pass
            raise
        try:
            shutil.copystat(s, t)
        except OSError:
            pass

    # ------------------------------------------------------------ delete

    def _trash(self):
        for s in self.sources:
            self._check()
            self.cur_src = s
            try:
                Gio.File.new_for_path(s).trash(None)
            except GLib.Error:
                self.trash_failed.append(s)
            self.done_items += 1

    def _delete(self):
        for s in self.sources:
            self._check()
            self.cur_src = s
            try:
                if os.path.isdir(s) and not os.path.islink(s):
                    shutil.rmtree(s)
                else:
                    os.remove(s)
            except OSError as e:
                self._err(s, e)
            self.done_items += 1
