#!/usr/bin/env bash
# =============================================================================
# Aero Window (aero-rs) — Raspberry Pi 5 SD Card (`bootfs`) Provisioner
#
# Stages the pre-compiled Pi 5 `aarch64` `aero-rs` binary, Vulkan/X11 kiosk
# systemd units, USB pendrive auto-updater, and an idempotent cloud-init
# `runcmd` hook directly onto a mounted Raspberry Pi Imager SD card
# (`/Volumes/bootfs`), preserving your existing WiFi (`network-config`), SSH,
# user, and password hash untouched.
#
# Usage:
#   bash tools/provision-sd-card.sh --role center [--hostname aero-center] [--bootfs /Volumes/bootfs]
#   bash tools/provision-sd-card.sh --role left   [--hostname aero-left]   [--bootfs /Volumes/bootfs]
#   bash tools/provision-sd-card.sh --role right  [--hostname aero-right]  [--bootfs /Volumes/bootfs]
#   bash tools/provision-sd-card.sh --role solo   [--keep-hostname]        [--dry-run]
# =============================================================================
set -euo pipefail

cd "$(dirname "$0")/.."

export COPYFILE_DISABLE=1

BOOTFS="/Volumes/bootfs"
ROLE="center"
CUSTOM_HOSTNAME=""
KEEP_HOSTNAME=0
DRY_RUN=0
INCLUDE_DATA=1
REBUILD_DATA=0

while [[ $# -gt 0 ]]; do
	case "$1" in
		--bootfs) BOOTFS="$2"; shift 2 ;;
		--role) ROLE="$2"; shift 2 ;;
		--hostname) CUSTOM_HOSTNAME="$2"; shift 2 ;;
		--keep-hostname) KEEP_HOSTNAME=1; shift ;;
		--no-data) INCLUDE_DATA=0; shift ;;
		--rebuild-data) REBUILD_DATA=1; shift ;;
		--dry-run) DRY_RUN=1; shift ;;
		-h|--help)
			sed -n '2,16p' "$0"
			exit 0
			;;
		*)
			echo "unknown argument: $1" >&2
			exit 1
			;;
	esac
done

case "$ROLE" in
	center)
		DEFAULT_HOST="aero-center"
		AERO_ARGS="--role center --serve 3000 --beacon"
		UPDATE_URL=""
		;;
	left)
		DEFAULT_HOST="aero-left"
		AERO_ARGS="--role left --wall auto --audio 0"
		UPDATE_URL="http://aero-center.local:3000/api/firmware/manifest.json"
		;;
	right)
		DEFAULT_HOST="aero-right"
		AERO_ARGS="--role right --wall auto --audio 0"
		UPDATE_URL="http://aero-center.local:3000/api/firmware/manifest.json"
		;;
	solo)
		DEFAULT_HOST="aero-window"
		AERO_ARGS="--place hyderabad --clock live"
		UPDATE_URL=""
		;;
	*)
		echo "invalid --role '$ROLE' (expected center|left|right|solo)" >&2
		exit 1
		;;
esac

if [[ ! -d "$BOOTFS" ]]; then
	echo "error: SD card boot partition not mounted at $BOOTFS" >&2
	exit 1
fi
if [[ ! -f "$BOOTFS/kernel_2712.img" ]]; then
	echo "error: $BOOTFS does not contain kernel_2712.img (not a Raspberry Pi 5 OS bootfs?)" >&2
	exit 1
fi
if [[ ! -f "$BOOTFS/user-data" ]]; then
	echo "error: $BOOTFS/user-data not found (expected Raspberry Pi Imager cloud-init bootfs)" >&2
	exit 1
fi

if [[ ! -f dist/aero-rs ]]; then
	echo "==> Building Pi 5 aarch64 release bundle first..."
	bash tools/pi-deploy.sh --build-only
fi

if [[ "$INCLUDE_DATA" -eq 1 && ( ! -f dist/offline-data.tar.gz || "$REBUILD_DATA" -eq 1 ) ]]; then
	python3 tools/pack-offline-data.py dist/offline-data.tar.gz
fi

