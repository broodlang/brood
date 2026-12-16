//! What a control-flow form can evaluate to is listed once (`walk::results`), for a
//! function's inferred result and its declared one alike; and a recursive call counts for
//! nothing only where its value is the function's own (`infer::result_ty`).

use super::*;

#[test]
fn a_recursive_call_in_both_branches_of_an_operand_still_returns() {
    // `(build 3)` is `(3 2 1)`. Read as a call never made, the operand left `nil`.
    let found = file_warnings(
        "(defn build (n) (if (= n 0) nil (cons n (if (< n 9) (build (- n 1)) (build (- n 2))))))\n\
         (defn one-of-them () (+ 1 (nth (build 3) 2)))",
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_guard_that_recurses_is_not_one_that_diverges() {
    // Its call returns, and the form after it runs.
    for again in ["(if (< n 9) (depth 1) (depth 2))", "(do (depth 1))"] {
        let found = file_warnings(&format!(
            "(defn depth (n) (do (when (> n 5) {again}) (if (> n 5) 7 \"low\")))\n\
             (defn deeper () (+ 1 (depth 9)))"
        ));
        assert!(found.is_empty(), "{again}: {found:?}");
    }
}

#[test]
fn a_loops_result_is_still_its_base_cases() {
    let found = file_warnings(
        "(defn total (n sum) (if (= n 0) sum (do (let (next (- n 1)) (total next (+ sum n))))))\n\
         (defn wrong () (count (total 3 0)))",
    );
    assert!(
        found
            .iter()
            .any(|w| w.contains("count: argument 1 expects countable, got int")),
        "{found:?}"
    );
}

#[test]
fn a_declared_result_reads_an_early_return_inside_try() {
    let found = file_warnings_mode(
        "(sig kept ((or nil int) -> int))\n\
         (defn kept (given) (try (when (nil? given) (error \"none\")) given (catch _err 0)))",
        true,
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_declared_result_reads_both_values_of_a_try() {
    let found = file_warnings(
        "(sig attempt (int -> int))\n(defn attempt (n) (try n (catch _err \"failed\")))",
    );
    assert!(
        found.iter().any(|w| w.contains("\"failed\" would not")),
        "{found:?}"
    );
}
