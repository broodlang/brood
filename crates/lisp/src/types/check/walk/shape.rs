//! The syntax-shape readers the whole checker shares: which heads are special, what a
//! `fn` form's params and defaults are, a `let`'s bindings, a pattern's binders, a
//! `do` body, a list's items. Pure readers — nothing here warns.

use super::*;
use crate::syntax::pattern::Pattern;

/// `symbol_name(s)` is a `String` allocation; we only need the spelling on
/// the rare *error* paths (unbound / arity / type-disjoint). Wrap as a
/// no-arg helper so the hot path (the whole `is_local` / `is_syntactic` /
/// `is_globally_bound` / `curated_sig` short-circuit) skips it entirely.
#[inline]
pub(in crate::types::check) fn name_of(s: Symbol) -> &'static str {
    value::symbol_name_ref(s)
}

/// Is `s` a **gensym temporary** — a `<prefix>__<digits>` name minted by macro
/// expansion (`value::gensym`)? Such a binding is compiler-introduced, so the
/// lints that only want *surface* (user-written) names — the unused-let-binding
/// lint and the broadened dead-clause lint (ADR-131) — exempt it: warning on a
/// name the user can't rename is noise. (A rare hand-written `x__1` is only a
/// missed warning, which these lints already tolerate.)
pub(in crate::types::check) fn is_gensym_sym(s: Symbol) -> bool {
    name_of(s)
        .rsplit_once("__")
        .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// True when `head` is a function-literal head — `fn`, the only spelling since
/// `lambda` was retired (ADR-162). Every reader of a `fn` shape (here,
/// [`guards::lambda_ret`], and `protocol`'s arity reader) asks this one predicate.
pub(in crate::types::check) fn is_fn_head(head: Symbol) -> bool {
    crate::symbol_is!(head, kw::FN)
}

/// Conservative reachability scan: does `sym` appear as a `Value::Sym`
/// *anywhere* in `form` — recursively, including in binder positions and
/// inside `quote`? Used by the unused-`let`-binding lint. False negatives are
/// acceptable (a shadowed reference counted as "used"); zero false positives.
pub(in crate::types::check) fn sym_appears_in(heap: &Heap, form: Value, sym: Symbol) -> bool {
    // A worklist, not recursion: it recursed on the CDR too, so a long flat list was as
    // deep as it was long, and a deep `let` body — the one shape the deep-form tests
    // did not build — overflowed the stack.
    let mut work = vec![form];
    while let Some(v) = work.pop() {
        match v {
            Value::Sym(s) if s == sym => return true,
            Value::Pair(pid) => {
                let (car, cdr) = heap.pair(pid);
                work.push(cdr);
                work.push(car);
            }
            Value::Vector(vid) => work.extend(heap.vector(vid).iter().copied()),
            // Map literals (`{:k v …}`) are heap maps, not pairs — scan both keys
            // and values, or a binding used only inside a `{…}` (very common: the
            // editor's minibuffer specs, `{:start s :end e}` edit forms) is falsely
            // reported unused, breaking the "false negatives only" invariant.
            Value::Map(mid) => {
                for &(k, val) in heap.map_entries(mid).iter() {
                    work.push(k);
                    work.push(val);
                }
            }
            // A set literal (`#{x y}`) evaluates its elements too, so a binding used only
            // inside one is used: `(let (x 1) #{x})` was reported unused.
            Value::Set(sid) => work.extend(heap.map_entries(sid).iter().map(|&(k, _)| k)),
            _ => {}
        }
    }
    false
}

/// Collect every `Value::Sym` that appears anywhere in `form` — recursively,
/// including binder positions. Used by the unused-`:use` and unused-private-`defn`
/// lints to build the full reference set of a file in one pass.
pub(super) fn collect_syms_into(heap: &Heap, form: Value, out: &mut HashSet<Symbol>) {
    // Deep-form stack safety — same stacker remedy as the walkers above.
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        collect_syms_into_inner(heap, form, out)
    })
}