REV="$(cat dist/VERSION 2>/dev/null || echo unknown)"
CUR_HOST="$(grep -E '^hostname:' "$BOOTFS/user-data" | head -n1 | sed -E 's/^hostname:[[:space:]]*"?([^"]*)"?/\1/' || true)"
PI_USER="$(awk '/^[[:space:]]*name:[[:space:]]*/{gsub(/"/,"",$2); print $2; exit}' "$BOOTFS/user-data" || true)"
PI_USER="${PI_USER:-pi}"

TARGET_HOST="$CUR_HOST"
if [[ -n "$CUSTOM_HOSTNAME" ]]; then
	TARGET_HOST="$CUSTOM_HOSTNAME"
elif [[ "$KEEP_HOSTNAME" -eq 0 ]]; then
	TARGET_HOST="$DEFAULT_HOST"
fi

echo "========================================================"
echo "  Aero Window (aero-rs) · Pi 5 SD Card Provisioner"
echo "========================================================"
echo "  SD Bootfs : $BOOTFS"
echo "  Pi 5 Kernel: kernel_2712.img (verified)"
echo "  Pi User   : $PI_USER"
echo "  Hostname  : ${CUR_HOST:-unknown} -> ${TARGET_HOST}"
echo "  Wall Role : $ROLE"
echo "  AERO_ARGS : $AERO_ARGS"
echo "  Firmware  : dist/aero-rs ($REV)"
echo "  Mode      : $([[ "$DRY_RUN" -eq 1 ]] && echo "DRY-RUN (no writes to SD card)" || echo "WRITE TO SD CARD")"
echo "========================================================"

if [[ "$DRY_RUN" -eq 1 ]]; then
	echo "==> Dry-run checks passed! Remove --dry-run to stage onto $BOOTFS."
	exit 0
fi

BUNDLE="$BOOTFS/aero-rs"
mkdir -p "$BUNDLE"

cp dist/aero-rs \
	dist/VERSION \
	tools/run.sh \
	tools/aero-rs.service \
	tools/aero-rs-updater.sh \
	tools/aero-rs-updater.service \
	tools/aero-rs-updater.timer \
	tools/99-aero-rs-usb.rules \
	tools/aero-rs-usb-update.service \
	tools/aero-rs-usb-update.sh \
	tools/harden-pi5.sh \
	"$BUNDLE/"

for pub in "$HOME/.ssh/id_ed25519.pub" "$HOME/.ssh/id_rsa.pub"; do
	if [[ -f "$pub" ]]; then
		cp "$pub" "$BUNDLE/host_ssh.pub"
		break
	fi
done

if [[ "$INCLUDE_DATA" -eq 1 && -f dist/offline-data.tar.gz ]]; then
	AVAIL_MB="$(df -Pm "$BOOTFS" | awk 'NR==2 {print $4}')"
	DATA_MB="$(du -m dist/offline-data.tar.gz | awk '{print $1}')"
	if [[ -f "$BUNDLE/offline-data.tar.gz" ]]; then
		OLD_MB="$(du -m "$BUNDLE/offline-data.tar.gz" | awk '{print $1}')"
		AVAIL_MB=$((AVAIL_MB + OLD_MB))
	fi
	if [[ "$AVAIL_MB" -ge $((DATA_MB + 40)) ]]; then
		echo "==> Embedding complete 9-city offline map & 48k 3D building pack (${DATA_MB} MiB) onto SD card..."
		cp dist/offline-data.tar.gz "$BUNDLE/offline-data.tar.gz"
	else
		echo "==> Note: $BOOTFS has ${AVAIL_MB} MiB free (need $((DATA_MB + 40)) MiB); skipping embedded offline-data.tar.gz (use pi-deploy.sh --sync-data after boot)"
	fi
fi

cat > "$BUNDLE/aero-rs.default" <<EOF
# Auto-generated by tools/provision-sd-card.sh (role=${ROLE})
AERO_ROLE="${ROLE}"
AERO_ARGS="${AERO_ARGS}"
AERO_UPDATE_URL="${UPDATE_URL}"
EOF

cat > "$BUNDLE/aero-xserver.service" <<EOF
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
EOF

