//! **What a call hands its callback**: the type at each of the callback's parameters, and
//! which of them is an index of a collection in scope. `(map xs f)` hands `f` an element,
//! `(fold xs init f)` the accumulator and an element, a callee with a declared arrow what
//! the arrow says.
//!
//! One answer for everyone who asks: the walk, checking the callback's body; inference,
//! typing its result; and the two collectors of call sites (a private function's, a
//! `let`-bound literal's), for which being handed over is being called.

use super::*;

/// What a callback is called with.
#[derive(Clone)]
pub(in crate::types::check) struct Handed {
    /// One type per parameter, `None` where the call says nothing of it.
    pub(in crate::types::check) types: Vec<Option<Ty>>,
    /// The parameter that is an index of a collection, and the collection: each element of
    /// `(range (count xs))` is one of `xs` (ADR-350's `i < (count xs)`), so `(nth xs i)`
    /// reads an element and not `nil | element`.
    index: Option<(usize, Symbol)>,
}

impl Handed {
    /// Arguments of these types, and nothing more known of them.
    pub(in crate::types::check) fn of(types: Vec<Option<Ty>>) -> Handed {
        Handed { types, index: None }
    }

    /// These arguments, the one at `position` an element of `collection`.
    pub(in crate::types::check) fn with_element_of(
        heap: &Heap,
        collection: Value,
        position: usize,
        types: Vec<Option<Ty>>,
        ctx: &Ctx,
    ) -> Handed {
        let index = indexed_collection(heap, collection, ctx).map(|indexed| (position, indexed));
        Handed { types, index }
    }

    /// `scope`, in which the callback's parameters are bound to `names`, with what the call
    /// says of them beyond their types. A parameter spelled like the collection hides it.
    pub(in crate::types::check) fn relate(&self, scope: Ctx, names: &[Symbol]) -> Ctx {
        match self.index {
            Some((position, indexed))
                if scope.is_lexical_local(indexed) && !names.contains(&indexed) =>
            {
                match names.get(position) {
                    Some(&name) => scope.add_index_bound(name, indexed, 0),
                    None => scope,
                }
            }
            _ => scope,
        }
    }

    /// [`Handed::relate`] for a clause, whose heads may be patterns.
    pub(in crate::types::check) fn relate_heads(
        &self,
        heap: &Heap,
        scope: Ctx,
        heads: &[Value],
    ) -> Ctx {
        let hidden = |indexed: Symbol| {
            heads
                .iter()
                .any(|&head| pattern_syms(heap, head).contains(&indexed))
        };
        match self.index {
            Some((position, indexed)) if scope.is_lexical_local(indexed) && !hidden(indexed) => {
                match heads.get(position) {
                    Some(&Value::Sym(name)) => scope.add_index_bound(name, indexed, 0),
                    _ => scope,
                }
            }
            _ => scope,
        }
    }
}

/// The local that the elements of `collection` index, when it is `(range (count xs))`, or
/// `(range n)` with `n` let-bound as `(count xs)`. `None` for any other collection.
fn indexed_collection(heap: &Heap, collection: Value, ctx: &Ctx) -> Option<Symbol> {
    let range = list_items(heap, collection)?;
    let [Value::Sym(head), bound] = range[..] else {
        return None;
    };
    if !crate::symbol_is!(head, "range") || ctx.is_lexical_local(head) {
        return None;
    }
    match bound {
        Value::Sym(n) => ctx.count_alias(n),
        _ => match list_items(heap, bound)?[..] {
            [Value::Sym(count), Value::Sym(xs)]
                if crate::symbol_is!(count, "count") && !ctx.is_lexical_local(count) =>
            {
                Some(xs)
            }
            _ => None,
        },
    }
}

/// The callback a call hands its argument at some position, with what the callee
/// promises to call it with: `(argument position, Handed)`. `fits(arg, n)` says whether
/// the argument at that position is the callback the caller is asking about, taking `n`
/// parameters — the walk asks for a single-clause `fn` literal of that arity
/// ([`literal_fits`]), the caller-derived site collector for a bare name of one of its
/// candidates (`sigs::collect_private_sites`, ADR-341: a function handed to `map` is called
/// with the elements, so the combinator's promise is a site like any other). Three sources,
/// in order: a fold's accumulator + element, an element combinator's element, and a
/// declared or inferred ARROW at the position. One position only — the first that fits.
pub(in crate::types::check) fn callback_seed(
    heap: &Heap,
    form: Value,
    items: &[Value],
    ctx: &Ctx,
    fits: &dyn Fn(Value, usize) -> bool,
) -> Option<(usize, Handed)> {
    fold_callback_seed(heap, form, items, ctx, fits)
        .or_else(|| element_callback_seed(heap, items, ctx, fits))
        .or_else(|| arrow_callback_seed(heap, items, ctx, fits))
}