pub(super) fn collect_syms_into_inner(heap: &Heap, form: Value, out: &mut HashSet<Symbol>) {
    match form {
        Value::Sym(s) => {
            out.insert(s);
        }
        Value::Pair(pid) => {
            let (car, cdr) = heap.pair(pid);
            collect_syms_into(heap, car, out);
            collect_syms_into(heap, cdr, out);
        }
        Value::Vector(vid) => {
            for &v in heap.vector(vid).iter() {
                collect_syms_into(heap, v, out);
            }
        }
        Value::Map(mid) => {
            for (k, v) in heap.map_entries(mid) {
                collect_syms_into(heap, k, out);
                collect_syms_into(heap, v, out);
            }
        }
        Value::Set(sid) => {
            for (element, _) in heap.map_entries(sid) {
                collect_syms_into(heap, element, out);
            }
        }
        _ => {}
    }
}

/// Collect every symbol that appears anywhere in `forms`.
pub(in crate::types::check) fn collect_all_syms(heap: &Heap, forms: &[Value]) -> HashSet<Symbol> {
    let mut out = HashSet::new();
    for &form in forms {
        collect_syms_into(heap, form, &mut out);
    }
    out
}

/// What the walk does at a head symbol. `Generic` is the fall-through for any
/// head that isn't one of the recognised special forms / skip-body markers —
/// the walk treats it as a normal call (resolves sig + arity, checks for
/// unbound). One [`SymbolMap`] lookup decides: pre-consolidation each call
/// allocated a `String` via `value::symbol_name` just to feed a chain of
/// `matches!(name.as_str(), "if" | …)` plus `skips_body(&name)` — that was
/// the hot allocation the review flagged. (`eval.rs` uses the same
/// `SymbolMap` pattern on its own loop.)
#[derive(Clone, Copy)]
pub(in crate::types::check) enum SpecialHead {
    /// `quote` / `comment` — return without descending. These hold *syntax*, not
    /// evaluated code, so nothing inside them is a reference.
    SkipBody,
    /// `quasiquote` (ADR-260) — a template is data, *except* for its `~` / `~@` escapes, which
    /// are ordinary code evaluated at expansion time in the macro's own scope. Descend
    /// to those and check them; everything else in the template is quoted. Skipping
    /// the whole form (as this did until the reach gate went in) is the same silent
    /// coverage boundary as KI-67 (`try`) and KI-70 (container literals): a rename
    /// that kills a name used inside `~(…)` left every gate green.
    Quasiquote,
    /// `error-of` / `assert-error` (and their `%try` expansions) — descend, but with
    /// every lint except `unbound` suppressed (KI-67). These forms deliberately
    /// exercise failures, so `(error-of (first 5))` must stay silent about the
    /// type misuse — that is the whole point of the form. An author's own `try`
    /// is NOT one of them: its `%try` is walked as ordinary code — the
    /// dispatch tells the two apart by the expansion's shape
    /// (`walk::provokes_failure_on_purpose`); an unexpanded `try` head (the
    /// fragment path) keeps the suppression, since its `catch` clause is syntax
    /// the generic call path would misread. An **unbound symbol**
    /// is a different class: it is never the failure under test unless the
    /// author says so, and skipping the body entirely meant a rename could
    /// leave a call site dead inside a `try` with every gate green. A test that
    /// really does assert on an unbound name opts out with
    /// `(check-allow :unbound …)`.
    ErrorTesting,
    If,
    /// `let` / `let*` — sequential bind, no pre-binding.
    Let,
    /// `letrec` — pre-bind every name before walking RHSs (mutual recursion).
    Letrec,
    /// `fn` / `lambda` — open a fresh scope with the params bound.
    Fn,
    /// `def` — `name` is a binder, value is an expression.
    Def,
    /// `defn` / `defmacro` — same shape as `fn`/`lambda` plus a binder name.
    Defn,
}

pub(in crate::types::check) static SPECIAL_HEAD: LazyLock<SymbolMap<SpecialHead>> =
    LazyLock::new(|| {
        use SpecialHead::*;
        [
            (kw::QUOTE, SkipBody),
            (kw::QUASIQUOTE, Quasiquote),
            (kw::TRY, ErrorTesting),
            (kw::ERROR_OF, ErrorTesting),
            (kw::ASSERT_ERROR, ErrorTesting),
            (kw::TRY_PRIM, ErrorTesting),
            // `(comment …)` expands to `nil` — its body is never evaluated, so
            // checking it would flag names that intentionally don't resolve (a
            // sketched call, a snippet from another project). The whole point of the
            // form is to hold code that doesn't run.
            (kw::COMMENT, SkipBody),
            (kw::IF, If),
            (kw::LET, Let),
            (kw::LETREC, Letrec),
            (kw::FN, Fn),
            (kw::DEF, Def),
            (kw::DEFN, Defn),
            (kw::DEFMACRO, Defn),
        ]
        .into_iter()
        .map(|(n, k)| (value::intern(n), k))
        .collect()
    });

