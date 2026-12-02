#!/usr/bin/env bash
# Runs ON the Pi, as the kiosk's user. Copied by tools/kit.sh; results land beside this file.
#
#   bash aero-bench-rs/run.sh rust      [--place hyderabad] [--clock 12] [--alt 6500] [--weather scattered] [--seconds 600] [--uncapped]
#   bash aero-bench-rs/run.sh aero3     (same options): aero-3 with the layers `rust` draws (no clouds/trees/wing/moon/glow/frame)
#                                        (`rust` runs aero-rs with --clouds 0 --wing 0 to match)
#   bash aero-bench-rs/run.sh rustfull  (same options): every layer aero-rs has ported (clouds on)
#   bash aero-bench-rs/run.sh aero3ported (same options): aero-3 with only what aero-rs lacks off: pairs with rustfull
#   bash aero-bench-rs/run.sh aero3full (same options): aero-3 as the wall shows it, every layer on
#
# Same Pi, same place, same hour, same length; one after the other with a cool-down between.
# `rust` logs fps, p95 frame, CPU ms/frame, SoC temp and CPU% each second. `aero3` runs aero-3
# in the kiosk's own Chromium (flags from aero-3/tools/bench-kit.ts) with this binary's
# --watch beside it for temp and CPU, and samples aero-3's own fps from /api/status.
# Needs: tools/ship-pack.ts run once (the tiles), and for `aero3` the aero-3 bench kit in ~/aero-bench.
set -euo pipefail
# A dropped ssh must not end the run: ignore its hangup here and in every child, and `tee -p` keeps
# writing the log after the terminal is gone (a dead tee would kill aero-rs on its next println).
trap '' HUP
KIT="$(cd "$(dirname "$0")" && pwd)"
MODE="${1:?usage: run.sh rust|rustfull|aero3|aero3ported|aero3full [--place P] [--clock H] [--alt M] [--weather W] [--seat S] [--seconds S] [--uncapped]}"; shift
# The weather is pinned on both halves: unpinned, aero-3 asks for the live sky and deals a cloud
# count aero-rs cannot know. `scattered` is cover 1 on every tier, the deck as designed.
# The row too: each half runs in its own 10-min slot, and the visit's own row would differ.
PLACE=hyderabad CLOCK=12 ALT=6500 WEATHER=scattered SEAT=behind SECS=600 UNCAPPED=
while [[ $# -gt 0 ]]; do
	case "$1" in
		--place) PLACE="$2"; shift 2 ;;
		--clock) CLOCK="$2"; shift 2 ;;
		--alt) ALT="$2"; shift 2 ;;
		--weather) WEATHER="$2"; shift 2 ;;
		--seat) SEAT="$2"; shift 2 ;;
		--seconds) SECS="$2"; shift 2 ;;
		--uncapped) UNCAPPED=1; shift ;;
		*) echo "unknown $1" >&2; exit 1 ;;
	esac
done
APP="${AERO_DIR:-/opt/aero-window}/aero-3" # ship-pack's layout: ../data and ../aero-2/data resolve from here
STAMP="$(hostname)-$MODE-$PLACE-h$CLOCK-a$ALT-$WEATHER${UNCAPPED:+-uncapped}-$(date +%Y%m%d-%H%M)"
[[ "$MODE" =~ ^(rust|rustfull|aero3|aero3ported|aero3full)$ ]] || { echo "mode: rust, rustfull, aero3, aero3ported or aero3full" >&2; exit 1; }
[[ -d "$APP/../data/tiles/sentinel2" ]] || { echo "no tiles under $APP/..: run aero-3/tools/ship-pack.ts first" >&2; exit 1; }
# Checked before the kiosk stops. install.sh installs with --no-install-recommends, so neither is
# certain: winit panics without xkbcommon-x11, and wgpu without libvulkan falls back to GL quietly.
for lib in libxkbcommon-x11.so.0:libxkbcommon-x11-0 libvulkan.so.1:libvulkan1; do
	/sbin/ldconfig -p | grep -q "${lib%%:*}" || { echo "missing ${lib%%:*}: sudo apt install ${lib##*:}" >&2; exit 1; }
done

