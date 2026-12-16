//! Which forms inside a control-flow form can be its value, and the scope each is read in —
//! one list for the inferencer (`infer::expr_ty`) and the return check's gradual typing
//! ([`gradual_of`]), which each had the same forms written out again and differed in them.

use super::*;

/// Which of a form's values can reach the whole form's.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::types::check) enum Share {
    /// All of them.
    Whole,
    /// The falsy ones: an operand of `and` before the last, which is the value only when it
    /// ends the chain.
    Falsy,
    /// The truthy ones: an operand of `or` before the last.
    Truthy,
}

impl Share {
    /// The part of `ty` that reaches the whole form.
    pub(in crate::types::check) fn of(self, ty: Ty) -> Ty {
        match self {
            Share::Whole => ty,
            Share::Falsy => ty.intersect(Ty::truthy().negate()),
            Share::Truthy => ty.intersect(Ty::truthy()),
        }
    }
}

/// A form whose value can be the whole form's.
pub(in crate::types::check) struct ResultPosition {
    pub(in crate::types::check) form: Value,
    pub(in crate::types::check) scope: Ctx,
    pub(in crate::types::check) share: Share,
}

/// Everything a control-flow form can evaluate to.
#[derive(Default)]
pub(in crate::types::check) struct Results {
    /// The forms that can be its value. One in a branch its test rules out
    /// ([`Ctx::is_dead`]) is not listed.
    pub(in crate::types::check) positions: Vec<ResultPosition>,
    /// What it answers when none of them is: the `nil` of an `if` with no else, the `true`
    /// of an empty `and`.
    pub(in crate::types::check) otherwise: Option<Ty>,
    /// It never gets as far as a value: its test does not.
    pub(in crate::types::check) never: bool,
}

impl Results {
    fn push(&mut self, form: Value, scope: Ctx) {
        self.push_share(form, scope, Share::Whole);
    }

    fn push_share(&mut self, form: Value, scope: Ctx, share: Share) {
        self.positions.push(ResultPosition { form, scope, share });
    }

    /// The value of a body: its last form, after the early returns before it; `nil` for an
    /// empty one.
    fn push_body(&mut self, heap: &Heap, body: &[Value], scope: &Ctx) {
        match body.split_last() {
            Some((&last, earlier)) => self.push(last, sequence_scope(heap, earlier, scope)),
            None => self.otherwise = Some(NIL_TY),
        }
    }
}

/// The results of the form `items`, whose head is `head`, read in `ctx`. `None` when it is no
/// control-flow form, or is one malformed.
pub(in crate::types::check) fn results(
    heap: &Heap,
    head: Symbol,
    items: &[Value],
    ctx: &Ctx,
) -> Option<Results> {
    let mut results = Results::default();
    if crate::symbol_is!(head, kw::IF) {
        branch_results(heap, items, ctx, &mut results)?;
    } else if crate::symbol_is!(head, kw::DO) {
        results.push_body(heap, &items[1..], ctx);
    } else if crate::symbol_is!(head, kw::LET) || crate::symbol_is!(head, kw::LETREC) {
        let binds = bindings(heap, *items.get(1)?)?;
        if binds.len() % 2 != 0 || items.len() < 3 {
            return None;
        }
        let scope = let_scope(heap, items, &binds, ctx, &mut ScopeOnly)?;
        results.push_body(heap, &items[2..], &scope);
    } else if crate::symbol_is!(head, kw::TRY_PRIM) && items.len() == 3 {
        // `(%try (fn () body…) (fn (err) handler…))`, what `try` expands to.
        thunk_results(heap, items[1], ctx, &mut results)?;
        thunk_results(heap, items[2], ctx, &mut results)?;
    } else {
        surface_results(heap, head, items, ctx, &mut results)?;
    }
    Some(results)
}

