#!/bin/sh
set -eu
cd "$(dirname "$0")"
app="${1:-$HOME/Downloads/ordr_helper_mac.app}"
cargo build --release
mkdir -p "$app/Contents/MacOS"
plutil -lint Info.plist
cp Info.plist "$app/Contents/"
cp target/release/ordr-helper-mac "$app/Contents/MacOS/ordr-helper-mac"
codesign -fs - "$app"
codesign --verify --strict "$app"
echo "BUNDLED: $app"
ls -lh "$app/Contents/MacOS/ordr-helper-mac"
