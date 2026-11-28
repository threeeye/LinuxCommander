#!/usr/bin/env bash
# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the Flatpak from this source folder and install it for the current user.
#   flatpak/build.sh            build + install
#   flatpak/build.sh --bundle   also write linux-commander.flatpak (a single file you can share)
# Needs: flatpak install --user flathub org.flatpak.Builder org.gnome.Sdk//51
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
APP=io.github.threeeye.LinuxCommander
flatpak run org.flatpak.Builder --user --install --force-clean --repo=repo build-dir "flatpak/$APP.yml"
if [[ "${1:-}" == "--bundle" ]]; then
    flatpak build-bundle repo linux-commander.flatpak "$APP" \
        --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo
    echo "Wrote linux-commander.flatpak"
fi
echo "Installed. Run: flatpak run $APP"
