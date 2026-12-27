//! Type-system review regressions: ability/protocol checks, sealed
//! exhaustiveness, the check cache, recursion and guard-effect lints, `try` bodies.

use super::*;

fn count_containing(warnings: &[String], needle: &str) -> usize {
    warnings.iter().filter(|w| w.contains(needle)).count()
}

// ---- one dead clause, one warning, one category ----------------------------------------

#[test]
fn a_dead_cond_clause_is_reported_once_naming_the_tested_expression() {
    let w = file_warnings("(sig f (int -> int)) (defn f (n) (cond (string? n) 0 else n))");
    assert_eq!(
        count_containing(&w, "unreachable clause: n is int"),
        1,
        "the dead clause is reported: {w:?}"
    );
    assert_eq!(
        count_containing(&w, "can never be true"),
        0,
        "the same dead clause must not be reported a second time: {w:?}"
    );
}

#[test]
fn unreachable_clause_silences_a_dead_clause_and_only_that_category_does() {
    let src = |category: &str| {
        format!("(sig f (int -> int)) ({category} (defn f (n) (cond (string? n) 0 else n)))")
    };
    let allowed = file_warnings(&src("check-allow :unreachable-clause"));
    assert!(
        allowed.is_empty(),
        "`:unreachable-clause` is the documented category of a dead clause: {allowed:?}"
    );
    let other = file_warnings(&src("check-allow :type-mismatch"));
    assert_eq!(
        count_containing(&other, "unreachable clause"),
        1,
        "a dead clause has ONE category, and `:type-mismatch` is not it: {other:?}"
    );
}

#[test]
fn a_dead_clause_on_a_precise_let_local_is_silenced_by_its_category() {
    // `docs/type-annotations.md`'s own use case for the directive.
    let w = file_warnings(
        "(check-allow :unreachable-clause (defn a () (let (port 8080) (cond (string? port) 0 else port))))",
    );
    assert!(w.is_empty(), "{w:?}");
}

#[test]
fn a_dead_match_guard_is_reported_once_naming_its_own_binder() {
    let w = file_warnings(
        "(sig g (int -> int)) (defn g (n) (match n (s :when (string? s) 0) (_ (+ n 1))))",
    );
    assert_eq!(
        w.len(),
        1,
        "one dead clause, one warning — not one per binding that aliases it: {w:?}"
    );
    assert!(w[0].contains("unreachable clause: s is int"), "{w:?}");
    let allowed = file_warnings(
        "(sig g (int -> int)) (defn g (n) (check-allow :unreachable-clause (match n (s :when (string? s) 0) (_ (+ n 1)))))",
    );
    assert!(allowed.is_empty(), "{allowed:?}");
}

#[test]
fn a_dead_literal_match_clause_without_a_predicate_is_still_reported() {
    // A literal pattern on a precisely typed binding: no predicate is involved, and the
    // dead clause is reported under its one category all the same.
    let w = file_warnings("(sig h (int -> int)) (defn h (n) (match n (\"a\" 0) (_ n)))");
    assert_eq!(count_containing(&w, "unreachable clause"), 1, "{w:?}");
    let allowed = file_warnings(
        "(sig h (int -> int)) (defn h (n) (check-allow :unreachable-clause (match n (\"a\" 0) (_ n))))",
    );
    assert!(allowed.is_empty(), "{allowed:?}");
}

// ---- sealed-match exhaustiveness forgets a rebound name ---------------------------------

const SEALED_PRELUDE: &str = "(defmodule u) (defrecord c (x)) (defrecord r (y)) \
     (defability S :sealed [c r] (op (self) :-> int)) \
     (impl S u/c (op (s) 1)) (impl S u/r (op (s) 2)) ";

fn sealed_warnings(body: &str) -> Vec<String> {
    let w = file_warnings(&format!("{SEALED_PRELUDE}{body}"));
    w.into_iter()
        .filter(|m| m.contains("no clause handles"))
        .collect()
}

#[test]
fn sealed_match_still_reports_a_missing_member_of_the_parameter() {
    let w = sealed_warnings("(sig f (S -> int)) (defn f (s) (match s ((record c {:x x}) 1)))");
    assert_eq!(w.len(), 1, "the guard must still fire: {w:?}");
}

#[test]
fn sealed_match_forgets_a_name_a_match_clause_rebinds() {
    let w = sealed_warnings(
        "(sig f (S -> int)) (defn f (s) (match s ((record c {:x s}) (match s ((record c {:x _}) 10))) ((record r {:y y}) 2)))",
    );
    assert!(
        w.is_empty(),
        "the inner `s` is the FIELD, not the sealed param: {w:?}"
    );
}

