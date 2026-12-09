#!/bin/sh
# Installs graphite's desktop entry and icon for the current user, so the
# window gets its icon on Wayland (which looks icons up by app id) and the
# app shows in the launcher. Run from the repository root.
set -eu
data="${XDG_DATA_HOME:-$HOME/.local/share}"
for size in 256 512; do
    dir="$data/icons/hicolor/${size}x${size}/apps"
    mkdir -p "$dir"
    if [ "$size" = 256 ]; then cp assets/icon-256.png "$dir/graphite.png"; else cp assets/icon.png "$dir/graphite.png"; fi
done
mkdir -p "$data/applications"
cp packaging/graphite.desktop "$data/applications/graphite.desktop"
command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$data/icons/hicolor" || true
command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 >/dev/null 2>&1 || true
echo "installed graphite.desktop and icons under $data"
