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

/// `name`, a same-file function whose `(fn …)` form is `fn_src`, answers from a caller with
/// a LOCAL `first` (a parameter, so of unknown type) as it does from the file's top level:
/// the body's `first` is the global. (An IMAGE function is specialized in a scope of its
/// own anyway — `sigs::summaries`.)
fn assert_caller_does_not_leak(fn_src: &str, name: &str) {
    let mut interp = crate::Interp::new();
    let form = reader::read_one(&mut interp.heap, fn_src).expect("parse");
    let mut file = Ctx::default();
    file.add_file_global(intern(name));
    file.add_fn_form(intern(name), form);
    let from_file = specialized_from(&interp, name, &file);
    assert!(
        from_file.is_some(),
        "{name}'s body should type under a (vector int) argument"
    );
    let caller = file.bind(intern("first"), None);
    assert_eq!(
        specialized_from(&interp, name, &caller),
        from_file,
        "the caller's binding of `first` leaked into {name}'s body"
    );
}

#[test]
fn a_specialized_body_does_not_see_its_callers_bindings() {
    assert_caller_does_not_leak("(fn (xs) (first xs))", "scope-probe-pick");
}

#[test]
fn a_self_recursive_specialized_body_does_not_see_its_callers_bindings() {
    // Self-recursive: specialized by the fixpoint in `specialize_recursive`, which builds
    // its own scope for each round.
    assert_caller_does_not_leak(
        "(fn (xs) (if (empty? (rest xs)) (first xs) (scope-probe-last (rest xs))))",
        "scope-probe-last",
    );
}