cat > "$BUNDLE/firstboot-aero-rs.sh" <<'EOF'
#!/usr/bin/env bash
# First-boot Raspberry Pi 5 installer invoked by cloud-init `runcmd`.
set -euo pipefail
exec > >(tee -a /var/log/aero-rs-firstboot.log) 2>&1
echo "==> [$(date -Is)] Starting Aero Window (aero-rs) Pi 5 first-boot setup..."

SRC=""
for d in /boot/firmware/aero-rs /boot/aero-rs; do
	if [[ -f "$d/aero-rs" ]]; then
		SRC="$d"
		break
	fi
done
if [[ -z "$SRC" ]]; then
	echo "error: aero-rs bundle not found in /boot/firmware/aero-rs"
	exit 1
fi

PI_USER="$(awk -F: '$3 >= 1000 && $3 < 60000 {print $1; exit}' /etc/passwd)"
PI_USER="${PI_USER:-pi}"

# 1. Ensure root ext4 filesystem is grown to the full SD/NVMe partition before unpacking 425 MB of maps
ROOT_DEV="$(findmnt -n -o SOURCE / 2>/dev/null || true)"
ROOT_MB="$(df -Pm / | awk 'NR==2 {print $2}')"
if [[ -n "$ROOT_DEV" && "${ROOT_MB:-99999}" -lt 8000 ]] && command -v resize2fs >/dev/null 2>&1; then
	echo "==> Growing root filesystem ($ROOT_DEV, currently ${ROOT_MB} MiB)..."
	resize2fs "$ROOT_DEV" || true
fi

# 2. Unpack embedded 9-city offline tiles, USGS z15 aerials, 48k 3D buildings & 737 wing (100% offline!)
mkdir -p /var/lib/aero-rs/media /media/aero /opt/aero-window/aero-3
if [[ -f "$SRC/offline-data.tar.gz" ]]; then
	echo "==> Unpacking embedded 9-city offline dataset into /opt/aero-window/ ..."
	if tar -xzf "$SRC/offline-data.tar.gz" -C /opt/aero-window; then
		echo "==> Unpacked 9-city offline dataset cleanly; reclaiming bootfs space..."
		rm -f "$SRC/offline-data.tar.gz" || true
	fi
fi

# 3. Install aero-rs binary, systemd units, udev USB updater, and scoped nmcli sudoers FIRST
#    (before touching apt/network, so transient first-boot WiFi hiccups can NEVER leave the Pi unconfigured!)
usermod -aG sudo,adm,video,render,input,tty,audio,netdev "$PI_USER" 2>/dev/null || true
mkdir -p /etc/X11
cat > /etc/X11/Xwrapper.config <<XWRAP
allowed_users=anybody
needs_root_rights=yes
XWRAP

install -m 0755 "$SRC/aero-rs" /usr/local/bin/aero-rs
install -m 0755 "$SRC/aero-rs-updater.sh" /usr/local/bin/aero-rs-updater.sh
install -m 0755 "$SRC/aero-rs-usb-update.sh" /usr/local/bin/aero-rs-usb-update.sh
install -m 0755 "$SRC/harden-pi5.sh" /usr/local/bin/aero-rs-harden.sh
install -m 0644 "$SRC/aero-rs.default" /etc/default/aero-rs
install -m 0644 "$SRC/aero-xserver.service" /etc/systemd/system/aero-xserver.service
install -m 0644 "$SRC/99-aero-rs-usb.rules" /etc/udev/rules.d/99-aero-rs-usb.rules
install -m 0644 "$SRC/aero-rs-usb-update.service" /etc/systemd/system/aero-rs-usb-update.service
install -m 0644 "$SRC/aero-rs-updater.service" /etc/systemd/system/aero-rs-updater.service
install -m 0644 "$SRC/aero-rs-updater.timer" /etc/systemd/system/aero-rs-updater.timer