/// Is `form` a `(%make-macro …)` combination — the value a `defmacro` lowers to
/// once expanded? Recognises a file-local macro definition in the expanded tree
/// (where the `defmacro` head is gone, replaced by `(def name (%make-macro …))`).
pub(super) fn is_make_macro_form(heap: &Heap, form: Value) -> bool {
    matches!(list_items(heap, form).as_deref(),
        Some([Value::Sym(h), ..]) if crate::symbol_is!(*h, "%make-macro"))
}

/// Does the value form of a `def` resolve to a **variadic** `fn`/`lambda` — one
/// whose parameter list (in any arm of a multi-arity fn) contains a `&` rest
/// marker? Reads the `(def name (fn …))` shape `defn` expands to; `false` for a
/// non-`fn` value or a fixed-arity one.
pub(super) fn def_value_is_variadic(heap: &Heap, value_form: Value) -> bool {
    let Some(items) = fn_form_items(heap, value_form) else {
        return false;
    };
    // items = [fn, params-or-arm, body…]. A multi-arity fn has clause *lists*
    // (`((a) …) ((a & b) …)`); a single-arity fn has the param list directly.
    let rest = &items[1..];
    let rest = match rest.first() {
        // Peel a leading docstring for the single-arity shape.
        Some(Value::Str(_)) if rest.len() > 1 => &rest[1..],
        _ => rest,
    };
    rest.iter().any(|&part| part_has_rest(heap, part))
}

/// True if `part` — either a single-arity parameter list (`(a & b)`) or a
/// multi-arity clause (`((a & b) body…)`) — introduces a `&` rest parameter.
/// Checks the form as a param list, and if its first element is itself a list
/// (the clause shape), checks that nested param list too.
pub(super) fn part_has_rest(heap: &Heap, part: Value) -> bool {
    if params_form_has_rest(heap, part) {
        return true;
    }
    // Multi-arity clause: ((params) body…) — look at the inner param list.
    match list_items(heap, part) {
        Some(items) => items
            .first()
            .is_some_and(|&inner| params_form_has_rest(heap, inner)),
        None => false,
    }
}

/// The arity a `fn`/`lambda` **definition** admits, read off its own parameter
/// list(s) — the same fact [`sigs::arity_of`](crate::types::check::sigs::arity_of) reads from a
/// *loaded* closure, recovered from the form for a function defined in the file
/// being checked (which is never loaded — see [`Ctx::file_arity`](crate::types::check::ctx::Ctx)).
///
/// Multi-arm closures collapse to the interval **hull** (smallest min, largest max),
/// exactly as `arity_of` does: sound (it over-accepts a gap between two arms) and
/// never a false positive. `None` when the form isn't a `fn`, or when a parameter
/// list isn't a readable list/vector — the caller then leaves the call unchecked,
/// which is the pre-existing behaviour.
pub(in crate::types::check) fn fn_form_arity(heap: &Heap, value_form: Value) -> Option<Arity> {
    let items = fn_form_items(heap, value_form)?;
    let forms = &items[1..];
    // A leading docstring is not a parameter list.
    let forms = match forms.first() {
        Some(Value::Str(_)) if forms.len() > 1 => &forms[1..],
        _ => forms,
    };
    if crate::eval::macros::fn_is_arity_multi_clause(heap, &items) {
        let mut hull: Option<Arity> = None;
        for &clause in forms {
            let plist = *list_items(heap, clause)?.first()?;
            let a = params_arity(heap, plist)?;
            hull = Some(match hull {
                None => a,
                Some(h) => Arity {
                    min: h.min.min(a.min),
                    max: match (h.max, a.max) {
                        (Some(x), Some(y)) => Some(x.max(y)),
                        _ => None,
                    },
                },
            });
        }
        return hull;
    }
    params_arity(heap, *forms.first()?)
}

