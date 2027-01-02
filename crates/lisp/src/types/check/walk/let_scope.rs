//! How a `let` or `letrec` types its bindings and builds the scope its body is read in — one
//! rule for every pass that reads a `let`: the walk, the inferencer, the return check's
//! gradual typing, and the passes that collect call sites. Each had its own copy, and they
//! disagreed: a guard stored in a name narrowed under one and not under another.
//!
//! [`let_scope`] runs the rule; a pass that does something at each binding says so through
//! [`LetPass`].

use super::*;

/// One `name value` pair of a `let`, as [`let_scope`] reaches it.
pub(in crate::types::check) struct Binding<'derived> {
    /// The binder: a symbol, or a destructuring pattern.
    pub(in crate::types::check) pattern: Value,
    /// The value's form.
    pub(in crate::types::check) rhs: Value,
    /// The parameter types a `fn` literal's callers hand it ([`derived_let_lambda`]).
    pub(in crate::types::check) params: Option<&'derived [Option<Ty>]>,
}

/// What a pass does while [`let_scope`] goes through a `let`'s bindings. The defaults are
/// those of a pass that only wants the scope.
pub(in crate::types::check) trait LetPass {
    /// Whether the bindings are typed at all. A pass that knows it reads nothing under this
    /// `let` leaves every binder unknown.
    fn types_bindings(&self) -> bool {
        true
    }

    /// Whether a `fn`-valued binder's parameters are derived from its callers. The collector
    /// of those very callers says no: deriving each `fn` binder it met on the way would walk
    /// that binder's reach in turn, twice per level of nesting.
    fn derives_parameters(&self) -> bool {
        true
    }

    /// The type of a binding's value in `scope`.
    fn type_of(&mut self, heap: &Heap, rhs: Value, scope: &Ctx) -> Option<Ty> {
        expr_ty(heap, rhs, scope)
    }

    /// A binding is reached: `scope` is what its value is evaluated in. `false` ends the pass.
    fn reach(&mut self, _heap: &Heap, _binding: &Binding, _scope: &Ctx) -> bool {
        true
    }

    /// The binding is typed and in scope: `before` is the scope without it, `after` the scope
    /// with it.
    fn bound(
        &mut self,
        _heap: &Heap,
        _binding: &Binding,
        _ty: Option<&Ty>,
        _before: &Ctx,
        _after: &mut Ctx,
    ) {
    }
}

/// The pass that only wants the scope.
pub(in crate::types::check) struct ScopeOnly;

impl LetPass for ScopeOnly {}

/// The scope the body of `(let BINDS BODY…)` is read in, built from `ctx` one binding at a
/// time. `items` is the whole form, `binds` its bindings. `None` when the pass ended early.
pub(in crate::types::check) fn let_scope(
    heap: &Heap,
    items: &[Value],
    binds: &[Value],
    ctx: &Ctx,
    pass: &mut dyn LetPass,
) -> Option<Ctx> {
    let letrec =
        matches!(items.first(), Some(&Value::Sym(head)) if crate::symbol_is!(head, kw::LETREC));
    let pairs: Vec<(Value, Value)> = binds
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[pattern, rhs]| (pattern, rhs))
        .collect();
    let mut scope = ctx.clone();
    for &(pattern, rhs) in &pairs {
        if let Value::Sym(name) = pattern
            && (letrec || is_closure_form(heap, rhs))
        {
            scope = scope.bind(name, None);
        }
    }
    let derived = if pass.types_bindings() && pass.derives_parameters() && !ctx.literals_underived()
    {
        derived_binders(heap, items, &pairs, &scope, pass)
    } else {
        Vec::new()
    };
    for (index, &(pattern, rhs)) in pairs.iter().enumerate() {
        let callers = derived.get(index).and_then(Option::as_ref);
        let binding = Binding {
            pattern,
            rhs,
            params: callers.map(|(params, _)| params.as_slice()),
        };
        if !pass.reach(heap, &binding, &scope) {
            return None;
        }
        let ty = if pass.types_bindings() {
            callers
                .and_then(|(params, ret)| derived_let_lambda_arrow(params, ret))
                .or_else(|| typed_loop_arrow(heap, pattern, rhs, &scope))
                .or_else(|| pass.type_of(heap, rhs, &scope))
        } else {
            None
        };
        let mut after = let_bind_scope(heap, scope.clone(), pattern, rhs, ty.clone());
        pass.bound(heap, &binding, ty.as_ref(), &scope, &mut after);
        if let Value::Sym(name) = pattern
            && crate::types::check::explain::explains()
        {
            after.note_origin(name, rhs);
        }
        scope = after;
    }
    Some(scope)
}

/// Whether a binding's value is a closure made where it stands. Such a closure resolves its
/// own name, and its siblings', by late lookup when it is called, so those names are in scope
/// in it even under a plain `let`.
fn is_closure_form(heap: &Heap, rhs: Value) -> bool {
    fn_form_items(heap, rhs).is_some() || crate::eval::macros::typed_fn_lambda(heap, rhs).is_some()
}

/// The arrow of a typed lambda bound to a name: its parameters are declared, so nothing is
/// derived, and an open result is typed with the name's own calls read as the loop they are.
fn typed_loop_arrow(heap: &Heap, pattern: Value, rhs: Value, scope: &Ctx) -> Option<Ty> {
    let Value::Sym(name) = pattern else {
        return None;
    };
    let items = list_items(heap, rhs)?;
    let (sig, lambda) = crate::types::check::infer::typed_fn_parts(heap, &items)?;
    crate::types::check::infer::typed_lambda_arrow(heap, sig, lambda, Some(name), scope)
}

