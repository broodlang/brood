//! A multi-clause `fn` literal is read as clauses by every walker. Its second item is its
//! first CLAUSE, and a walker reading it as the parameter list bound the head of that
//! clause's body as a local, left that body unwalked and walked the other clauses as calls
//! (c393b00d7 fixed the caller-derived site walk; the let-lambda derivation, `:pure`, the
//! self-call walk and sealed-match exhaustiveness each had the same reading). Each walker
//! now takes a fn's arms from `walk::fn_arms`.
//!
//! The pins below are the findings that reading lost or invented, and one rule over all of
//! them: a callback written as clauses is checked as the same callback written plainly.

use super::*;

/// `template` with its `{fn}` holding the callback `(fn (PARAMS) BODY)` written plainly,
/// and the same callback written as two clauses, the first of them that one.
fn plain_and_clauses(template: &str, params: &str, body: &str) -> (String, String) {
    let plain = format!("(fn ({params}) {body})");
    let clauses = format!("(fn (({params}) {body}) (({params} clause-extra) clause-extra))");
    (
        template.replace("{fn}", &plain),
        template.replace("{fn}", &clauses),
    )
}

/// The findings of `src` the clause spelling can change on its own: an unused parameter
/// is a property of the spelling, the rest is what the body says.
fn findings(src: &str, strict: bool) -> Vec<String> {
    let mut found: Vec<String> = file_warnings_mode(src, strict)
        .into_iter()
        .filter(|message| !message.starts_with("unused parameter"))
        .collect();
    found.sort();
    found
}

const SIZE_OF_NONE: &str = "(defmodule clauses-size)
     (defn lengths (xs ys)
       (let (size (fn (n) (if (get {:none 0} n) 0 (count n))))
         (io/puts (str (size :none)))
         (map xs {fn})))";

const HELPER_OF_A_STRING: &str = "(defmodule clauses-helper)
     (defn multi (xs)
       (let (helper (fn (n) (+ n 1)))
         (helper 1)
         (map xs {fn})))";

const SHOUT_ALL: &str = "(defmodule clauses-pure)
     (sig shout-all :pure)
     (defn shout-all (xs) (map xs {fn}))";

const SEALED: &str = "(defmodule u) (defrecord c (x)) (defrecord r (y))
     (defability S :sealed [c r] (op (self) :-> int))
     (impl S u/c (op (s) 1)) (impl S u/r (op (s) 2))
     (sig f (S -> list))
     (defn f (s) (map [1] {fn}))";

const PRIVATE_STEP: &str = "(defmodule clauses-step)
     (defn- step (i) (+ i 1))
     (defn steps (xs) (map xs {fn}))";

#[test]
fn a_handover_in_a_clause_keeps_the_let_bound_helper_wide() {
    // `(map ys size)` hands `size` whatever `ys` holds. In the first clause it was the
    // clause's "parameter list", so the handover went unseen and `n` was derived from
    // `(size :none)` alone: `count` of `:none`, in a branch `:none` never reaches.
    let (_, clauses) = plain_and_clauses(SIZE_OF_NONE, "item", "(map ys size)");
    for strict in [false, true] {
        let found = findings(&clauses, strict);
        assert!(
            found.iter().all(|message| !message.contains("count")),
            "strict {strict}: {found:?}"
        );
    }
}

#[test]
fn a_call_in_a_clause_is_a_site_of_the_let_bound_helper() {
    // `(helper "x")` sat in the first clause's body, which was never walked: `n` read `1`
    // alone, and `--strict` lost the `+` of a string.
    let (_, clauses) = plain_and_clauses(HELPER_OF_A_STRING, "item", "(str (helper \"x\"))");
    let found = findings(&clauses, true);
    assert!(
        found
            .iter()
            .any(|message| message.contains("+: argument 1 expects number, got 1 | \"x\"")),
        "{found:?}"
    );
}