/// The arity one parameter list admits: the required binders before any marker,
/// widened by `&optional` (a range) and by `&`/`&rest` (unbounded). Mirrors the
/// closure `Arm::min_arity`/`max_arity` the runtime computes from the same list.
/// `None` for a form that isn't a parameter list at all (so the caller stays silent
/// rather than guessing).
pub(super) fn params_arity(heap: &Heap, params: Value) -> Option<Arity> {
    let items = match params {
        Value::Vector(id) => heap
            .vector(id)
            .iter()
            .copied()
            .collect::<crate::types::check::walk::ListItems>(),
        // `()` reads as `nil` — a real, empty parameter list.
        Value::Nil => crate::types::check::walk::ListItems::new(),
        Value::Pair(_) => list_items(heap, params)?,
        _ => return None,
    };
    let mut required = 0usize;
    let mut optional = 0usize;
    let mut seen_optional = false;
    for item in items {
        if let Value::Sym(s) = item {
            if crate::symbol_is!(s, kw::AMP) || crate::symbol_is!(s, kw::AMP_REST) {
                // Everything from here on is collected into one rest binder.
                return Some(Arity::at_least(required));
            }
            if crate::symbol_is!(s, kw::AMP_OPTIONAL) {
                seen_optional = true;
                continue;
            }
        }
        if seen_optional {
            optional += 1;
        } else {
            required += 1;
        }
    }
    Some(if seen_optional {
        Arity::range(required, required + optional)
    } else {
        Arity::exact(required)
    })
}

/// `(quote X)` → `Some(X)`; `None` for anything else.
pub(in crate::types::check) fn unquote(heap: &Heap, v: Value) -> Option<Value> {
    match list_items(heap, v)?.as_slice() {
        &[Value::Sym(head), inner] if crate::symbol_is!(head, kw::QUOTE) => Some(inner),
        _ => None,
    }
}

/// `(quote SYM)` → the symbol's name; used to read `register-impl`'s quoted ability / op.
pub(super) fn quoted_sym_name(heap: &Heap, v: Value) -> Option<String> {
    match unquote(heap, v)? {
        Value::Sym(s) | Value::Keyword(s) => Some(value::symbol_name(s)),
        _ => None,
    }
}

/// The bare (last `/`-segment) name of a symbol head — `ability/register-impl` and a
/// bare `%register-impl` both read as `"%register-impl"`.
pub(in crate::types::check) fn head_name(sym: Symbol) -> String {
    let full = value::symbol_name(sym);
    full.rsplit('/').next().unwrap_or(&full).to_string()
}

/// The items of `form` when it is an `(fn …)` form, else `None` —
/// so `check_def` can recognise the `(def name (fn …))` shape that `defn`
/// expands to.
/// Is this `def`'s value a `fn` form — i.e. does the name denote a *function*, so that
/// a signature is the right thing to say about it?
pub(in crate::types::check) fn is_fn_value_form(heap: &Heap, form: Value) -> bool {
    fn_form_items(heap, form).is_some()
}

pub(in crate::types::check) fn fn_form_items(heap: &Heap, form: Value) -> Option<ListItems> {
    let items = list_items(heap, form)?;
    match items.first()? {
        &Value::Sym(s) if is_fn_head(s) => Some(items),
        _ => None,
    }
}

/// The set of parameter-binder symbols introduced by a `fn`/`defn`/`defmacro`
/// parameter list. Handles the three Brood shapes uniformly:
///
/// - positional: `(x y z)` → `{x, y, z}`
/// - optional:   `(x &optional (y 0))` → `{x, y}`
/// - rest:       `(x & ys)` → `{x, ys}`
///
/// `&` / `&optional` themselves are markers, not binders, so they're filtered
/// out. The result is *just* what would be in scope — used to seed `Ctx`
/// without false-flagging the inner body's references.
/// Does this parameter list end in a `& rest` tail? (The `&`/`&rest` marker; a
/// bare-symbol binder follows it.) Used to seed the rest binder as `list<elem>`, and to
/// tell a variadic function. A vector or list param list is accepted; a non-list form
/// (e.g. a docstring) yields `false`.
pub(in crate::types::check) fn params_form_has_rest(heap: &Heap, form: Value) -> bool {
    let items = heap.list_or_vector_items(form).unwrap_or_default();
    items.iter().any(|&it| {
        matches!(it, Value::Sym(s) if crate::symbol_is!(s, kw::AMP) || crate::symbol_is!(s, kw::AMP_REST))
    })
}

