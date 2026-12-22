#!/usr/bin/env bash
# Cross-builds aero-rs for Raspberry Pi 5 (aarch64, glibc 2.36 / Bookworm) and installs it
# as a live systemd kiosk + OTA updater on the target Pi.
#
# Usage:
#   bash aero-rs/tools/pi-deploy.sh --build-only
#   bash aero-rs/tools/pi-deploy.sh <user>@<pi-host> [--role solo|left|center|right] [--args "..."] [--update-url "https://.../manifest.json"]
#
# Role presets (when --args is omitted):
#   solo   : --place hyderabad --clock live
#   center : --role center --serve 3000   (hosts WiFi /admin remote + /api/wall + UDP beacon + audio)
#   left   : --role left --wall auto --audio 0
#   right  : --role right --wall auto --audio 0
#
# One-time Mac prerequisites for cross-building:
#   rustup target add aarch64-unknown-linux-gnu
#   brew install zig
#   cargo install cargo-zigbuild
set -euo pipefail

cd "$(dirname "$0")/.."
BUILD_ONLY=0
SYNC_DATA=0
TARGET=""
ROLE="solo"
CUSTOM_ARGS=""
UPDATE_URL=""
HARDEN=0

while [[ $# -gt 0 ]]; do
	case "$1" in
		--build-only) BUILD_ONLY=1; shift ;;
		--sync-data) SYNC_DATA=1; shift ;;
		--harden) HARDEN=1; shift ;;
		--role) ROLE="$2"; EXPLICIT_CFG=1; shift 2 ;;
		--args) CUSTOM_ARGS="$2"; EXPLICIT_CFG=1; shift 2 ;;
		--update-url) UPDATE_URL="$2"; EXPLICIT_CFG=1; shift 2 ;;
		-h|--help)
			sed -n '2,18p' "$0"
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

case "$ROLE" in
	solo)   DEFAULT_ARGS="--place hyderabad --clock live" ;;
	center) DEFAULT_ARGS="--role center --serve 3000 --beacon" ;;
	left)   DEFAULT_ARGS="--role left --wall auto --audio 0"; UPDATE_URL="${UPDATE_URL:-http://aero-center.local:3000/api/firmware/manifest.json}" ;;
	right)  DEFAULT_ARGS="--role right --wall auto --audio 0"; UPDATE_URL="${UPDATE_URL:-http://aero-center.local:3000/api/firmware/manifest.json}" ;;
	*) echo "invalid --role '$ROLE' (expected solo|left|center|right)" >&2; exit 1 ;;
esac
AERO_ARGS="${CUSTOM_ARGS:-$DEFAULT_ARGS}"

if [[ "$BUILD_ONLY" -eq 0 && -z "$TARGET" ]]; then
	echo "usage: $0 --build-only | <user>@<pi-host> [--role solo|left|center|right] [--args \"...\"] [--update-url \"...\"]" >&2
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
REV="$(git rev-parse --short HEAD)$(git status --porcelain -- . | grep -q . && echo +dirty || true)"
echo "$REV" > dist/VERSION
cp target/aarch64-unknown-linux-gnu/release/aero-rs \
	tools/run.sh \
	tools/aero-rs.service \
	tools/aero-rs-updater.sh \
	tools/aero-rs-updater.service \
	tools/aero-rs-updater.timer \
	tools/99-aero-rs-usb.rules \
	tools/aero-rs-usb-update.service \
	tools/aero-rs-usb-update.sh \
	tools/harden-pi5.sh \
	dist/
echo "==> Built dist/aero-rs ($REV)"

if [[ "$BUILD_ONLY" -eq 1 ]]; then
	exit 0
fi

PI_USER="${TARGET%%@*}"
[[ "$PI_USER" == "$TARGET" ]] && PI_USER="pi"

echo "==> Copying bundle to $TARGET:~/aero-rs-deploy/ (role=${ROLE}) ..."
rsync -a --partial dist/ "$TARGET:aero-rs-deploy/"

