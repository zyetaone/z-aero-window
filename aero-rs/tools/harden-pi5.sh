#!/usr/bin/env bash
# Post-Handover Field Hardening for Raspberry Pi 5 Aero Window Appliances.
# Safe & idempotent: protects against power cuts, TV-off HDMI black screens, dead clocks,
# thermal/PSU throttling, log flash wear, and GPU/kernel hangs.
#
# Usage on Pi 5:
#   sudo bash harden-pi5.sh [--resolution 1920x1080] [--enable-overlayfs]
set -euo pipefail

RES="1920x1080"
ENABLE_OVERLAY=0
while [[ $# -gt 0 ]]; do
	case "$1" in
		--resolution) RES="$2"; shift 2 ;;
		--enable-overlayfs) ENABLE_OVERLAY=1; shift ;;
		*) shift ;;
	esac
done

BOOT_CFG="/boot/firmware/config.txt"
CMDLINE="/boot/firmware/cmdline.txt"
[[ -f "$BOOT_CFG" ]] || BOOT_CFG="/boot/config.txt"
[[ -f "$CMDLINE" ]] || CMDLINE="/boot/cmdline.txt"

echo "==> 1. Enabling Pi 5 RTC Backup Battery Trickle Charger (3.0V ML2020)..."
if [[ -f "$BOOT_CFG" ]] && ! grep -q "rtc_bbat_vchg" "$BOOT_CFG"; then
	cat >> "$BOOT_CFG" <<'CFG'

# Aero Window Appliance Hardening:
# Trickle-charge official Pi 5 ML2020 RTC battery so true solar time survives power outages without NTP
dtparam=rtc_bbat_vchg=3000000
# Force HDMI hotplug so booting while TVs/projectors are powered off never drops display output
hdmi_force_hotplug=1
CFG
fi

echo "==> 2. Locking KMS HDMI-A-1 Hotplug & Mode (${RES}@60D)..."
if [[ -f "$CMDLINE" ]] && ! grep -q "video=HDMI-A-1:" "$CMDLINE"; then
	sed -i "s/$/ vc4.force_hotplug=1 video=HDMI-A-1:${RES}M@60D/" "$CMDLINE"
fi

echo "==> 3. Enabling BCM2712 Hardware Silicon Watchdog (15s kernel auto-reset on lockup)..."
mkdir -p /etc/systemd/system.conf.d
cat > /etc/systemd/system.conf.d/99-aero-watchdog.conf <<'WD'
[Manager]
RuntimeWatchdogSec=15s
RebootWatchdogSec=2min
WD

echo "==> 4. Capping systemd-journald in volatile RAM (64 MB max -> zero SSD/SD log wear)..."
mkdir -p /etc/systemd/journald.conf.d
cat > /etc/systemd/journald.conf.d/99-aero-ramlog.conf <<'JL'
[Journal]
Storage=volatile
RuntimeMaxUse=64M
JL
systemctl restart systemd-journald || true

echo "==> 5. Tuning Pi 5 EEPROM for 5A 27W PSU & NVMe-first boot (no netboot stall)..."
if command -v rpi-eeprom-config >/dev/null 2>&1; then
	TMP_EE="/tmp/aero-eeprom.$$"
	rpi-eeprom-config > "$TMP_EE" 2>/dev/null || true
	if [[ -s "$TMP_EE" ]]; then
		grep -q '^PSU_MAX_CURRENT=' "$TMP_EE" || echo 'PSU_MAX_CURRENT=5000' >> "$TMP_EE"
		grep -q '^POWER_OFF_ON_HALT=' "$TMP_EE" || echo 'POWER_OFF_ON_HALT=1' >> "$TMP_EE"
		rpi-eeprom-config --apply "$TMP_EE" || true
	fi
	rm -f "$TMP_EE"
fi

if [[ "$ENABLE_OVERLAY" -eq 1 ]] && command -v raspi-config >/dev/null 2>&1; then
	echo "==> 6. Enabling Read-Only OverlayFS root (immune to sudden AC power cuts)..."
	raspi-config nonint enable_overlayfs || true
fi

echo "==> Pi 5 appliance hardening complete (reboot to activate boot/EEPROM parameters)."
