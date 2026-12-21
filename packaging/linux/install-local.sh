#!/usr/bin/env bash
# Installs Berber's .desktop file and icons for the current user, so the desktop shows the icon
# for the running window. Usage: install-local.sh [path to berber-app] | --uninstall
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
id=sh.pasaj.berber
sizes=(16 24 32 48 64 128 256 512)

refresh() {
    command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
    command -v gtk-update-icon-cache >/dev/null && [ -f "$data/icons/hicolor/index.theme" ] &&
        gtk-update-icon-cache -q "$data/icons/hicolor" || true
    if command -v kbuildsycoca6 >/dev/null; then
        kbuildsycoca6 >/dev/null 2>&1 || true
    elif command -v kbuildsycoca5 >/dev/null; then
        kbuildsycoca5 >/dev/null 2>&1 || true
    fi
}

if [ "${1:-}" = "--uninstall" ]; then
    rm -fv "$data/applications/$id.desktop" "$data/icons/hicolor/scalable/apps/$id.svg"
    for size in "${sizes[@]}"; do
        rm -fv "$data/icons/hicolor/${size}x${size}/apps/$id.png"
    done
    refresh
    exit
fi

default="$root/target/release/berber-app"
[ -x "$root/berber-app" ] && default="$root/berber-app"
binary="$(realpath "${1:-$default}")"
[ -x "$binary" ] || { echo "no berber-app at $binary; build it or pass its path" >&2; exit 1; }

install -Dm644 "$root/assets/berber-app-icon.svg" "$data/icons/hicolor/scalable/apps/$id.svg"
for size in "${sizes[@]}"; do
    install -Dm644 "$root/assets/icons/berber-$size.png" "$data/icons/hicolor/${size}x${size}/apps/$id.png"
done
mkdir -p "$data/applications"
sed "s|^Exec=.*|Exec=\"$binary\"|" "$root/packaging/linux/$id.desktop" >"$data/applications/$id.desktop"
chmod 644 "$data/applications/$id.desktop"
refresh

echo "installed $data/applications/$id.desktop (Exec=$binary)"
echo "installed $id.png into $data/icons/hicolor/{16x16,...,512x512}/apps and $id.svg into scalable/apps"
