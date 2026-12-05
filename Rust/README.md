# Linux Commander (Rust)

A native, dual-pane, keyboard-driven file manager for Linux, inspired by Total Commander.
This is the Rust rewrite, built with GTK 4 ([gtk4-rs](https://gtk-rs.org)). It has the same features and keys as
the Python version in `../Python` and reads the same settings file.

## Build and run

Needs the Rust toolchain ([rustup](https://rustup.rs)) and the GTK 4 / GtkSourceView 5 development files:

```bash
sudo apt install libgtk-4-dev libgtksourceview-5-dev
cargo run --release        # build and start
./install.sh               # optional: build, then add it to the Cinnamon menu and ~/.local/bin
```

`install.sh` replaces the Python version's launcher and menu entry (same name); `../Python/install.sh` switches
back. Both versions use the same application ID, so only one of them can run at a time: if one is already open,
starting the other just brings the open one to the front.

Settings are stored in `~/.config/linuxcommander/config.json` (owner-only, 600), in the same format as the
Python version: tabs, sort order, window size, colors, hotlist, saved SSH sites and command history.

## Features

Everything from the Python version:

- Two panels with tabs, path bar, drive/mount menu (mounts USB drives), free space, back/forward history
- Columns Name, Ext, Size, Date, Attr; click a header to sort (folders first, natural order)
- Total Commander marking (Insert, Space, Num + / − / *, Shift+arrows, Ctrl/Shift+click), marked files in red
- Background copy/move with progress, speed, cancel and Overwrite / Skip / Older / Auto-rename choices
- Trash (F8) and permanent delete (Shift+F8); falls back to permanent delete where there is no Trash
- F3 viewer with syntax highlighting (GtkSourceView, Xed's color scheme), language detection from the name,
  type, `#!` line, modelines or content; hex mode (H), wrap (W), line numbers (L) and images
- Preferences: list colors, filled or **frame** cursor (dashed in the inactive panel), color themes including
  **Standard** (classic Total Commander blue), right-button selecting, rename by clicking, quick search modes,
  folder menu sections, hotlist editor, SSH options
- Folder menu (double-click the path bar), directory hotlist (Ctrl+D) with Nemo bookmarks
- Inline rename (F2 / Shift+F6 / slow click), quick search (Ctrl+F or letters), command line
- SSH / SFTP connections through GVFS with a site manager (Ctrl+N), `~/.ssh/config` hosts, reconnect from the
  hotlist, F9 opens an SSH session in the remote folder, servers disconnect on close
- Minimize to the system tray (StatusNotifierItem)
- Help → Check for Updates: from a git clone it pulls the changes, rebuilds with cargo and restarts

The Menu key (or Shift+F10) opens the context menu for the file under the cursor.

**Memory:** the window is drawn in software by default, so GTK 4 doesn't load the graphics drivers
(about 55 MB instead of about 155 MB). Preferences → Behavior → *Use the graphics card* switches GPU drawing
back on (after a restart). Programs started from Linux Commander are not affected.

The keyboard shortcuts are listed under Help → Keyboard Shortcuts (F1) and in `../Python/README.md`.

## Code layout

```
src/
  main.rs      application entry point
  window.rs    main window, menus, keyboard handling, actions, tray behavior, shutdown
  panel.rs     one file panel (listing, sorting, marking, mouse, quick search, inline rename, drive menu)
  fileops.rs   threaded copy / move / trash / delete with progress and conflict handling
  viewer.rs    F3 viewer
  remote.rs    SSH/SFTP connections through GVFS
  sites.rs     SSH/SFTP site manager
  prefs.rs     Preferences window and the list colors (CSS)
  popmenu.rs   drive / hotlist / folder menus
  dialogs.rs   small dialogs
  updates.rs   Help → Check for Updates
  tray.rs      system tray icon
  config.rs    JSON settings
  util.rs      helpers (sizes, natural sort, icons, mounts, terminal detection)
data/icons/    application icon
```

## License

Copyright (C) 2026 threeeye

Linux Commander is free software: you can redistribute it and/or modify it under the terms of the GNU General
Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option)
any later version. It is distributed WITHOUT ANY WARRANTY. See [LICENSE](../LICENSE) for details.
