#!/usr/bin/env bash
# `make check-corpora` — STATICALLY check every Brood tree outside :source-paths for names
# that do not resolve.
#
# The trees here (examples/, stress/, scripts/fuzz/stress/, breakage/) already have gates —
# `make check-examples`, `make check-stress`, `make breakagetests` — but all three work by
# RUNNING the programs and failing on `unbound symbol`. That only ever catches a dead name on
# an EXECUTED path, and these corpora are full of branches a given run does not take: an
# `(if ...)` arm, a `catch` body, a case behind a `when`, a helper the harness only calls for
# one size of input.
#
# The difference is not theoretical. On 2026-08-27, with all three runtime gates green, a
# static pass over the same files found **74** unresolvable names: 31 `rem`, 11 `quot`,
# `min`/`max`/`floor`/`->fixed`, `whereis`, `read-string`, and the whole `table-*` family in
# `stress/check_corpus/` — every one a rename wave nobody had followed here, sitting on a path
# no run had taken. That is the KI-68 shape again (a gate that passes because it never looked)
# and this closes it.
#
# The bar is **zero `unbound symbol`**, not zero warnings — deliberately. These corpora exist
# to be adversarial: `breakage/` tries to break the runtime, `stress/check_corpus/` feeds the
# checker programs that must run clean, and style lints on generated or deliberately-awful
# code are noise. An unbound name is never noise: the file names something that does not
# exist, so it is either rot or it is dynamic. If it is genuinely dynamic (a global created by
# `eval` or `system/reload-defs` — see `chaos_eval_wormhole.blsp`), say so in the file with
# `(check-allow :unbound …)` rather than leaving the gate to guess.
set -u

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root" || exit 2

# WHICH binary — see `scripts/lib/gate-binary.sh`. This gated on `target/release/nest`
# while `make release` writes `target/release-fast`, so the command its error named could
# not fix it (KI-76's class).
ROOT="$root"
. "$root/scripts/lib/gate-binary.sh"
NEST=${NEST:-$(gate_pick nest)}
gate_require_fresh "$NEST"
NEST=$(realpath "$NEST") # one tree is checked from another directory

shopt -s globstar nullglob

# Each tree checked separately: a name resolves against the files loaded WITH it, so a
# per-tree pass keeps one corpus from accidentally satisfying another's references — and it
# makes the output say which tree is rotten.
# `scripts` is the TOP LEVEL only: its `fuzz/stress` subtree is its own corpus above, and
# folding them together would let one satisfy the other's references. It was added
# 2026-08-29 after a script here turned out to be dead on ADR-258's `name` → `->string`, with two
# more rotted the same way. Nothing had ever looked at them: `scripts/*.blsp` sat outside every
# gate, which is precisely the pattern KI-42/43/44/45 record for `breakage/`, `examples/`
# and the benchmarks repo.
# `scripts/fuzz` (the generators and the module they share) is read from its own directory, which
# is where they are run and where `(:use draws)` finds it.
trees="examples stress scripts/fuzz/stress breakage scripts/fuzz scripts"
fail=0

