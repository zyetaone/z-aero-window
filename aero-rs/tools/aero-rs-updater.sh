#!/usr/bin/env bash
# Atomic A/B Firmware Updater & Rollback Manager for aero-rs on Raspberry Pi 5.
#
# Modes:
#   1. Remote / LAN Cascade OTA (daily timer or `/admin` "Check & Update OTA"):
#        sudo /usr/local/bin/aero-rs-updater.sh
#      Reads AERO_UPDATE_URL (env or /etc/default/aero-rs), e.g.:
#        - Cloud HTTPS manifest: https://releases.example.com/aero-rs/manifest.json
#        - 3-Pi LAN Cascade (on left/right Pis): http://aero-center.local:3000/api/firmware/manifest.json
#
#   2. Air-Gapped Local / Browser Upload / USB Pendrive Install:
#        sudo /usr/local/bin/aero-rs-updater.sh --local /path/to/staged-aero-rs [version-tag]
#
#   3. Instant Rollback to Previous Working Firmware:
#        sudo /usr/local/bin/aero-rs-updater.sh --rollback
#
# Guarantees:
#   - Verifies 64-bit little-endian Linux aarch64 ELF magic (\x7fELF + EM_AARCH64 0x00B7) & SHA-256.
#   - Atomic A/B swap with fsync: preserves /usr/local/bin/aero-rs.prev for 1-click rollback.
#   - Probes aero-rs.service for 15 s after restart (Type=notify confirms GPU rendered first frame);
#     automatically rolls back to aero-rs.prev if unhealthy!
set -euo pipefail

BIN="/usr/local/bin/aero-rs"
PREV="/usr/local/bin/aero-rs.prev"
STATE_DIR="/var/lib/aero-rs"
VER_FILE="${STATE_DIR}/version"
TMP_BIN="/usr/local/bin/.aero-rs.next.$$"
TMP_MANIFEST="/tmp/aero-rs-manifest.$$"

cleanup() { rm -f "$TMP_BIN" "$TMP_MANIFEST"; }
trap cleanup EXIT

verify_aarch64_elf() {
	local file="$1"
	local size
	size="$(wc -c < "$file" | tr -d ' ')"
	if [[ "$size" -lt 524288 ]]; then
		echo "[aero-rs-updater] rejected: binary too small (${size} bytes)" >&2
		return 1
	fi
	python3 - "$file" <<'PY'
import sys
with open(sys.argv[1], "rb") as f:
    h = f.read(20)
if len(h) < 20 or h[:4] != b"\x7fELF" or h[4] != 2 or h[5] != 1 or int.from_bytes(h[18:20], "little") != 0xB7:
    sys.exit(1)
PY
}

atomic_install_and_probe() {
	local src_bin="$1"
	local next_ver="$2"

	if ! verify_aarch64_elf "$src_bin"; then
		echo "[aero-rs-updater] rejected: not a valid 64-bit Pi 5 aarch64 ELF binary" >&2
		exit 1
	fi

	mkdir -p "$STATE_DIR"
	cp -f "$src_bin" "$TMP_BIN"
	chmod 0755 "$TMP_BIN"
	sync "$TMP_BIN" 2>/dev/null || sync

	[[ -f "$BIN" ]] && cp -pf "$BIN" "$PREV"
	mv -f "$TMP_BIN" "$BIN"
	sync "$BIN" 2>/dev/null || sync

	echo "[aero-rs-updater] restarting aero-rs.service with ${next_ver}..."
	systemctl restart aero-rs.service

	sleep 5
	local healthy=0
	for _ in 1 2 3 4 5; do
		if systemctl is-active --quiet aero-rs.service; then
			healthy=1
			break
		fi
		sleep 2
	done

	if [[ "$healthy" -eq 1 ]]; then
		echo "$next_ver" > "${VER_FILE}.tmp"
		sync "${VER_FILE}.tmp" 2>/dev/null || true
		mv -f "${VER_FILE}.tmp" "$VER_FILE"
		echo "[aero-rs-updater] updated cleanly to ${next_ver}"
		exit 0
	fi

	echo "[aero-rs-updater] health probe failed for ${next_ver} — rolling back to aero-rs.prev!" >&2
	if [[ -f "$PREV" ]]; then
		cp -pf "$PREV" "$TMP_BIN"
		mv -f "$TMP_BIN" "$BIN"
		systemctl restart aero-rs.service || true
		echo "[aero-rs-updater] rollback complete" >&2
	fi
	exit 1
}

