//! What a call hands its callback is worked out once (`walk::Handed`), for the body the
//! walk checks, the result inference types, and the sites that derive a function's
//! parameters.

use super::*;

/// The `--strict` findings about types in a module holding `definition`, whose `items` is a
/// `(list int)`.
fn over_items(definition: &str) -> Vec<String> {
    let module = format!("(defmodule indexes)\n{definition}");
    file_warnings_mode(&module, true)
        .into_iter()
        .filter(|found| found.contains("expects") || found.contains("declared"))
        .collect()
}

#[test]
fn a_result_read_by_index_holds_elements() {
    // The walk knew `at` for an index of `items`; the result's type did not.
    for body in [
        "(map (range (count items)) (fn (at) (nth items at)))",
        "(let (size (count items)) (map (range size) (fn (at) (nth items at))))",
        "(map (range (count items)) (fn ((at) (nth items at))))",
    ] {
        let found = over_items(&format!(
            "(sig same ((list int) -> (list int)))\n(defn same (items) {body})"
        ));
        assert!(found.is_empty(), "{body}: {found:?}");
    }
}

#[test]
fn a_folds_index_is_its_element() {
    for step in [
        "(fn (sum at) (+ sum (nth items at)))",
        "(fn ((sum at) (+ sum (nth items at))))",
    ] {
        let found = over_items(&format!(
            "(sig total ((list int) -> int))\n\
             (defn total (items) (fold (range (count items)) 0 {step}))"
        ));
        assert!(found.is_empty(), "{step}: {found:?}");
    }
}

#[test]
fn a_folds_accumulator_is_no_index() {
    // It starts at 7, past the end of a short list.
    for step in [
        "(fn (reached _at) (+ 1 (nth items reached)))",
        "(fn ((reached _at) (+ 1 (nth items reached))))",
    ] {
        let found = over_items(&format!(
            "(sig jump ((list int) -> any))\n\
             (defn jump (items) (fold (range (count items)) 7 {step}))"
        ));
        assert!(
            found.iter().any(|message| message.contains("nil | int")),
            "{step}: {found:?}"
        );
    }
}

#[test]
fn a_callee_that_promises_no_element_hands_no_index() {
    let found = over_items(
        "(sig past ((list int) (int -> any) -> any))\n\
         (defn past (numbers act) (act (+ 100 (count numbers))))\n\
         (sig use-past ((list int) -> any))\n\
         (defn use-past (items) (past (range (count items)) (fn (at) (+ 1 (nth items at)))))",
    );
    assert!(
        found.iter().any(|message| message.contains("nil | int")),
        "{found:?}"
    );
}

#[test]
fn a_parameter_hides_the_collection_it_is_spelled_like() {
    for step in [
        "(fn (items at) [(+ 1 (nth items at))])",
        "(fn ((items at) [(+ 1 (nth items at))]))",
    ] {
        let found = over_items(&format!(
            "(sig hidden ((list int) -> any))\n\
             (defn hidden (items) (fold (range (count items)) [1] {step}))"
        ));
        assert!(!found.is_empty(), "{step}");
    }
}

#[test]
fn a_site_in_a_callback_sees_the_index() {
    // `twice` is private and `double` a local: both take their parameter from the call.
    for definition in [
        "(defn- twice (number) (* 2 number))\n\
         (sig doubled ((list int) -> any))\n\
         (defn doubled (items) (map (range (count items)) (fn (at) (twice (nth items at)))))",
        "(sig doubled ((list int) -> any))\n\
         (defn doubled (items)\n\
           (let (double (fn (number) (* 2 number)))\n\
             (map (range (count items)) (fn (at) (double (nth items at))))))",
    ] {
        let found = over_items(definition);
        assert!(found.is_empty(), "{definition}: {found:?}");
    }
}

#[test]
fn a_local_named_like_a_combinator_is_not_it() {
    for call in [
        "(defn through (each) (each [1 2] (fn (item) (count item))))",
        "(defn through (fold) (fold [1 2] 0 (fn (sum item) (+ (count sum) (count item)))))",
    ] {
        let found = over_items(call);
        assert!(found.is_empty(), "{call}: {found:?}");
    }
}

#[test]
fn a_local_named_range_counts_nothing() {
    // Its elements are no negative numbers, so only the bound is in question.
    let found = over_items(
        "(sig by-own-range ((list int) -> (list int)))\n\
         (defn by-own-range (items)\n\
           (let (range (fn (size) [(+ 100 (count [size])) 200]))\n\
             (map (range (count items)) (fn (at) (nth items at)))))",
    );
    assert!(
        found.iter().any(|message| message.contains("nil | int")),
        "{found:?}"
    );
}
