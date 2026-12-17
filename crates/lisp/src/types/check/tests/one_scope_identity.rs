//! A scope is named by how it was built (`ctx::CtxId`), so the walk and the inferencer, which
//! each build the scope of a `let` or a branch, build the same one, and an answer worked out
//! for one is the other's.

use super::*;
use crate::core::value::{Tag, intern};
use crate::types::Sig;

#[test]
fn the_same_steps_from_one_scope_lead_to_one_scope() {
    super::super::sigs::clear_sig_memo();
    let (name, other) = (intern("identity-a"), intern("identity-b"));
    let root = Ctx::default();
    let build = |ty: Tag| {
        root.clone()
            .bind(name, Some(Ty::of(ty)))
            .bind(other, None)
            .add_alias(other, name)
            .narrow(other, Ty::of(ty))
    };
    assert_eq!(build(Tag::Int).id(), build(Tag::Int).id());
    assert_ne!(build(Tag::Int).id(), build(Tag::Str).id());
    assert_ne!(build(Tag::Int).id(), root.id());
    assert_ne!(root.clone().bind(name, None).id(), root.id());
}

#[test]
fn a_copy_written_to_is_another_scope() {
    // Two copies of one scope, each with a fact of its own about one function. Written in
    // place, so no step tells them apart; asked one after the other with nothing written in
    // between, so neither does the count of writes.
    super::super::sigs::clear_sig_memo();
    let mut interp = crate::Interp::new();
    let form = reader::read_one(&mut interp.heap, "(identity-probe 1)").expect("parse");
    let probe = intern("identity-probe");
    let mut first = Ctx::default();
    first.add_file_global(probe);
    let mut second = first.clone();
    first.add_inferred_fn_sig(probe, Sig::new(vec![Ty::ANY], Ty::of(Tag::Int)));
    second.add_inferred_fn_sig(probe, Sig::new(vec![Ty::ANY], Ty::of(Tag::Str)));
    let ask = |scope: &Ctx| super::super::infer::expr_ty(&interp.heap, form, scope);
    assert_eq!(ask(&first), Some(Ty::of(Tag::Int)));
    assert_eq!(ask(&second), Some(Ty::of(Tag::Str)));
}

#[test]
fn a_scope_inside_an_operand_is_not_typed_again_at_every_level_above_it() {
    // Each level is a call whose operand is a `let`. The walk types the operand, scope and
    // all, then descends into it and builds that scope itself: the same one, so what is in it
    // has been typed. With a scope of its own per pass the visits are quadratic in the depth.
    let visits = |depth: usize| {
        let source = (1..=depth).fold("(+ seed 1)".to_string(), |body, level| {
            format!("(+ 1 (let (held{level} seed) (+ held{level} {body})))")
        });
        let found = file_warnings(&format!("(defn deep (seed) {source})"));
        assert!(found.is_empty(), "{found:?}");
        crate::types::check::infer::expr_ty_visits()
    };
    let (shallow, deep) = (visits(5), visits(20));
    assert!(
        deep < shallow * 2,
        "four times as deep, {shallow} visits became {deep}"
    );
}
