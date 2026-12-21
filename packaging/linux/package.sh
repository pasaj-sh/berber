#!/usr/bin/env bash
# Builds dist/berber-<version>-linux-x86_64.tar.gz and .AppImage from release binaries.
# Usage: package.sh <version> <directory with berber and berber-app>; needs appimagetool on PATH.
set -euo pipefail

version="$1"
bin="$(realpath "$2")"
root="$(cd "$(dirname "$0")/../.." && pwd)"
id=sh.pasaj.berber
name="berber-$version-linux-x86_64"
dist="$root/dist"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$dist"

tree="$work/$name"
install -Dm755 -t "$tree" "$bin/berber-app" "$bin/berber"
install -Dm644 -t "$tree" "$root/README.md" "$root/LICENSE-MIT" "$root/LICENSE-APACHE"
install -Dm644 -t "$tree/licenses" "$root"/crates/berber-core/assets/fonts/OFL-*.txt
install -Dm644 -t "$tree/assets" "$root/assets/berber-app-icon.svg"
install -Dm644 -t "$tree/assets/icons" "$root"/assets/icons/berber-*.png
install -Dm644 -t "$tree/packaging/linux" "$root/packaging/linux/$id.desktop"
install -Dm755 -t "$tree/packaging/linux" "$root/packaging/linux/install-local.sh"
tar -C "$work" -czf "$dist/$name.tar.gz" "$name"

app="$work/AppDir"
install -Dm755 -t "$app/usr/bin" "$bin/berber-app" "$bin/berber"
install -Dm644 -t "$app/usr/share/licenses/berber" "$root/LICENSE-MIT" "$root/LICENSE-APACHE" "$root"/crates/berber-core/assets/fonts/OFL-*.txt
install -Dm755 "$root/packaging/linux/AppRun" "$app/AppRun"
install -Dm644 -t "$app/usr/share/applications" "$root/packaging/linux/$id.desktop"
install -Dm644 "$root/assets/berber-app-icon.svg" "$app/usr/share/icons/hicolor/scalable/apps/$id.svg"
for size in 16 24 32 48 64 128 256 512; do
    install -Dm644 "$root/assets/icons/berber-$size.png" "$app/usr/share/icons/hicolor/${size}x${size}/apps/$id.png"
done
cp "$root/packaging/linux/$id.desktop" "$app/$id.desktop"
cp "$root/assets/icons/berber-256.png" "$app/$id.png"
ln -s "$id.png" "$app/.DirIcon"
ARCH=x86_64 VERSION="$version" appimagetool --no-appstream "$app" "$dist/berber-$version-x86_64.AppImage"
