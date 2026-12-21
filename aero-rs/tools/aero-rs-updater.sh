#!/usr/bin/env bash
# Atomic A/B OTA updater for aero-rs on Raspberry Pi 5.
# Invoked daily by aero-rs-updater.timer (or manually: sudo /usr/local/bin/aero-rs-updater.sh).
#
# Reads AERO_UPDATE_URL from /etc/default/aero-rs, pointing to a JSON manifest:
#   {"version":"<rev>","url":"https://.../aero-rs-aarch64","sha256":"<64-hex>"}
#
# Guarantees:
#   - Verifies SHA-256 and ELF header before swapping.
#   - Atomic A/B swap: keeps /usr/local/bin/aero-rs.prev for instant rollback.
#   - Probes aero-rs.service for 15 s after restart; automatically rolls back on failure.
set -euo pipefail

BIN="/usr/local/bin/aero-rs"
PREV="/usr/local/bin/aero-rs.prev"
STATE_DIR="/var/lib/aero-rs"
VER_FILE="${STATE_DIR}/version"
TMP_BIN="/tmp/aero-rs.ota.$$"
TMP_MANIFEST="/tmp/aero-rs-manifest.$$"

cleanup() { rm -f "$TMP_BIN" "$TMP_MANIFEST"; }
trap cleanup EXIT

[[ -r /etc/default/aero-rs ]] && source /etc/default/aero-rs

if [[ -z "${AERO_UPDATE_URL:-}" ]]; then
	echo "[aero-rs-updater] AERO_UPDATE_URL not configured in /etc/default/aero-rs — skipping"
	exit 0
fi

mkdir -p "$STATE_DIR"
CURRENT_VER="$(cat "$VER_FILE" 2>/dev/null || echo "")"

echo "[aero-rs-updater] checking ${AERO_UPDATE_URL} (current=${CURRENT_VER:-none})"
curl -fsSL --max-time 15 "$AERO_UPDATE_URL" -o "$TMP_MANIFEST"

# Parse compact or pretty JSON without requiring jq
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

echo "[aero-rs-updater] downloading ${NEXT_VER} from ${NEXT_URL}..."
curl -fsSL --max-time 120 "$NEXT_URL" -o "$TMP_BIN"

GOT_SHA="$(sha256sum "$TMP_BIN" | awk '{print $1}')"
if [[ "${GOT_SHA,,}" != "${NEXT_SHA,,}" ]]; then
	echo "[aero-rs-updater] SHA-256 mismatch: expected ${NEXT_SHA}, got ${GOT_SHA}" >&2
	exit 1
fi

# Verify ELF magic bytes (\x7fELF) before installing
if ! head -c 4 "$TMP_BIN" | grep -q $'\x7fELF'; then
	echo "[aero-rs-updater] downloaded file is not an ELF binary" >&2
	exit 1
fi

chmod 0755 "$TMP_BIN"
[[ -f "$BIN" ]] && cp -f "$BIN" "$PREV"
mv -f "$TMP_BIN" "$BIN"

echo "[aero-rs-updater] restarting aero-rs.service with ${NEXT_VER}..."
systemctl restart aero-rs.service

# Health probe: wait up to 15 s for active state (Type=notify confirms first frame rendered)
sleep 5
HEALTHY=0
for _ in 1 2 3 4 5; do
	if systemctl is-active --quiet aero-rs.service; then
		HEALTHY=1
		break
	fi
	sleep 2
done

if [[ "$HEALTHY" -eq 1 ]]; then
	echo "$NEXT_VER" > "$VER_FILE"
	echo "[aero-rs-updater] updated cleanly to ${NEXT_VER}"
	exit 0
fi

echo "[aero-rs-updater] health check failed for ${NEXT_VER} — rolling back!" >&2
if [[ -f "$PREV" ]]; then
	cp -f "$PREV" "$BIN"
	chmod 0755 "$BIN"
	systemctl restart aero-rs.service || true
	echo "[aero-rs-updater] rollback complete" >&2
fi
exit 1