chown -R "${PI_USER}:${PI_USER}" /var/lib/aero-rs /opt/aero-window
cp "$SRC/VERSION" /var/lib/aero-rs/version || true
if [[ -f "$SRC/host_ssh.pub" && -d "/home/${PI_USER}" ]]; then
	mkdir -p "/home/${PI_USER}/.ssh"
	chmod 700 "/home/${PI_USER}/.ssh"
	PUB_KEY="$(cat "$SRC/host_ssh.pub")"
	grep -qxF "$PUB_KEY" "/home/${PI_USER}/.ssh/authorized_keys" 2>/dev/null || echo "$PUB_KEY" >> "/home/${PI_USER}/.ssh/authorized_keys"
	chmod 600 "/home/${PI_USER}/.ssh/authorized_keys"
	chown -R "${PI_USER}:${PI_USER}" "/home/${PI_USER}/.ssh"
fi

cat > /etc/sudoers.d/aero-rs <<SUDO
${PI_USER} ALL=(root) NOPASSWD: /usr/local/bin/aero-rs-updater.sh, /usr/bin/nmcli, /bin/systemctl restart aero-rs.service, /bin/systemctl reboot, /bin/date -u -s *
SUDO
chmod 0440 /etc/sudoers.d/aero-rs

sed \
	-e "s/^User=.*/User=${PI_USER}/" \
	-e "s/^Group=.*/Group=${PI_USER}/" \
	-e "s|^Environment=XAUTHORITY=.*|Environment=XAUTHORITY=/home/${PI_USER}/.Xauthority|" \
	"$SRC/aero-rs.service" > /etc/systemd/system/aero-rs.service

systemctl daemon-reload
systemctl set-default multi-user.target || true
systemctl disable --now lightdm.service 2>/dev/null || true
systemctl disable getty@tty1.service || true
systemctl disable --now aero-wifi-portal.service 2>/dev/null || true
systemctl enable aero-xserver.service aero-rs.service aero-rs-updater.timer

# 4. Install X11 + Mesa V3D Vulkan + mpv/ffmpeg runtime packages (resilient retry, non-fatal if air-gapped)
for _ in $(seq 1 25); do
	if ping -c1 -W1 deb.debian.org >/dev/null 2>&1 || ping -c1 -W1 archive.raspberrypi.com >/dev/null 2>&1; then
		break
	fi
	sleep 2
done

export DEBIAN_FRONTEND=noninteractive
PKGS=(
	cage
	mesa-vulkan-drivers
	libvulkan1
	libxkbcommon0
	mpv
	ffmpeg
	avahi-daemon
	network-manager
	rsync
	curl
	ca-certificates
)
for attempt in 1 2; do
	apt-get update -qq || true
	if apt-get install -y --fix-missing --no-install-recommends "${PKGS[@]}"; then
		break
	fi
	echo "==> apt-get attempt ${attempt} incomplete; retrying in 5s..."
	sleep 5
done

#re-apply group membership & PipeWire user linger
usermod -aG sudo,adm,video,render,input,tty,audio,netdev "$PI_USER" 2>/dev/null || true
loginctl enable-linger "$PI_USER" 2>/dev/null || true

systemctl enable --now avahi-daemon.service aero-rs-updater.timer || true
if command -v cage >/dev/null 2>&1; then
	systemctl disable --now aero-xserver.service 2>/dev/null || true
	systemctl restart aero-rs.service || true
elif command -v xinit >/dev/null 2>&1; then
	systemctl restart aero-xserver.service || true
	if [[ -d /opt/aero-window/data/tiles/sentinel2 ]]; then
		systemctl restart aero-rs.service || true
	fi
elif command -v nmcli >/dev/null 2>&1; then
	# Air-gapped first boot before Xorg apt install: bring up Aero-Window hotspot so installer can SSH/join!
	if ! ip -4 addr show wlan0 2>/dev/null | grep -q "inet "; then
		nmcli dev wifi hotspot ifname wlan0 con-name aero-cabin-hotspot ssid Aero-Window password aerowindow || true
		nmcli connection modify aero-cabin-hotspot ipv4.addresses 10.42.0.1/24 2>/dev/null || true
		nmcli connection up aero-cabin-hotspot || true
	fi
fi
echo "==> [$(date -Is)] Aero Window Pi 5 first-boot setup complete!"
EOF
chmod +x "$BUNDLE/firstboot-aero-rs.sh"

# Back up original user-data once before patching hostname / runcmd
if [[ ! -f "$BOOTFS/user-data.aero-orig" ]]; then
	cp -p "$BOOTFS/user-data" "$BOOTFS/user-data.aero-orig"
	echo "==> Backed up user-data -> user-data.aero-orig"
