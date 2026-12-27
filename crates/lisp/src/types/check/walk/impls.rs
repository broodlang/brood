//! Ability impl return checking: an `impl`'s method bodies against the op's declared
//! `:-> RET` (ADR-180/181).

use super::*;

/// Impl-return conformance: walk the expanded tree for each `(register-impl 'A 'op :id
/// (fn params body…) 'ns)` and, when ability `A`'s op `op` declares a `:-> RET` return
/// type, check the impl's body against it. The gradual relation keeps this
/// false-positive-clean the same way the `sig` return check does — an over-approximated
/// body (a call result) is `dynamic` and defers; only a body *provably disjoint* from the
/// declared return warns. Called after `ctx.set_ability(…)`, so `ctx.ability()` is live.
pub(in crate::types::check) fn check_impl_returns(
    heap: &Heap,
    expanded: &[Value],
    ctx: &Ctx,
    out: &mut Vec<Finding>,
) {
    // Not `is_empty`: a file may only implement an ability the prelude declares (`Comparable`).
    if ctx.ability().is_none() {
        return;
    }
    for &form in expanded {
        walk_impl_returns(heap, form, ctx, out);
    }
}

pub(super) fn walk_impl_returns(heap: &Heap, form: Value, ctx: &Ctx, out: &mut Vec<Finding>) {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        let Some(items) = list_items(heap, form) else {
            return;
        };
        if let Some(&Value::Sym(head)) = items.first() {
            if crate::symbol_is!(head, kw::QUOTE) || crate::symbol_is!(head, kw::QUASIQUOTE) {
                return;
            }
            if head_name(head) == kw::REGISTER_IMPL {
                check_one_impl_return(heap, &items, ctx, out);
            }
        }
        for &item in items.get(1..).unwrap_or(&[]) {
            walk_impl_returns(heap, item, ctx, out);
        }
    })
}

/// Check one `(register-impl 'A 'op :id (fn params body…) 'ns)` against its op's declared
/// return type. The ability + op names come from the two quoted args; the impl fn is
/// arg 4.
pub(super) fn check_one_impl_return(
    heap: &Heap,
    items: &[Value],
    ctx: &Ctx,
    out: &mut Vec<Finding>,
) {
    let info = match ctx.ability() {
        Some(i) => i,
        None => return,
    };
    let (Some(ability), Some(op)) = (
        items.get(1).and_then(|&v| quoted_sym_name(heap, v)),
        items.get(2).and_then(|&v| quoted_sym_name(heap, v)),
    ) else {
        return;
    };
    let Some(ret) = info.op_ret_by_name(&ability, &op) else {
        return;
    };
    // An `any` declared return imposes no constraint — nothing to check.
    if ret.is_any() {
        return;
    }
    // The key is one id, or a vector of them for an ability that dispatches on several
    // arguments (ADR-1022): what each dispatched argument is, by position.
    let key = items.get(3).copied();
    let id_of = |v: Value| match v {
        Value::Keyword(k) => Some(value::symbol_name(k)),
        _ => None,
    };
    let dispatched: Vec<(usize, Option<String>)> = match key {
        Some(Value::Vector(ids)) => {
            let positions = ctx.joint().and_then(|joint| joint.positions_of(&ability));
            let ids = heap.vector(ids).iter().enumerate();
            ids.map(|(index, &id)| {
                let position = positions.and_then(|positions| positions.get(index));
                (position.copied().unwrap_or(index), id_of(id))
            })
            .collect()
        }
        Some(key) => vec![(0, id_of(key))],
        None => Vec::new(),
    };
    let Some(&fn_form) = items.get(4) else {
        return;
    };
    let Some(fn_items) = list_items(heap, fn_form) else {
        return;
    };
    if !matches!(fn_items.first(), Some(&Value::Sym(s)) if is_fn_head(s)) {
        return;
    }
    // Multi-clause impl fns aren't produced by `impl`; if one appears, don't try to
    // pin a single arity — skip.
    if crate::eval::macros::fn_is_arity_multi_clause(heap, &fn_items) {
        return;
    }
    let Some(&params_form) = fn_items.get(1) else {
        return;
    };
    // Bind the impl's params, seeding each with the op spec's declared `(name T)` type where
    // present (a contract, bound authoritatively like a sig param so the body checks against
    // it) and unknown otherwise, then grade the body's last form against the declared return.
    let param_types = info.op_params_by_name(&ability, &op);
    let mut scope = ctx.clone();
    for (i, p) in fn_params(heap, params_form).into_iter().enumerate() {
        match param_types
            .and_then(|pts| pts.get(i))
            .and_then(Option::as_ref)
        {
            Some(ty) => scope = scope.bind_sig_param(p, ty.clone()),
            // An impl is registered for a concrete key, so a param it dispatches on is that
            // record or that built-in kind, which the op spec cannot say (it is written once
            // for every implementor, before any of them exist). A record's shape is its
            // constructor's declared return, and the id names the constructor.
            //
            // Without this every `(get self :field)` reads `any`, so `(* (get r :w) (get r :h))`
            // widens to `number` and an op declared `:-> int` can never be satisfied by
            // arithmetic — which is what `ability_test` was reporting.
            None => {
                let id = dispatched
                    .iter()
                    .find(|(position, _)| *position == i)
                    .and_then(|(_, id)| id.as_deref());
                let seeded = id.and_then(|name| {
                    ctx.declared_sig(value::intern(name))
                        .map(|sig| sig.ret.clone())
                        .filter(|ty| ty.record_fields().is_some())
                        .or_else(|| crate::types::check::annot::base_ty(name))
                });
                scope = match seeded {
                    Some(ty) => scope.bind_sig_param(p, ty),
                    None => scope.bind(p, None),
                };
            }
        }
    }
    let body_start = match (fn_items.get(2), fn_items.get(3)) {
        (Some(Value::Str(_)), Some(_)) => 3,
        _ => 2,
    };
    let Some((&ret_form, earlier)) = fn_items.get(body_start..).and_then(|b| b.split_last()) else {
        return;
    };
    let g = gradual_of(heap, ret_form, &sequence_scope(heap, earlier, &scope));
    if !g.consistent_with_mode(ret.clone(), ctx.strict())
        && !ctx.is_suppressed(crate::types::check::ctx::SUPPRESS_TYPE_MISMATCH)
    {
        let id_str =
            key.map_or_default(|key| format!(" for {}", crate::syntax::printer::print(heap, key)));
        out.push(Finding::new(
            Lint::TypeMismatch,
            heap.form_pos_only(ret_form),
            format!(
                "ability {ability}/{op}{id_str}: declared return type {} but the impl yields {}{}",
                ret,
                g.bound,
                crate::types::check::walk::inclusion_reason(&g, ret, "the impl's"),
            ),
        ));
    }
}
