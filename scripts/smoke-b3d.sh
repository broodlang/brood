#!/usr/bin/env bash
# `make smoke-b3d` — the DOWNSTREAM smoke for b3d: run b3d's gates against THIS tree's `nest`.
#
# b3d (github.com/broodlang/b3d, a sibling checkout at ../b3d) holds the 3D code the owner moved
# out of brood's runtime (handoff item 6: the hair, the cords, the skin centres) as Rust kernels
# of its own, called through `native/call` and its layouts. A change to `native/call`, a layout,
# `native/written` or the loader can break them, and nothing in brood's own gates calls them:
# b3d has no CI of its own. Its kernels each keep a Brood version beside them that b3d's tests
# hold them to, so the suite runs twice — with the library and without it (`B3D_NATIVE=0`) — and
# a kernel and its reference cannot part silently. The gates, one at a time:
#
#   1. cargo build --release in b3d's native/  — the kernel library (uncapped: a build)
#   2. nest check                              — zero warnings (exit 0)
#   3. nest test                               — the suite, with the library (~10 s locally)
#   4. B3D_NATIVE=0 nest test                  — the suite on the Brood versions (~2.5 min)
#
# Every run is capped (scripts/lib/run-cap.sh; CLAUDE.md "Build uncapped, run capped").
#
# Environment:
#   B3D_DIR     where b3d is (default: ../b3d, beside this repo)
#   NEST        which `nest` to use (default: the NEWEST of target/debug/nest,
#               target/release/nest, target/release-fast/nest; printed with its build)
#   SMOKE_ULIMIT_KB  the `ulimit -v` cap in KB (default: RUN_CAP_KB)
#
# `--require` makes a missing B3D_DIR a failure; by default it is a note and exit 0, so
# `make green-all` still works on a machine without the sibling checkout. CI's `downstream-b3d`
# job runs this script with `--require` on b3d at `B3D_REF`, checked out with the `B3D_TOKEN`
# secret (b3d is private).
set -u

root=$(cd "$(dirname "$0")/.." && pwd)
require=0
for arg in "$@"; do
  case "$arg" in
    --require) require=1 ;;
    *) echo "usage: $0 [--require]" >&2; exit 2 ;;
  esac
done

B3D_DIR=${B3D_DIR:-$root/../b3d}
. "$root/scripts/lib/run-cap.sh"
SMOKE_ULIMIT_KB=${SMOKE_ULIMIT_KB:-$RUN_CAP_KB}

fail=0
red()  { printf '  \033[31mFAIL\033[0m %s\n' "$1"; fail=$((fail+1)); }
ok()   { printf '  \033[32mok\033[0m   %s\n' "$1"; }
note() { printf '  \033[33m!\033[0m    %s\n' "$1"; }

echo "== downstream smoke: b3d against this tree's nest =="

if [ ! -f "$B3D_DIR/project.blsp" ]; then
  if [ "$require" = 1 ]; then
    red "no b3d checkout at $B3D_DIR (set B3D_DIR)"
    exit 1
  fi
  note "no b3d checkout at $B3D_DIR — skipping (set B3D_DIR, or clone github.com/broodlang/b3d beside this repo)"
  exit 0
fi
B3D_DIR=$(cd "$B3D_DIR" && pwd)

if [ -z "${NEST:-}" ]; then
  NEST=$(ls -t "$root"/target/debug/nest "$root"/target/release/nest "$root"/target/release-fast/nest 2>/dev/null | head -1 || true)
fi
if [ -z "${NEST:-}" ] || [ ! -x "$NEST" ]; then
  red "no nest binary found (build one: cargo build -p nest, or set NEST=...)"
  exit 1
fi
# (absolute: each step runs inside b3d)
NEST="$(cd "$(dirname "$NEST")" && pwd)/$(basename "$NEST")"
# …and first on PATH, for a b3d test that starts a child `nest run` by name: without it the
# child is whatever `nest` is installed (none on a CI runner, so the test failed there; an
# older build on a desktop, so it passed against the wrong binary).
PATH="$(dirname "$NEST"):$PATH"
export PATH

nest_version=$("$NEST" --version 2>/dev/null || echo "?")
tree_sha=$(git -C "$root" rev-parse --short HEAD 2>/dev/null || echo "?")
b3d_sha=$(git -C "$B3D_DIR" rev-parse --short HEAD 2>/dev/null || echo "?")
b3d_dirty=$(git -C "$B3D_DIR" status --porcelain 2>/dev/null | wc -l)
echo "  nest:  $NEST ($nest_version, built $(date -r "$NEST" '+%Y-%m-%d %H:%M'))"
echo "  brood: HEAD $tree_sha"
echo "  b3d:   $B3D_DIR @ $b3d_sha ($b3d_dirty modified files)"
case "$nest_version" in
  *"$tree_sha"*) ;;
  *) note "nest was built from a different commit than HEAD — rebuild (cargo build -p nest) if the tree moved" ;;
esac
echo

# One step, timed, its output shown; records ok/FAIL. `capped` runs it under the cap (a build
# must not be: the linker inherits it).
run_step() {
  local name=$1 capped=$2; shift 2
  local start end status
  start=$(date +%s)
  echo "-- $name"
  if [ "$capped" = capped ]; then
    ( ulimit -v "$SMOKE_ULIMIT_KB"; cd "$B3D_DIR" && "$@" )
  else
    ( cd "$B3D_DIR" && "$@" )
  fi
  status=$?
  end=$(date +%s)
  if [ "$status" = 0 ]; then
    ok "$name ($((end - start)) s)"
  else
    red "$name (exit $status, $((end - start)) s)"
  fi
}

run_step "b3d's kernels (cargo build --release in native/)" uncapped cargo build --release --manifest-path native/Cargo.toml
run_step "nest check" capped "$NEST" check
run_step "nest test (with the kernel library)" capped env -u B3D_NATIVE "$NEST" test
run_step "nest test (B3D_NATIVE=0: the Brood versions)" capped env B3D_NATIVE=0 "$NEST" test

echo
if [ "$fail" = 0 ]; then
  echo "smoke-b3d: all 4 gates green (b3d @ $b3d_sha, $nest_version)"
  exit 0
fi
echo "smoke-b3d: $fail of 4 gates FAILED (b3d @ $b3d_sha, $nest_version)"
exit 1