# Mode 3: Rollback
if [[ "${1:-}" == "--rollback" ]]; then
	if [[ ! -f "$PREV" ]]; then
		echo "[aero-rs-updater] no previous firmware ($PREV) available" >&2
		exit 1
	fi
	PREV_SHA="$(sha256sum "$PREV" | awk '{print substr($1,1,8)}')"
	atomic_install_and_probe "$PREV" "rollback-${PREV_SHA}"
fi

# Mode 2: Local staged binary (--local <path> [version])
if [[ "${1:-}" == "--local" ]]; then
	SRC="${2:-}"
	if [[ -z "$SRC" || ! -f "$SRC" ]]; then
		echo "[aero-rs-updater] --local requires a valid binary path" >&2
		exit 1
	fi
	GOT_SHA="$(sha256sum "$SRC" | awk '{print $1}')"
	TAG="${3:-local-${GOT_SHA:0:8}}"
	rm -f "$SRC.tmp" 2>/dev/null || true
	atomic_install_and_probe "$SRC" "$TAG"
fi

# Mode 1: Remote / LAN Cascade OTA
ENV_URL="${AERO_UPDATE_URL:-}"
[[ -r /etc/default/aero-rs ]] && source /etc/default/aero-rs
AERO_UPDATE_URL="${ENV_URL:-${AERO_UPDATE_URL:-}}"

if [[ -z "$AERO_UPDATE_URL" ]]; then
	echo "[aero-rs-updater] AERO_UPDATE_URL not configured — skipping"
	exit 0
fi

mkdir -p "$STATE_DIR"
CURRENT_VER="$(cat "$VER_FILE" 2>/dev/null || echo "")"

echo "[aero-rs-updater] checking ${AERO_UPDATE_URL} (current=${CURRENT_VER:-none})"
curl -fsSL --max-time 15 "$AERO_UPDATE_URL" -o "$TMP_MANIFEST"

parse_json() {
	python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d.get(sys.argv[2],""))' "$TMP_MANIFEST" "$1" 2>/dev/null \
		|| sed -n "s/.*\"$1\"[[:space:]]*:[[:space:]]*\"\([^\"]*\)\".*/\1/p" "$TMP_MANIFEST" | head -n 1
}

NEXT_VER="$(parse_json version)"
NEXT_URL="$(parse_json url)"
NEXT_SHA="$(parse_json sha256)"

if [[ -z "$NEXT_VER" || -z "$NEXT_URL" || -z "$NEXT_SHA" ]]; then
	echo "[aero-rs-updater] invalid manifest (missing version/url/sha256)" >&2
	exit 1
fi

if [[ "$NEXT_VER" == "$CURRENT_VER" ]]; then
	echo "[aero-rs-updater] already at version ${CURRENT_VER}"
	exit 0
fi

DL_TMP="/tmp/aero-rs.dl.$$"
trap 'rm -f "$TMP_BIN" "$TMP_MANIFEST" "$DL_TMP"' EXIT
echo "[aero-rs-updater] downloading ${NEXT_VER} from ${NEXT_URL}..."
curl -fsSL --max-time 120 "$NEXT_URL" -o "$DL_TMP"

GOT_SHA="$(sha256sum "$DL_TMP" | awk '{print $1}')"
if [[ "${GOT_SHA,,}" != "${NEXT_SHA,,}" ]]; then
	echo "[aero-rs-updater] SHA-256 mismatch: expected ${NEXT_SHA}, got ${GOT_SHA}" >&2
	exit 1
fi

atomic_install_and_probe "$DL_TMP" "$NEXT_VER"
