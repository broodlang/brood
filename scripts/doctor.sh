#!/usr/bin/env bash
# `make doctor` — check the things that make a measurement or a test run lie.
#
# Every check here corresponds to a class that has actually cost a session. None of them
# fail a build; the point is that they are *silent* otherwise. Read the report before
# trusting a benchmark delta or a green gate.
#
#   1. BUILD DRIFT — the biggest one. There are three brood binaries on a dev box
#      (target/release, target/release-fast, $PREFIX/bin) and a stale one fails by
#      *agreeing with the baseline*, so an A/B reads +0.0% and a flag sweep reads 1.0x on
#      every row. A `brood` predating a flag simply ignores it: a `BROOD_TIER` sweep against
#      a pre-ADR-222 binary reports no difference between the tiers, which reads as a
#      finding rather than a mistake (2026-08-13).
#   2. STRAY PROCESSES — a long-lived `brood`/`nest`/monitor left by a previous test run or
#      debugging session burns CPU and skews every subsequent timing. KI-29 was the test
#      -orphan version of this (one child found alive 9 days later); an interactive session
#      leaving a sampler running is the other.
#   3. BOOT-CACHE STATE — the prelude image is keyed on the executable's build id, so
#      every rebuild colds it. A cold boot is ~1.2 s against ~16 ms warm (KI-38), which is
#      larger than most benchmark rows.
#   4. STDLIB IMAGE — default-on, and its fallback is silent by design. Without it the suite
#      is ~5x slower (91 s -> 470 s) and the KI-89 isolate race fires wholesale (a green
#      5514-test run became 106 failures with the images deleted). Asked of the BINARY, since
#      what a boot actually installed and what is on disk now differ exactly when it matters.
#   5. DISK LITTER — `make ab` worktrees and temp dirs (KI-30: 4484 dirs / 168 MB).
#
# Exit status is 0 unless --strict is passed, which makes any finding exit 1 (for CI).
set -u

strict=0
[ "${1:-}" = "--strict" ] && strict=1
findings=0
note() { printf '  \033[33m!\033[0m %s\n' "$1"; findings=$((findings+1)); }
ok()   { printf '  \033[32mok\033[0m %s\n' "$1"; }

cd "$(dirname "$0")/.." || exit 1
head_sha=$(git rev-parse --short HEAD 2>/dev/null || echo "?")

echo "brood doctor — HEAD is $head_sha"
echo
echo "1. build drift"

# The sha a binary reports (`brood --version` prints "brood <ver> (<sha>)", or "(<sha>-dirty)"
# when its `crates/`/`std/` differed from the commit), or "" if the binary is old enough not
# to report one at all — which is itself the finding. `binary_dirty` is the marker alone.
binary_sha() { "$1" --version 2>/dev/null | sed -n 's/.*(\([0-9a-f]\{7,\}\)\(-dirty\)\{0,1\}).*/\1/p'; }
binary_dirty() { "$1" --version 2>/dev/null | grep -q -e '-dirty)'; }

# `nest` is here for the same reason `brood` is, and it was missing: `brood` is the
# binary a MEASUREMENT lies through, `nest` the one a GATE lies through. A stale
# installed `nest` is what runs `nest check` / `nest test` in every downstream project,
# so it reports a clean tree against a standard library it does not carry — which is
# exactly how a brood-side std change and a bedit-side adoption of it were both verified
# green while the installed toolchain could not have run either (2026-09-11).
#
# `brood-lsp` is deliberately NOT here: it has no `--version` (it speaks LSP on stdio
# and answers one with a protocol error), so it can only ever be reported as "reports no
# build sha", which is a false finding rather than a check.
for b in target/release-fast/brood target/release-fast/nest target/release/brood \
         "$(command -v brood 2>/dev/null)" "$(command -v nest 2>/dev/null)"; do
  [ -n "$b" ] && [ -x "$b" ] || continue
  sha=$(binary_sha "$b")
  if [ -z "$sha" ]; then
    note "$b reports no build sha — predates the sha in --version; cannot be checked, rebuild it"
  elif [ "$sha" != "$head_sha" ]; then
    note "$b is built from $sha, HEAD is $head_sha — it will silently ignore anything newer"
  elif binary_dirty "$b"; then
    # Same commit, different inputs: it carries whatever was uncommitted in crates/ or std/
    # when it was built — which may or may not be what is on disk now (the mtime check below
    # answers that half).
    note "$b is built from $sha with UNCOMMITTED crates/ or std/ changes — a clean rebuild of $head_sha is a different binary"
  else
    ok "$b matches HEAD"
  fi
