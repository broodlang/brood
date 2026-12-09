//! The same-file return fixpoint keeps each function's return while the file facts it read
//! stand still (`sigs::infer_return_from_form`): every round re-reads every return, and one
//! whose inputs have not moved is the same answer. A kept return is worked out again when a
//! fact it read moves — including one read by a completed specialization it reused.

use super::*;
use crate::core::value::{Tag, intern};
use crate::types::Sig;

fn returns_of(interp: &mut crate::Interp, src: &str, name: &str, file: &Ctx) -> Option<Ty> {
    let form = reader::read_one(&mut interp.heap, src).expect("parse");
    super::super::sigs::infer_return_from_form(&interp.heap, form, Some(intern(name)), file)
}

/// `(any) -> ret`, as same-file inference records a function.
fn returning(ret: Tag) -> Sig {
    Sig::new(vec![Ty::ANY], Ty::of(ret))
}

#[test]
fn a_kept_return_is_worked_out_again_when_a_callee_it_read_moves() {
    super::super::sigs::clear_sig_memo();
    let mut interp = crate::Interp::new();
    let front = reader::read_one(&mut interp.heap, "(fn (x) (kept-back x))").expect("parse");
    let mut file = Ctx::default();
    file.add_file_global(intern("kept-back"));
    file.add_inferred_fn_sig(intern("kept-back"), returning(Tag::Int));
    let infer = |file: &Ctx| {
        super::super::sigs::infer_return_from_form(
            &interp.heap,
            front,
            Some(intern("kept-front")),
            file,
        )
    };
    assert_eq!(infer(&file), Some(Ty::of(Tag::Int)));
    // The next round: the callee's return has moved.
    file.add_inferred_fn_sig(intern("kept-back"), returning(Tag::Str));
    assert_eq!(infer(&file), Some(Ty::of(Tag::Str)));
}

#[test]
fn a_kept_return_rests_on_what_a_reused_specialization_read() {
    super::super::sigs::clear_sig_memo();
    let mut interp = crate::Interp::new();
    // `kept-mid`'s own return says nothing (`any`), so it is re-typed for its callers, and
    // its body reads `kept-back`'s.
    let mid = reader::read_one(&mut interp.heap, "(fn (y) (kept-back y))").expect("parse");
    let mut file = Ctx::default();
    for name in ["kept-back", "kept-mid"] {
        file.add_file_global(intern(name));
    }
    file.add_fn_form(intern("kept-mid"), mid);
    file.add_inferred_fn_sig(intern("kept-mid"), Sig::new(vec![Ty::ANY], Ty::ANY));
    file.add_inferred_fn_sig(intern("kept-back"), returning(Tag::Int));
    // The first caller works the specialization out; the second reuses it.
    let first = returns_of(&mut interp, "(fn (x) (kept-mid x))", "kept-first", &file);
    assert_eq!(first, Some(Ty::of(Tag::Int)));
    let second_src = "(fn (z) (kept-mid z))";
    let second = reader::read_one(&mut interp.heap, second_src).expect("parse");
    let infer = |file: &Ctx| {
        super::super::sigs::infer_return_from_form(
            &interp.heap,
            second,
            Some(intern("kept-second")),
            file,
        )
    };
    assert_eq!(infer(&file), Some(Ty::of(Tag::Int)));
    // The next joint round: `kept-back` moved, and the specializations were dropped.
    file.add_inferred_fn_sig(intern("kept-back"), returning(Tag::Str));
    super::super::sigs::clear_specializations();
    assert_eq!(
        infer(&file),
        Some(Ty::of(Tag::Str)),
        "the second caller kept a return resting on a specialization of a moved callee"
    );
}