fi

# Update hostname if requested
if [[ -n "$TARGET_HOST" && "$TARGET_HOST" != "$CUR_HOST" ]]; then
	python3 - "$BOOTFS/user-data" "$TARGET_HOST" <<'PY'
import re, sys
path, host = sys.argv[1], sys.argv[2]
txt = open(path, "r", encoding="utf-8").read()
txt = re.sub(r'^hostname:\s*.*$', f'hostname: "{host}"', txt, count=1, flags=re.M)
open(path, "w", encoding="utf-8").write(txt)
PY
fi

# Append firstboot-aero-rs.sh to cloud-init runcmd idempotently
if ! grep -q "firstboot-aero-rs.sh" "$BOOTFS/user-data"; then
	cat >> "$BOOTFS/user-data" <<'YAML'
  - [ /bin/bash, -c, "if [ -x /boot/firmware/aero-rs/firstboot-aero-rs.sh ]; then /boot/firmware/aero-rs/firstboot-aero-rs.sh; elif [ -x /boot/aero-rs/firstboot-aero-rs.sh ]; then /boot/aero-rs/firstboot-aero-rs.sh; fi" ]
YAML
fi

# Bump cloud-init instance-id in BOTH meta-data and cmdline.txt (`ds=nocloud;i=...`) so even an SD card
# that was previously booted in Raspberry Pi OS ALWAYS re-runs cloud-init `runcmd` (`firstboot-aero-rs.sh`)!
NEW_IID="aero-rs-$(date +%s)"
if [[ -f "$BOOTFS/meta-data" ]]; then
	[[ -f "$BOOTFS/meta-data.aero-orig" ]] || cp -p "$BOOTFS/meta-data" "$BOOTFS/meta-data.aero-orig"
	python3 - "$BOOTFS/meta-data" "$NEW_IID" <<'PY'
import re, sys
p, iid = sys.argv[1], sys.argv[2]
txt = open(p, "r", encoding="utf-8").read()
if re.search(r'^instance-id:', txt, flags=re.M):
    txt = re.sub(r'^instance-id:\s*.*$', f'instance-id: {iid}', txt, count=1, flags=re.M)
else:
    txt = f"instance-id: {iid}\n" + txt
open(p, "w", encoding="utf-8").write(txt)
PY
fi
if [[ -f "$BOOTFS/cmdline.txt" ]] && grep -q "ds=nocloud" "$BOOTFS/cmdline.txt"; then
	[[ -f "$BOOTFS/cmdline.txt.aero-orig" ]] || cp -p "$BOOTFS/cmdline.txt" "$BOOTFS/cmdline.txt.aero-orig"
	python3 - "$BOOTFS/cmdline.txt" "$NEW_IID" <<'PY'
import re, sys
p, iid = sys.argv[1], sys.argv[2]
txt = open(p, "r", encoding="utf-8").read()
if re.search(r'ds=nocloud;i=[^\s]+', txt):
    txt = re.sub(r'ds=nocloud;i=[^\s]+', f'ds=nocloud;i={iid}', txt, count=1)
else:
    txt = re.sub(r'ds=nocloud', f'ds=nocloud;i={iid}', txt, count=1)
open(p, "w", encoding="utf-8").write(txt)
PY
	echo "==> Bumped cloud-init instance-id -> ${NEW_IID} (forces firstboot-aero-rs.sh even on previously booted SD cards)"
fi

dot_clean -m "$BOOTFS" 2>/dev/null || true
sync
echo "==> Provisioned $BOOTFS for role='${ROLE}' (hostname='${TARGET_HOST}.local')!"
if [[ -f "$BUNDLE/offline-data.tar.gz" ]]; then
	echo "==> Embedded complete 9-city offline dataset on SD card — flies standalone on first boot!"
else
	echo "==> Once the Pi boots onto WiFi, push the 9-city offline tile & 48k-building data pack once via:"
	echo "      bash tools/pi-deploy.sh ${PI_USER}@${TARGET_HOST}.local --role ${ROLE} --sync-data"
fi
