//! The declaration itself must be readable: misspelled type names and constructors, arity contradictions, sigs for names never defined.

use super::*;

// ---- the declaration itself must be readable ----
// A `(sig …)` is read ahead of every other signature source, so a declaration the
// parser silently drops is worse than none: the position widens to `any` and the
// author is told nothing. Each shape below must produce a diagnostic.

#[test]
fn a_misspelled_type_name_in_a_sig_is_reported() {
    let ws = file_warnings("(sig f (strng -> int))\n(defn f (s) 0)");
    assert!(
        ws.iter().any(|w| w.contains("sig f: unknown type `strng`")),
        "{ws:?}"
    );
}

#[test]
fn a_misspelled_type_constructor_in_a_sig_is_reported() {
    let ws = file_warnings("(sig f ((tupel int) -> int))\n(defn f (t) 0)");
    assert!(
        ws.iter()
            .any(|w| w.contains("sig f: unknown type constructor `tupel`")),
        "{ws:?}"
    );
    // …and the innermost offender wins, not the enclosing constructor.
    let ws = file_warnings("(sig f ((vector strng) -> int))\n(defn f (v) 0)");
    assert!(
        ws.iter().any(|w| w.contains("unknown type `strng`")),
        "{ws:?}"
    );
}

// A KNOWN constructor given the wrong arity must be told apart from an unknown one: only a
// head that fails to parse reaches `type_expr_problem`, so a constructor missing from
// `TYPE_HEADS` reports "unknown type constructor" for what is really an arity mistake.
// `set` and `seqable` (C11, ADR-365) are the constructors with this shape.
#[test]
fn a_known_constructor_with_the_wrong_arity_is_named_as_an_arity_mistake() {
    for (src, wanted) in [
        ("(set)", "`set` takes exactly one element type"),
        ("(seqable)", "`seqable` takes exactly one element type"),
        (
            "(seqable int string)",
            "`seqable` takes exactly one element type",
        ),
        ("(vector)", "`vector` takes exactly one element type"),
    ] {
        let ws = file_warnings(&format!("(sig f ({src} -> int))\n(defn f (xs) 0)"));
        assert!(
            ws.iter().any(|w| w.contains(wanted)),
            "expected an arity message for {src}, got {ws:?}"
        );
        assert!(
            !ws.iter().any(|w| w.contains("unknown type constructor")),
            "{src} is a known constructor: {ws:?}"
        );
    }
}

#[test]
fn a_sig_whose_arity_contradicts_the_definition_is_reported() {
    let ws = file_warnings("(sig f (int -> int))\n(defn f (a b) a)");
    assert!(
        ws.iter()
            .any(|w| w.contains("sig f: declares 1 argument(s) but the definition takes 2")),
        "{ws:?}"
    );
}

#[test]
fn a_sig_arity_that_merely_narrows_the_definition_is_silent() {
    // A multi-arm `defn` annotated with one arm's arrow overlaps the definition's
    // hull — not provably wrong, so it must stay silent (the no-false-positive rule).
    let ws = file_warnings("(sig f (int -> int))\n(defn f ((a) a) ((a b) a))");
    assert!(!ws.iter().any(|w| w.contains("sig f:")), "{ws:?}");
    // A `&optional` definition against a fixed-arity sig, likewise.
    let ws = file_warnings("(sig g (int -> int))\n(defn g (a &optional b) a)");
    assert!(!ws.iter().any(|w| w.contains("sig g:")), "{ws:?}");
}

#[test]
fn a_sig_for_a_name_that_is_never_defined_is_reported() {
    let ws = file_warnings("(sig ghost (int -> int))");
    assert!(
        ws.iter()
            .any(|w| w.contains("sig ghost: nothing named `ghost` is defined here")),
        "{ws:?}"
    );
    // Order doesn't matter — the def may follow the sig.
    let ws = file_warnings("(sig f (int -> int))\n(defn f (a) a)");
    assert!(!ws.iter().any(|w| w.contains("nothing named")), "{ws:?}");
}

