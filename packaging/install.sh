#!/bin/sh
# Installs graphite from this package. By default for the current user, under
# ~/.local; set PREFIX for elsewhere (sudo PREFIX=/usr/local ./install.sh).
# ./install.sh --uninstall removes it again.
set -eu
cd "$(dirname "$0")"
prefix="${PREFIX:-$HOME/.local}"
files="bin/graphite share/applications/graphite.desktop share/icons/hicolor/256x256/apps/graphite.png share/icons/hicolor/512x512/apps/graphite.png"

refresh() {
    command -v update-desktop-database >/dev/null && update-desktop-database "$prefix/share/applications" 2>/dev/null || true
    command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$prefix/share/icons/hicolor" 2>/dev/null || true
    command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 >/dev/null 2>&1 || true
}

if [ "${1:-}" = "--uninstall" ]; then
    for f in $files; do rm -f "$prefix/$f"; done
    refresh
    echo "removed graphite from $prefix"
    exit 0
fi

for f in $files; do
    mkdir -p "$prefix/$(dirname "$f")"
    cp "$f" "$prefix/$f"
done
chmod +x "$prefix/bin/graphite"
# launchers may not have ~/.local/bin on their PATH: point at the binary
sed -i "s|^Exec=graphite|Exec=$prefix/bin/graphite|" "$prefix/share/applications/graphite.desktop"
refresh
echo "installed graphite to $prefix/bin/graphite"
case ":$PATH:" in
    *":$prefix/bin:"*) ;;
    *) echo "note: $prefix/bin is not on your PATH; add it to run graphite from a terminal" ;;
esac
