#!/usr/bin/env bash
# Renders assets/berber-app-icon*.svg into assets/icons/: PNGs, berber.ico and berber.icns.
# Needs only rsvg-convert; the .ico and .icns hold PNGs and are assembled here.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
assets="$root/assets"
out="$assets/icons"
mkdir -p "$out"
rm -f "$out"/*.png "$out"/berber.ico "$out"/berber.icns

# The full pole turns to mush below 32 px; the small sizes use the stripes alone.
for size in 16 24 32 48 64 128 256 512 1024; do
    svg="$assets/berber-app-icon.svg"
    [ "$size" -le 24 ] && svg="$assets/berber-app-icon-small.svg"
    rsvg-convert -w "$size" -h "$size" "$svg" -o "$out/berber-$size.png"
done

byte() { printf "\\x$(printf %02x $(($1 & 255)))"; }
le16() { byte "$1"; byte $(($1 >> 8)); }
le32() { le16 "$1"; le16 $(($1 >> 16)); }
be32() { byte $(($1 >> 24)); byte $(($1 >> 16)); byte $(($1 >> 8)); byte "$1"; }

# ico: header, one 16-byte directory entry per size (0 means 256), then the PNGs.
sizes=(16 24 32 48 64 128 256)
{
    le16 0
    le16 1
    le16 ${#sizes[@]}
    offset=$((6 + 16 * ${#sizes[@]}))
    for size in "${sizes[@]}"; do
        length=$(stat -c %s "$out/berber-$size.png")
        byte $((size % 256))
        byte $((size % 256))
        byte 0
        byte 0
        le16 1
        le16 32
        le32 "$length"
        le32 "$offset"
        offset=$((offset + length))
    done
    for size in "${sizes[@]}"; do cat "$out/berber-$size.png"; done
} >"$out/berber.ico"

# icns: "icns", total length, then (type, length, PNG) records; lengths are big-endian.
records=(icp4:16 icp5:32 icp6:64 ic07:128 ic08:256 ic09:512 ic10:1024 ic11:32 ic12:64 ic13:256 ic14:512)
total=8
for record in "${records[@]}"; do
    total=$((total + 8 + $(stat -c %s "$out/berber-${record#*:}.png")))
done
{
    printf icns
    be32 "$total"
    for record in "${records[@]}"; do
        png="$out/berber-${record#*:}.png"
        printf %s "${record%%:*}"
        be32 $((8 + $(stat -c %s "$png")))
        cat "$png"
    done
} >"$out/berber.icns"
