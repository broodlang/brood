# Widened unions from literal tables: what b3d showed, and what to do

Written 2026-12-06, to pick up later. The work is in the checker. Nothing is broken: widening is
sound. But each blind widening can drop a finding (`a_union_widened_blindly_is_reported`,
`crates/lisp/src/types/check/tests/caps.rs`), and the note that reports widenings does not say
where they happen.

## What is seen

`nest check` gives a per-file advisory note (`report_exhausted_budgets`,
`crates/lisp/src/types/check/file_lints.rs`):

    src/b3d-gltf.blsp: note: checker gave up: 324 unions had more than 4 alternatives and were
    widened — a mismatch with one of the merged alternatives may go unreported  [gave-up, advisory — not gating]

On b3d 7aaf2ed, three files give it: `src/b3d-gltf.blsp` 324, `src/b3d-dummy.blsp` 175,
`tests/b3d_dummy_test.blsp` 25. The count is the same from run to run. womanblend's `src/` gives
none.

b3d spent a day on this in November and did not find the source. A sig on the read model's
record (b3d e4951fa, `gltf-model`) took b3d-gltf from 273 to 156, and sigs on the helpers moved
it no further. It then rose with each optional attribute the reader learned:

| b3d commit | count | what it added |
|---|---|---|
| e4951fa | 156 | the model a declared record |
| 8a92460 | 165 | sparse shape keys |
| 2dbcccc | 198 | `_NIPPLE` read as `:nipple` |
| 7557077 | 231 | `_SKIN_CENTRE` read as `:centres` |
| 46c5218 | 288 | a garment's skin pairing (`_SKIN_BARY`, `_SKIN_VERTICES`) |
| ae6ece9 | 324 | `JOINTS_1` and `WEIGHTS_1` |

## Where they come from

They come from a literal table of keyword pairs. `b3d-gltf` reads its float attributes through
one table and one `fold`:

```lisp
(def- *float-attributes*
  [[:positions :POSITION]
   [:normals :NORMAL]
   … 15 rows …
   [:skin-bary :_SKIN_BARY]])

(defn- with-floats (spec gltf attributes)
  (fold *float-attributes*
    spec
    (fn (spec [key name])
      (let (data (float-attribute gltf attributes name)) (if data (assoc spec key data) spec)))))
```

Measured on a scratch copy of b3d 7aaf2ed:

| change | count |
|---|---|
| as it is | 324 |
| one row taken out of the table | 288 (−36) |
| the fold without destructuring (`(nth pair 0)`, `(nth pair 1)`) | 288, unchanged |
| `with-floats` not reading the table (`spec` returned) | **0** |
| the table given `(sig *float-attributes* (vector (tuple keyword keyword)))` | **8** |

b3d-dummy is the same case. Its `*middle*` and `*left*` tables are rows of
`[name parent [x y z] [x y z]]`, the names literal strings. With
`(sig … (vector (tuple string (or nil string) (vector float) (vector float))))` on each, its count
goes from 175 to 7.

**The mechanism, as far as read.** An unannotated literal vector of tuples is typed as a union of
each row's literal type. Every row is a different tuple of literal keywords or strings, so the
rows are tagged apart. Fifteen alternatives is over `MAX_TY_TERMS` (4,
`crates/lisp/src/types.rs`). The tag-aware merge in `from_terms`
(`crates/lisp/src/types/union_of_terms.rs`) looks for a same-shape pair that is not tagged apart,
finds none, and merges the last two blind. That happens every time the union is built again: on
each element read, on each pass of the `fold`'s fixpoint over its accumulator, and in each
re-typing of the closure. The note's counter, `UNION_WIDENINGS`, counts these events, not
distinct unions. One table read in one `fold` gives about 36 counts a row. That number grows with
the rows, so the note's figure reads as "324 places" when it is one place.

The sig avoids all of it: the element type is `(tuple keyword keyword)` from the start, so no
union of literals is ever built.

## What to do in the checker

In order of how much they would have saved b3d's day:

1. **Say where.** Keep the source location, or at least the enclosing top-level form, of the
   first blind widening per form, and name the top few in the note: `324 widenings, 320 of them
   in with-floats (src/b3d-gltf.blsp:369), reading *float-attributes*`. Count distinct sites, or
   report both numbers, so the figure stops reading as 324 unions.
2. **Type a literal table's elements as their join when it is wide.** When a literal vector's row
   types would make a union over `MAX_TY_TERMS` with every pair tagged apart, type the element as
   the rows' widened join (`(tuple keyword keyword)`) once, at the literal, instead of keeping the
   union and widening it blind at every use. That is what the sig does by hand. It loses nothing
   the per-use widening keeps: past the cap the literal alternatives are merged anyway. Check
   first that a `match` or `case` over a table's rows, where literal rows do matter, is not made
   worse. `tests/b3d_dummy_test.blsp`'s remaining 25 are worth reading for that.
3. **Or suggest the sig.** `nest check --suggest-sigs` could offer `(sig *table* (vector (tuple …)))`
   for a `def` whose literal value widens blind when read.

Before changing anything, add a checker test with the shape above: a `def-` of 15 keyword pairs
and a `fold` over it with a conditional `assoc`. Note what it reports today; the b3d case
suggests about 36 a row. Then take the b3d files as the corpus: `nest check src/b3d-gltf.blsp src/b3d-dummy.blsp
tests/b3d_dummy_test.blsp` in `../b3d`.

## On b3d's side

The two sigs above are a b3d change of three lines that takes its notes from 324 and 175 to 8 and
7. They were measured but not committed. The remaining 8, 7 and 25 are not located.