/// The walk's `fits`: a single-clause `fn` literal of exactly `wanted` parameters.
pub(in crate::types::check) fn literal_fits(heap: &Heap) -> impl Fn(Value, usize) -> bool + '_ {
    move |arg, wanted| {
        let Some(f_items) = list_items(heap, arg) else {
            return false;
        };
        if !matches!(f_items.first(), Some(&Value::Sym(h)) if is_fn_head(h)) {
            return false;
        }
        // Arity `wanted`, however the literal is written. `lambda_literal_arity`
        // deliberately bails on the CLAUSE form (its parts are clause lists, not bare
        // symbols), so a clause callback — the shape people reach for the moment they
        // want to match on the element — got no seed at all. Accept it when every clause
        // takes exactly `wanted` heads.
        matches!(lambda_literal_arity(heap, arg), Some(a) if a.min == wanted && a.max == Some(wanted))
            || clause_literal_takes(heap, arg) == Some(wanted)
    }
}

/// For `(fold coll init f)` / `(reduce coll init f)` / `(reduce f coll)` whose `f` fits two
/// parameters: `(1, (acc elem -> any))`. `None` when the head is neither (or a local of that name), `f` does not fit,
/// or the fold's type is unknown.
fn fold_callback_seed(
    heap: &Heap,
    form: Value,
    items: &[Value],
    ctx: &Ctx,
    fits: &dyn Fn(Value, usize) -> bool,
) -> Option<(usize, Handed)> {
    let Some(&Value::Sym(head)) = items.first() else {
        return None;
    };
    let is_fold = crate::symbol_is!(head, "fold") || crate::symbol_is!(head, "reduce");
    if !is_fold || items.len() < 3 || ctx.is_lexical_local(head) {
        return None;
    }
    // Positions come from `sigs::combinator_args` — the one place the data-first
    // convention is stated (ADR-308), so this cannot drift against the signatures.
    let (coll_arg, f) = crate::types::check::sigs::combinator_args(items)?;
    if !fits(f, 2) {
        return None;
    }
    // The fold's RESULT is what the accumulator is after the last step — and over a
    // provably non-empty input the result rule (rightly) leaves `init` out of it. The
    // callback's accumulator is what it is handed on EVERY step, and the first step is
    // handed `init` — `(fold [3 9 4] nil (fn (b x) (if (nil? b) x …)))` must not read `b`
    // as `3 | 9 | 4` and call its own `nil?` never true. Seed with
    // `init ∪ result` for the with-init forms, and with the first element — the seed of
    // a no-init `(reduce coll f)` — otherwise.
    let result = expr_ty(heap, form, ctx)?;
    let coll_ty = expr_ty(heap, coll_arg, ctx);
    let elem_union = coll_ty.as_ref().and_then(|t| t.elem_ty_union());
    let seed = match items.len() {
        4 => expr_ty(heap, items[2], ctx),
        _ => elem_union.clone(),
    };
    let acc = match seed {
        Some(seed) => seed.union(result),
        None => result,
    };
    let elem = coll_ty.and_then(|t| t.elem_ty()).unwrap_or(Ty::ANY);
    let types = vec![Some(acc), Some(elem)];
    let handed = Handed::with_element_of(heap, coll_arg, 1, types, ctx);
    Some((items.len() - 1, handed))
}

/// How many arguments a CLAUSE-form `fn` literal takes, when every clause agrees — the
/// clause-shaped sibling of [`lambda_literal_arity`], which bails on this form. `None` when
/// the literal is not clause-shaped, has no clauses, or its clauses disagree (a genuinely
/// multi-arity callback, which no combinator calls at two arities anyway).
pub(super) fn clause_literal_takes(heap: &Heap, f: Value) -> Option<usize> {
    let items = list_items(heap, f)?;
    if !matches!(items.first(), Some(&Value::Sym(h)) if is_fn_head(h)) {
        return None;
    }
    let parts = &items[1..];
    let parts = match parts.first() {
        Some(Value::Str(_)) if parts.len() > 1 => &parts[1..],
        _ => parts,
    };
    if parts.is_empty()
        || !parts
            .iter()
            .all(|&c| crate::eval::macros::is_clause(heap, c))
    {
        return None;
    }
    let mut takes: Option<usize> = None;
    for &clause in parts {
        let heads = list_items(heap, list_items(heap, clause)?.first().copied()?)?;
        match takes {
            None => takes = Some(heads.len()),
            Some(n) if n == heads.len() => {}
            Some(_) => return None,
        }
    }
    takes
}

