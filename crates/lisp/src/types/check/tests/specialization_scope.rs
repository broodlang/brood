//! A specialized body's answer is a function of the callee and the argument types alone —
//! the key it is memoized under — so a named function's body is typed in a scope of its
//! own (`Ctx::body_scope`), never in the scope of the caller that happened to ask first.

use super::*;
use crate::core::value::intern;

/// `name` specialized for a `(vector int)` argument, asked from `caller`.
fn specialized_from(interp: &crate::Interp, name: &str, caller: &Ctx) -> Option<String> {
    // Each ask starts from an empty memo: the answer under test is the walk's, not a
    // remembered one.
    super::super::sigs::clear_sig_memo();
    super::super::sigs::specialized_ret(
        &interp.heap,
        intern(name),
        &[Some(ty_of_sig("(vector int)"))],
        caller,
    )
    .map(|ty| ty.to_string())
}

/// `name`, defined by `defn`, answers from a caller with a LOCAL `first` (a parameter, so
/// of unknown type) as it does from anywhere: the body's `first` is the global.
fn assert_caller_does_not_leak(defn: &str, name: &str) {
    let mut interp = crate::Interp::new();
    interp.eval_str(defn).expect("defn");
    let from_nowhere = specialized_from(&interp, name, &Ctx::default());
    assert!(
        from_nowhere.is_some(),
        "{name}'s body should type under a (vector int) argument"
    );
    let caller = Ctx::default().bind(intern("first"), None);
    assert_eq!(
        specialized_from(&interp, name, &caller),
        from_nowhere,
        "the caller's binding of `first` leaked into {name}'s body"
    );
}

#[test]
fn a_specialized_body_does_not_see_its_callers_bindings() {
    assert_caller_does_not_leak(
        "(defn scope-probe-pick (xs) (first xs))",
        "scope-probe-pick",
    );
}

#[test]
fn a_self_recursive_specialized_body_does_not_see_its_callers_bindings() {
    // Self-recursive: specialized by the fixpoint in `specialize_recursive`, which builds
    // its own scope for each round.
    assert_caller_does_not_leak(
        "(defn scope-probe-last (xs)
           (if (empty? (rest xs)) (first xs) (scope-probe-last (rest xs))))",
        "scope-probe-last",
    );
}
