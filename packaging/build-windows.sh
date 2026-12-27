#!/bin/sh
# Builds Windows x86_64 (MinGW, on Linux): portable ZIP and NSIS installer into dist/
set -eu
cd "$(dirname "$0")/.."
. packaging/version.sh
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
cargo build --release --locked --workspace --target x86_64-pc-windows-gnu
bin="$CARGO_TARGET_DIR/x86_64-pc-windows-gnu/release"
mkdir -p dist
dist="$PWD/dist"
work=$(mktemp -d)
trap 'rm -rf "${work:?}"' EXIT

# --- portable ZIP ---
name="rustreesize-$VERSION-windows-x86_64-portable"
mkdir "$work/$name"
cp "$bin/rustreesize.exe" "$bin/rustreesize-gui.exe" packaging/portable/rustreesize.ini README.md "$work/$name/"
rm -f "${dist:?}/${name:?}.zip"
(cd "$work" && zip -qr "$dist/$name.zip" "$name")

# --- installer ---
makensis -V2 \
    -DVERSION="$VERSION" \
    -DVERSION4="${VERSION%%-*}.0" \
    -DBINDIR="$bin/" \
    -DSRCDIR="$PWD/" \
    -DOUTFILE="$dist/rustreesize-$VERSION-windows-x86_64-setup.exe" \
    packaging/windows/installer.nsi