#[test]
fn an_effect_in_a_clause_of_a_callback_breaks_pure() {
    let (_, clauses) = plain_and_clauses(SHOUT_ALL, "x", "(io/puts x)");
    let found = findings(&clauses, false);
    assert!(
        found
            .iter()
            .any(|message| message.contains("declared :pure but performs an effect: (io/puts")),
        "{found:?}"
    );
}

#[test]
fn a_sealed_match_in_a_clause_is_checked_for_exhaustiveness() {
    let (_, clauses) = plain_and_clauses(SEALED, "x", "(match s ((record c {}) 1))");
    let found = findings(&clauses, false);
    assert!(
        found
            .iter()
            .any(|message| message.contains("sealed match: no clause handles :")),
        "{found:?}"
    );
}

#[test]
fn a_multi_clause_defn_is_read_as_clauses_before_expansion() {
    // The un-expanded `defn` walk (`check 'form` without expansion) read the first clause
    // as the parameter list too: `(+ x "a")` in it was never walked.
    let found = warnings("(defn f ((x) (+ x \"a\")) ((x y) y))");
    assert!(
        found
            .iter()
            .any(|message| message.contains("+: argument 2 expects number")),
        "{found:?}"
    );
    // …and each clause binds its own parameters: `y` is not bound in the first.
    let found = warnings("(defn f ((x) (y x)) ((x y) (y x)))");
    assert!(
        found
            .iter()
            .any(|message| message.contains("unbound") && message.contains('y')),
        "{found:?}"
    );
}

#[test]
fn a_call_in_a_seeded_clause_callback_is_a_site_of_the_let_bound_helper() {
    // Clauses of one arity are a callback `map` promises its element to, so the literal
    // is walked seeded — and that walk read the first clause as the parameter list too.
    let src =
        HELPER_OF_A_STRING.replace("{fn}", "(fn ((item) (str (helper \"x\"))) ((other) other))");
    let found = findings(&src, true);
    assert!(
        found
            .iter()
            .any(|message| message.contains("+: argument 1 expects number, got 1 | \"x\"")),
        "{found:?}"
    );
}

#[test]
fn a_self_call_in_a_clause_reads_that_clause_s_parameters() {
    // The self-call walk `:total` reads bound the FIRST clause's names over every clause,
    // so the `n` of the second clause — an element, nothing smaller than the parameter —
    // read as the parameter the `(> n 0)` guard bounds, and `(- n 1)` as its decrease.
    let total = |callback: &str| {
        findings(
            &format!(
                "(defmodule t) (sig up (int -> int) :total)
                 (defn up (n) (if (> n 0) (count (map [1] {callback})) 0))"
            ),
            false,
        )
        .into_iter()
        .filter(|message| message.contains("declared :total but a self-call"))
        .count()
    };
    assert_eq!(total("(fn (n) (up (- n 1)))"), 1, "the plain callback");
    assert_eq!(
        total("(fn ((a) a) ((n b) (up (- n 1))))"),
        1,
        "the clause callback"
    );
}

#[test]
fn a_callback_written_as_clauses_is_checked_as_the_plain_callback() {
    // The one rule over every walker: the first clause of `(fn ((p) body) ((p extra)
    // extra))` says what `(fn (p) body)` says, so the two spellings find the same things,
    // in both modes.
    let cases: &[(&str, &str, &str)] = &[
        (SIZE_OF_NONE, "item", "(map ys size)"),
        (HELPER_OF_A_STRING, "item", "(str (helper \"x\"))"),
        (SHOUT_ALL, "x", "(io/puts x)"),
        (SEALED, "x", "(match s ((record c {}) 1))"),
        (PRIVATE_STEP, "item", "(step \"x\")"),
        (PRIVATE_STEP, "item", "(step item)"),
    ];
    for &(template, params, body) in cases {
        let (plain, clauses) = plain_and_clauses(template, params, body);
        for strict in [false, true] {
            let expected = findings(&plain, strict);
            assert_eq!(
                findings(&clauses, strict),
                expected,
                "strict {strict}, the clause spelling of {plain}"
            );
        }
    }
}