/// Per binding, what its callers make of a `fn` literal ([`derived_let_lambda`]). Its callers
/// are in the body, in the later bindings, and in the closures bound before it, which reach it
/// by late lookup. They are typed in the scope every binder is bound in.
fn derived_binders(
    heap: &Heap,
    items: &[Value],
    pairs: &[(Value, Value)],
    scope: &Ctx,
    pass: &mut dyn LetPass,
) -> Vec<Option<DerivedLambda>> {
    let derivable = |&(pattern, rhs): &(Value, Value)| {
        matches!(pattern, Value::Sym(_)) && has_plain_parameters(heap, rhs)
    };
    if !pairs.iter().any(derivable) {
        return Vec::new();
    }
    // The forms each such binder's name can be called from; empty for any other binder.
    let reach: Vec<Vec<Value>> = pairs
        .iter()
        .enumerate()
        .map(|(index, pair)| {
            if !derivable(pair) {
                return Vec::new();
            }
            pairs
                .iter()
                .enumerate()
                .filter(|&(other, &(_, value))| {
                    other > index || (other < index && is_closure_form(heap, value))
                })
                .map(|(_, &(_, value))| value)
                .chain(items[2..].iter().copied())
                .collect()
        })
        .collect();
    let mut full = scope.clone();
    for (&(pattern, rhs), reach) in pairs.iter().zip(&reach) {
        // A literal's own type matters to its callers only where one call's result reaches
        // another's arguments, so a name mentioned once stays unknown: typing the literal
        // here is one more typing of its whole body at every level of nesting.
        let ty = match pattern {
            Value::Sym(name) if derivable(&(pattern, rhs)) => mentioned_twice(heap, reach, name)
                .then(|| pass.type_of(heap, rhs, &full.with_literals_underived()))
                .flatten(),
            _ => pass.type_of(heap, rhs, &full),
        };
        full = let_bind_scope(heap, full, pattern, rhs, ty);
    }
    pairs
        .iter()
        .zip(&reach)
        .map(|(pair, reach)| match *pair {
            (Value::Sym(name), rhs) if derivable(pair) => {
                derived_let_lambda(heap, name, rhs, reach, &full)
            }
            _ => None,
        })
        .collect()
}

/// Whether a form is a `fn` literal whose parameters its callers could decide: at least one,
/// all plain names. A `match` lowers to a nest of literals with none, one inside the other for
/// every clause, so whatever is done for a literal here is done once more per clause.
fn has_plain_parameters(heap: &Heap, rhs: Value) -> bool {
    fn_form_items(heap, rhs)
        .and_then(|items| list_items(heap, *items.get(1)?))
        .is_some_and(|params| {
            !params.is_empty()
                && params.iter().all(
                    |param| matches!(param, Value::Sym(name) if !name_of(*name).starts_with('&')),
                )
        })
}

/// Whether `name` appears at least twice in `forms`.
fn mentioned_twice(heap: &Heap, forms: &[Value], name: Symbol) -> bool {
    let mut pending = forms.to_vec();
    let mut seen = false;
    while let Some(form) = pending.pop() {
        match form {
            Value::Sym(symbol) if symbol == name => {
                if seen {
                    return true;
                }
                seen = true;
            }
            Value::Pair(pair) => {
                let (head, tail) = heap.pair(pair);
                pending.push(head);
                pending.push(tail);
            }
            Value::Vector(id) => pending.extend(heap.vector(id).iter().copied()),
            Value::Set(id) => pending.extend(heap.set_elems(id)),
            Value::Map(id) => {
                for (key, entry) in heap.map_entries(id) {
                    pending.push(key);
                    pending.push(entry);
                }
            }
            _ => {}
        }
    }
    false
}

/// The type of a body's value, a function's or any other sequence's: its last form, read in
/// the scope the early returns before it leave ([`sequence_scope`]). `None` for an empty one.
pub(in crate::types::check) fn body_ty(heap: &Heap, body: &[Value], scope: &Ctx) -> Option<Ty> {
    let (&last, earlier) = body.split_last()?;
    if earlier.is_empty() {
        return expr_ty(heap, last, scope);
    }
    expr_ty(heap, last, &sequence_scope(heap, earlier, scope))
}

/// Walk a body: each form by `visit`, in the scope the early returns before it leave.
/// Answers the scope of the last one, or `None` when `visit` ended it.
pub(in crate::types::check) fn visit_body(
    heap: &Heap,
    body: &[Value],
    scope: &Ctx,
    mut visit: impl FnMut(Value, &Ctx) -> bool,
) -> Option<Ctx> {
    let mut scope = scope.clone();
    for (index, &form) in body.iter().enumerate() {
        if !visit(form, &scope) {
            return None;
        }
        if index + 1 < body.len()
            && let Some(next) = diverging_guard_scope(heap, form, &scope)
        {
            scope = next;
        }
    }
    Some(scope)
}

/// The scope the LAST form of a body sequence is typed in, after folding every preceding
/// form's [`diverging guard`](diverging_guard_scope) into it.
///
/// Inference types a `do`/`let` body as the type of its last form and never looked at the
/// forms before it — which is right for values (they are evaluated for effect) and wrong for
/// SCOPE: `(when (nil? root) (error …))` proves `root` is not nil for everything after it,
/// and that includes the body's result. Without this the walk narrowed (no warning inside
/// the function) while the inferred RETURN still carried the `nil`, so every caller was
/// reported instead — the same walk/inference split that let ADR-316 false-positive.
pub(in crate::types::check) fn sequence_scope(heap: &Heap, earlier: &[Value], ctx: &Ctx) -> Ctx {
    let mut scope = ctx.clone();
    for &form in earlier {
        if let Some(next) = diverging_guard_scope(heap, form, &scope) {
            scope = next;
        }
    }
    scope
}
