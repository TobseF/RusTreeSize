#!/bin/sh
# Builds Linux x86_64: portable ZIP and .deb into dist/
set -eu
cd "$(dirname "$0")/.."
. packaging/version.sh
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
cargo build --release --locked --workspace
bin="$CARGO_TARGET_DIR/release"
mkdir -p dist
dist="$PWD/dist"
work=$(mktemp -d)
trap 'rm -rf "${work:?}"' EXIT

# --- portable ZIP ---
name="rustreesize-$VERSION-linux-x86_64-portable"
mkdir "$work/$name"
install -m 755 "$bin/rustreesize" "$bin/rustreesize-gui" "$work/$name/"
install -m 644 packaging/portable/rustreesize.ini README.md "$work/$name/"
# zip appends to existing archives, so remove an old file first
rm -f "${dist:?}/${name:?}.zip"
(cd "$work" && zip -qr "$dist/$name.zip" "$name")

# --- Debian package ---
root="$work/deb"
install -Dm755 "$bin/rustreesize"     "$root/usr/bin/rustreesize"
install -Dm755 "$bin/rustreesize-gui" "$root/usr/bin/rustreesize-gui"
install -Dm644 packaging/linux/rustreesize.desktop "$root/usr/share/applications/rustreesize.desktop"
install -Dm644 packaging/linux/rustreesize-mime.xml "$root/usr/share/mime/packages/rustreesize.xml"
install -Dm644 gui/assets/icon_256.png "$root/usr/share/icons/hicolor/256x256/apps/rustreesize.png"
install -Dm644 README.md "$root/usr/share/doc/rustreesize/README.md"
mkdir "$root/DEBIAN"
# "~" makes pre-releases (1.0.0~rc1) sort before the final version
cat > "$root/DEBIAN/control" <<CONTROL
Package: rustreesize
Version: $(echo "$VERSION" | sed 's/-/~/')
Architecture: amd64
Maintainer: rustreesize maintainers <noreply@example.com>
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: libc6 (>= 2.36), libgcc-s1, libgl1, libx11-6, libxcursor1, libxi6, libxrandr2, libxkbcommon0, libxkbcommon-x11-0
Recommends: xdg-desktop-portal, xdg-utils, libwayland-client0, libwayland-egl1, libegl1
Section: utils
Priority: optional
Description: Fast parallel disk usage snapshots with CLI and graphical viewer
 Scans a drive or folder into an SQLite snapshot and shows it as treemap,
 sunburst or explorer view.
CONTROL
dpkg-deb --build --root-owner-group "$root" "$dist/rustreesize_${VERSION}_amd64.deb"
