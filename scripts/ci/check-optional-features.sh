#!/usr/bin/env bash
# `./configure --without-jit` and `--without-stdimage` must reach every binary `make install`
# builds. `nest` and `brood-lsp` once took all of `brood`'s default features, so both flags
# changed `brood` alone and nothing said so.
set -euo pipefail
cd "$(dirname "$0")/../.."

failed=0
for package in cli nest brood-lsp; do
  # `[brood feature "jit"]` lines: the features cargo turns on for the library.
  features="$(cargo tree -p "$package" --no-default-features -e features,normal -i brood)"
  grep -q 'brood feature "checker"' <<<"$features" || {
    echo "check-optional-features: cannot read $package's features from cargo tree" >&2
    exit 2
  }
  for feature in jit stdimage image-compression; do
    if grep -q "brood feature \"$feature\"" <<<"$features"; then
      echo "check-optional-features: $package has \`$feature\` with no default features" >&2
      failed=1
    fi
  done
done
[ "$failed" -eq 0 ] || exit 1
cargo check -p nest --no-default-features
cargo check -p brood-lsp --no-default-features
echo "check-optional-features: the JIT, the startup image and its compression can be left out of every tool"
