//! The named `let` (ADR-1017): `(let go (index 0 acc nil) body…)` is a loop that calls itself
//! as `(go …)`. Rewritten here, so no engine and no later pass learns a new form.

use super::*;

/// `(let NAME (target init …) body…)` as `(letrec (NAME (fn (target …) body…)) (NAME init …))`,
/// or `None` when `items` is not a named `let`: its second element is no plain symbol.
///
/// The inits stand outside the loop, so `NAME` in one of them is whatever it is outside: such
/// a form calls the `letrec`'s value instead. A target that is a pattern is taken apart in a
/// `let` round the body, where a list pattern cannot be read as a clause of the `fn`.
pub(super) fn named_let(heap: &mut Heap, items: &[Value]) -> Result<Option<Value>, LispError> {
    let (Some(&head), Some(&name)) = (items.first(), items.get(1)) else {
        return Ok(None);
    };
    if !matches!(head, Value::Sym(symbol) if crate::symbol_is!(symbol, kw::LET)) {
        return Ok(None);
    }
    // In a template the name may be a hole, `(let ~name (index 0) …)`.
    let hole = hole_symbol(heap, name);
    let name_symbol = match (hole, name) {
        (Some(symbol), _) | (None, Value::Sym(symbol)) => symbol,
        _ => return Ok(None),
    };
    let bindings = match items.get(2).copied() {
        Some(list @ Value::Pair(_)) => heap.list_items(list),
        Some(Value::Nil) => Some(Vec::new()),
        Some(Value::Vector(_)) => return Err(crate::eval::vector_binding_container_error("let")),
        _ => None,
    };
    if bindings
        .as_deref()
        .is_some_and(|items| is_spliced(heap, items))
    {
        return Ok(None);
    }
    let Some(bindings) = bindings else {
        return Err(LispError::runtime(format!(
            "let: a loop named {} needs its bindings: (let {0} (index 0) … ({0} (inc index)))",
            value::symbol_name(name_symbol)
        )));
    };
    if bindings.len() % 2 != 0 || crate::eval::even_bindings_look_scheme(heap, &bindings) {
        return Err(crate::eval::scheme_binding_error(heap, "let", &bindings));
    }
    let mut params = Vec::with_capacity(bindings.len() / 2);
    let mut inits = Vec::with_capacity(bindings.len() / 2);
    let mut taken_apart = Vec::new();
    for binding in bindings.chunks_exact(2) {
        let (target, init) = (binding[0], binding[1]);
        if let Value::Sym(symbol) = target {
            if value::symbol_name_ref(symbol).starts_with('&') {
                return Err(LispError::runtime(format!(
                    "let: a loop takes its bindings by position, so it has no {}",
                    value::symbol_name(symbol)
                )));
            }
            params.push(target);
        } else {
            let whole = value::gensym("binding");
            params.push(whole);
            taken_apart.push(target);
            taken_apart.push(whole);
        }
        inits.push(init);
    }
    let params = heap.list(params);
    let mut function = vec![value::sym(kw::FN), params];
    if taken_apart.is_empty() {
        function.extend_from_slice(&items[3..]);
    } else {
        let taken_apart = heap.list(taken_apart);
        let mut inner = vec![head, taken_apart];
        inner.extend_from_slice(&items[3..]);
        function.push(heap.list(inner));
    }
    let function = heap.list(function);
    let binding = heap.list(vec![name, function]);
    let mut mentioned = Vec::new();
    for &init in &inits {
        collect_all_syms(heap, init, &mut mentioned);
    }
    // What a hole will hold is not known yet, so it may be a name an init uses.
    let named_outside = hole.is_some() || mentioned.contains(&name_symbol);
    let mut call = vec![name];
    if named_outside {
        call[0] = heap.list(vec![value::sym(kw::LETREC), binding, name]);
    }
    call.extend(inits);
    let call = heap.list(call);
    let whole = if named_outside {
        call
    } else {
        heap.list(vec![value::sym(kw::LETREC), binding, call])
    };
    if let Some(&list) = items.get(2) {
        heap.copy_form_pos(list, params);
        heap.copy_form_pos(list, binding);
        heap.copy_form_pos(list, function);
        heap.copy_form_pos(list, call);
    }
    Ok(Some(whole))
}

/// The `name` of the template hole `~name`.
fn hole_symbol(heap: &Heap, form: Value) -> Option<Symbol> {
    let hole = heap.list_items(form)?;
    match hole.as_slice() {
        &[Value::Sym(marker), Value::Sym(name)] if crate::symbol_is!(marker, kw::UNQUOTE) => {
            Some(name)
        }
        _ => None,
    }
}

/// Does a template fill in this binding list, whole (`~bindings`) or in part (`(~@pairs)`)?
/// Its names are not known until the macro runs.
fn is_spliced(heap: &Heap, bindings: &[Value]) -> bool {
    let is_marker = |form: Value, marker: &str| matches!(form, Value::Sym(symbol) if crate::core::value::symbol_is(symbol, marker));
    bindings
        .first()
        .is_some_and(|&head| is_marker(head, kw::UNQUOTE))
        || bindings.iter().any(|&item| {
            heap.list_items(item)
                .and_then(|items| items.first().copied())
                .is_some_and(|head| is_marker(head, kw::UNQUOTE_SPLICING))
        })
}

/// Rewrite each named `let` in the templates a macro builds, before the passes that read a
/// template's binders. `form` itself comes back when there is none. One those passes cannot take apart yet (its bindings are spliced in) is
/// left as written: the expansion is walked again, and an error belongs there.
pub(super) fn named_lets_in_templates(heap: &mut Heap, form: Value, in_template: bool) -> Value {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || match form {
        Value::Pair(_) => {
            let Some(items) = heap.list_items(form) else {
                return form;
            };
            let head_is = |name: &str| matches!(items[0], Value::Sym(head) if crate::core::value::symbol_is(head, name));
            if head_is(kw::QUOTE) {
                return form;
            }
            let inside = in_template || head_is(kw::QUASIQUOTE);
            let walked: Vec<Value> = items
                .iter()
                .map(|&item| named_lets_in_templates(heap, item, inside))
                .collect();
            if in_template && let Ok(Some(rewritten)) = named_let(heap, &walked) {
                heap.copy_form_pos(form, rewritten);
                return rewritten;
            }
            reuse_or_rebuild(heap, form, &items, walked)
        }
        Value::Vector(id) => {
            let items = heap.vector(id).to_vec();
            let walked: Vec<Value> = items
                .iter()
                .map(|&item| named_lets_in_templates(heap, item, in_template))
                .collect();
            if all_unchanged(&items, &walked) {
                return form;
            }
            heap.alloc_vector(walked)
        }
        _ => form,
    })
}
