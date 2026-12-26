#!/bin/sh
# Build Sashlight and install it for the current user. Set PREFIX to install elsewhere.
set -eu
cd "$(dirname "$0")"
prefix=${PREFIX:-$HOME/.local}
cargo build --release --locked
install -Dm755 target/release/sashlight "$prefix/bin/sashlight"
install -Dm644 assets/sashlight.desktop "$prefix/share/applications/sashlight.desktop"
install -Dm644 assets/sashlight.svg "$prefix/share/icons/hicolor/scalable/apps/sashlight.svg"
echo "Installed $prefix/bin/sashlight"