#[test]
fn a_capitalised_unknown_type_name_is_reported_inside_an_arrow_too() {
    // A part that does not parse decides the whole expression: `(Shape -> int)` names the
    // unknown part, not a malformed arrow.
    for src in [
        "(sig w (Shape -> int))\n(defn w (x) 1)",
        "(sig w ((vector Shape) -> int))\n(defn w (x) 1)",
        "(sig w ((record :s Shape) -> int))\n(defn w (x) 1)",
    ] {
        let ws = file_warnings(src);
        assert!(
            ws.iter().any(|m| m.contains("unknown type `Shape`")),
            "{src}: {ws:?}"
        );
        assert!(!ws.iter().any(|m| m.contains("malformed")), "{src}: {ws:?}");
    }
}

#[test]
fn a_capitalised_unknown_type_name_is_reported() {
    // It used to be the one deliberate silence (an ability from a module the check had not
    // loaded), which left every capitalised typo unreported: `x:Strng` passed even under
    // `--strict`. The checker reads every ability in the image, so a name that resolves to
    // nothing is a misspelling, capitalised or not.
    let ws = file_warnings("(sig f (Strng -> int))\n(defn f (s) 0)");
    assert!(
        ws.iter().any(|w| w.contains("unknown type `Strng`")),
        "{ws:?}"
    );
    let ws = file_warnings("(defn g (x:Strng) x)");
    assert!(
        ws.iter().any(|w| w.contains("unknown type `Strng`")),
        "{ws:?}"
    );
    // A declared ability is a type, and is not reported.
    let ws = file_warnings(
        "(defability Shape (area (self) :-> float))\n(sig f (Shape -> float))\n(defn f (s) (area s))",
    );
    assert!(!ws.iter().any(|w| w.contains("unknown type")), "{ws:?}");
}

#[test]
fn every_type_constructor_the_grammar_parses_is_known_to_the_validator() {
    // `type_expr_problem` reports an unrecognised head, so a constructor added to
    // `parse_type` and not to `TYPE_HEADS` would be reported as unknown — a lint that
    // fires on correct code. Pin the two lists together: each head must parse.
    let mut interp = crate::Interp::new();
    for head in super::annot::TYPE_HEADS {
        let src = match head {
            "map" => "(map keyword int)".to_string(),
            "record" => "(record :a int)".to_string(),
            "tuple" => "(tuple int string)".to_string(),
            "rec" => "(rec X (or nil (vector X)))".to_string(),
            "int" => "(int 0 _)".to_string(),
            "len" => "(len (vector int) 1 _)".to_string(),
            "not" => "(not nil)".to_string(),
            _ => format!("({head} int)"),
        };
        let form = reader::read_one(&mut interp.heap, &src).expect("parse");
        assert!(
            super::annot::type_expr_problem(&interp.heap, form).is_none(),
            "`{head}` is in TYPE_HEADS but `{src}` does not read as a type"
        );
    }
}

// A declaration that names exactly the REQUIRED positions of a `defn` with `&optional`
// parameters seeds those positions, though the closure's parameter count falls outside
// the declared arity range — refusing it whole would leave every parameter unknown. The
// undeclared optionals
// stay unknown; a declaration that misaligns the required positions is still refused.
#[test]
fn a_sig_over_the_required_positions_seeds_a_defn_with_undeclared_optionals() {
    let ws = file_warnings_mode(
        "\
         (defmodule t)\n\
         (sig takes-int (int -> int))\n\
         (defn takes-int (n) (inc n))\n\
         (sig opt2 (int int -> int))\n\
         (defn opt2 (top y &optional (memo? false))\n\
           (takes-int (+ y top)))",
        true,
    );
    assert!(ws.is_empty(), "`y` and `top` are declared ints — {ws:?}");
    // …and a genuine mismatch on a declared position is reported through the seed.
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (sig opt3 (string int -> int))\n\
         (defn opt3 (s y &optional (memo? false))\n\
           (+ s y))",
    );
    assert!(
        ws.iter()
            .any(|w| w.contains("expects number, got string") || w.contains("got s")),
        "{ws:?}"
    );
}