for tree in $trees; do
  from="$root"
  case "$tree" in
    scripts/fuzz) files=(scripts/fuzz/*.blsp scripts/fuzz/generators/*.blsp); from="$root/scripts/fuzz" ;;
    # **/: `scripts/bench/` too — a generator that EMITS Brood is Brood, and the one that was not could not be checked (ADR-386)
    scripts)
      files=()
      for file in scripts/**/*.blsp; do
        case "$file" in scripts/fuzz/generators/* | scripts/fuzz/draws.blsp) ;; *) files+=("$file") ;; esac
      done ;;
    *)       files=("$tree"/**/*.blsp) ;;
  esac
  if [ "${#files[@]}" -eq 0 ]; then
    echo "  -- $tree (no .blsp files — did the tree move?)"
    continue
  fi
  # `BROOD_NO_CHECK_CACHE`: the verdict of these files as they are, from where they are read.
  out=$(cd "$from" && BROOD_NO_CHECK_CACHE=1 "$NEST" check "${files[@]/#/$root/}" 2>&1)
  status=$?
  if ! gate_check_ran "$status" "$out"; then
    printf '  \033[31mFAIL\033[0m %-22s nest check did not reach a verdict (exit %d)\n' "$tree" "$status"
    printf '%s\n' "$out" | tail -10 | sed 's/^/       /'
    fail=$((fail + 1))
    continue
  fi
  out=$(printf '%s\n' "$out" | grep "unbound symbol" || true)
  if [ -z "$out" ]; then
    printf '  \033[32mok\033[0m   %-22s %d files\n' "$tree" "${#files[@]}"
  else
    n=$(printf '%s\n' "$out" | wc -l | tr -d ' ')
    printf '  \033[31mFAIL\033[0m %-22s %d unresolved name(s)\n' "$tree" "$n"
    printf '%s\n' "$out" | sed "s#$root/##" | head -20 | sed 's/^/       /'
    [ "$n" -gt 20 ] && printf '       … and %d more\n' "$((n - 20))"
    fail=$((fail + 1))
  fi
done

# Brood inside a shell script, a Makefile recipe or a workflow is in no `.blsp` file, so nothing
# above reads it. Three such snippets had called renamed names for months, each where the error
# was thrown away: `check-stress` skipped its nine test files, a chaos run spawned nothing. Ask for
# every old name in the rename ledger, called: a `(` that is no `$(` or `\(`, the name, then a
# space or `)`. Comment lines are prose.
ledger=crates/lisp/src/renames.rs
patterns=$(sed -n '/^pub const RENAMES/,/^];/p' "$ledger" | sed 's|//.*$||' | tr '\n' ' ' \
  | grep -oE '\([[:space:]]*"[^"]*",[[:space:]]*"[^"]*",[[:space:]]*"ADR-[0-9]+"' \
  | sed -E 's/^\([[:space:]]*"([^"]*)".*/\1/' \
  | sed 's/[][\.*^$+?(){}|]/\\&/g; s/.*/(^|[^$\\])\\(&([ )]|$)/')
mapfile -t files < <(git ls-files '*.sh' Makefile '.github/workflows/*' 'scripts/git-hooks/*' 'scripts/next-number')
if [ -z "$patterns" ] || [ "${#files[@]}" -eq 0 ]; then
  printf '  \033[31mFAIL\033[0m %-22s no ledger entries or no scripts read\n' "shell scripts"
  fail=$((fail + 1))
else
  out=$(grep -nE -f <(printf '%s\n' "$patterns") -- "${files[@]}" /dev/null | grep -vE '^[^:]+:[0-9]+:[[:space:]]*#' || true)
  if [ -z "$out" ]; then
    printf '  \033[32mok\033[0m   %-22s %d files, no renamed name called\n' "shell scripts" "${#files[@]}"
  else
    printf '  \033[31mFAIL\033[0m %-22s a renamed name is called (crates/lisp/src/renames.rs says where it went)\n' "shell scripts"
    printf '%s\n' "$out" | cut -c1-160 | sed 's/^/       /'
    fail=$((fail + 1))
  fi
fi

echo
if [ "$fail" -eq 0 ]; then
  printf '\033[32mcheck-corpora: every name resolves\033[0m\n'
  exit 0
fi
cat <<'MSG'
check-corpora: a name above does not resolve. Either it is rot from a rename wave — fix the
call site — or the global is created at runtime by `eval` / `system/reload-defs`, in which case
wrap the use in `(check-allow :unbound …)` with a comment saying why, as
`breakage/chaos_eval_wormhole.blsp` and `scripts/fuzz/stress/eval_forward_ref.blsp` do.

Note the runtime gates (`make check-examples`, `make check-stress`, `make breakagetests`) can
all be green while this is red: they only see names on paths a run actually takes.
MSG
exit 1
