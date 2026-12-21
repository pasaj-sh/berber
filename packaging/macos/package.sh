#!/usr/bin/env bash
# Builds dist/berber-<version>-macos-<arch>.dmg holding an unsigned Berber.app.
# Usage: package.sh <version> <arch> <directory with berber and berber-app>
set -euo pipefail

version="$1"
arch="$2"
bin="$(cd "$3" && pwd)"
root="$(cd "$(dirname "$0")/../.." && pwd)"
dist="$root/dist"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$dist"

app="$work/Berber.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin/berber-app" "$bin/berber" "$app/Contents/MacOS/"
cp "$root/assets/icons/berber.icns" "$app/Contents/Resources/"
mkdir "$app/Contents/Resources/licenses"
cp "$root/LICENSE-MIT" "$root/LICENSE-APACHE" "$root"/crates/berber-core/assets/fonts/OFL-*.txt "$app/Contents/Resources/licenses/"
cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleDisplayName</key><string>Berber</string>
    <key>CFBundleExecutable</key><string>berber-app</string>
    <key>CFBundleIconFile</key><string>berber</string>
    <key>CFBundleIdentifier</key><string>sh.pasaj.berber</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleName</key><string>Berber</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>${version%%-*}</string>
    <key>CFBundleVersion</key><string>${version%%-*}</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
    <key>LSMinimumSystemVersion</key><string>${MACOSX_DEPLOYMENT_TARGET:-11.0}</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
codesign --force --deep --sign - "$app"

stage="$work/dmg"
mkdir "$stage"
mv "$app" "$stage/"
ln -s /Applications "$stage/Applications"
hdiutil create -volname Berber -srcfolder "$stage" -fs HFS+ -format UDZO -ov "$dist/berber-$version-macos-$arch.dmg"
