# Unicode Character Database conformance files

Two machine-generated corpora from the standard's own tables.

**`GraphemeBreakTest.txt`** — UAX #29 extended grapheme cluster boundaries. Each line
spells a string with break markers between code points: `÷` is a cluster boundary,
`×` is not.

```
÷ 0020 × 0308 ÷ 0020 ÷	#  ÷ [0.2] SPACE (Other) × [9.0] COMBINING DIAERESIS ÷ [999.0] SPACE ÷ [0.3]
```

**`NormalizationTest.txt`** — UAX #15. Five `;`-separated columns of the same text —
source, NFC, NFD, NFKC, NFKD — as space-separated hex code points, with `@PartN`
section headers.

```
1E0A 0323;1E0C 0307;0044 0323 0307;1E0C 0307;0044 0323 0307; # …
```

The conformance requirement is a *closure*, not a single check: normalising **any** of
the five columns into a given form must yield that form's column. Checking only
`NFC(source)` would miss idempotence, which is where a normaliser usually breaks. The
runner checks the full closure — 6 assertions × ~19,000 lines.

- **Upstream**: <https://www.unicode.org/Public/18.0.0/ucd/>
- **Version**: 18.0.0 (recorded in `data/VERSION`)
- **Licence**: [Unicode licence](https://www.unicode.org/license.txt) (permissive)
- **Runner**: `tests/conformance_ucd_test.blsp`
- **Refresh**: `scripts/fetch-corpus.sh ucd`

## Version skew is the failure mode to suspect first

The vendored files must match the Unicode version the `unicode-segmentation` and
`unicode-normalization` crates were generated from — both are on **18.0.0** as of
2026-12-18 (`unicode-segmentation` 1.14.0, `unicode-normalization` 0.1.26). Testing against a newer UCD than the crates implement produces failures
that are skew, not bugs. Check `Cargo.lock` before bumping `UCD_VERSION` in
`scripts/fetch-corpus.sh`, and update the pinned assertion in the runner's first test.

## Findings

Wiring this up (2026-07-25) required two new primitives — `string->graphemes` and
`string-normalize` — since Brood previously exposed neither (only `string/display-width`,
which segments internally). Results:

- **NormalizationTest: ~19,000 cases, all pass**, full conformance closure.
- **GraphemeBreakTest: every case passes** since the move to Unicode 18 (2026-12-18). On
  Unicode 16's file one case failed, `÷ 2701 × 200D × 2701 ÷`, which the crate split in two
  and the runner excluded; Unicode 18's file has it as two clusters, so nothing is excluded.