/// The results of `(if test then else)`.
fn branch_results(heap: &Heap, items: &[Value], ctx: &Ctx, results: &mut Results) -> Option<()> {
    // `(if test)` runs its test and answers `nil` whichever way it goes. Unknown here would
    // hide the shape where it matters: it is nearly always a slipped paren.
    if items.len() == 2 {
        results.otherwise = Some(NIL_TY);
        return Some(());
    }
    if items.len() != 3 && items.len() != 4 {
        return None;
    }
    let test = items[1];
    // A LITERAL condition selects its branch: only nil and false are falsy, and every other
    // literal is truthy, so `(if true 1 "a")` is `1`, not `1 | "a"`.
    let taken = match test {
        Value::Nil | Value::Bool(false) => Some(false),
        Value::Bool(true) | Value::Int(_) | Value::Float(_) | Value::Keyword(_) | Value::Str(_) => {
            Some(true)
        }
        _ => None,
    };
    // A test that never produces a value selects no branch. Both scopes are dead under it,
    // and no result at all would read as the UNKNOWN: what a destructuring `let` over a
    // `never` yielded, through the pattern lowering's `(if (vector? g) … (throw …))`.
    if taken.is_none() && expr_ty(heap, test, ctx).is_some_and(|ty| ty.is_never()) {
        results.never = true;
        return Some(());
    }
    let (then_scope, else_scope) = crate::types::check::guards::branch_scopes(heap, test, ctx);
    if taken != Some(false) && (taken.is_some() || !then_scope.is_dead()) {
        results.push(items[2], then_scope);
    }
    if taken != Some(true) {
        match items.get(3) {
            Some(&other) if taken.is_some() || !else_scope.is_dead() => {
                results.push(other, else_scope)
            }
            Some(_) => {}
            None => results.otherwise = Some(NIL_TY),
        }
    }
    Some(())
}

/// The result of calling one of `%try`'s two thunks, a `fn` literal of plain parameters.
fn thunk_results(heap: &Heap, thunk: Value, ctx: &Ctx, results: &mut Results) -> Option<()> {
    let items = fn_form_items(heap, thunk)?;
    let (names, declared, _) = crate::types::check::infer::lambda_params(heap, *items.get(1)?)?;
    let mut scope = ctx.clone();
    for (name, ty) in names.into_iter().zip(declared) {
        scope = scope.bind(name, ty);
    }
    let body = items.get(2..).filter(|body| !body.is_empty())?;
    results.push_body(heap, body, &scope);
    Some(())
}

/// The results of a form as written, before its macro is expanded: a fragment of source, or
/// a file that does not compile.
fn surface_results(
    heap: &Heap,
    head: Symbol,
    items: &[Value],
    ctx: &Ctx,
    results: &mut Results,
) -> Option<()> {
    if crate::symbol_is!(head, kw::WHEN) {
        let body = items.get(2..).unwrap_or_default();
        if let Some(&test) = items.get(1)
            && !body.is_empty()
        {
            let (scope, _) = crate::types::check::guards::branch_scopes(heap, test, ctx);
            if !scope.is_dead() {
                results.push_body(heap, body, &scope);
            }
        }
        results.otherwise = Some(NIL_TY);
    } else if crate::symbol_is!(head, kw::TRY) {
        let body = &items[1..];
        let (body, catch) = match body.split_last() {
            Some((&last, before)) if crate::types::check::infer::is_catch_clause(heap, last) => {
                (before, list_items(heap, last))
            }
            _ => (body, None),
        };
        results.push_body(heap, body, ctx);
        if let Some(catch) = catch {
            let scope = match catch.get(1) {
                Some(&Value::Sym(name)) => ctx.clone().bind(name, None),
                _ => ctx.clone(),
            };
            results.push_body(heap, catch.get(2..).unwrap_or_default(), &scope);
        }
    } else if crate::symbol_is!(head, kw::COND) {
        for &result in items.iter().skip(2).step_by(2) {
            results.push(result, ctx.clone());
        }
    } else if crate::symbol_is!(head, kw::CASE) && items.len() >= 4 {
        // `(case key value result … default)`: the second of each pair, and a lone last.
        for clause in items[2..].chunks(2) {
            results.push(*clause.last()?, ctx.clone());
        }
    } else if crate::symbol_is!(head, kw::MATCH) {
        for &body in items.iter().skip(3).step_by(2) {
            results.push(body, ctx.clone());
        }
    } else if crate::symbol_is!(head, kw::AND) || crate::symbol_is!(head, kw::OR) {
        let (short, empty) = if crate::symbol_is!(head, kw::AND) {
            (Share::Falsy, Ty::of(value::Tag::Bool))
        } else {
            (Share::Truthy, NIL_TY)
        };
        match items[1..].split_last() {
            Some((&last, earlier)) => {
                for &operand in earlier {
                    results.push_share(operand, ctx.clone(), short);
                }
                results.push(last, ctx.clone());
            }
            None => results.otherwise = Some(empty),
        }
    } else {
        return None;
    }
    Some(())
}
