#!/bin/bash
# Differential + crash fuzz runner. Generates N programs from a generator and runs
# each under the tree-walker (reference), VM-no-JIT, VM+JIT, and GC-stress; flags
# any output divergence, any "BAD" (oracle generators), or any crash (rc>128).
#
# Usage: scripts/fuzz/run.sh <generator> [count] [base-seed]
#   e.g. scripts/fuzz/run.sh metamorphic 300
# Build the armed binary first:
#   RUSTFLAGS="-C debug-assertions=on" cargo build --release --bin brood
# Each generator is a Brood script, run from this directory (where its `draws` module is):
#   brood generators/<g>.blsp -- <count> <base-seed> <outdir>
set -u
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BIN="${BROOD:-$ROOT/target/release/brood}"
GEN="$1"; N="${2:-200}"; BASE="${3:-0}"
GENERATOR="$ROOT/scripts/fuzz/generators/${GEN}.blsp"
[ -f "$GENERATOR" ] || { echo "no generator: $GENERATOR (have: $(ls "$ROOT"/scripts/fuzz/generators | sed 's/\.blsp$//' | tr '\n' ' '))"; exit 2; }
[ -x "$BIN" ] || { echo "no brood binary at $BIN — build it first"; exit 2; }
BIN="$(realpath "$BIN")" # `BROOD` may be relative, and the generator runs from another directory
WORK="$(mktemp -d "${TMPDIR:-/tmp}/brood-fuzz-${GEN}.XXXX")"
trap 'rm -rf "$WORK"' EXIT
(cd "$ROOT/scripts/fuzz" && "$BIN" "$GENERATOR" -- "$N" "$BASE" "$WORK") >/dev/null || { echo "generator $GEN failed"; exit 2; }
echo "running $GEN: $N programs x 4 engine configs ..."
# A differential is evidence only when the programs RUN: a program is STALE (and the run
# fails) when the reference engine reports an unbound symbol or prints nothing. Exempt:
# `checker` (a malformed `sig` is meant to be rejected; the unbound rule still applies) and
# `syntax` (random tokens — neither rule applies). Both are still held to "no crash".
expect_output=1; expect_bound=1
case "$GEN" in checker) expect_output=0;; syntax) expect_output=0; expect_bound=0;; esac
bad=0; div=0; crash=0; hang=0; checked=0; stale=0
for f in "$WORK"/*.blsp; do
  [ -f "$f" ] || continue # the generator wrote nothing: the glob itself
  tw=$(timeout 60 env BROOD_TIER=0 "$BIN" "$f" 2>"$WORK/tw.err"); tw_status=$?
  jt=$(timeout 60 "$BIN" "$f" 2>/dev/null); jt_status=$?
  nj=$(timeout 60 env BROOD_TIER=1 "$BIN" "$f" 2>/dev/null); nj_status=$?
  gs=$(timeout 90 env BROOD_GC_STRESS=1 BROOD_GC_VERIFY=1 "$BIN" "$f" 2>/dev/null); gs_status=$?
  checked=$((checked+1))
  # Every engine's status, not only its output: a program that prints nothing (most of
  # `syntax`) reads the same from an engine that crashed. An engine that ran out of time when
  # the reference did not has given no answer to compare.
  crashed=""
  for run in "tw $tw_status" "jit $jt_status" "nj $nj_status" "gs $gs_status"; do
    engine="${run% *}"; status="${run#* }"
    [ "$status" -gt 128 ] && crashed="$crashed $engine($status)"
    [ "$status" -eq 124 ] && [ "$tw_status" -ne 124 ] && { hang=$((hang+1)); echo "TIMEOUT $(basename "$f"): $engine"; }
  done
  [ -n "$crashed" ] && { crash=$((crash+1)); echo "CRASH $(basename "$f"):$crashed (kept in scripts/fuzz/)"; cp "$f" "$ROOT/scripts/fuzz/" 2>/dev/null; }
  if [ "$expect_bound" = 1 ] && grep -q "unbound symbol" "$WORK/tw.err"; then
    stale=$((stale+1)); [ $stale -le 3 ] && echo "STALE GENERATOR $(basename "$f"): $(grep -m1 -o 'unbound symbol: [^ ]*' "$WORK/tw.err")"
  elif [ "$expect_output" = 1 ] && [ -z "$tw" ]; then
    stale=$((stale+1)); [ $stale -le 3 ] && echo "STALE GENERATOR $(basename "$f"): printed nothing — $(grep -m1 'error' "$WORK/tw.err" | cut -c1-120)"
  fi
  echo "$jt" | grep -q "BAD" && { bad=$((bad+1)); echo "BAD $(basename "$f"): $(echo "$jt"|grep BAD|head -1)"; }
  if [ "$tw" != "$jt" ] || [ "$tw" != "$nj" ] || [ "$tw" != "$gs" ]; then
    div=$((div+1)); echo "DIVERGE $(basename "$f"): tw=${tw:0:50} jit=${jt:0:50} nj=${nj:0:50} gs=${gs:0:50}"
  fi
done
echo "=== $GEN: checked=$checked bad=$bad divergences=$div crashes=$crash timeouts=$hang stale=$stale ==="
# (at least: `metamorphic` writes several for each one asked for)
[ $checked -ge "$N" ] || { echo "$GEN wrote $checked programs of the $N asked for — not a pass"; exit 1; }
[ $stale -eq 0 ] && [ $bad -eq 0 ] && [ $div -eq 0 ] && [ $crash -eq 0 ] && [ $hang -eq 0 ]