// A `type-alias` past the lattice's node budget is widened to its bare tags by the
// constructors, silently — which is how every `model`-typed read in bedit went `number` the
// day its `model` record crossed the line by one optional field. The declaration now says
// so. A record wide enough for the budget stays whole; one three times over it warns.
#[test]
fn a_type_alias_past_the_shape_budget_is_reported_at_the_declaration() {
    let wide = |n: usize| {
        let fields: String = (0..n).map(|i| format!(" :f{i} int")).collect();
        format!(
            "(defmodule t)\n(type-alias big (record{fields}))\n(sig g (big -> int))\n(defn g (b) (:f0 b))"
        )
    };
    let ws = file_warnings(&wide(crate::types::MAX_TY_NODES / 2));
    assert!(ws.is_empty(), "{ws:?}");
    let ws = file_warnings(&wide(crate::types::MAX_TY_NODES * 3));
    assert!(
        ws.iter()
            .any(|w| w.contains("type-alias big") && w.contains("exceeds the checker's budget")),
        "{ws:?}"
    );
}

// A5: the declaration is authoritative (ADR-259), and outside contracts mode
// nothing else stands between a wrong one and its callers — so where the body's result is
// the unknown and the declared return could not be checked against anything, strict says
// the declaration is TRUSTED there. Plain mode stays silent: a declaration is what the
// author meant, and this is not a mismatch.
#[test]
fn a_declared_return_the_body_cannot_verify_is_reported_as_trusted_under_strict() {
    let src = "(defmodule t)\n\
               (sig f (map -> int))\n\
               (defn f (m) (get m :k))\n\
               (sig g (int -> int))\n\
               (defn g (n) (+ n 1))";
    let strict = file_warnings_mode(src, true);
    assert_eq!(
        strict
            .iter()
            .filter(|w| w.contains("trusted, not verified"))
            .count(),
        1,
        "{strict:?}"
    );
    assert!(
        strict
            .iter()
            .any(|w| w.contains("f: declared return type int is trusted, not verified")),
        "{strict:?}"
    );
    let plain = file_warnings_mode(src, false);
    assert!(plain.is_empty(), "{plain:?}");
    // …and a `(check-allow :type-mismatch …)` around it is the author saying so.
    let allowed = file_warnings_mode(
        "(defmodule t)\n\
         (sig f (map -> int))\n\
         (check-allow :type-mismatch (defn f (m) (get m :k)))",
        true,
    );
    assert!(allowed.is_empty(), "{allowed:?}");
}

// C10 — the merely-wider residue, re-probed under intervals.
//
// The item this closes said: a body typed exactly `number` under a declared `int` is
// "silent by design", because pinning it would need occurrence/range analysis and flagging
// it would false-positive. ADR-350's intervals and the int-closed / float-contagion rules
// moved that line, and a probe over the checker as it stands found the residue is now
// reported — under STRICT, which is where an unverifiable declaration belongs. Nothing
// here changed the checker; this pins what the probe found, in both modes, because the
// split between them is the answer and it is not obvious from either one alone.
//
// What made the "undecidable" case decidable is that the DECLARATION is part of the claim.
// `(sig f (number -> int))` over `(+ x 1)` promises an int for every number, and a float
// argument makes that false — no analysis of the body was needed to know it.

/// Provable in the body itself — a **precise** bound — so both modes name it. These are
/// the mistakes a body makes on its own: float contagion, exact division, an interval that
/// arithmetic over a declared interval cannot fit in.
#[test]
fn a_precise_return_mismatch_is_named_in_both_modes() {
    for (src, wanted) in [
        (
            "(sig f (int -> int))\n(defn f (x) (* x 1.5))",
            "yields float",
        ),
        ("(sig f (int -> int))\n(defn f (x) (/ 5 2))", "yields ratio"),
        (
            "(sig f (int -> int))\n(defn f (x) (math/sqrt x))",
            "yields float",
        ),
        (
            "(sig f ((int 0 10) -> (int 0 19)))\n(defn f (x) (* x 2))",
            "yields int[0..20]",
        ),
        // an OPEN interval is not inside a closed one, however plausible the bound
        (
            "(sig f (int -> (int 1 _)))\n(defn f (x) (math/abs x))",
            "yields int[0..]",
        ),
    ] {
        for strict in [false, true] {
            let ws = file_warnings_mode(&format!("(defmodule t)\n{src}"), strict);
            assert!(
                ws.iter()
                    .any(|w| w.contains("declared return type") && w.contains(wanted)),
                "expected a `{wanted}` mismatch (strict={strict}) for:\n{src}\ngot {ws:?}"
            );
        }
    }
}

