#!/bin/sh
# Fetch the native libraries the Android app is built with into
# app/vendor/android/arm64-v8a/: libmpv with its FFmpeg (mpv-android's official
# release) and PDFium (the build pdfium-render's `pdfium_7881` feature matches).
# Both pinned, and checked by their hashes.
#
#   sh app/scripts/get-android-libs.sh

set -eu
MPV_TAG=2026-09-17
MPV_SHA256=0b0e0a534dd6b8d2b117f06952e0600064ad97702e48bff02543e3e32107803d
MPV_URL="https://github.com/mpv-android/mpv-android/releases/download/$MPV_TAG/app-default-arm64-v8a-release.apk"
PDFIUM=7881
PDFIUM_SHA256=16d23bb86c4188d59326dc509938f59df3c417ecfdd3d2ca2f160dc5bd49a839
PDFIUM_URL="https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/$PDFIUM/pdfium-android-arm64.tgz"

out="$(cd "$(dirname "$0")/.." && pwd)/vendor/android/arm64-v8a"
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

curl -fsSL -o "$work/mpv.apk" "$MPV_URL"
echo "$MPV_SHA256  $work/mpv.apk" | sha256sum -c --quiet -
# Every library but mpv-android's own glue (libplayer.so).
unzip -q -o "$work/mpv.apk" "lib/arm64-v8a/*" -d "$work/mpv"
rm -f "$work/mpv/lib/arm64-v8a/libplayer.so"
cp "$work/mpv/lib/arm64-v8a/"*.so "$out/"

curl -fsSL -o "$work/pdfium.tgz" "$PDFIUM_URL"
echo "$PDFIUM_SHA256  $work/pdfium.tgz" | sha256sum -c --quiet -
tar -xzf "$work/pdfium.tgz" -C "$work" lib/libpdfium.so
cp "$work/lib/libpdfium.so" "$out/"
echo "libmpv (mpv-android $MPV_TAG) and PDFium (chromium/$PDFIUM) are in $out"
