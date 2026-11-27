#!/usr/bin/env bash
# Builds aero-rs for a Pi 5 on this Mac and (with a target) copies it over. No Rust on the Pi.
#   bash aero-rs/tools/kit.sh                     # build only
#   bash aero-rs/tools/kit.sh <kiosk-user>@<pi>   # build, copy to ~/aero-bench-rs
# Needs once: rustup target add aarch64-unknown-linux-gnu; brew install zig; cargo install cargo-zigbuild
set -euo pipefail
cd "$(dirname "$0")/.."
# glibc 2.36 is Raspberry Pi OS Bookworm's: a newer floor would refuse to start on the Pi.
cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.36
mkdir -p dist
cp target/aarch64-unknown-linux-gnu/release/aero-rs tools/run.sh dist/
echo "built dist/ ($(git rev-parse --short HEAD)$(git status --porcelain -- . | grep -q . && echo +dirty))"
if [[ -n "${1:-}" ]]; then
	rsync -a --partial dist/ "$1:aero-bench-rs/"
	echo "copied — on site: ssh -t $1 bash aero-bench-rs/run.sh rust   (then: run.sh aero3)"
fi
