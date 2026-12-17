#!/bin/sh
# PaPaPad fcitx5 launcher: load the user-installed papapad_fcitx_bridge addon.
# Usage in niri config:
#   spawn-at-startup "/home/tomdan/PaPaPad/scripts/fcitx5-launch.sh" "-d"
export FCITX_ADDON_DIRS="$HOME/.local/lib/fcitx5:/usr/lib/fcitx5"
exec /usr/bin/fcitx5 "$@"
