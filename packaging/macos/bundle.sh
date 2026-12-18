#!/bin/sh
# Builds sift.app and a .dmg from a release build. Run on a Mac:
#   cargo build --release && packaging/macos/bundle.sh
# Unsigned: the first time, right-click → Open (or System Settings →
# Privacy & Security → Open Anyway). To see everything, give it Full
# Disk Access in System Settings → Privacy & Security.
set -eu
cd "$(dirname "$0")/../.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
OUT=target/package
APP="$OUT/sift.app"
rm -rf "$APP" && mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/sift-app target/release/sift "$APP/Contents/MacOS/"
# The icon, made here with Apple's own tools.
SET="$OUT/sift.iconset"
rm -rf "$SET" && mkdir -p "$SET"
for s in 16 32 128 256 512; do
  sips -z $s $s packaging/icons/sift.png --out "$SET/icon_${s}x${s}.png" >/dev/null
  sips -z $((s*2)) $((s*2)) packaging/icons/sift.png --out "$SET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$SET" -o "$APP/Contents/Resources/sift.icns"
sed "s/VERSION/$VERSION/g" packaging/macos/Info.plist > "$APP/Contents/Info.plist"
# An ad-hoc signature: needed to run on Apple silicon at all.
codesign --force --deep --sign - "$APP"
DMG="$OUT/sift-macos-$(uname -m).dmg"
rm -f "$DMG"
hdiutil create -volname sift -srcfolder "$APP" -ov -format UDZO "$DMG"
echo "$DMG"