done

# A binary older than the newest source is stale even when its sha matches (uncommitted work).
#
# `std/**/*.blsp` counts as source and this once looked only at `crates/**/*.rs`. The
# standard library is `include_str!`'d INTO the binary, so a `.blsp` edited after the last
# build is invisible to the running program in exactly the way an edited `.rs` is — and it
# fails more confusingly, because the file on disk plainly contains the function the binary
# says is unbound. That cost a session: a suite was reported as failing when it passed, read
# through a binary built before the `std/` edit under test.
for b in target/release-fast/brood target/release-fast/nest target/release/brood; do
  [ -x "$b" ] || continue
  newer=$(find crates -name '*.rs' -newer "$b" -print -quit 2>/dev/null || true)
  [ -z "$newer" ] && newer=$(find std -name '*.blsp' -newer "$b" -print -quit 2>/dev/null || true)
  [ -n "$newer" ] && note "$b is older than $newer — rebuild before measuring"
done

echo
echo "2. stray processes"
# Anything running our binaries for more than an hour is almost certainly a leftover: the
# whole test suite is ~10 min and no benchmark row runs that long.
# Match the EXECUTABLE ($4, the first args token), not the whole line: a shell whose cwd
# happens to be .../broodlang/brood matches any line-wide pattern and buries the real finding.
strays=$(ps -eo pid,etimes,pcpu,args 2>/dev/null \
  | awk '$2 > 3600 {
      exe = $4; sub(/.*\//, "", exe);
      # Daemons are SUPPOSED to be long-lived — a language server, or the MCP server,
      # legitimately runs for days. Flagging them trains you to ignore this section, so
      # they are excluded by subcommand rather than reported and explained away.
      # (No apostrophes in here: the awk program is inside a single-quoted shell string.)
      if ($5 ~ /^(mcp|lsp|serve|node|observe|watch)$/) next;
      if (exe == "brood-lsp") next;
      if (exe == "brood" || exe == "nest" || exe == "harness.py")
        print;
      else if (exe ~ /^(python3?|sh|bash)$/ ) {
        # An interpreter (the brood-benchmarks harness): judge it by the script it was
        # handed ($5), same basename rule.
        scr = $5; sub(/.*\//, "", scr);
        if (scr == "harness.py") print;
      }
    }')
if [ -n "$strays" ]; then
  while IFS= read -r stray; do # not piped: `note` counts in THIS shell
    note "long-lived: $(echo "$stray" | cut -c1-120)"
  done <<< "$strays"
  echo "     (kill deliberately — one of these may be a run you still want)"
else
  ok "no brood/nest/bench process older than an hour"
fi

echo
echo "3. boot cache"
cache_dir="${XDG_CACHE_HOME:-$HOME/.cache}/brood"
n_cache=$(find "$cache_dir" -name 'prelude-expanded-*.img' 2>/dev/null | wc -l | tr -d ' ')
if [ "${n_cache:-0}" -eq 0 ]; then
  note "no prelude image — the next boot of each binary pays the full source boot instead of ~16 ms"
  echo "     warm it with scripts/warm-boot-cache.sh before timing or fanning out a suite"
else
  ok "$n_cache prelude image(s) in $cache_dir"
  stale=$(find "$cache_dir" -name 'prelude-expanded-*.img' -mtime +14 2>/dev/null | wc -l | tr -d ' ')
  [ "${stale:-0}" -gt 0 ] && note "$stale cache file(s) older than 14 days — keyed on binaries that are probably gone"
fi

echo
echo "4. stdlib image"
# The image is default-ON and its fallback is SILENT by design — with none on disk `require`
# just reads source, which is correct. The cost of that silence is what puts this check here:
# the source path is ~5x slower on the suite (91 s -> 470 s measured) and is a documented
# amplifier for the KI-89 isolate race (deleting the images took a green 5514-test run to 106
# failures). A run can therefore be slow and red for a reason that has nothing to do with the
# change under test, and nothing used to say so.
#
# Ask the BINARY, not the directory. `:state` reads what is on disk now; `%std-image-installed`
# is what that binary's boot actually did, and they disagree exactly when it matters — after a
# `std/` edit, where `nest` writes an image on the way into a command that itself ran from
# source. The probe prints "<installed|none> <state>".
img_probe="$(mktemp -t brood-doctor-img-XXXXXX.blsp)"
cat >"$img_probe" <<'PROBE'
(let (n (%std-image-installed)
      st (check-allow :discarded-catch
           (try (->string (get (stdimage/status) :state)) (catch _ "unknown"))))
  (io/puts (if n n "none") " " st))
PROBE
for b in target/release-fast/brood target/release/brood; do
  [ -x "$b" ] || continue
  out=$("$b" "$img_probe" 2>/dev/null | tail -1)
  # No output means the probe did not run — a binary predating `%std-image-installed`, not a
  # binary running without an image. Say which; claiming the latter would be a wrong finding
  # in the one section whose job is to stop wrong findings. (The build-drift section above
  # has already flagged such a binary; this is the same staleness seen from another angle.)
  if [ -z "$out" ]; then
    note "$b could not be probed for its image state — older than \`%std-image-installed\`, rebuild it"
    continue
  fi
  inst=${out%% *}
  state=${out##* }
  case "$inst" in
    ""|none)
      case "$state" in
        disabled|no-cache)
          ok "$b: no image by configuration ($state)" ;;
        *)
          note "$b boots WITHOUT the stdlib image (on disk: $state) — std/ loads from source"
          echo "     ~5x slower on a suite, and the KI-89 isolate race fires wholesale; \`nest stdimage\` writes one" ;;
      esac ;;
    *)
      ok "$b boots with the stdlib image ($inst sections)" ;;
  esac