#[test]
fn sealed_match_forgets_a_name_rebound_by_if_let_for_destructuring_fn_and_catch() {
    for body in [
        "(sig f (S -> int)) (defn f (s) (if-let (s (get s :x)) (match s ((record c {:x _}) 10)) 0))",
        "(sig g (S -> int)) (defn g (s) (for (s [(c 1)]) (match s ((record c {:x _}) 10))))",
        "(sig f (S -> int)) (defn f (s) (let ([s t] [(c 1) 2]) (match s ((record c {}) 10))))",
        "(sig g (S -> int)) (defn g (s) ((fn ([s]) (match s ((record c {}) 10))) [(c 1)]))",
        "(sig h (S -> int)) (defn h (s) (try (match (c 1) ((record c {}) 10)) (catch s (match s ((record c {}) 10)))))",
    ] {
        let w = sealed_warnings(body);
        assert!(
            w.is_empty(),
            "a rebinding keeps no sealed type — {body}: {w:?}"
        );
    }
}

// ---- impl / behaviour op shapes ----------------------------------------------------------

#[test]
fn an_impl_op_with_a_list_parameter_form_is_read() {
    let w = file_warnings(
        "(defmodule u) (defrecord m (n)) (defability Eq (eqv (self other) :-> bool)) (impl Eq u/m (eqv (a b) true))",
    );
    assert_eq!(
        count_containing(&w, "eqv"),
        0,
        "`(eqv (a b) …)` is an impl of eqv: {w:?}"
    );
}

// ---- guard purity resolves the head ------------------------------------------------------

#[test]
fn a_guard_calling_a_module_function_or_local_named_like_an_effect_is_pure() {
    let w = file_warnings(
        "(defmodule guard1) (defn exit (s) (= s :done)) \
         (defn classify ((s) :when (exit s) :finished) ((s) :running)) \
         (defn pick (x) (let (send (fn (v) (> v 1))) (match x ((v) :when (send v) :big) (_ :small))))",
    );
    assert_eq!(count_containing(&w, "effectful call"), 0, "{w:?}");
    assert_eq!(count_containing(&w, "does not compile"), 0, "{w:?}");
    let real = file_warnings("(defn pick (p x) (match x ((v) :when (send p v) :big) (_ :small)))");
    assert_eq!(
        count_containing(&real, "effectful call `send`"),
        1,
        "the primitive is still flagged: {real:?}"
    );
}

// ---- discarded qualified symbol ----------------------------------------------------------

#[test]
fn a_qualified_name_read_for_its_load_before_a_statement_is_not_flagged() {
    let w = file_warnings("(defn f () (do json/encode (io/puts \"x\") 1))");
    assert_eq!(
        count_containing(&w, "evaluated here and discarded"),
        0,
        "{w:?}"
    );
    let call_syntax = file_warnings("(defn f (s) (do string/upper(s) 1))");
    assert_eq!(
        count_containing(&call_syntax, "evaluated here and discarded"),
        1,
        "`mod/f(x)` is still the slip it reports: {call_syntax:?}"
    );
}

// ---- `try` bodies are checked; `error-of` / `assert-error` are not -----------------------

#[test]
fn a_type_misuse_inside_a_try_body_is_reported() {
    let w = file_warnings("(defn f () (try (%string-length 6) (catch e e)))");
    assert_eq!(count_containing(&w, "%string-length"), 1, "{w:?}");
    let handler = file_warnings("(defn f () (try 1 (catch e (%string-length 6))))");
    assert_eq!(
        count_containing(&handler, "%string-length"),
        1,
        "{handler:?}"
    );
}

#[test]
fn error_testing_forms_still_provoke_their_failure_quietly() {
    let w = file_warnings(
        "(defmodule t (:use test)) (defn f () (assert-error (%string-length 6)) (error-of (%string-length 6)))",
    );
    assert_eq!(count_containing(&w, "%string-length"), 0, "{w:?}");
    let unbound = file_warnings("(defmodule t (:use test)) (defn f () (error-of (no-such-fn 1)))");
    assert_eq!(
        count_containing(&unbound, "no-such-fn"),
        1,
        "an unbound name is still reported inside them (KI-67): {unbound:?}"
    );
}

