#!/bin/sh
# A renamed public name must not still be called by the bedit or b3d that CI runs.
#
# CI's downstream jobs run bedit and b3d at the commits `.github/workflows/ci.yml` pins
# (`BEDIT_REF`, `B3D_REF`). A rename pushed before the pin moves to a commit that takes it
# reddens `main` twenty minutes later (ADR-975, 2026-12-16: three names, two red runs). This
# asks the same question of the sibling checkouts in under a second: every OLD name this push
# adds to the rename ledger (`crates/lisp/src/renames.rs`), looked for in the pinned commits.
#
#   scripts/downstream-renames.sh [BASE]     BASE: what the push is against (default: upstream)
#
# A name counts where code could hold it: called, quoted or passed, not in a `;` comment or in
# a docstring's backticks. A name without a module (`run!`) is counted only where it is called,
# since a local may share it, and not in a file that defines a function of that name. No sibling checkout, or one without the pinned commit, is a note:
# CI still asks. Exit 1 names each place left.
set -u
cd "$(git rev-parse --show-toplevel)" || exit 1
base=${1:-$(git rev-parse --abbrev-ref --symbolic-full-name '@{upstream}' 2>/dev/null || echo origin/main)}
ledger=crates/lisp/src/renames.rs
siblings=${DOWNSTREAM_DIR:-..}

# The old names of the ledger's entries, one per line: the `RENAMES` table read whole, its
# `//` comments dropped, and each `("old", "new", "ADR-n")` tuple matched across the line
# breaks rustfmt puts inside an entry. Reading entries rather than diff lines is the point: an
# edit to an entry's `new` line alone adds a line whose first string is the NEW name, and the
# `rename_hint("…")` test strings below the table are no entry at all.
ledger_olds() {
    sed -n '/^pub const RENAMES/,/^];/p' | sed 's|//.*$||' | tr '\n' ' ' \
        | grep -oE '\([[:space:]]*"[^"]*",[[:space:]]*"[^"]*",[[:space:]]*"ADR-[0-9]+"[[:space:]]*,?[[:space:]]*\)' \
        | sed -E 's/^\([[:space:]]*"([^"]*)".*/\1/' | sort -u
}
# Every old name the working tree's ledger has that BASE's did not.
before=$(git show "$base:$ledger" 2>/dev/null | ledger_olds)
renamed=$(ledger_olds < "$ledger" | { [ -n "$before" ] && grep -vxF "$before" || cat; })
[ -n "$renamed" ] || exit 0

left=0
for pinned in bedit:BEDIT_REF b3d:B3D_REF; do
    repo=${pinned%%:*}; variable=${pinned#*:}
    commit=$(sed -nE "s/^  $variable: *([0-9a-f]+).*/\1/p" .github/workflows/ci.yml | head -1)
    if ! git -C "$siblings/$repo" cat-file -e "$commit^{commit}" 2>/dev/null; then
        echo "downstream-renames: no $repo at $variable ($commit) in $siblings/$repo, not asked (git fetch there)" >&2
        continue
    fi
    for old in $renamed; do
        literal=$(printf '%s' "$old" | sed 's/[][\.*^$+?(){}|]/\\&/g')
        case "$old" in
            */*) before="(^|[[:space:]('\[{,@])" ;;
            *) before='\(' ;;
        esac
        places=$(git -C "$siblings/$repo" grep -nE "$before$literal(\$|[])}[:space:]])" "$commit" -- '*.blsp' \
            | sed "s|^$commit:||" | grep -vE '^[^:]*:[0-9]+:[[:space:]]*;')
        [ -n "$places" ] || continue
        # A file that defines the name calls its own.
        for definer in $(git -C "$siblings/$repo" grep -lE "\(def[a-z]*-?[[:space:]]+$literal(\$|[)[:space:]])" "$commit" -- '*.blsp'); do
            places=$(printf '%s\n' "$places" | awk -v file="${definer#"$commit:"}:" 'index($0, file) != 1')
        done
        [ -n "$places" ] || continue
        left=1
        printf '%s\n' "$places" | head -5 | sed "s|^|  $old: $repo/|" >&2
    done
done
[ "$left" -eq 0 ] && exit 0
echo "downstream-renames: the pinned downstream commits still call renamed names (above). In that repo:
  nest check --fix-renames, commit, push; then move its pin in ci.yml (bedit: make smoke-bedit ARGS=--bump)" >&2
exit 1
