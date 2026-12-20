#!/bin/sh
set -eu
cd "$(dirname "$0")"
app="${1:-$HOME/Downloads/ordr_helper_mac.app}"

# Single source of truth for the version: Cargo.toml.
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
[ -n "$version" ] || { echo "version not found in Cargo.toml" >&2; exit 1; }

cargo build --release

plutil -lint Info.plist
plutil -lint macos/com.ordrhelper.mac.agent.plist

mkdir -p "$app/Contents/MacOS" "$app/Contents/Library/LaunchAgents"
cp Info.plist "$app/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
cp macos/com.ordrhelper.mac.agent.plist "$app/Contents/Library/LaunchAgents/"
cp target/release/ordr-helper-mac "$app/Contents/MacOS/ordr-helper-mac"

codesign -fs - "$app"
codesign --verify --strict "$app"
echo "BUNDLED: $app (v$version)"
ls -lh "$app/Contents/MacOS/ordr-helper-mac"
