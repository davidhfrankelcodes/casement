#!/bin/sh
# Build Casement and install it for the current user. Set PREFIX to install elsewhere.
set -eu
cd "$(dirname "$0")"
prefix=${PREFIX:-$HOME/.local}
cargo build --release --locked
install -Dm755 target/release/casement "$prefix/bin/casement"
install -Dm644 assets/casement.desktop "$prefix/share/applications/casement.desktop"
install -Dm644 assets/casement.svg "$prefix/share/icons/hicolor/scalable/apps/casement.svg"
echo "Installed $prefix/bin/casement"