done
rm -f "$img_probe"

echo
echo "5. disk litter"
if [ -d target/ab ]; then
  n_wt=$(find target/ab -maxdepth 1 -mindepth 1 -type d 2>/dev/null | wc -l | tr -d ' ')
  sz=$(du -sh target/ab 2>/dev/null | cut -f1)
  [ "${n_wt:-0}" -gt 0 ] && note "$n_wt \`make ab\` baseline worktree(s) in target/ab ($sz) — \`make ab-clean\`"
else
  ok "no make-ab worktrees"
fi
# Every other linked worktree — agent checkouts, scratch baselines — that nobody removed.
# Each pins a branch and usually carries a multi-GB target/ of its own. Reported, never
# removed: one may hold someone's uncommitted work.
linked=$(git worktree list --porcelain 2>/dev/null | awk '/^worktree /{print $2}' \
  | tail -n +2 | grep -v '/target/ab/' || true)
n_linked=$(printf '%s' "$linked" | grep -c . || true)
if [ "${n_linked:-0}" -gt 0 ]; then
  note "$n_linked linked git worktree(s) besides make-ab's — \`git worktree list\`; \`git worktree remove <path>\` once one is done with:"
  printf '%s\n' "$linked" | sed 's/^/      /'
else
  ok "no other linked worktrees"
fi
n_tmp=$(find /tmp -maxdepth 1 -name 'brood-*' 2>/dev/null | wc -l | tr -d ' ')
if [ "${n_tmp:-0}" -gt 200 ]; then
  note "$n_tmp /tmp/brood-* entries — the KI-30 shape; check the temp-dir purge still runs"
else
  ok "${n_tmp:-0} /tmp/brood-* entries"
fi

echo
if [ "$findings" -eq 0 ]; then
  printf '\033[32mno findings\033[0m\n'
  exit 0
fi
printf '%s finding(s)\n' "$findings"
[ "$strict" -eq 1 ] && exit 1
exit 0