#[test]
fn a_never_true_predicate_outside_a_dead_clause_keeps_its_type_mismatch_category() {
    // No eligible binding is narrowed, so there is no dead clause: the finding is about the
    // argument's type, and `:type-mismatch` — the category ~15 negative tests use — owns it.
    let w = file_warnings("(defn f () (list (keyword? (symbol \"x\"))))");
    assert_eq!(count_containing(&w, "can never be true"), 1, "{w:?}");
    let allowed =
        file_warnings("(defn f () (check-allow :type-mismatch (list (keyword? (symbol \"x\")))))");
    assert!(allowed.is_empty(), "{allowed:?}");
}

#[test]
fn a_non_exhaustive_literal_match_has_a_category() {
    let w = file_warnings("(defn f () (match 7 (1 :a) (2 :b)))");
    assert_eq!(count_containing(&w, "not exhaustive"), 1, "{w:?}");
    let allowed = file_warnings("(defn f () (check-allow :type-mismatch (match 7 (1 :a) (2 :b))))");
    assert_eq!(
        count_containing(&allowed, "not exhaustive"),
        0,
        "{allowed:?}"
    );
}

// ---- another file's imported abilities are not this file's business (B8) -------------

#[test]
fn a_file_is_not_told_about_abilities_it_cannot_see() {
    // `brood --check user.blsp other.blsp` in one process: `user` loads `sm`, whose sealed
    // `S` lacks an impl for `r` and whose `Ord` requires an `Eq` nobody implements. Those
    // registrations are process state, and `other.blsp` — with no path to `sm` — used to
    // be told about them, because the ability facts read the WHOLE registry.
    let mut interp = crate::Interp::new();
    interp
        .eval_str(
            "(defmodule rv-sm)\n\
             (defrecord c (x))\n\
             (defrecord r (y))\n\
             (defability S :sealed [c r] (op (self) :-> int))\n\
             (impl S rv-sm/c (op (s) 1))\n\
             (defability Eq (eqv (self other) :-> bool))\n\
             (defability Ord :requires [Eq] (compare-to (self other) :-> int))\n\
             (impl Ord rv-sm/c (compare-to (a b) 0))",
        )
        .expect("load the ability module");
    let mut heap =
        crate::core::heap::Heap::with_regions(interp.heap.prelude_arc(), interp.heap.runtime_arc());
    heap.set_global(crate::core::value::EnvId::GLOBAL);
    let forms =
        crate::syntax::reader::read_all(&mut heap, "(defmodule rv-other)\n(defn g (x) (+ x 1))")
            .expect("parse");
    let w: Vec<String> = check_file_mode(&mut heap, &forms, &[], false)
        .into_iter()
        .map(|(_, m)| m)
        .collect();
    assert_eq!(count_containing(&w, "ability"), 0, "{w:?}");
}

// ---- a comparison that can never be true (ADR-1014) --------------------------------------
// Different kinds are never `=`: `(= [1 2] (map xs f))` is false for every list, and an index
// is never the `-1` a miss used to be.

const NEVER_EQUAL: &str = "can never be equal";

#[test]
fn a_comparison_of_two_kinds_is_reported() {
    for source in [
        "(defn f (xs) (= [1 2] (map xs inc)))",
        "(defn f (n:int -> bool) (= n 1.0))",
        "(defn f (n:int -> bool) (= n \"1\"))",
        "(defn f (name:string -> bool) (= name :admin))",
    ] {
        let w = file_warnings(source);
        assert_eq!(count_containing(&w, NEVER_EQUAL), 1, "{source}: {w:?}");
    }
    let w = file_warnings("(defn f (n:int -> bool) (not= n \"1\"))");
    assert_eq!(count_containing(&w, "always true"), 1, "{w:?}");
}

#[test]
fn a_comparison_that_may_hold_is_not() {
    for source in [
        "(defn f (a b) (= a b))",
        "(defn f (a) (= a 1))",
        "(defn f (n:int -> bool) (= n 1))",
        "(defn f (n:(or nil int) -> bool) (= n nil))",
        "(defn f (xs) (= (list 1 2) (map xs inc)))",
        "(defn f () (= [1 2] (quote (1 2))))",
        "(defn f (= n:int) (= n \"1\"))",
    ] {
        let w = file_warnings(source);
        assert_eq!(count_containing(&w, NEVER_EQUAL), 0, "{source}: {w:?}");
    }
}

#[test]
fn a_dead_branch_on_a_comparison_is_reported_once() {
    let w = file_warnings("(defn f (n:int -> int) (if (= n \"1\") 0 n))");
    assert_eq!(w.len(), 1, "{w:?}");
}