if [[ "$SYNC_DATA" -eq 1 ]]; then
	DATA_ROOT=""
	for cand in ".." "../../z-aero-window"; do
		if [[ -d "$cand/data/tiles/sentinel2" && -d "$cand/aero-3/data/buildings" ]]; then
			DATA_ROOT="$cand"
			break
		fi
	done
	if [[ -z "$DATA_ROOT" ]]; then
		echo "error: could not locate 9-city offline data pack (../data or ../../z-aero-window/data)" >&2
		exit 1
	fi
	echo "==> Syncing 9-city offline tiles, 40k buildings & 737 wing model from $DATA_ROOT to $TARGET:/opt/aero-window/ ..."
	ssh "$TARGET" "sudo mkdir -p /opt/aero-window/data/tiles /opt/aero-window/aero-2/data/tiles /opt/aero-window/aero-2/static /opt/aero-window/aero-3/data && sudo chown -R ${PI_USER}:${PI_USER} /opt/aero-window"
	rsync -a --info=progress2 "$DATA_ROOT/data/tiles/sentinel2" "$TARGET:/opt/aero-window/data/tiles/"
	rsync -a --info=progress2 "$DATA_ROOT/data/roads" "$TARGET:/opt/aero-window/data/"
	rsync -a --info=progress2 "$DATA_ROOT/aero-2/data/tiles/terrarium" "$DATA_ROOT/aero-2/data/tiles/viirs" "$TARGET:/opt/aero-window/aero-2/data/tiles/"
	rsync -a --info=progress2 "$DATA_ROOT/aero-2/static/models" "$TARGET:/opt/aero-window/aero-2/static/"
	rsync -a --info=progress2 "$DATA_ROOT/aero-3/data/buildings" "$TARGET:/opt/aero-window/aero-3/data/"
	for us_src in "../data/tiles/usgs_naip" "../../z-aero-window/data/tiles/usgs_naip"; do
		if [[ -d "$us_src" ]]; then
			echo "==> Syncing USGS NAIP z11-z15 US aerial imagery ($us_src)..."
			rsync -a --info=progress2 "$us_src" "$TARGET:/opt/aero-window/data/tiles/"
			break
		fi
	done
	for ub_src in "../data/buildings_usa" "../../z-aero-window/data/buildings_usa"; do
		if [[ -d "$ub_src" ]]; then
			echo "==> Syncing US 3D downtown skyline packs ($ub_src)..."
			rsync -a --info=progress2 "$ub_src" "$TARGET:/opt/aero-window/data/"
			break
		fi
	done
	for ur_src in "../data/roads_usa" "../../z-aero-window/data/roads_usa"; do
		if [[ -d "$ur_src" ]]; then
			rsync -a --info=progress2 "$ur_src" "$TARGET:/opt/aero-window/data/"
			break
		fi
	done
fi

echo "==> Installing systemd kiosk + OTA/USB updater on $TARGET ..."
ssh -t "$TARGET" bash -s -- "$PI_USER" "$AERO_ARGS" "$UPDATE_URL" "$REV" "$HARDEN" "${EXPLICIT_CFG:-0}" <<'EOF'
set -euo pipefail
PI_USER="$1"
AERO_ARGS="$2"
UPDATE_URL="$3"
REV="$4"
HARDEN="$5"
EXPLICIT_CFG="$6"

