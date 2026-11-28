#!/bin/sh
# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
# Flatpak launcher
export PYTHONPATH=/app/share/linux-commander${PYTHONPATH:+:$PYTHONPATH}
exec python3 -m linuxcommander "$@"