#[test]
fn what_one_caller_passes_does_not_make_a_comparison_dead() {
    let w = file_warnings("(defn- f (n) (= n \"1\")) (defn g () (f 1))");
    assert_eq!(count_containing(&w, NEVER_EQUAL), 0, "{w:?}");
}

#[test]
fn what_one_caller_passes_does_not_reach_a_computed_value() {
    // `(string/split …)` is never empty, but another caller's list may be (KI-457).
    for source in [
        "(defn size (xs) (let (n (count xs)) (cond (= n 0) :none else n))) \
         (defn g (text:string) (size (string/split text \"/\")))",
        "(defn- size (xs) (let (items (into [] xs) n (count items)) (cond (= n 0) :none else n))) \
         (defn g (text:string) (size (string/split text \"/\")))",
        "(defn- shown (n) (let (text (if (int? n) :number n)) (string? text))) (defn g () (shown 1))",
    ] {
        let w = file_warnings(source);
        assert_eq!(count_containing(&w, NEVER_EQUAL), 0, "{source}: {w:?}");
        assert_eq!(count_containing(&w, "never be true"), 0, "{source}: {w:?}");
    }
}

#[test]
fn a_computed_value_no_caller_could_make_equal_is_still_reported() {
    let w = file_warnings(
        "(defn- absent? (xs) (let (n (count xs)) (= n \"\"))) (defn g () (absent? [1 2]))",
    );
    assert_eq!(count_containing(&w, NEVER_EQUAL), 1, "{w:?}");
}

#[test]
fn a_stored_test_of_a_rebound_global_proves_nothing_later() {
    // `free` was true when it was asked; the global has been set since (KI-457).
    for (header, test) in [
        ("", "(nil? *owner*)"),
        ("", "(and armed (nil? *owner*))"),
        ("(defmodule lender)", "(and armed (nil? *owner*))"),
    ] {
        let w = file_warnings(&format!(
            "{header} (def *owner* nil) \
             (defn f (armed) (let (free {test} _set (when free (def *owner* 7))) \
               (when free (= *owner* 7))))"
        ));
        assert_eq!(
            count_containing(&w, NEVER_EQUAL),
            0,
            "{header} {test}: {w:?}"
        );
    }
}

#[test]
fn a_changeable_global_of_a_module_is_not_typed_by_what_it_starts_as() {
    // The `*name*` rule read the whole `lender/*owner*`, which does not start with a `*` (KI-457).
    let w = file_warnings(
        "(defmodule lender) (def- *owner* nil) \
         (defn take (token:int) (def- *owner* token)) \
         (defn mine? (token:int -> bool) (= *owner* token))",
    );
    assert_eq!(count_containing(&w, NEVER_EQUAL), 0, "{w:?}");
}

#[test]
fn a_call_of_a_local_is_not_typed_by_the_global_of_its_name() {
    // `send` answers nil and `count` an int; these are the caller's own functions (KI-459).
    for source in [
        "(defn f (send) (= (send \"x\") \"s\"))",
        "(defn f (options) (let (count (get options :count) reply (count \"x\")) (= reply \"s\")))",
        "(defn f (options) (let (send (or options (fn (_text) 7))) (= (send \"x\") \"s\")))",
    ] {
        let w = file_warnings(source);
        assert_eq!(count_containing(&w, NEVER_EQUAL), 0, "{source}: {w:?}");
    }
    // The global itself keeps its type.
    let w = file_warnings("(defn f (xs) (= (count xs) \"s\"))");
    assert_eq!(count_containing(&w, NEVER_EQUAL), 1, "{w:?}");
}

#[test]
fn what_a_changeable_global_of_a_module_starts_as_is_no_verdict() {
    // Set to a string elsewhere; read directly, and through a local (KI-458).
    for read in ["(= *mode* \"b\")", "(let (mode *mode*) (= mode \"b\"))"] {
        let w = file_warnings(&format!(
            "(defmodule lender) (def *mode* 1) (defn b? () {read})"
        ));
        assert_eq!(count_containing(&w, NEVER_EQUAL), 0, "{read}: {w:?}");
    }
}

#[test]
fn arithmetic_over_a_setting_of_a_module_is_still_an_int() {
    // It read as `number`, and bedit's strict check went from 0 findings to 32 (KI-458).
    let w = file_warnings_mode(
        "(defmodule lender) (def *margin* 4) \
         (defn cut (text:string) (string/substring text 0 (+ *margin* 1)))",
        true,
    );
    assert_eq!(count_containing(&w, "got number"), 0, "{w:?}");
}
