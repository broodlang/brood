//! A typing question asked at the top — no typing in progress — is answered once while
//! nothing it rests on changes (`infer::answered_at_top`): the scope object, the file's
//! facts and the image's bindings. These pin the last two: a fact written, or a function
//! redefined, between two askings of the same question in the same scope.

use super::*;
use crate::core::value::{Tag, intern};
use crate::types::Sig;

#[test]
fn a_top_answer_is_worked_out_again_when_a_file_fact_is_written() {
    super::super::sigs::clear_sig_memo();
    let mut interp = crate::Interp::new();
    let form = reader::read_one(&mut interp.heap, "(top-probe-back 1)").expect("parse");
    let mut file = Ctx::default();
    file.add_file_global(intern("top-probe-back"));
    file.add_inferred_fn_sig(
        intern("top-probe-back"),
        Sig::new(vec![Ty::ANY], Ty::of(Tag::Int)),
    );
    let ask = |file: &Ctx| super::super::infer::expr_ty(&interp.heap, form, file);
    assert_eq!(ask(&file), Some(Ty::of(Tag::Int)));
    // The same scope object, its file's facts rewritten in place (as between passes).
    file.add_inferred_fn_sig(
        intern("top-probe-back"),
        Sig::new(vec![Ty::ANY], Ty::of(Tag::Str)),
    );
    assert_eq!(ask(&file), Some(Ty::of(Tag::Str)));
}

#[test]
fn a_top_answer_is_worked_out_again_when_a_function_is_redefined() {
    super::super::sigs::clear_sig_memo();
    let mut interp = crate::Interp::new();
    interp
        .eval_str("(defn top-probe-image (x) 1)")
        .expect("defn");
    // Held by a global, so the form outlives the evaluation that redefines the function.
    interp
        .eval_str("(def top-probe-form '(top-probe-image 2))")
        .expect("def");
    let form = interp.eval_str("top-probe-form").expect("form");
    let scope = Ctx::default();
    let before = super::super::infer::expr_ty(&interp.heap, form, &scope).map(|ty| ty.to_string());
    assert_eq!(before.as_deref(), Some("1"));
    interp
        .eval_str("(defn top-probe-image (x) \"s\")")
        .expect("redefine");
    let after = super::super::infer::expr_ty(&interp.heap, form, &scope).map(|ty| ty.to_string());
    assert!(
        matches!(after.as_deref(), Some("\"s\"") | Some("string")),
        "the answer about the old definition outlived it: {after:?}"
    );
}
