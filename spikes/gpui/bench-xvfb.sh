#!/usr/bin/env bash
# Runs the GPUI spike benchmark under Xvfb + Mesa lavapipe (inside `nix develop .#spike`).
# usage: bench-xvfb.sh [frames] [out.json] [extra spike-gpui args]
#
# GPUI's X11 backend only starts its frame timer after it handles MapNotify,
# which it misses without a window manager, so the window is unmapped and
# mapped once with xdotool. Wall-clock results are software-rendering numbers.
set -euo pipefail
frames=${1:-600}
out=${2:-bench.json}
shift $(( $# > 2 ? 2 : $# ))

icd=""
for p in ${PATH//:/ }; do
  f="${p%/bin}/share/vulkan/icd.d/lvp_icd.x86_64.json"
  if [ -f "$f" ]; then icd=$f; break; fi
done
export VK_ICD_FILENAMES=${VK_ICD_FILENAMES:-$icd}
size=${SPIKE_WINDOW:-1600x1000}

inner() {
  target/release/spike-gpui --bench --frames "$frames" --out "$out" "$@" &
  local pid=$! w=""
  for _ in $(seq 1 100); do
    w=$(xdotool search --name "Disk Analyzer" | head -1) && [ -n "$w" ] && break
    sleep 0.1
  done
  sleep 1
  xdotool windowunmap "$w"
  xdotool windowmap "$w"
  wait "$pid"
}
export -f inner
export frames out
xvfb-run -a -s "-screen 0 ${size}x24" bash -c 'inner "$@"' _ "$@"
