#!/usr/bin/env bash
# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
# Build Linux Commander (release) and install it for the current user: a launcher in ~/.local/bin
# and a menu entry in the Cinnamon application menu. This replaces the Python version's launcher;
# run Python/install.sh to switch back. Uninstall with: ./install.sh --uninstall
set -euo pipefail

SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN="$HOME/.local/bin/linux-commander"
DESKTOP="$HOME/.local/share/applications/linux-commander.desktop"
ICON_DIR="$HOME/.local/share/icons/hicolor/scalable/apps"
ICON="$ICON_DIR/linux-commander.svg"

if [[ "${1:-}" == "--uninstall" ]]; then
    rm -f "$BIN" "$DESKTOP" "$ICON"
    echo "Removed $BIN, $DESKTOP and $ICON"
    exit 0
fi

CARGO="$(command -v cargo || echo "$HOME/.cargo/bin/cargo")"
(cd "$SRC" && "$CARGO" build --release)

mkdir -p "$(dirname "$BIN")" "$(dirname "$DESKTOP")" "$ICON_DIR"
ln -sf "$SRC/target/release/linux-commander" "$BIN"
cp "$SRC/data/icons/hicolor/scalable/apps/linux-commander.svg" "$ICON"
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -f -t "$HOME/.local/share/icons/hicolor" >/dev/null 2>&1 || true

cat > "$DESKTOP" <<EOF
[Desktop Entry]
Type=Application
Name=Linux Commander
GenericName=File Manager
Comment=Dual-pane file manager inspired by Total Commander
Exec=$BIN
Icon=linux-commander
Terminal=false
Categories=System;FileTools;FileManager;Utility;GTK;
Keywords=files;folders;commander;dual;pane;sftp;ssh;
StartupWMClass=linux-commander
EOF

command -v update-desktop-database >/dev/null && update-desktop-database "$HOME/.local/share/applications" || true
echo "Installed. Find 'Linux Commander' in the menu, or run: linux-commander"
