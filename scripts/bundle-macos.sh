#!/bin/sh
# Build target/release/Neovim GPUI.app, with the icon, from a release build.
# Extra arguments go to cargo (e.g. --features runtime-shaders).
set -eu
cd "$(dirname "$0")/.."

cargo build --release "$@"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/app/Cargo.toml | head -1)
APP="target/release/Neovim GPUI.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/neovim-gpui "$APP/Contents/MacOS/neovim-gpui"
cp packaging/macos/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
sed "s/@VERSION@/$VERSION/g" packaging/macos/Info.plist > "$APP/Contents/Info.plist"
echo "Built $APP"
