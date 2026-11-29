#!/usr/bin/env bash
# Protocol v2 runner (see spikes/README.md): load-gated, interleaved, under Xvfb + Mesa software rendering.
# Run inside `nix develop .#spike` from the repository root:
#   nix develop .#spike -c bash spikes/bench-protocol.sh all [frames=600]      # 3 interleaved rounds x 4 frameworks
#   nix develop .#spike -c bash spikes/bench-protocol.sh <egui|iced|slint|gpui> <run 1..3> [frames=600]
# Rounds: 1 = egui iced slint gpui, 2 = iced slint gpui egui, 3 = slint gpui egui iced.
# Gate: a run starts when the 1-minute load is below GATE_LOAD (default 6); after GATE_WAIT seconds
# (default 300) it starts anyway. Output per run: spikes/<fw>/protocol-run<k>.json, .log and
# .load ("<load1 at start> <load1 at end> <waited seconds>").
set -euo pipefail
root=$(cd "$(dirname "$0")" && pwd)
gate_load=${GATE_LOAD:-6}
gate_wait=${GATE_WAIT:-300}

mesa=""
for p in ${PATH//:/ }; do
  if [ -f "${p%/bin}/share/vulkan/icd.d/lvp_icd.x86_64.json" ]; then mesa=${p%/bin}; break; fi
done
[ -n "$mesa" ] || { echo "mesa (lavapipe) not on PATH" >&2; exit 2; }
export VK_ICD_FILENAMES="$mesa/share/vulkan/icd.d/lvp_icd.x86_64.json"
export LD_LIBRARY_PATH="${LD_LIBRARY_PATH:-}:$mesa/lib"
export LIBGL_ALWAYS_SOFTWARE=1
export __EGL_VENDOR_LIBRARY_DIRS="$mesa/share/glvnd/egl_vendor.d"

load1() { cut -d' ' -f1 /proc/loadavg; }

# Waits until load1 < gate_load or gate_wait seconds passed. Sets $waited.
wait_for_gate() {
  waited=0
  while ! awk -v l="$(load1)" -v g="$gate_load" 'BEGIN { exit !(l < g) }'; do
    [ "$waited" -ge "$gate_wait" ] && return 0
    sleep 5; waited=$((waited + 5))
  done
}

run_one() { # fw k frames
  local fw=$1 k=$2 frames=$3
  cd "$root/$fw"
  local out="protocol-run$k.json"
  wait_for_gate
  local start_load
  start_load=$(load1)
  echo "[$fw] run $k start, load1=$start_load (waited ${waited}s)"
  case "$fw" in
    egui)
      xvfb-run -a -s '-screen 0 1600x1000x24' target/release/spike-egui \
        --renderer wgpu --bench --frames "$frames" --out "$out" 2>"protocol-run$k.log" ;;
    iced)
      ICED_BACKEND=wgpu xvfb-run -a -s '-screen 0 1600x1000x24' target/release/spike-iced \
        --bench --frames "$frames" --out "$out" 2>"protocol-run$k.log" ;;
    slint)
      xvfb-run -a -s '-screen 0 1600x1000x24' target/release/spike-slint \
        --bench --frames "$frames" --out "$out" 2>"protocol-run$k.log" ;;
    gpui)
      ./bench-xvfb.sh "$frames" "$out" 2>"protocol-run$k.log" >/dev/null ;;
    *) echo "unknown framework $fw" >&2; exit 2 ;;
  esac
  local end_load
  end_load=$(load1)
  echo "$start_load $end_load $waited" >"protocol-run$k.load"
  echo "[$fw] run $k done, load1 start=$start_load end=$end_load"
  cd "$root"
}

case "${1:?usage: bench-protocol.sh all|<fw> <run> [frames]}" in
  all)
    frames=${2:-600}
    schedule=(
      "1 egui" "1 iced" "1 slint" "1 gpui"
      "2 iced" "2 slint" "2 gpui" "2 egui"
      "3 slint" "3 gpui" "3 egui" "3 iced"
    )
    for item in "${schedule[@]}"; do
      run_one "${item#* }" "${item%% *}" "$frames"
    done ;;
  *) run_one "$1" "${2:?run index}" "${3:-600}" ;;
esac