/// Provable only against an **over-approximated** bound — a call's result. Strict reads a
/// positively-known bound by inclusion and names it; plain mode reads it by overlap and
/// defers, which is the gradual valve (`types.md` contract #5), not a gap: the checker does
/// not know the body cannot return the narrower thing, and a `def` always wins.
///
/// This is also where the residue itself landed: `(/ x 2)` over an int is genuinely
/// `int | ratio`, so a declared `int` is unprovable — strict says so, plain stays quiet.
#[test]
fn an_over_approximated_return_mismatch_is_strict_only() {
    for (src, wanted) in [
        (
            "(sig f (int -> (int 0 5)))\n(defn f (x) (bit/and x 255))",
            "yields int[0..255]",
        ),
        (
            "(sig f (int -> (int 0 9)))\n(defn f (x) (math/mod x 100))",
            "yields int[0..99]",
        ),
        (
            "(sig f (seqable -> (int 0 9)))\n(defn f (xs) (count xs))",
            "yields int[0..]",
        ),
        // …and it holds through a call: `g` proves `int[0..9]`, `f` claims less
        (
            "(sig g (int -> (int 0 9)))\n(defn g (x) (math/mod x 10))\n\
             (sig f (int -> (int 0 3)))\n(defn f (x) (g x))",
            "yields int[0..9]",
        ),
        // the residue named in the item: a declared parameter that admits floats
        (
            "(sig f (number -> int))\n(defn f (x) (+ x 1))",
            "yields number",
        ),
        (
            "(sig f (number -> float))\n(defn f (x) (+ x 1))",
            "yields number",
        ),
        // exact division: an int declared over `int | ratio`
        (
            "(sig f (int -> int))\n(defn f (x) (/ x 2))",
            "yields int | ratio",
        ),
    ] {
        let source = format!("(defmodule t)\n{src}");
        let strict = file_warnings_mode(&source, true);
        assert!(
            strict
                .iter()
                .any(|w| w.contains("declared return type") && w.contains(wanted)),
            "expected a `{wanted}` mismatch under strict for:\n{src}\ngot {strict:?}"
        );
        let plain = file_warnings_mode(&source, false);
        assert!(
            plain.is_empty(),
            "plain mode defers an over-approximated bound; got {plain:?} for:\n{src}"
        );
    }
}

/// The other half, and the one that decides whether the sharper reading is usable: every
/// shape below is provably RIGHT, and a warning on any of it — in either mode — is the
/// false positive the residue was left silent to avoid. `math/floor` makes an int of a
/// number; the int-closed ops keep an int an int; an interval that fits is not a mismatch.
#[test]
fn a_provable_return_is_silent_in_both_modes() {
    for src in [
        "(sig f (number -> int))\n(defn f (x) (math/floor x))",
        "(sig f (number -> int))\n(defn f (x) (math/ceil x))",
        "(sig f (number -> int))\n(defn f (x) (math/round x))",
        "(sig f (int -> int))\n(defn f (x) (math/abs x))",
        "(sig f (int -> int))\n(defn f (x) (math/min x 5))",
        "(sig f (int -> int))\n(defn f (x) (math/max x 5))",
        "(sig f (int -> int))\n(defn f (x) (if (> x 0) x (- x)))",
        "(sig f (int -> int))\n(defn f (x) (/ x 1))",
        "(sig f (int int -> int))\n(defn f (x y) (math/quot x y))",
        "(sig f (int -> int))\n(defn f (x) (bit/or x 1))",
        "(sig f (int -> (int 0 255)))\n(defn f (x) (bit/and x 255))",
        "(sig f ((int 0 10) -> (int 0 20)))\n(defn f (x) (* x 2))",
        "(sig f ((int 0 _) -> (int 0 _)))\n(defn f (x) (math/quot x 2))",
        "(sig f (string -> int))\n(defn f (s) (%string-length s))",
    ] {
        for strict in [false, true] {
            let ws = file_warnings_mode(&format!("(defmodule t)\n{src}"), strict);
            assert!(
                ws.is_empty(),
                "expected silence (strict={strict}) for:\n{src}\ngot {ws:?}"
            );
        }
    }
}
