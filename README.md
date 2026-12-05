# Linux Commander

A native, dual-pane, keyboard-driven file manager for Linux, inspired by Total Commander.

There are two versions with the same features and keys. Both use the same settings file
(`~/.config/linuxcommander/config.json`):

| Folder | Version | Notes |
|---|---|---|
| [Python/](Python/README.md) | Python 3 + GTK 3 (PyGObject) | The released version (v0.2.x); runs without building |
| [Rust/](Rust/README.md) | Rust + GTK 4 (gtk4-rs) | The rewrite (v0.3.0); build it with cargo |

## Install

```bash
git clone https://github.com/threeeye/LinuxCommander.git
cd LinuxCommander
Python/install.sh      # the Python version, or:
Rust/install.sh        # build and install the Rust version (needs rustup, libgtk-4-dev, libgtksourceview-5-dev)
```

Each installer adds *Linux Commander* to the application menu and `~/.local/bin`, replacing the other version's
entry. Only one of them can run at a time.

If you installed before the move into `Python/`, your launcher keeps working (the `linux-commander` file here
starts the Python version); run `Python/install.sh` once to point it to the new place.

## License

Copyright (C) 2026 threeeye. GPL-3.0-or-later, see [LICENSE](LICENSE).
