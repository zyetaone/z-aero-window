#!/usr/bin/env bash
# Cross-builds aero-rs for Raspberry Pi 5 (aarch64, glibc 2.36 / Bookworm) and installs it
# as a live systemd kiosk service on the target Pi.
#
# Usage:
#   bash aero-rs/tools/pi-deploy.sh --build-only
#   bash aero-rs/tools/pi-deploy.sh <user>@<pi-host> [--args "--wall http://lead:3300 --role center"]
#
# One-time Mac prerequisites for cross-building:
#   rustup target add aarch64-unknown-linux-gnu
#   brew install zig
#   cargo install cargo-zigbuild
set -euo pipefail

cd "$(dirname "$0")/.."
BUILD_ONLY=0
TARGET=""
AERO_ARGS="--place hyderabad --clock live"

while [[ $# -gt 0 ]]; do
	case "$1" in
		--build-only) BUILD_ONLY=1; shift ;;
		--args) AERO_ARGS="$2"; shift 2 ;;
		-h|--help)
			sed -n '2,12p' "$0"
			exit 0
			;;
		*)
			if [[ -z "$TARGET" ]]; then
				TARGET="$1"; shift
			else
				echo "unknown argument: $1" >&2; exit 1
			fi
			;;
	esac
done

if [[ "$BUILD_ONLY" -eq 0 && -z "$TARGET" ]]; then
	echo "usage: $0 --build-only | <user>@<pi-host> [--args \"...\"]" >&2
	exit 1
fi

# Verify cross-build toolchain on host
command -v cargo-zigbuild >/dev/null 2>&1 || {
	echo "missing cargo-zigbuild. Install once:" >&2
	echo "  rustup target add aarch64-unknown-linux-gnu && brew install zig && cargo install cargo-zigbuild" >&2
	exit 1
}
command -v zig >/dev/null 2>&1 || {
	echo "missing zig. Install once: brew install zig" >&2
	exit 1
}

echo "==> Cross-building aero-rs for Raspberry Pi 5 (aarch64-unknown-linux-gnu.2.36)..."
cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.36

mkdir -p dist
cp target/aarch64-unknown-linux-gnu/release/aero-rs tools/run.sh tools/aero-rs.service dist/
REV="$(git rev-parse --short HEAD)$(git status --porcelain -- . | grep -q . && echo +dirty || true)"
echo "==> Built dist/aero-rs ($REV)"

if [[ "$BUILD_ONLY" -eq 1 ]]; then
	exit 0
fi

PI_USER="${TARGET%%@*}"
[[ "$PI_USER" == "$TARGET" ]] && PI_USER="pi"

echo "==> Copying bundle to $TARGET:~/aero-rs-deploy/ ..."
rsync -a --partial dist/ "$TARGET:aero-rs-deploy/"

echo "==> Installing systemd kiosk service on $TARGET ..."
ssh -t "$TARGET" bash -s -- "$PI_USER" "$AERO_ARGS" <<'EOF'
set -euo pipefail
PI_USER="$1"
AERO_ARGS="$2"

# Check required Vulkan & X11 runtime libs
MISSING=()
/sbin/ldconfig -p | grep -q 'libxkbcommon-x11.so.0' || MISSING+=(libxkbcommon-x11-0)
/sbin/ldconfig -p | grep -q 'libvulkan.so.1' || MISSING+=(libvulkan1)
[[ -f /usr/share/vulkan/icd.d/broadcom_icd.aarch64.json ]] || MISSING+=(mesa-vulkan-drivers)
if [[ ${#MISSING[@]} -gt 0 ]]; then
	echo "==> Installing missing Pi 5 runtime packages: ${MISSING[*]}"
	sudo apt-get update -qq
	sudo apt-get install -y --no-install-recommends "${MISSING[@]}"
fi

sudo install -m 0755 "$HOME/aero-rs-deploy/aero-rs" /usr/local/bin/aero-rs

# Customize User/Group/XAUTHORITY for the SSH user
sed \
	-e "s/^User=.*/User=${PI_USER}/" \
	-e "s/^Group=.*/Group=${PI_USER}/" \
	-e "s|^Environment=XAUTHORITY=.*|Environment=XAUTHORITY=/home/${PI_USER}/.Xauthority|" \
	"$HOME/aero-rs-deploy/aero-rs.service" | sudo tee /etc/systemd/system/aero-rs.service >/dev/null

if [[ ! -f /etc/default/aero-rs ]]; then
	sudo tee /etc/default/aero-rs >/dev/null <<ENV
# Flags passed to /usr/local/bin/aero-rs
AERO_ARGS="${AERO_ARGS}"
ENV
	echo "==> Wrote /etc/default/aero-rs"
else
	echo "==> Keeping existing /etc/default/aero-rs"
fi

# Stop Chromium kiosk if present so aero-rs owns DISPLAY=:0 cleanly
if systemctl is-active --quiet aero-kiosk 2>/dev/null; then
	echo "==> Stopping legacy Chromium aero-kiosk service..."
	sudo systemctl disable --now aero-kiosk || true
fi

sudo systemctl daemon-reload
sudo systemctl enable --now aero-rs.service
sudo systemctl --no-pager --full status aero-rs.service | head -n 20
EOF

echo "==> Done! Follow live logs on the Pi with: ssh $TARGET journalctl -u aero-rs -f"
