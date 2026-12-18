#!/bin/sh
# A tarball of a release build: unpack anywhere, then ./install.sh puts
# sift in ~/.local/bin and the app grid.
set -eu
cd "$(dirname "$0")/../.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
NAME="sift-linux-$(uname -m)"
OUT=target/package
rm -rf "$OUT/$NAME" && mkdir -p "$OUT/$NAME"
cp target/release/sift target/release/sift-app packaging/icons/sift.png "$OUT/$NAME/"
strip "$OUT/$NAME/sift" "$OUT/$NAME/sift-app" 2>/dev/null || true
cat > "$OUT/$NAME/install.sh" <<'SH'
#!/bin/sh
# Puts sift in ~/.local/bin and adds it to the app grid.
set -eu
cd "$(dirname "$0")"
mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/256x256/apps
cp sift sift-app ~/.local/bin/
cp sift.png ~/.local/share/icons/hicolor/256x256/apps/sift.png
cat > ~/.local/share/applications/sift.desktop <<DESKTOP
[Desktop Entry]
Type=Application
Name=sift
Comment=See what fills your disk, and what can go
Exec=$HOME/.local/bin/sift-app %f
Icon=sift
Categories=System;Utility;Filesystem;
StartupWMClass=sift
DESKTOP
echo "Installed. Open sift from the app grid, or run: sift-app"
SH
chmod +x "$OUT/$NAME/install.sh"
cat > "$OUT/$NAME/README.txt" <<TXT
sift $VERSION

  ./sift-app             the app
  ./install.sh           adds it to the app grid (and ~/.local/bin)
  ./sift self-test ~     writes a report to send back (sizes and names only)
  ./sift --help          the command-line version: scan, find, junk, dupes, diff
TXT
tar -C "$OUT" -czf "$OUT/$NAME.tar.gz" "$NAME"
echo "$OUT/$NAME.tar.gz"
