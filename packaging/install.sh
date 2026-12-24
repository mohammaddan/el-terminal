#!/bin/sh
# Install El-Terminal's files under a staging root, for packages other than
# the .deb (whose file list is in Cargo.toml and must match this one).
#
#   packaging/install.sh DESTDIR [path/to/el-terminal]
#
# Used by packaging/rpm/el-terminal.spec and packaging/arch/PKGBUILD.
set -eu

DESTDIR=${1:?usage: install.sh DESTDIR [binary]}
BIN=${2:-target/release/el-terminal}
ROOT=$(cd "$(dirname "$0")/.." && pwd)

install -Dm755 "$BIN" "$DESTDIR/usr/bin/el-terminal"
install -Dm644 "$ROOT/packaging/el-terminal.desktop" \
    "$DESTDIR/usr/share/applications/el-terminal.desktop"
install -Dm644 "$ROOT/packaging/el-terminal.png" \
    "$DESTDIR/usr/share/icons/hicolor/512x512/apps/el-terminal.png"
install -Dm644 "$ROOT/packaging/el-terminal.png" \
    "$DESTDIR/usr/share/pixmaps/el-terminal.png"
install -Dm644 "$ROOT/packaging/xdg-terminals.list.example" \
    "$DESTDIR/usr/share/doc/el-terminal/xdg-terminals.list.example"
install -Dm644 "$ROOT/LICENSE" "$DESTDIR/usr/share/licenses/el-terminal/LICENSE"
install -d "$DESTDIR/usr/share/el-terminal/themes"
install -m644 "$ROOT"/themes/*.json "$DESTDIR/usr/share/el-terminal/themes/"