/// Per binder of `form` (aligned with [`fn_params`]), the `&optional` default expression
/// — `(name default)` — or `None` for a plain parameter / an optional without one.
pub(in crate::types::check) fn fn_param_defaults(heap: &Heap, form: Value) -> Vec<Option<Value>> {
    let items = heap.list_or_vector_items(form).unwrap_or_default();
    let mut out = Vec::new();
    for item in items {
        match item {
            Value::Sym(s) => {
                if crate::symbol_is!(s, kw::AMP)
                    || crate::symbol_is!(s, kw::AMP_OPTIONAL)
                    || crate::symbol_is!(s, kw::AMP_REST)
                {
                    continue;
                }
                out.push(None);
            }
            Value::Pair(_) | Value::Vector(_) => {
                let inner = match item {
                    Value::Vector(id) => heap
                        .vector(id)
                        .iter()
                        .copied()
                        .collect::<crate::types::check::walk::ListItems>(),
                    _ => list_items(heap, item).unwrap_or_default(),
                };
                if let Some(Value::Sym(_)) = inner.first() {
                    out.push(inner.get(1).copied());
                }
            }
            _ => {}
        }
    }
    out
}

/// One arm of a `fn`/`lambda` form: the parameter list it binds and the body that runs
/// under it. See [`fn_arms`].
pub(in crate::types::check) struct FnArm {
    /// The parameter list as written — a CLAUSE head for a multi-clause fn, which may be
    /// a pattern list (`((x y) acc)`); `Nil` for a clause that is not a list at all.
    pub(in crate::types::check) params: Value,
    /// The body forms, past a single-arm fn's docstring.
    pub(in crate::types::check) body: Vec<Value>,
    /// Is this one clause of a multi-clause fn (so its head may be patterns, and its
    /// parameters are in scope in its own body alone)?
    pub(in crate::types::check) clause: bool,
}

/// THE reading of a `fn`/`lambda` form's arms, `items` being the form's items (its head
/// first): one arm for `(fn (params) [doc] body…)`, one per clause for the multi-clause
/// `(fn [doc] ((a) …) ((a b) …))`.
///
/// Every walker that binds a fn's parameters goes through this rather than reading
/// `items[1]`: a multi-clause fn's second item is its first CLAUSE, and read as a
/// parameter list it bound the head of that clause's body as a local, left that body
/// unwalked and walked the other clauses as calls. That was repeated walker by walker
/// (the caller-derived sites, the let-lambda derivation, `:pure`, the self-call
/// specializer, exhaustiveness) before the reading had one home.
///
/// A clause that is not a list comes back as a body with no parameters, so it is still
/// walked. A fn with no parameter list at all has no arms.
pub(in crate::types::check) fn fn_arms(heap: &Heap, items: &[Value]) -> Vec<FnArm> {
    if items.len() > 1 && crate::eval::macros::fn_is_arity_multi_clause(heap, items) {
        let clauses = match &items[1..] {
            [Value::Str(_), rest @ ..] if !rest.is_empty() => rest,
            rest => rest,
        };
        return clauses
            .iter()
            .map(|&clause| match list_items(heap, clause) {
                Some(parts) if !parts.is_empty() => FnArm {
                    params: parts[0],
                    body: parts[1..].to_vec(),
                    clause: true,
                },
                _ => FnArm {
                    params: Value::Nil,
                    body: vec![clause],
                    clause: true,
                },
            })
            .collect();
    }
    let Some(&params) = items.get(1) else {
        return Vec::new();
    };
    let body_start = match (items.get(2), items.get(3)) {
        (Some(Value::Str(_)), Some(_)) => 3,
        _ => 2,
    };
    vec![FnArm {
        params,
        body: items
            .get(body_start..)
            .map_or_else(Vec::new, <[Value]>::to_vec),
        clause: false,
    }]
}

