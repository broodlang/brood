//! The type grammar is implemented **twice**, and this makes the two agree.
//!
//! A `(sig …)` is read by the Rust checker (`types::check::annot::parse_type` plus the
//! lattice relations) and, under `:enforced` / `BROOD_CONTRACTS=1`, by the Brood runtime
//! (`type-matches?` in `std/prelude/core.blsp`). Both answer the same question — *does
//! this value inhabit this type* — through completely separate code, and nothing made
//! them answer it the same way.
//!
//! That gap is not hypothetical. ADR-264 made a record **closed**, which had to land in
//! both: the checker's `RecordShape.rest` and the runtime's extra-key scan. For a few
//! hours the tree carried one half of it — the contract rejected an undeclared key while
//! `nest check` said nothing about the same declaration. A drift like that is invisible
//! to every other gate, because each implementation is internally consistent.
//!
//! The property asserted: for a literal value, whose *static* type the checker knows
//! exactly, `type-matches?` agrees with `is_subtype`. Literals are the whole of it —
//! anything whose static type is an over-approximation would legitimately differ, and
//! the point is to catch drift, not to re-litigate approximation.
//!
//! **Arrows are excluded, deliberately.** A `fn` literal's static type is bare `fn` (no
//! arrow refinement is inferrable from a value), so `(int -> int)` is statically not a
//! supertype of it while the runtime — which cannot inspect a closure's domain — accepts
//! any function. Both are right; the disagreement is structural, not drift.

use brood::Interp;
use brood::types::check::annot::parse_type;
use brood::types::check::expr_ty_of;

/// `(type-expr, value-expr, expected)` — `expected` is what BOTH implementations must say.
const CASES: &[(&str, &str, bool)] = &[
    // base types
    ("int", "5", true),
    ("int", "\"s\"", false),
    ("string", "\"s\"", true),
    ("number", "1.5", true),
    ("number", "5", true),
    ("nil", "nil", true),
    ("bool", "true", true),
    ("any", "5", true),
    ("keyword", ":k", true),
    // unions and intersections
    ("(or int string)", "5", true),
    ("(or int string)", "\"s\"", true),
    ("(or int string)", ":k", false),
    ("(and number int)", "5", true),
    ("(and number int)", "1.5", false),
    // the complement (ADR-263)
    ("(not nil)", "5", true),
    ("(not nil)", "nil", false),
    // Negative LITERAL atoms — the complement of a literal, which the lattice now holds
    // exactly (an equality guard's else branch produces these). The runtime matcher has
    // to agree, or an `:enforced` sig contract and the static check disagree about the same type.
    ("(not :ok)", ":err", true),
    ("(not :ok)", ":ok", false),
    ("(not :ok)", "5", true),
    ("(not 5)", "6", true),
    ("(not 5)", "5", false),
    ("(and keyword (not :ok))", ":err", true),
    ("(and keyword (not :ok))", ":ok", false),
    ("(and keyword (not :ok))", "5", false),
    ("(and any (not nil))", "\"s\"", true),
    // literal singletons
    (":ok", ":ok", true),
    (":ok", ":no", false),
    ("(or :ok :err)", ":err", true),
    ("5", "5", true),
    ("5", "6", false),
    ("true", "true", true),
    ("\"GET\"", "\"GET\"", true),
    ("\"GET\"", "\"POST\"", false),
    // element-typed sequences
    ("(vector int)", "[1 2]", true),
    ("(vector int)", "[1 \"s\"]", false),
    ("(vector int)", "[]", true),
    ("(list int)", "(list 1 2)", true),
    // tuples (ADR-128)
    ("(tuple int string)", "[1 \"s\"]", true),
    ("(tuple int string)", "[\"s\" 1]", false),
    ("(tuple int string)", "[1]", false),
    ("(tuple)", "[]", true),
    // maps
    ("(map keyword int)", "{:a 1}", true),
    ("(map keyword int)", "{:a \"s\"}", false),
    // records — CLOSED by default (ADR-264), which is the half that drifted
    ("(record :a int)", "{:a 1}", true),
    ("(record :a int)", "{:a \"s\"}", false),
    ("(record :a int)", "{}", false),
    ("(record :a int)", "{:a 1 :b 2}", false),
    ("(record &open :a int)", "{:a 1 :b 2}", true),
    ("(record &open :a int)", "{:b 2}", false),
    ("(record :a (optional int))", "{}", true),
    ("(record :a (optional int))", "{:a 1}", true),
    ("(record :a (optional int))", "{:a \"s\"}", false),
    ("(record :a int :b string)", "{:a 1 :b \"s\"}", true),
    // nested: a record's field type is itself closed
    ("(record :a (record :b int))", "{:a {:b 1}}", true),
    ("(record :a (record :b int))", "{:a {:b 1 :c 2}}", false),
    // a length is of what has one
    ("(len (or symbol vector) 1 _)", "'sym", false),
    ("(len (or symbol vector) 1 _)", "[1]", true),
];

