#!/usr/bin/env bash
# How late Brood gets when the machine is busy (ADR-1032): a 5 ms timer, a message there and
# back, and a spawn, a thousand of each, while other programs and Brood's own processes take
# every core. Takes all cores for about a minute. A report, not a gate: read an old and a new
# binary in turn, in one session.
#
#   scripts/busy-probe.sh [BROOD...]
set -uo pipefail
cd "$(dirname "$0")/.."
. scripts/lib/run-cap.sh
[ $# -gt 0 ] || set -- target/release-fast/brood
cores=$(nproc)
hogs=()
trap 'kill "${hogs[@]}" 2>/dev/null' EXIT
measure() { # label, own busy processes
  for binary in "${@:3}"; do
    echo "== $1: $binary"
    (ulimit -v "$RUN_CAP_KB"; BUSY=$2 timeout 120 "$binary" stress/busy_probe.blsp 2>&1 | grep ' us$')
  done
}
measure "nothing else running" 0 "$@"
measure "Brood takes every core" "$cores" "$@"
for _ in $(seq "$cores"); do sh -c 'while :; do :; done' & hogs+=($!); done
measure "other programs take every core" 0 "$@"
measure "both take every core" "$cores" "$@"
