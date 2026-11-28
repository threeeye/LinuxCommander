# LinuxCommander

A native, dual-pane, keyboard-driven file manager for Linux, inspired by Total Commander.
It's built with Python 3 and GTK 3 (PyGObject).

## Run

```bash
./linux-commander          # from the source folder
./install.sh               # optional: adds it to the Cinnamon menu and ~/.local/bin
```

Settings are stored in `~/.config/linuxcommander/config.json`: open tabs, sort order, window size, hotlist and command history.

### Flatpak

```bash
flatpak/build.sh            # build and install for your user (needs org.flatpak.Builder and org.gnome.Sdk//51)
flatpak/build.sh --bundle   # also writes linux-commander.flatpak, a single file to share
flatpak run io.github.threeeye.LinuxCommander
```

The Flatpak works on any distro. The terminal, command line, editor and ssh run on the real system through
`flatpak-spawn --host`, so they behave as in the native version. Its settings are kept separately in
`~/.var/app/io.github.threeeye.LinuxCommander/`.

## Features

- Two panels, each with tabs, a path bar, a drive/mount menu (it can mount USB drives) and free-space info
- Columns: Name, Ext, Size, Date, Attr. Click a header to sort. Folders are listed first and names sort naturally.
- TC-style marking. Marked files show in red, and every operation acts on the marked files, or on the cursor item if none are marked.
- Background copy/move with progress, speed and cancel. When a file already exists you can choose Overwrite / Skip / Older / Auto-rename (for one file or all).
- Delete moves files to the Trash. Shift+Del / Shift+F8 deletes them permanently.
- Built-in F3 viewer with syntax highlighting (GtkSourceView, using your Xed color scheme). It recognizes the
  language from the file name, the file type, the `#!` line, vim/emacs modelines or the content, so scripts
  without an extension are highlighted too. It also has hex mode (H), word wrap (W), line numbers (L) and shows images.
- View → Preferences sets the file list colors: background, text, focused file (cursor) and marked files.
  Untick a color to follow the theme again. Cursor style can be a filled row, or **frame only** like Total
  Commander (a solid frame in the active panel, dashed in the inactive one).
- Double-click the path bar for a folder menu with parent folders, recent folders, the hotlist and bookmarks.
  You can hide each section under Preferences → Folder Menu. A check mark shows the folder the panel is in.
- Hotlist entries show the folder name by default. Right-click an entry in the menu, or use
  Preferences → Hotlist, to give it your own name, change its folder, reorder it or remove it.
- Minimize to the system tray (Preferences → Behavior). The tray icon can show only while minimized, or always.
  Click it to show or hide the window; right-click it for Quit.
- Color themes (Preferences → Appearance → Theme). Built in: System and **Standard** (classic Total Commander blue:
  navy background, white text, green marked files and a green cursor frame). "Save as Theme…" saves your own.
- Preferences → Behavior, Total Commander style:
  - *Right mouse button selects*: right-click marks a file, right-drag marks every row you pass over, and holding the button for about 0.8 s opens the context menu.
  - *Rename by clicking*: a slow click on the focused file's name renames it in place (F2 and Shift+F6 do too).
  - *Select only the file name when renaming*: the extension is not selected.
  - *Num + / Num − also select folders*. Num * always inverts both files and folders.
  - *Quick search*: Off, Ctrl+Alt+letters, Alt+letters or letters only. Ctrl+F opens it too, ↑/↓ jump between matches and wildcards work.
- Command line: typing in the file list goes there, and commands run in the active folder
- Directory hotlist (Ctrl+D), which also lists your Nemo/GTK bookmarks. Back/forward history per tab.
- Panels refresh automatically when a folder changes on disk
- **SSH / SFTP connections** (Net → Connect to Server, Ctrl+N), like WinSCP. A site manager saves your servers
  (host, port, user, start folder), and hosts from `~/.ssh/config` are listed automatically. Keys, ssh-agent and
  `~/.ssh/config` are used as-is. Passwords are asked for by the system dialog, which can keep them in the keyring.
  Linux Commander itself never stores them. A connected server works like any other folder: copy/move between
  local and remote, view, edit and rename. The path bar shows `sftp://user@host/folder`, and you can type such an
  address there (or `ssh://…`) to connect. F9 opens an SSH session in the same remote folder. Remote folders can go in
  the hotlist, and opening one later reconnects automatically. Servers are also listed in the drive menu (connect or
  disconnect). Closing Linux Commander disconnects the servers it connected; Nemo's connections are left open.
  Preferences → Connections can turn that off and can hide the `~/.ssh/config` hosts. Uses GVFS, the same SFTP
  backend as Nemo's "Connect to Server".

