# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
"""System tray icon. Uses XApp.StatusIcon (Linux Mint / Cinnamon native), else the legacy Gtk.StatusIcon."""
import warnings

import gi
from gi.repository import Gtk

try:
    gi.require_version("XApp", "1.0")
    from gi.repository import XApp
except (ValueError, ImportError):
    XApp = None


class TrayIcon:
    def __init__(self, icon, tooltip, on_activate, menu):
        """icon: icon name or absolute file path; on_activate(): left click; menu: Gtk.Menu for right click."""
        self.menu = menu
        if XApp is not None:
            self.icon = XApp.StatusIcon()
            self.icon.set_icon_name(icon)
            self.icon.set_tooltip_text(tooltip)
            self.icon.set_secondary_menu(menu)
            self.icon.connect("activate", lambda *_: on_activate())
        else:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore", DeprecationWarning)
                if "/" in icon:
                    self.icon = Gtk.StatusIcon.new_from_file(icon)
                else:
                    self.icon = Gtk.StatusIcon.new_from_icon_name(icon)
            self.icon.set_tooltip_text(tooltip)
            self.icon.connect("activate", lambda *_: on_activate())
            self.icon.connect("popup-menu", lambda _i, button, time:
                              menu.popup(None, None, None, None, button, time))
        menu.show_all()
        self.set_visible(True)

    def set_visible(self, visible):
        self.icon.set_visible(visible)
