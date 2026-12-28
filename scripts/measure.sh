#!/bin/bash
# Repeatable resource measurements for Rogue Launcher.
#
# Usage:
#   ./scripts/measure.sh <label> [bp|desktop] [seconds]
#
# Builds nothing: run `cargo build --release` first. The script launches the
# already-built binary, lets it settle, then samples for <seconds>:
#   * CPU%            from /proc/<pid>/stat (utime+stime)
#   * wakeups/s       voluntary context switches (a proxy for main-loop wakeups)
#   * RSS             VmRSS at the start and end of the window
#   * threads, binary size, "window ready" startup time from the log
#
# For the desktop mode the settings are read from XDG_CONFIG_HOME, so a static
# cover profile can be measured without touching the real config:
#   XDG_CONFIG_HOME=/tmp/measure-cfg ./scripts/measure.sh static desktop 10
#
# Set `ROGUE_LAUNCHER_GAMEPAD_DEVICE` to a FIFO to include the controller wakeup
# path (see AUDIT.md for the virtual-pad harness).
set -u
LABEL=${1:-run}
MODE=${2:-bp}
SECS=${3:-10}
BIN=${ROGUE_LAUNCHER_BIN:-$(dirname "$0")/../target/release/rogue-launcher}
LOG=${TMPDIR:-/tmp}/rogue-launcher-measure-$LABEL.log
ARGS=()
[ "$MODE" = "bp" ] && ARGS=(--big-picture)

"$BIN" "${ARGS[@]}" >"$LOG" 2>&1 &
PID=$!
sleep 6
if [ ! -d "/proc/$PID" ]; then
  echo "launcher exited early; see $LOG" >&2
  exit 1
fi
read -r U1 S1 < <(awk '{print $14, $15}' "/proc/$PID/stat")
R1=$(awk '/VmRSS/{print $2}' "/proc/$PID/status")
T1=$(awk '/^Threads/{print $2}' "/proc/$PID/status")
V1=$(awk '/^voluntary_ctxt_switches/{print $2}' "/proc/$PID/status")
N1=$(awk '/^nonvoluntary_ctxt_switches/{print $2}' "/proc/$PID/status")
sleep "$SECS"
read -r U2 S2 < <(awk '{print $14, $15}' "/proc/$PID/stat")
R2=$(awk '/VmRSS/{print $2}' "/proc/$PID/status")
V2=$(awk '/^voluntary_ctxt_switches/{print $2}' "/proc/$PID/status")
N2=$(awk '/^nonvoluntary_ctxt_switches/{print $2}' "/proc/$PID/status")
kill "$PID" 2>/dev/null
sleep 0.4
HZ=$(getconf CLK_TCK)
CPU=$(awk -v u1="$U1" -v s1="$S1" -v u2="$U2" -v s2="$S2" -v hz="$HZ" -v secs="$SECS" \
  'BEGIN{printf "%.1f", ((u2+s2)-(u1+s1))/hz/secs*100}')
CS=$(awk -v a="$V1" -v b="$V2" -v secs="$SECS" 'BEGIN{printf "%.1f", (b-a)/secs}')
NCS=$(awk -v a="$N1" -v b="$N2" -v secs="$SECS" 'BEGIN{printf "%.1f", (b-a)/secs}')
SIZE=$(stat -c%s "$BIN")
START=$(grep -o "window ready in [0-9.]*ms" "$LOG" | tail -1 | grep -o "[0-9.]*")
echo "label=$LABEL mode=$MODE secs=$SECS cpu_pct=$CPU wakeups_per_s=$CS nonvoluntary_per_s=$NCS rss_kib=$R1->$R2 threads=$T1 bin_bytes=$SIZE startup_ms=${START:-?}"
