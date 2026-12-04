#!/bin/bash
# Double-click in Finder (macOS) or run as a shell script (Linux): builds and opens aero-rs in a window.
# Extra flags pass through: ./Aero\ Window.command --place dubai --clock 22 --look aero3
set -eu
cd "$(dirname "$0")"
# data/ is gitignored, so a worktree has none: fall back to the main checkout beside this one.
R="${AERO_DATA_ROOT:-$(cd .. && pwd)}"
[ -d "$R/data/tiles" ] || R="$(cd ../.. && pwd)/z-aero-window"
[ -d "$R/data/tiles" ] || { echo "No tiles under $R/data/tiles. Set AERO_DATA_ROOT to a checkout that has data/."; read -r -p "Press Return to close."; exit 1; }
export IMAGERY_DIR="${IMAGERY_DIR:-$R/data/tiles/sentinel2}" TERRAIN_DIR="${TERRAIN_DIR:-$R/aero-2/data/tiles/terrarium}"
export LIGHTS_DIR="${LIGHTS_DIR:-$R/aero-2/data/tiles/viirs}" BUILDINGS_DIR="${BUILDINGS_DIR:-$R/aero-3/data/buildings}"
export ROADS_DIR="${ROADS_DIR:-$R/data/roads}" MODELS_DIR="${MODELS_DIR:-$R/aero-2/static/models}"
command -v cargo >/dev/null || { echo "cargo not found: install Rust from https://rustup.rs"; read -r -p "Press Return to close."; exit 1; }
cargo run --release -- --windowed "$@" || { echo "aero-rs exited with an error (above)."; read -r -p "Press Return to close."; }
