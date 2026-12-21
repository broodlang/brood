#!/bin/bash
# Run every GC/VM/JIT stress program under the most aggressive config
# (GC_STRESS + GC_VERIFY + RT_GC_FLOOR: minor collection at every safepoint AND
# forced RUNTIME compaction) and the tree-walker; flag any crash/tripwire/divergence.
#
# What passes. Every program here runs to its end and exits 0: none needs a peer, the
# time-boxed ones stop themselves (soak_selfcheck after SOAK_SECS, decay_isolate after SECS —
# both set below the timeout here, their own defaults are an hour and three minutes), and
# none ends on a deliberate error (the crashes they provoke are in child processes). So
# a run is good ONLY on exit 0 with no tripwire line and no self-check failure. Anything
# else is bad: a signal (>128), a timeout (124 — a hang under stress is a finding, not
# noise; raise STRESS_TIMEOUT if a program is legitimately slower), a binary that will not
# start (126/127), an uncaught Brood error (1), a `TOTAL-BAD:` above 0 (gc_lifecycle) or an
# `ERROR at iteration` (soak_selfcheck).
set -u
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BIN="${BROOD:-$ROOT/target/release/brood}"
TIMEOUT="${STRESS_TIMEOUT:-300}"
# The time boxes, inside TIMEOUT so a program that stops itself is never read as a hang.
STRESS_ENV="${STRESS_ENV:-SOAK_SECS=120 SECS=60 MAXSECS=60}"
if [ ! -x "$BIN" ]; then
  echo "stress.sh: no brood binary at $BIN (build it, or set BROOD=)" >&2
  exit 2
fi
bad=0
ran=0
for f in "$ROOT"/scripts/fuzz/stress/*.blsp; do
  [ -f "$f" ] || continue
  ran=$((ran+1))
  n=$(basename "$f")
  g=$(env $STRESS_ENV BROOD_GC_STRESS=1 BROOD_GC_VERIFY=1 BROOD_RT_GC_FLOOR=1 timeout "$TIMEOUT" "$BIN" "$f" 2>&1); grc=$?
  trip=$(echo "$g" | grep -iE "use-after-GC|is from epoch|\[jit-verify\] STALE|GC-VERIFY|cannot unwind|panicked" | head -1)
  selfcheck=$(echo "$g" | grep -E "^ERROR at iteration|TOTAL-BAD: *[1-9]" | head -1)
  case $grc in
    0) ;;
    124) echo "TIMEOUT $n after ${TIMEOUT}s"; bad=$((bad+1)) ;;
    126|127) echo "NO-START $n rc=$grc: $(echo "$g" | head -1)"; bad=$((bad+1)) ;;
    *) if [ "$grc" -gt 128 ]; then
         echo "CRASH $n sig=$((grc-128))"
       else
         echo "FAILED $n rc=$grc: $(echo "$g" | grep -iE "error" | head -1)"
       fi
       bad=$((bad+1)) ;;
  esac
  [ -n "$trip" ] && { echo "TRIPWIRE $n: $trip"; bad=$((bad+1)); }
  [ -n "$selfcheck" ] && { echo "SELF-CHECK $n: $selfcheck"; bad=$((bad+1)); }
  echo "  $n: rc=$grc $(echo "$g" | grep -iE 'storm|result|TOTAL-BAD' | head -1)"
done
[ "$ran" -eq 0 ] && { echo "stress.sh: no programs under scripts/fuzz/stress/"; bad=$((bad+1)); }
echo "=== STRESS DONE ran=$ran bad=$bad ==="
[ "$bad" -eq 0 ]
