//! An early return, `(when (nil? x) (error …))`, narrows what follows it in a function's own
//! body as it does in a `let`'s or a `do`'s (`walk::visit_body`, `walk::body_ty`).

use super::*;

const REFUSE: &str = "(when (not (int? given)) (error \"no\"))";

#[test]
fn it_narrows_the_rest_of_the_body() {
    let found = file_warnings_mode(
        "(sig twice ((or nil int) -> int))\n\
         (defn twice (given) (when (nil? given) (error \"none\")) (* 2 given))",
        true,
    );
    assert!(found.is_empty(), "{found:?}");
    // Only what follows it.
    let found = file_warnings_mode(
        "(sig twice ((or nil int) -> int))\n\
         (defn twice (given) (* 2 given) (when (nil? given) (error \"none\")) 1)",
        true,
    );
    assert!(
        found.iter().any(|w| w.contains("*: argument 2")),
        "{found:?}"
    );
}

#[test]
fn it_narrows_the_inferred_result() {
    for definition in [
        format!("(defn kept (given) {REFUSE} given)"),
        format!("(defn kept ((given) {REFUSE} given) ((given other) {REFUSE} given))"),
        format!("(defn kept (given &optional (other 1)) {REFUSE} given)"),
    ] {
        let found = file_warnings(&format!(
            "{definition}\n(defn wrong (given) (count (kept given)))"
        ));
        assert!(
            found
                .iter()
                .any(|w| w.contains("count: argument 1 expects countable, got int")),
            "{definition}: {found:?}"
        );
    }
}

#[test]
fn it_narrows_the_result_of_a_loaded_function() {
    let found = check_with_defs(
        &[&format!("(defn kept-loaded (given) {REFUSE} given)")],
        "(fn (given) (count (kept-loaded given)))",
    );
    assert!(
        found
            .iter()
            .any(|w| w.contains("count: argument 1 expects countable, got int")),
        "{found:?}"
    );
}

#[test]
fn it_narrows_a_callbacks_result() {
    let found = file_warnings_mode(
        "(sig whole ((list (or nil int)) -> (list int)))\n\
         (defn whole (items) (map items (fn (given) (when (nil? given) (error \"no\")) given)))",
        true,
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_recursive_call_before_the_result_is_no_early_return() {
    // `(walk-on nil)` returns, so `given` may still be nil after it.
    let found = file_warnings(
        "(defn walk-on (given) (when (nil? given) (walk-on 1)) (if (nil? given) \"none\" 5))\n\
         (defn fine () (count (walk-on nil)))",
    );
    assert!(found.is_empty(), "{found:?}");
    // A loaded function's result is worked out in one round when its last form does not
    // recurse, so nothing later corrects a call read as never returning.
    let found = check_with_defs(
        &[
            "(defn walk-loaded (given) (when (nil? given) (walk-loaded 1)) (if (nil? given) \"none\" 5))",
        ],
        "(count (walk-loaded nil))",
    );
    assert!(found.is_empty(), "{found:?}");
}
