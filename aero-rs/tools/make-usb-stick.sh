#!/usr/bin/env bash
# Prepare a Plug-and-Play USB Pendrive update bundle for fielded Aero Window Raspberry Pi 5 walls.
#
# Usage (from Mac or Linux workstation):
#   bash aero-rs/tools/make-usb-stick.sh /Volumes/MY_USB [--wifi "OfficeSSID" "Password123"]
#
# Plugging the resulting USB stick into the Center Pi (or any Solo Pi) automatically:
#   1. Mounts read-only (safe to unplug anytime without corrupting the pendrive)
#   2. Verifies SHA-256 + Pi 5 aarch64 ELF header
#   3. Atomically updates aero-rs (keeping aero-rs.prev for auto-rollback)
#   4. Cascades the new firmware over LAN to Left & Right follower Pis!
set -euo pipefail

cd "$(dirname "$0")/.."

USB_PATH="${1:-}"
if [[ -z "$USB_PATH" || ! -d "$USB_PATH" ]]; then
	echo "Usage: bash aero-rs/tools/make-usb-stick.sh <mounted-usb-path> [--wifi <ssid> <password>]" >&2
	echo "Example (macOS): bash aero-rs/tools/make-usb-stick.sh /Volumes/AERO_USB" >&2
	exit 1
fi
shift

WIFI_SSID=""
WIFI_PSK=""
if [[ "${1:-}" == "--wifi" ]]; then
	WIFI_SSID="${2:-}"
	WIFI_PSK="${3:-}"
fi

echo "==> Building release Pi 5 aarch64 binary..."
cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.36

BIN_SRC="target/aarch64-unknown-linux-gnu/release/aero-rs"
REV="$(git rev-parse --short HEAD)$(git status --porcelain -- . | grep -q . && echo +dirty || true)"
DATE_TAG="$(date -u +%Y%m%d-%H%M)"
VER="${DATE_TAG}-${REV}"

DEST="${USB_PATH}/aero-update"
mkdir -p "${DEST}/media"
cp -f "$BIN_SRC" "${DEST}/aero-rs"

if command -v sha256sum >/dev/null 2>&1; then
	SHA="$(sha256sum "${DEST}/aero-rs" | awk '{print $1}')"
else
	SHA="$(shasum -a 256 "${DEST}/aero-rs" | awk '{print $1}')"
fi

echo "${SHA}  aero-rs" > "${DEST}/aero-rs.sha256"
echo "$VER" > "${DEST}/VERSION"

if [[ -n "$WIFI_SSID" ]]; then
	python3 -c 'import json,sys; json.dump({"ssid":sys.argv[1],"psk":sys.argv[2]}, open(sys.argv[3],"w"))' \
		"$WIFI_SSID" "$WIFI_PSK" "${DEST}/wifi.json"
	echo "==> Wrote WiFi provisioning (${WIFI_SSID}) to ${DEST}/wifi.json"
fi

cat > "${DEST}/README.txt" <<TXT
Aero Window USB Update Stick
============================
Version : ${VER}
SHA-256 : ${SHA}

Instructions:
1. Insert this USB pendrive into the Aero Window USB service port (Center panel).
2. Wait ~20 seconds: the window will verify, update, and restart automatically
   (Left & Right panels will pull the update automatically over LAN within 1-2 minutes).
3. Drop any MP3/M4A/WAV/MP4 files into aero-update/media/ to import them onto the wall.
4. Safe to unplug after ~30 seconds (mounted read-only on the Pi).
TXT

sync
echo "==> Ready! USB update bundle ${VER} written to ${DEST}"
