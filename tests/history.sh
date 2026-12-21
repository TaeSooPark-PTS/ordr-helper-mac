#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
clang -Wall -Werror -mmacosx-version-min=14.0 -fobjc-arc -Isrc \
    tests/history.m src/clear_history.m src/menubar*.m \
    -framework Cocoa -framework WebKit -framework Carbon -framework ApplicationServices \
    -framework UniformTypeIdentifiers -framework ServiceManagement -framework IOKit -o "$dir/history-test"
"$dir/history-test" "$dir"