# Check required Vulkan, X11, and Audio/Video player runtime packages
MISSING=()
/sbin/ldconfig -p | grep -q 'libxkbcommon-x11.so.0' || MISSING+=(libxkbcommon-x11-0)
/sbin/ldconfig -p | grep -q 'libvulkan.so.1' || MISSING+=(libvulkan1)
[[ -f /usr/share/vulkan/icd.d/broadcom_icd.aarch64.json ]] || MISSING+=(mesa-vulkan-drivers)
command -v mpv >/dev/null 2>&1 || MISSING+=(mpv)
command -v ffmpeg >/dev/null 2>&1 || MISSING+=(ffmpeg)
if [[ ${#MISSING[@]} -gt 0 ]]; then
	echo "==> Installing missing Pi 5 runtime packages: ${MISSING[*]}"
	sudo apt-get update -qq
	sudo apt-get install -y --no-install-recommends "${MISSING[@]}"
fi

sudo install -m 0755 "$HOME/aero-rs-deploy/aero-rs" /usr/local/bin/aero-rs
sudo install -m 0755 "$HOME/aero-rs-deploy/aero-rs-updater.sh" /usr/local/bin/aero-rs-updater.sh
sudo install -m 0755 "$HOME/aero-rs-deploy/aero-rs-usb-update.sh" /usr/local/bin/aero-rs-usb-update.sh
sudo install -m 0755 "$HOME/aero-rs-deploy/harden-pi5.sh" /usr/local/bin/aero-rs-harden.sh
sudo mkdir -p /var/lib/aero-rs/media /media/aero /opt/aero-window/aero-3
sudo chown -R "${PI_USER}:${PI_USER}" /var/lib/aero-rs /opt/aero-window
echo "$REV" | sudo tee /var/lib/aero-rs/version >/dev/null

# Ensure bare X11 display server (`aero-xserver.service`) exists with DPMS & screen-blanking disabled (-s 0 -dpms)
# so TVs/projectors never blank after 10 minutes on fresh Raspberry Pi OS Lite installations!
if [[ ! -f /etc/systemd/system/aero-xserver.service ]]; then
	command -v xinit >/dev/null 2>&1 || sudo apt-get install -y --no-install-recommends xserver-xorg xserver-xorg-legacy x11-xserver-utils xinit
	sudo usermod -aG video,render,input,tty,audio "${PI_USER}" || true
	sudo mkdir -p /etc/X11
	sudo tee /etc/X11/Xwrapper.config >/dev/null <<XWRAP
allowed_users=anybody
needs_root_rights=yes
XWRAP
	sudo tee /etc/systemd/system/aero-xserver.service >/dev/null <<XUNIT
[Unit]
Description=Aero Window Bare X11 Display Server
After=systemd-user-sessions.service getty@tty1.service
Before=aero-rs.service
Conflicts=getty@tty1.service

[Service]
Type=simple
User=${PI_USER}
PAMName=login
TTYPath=/dev/tty1
TTYReset=yes
TTYVHangup=yes
ExecStart=/usr/bin/xinit /bin/bash -c 'xset s off -dpms s noblank 2>/dev/null || true; exec sleep infinity' -- :0 -s 0 -dpms -nolisten tcp vt1 -nocursor
Restart=always
RestartSec=4

[Install]
WantedBy=multi-user.target
XUNIT
	sudo systemctl disable getty@tty1.service 2>/dev/null || true
	sudo systemctl enable --now aero-xserver.service || true
elif grep -q "sleep infinity' -- :0 -nolisten" /etc/systemd/system/aero-xserver.service 2>/dev/null; then
	sudo sed -i "s|sleep infinity' -- :0 -nolisten|xset s off -dpms s noblank 2>/dev/null || true; exec sleep infinity' -- :0 -s 0 -dpms -nolisten|" /etc/systemd/system/aero-xserver.service
fi

# Scoped passwordless sudoers so `/admin` WiFi Assist (`nmcli`), OTA, firmware upload, rollback, clock-sync & reboot work cleanly
sudo tee /etc/sudoers.d/aero-rs >/dev/null <<SUDO
${PI_USER} ALL=(root) NOPASSWD: /usr/local/bin/aero-rs-updater.sh, /usr/bin/nmcli, /bin/systemctl restart aero-rs.service, /bin/systemctl reboot, /bin/date -u -s *
SUDO
sudo chmod 0440 /etc/sudoers.d/aero-rs

# USB pendrive zero-touch auto-mount & updater
sudo install -m 0644 "$HOME/aero-rs-deploy/99-aero-rs-usb.rules" /etc/udev/rules.d/99-aero-rs-usb.rules
sudo install -m 0644 "$HOME/aero-rs-deploy/aero-rs-usb-update.service" /etc/systemd/system/aero-rs-usb-update.service
sudo udevadm control --reload-rules || true

# Customize User/Group/XAUTHORITY for the SSH user
sed \
	-e "s/^User=.*/User=${PI_USER}/" \
	-e "s/^Group=.*/Group=${PI_USER}/" \
	-e "s|^Environment=XAUTHORITY=.*|Environment=XAUTHORITY=/home/${PI_USER}/.Xauthority|" \
	"$HOME/aero-rs-deploy/aero-rs.service" | sudo tee /etc/systemd/system/aero-rs.service >/dev/null

sudo install -m 0644 "$HOME/aero-rs-deploy/aero-rs-updater.service" /etc/systemd/system/aero-rs-updater.service
sudo install -m 0644 "$HOME/aero-rs-deploy/aero-rs-updater.timer" /etc/systemd/system/aero-rs-updater.timer

if [[ ! -f /etc/default/aero-rs || "$EXPLICIT_CFG" -eq 1 ]]; then
	sudo tee /etc/default/aero-rs >/dev/null <<ENV
# Flags passed to /usr/local/bin/aero-rs
AERO_ARGS="${AERO_ARGS}"
# Optional OTA manifest URL (JSON: {"version","url","sha256"})
AERO_UPDATE_URL="${UPDATE_URL}"
ENV
	echo "==> Wrote /etc/default/aero-rs (AERO_ARGS='${AERO_ARGS}')"
else
	echo "==> Keeping existing /etc/default/aero-rs"
fi

# Stop legacy Chromium kiosk & legacy Balena wifi-portal if present so only Xorg + aero-rs run
if systemctl is-active --quiet aero-kiosk 2>/dev/null; then
	echo "==> Stopping legacy Chromium aero-kiosk service..."
	sudo systemctl disable --now aero-kiosk || true
fi
if systemctl is-enabled --quiet aero-wifi-portal.service 2>/dev/null || systemctl is-active --quiet aero-wifi-portal.service 2>/dev/null; then
	echo "==> Disabling legacy aero-wifi-portal.service (superseded by built-in aero-rs WiFi Assist)..."
	sudo systemctl disable --now aero-wifi-portal.service || true
fi

if [[ "$HARDEN" -eq 1 ]]; then
	sudo /usr/local/bin/aero-rs-harden.sh
fi

sudo systemctl daemon-reload
sudo systemctl enable --now aero-rs.service aero-rs-updater.timer
sudo systemctl --no-pager --full status aero-rs.service | head -n 20
EOF

echo "==> Done! Follow live logs on the Pi with: ssh $TARGET journalctl -u aero-rs -f"