/// The names an arm's parameter list binds: [`fn_params`] for a plain list, every
/// pattern binder for a clause head (`((x y) acc)` binds `x`, `y` and `acc`).
pub(in crate::types::check) fn arm_binders(heap: &Heap, arm: &FnArm) -> Vec<Symbol> {
    if !arm.clause {
        return fn_params(heap, arm.params);
    }
    let mut names = fn_params(heap, arm.params);
    for head in heap.list_or_vector_items(arm.params).unwrap_or_default() {
        if matches!(head, Value::Pair(_) | Value::Vector(_)) {
            for name in Pattern::parse(heap, head).binders() {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    names
}

pub(in crate::types::check) fn fn_params(heap: &Heap, form: Value) -> Vec<Symbol> {
    use crate::syntax::typed::{self as typed, TypedName};
    let items = heap.list_or_vector_items(form).unwrap_or_default();
    let mut out = Vec::new();
    // A raw `defn` parameter list may carry types (ADR-420): `x:int` binds `x`, `xs:` binds
    // `xs` and the form after it is its type, and `-> R` ends the binders.
    let mut skip_type_form = false;
    for item in items {
        if std::mem::take(&mut skip_type_form) {
            continue;
        }
        match item {
            Value::Sym(s) => {
                // Lock-free `symbol_is` to filter the parameter-list markers
                // — three name compares without ever allocating the spelling.
                if crate::symbol_is!(s, kw::AMP)
                    || crate::symbol_is!(s, kw::AMP_OPTIONAL)
                    || crate::symbol_is!(s, kw::AMP_REST)
                {
                    continue;
                }
                if crate::symbol_is!(s, typed::ARROW) {
                    break;
                }
                match typed::split(value::symbol_name_ref(s)) {
                    Some(TypedName::Inline(name, _)) => out.push(value::intern(name)),
                    Some(TypedName::Next(name)) => {
                        out.push(value::intern(name));
                        skip_type_form = true;
                    }
                    None => out.push(s),
                }
            }
            // `&optional` defaults: `(name default)` — the binder is at [0].
            Value::Pair(_) | Value::Vector(_) => {
                let inner = match item {
                    Value::Vector(id) => heap
                        .vector(id)
                        .iter()
                        .copied()
                        .collect::<crate::types::check::walk::ListItems>(),
                    _ => list_items(heap, item).unwrap_or_default(),
                };
                if let Some(&Value::Sym(s)) = inner.first() {
                    match typed::split(value::symbol_name_ref(s)) {
                        Some(t) => out.push(value::intern(t.name())),
                        None => out.push(s),
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The binders of a destructuring pattern with the type each takes from a value of
/// `rhs_ty`: a flat `[a b c]` / `(a b c)` over a `(vector T)` / `(list T)` binds each name
/// to `T` — a short value is a match ERROR at runtime, never a nil-fill, so the element is
/// exactly `T` — and over a tuple to that position's type; a `& rest` binder collects a
/// `list<T>`. `_` binds nothing. Anything the position can't pin (a nested pattern, a
/// literal constraint beside it, an unknown RHS) binds to `None` — in scope, unknown —
/// which is what every binder got before this existed, when `(let ([x y w h] rect) (- w 1))`
/// read `w` as unknown under a `(vector int)` sig.
pub(in crate::types::check) fn pattern_bindings(
    heap: &Heap,
    pat: Value,
    rhs_ty: Option<&Ty>,
) -> Vec<(Symbol, Option<Ty>)> {
    let parsed = Pattern::parse(heap, pat);
    let names = parsed.binders();
    // A `never` right-hand side — a call that always throws, or a return still at the
    // joint fixpoint's ⊥ seed — has no positions to read: every binder is `never`, which
    // contributes nothing to a derived parameter. Bound UNKNOWN instead, `(inc i2)` would
    // read `number` in the first round and the ascent could never come back down.
    if rhs_ty.is_some_and(Ty::is_never) {
        return names.into_iter().map(|s| (s, Some(Ty::NEVER))).collect();
    }
    let unknown = || names.iter().map(|&s| (s, None)).collect();
    // Only a flat sequence of names is typed by position; `&optional` slots are not.
    let (items, rest): (&[Pattern], Option<&Pattern>) = match &parsed {
        Pattern::Vector(items) => (items, None),
        Pattern::List(seq) if seq.optional.is_empty() => (&seq.required, seq.rest.as_deref()),
        _ => return unknown(),
    };
    let is_name = |item: &Pattern| matches!(item, Pattern::Bind(_) | Pattern::Wildcard);
    if !items.iter().all(is_name) || !rest.is_none_or(is_name) {
        return unknown();
    }
    let elem = rhs_ty.and_then(|t| t.elem_ty());
    // A positional shape — a vector tuple or a list shape — types each binder by its
    // position, and a `& rest` binder by the positions that remain.
    let tuple = rhs_ty.and_then(|t| t.positional_elems());
    if elem.is_none() && tuple.is_none() {
        return unknown();
    }
    let mut out = Vec::new();
    for (position, item) in items.iter().enumerate() {
        if let Pattern::Bind(s) = item {
            let ty = match &tuple {
                Some(elems) => elems.get(position).cloned(),
                None => elem.clone(),
            };
            out.push((*s, ty));
        }
    }
    if let Some(Pattern::Bind(s)) = rest {
        let rest_ty = match &tuple {
            Some(elems) => Some(match elems.get(items.len()..) {
                Some(tail) if !tail.is_empty() => Ty::list_shape_of(tail.to_vec()),
                _ => Ty::of(crate::types::Tag::Nil),
            }),
            None => elem.map(Ty::list_of),
        };
        out.push((*s, rest_ty));
    }
    out
}

/// The binder symbols of a destructuring pattern ([`Pattern::binders`]), used to put a
/// pattern-let's names in scope for the unbound-symbol check where no per-position type is
/// available.
pub(super) fn pattern_syms(heap: &Heap, pat: Value) -> Vec<Symbol> {
    Pattern::parse(heap, pat).binders()
}

/// The PATH each binder of a flat vector pattern names, when the right-hand side is itself
/// a path (`r`, `(:res state)`): `(let ([tag v] r) …)` binds `tag` to `r[0]` and `v` to
/// `r[1]`. The `let` binders record these as path aliases, so a guard on `tag` narrows
/// `r`'s tuple alternatives — and through them `v` (`Ctx::narrow_path`) — the way the
/// `match` compiler's own `(let (el (%vector-ref m 0)) …)` already did. A rest binder ends
/// the positions; `_` binds nothing; a nested pattern is skipped.
pub(in crate::types::check) fn pattern_path_aliases(
    heap: &Heap,
    pat: Value,
    rhs: Value,
) -> Vec<(Symbol, Symbol, Vec<PathKey>)> {
    let (Value::Vector(_), Some((base, keys))) =
        (pat, crate::types::check::guards::path_of(heap, rhs))
    else {
        return Vec::new();
    };
    let Some(items) = bindings(heap, pat) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (position, item) in items.into_iter().enumerate() {
        let Value::Sym(s) = item else { continue };
        let nm = name_of(s);
        if nm == "&" {
            break;
        }
        if nm == "_" {
            continue;
        }
        let mut path = keys.clone();
        path.push(PathKey::Index(position));
        out.push((s, base, path));
    }
    out
}

/// Bind a destructuring pattern's binders in `scope`: each to its position's type
/// ([`pattern_bindings`]) and, over a path, to the path it names
/// ([`pattern_path_aliases`]). The one rule the three `let` binders — the walk's,
/// `expr_ty`'s and `gradual_of`'s — share, so they cannot drift apart again.
pub(in crate::types::check) fn bind_pattern(
    heap: &Heap,
    mut scope: Ctx,
    pat: Value,
    rhs: Value,
    rhs_ty: Option<&Ty>,
) -> Ctx {
    for (sym, ty) in pattern_bindings(heap, pat, rhs_ty) {
        scope = scope.bind(sym, ty);
    }
    for (sym, base, keys) in pattern_path_aliases(heap, pat, rhs) {
        if scope.is_lexical_local(base) {
            scope = scope.add_path_alias(sym, base, keys);
        }
    }
    scope
}

/// Parse a `let` bindings form — accepts both `(name val name val …)` lists
/// and `[name val name val …]` vectors, the two shapes the reader emits.
pub(in crate::types::check) fn bindings(heap: &Heap, form: Value) -> Option<Vec<Value>> {
    heap.list_or_vector_items(form)
}

/// The body forms of a `(do …)`, or `None` for anything else. `defn-`/`def-` expand to
/// one, so a walk over top-level forms that does not look inside a `do` cannot see a
/// module-private definition at all.
pub(in crate::types::check) fn do_body(heap: &Heap, form: Value) -> Option<Vec<Value>> {
    let items = list_items(heap, form)?;
    let head = items.first()?;
    if !matches!(head, Value::Sym(s) if crate::symbol_is!(*s, "do")) {
        return None;
    }
    Some(items[1..].to_vec())
}

/// The elements of a proper list, or `None` for an improper list / non-list. Inline up to
/// [`LIST_ITEMS_INLINE`] elements: the checker collects every form it reads, nearly all of
/// them short, and a heap `Vec` each was the commonest allocation of a check.
pub(in crate::types::check) fn list_items(heap: &Heap, mut v: Value) -> Option<ListItems> {
    let mut out = ListItems::new();
    loop {
        match v {
            Value::Nil => return Some(out),
            Value::Pair(p) => {
                let (head, tail) = heap.pair(p);
                out.push(head);
                v = tail;
            }
            _ => return None,
        }
    }
}

/// How many elements [`list_items`] holds without allocating.
pub(in crate::types::check) const LIST_ITEMS_INLINE: usize = 8;

/// A form's elements, as [`list_items`] returns them.
pub(in crate::types::check) type ListItems = smallvec::SmallVec<[Value; LIST_ITEMS_INLINE]>;

/// The elements of a proper list of at most `max` elements, without allocating; `None` for a
/// longer list, an improper list or a non-list. For the shape tests that ask of every form
/// "is this `(let (g c) (if …))`?" or "is this `(get m :k)`?": collecting a whole body to see
/// that it is not three long was 4% of checking b3d.
pub(in crate::types::check) fn list_upto(
    heap: &Heap,
    mut v: Value,
    max: usize,
) -> Option<smallvec::SmallVec<[Value; 4]>> {
    let mut out = smallvec::SmallVec::new();
    loop {
        match v {
            Value::Nil => return Some(out),
            Value::Pair(p) if out.len() < max => {
                let (head, tail) = heap.pair(p);
                out.push(head);
                v = tail;
            }
            _ => return None,
        }
    }
}

/// Does `form` name any of `names` anywhere — as a call head or an operand, at any depth
/// (inside lists, vectors and maps)? Conservative on purpose: quoted data counts too.
pub(in crate::types::check) fn form_mentions_any(
    heap: &Heap,
    form: Value,
    names: &[Symbol],
) -> bool {
    !names.is_empty() && form_mentions(heap, form, |name| names.contains(&name))
}

/// [`form_mentions_any`] for the names `wanted` picks out.
pub(in crate::types::check) fn form_mentions(
    heap: &Heap,
    form: Value,
    wanted: impl Fn(Symbol) -> bool,
) -> bool {
    let mut work = vec![form];
    while let Some(node) = work.pop() {
        match node {
            Value::Sym(name) if wanted(name) => return true,
            Value::Pair(_) => {
                // Onto the work list in place; an improper list contributes nothing.
                let mark = work.len();
                let mut rest = node;
                while let Value::Pair(pair) = rest {
                    let (head, tail) = heap.pair(pair);
                    work.push(head);
                    rest = tail;
                }
                if !matches!(rest, Value::Nil) {
                    work.truncate(mark);
                }
            }
            Value::Vector(id) => work.extend(heap.vector(id).iter().copied()),
            Value::Map(id) => {
                for (key, entry) in heap.map_entries(id) {
                    work.push(key);
                    work.push(entry);
                }
            }
            _ => {}
        }
    }
    false
}

/// How many of a parameter list's binders are REQUIRED — the ones before the first
/// `&optional` / `&` / `&rest` marker.
pub(in crate::types::check) fn required_param_count(heap: &Heap, form: Value) -> usize {
    let items = heap.list_or_vector_items(form).unwrap_or_default();
    items
        .iter()
        .take_while(|item| {
            !matches!(item, Value::Sym(s)
                if crate::symbol_is!(*s, kw::AMP)
                    || crate::symbol_is!(*s, kw::AMP_OPTIONAL)
                    || crate::symbol_is!(*s, kw::AMP_REST))
        })
        .count()
}
