#!/bin/sh
# Install neovim-gpui for the current user: the binary, the desktop entry and
# the icons, under $PREFIX (default ~/.local). Run it from a release tarball,
# or from a checkout after `cargo build --release`.
set -eu
cd "$(dirname "$0")/.."
PREFIX="${PREFIX:-$HOME/.local}"

if [ -f neovim-gpui ]; then
  BIN=neovim-gpui # a release tarball
else
  BIN=target/release/neovim-gpui
fi

install -Dm755 "$BIN" "$PREFIX/bin/neovim-gpui"
install -Dm644 packaging/linux/neovim-gpui.desktop \
  "$PREFIX/share/applications/neovim-gpui.desktop"
(cd packaging/linux/icons && find hicolor -type f) | while read -r icon; do
  install -Dm644 "packaging/linux/icons/$icon" "$PREFIX/share/icons/$icon"
done

command -v update-desktop-database >/dev/null &&
  update-desktop-database -q "$PREFIX/share/applications" || true
command -v gtk-update-icon-cache >/dev/null &&
  gtk-update-icon-cache -qtf "$PREFIX/share/icons/hicolor" || true
echo "Installed to $PREFIX. Make sure $PREFIX/bin is on PATH."