# aero.sudoers does not cover stopping the kiosk, so this asks for the kiosk user's password once.
# The trap restores the kiosk at the end; if sudo cannot (cache expired, ssh dropped with the tty),
# a root timer started now restores it anyway, so the pane is never left dark until the 04:00 reboot.
sudo -v || { echo "needs the kiosk user's sudo password: aero.sudoers does not allow systemctl stop" >&2; exit 1; }
SAFETY="aero-bench-restore-$$"
sudo systemd-run --quiet --unit "$SAFETY" --on-active="$((SECS + 900))" /bin/systemctl start aero-kiosk aero-updater.timer
# sudo's cache lapses after 15 min, and an aero3 run (server wait + 600 s) ends near that: keep it fresh.
(while sleep 60; do sudo -n -v 2>/dev/null; done) & KEEP=$!
restore() {
	kill ${BROWSER:-} ${SERVER:-} ${WATCH:-} ${KEEP:-} 2>/dev/null || true
	if sudo -n systemctl start aero-kiosk aero-updater.timer; then
		sudo -n systemctl stop "$SAFETY.timer" 2>/dev/null || true
		echo "kiosk and updater timer restored"
	else
		echo "could not sudo: the kiosk comes back by itself in $(((SECS + 900) / 60)) min of the start ($SAFETY)" >&2
	fi
}
trap restore EXIT
sudo systemctl stop aero-updater.timer aero-kiosk
echo "start $(vcgencmd measure_temp 2>/dev/null || true) $(vcgencmd get_throttled 2>/dev/null || true)"
cd "$APP"

if [[ "$MODE" == rust* ]]; then
	# `rust` draws what `aero3` draws (clouds off, as aero3's are; buildings on, as aero-3 cannot turn
	# them off); `rustfull` every ported layer.
	# --sec now: aero-3 plans from the wall clock, so the day's cloud seed and the visit's flight match it.
	LAYERS=(--clouds 0 --wing 0 --audio 0)
	[[ "$MODE" == rustfull ]] && LAYERS=(--audio 0)
	DISPLAY=:0 "$KIT/aero-rs" --place "$PLACE" --clock "$CLOCK" --alt "$ALT" --weather "$WEATHER" --seat "$SEAT" "${LAYERS[@]}" --sec "$(date +%s)" --seconds "$SECS" ${UNCAPPED:+--novsync} \
		--csv "$KIT/$STAMP.csv" | tee -p "$KIT/$STAMP.txt"
else
	[[ -x "$HOME/aero-bench/aero-3-server" ]] || { echo "no ~/aero-bench/aero-3-server: run aero-3/tools/bench-kit.ts <user>@<pi>" >&2; exit 1; }
	# No live kiosk state: the kiosk's pushed wall.json may carry a render `scale` (fewer pixels than
	# aero-rs draws), and health-check's thermal.json can shed resolution mid-run (kiosk.ts). Both
	# point at files that do not exist, so the server serves its defaults: scale 1, no shed.
	WALL_FILE="$KIT/no-wall.json" AERO_THERMAL_STATE_PATH="$KIT/no-thermal.json" \
		PORT=3300 NODE_ENV=production "$HOME/aero-bench/aero-3-server" > "$KIT/server.log" 2>&1 & SERVER=$!
	# /api/status is 503 until the server has bundled the page; a server that never gets there is no run.
	READY=
	for _ in $(seq 1 90); do curl -sf http://127.0.0.1:3300/api/status > /dev/null && { READY=1; break; }; sleep 2; done
	[[ -n "$READY" ]] || { echo "aero-3 server not ready after 180 s: see $KIT/server.log" >&2; exit 1; }
	# aero3: the layers `rust` draws. aero3ported: what aero-rs has ported (drop an =0 as each lands).
	LAYERS='&clouds=0&trees=0&wing=0&moon=0&glow=0&frame=0'
	[[ "$MODE" == aero3ported ]] && LAYERS='&trees=0&moon=0&glow=0&frame=0'
	[[ "$MODE" == aero3full ]] && LAYERS=''
	DISPLAY=:0 chromium --kiosk ${UNCAPPED:+--disable-gpu-vsync --disable-frame-rate-limit} --use-gl=angle --use-angle=gles --enable-webgl --ignore-gpu-blocklist \
		--enable-gpu-rasterization --enable-zero-copy --incognito --no-first-run --noerrdialogs --hide-scrollbars \
		--disable-session-crashed-bubble \
		"http://127.0.0.1:3300/?place=$PLACE&clock=$CLOCK&weather=$WEATHER&seat=$SEAT&blind=0&hud=0&audio=0&alt=$ALT$LAYERS" \
		> "$KIT/chromium.log" 2>&1 & BROWSER=$!
	"$KIT/aero-rs" --watch "$SECS" --csv "$KIT/$STAMP.csv" > "$KIT/$STAMP.txt" & WATCH=$!
	# aero-3's page posts Babylon's engine.getFps() (a rolling mean, not a median) every 30 s; keep every reading.
	for _ in $(seq 1 $((SECS / 30))); do
		sleep 30
		echo "$(date +%T) $(curl -s http://127.0.0.1:3300/api/status)" | tee -p -a "$KIT/$STAMP-fps.txt"
	done
	wait $WATCH || true
	tail -1 "$KIT/$STAMP.txt"
fi
echo "results: $KIT/$STAMP.*"
