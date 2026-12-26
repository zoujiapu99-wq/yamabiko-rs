#!/usr/bin/env bash
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
# Honor caller toolchain setup; CI can use the documented /opt/data paths.
cargo build --release -p yamabiko-desktop
case "$(uname -s)" in
  Linux)
    (cd flutter/yamabiko_rs && flutter build linux --release)
    bundle="$repo/flutter/yamabiko_rs/build/linux/x64/release/bundle"
    cp target/release/libyamabiko_desktop.so "$bundle/lib/"
    echo "Desktop bundle: $bundle"
    ;;
  Darwin)
    (cd flutter/yamabiko_rs && flutter build macos --release)
    bundle="$repo/flutter/yamabiko_rs/build/macos/Build/Products/Release/yamabiko_rs.app"
    cp target/release/libyamabiko_desktop.dylib "$bundle/Contents/Frameworks/"
    echo "Unsigned local desktop bundle: $bundle"
    ;;
  *) echo 'Use flutter build windows for the offline configuration UI. Native Windows engine port is pending.' >&2; exit 2 ;;
esac