#[test]
fn the_checker_and_the_runtime_contract_agree() {
    let mut interp = Interp::new();
    let mut drift = Vec::new();
    for (ty_src, val_src, expected) in CASES {
        // The runtime's answer, through the same primitive an `:enforced` sig contract calls.
        let runtime = interp
            .eval_str(&format!("(type-matches? '{ty_src} {val_src})"))
            .unwrap_or_else(|e| panic!("`(type-matches? '{ty_src} {val_src})`: {e:?}"));
        let runtime = !matches!(runtime, brood::core::value::Value::Nil)
            && !matches!(runtime, brood::core::value::Value::Bool(false));

        // The checker's answer: the value's exact static type against the parsed type.
        let ty_form = brood::syntax::reader::read_one(&mut interp.heap, ty_src)
            .unwrap_or_else(|e| panic!("`{ty_src}` does not read: {e:?}"));
        let ty = parse_type(&interp.heap, ty_form)
            .unwrap_or_else(|| panic!("`{ty_src}` is not a type expression"));
        let val_form = brood::syntax::reader::read_one(&mut interp.heap, val_src)
            .unwrap_or_else(|e| panic!("`{val_src}` does not read: {e:?}"));
        let val_ty = expr_ty_of(&interp.heap, val_form)
            .unwrap_or_else(|| panic!("no static type for the literal `{val_src}`"));
        let checker = val_ty.is_subtype(&ty);

        if runtime != *expected || checker != *expected {
            drift.push(format!(
                "`{ty_src}` vs `{val_src}`: expected {expected}, runtime said {runtime}, \
                 checker said {checker} (static type `{val_ty}`)"
            ));
        }
    }
    assert!(
        drift.is_empty(),
        "the two implementations of the type grammar disagree, or with the expectation:\n{}",
        drift.join("\n")
    );
}

/// Every way the grammar has to write a type but an arrow, for the pairs nobody thought of.
const TYPES: &[&str] = &[
    "any",
    "never",
    "nil",
    "bool",
    "int",
    "float",
    "number",
    "numeric",
    "ordered",
    "ratio",
    "decimal",
    "string",
    "symbol",
    "keyword",
    "list",
    "pair",
    "vector",
    "map",
    "set",
    "bytes",
    "seqable",
    "countable",
    "record",
    "failure",
    ":a",
    "1",
    "true",
    "\"\"",
    "(int 0 _)",
    "(int _ 1)",
    "(int 1 2)",
    "(len string 1 _)",
    "(len list 0 1)",
    "(len list 1 2)",
    "(len vector 2 2)",
    "(len any 1 _)",
    "(len any 0 0)",
    "(len (or symbol vector int) 1 _)",
    "(len (list int) 1 1)",
    "(len map 1 _)",
    "(or int nil)",
    "(or :a :b)",
    "(or (int 0 _) string)",
    "(and number (not int))",
    "(not nil)",
    "(not (or int string))",
    "(not (vector int))",
    "(not (int 0 _))",
    "(and vector (not (tuple int)))",
    "(list int)",
    "(list int string)",
    "(list any)",
    "(vector int)",
    "(vector (or int nil))",
    "(vector never)",
    "(set int)",
    "(set keyword)",
    "(seqable int)",
    "(tuple)",
    "(tuple int)",
    "(tuple any any)",
    "(tuple :a (or int nil))",
    "(map keyword int)",
    "(map any any)",
    "(map string any)",
    "(record :a int)",
    "(record &open :a int)",
    "(record :a (optional int))",
    "(record &open :b (optional string))",
    "(record :a (or int nil))",
    "(record :a (vector int))",
    "(rec X (or int (vector X)))",
    "(rec X (or nil (map keyword X)))",
    "(rec X (or string (list X)))",
];

/// Values whose static type holds them and nothing a type above tells apart from them.
const VALUES: &[&str] = &[
    "nil",
    "true",
    "false",
    "0",
    "1",
    "2",
    "-1",
    "1.5",
    "\"\"",
    "\"ab\"",
    ":a",
    ":b",
    "'sym",
    "[]",
    "[1]",
    "[1 2]",
    "[nil]",
    "[\"s\"]",
    "[:a 1]",
    "[:a nil]",
    "[[1] [[2]]]",
    "(list 1)",
    "(list 1 2)",
    "(list 1 \"s\")",
    "(list (list \"s\") \"t\")",
    "{}",
    "{:a 1}",
    "{:a \"s\"}",
    "{:a [1]}",
    "{:a 1 :b \"s\"}",
    "{:b 2}",
    "{:a {}}",
    "#{}",
    "#{1}",
    "#{:a}",
];

#[test]
fn the_checker_and_the_runtime_contract_agree_on_every_pair() {
    let mut interp = Interp::new();
    let mut drift = Vec::new();
    let read = |interp: &mut Interp, source: &str| {
        brood::syntax::reader::read_one(&mut interp.heap, source)
            .unwrap_or_else(|e| panic!("`{source}` does not read: {e:?}"))
    };
    for ty_src in TYPES {
        let ty_form = read(&mut interp, ty_src);
        let ty = parse_type(&interp.heap, ty_form)
            .unwrap_or_else(|| panic!("`{ty_src}` is not a type expression"));
        for val_src in VALUES {
            let runtime = interp
                .eval_str(&format!("(type-matches? '{ty_src} {val_src})"))
                .unwrap_or_else(|e| panic!("`(type-matches? '{ty_src} {val_src})`: {e:?}"));
            let runtime = matches!(runtime, brood::core::value::Value::Bool(true));
            let val_form = read(&mut interp, val_src);
            let val_ty = expr_ty_of(&interp.heap, val_form)
                .unwrap_or_else(|| panic!("no static type for the literal `{val_src}`"));
            // Each verdict is wrong only where the checker is SURE of the other one.
            let sure_in = val_ty.is_subtype(&ty);
            let sure_out = val_ty.is_disjoint(&ty);
            if (sure_in && !runtime) || (sure_out && runtime) {
                drift.push(format!(
                    "`{val_src}` in `{ty_src}`: runtime {runtime}, checker {sure_in} (static \
                     type `{val_ty}`)"
                ));
            }
        }
    }
    assert!(
        drift.is_empty(),
        "the checker and the runtime contract disagree on {} pairs:\n{}",
        drift.len(),
        drift.join("\n")
    );
}
