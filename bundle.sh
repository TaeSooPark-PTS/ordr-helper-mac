#!/bin/sh
set -eu
cd "$(dirname "$0")"
app="${1:-$HOME/Downloads/ordr_helper_mac.app}"

# Single source of truth for the version: Cargo.toml.
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
[ -n "$version" ] || { echo "version not found in Cargo.toml" >&2; exit 1; }

export MACOSX_DEPLOYMENT_TARGET=14.0
target_dir="${CARGO_TARGET_DIR:-target}"
if [ "${UNIVERSAL:-0}" = 1 ]; then
    for arch in aarch64 x86_64; do
        cargo build --locked --release --target "$arch-apple-darwin"
    done
    binary="$target_dir/ordr-helper-mac-universal"
    lipo -create "$target_dir/aarch64-apple-darwin/release/ordr-helper-mac" \
                 "$target_dir/x86_64-apple-darwin/release/ordr-helper-mac" -output "$binary"
    for arch in arm64 x86_64; do
        lipo -archs "$binary" | grep -qw "$arch"
        # These methods only exist in category objects that can be dropped by the linker.
        for method in buildClearsWindowIfNeeded buildSavesWindowIfNeeded reloadOverlay:; do
            strings -arch "$arch" "$binary" | grep -Fx "$method" >/dev/null
        done
    done
else
    cargo build --locked --release
    binary="$target_dir/release/ordr-helper-mac"
fi

plutil -lint Info.plist
plutil -lint macos/com.ordrhelper.mac.agent.plist

mkdir -p "$app/Contents/MacOS" "$app/Contents/Library/LaunchAgents"
cp Info.plist "$app/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
cp macos/com.ordrhelper.mac.agent.plist "$app/Contents/Library/LaunchAgents/"
cp "$binary" "$app/Contents/MacOS/ordr-helper-mac"

codesign -fs - "$app"
codesign --verify --strict "$app"
echo "BUNDLED: $app (v$version)"
ls -lh "$app/Contents/MacOS/ordr-helper-mac"