/// The element-consuming combinators: their callback takes ONE argument, the element.
/// Only names whose callback is called with exactly the element — `sort-by`'s key fn,
/// `group-by`'s classifier, `map`'s transform — never one that is handed an index or a
/// pair alongside it.
pub(super) const ELEMENT_CALLBACK_COMBINATORS: &[&str] = &[
    "map",
    "seq/mapv",
    "mapcat",
    "seq/mapcatv",
    // Both spellings: the qualified one is how `seq/` names are written outside a
    // `(:use seq)` module, the bare one how they read inside it. Unlike the curated
    // signature table, a key here suppresses no lint — it only seeds a callback's
    // parameter type — so carrying both costs nothing and covers both call styles.
    "filter",
    "seq/filter",
    "reject",
    "seq/reject",
    "keep",
    "seq/keep",
    "each",
    "seq/take-while",
    "seq/drop-while",
    "seq/sort-by",
    "group-by",
    "seq/group-by",
    "any?",
    "every?",
    "find",
    "seq/find",
    "filterv",
    "seq/filterv",
    "min-by",
    "seq/min-by",
    "max-by",
    "seq/max-by",
    "index-where",
    "seq/index-where",
    "distinct-by",
    "seq/distinct-by",
];

/// For `(map coll f)` and its siblings whose `f` fits ONE parameter: `(1, (elem -> any))`.
///
/// The fold seed above existed; these did not, so a callback param bound `any` and its body
/// went unchecked: `(map ["s"] (fn (p) (+ p 1)))` was silent, because `any` is consistent
/// with `number`. The element type is exactly what the combinator promises to hand over, so
/// binding it is the same move `fold_callback_seed` already makes for the accumulator.
///
/// Bound as an INFERRED type (`check_fn_handed`, `dynamic_within`) rather than a declared
/// one, for the reason that function's own comment gives: an element type read by inclusion
/// would flag correct code where the collection's type is an over-approximation.
fn element_callback_seed(
    heap: &Heap,
    items: &[Value],
    ctx: &Ctx,
    fits: &dyn Fn(Value, usize) -> bool,
) -> Option<(usize, Handed)> {
    let Some(&Value::Sym(head)) = items.first() else {
        return None;
    };
    let name = name_of(head);
    if !ELEMENT_CALLBACK_COMBINATORS.contains(&name)
        || items.len() < 3
        || ctx.is_lexical_local(head)
    {
        return None;
    }
    // Same source of truth for argument order as the fold seed (ADR-308).
    let (coll_arg, f) = crate::types::check::sigs::combinator_args(items)?;
    if !fits(f, 1) {
        return None;
    }
    let elem = expr_ty(heap, coll_arg, ctx).and_then(|t| t.elem_ty())?;
    let handed = Handed::with_element_of(heap, coll_arg, 0, vec![Some(elem)], ctx);
    Some((items.len() - 1, handed))
}

/// For any call whose callee's signature declares an ARROW at position `i` and whose
/// argument there fits that arity: `(i, arrow)`. The general case of the two seeds above,
/// which name their combinators: any higher-order function — a `(sig each3
/// (… (buffer int int int -> buffer) -> …))` of the author's own — hands its lambda the
/// arrow's parameters, else they infer from their own body (`(+ start l)` → `number`)
/// and strict reports the very arithmetic the arrow declares as `int`. The
/// arrow's parameters are exactly what the callee promises to hand over (and its body is
/// checked against that promise, ADR-273), so binding them is the same move
/// `element_callback_seed` makes with an element type — and bound the same way, as an
/// INFERRED type, since a declared arrow may over-approximate.
///
/// The callee is resolved as the call check resolves it: a local whose own type is an
/// arrow first, then the file's declaration, the global's signature, the file's
/// inference. First matching position only (the seed API carries one).
fn arrow_callback_seed(
    heap: &Heap,
    items: &[Value],
    ctx: &Ctx,
    fits: &dyn Fn(Value, usize) -> bool,
) -> Option<(usize, Handed)> {
    let Some(&Value::Sym(head)) = items.first() else {
        return None;
    };
    let callee = ctx
        .get(head)
        .as_ref()
        .and_then(Ty::as_arrow)
        .cloned()
        .or_else(|| ctx.declared_sig(head))
        .or_else(|| {
            (!ctx.is_lexical_local(head) && !ctx.is_file_global(head))
                .then(|| sig_of(heap, head))
                .flatten()
        })
        .or_else(|| {
            (!ctx.is_lexical_local(head))
                .then(|| ctx.inferred_fn_sig(head))
                .flatten()
        })?;
    for (i, &arg) in items[1..].iter().enumerate() {
        let Some(param) = callee.param(i) else { break };
        let Some(arrow) = param.as_arrow() else {
            continue;
        };
        if arrow.rest.is_some() {
            continue;
        }
        if !fits(arg, arrow.params.len()) {
            continue;
        }
        let types = arrow.params.iter().cloned().map(Some).collect();
        return Some((i + 1, Handed::of(types)));
    }
    None
}
