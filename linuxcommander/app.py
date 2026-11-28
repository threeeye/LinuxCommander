"""Gtk.Application entry point."""
import sys

from gi.repository import GLib, Gtk

from . import APP_ID, APP_NAME
from .window import MainWindow


class App(Gtk.Application):
    def __init__(self):
        super().__init__(application_id=APP_ID)
        self.window = None

    def do_activate(self):
        if self.window is None:
            self.window = MainWindow(self)
        self.window.present()


def main(argv=None):
    GLib.set_prgname("linux-commander")
    GLib.set_application_name(APP_NAME)
    return App().run(argv if argv is not None else sys.argv)
