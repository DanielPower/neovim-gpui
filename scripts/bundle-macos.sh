#!/bin/sh
# Build target/release/Neovim GPUI.app, with the icon, from a release build.
# With --universal, build for Apple silicon and Intel and join the two into one
# binary (needs both Rust targets: rustup target add aarch64-apple-darwin
# x86_64-apple-darwin). Other arguments go to cargo (e.g. --features
# runtime-shaders).
set -eu
cd "$(dirname "$0")/.."

UNIVERSAL=
if [ "${1:-}" = --universal ]; then
  UNIVERSAL=1
  shift
fi

if [ -n "$UNIVERSAL" ]; then
  for target in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --release --target "$target" "$@"
  done
  mkdir -p target/release
  lipo -create -output target/release/neovim-gpui \
    target/aarch64-apple-darwin/release/neovim-gpui \
    target/x86_64-apple-darwin/release/neovim-gpui
else
  cargo build --release "$@"
fi

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/app/Cargo.toml | head -1)
APP="target/release/Neovim GPUI.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/neovim-gpui "$APP/Contents/MacOS/neovim-gpui"
cp packaging/macos/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
sed "s/@VERSION@/$VERSION/g" packaging/macos/Info.plist > "$APP/Contents/Info.plist"
# Without a signature, Apple silicon refuses to run the binary; sign it ad hoc
# (no identity) so it at least runs here and, once Gatekeeper is told to allow
# it, on other Macs.
codesign --force --deep --sign - "$APP"
echo "Built $APP"
