//! Every pass reads a `let` by one rule (`walk::let_scope`). Each case here is one the
//! passes disagreed on while each had its own copy: what the walk proved inside a function,
//! its inferred result or its declared one did not know.

use super::*;

fn strict(src: &str) -> Vec<String> {
    file_warnings_mode(src, true)
}

#[test]
fn a_test_stored_in_a_name_narrows_the_inferred_result() {
    for test in ["(int? given)", "(and (int? given) (int? other))"] {
        let found = file_warnings(&format!(
            "(defn int-or-zero (given other) (let (whole {test}) (if whole given 0)))\n\
             (defn wrong (given other) (count (int-or-zero given other)))"
        ));
        assert!(
            found
                .iter()
                .any(|w| w.contains("count: argument 1 expects countable, got int")),
            "{test}: {found:?}"
        );
    }
}

#[test]
fn a_test_stored_in_a_name_narrows_the_declared_result() {
    let found = strict(
        "(sig keep ((or nil int) -> int))\n\
         (defn keep (given) (let (missing (nil? given)) (if missing 0 given)))",
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn an_early_return_narrows_the_declared_result() {
    for body in [
        "(do (when (nil? given) (error \"none\")) given)",
        "(let (other 1) (when (nil? given) (error \"none\")) (+ other 1) given)",
    ] {
        let found = strict(&format!(
            "(sig kept ((or nil int) -> int))\n(defn kept (given) {body})"
        ));
        assert!(found.is_empty(), "{body}: {found:?}");
    }
    // Without the guard the same body is a finding.
    let found = strict("(sig kept ((or nil int) -> int))\n(defn kept (given) (do 1 given))");
    assert!(
        found.iter().any(|w| w.contains("declared return type int")),
        "{found:?}"
    );
}

#[test]
fn a_closure_bound_earlier_is_a_caller_too() {
    // A closure reaches its siblings by late lookup, so `second`, bound after `first`, is
    // called by it: with "abc", which the body and the later bindings do not say.
    for binder in ["let", "letrec"] {
        let found = file_warnings(&format!(
            "(sig wants-keyword (keyword -> keyword))\n\
             (defn wants-keyword (key) key)\n\
             (defn run (flag)\n\
               ({binder} (first-one (fn () (second-one \"abc\"))\n\
                     second-one (fn (value) (if (int? value) :int (wants-keyword value))))\n\
                 (if flag (first-one) (second-one 1))))"
        ));
        assert!(
            found
                .iter()
                .any(|w| w.contains("wants-keyword: argument 1 expects keyword, got \"abc\"")),
            "{binder}: {found:?}"
        );
    }
}

#[test]
fn helpers_nested_in_helpers_are_not_typed_twice_per_level() {
    // Each helper is called twice, so its own type is read to find its callers, and its body
    // is read again under what they hand it. Both at every level would be 2^depth.
    let visits = |depth: usize| {
        let source = (1..=depth).fold("(+ 1 1)".to_string(), |body, level| {
            format!(
                "(let (helper{level} (fn (arg{level}) {body})) \
                 (+ (helper{level} 1) (helper{level} 2)))"
            )
        });
        file_warnings(&format!("(defn deep () {source})"));
        crate::types::check::infer::expr_ty_visits()
    };
    let (shallow, deep) = (visits(6), visits(12));
    assert!(
        deep < shallow * 12,
        "twice as deep, {shallow} visits became {deep}"
    );
}
