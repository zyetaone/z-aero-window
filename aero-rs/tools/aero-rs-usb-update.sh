#!/usr/bin/env bash
# Zero-touch USB Pendrive Auto-Updater for Aero Window (invoked by udev on USB insertion).
#
# Expected USB stick folder layout (prepared by `tools/make-usb-stick.sh`):
#   /aero-update/
#     aero-rs              (optional: Pi 5 aarch64 binary)
#     aero-rs.sha256       (required when aero-rs is present: `<64-hex>  aero-rs`)
#     VERSION              (optional version label)
#     wall-config.json     (optional default cabin configuration)
#     wifi.json            (optional `{"ssid":"OfficeWiFi","psk":"Secret123"}` to update WiFi without opening the wall!)
#     media/               (optional `.mp3/.m4a/.wav/.flac/.mp4/.mov/.webm` copied to /var/lib/aero-rs/media)
set -euo pipefail

MOUNT_DIR="/media/aero"
MEDIA_DEST="/var/lib/aero-rs/media"

# Wait up to 6 s for systemd-mount --no-block to finish mounting the filesystem
for _ in $(seq 1 12); do
	if [[ -d "${MOUNT_DIR}/aero-update" ]]; then
		break
	fi
	sleep 0.5
done

UPD="${MOUNT_DIR}/aero-update"
if [[ ! -d "$UPD" ]]; then
	echo "[aero-rs-usb] no aero-update/ directory on USB stick — ignoring"
	exit 0
fi

echo "[aero-rs-usb] detected aero-update bundle at ${UPD}"
mkdir -p "$MEDIA_DEST"

# 1. Optional WiFi credential recovery (when client changes office router/password after handover!)
if [[ -f "${UPD}/wifi.json" ]] && command -v nmcli >/dev/null 2>&1; then
	if grep -Eq '"hotspot"[[:space:]]*:[[:space:]]*true' "${UPD}/wifi.json" 2>/dev/null; then
		echo "[aero-rs-usb] activating own cabin WiFi network 'Aero-Window' (10.42.0.1)..."
		nmcli connection delete aero-cabin-hotspot 2>/dev/null || true
		nmcli dev wifi hotspot ifname wlan0 con-name aero-cabin-hotspot ssid Aero-Window password aerowindow || true
		nmcli connection modify aero-cabin-hotspot ipv4.addresses 10.42.0.1/24 2>/dev/null || true
		nmcli connection up aero-cabin-hotspot || true
	else
		SSID="$(sed -nE 's/.*"ssid"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' "${UPD}/wifi.json" | head -n1)"
		PSK="$(sed -nE 's/.*"psk"[[:space:]]*:[[:space:]]*"([^"]*)".*/\1/p' "${UPD}/wifi.json" | head -n1)"
		if [[ -n "$SSID" ]]; then
			echo "[aero-rs-usb] configuring WiFi SSID '${SSID}' via NetworkManager..."
			nmcli connection down aero-cabin-hotspot 2>/dev/null || true
			if [[ -n "$PSK" ]]; then
				nmcli --wait 20 dev wifi connect "$SSID" password "$PSK" ifname wlan0 || true
			else
				nmcli --wait 20 dev wifi connect "$SSID" ifname wlan0 || true
			fi
		fi
	fi
fi

# 2. Optional audio/video media import
if [[ -d "${UPD}/media" ]]; then
	COUNT=0
	shopt -s nullglob nocaseglob
	for f in "${UPD}/media/"*.{mp3,m4a,aac,wav,flac,ogg,mp4,mov,m4v,webm}; do
		base="$(basename "$f" | tr ' ' '_' | tr -cd 'A-Za-z0-9._-')"
		[[ -n "$base" ]] || continue
		cp -f "$f" "${MEDIA_DEST}/${base}"
		COUNT=$((COUNT + 1))
	done
	sync
	echo "[aero-rs-usb] imported ${COUNT} media file(s) into ${MEDIA_DEST}"
fi

# 3. Optional wall-config.json preset
if [[ -f "${UPD}/wall-config.json" ]]; then
	cp -f "${UPD}/wall-config.json" "${MEDIA_DEST}/wall-config.json.tmp"
	sync "${MEDIA_DEST}/wall-config.json.tmp" 2>/dev/null || true
	mv -f "${MEDIA_DEST}/wall-config.json.tmp" "${MEDIA_DEST}/wall-config.json"
	echo "[aero-rs-usb] installed wall-config.json"
fi

# 4. Optional firmware binary update (verified with SHA-256 + ELF check + atomic rollback)
if [[ -f "${UPD}/aero-rs" ]]; then
	if [[ ! -f "${UPD}/aero-rs.sha256" ]]; then
		echo "[aero-rs-usb] aero-rs.sha256 missing on USB stick — refusing unsigned USB firmware" >&2
		exit 1
	fi
	WANT_SHA="$(awk '{print $1}' "${UPD}/aero-rs.sha256" | tr 'A-F' 'a-f')"
	GOT_SHA="$(sha256sum "${UPD}/aero-rs" | awk '{print $1}' | tr 'A-F' 'a-f')"
	if [[ "$WANT_SHA" != "$GOT_SHA" ]]; then
		echo "[aero-rs-usb] SHA-256 mismatch on USB stick (expected ${WANT_SHA}, got ${GOT_SHA})" >&2
		exit 1
	fi
	VER="$(cat "${UPD}/VERSION" 2>/dev/null | tr -d ' \n\r' || true)"
	[[ -z "$VER" ]] && VER="usb-${GOT_SHA:0:8}"

	CUR_VER="$(cat /var/lib/aero-rs/version 2>/dev/null || echo "")"
	if [[ "$VER" == "$CUR_VER" ]]; then
		echo "[aero-rs-usb] firmware ${VER} already installed"
		exit 0
	fi
	echo "[aero-rs-usb] installing verified firmware ${VER}..."
	/usr/local/bin/aero-rs-updater.sh --local "${UPD}/aero-rs" "$VER"
fi
