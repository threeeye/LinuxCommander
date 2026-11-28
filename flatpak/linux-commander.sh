#!/bin/sh
# Flatpak launcher
export PYTHONPATH=/app/share/linux-commander${PYTHONPATH:+:$PYTHONPATH}
exec python3 -m linuxcommander "$@"