- Help → Check for Updates. When running from a git clone (the normal install), it lists the new changes on
  GitHub, and *Update Now* updates in place (`git pull --ff-only`) and restarts. Other copies are compared with the
  latest GitHub release, with a link to its download page.

## Keyboard

| Key | Action |
|---|---|
| Tab | Switch panel |
| Enter / Backspace | Open / go to the parent folder |
| F3 / F4 | View / edit (uses your default text editor, e.g. Xed) |
| Shift+F4 | New file |
| F5 / F6 | Copy / move to the other panel |
| Shift+F6 or F2 | Rename |
| F7 | New folder |
| F8 or Del | Move to Trash |
| Shift+F8 or Shift+Del | Delete permanently |
| F9 | Terminal in the current folder (on a server: SSH session there) |
| Ctrl+N / Ctrl+Shift+N | Connect to an SSH/SFTP server / disconnect |
| Insert / Space | Mark (Space on a folder calculates its size) |
| Right Alt+Right Shift+Enter | Calculate the size of every folder shown in the active panel |
| Middle click on a tab | Close that tab |
| Shift+↑/↓ | Mark while moving |
| Num + / Num − / Num * | Mark group / unmark group / invert |
| Ctrl+A / Ctrl+Shift+A | Mark all / unmark all |
| Ctrl+T / Ctrl+W / Ctrl+Tab | New tab / close tab / next tab |
| Ctrl+U | Swap panels |
| Alt+= | Make the other panel show the same folder |
| Ctrl+← / Ctrl+→ | Open the folder under the cursor in the left / right panel |
| Alt+← / Alt+→ | Back / forward |
| Ctrl+D | Directory hotlist |
| Alt+F1 / Alt+F2 | Drive menu for the left / right panel |
| Ctrl+H | Show or hide hidden files |
| Ctrl+R | Refresh |
| Ctrl+L | Edit the path |
| Ctrl+F | Quick search in the list |
| Ctrl+F3..F6 | Sort by name / ext / date / size |
| Ctrl+Enter / Ctrl+P | Put the file name / path on the command line |
| Shift+Enter (command line) | Run the command in a terminal |
| Ctrl+Q | Quit |

Cinnamon may reserve some keys for itself (Alt+F1, Alt+F2, Ctrl+Alt+…). You can change those in
*System Settings → Keyboard → Shortcuts*, or use the drive button above each panel instead.

## Code layout

```
linuxcommander/
  app.py       Gtk.Application entry point
  window.py    main window, menus, keyboard handling, actions
  panel.py     one file panel (listing, sorting, marking, drive menu, watching)
  fileops.py   threaded copy / move / trash / delete with progress and conflict handling
  viewer.py    F3 viewer
  remote.py    SSH/SFTP connections through GVFS
  sites.py     SSH/SFTP site manager dialog
  dialogs.py   small modal dialogs
  utils.py     helpers (sizes, icons, mounts, terminal detection)
  config.py    JSON settings
  updates.py   Help → Check for Updates
flatpak/       Flatpak recipe, desktop entry, AppStream metadata and build script
```

## Ideas for next steps

Archive browsing (zip/tar as folders), multi-rename tool (Ctrl+M), find files (Alt+F7),
folder compare/sync, drag & drop between panels and to other apps, file clipboard that works with Nemo,
custom columns and color rules, a configurable button bar.

## License

Copyright (C) 2026 threeeye

Linux Commander is free software: you can redistribute it and/or modify it under the terms of the GNU General
Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option)
any later version. It is distributed WITHOUT ANY WARRANTY. See [LICENSE](LICENSE) for details.
