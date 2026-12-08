#!/bin/sh
# Build ytm-rs for macOS and install it as an app.
# Goes to /Applications, or ~/Applications when that isn't writable.
set -e

cd "$(dirname "$0")"

version=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)

cargo build --release
sh macos/bundle.sh target/release/ytm-rs "$version" target/release

dest=/Applications
[ -w "$dest" ] || dest="$HOME/Applications"
mkdir -p "$dest"
rm -rf "$dest/ytm-rs.app"
# ditto, not cp: the app's ad-hoc signature and metadata survive the copy.
ditto target/release/ytm-rs.app "$dest/ytm-rs.app"

echo "Installed $dest/ytm-rs.app"
