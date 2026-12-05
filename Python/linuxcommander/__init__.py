# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
"""Linux Commander - a dual-pane, keyboard-driven file manager in the spirit of Total Commander."""
import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("Pango", "1.0")

__version__ = "0.2.1"
APP_ID = "io.github.threeeye.LinuxCommander"  # also the Flatpak ID
APP_NAME = "Linux Commander"
REPO = "threeeye/LinuxCommander"  # GitHub owner/name, used by Help → Check for Updates
