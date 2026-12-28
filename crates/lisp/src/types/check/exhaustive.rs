//! Sealed-`match` exhaustiveness — ADR-187 part 2. Advisory, and **sound by construction**:
//! it warns only when a `match` provably leaves a possible case unhandled.
//!
//! A `match` on a scrutinee whose static type is a *finite, closed set of record ids* — the
//! type a sealed ability resolves to (ADR-181/186: `%{__id__: (:a | :b | …)}`) — should cover
//! every member id or carry a catch-all. This pass walks the **un-expanded** forms (`match`
//! survives only pre-expansion), resolves each scrutinee's type via [`expr_ty`] over a `Ctx`
//! it threads (defn params seeded from their `sig`, `let` bindings), extracts the id set, and
//! warns for any member no clause handles.
//!
//! Everything it cannot *prove* defers to silence, so it never false-positives:
//! - scrutinee type unknown / not a closed record-id set (`expr_ty` → `None`, or no keyword
//!   literal on `:__id__`) → no warning;
//! - an unguarded `(record NAME …)` arm counts as covering NAME regardless of its inner field
//!   pattern — over-counting coverage only ever *under*-warns (misses a partial-field gap),
//!   never invents one — while a `:when` guard or any non-record, non-catch-all arm defers the
//!   whole `match`;
//! - ids are compared by their final `mod/NAME` segment, so a name that fails to line up can
//!   only *under*-count coverage, never manufacture a gap.

use std::collections::BTreeSet;

use crate::core::heap::Heap;
use crate::core::value::{self, Value};
use crate::error::Pos;
use crate::syntax::pattern::Pattern;
use crate::types::Ty;
use crate::types::check::{Finding, Lint};

use super::ctx::Ctx;
use super::infer::expr_ty;
use super::sigs::declared_heap_sig;
use super::walk::{fn_arms, fn_form_items, fn_params, list_items, resolves_to_macro};

/// Entry: walk every top-level form for sealed-`match` exhaustiveness, from the file's
/// accumulated `ctx` (globals + sigs + abilities). `(defmodule M …)` is a directive that sets
/// the namespace for the *following* top-level forms, so a defn's sig is stored qualified as
/// `M/name`; we track the current namespace here to qualify the lookup.
pub(super) fn check_matches(heap: &Heap, forms: &[Value], ctx: &Ctx, out: &mut Vec<Finding>) {
    let mut namespace: Option<String> = None;
    for &form in forms {
        // (under the project's name where it has one, KI-473: that is how the sigs are kept)
        if let Some(module) = crate::eval::macros::defmodule_form_name(heap, form) {
            namespace = Some(value::symbol_name(heap.root_module_name(module)));
        }
        if reaches_match(heap, &[form]) {
            walk(heap, form, ctx, namespace.as_deref(), out);
        }
    }
}

/// Whether a `match` can sit anywhere in `forms` — the only form this pass reports on, so a
/// subtree without one has nothing to find, and the types its `let`s would be bound to are
/// never read. Over-approximate (any symbol of the name, in any position, inside vectors and
/// maps the walk does not enter), so it never skips a reachable `match`.
fn reaches_match(heap: &Heap, forms: &[Value]) -> bool {
    let mut pending: Vec<Value> = forms.to_vec();
    while let Some(form) = pending.pop() {
        match form {
            Value::Sym(symbol) => {
                let name = value::symbol_name_ref(symbol);
                let name = name.strip_prefix('/').unwrap_or(name);
                if name == "match" || name == "%match" {
                    return true;
                }
            }
            Value::Pair(_) => pending.extend(list_items(heap, form).unwrap_or_default()),
            Value::Vector(id) => pending.extend(heap.vector(id).iter().copied()),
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

/// The final `mod/name` segment of an id/name string — bare `circle`, `u/circle`, and
/// `editor/display/circle` all reduce to `circle`. Matching on this can only *under*-count
/// coverage (a benign missed gap), never manufacture one, so it stays sound.
fn last_seg(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

/// A defn/def name's declared sig. `register_declared_sig` qualifies each `(sig …)` target to
/// the file's namespace (ADR-188), so inside a `(defmodule M …)` the current file's sig for a
/// bare `name` is stored in `ctx` under `M/name` — try that before the (cross-file) heap store.
fn sig_of(
    heap: &Heap,
    ctx: &Ctx,
    name: value::Symbol,
    namespace: Option<&str>,
) -> Option<crate::types::Sig> {
    let qualified =
        namespace.map(|module| value::intern(&format!("{}/{}", module, value::symbol_name(name))));
    ctx.declared_sig(name)
        .or_else(|| qualified.and_then(|q| ctx.declared_sig(q)))
        .or_else(|| declared_heap_sig(heap, name))
        .or_else(|| qualified.and_then(|q| declared_heap_sig(heap, q)))
}

/// Recurse, threading `ctx` and the current namespace. Binding forms extend the scope; a
/// `match` is analysed; a `quote`/`quasiquote` subtree is skipped (data / patterns, not code).
fn walk(heap: &Heap, form: Value, ctx: &Ctx, namespace: Option<&str>, out: &mut Vec<Finding>) {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        let Some(items) = list_items(heap, form) else {
            return;
        };
        let Some(&head) = items.first() else {
            return;
        };
        if let Value::Sym(h) = head {
            let name = value::symbol_name(h);
            // `/%match` (a root escape, ADR-638) is the same form as `%match`
            match name
                .strip_prefix('/')
                .filter(|n| !n.is_empty())
                .unwrap_or(&name)
            {
                "quote" | "quasiquote" => return,
                "defn" | "defmacro" => {
                    walk_defn(heap, &items, ctx, namespace, out);
                    return;
                }
                "def" => {
                    walk_def(heap, &items, ctx, namespace, out);
                    return;
                }
                "fn" => {
                    walk_fn(heap, &items, ctx, namespace, out);
                    return;
                }
                "let" | "letrec" => {
                    walk_let(heap, &items, ctx, namespace, out);
                    return;
                }
                "match" | "%match" => {
                    analyze_match(heap, form, &items, ctx, namespace, out);
                    return;
                }
                _ => {}
            }
        }
        // Any other form may bind: `if-let`, `for`, `try`'s `catch`, a multi-clause `fn`'s
        // `((s) body)` — a binder this pass cannot read. Forget, for its subtree, every
        // name it mentions, so a rebinding never keeps the OUTER sealed type.
        let scope = if binds_nothing(heap, ctx, head) {
            ctx.clone()
        } else {
            forget_symbols_in(heap, ctx, &items[1..])
        };
        for &it in &items {
            walk(heap, it, &scope, namespace, out);
        }
    })
}

/// `(defn name (params…) body…)` — seed each param from `name`'s declared `sig` (so a
/// sealed-ability-typed param resolves to its record-id set), then walk the body. Only the
/// single-arity shape is seeded; a multi-clause `defn`'s clauses are walked unseeded
/// (scrutinees stay unknown → silent, still sound). Past the name it reads as the `fn` it
/// expands to.
fn walk_defn(
    heap: &Heap,
    items: &[Value],
    ctx: &Ctx,
    namespace: Option<&str>,
    out: &mut Vec<Finding>,
) {
    let Some(&Value::Sym(name)) = items.get(1) else {
        recurse_rest(heap, items, ctx, namespace, out);
        return;
    };
    let sig = sig_of(heap, ctx, name, namespace);
    walk_fn_seeded(heap, &items[1..], ctx, namespace, out, sig.as_ref());
}

/// `(def name (fn …))` — the shape `defn` expands to; seed the fn from `name`'s sig.
fn walk_def(
    heap: &Heap,
    items: &[Value],
    ctx: &Ctx,
    namespace: Option<&str>,
    out: &mut Vec<Finding>,
) {
    if let (Some(&Value::Sym(name)), Some(&val)) = (items.get(1), items.get(2))
        && let Some(value_items) = fn_form_items(heap, val)
    {
        let sig = sig_of(heap, ctx, name, namespace);
        walk_fn_seeded(heap, &value_items, ctx, namespace, out, sig.as_ref());
        return;
    }
    recurse_rest(heap, items, ctx, namespace, out);
}

/// `(fn (params…) body…)` — params are binders (unknown type unless seeded); walk the body.
fn walk_fn(
    heap: &Heap,
    items: &[Value],
    ctx: &Ctx,
    namespace: Option<&str>,
    out: &mut Vec<Finding>,
) {
    walk_fn_seeded(heap, items, ctx, namespace, out, None);
}

fn walk_fn_seeded(
    heap: &Heap,
    items: &[Value],
    ctx: &Ctx,
    namespace: Option<&str>,
    out: &mut Vec<Finding>,
    sig: Option<&crate::types::Sig>,
) {
    let arms = fn_arms(heap, items);
    // Only a bare parameter *list* (or clauses of one) binds; a docstring or a symbol
    // where the list belongs is walked as it stands.
    if let [arm] = arms.as_slice()
        && !arm.clause
        && !matches!(arm.params, Value::Pair(_) | Value::Nil)
    {
        for &b in items.get(1..).unwrap_or(&[]) {
            walk(heap, b, ctx, namespace, out);
        }
        return;
    }
    for arm in arms {
        // A destructuring parameter (`(fn ([s]) …)`, a clause's pattern head) binds names
        // `fn_params` does not list.
        let mut scope = forget_symbols_in(heap, ctx, &[arm.params]);
        // The sig seeds a single arm positionally; a clause's heads are its own.
        if !arm.clause {
            for (i, p) in fn_params(heap, arm.params).into_iter().enumerate() {
                scope = scope.bind(p, sig.and_then(|s| s.param(i)));
            }
        }
        for &b in &arm.body {
            walk(heap, b, &scope, namespace, out);
        }
    }
}

/// `(let (v1 e1 …) body…)` — walk each value and the body in the scope the one `let` rule
/// builds ([`let_scope`](super::walk::let_scope)).
fn walk_let(
    heap: &Heap,
    items: &[Value],
    ctx: &Ctx,
    namespace: Option<&str>,
    out: &mut Vec<Finding>,
) {
    // Typing every right-hand side is this pass's whole cost (6% of checking b3d), and it
    // is wasted under a `let` with no `match` below it.
    if !reaches_match(heap, items.get(1..).unwrap_or(&[])) {
        return;
    }
    struct MatchesUnderBindings<'pass> {
        namespace: Option<&'pass str>,
        out: &'pass mut Vec<Finding>,
    }
    impl super::walk::LetPass for MatchesUnderBindings<'_> {
        // A helper's parameters decide no scrutinee's sealed type.
        fn derives_parameters(&self) -> bool {
            false
        }
        fn reach(&mut self, heap: &Heap, binding: &super::walk::Binding, scope: &Ctx) -> bool {
            walk(heap, binding.rhs, scope, self.namespace, self.out);
            true
        }
    }
    let binds = items
        .get(1)
        .and_then(|&binds| super::walk::bindings(heap, binds))
        .unwrap_or_default();
    let mut pass = MatchesUnderBindings { namespace, out };
    let Some(scope) = super::walk::let_scope(heap, items, &binds, ctx, &mut pass) else {
        return;
    };
    for &b in items.get(2..).unwrap_or(&[]) {
        walk(heap, b, &scope, namespace, out);
    }
}

fn recurse_rest(
    heap: &Heap,
    items: &[Value],
    ctx: &Ctx,
    namespace: Option<&str>,
    out: &mut Vec<Finding>,
) {
    for &it in items.iter().skip(1) {
        walk(heap, it, ctx, namespace, out);
    }
}

/// `(match scrutinee clause…)` — if the scrutinee's type is a closed record-id set, check that
/// the clauses cover it. Always recurse the scrutinee and clause bodies (for nested matches).
fn analyze_match(
    heap: &Heap,
    form: Value,
    items: &[Value],
    ctx: &Ctx,
    namespace: Option<&str>,
    out: &mut Vec<Finding>,
) {
    if let Some(&scrutinee) = items.get(1) {
        if let Some(ty) = expr_ty(heap, scrutinee, ctx)
            && let Some(ids) = record_id_set(&ty)
        {
            check_coverage(heap, &items[2..], &ids, heap.form_pos_only(form), out);
            check_foreign_records(heap, &items[2..], &ids, out);
        }
        check_redundant_shapes(heap, &items[2..], out);
        walk(heap, scrutinee, ctx, namespace, out);
        for &clause in &items[2..] {
            // An empty clause (`nil`) is malformed: the compile pass reports it, so there is
            // no pattern here to scope and nothing to walk.
            if let Some(clause_items) = list_items(heap, clause).filter(|items| !items.is_empty()) {
                let guarded = matches!(clause_items.get(1),
                    Some(&Value::Keyword(k)) if crate::symbol_is!(k, "when"));
                let body_start = if guarded { 3 } else { 1 };
                // The pattern's binders shadow the enclosing scope for the guard and body
                // (`((record c {:x s}) (match s …))` matches the FIELD, not the outer `s`).
                let clause_scope = forget_symbols_in(heap, ctx, &clause_items[..1]);
                if guarded && let Some(&g) = clause_items.get(2) {
                    walk(heap, g, &clause_scope, namespace, out);
                }
                for &b in clause_items.get(body_start..).unwrap_or(&[]) {
                    walk(heap, b, &clause_scope, namespace, out);
                }
            }
        }
    }
}

/// **Type-based clause redundancy** (ADR-725): a clause whose pattern admits only values an
/// earlier, unguarded clause already took can never run — `((:ok _) …)` after `((:ok _) …)`,
/// `([:ok 5] …)` after `([:ok _] …)`. Each clause's pattern is read as the exact set of
/// values it matches ([`exact_pattern_ty`]); a clause is redundant when its set is inside
/// the union of the sets before it.
///
/// **Sound**, because both sides are exact or the clause is left alone: a pattern with no
/// exact type (a pin, a map, a record, a rest tail, a repeated binder, a float) neither is
/// judged nor counts as coverage, and a `:when` clause never counts (it takes its values
/// only when the guard holds — the "surely accepted" half). A bare literal is the structural
/// duplicate lint's, and a clause after a catch-all is the match compiler's compile error, so
/// neither is reported twice.
fn check_redundant_shapes(heap: &Heap, clauses: &[Value], out: &mut Vec<Finding>) {
    let mut earlier: Vec<Ty> = Vec::new();
    for &clause in clauses {
        let Some(clause_items) = list_items(heap, clause) else {
            return;
        };
        let Some(&pattern) = clause_items.first() else {
            return;
        };
        let guarded = matches!(clause_items.get(1),
            Some(&Value::Keyword(marker)) if crate::symbol_is!(marker, "when"));
        let exact = exact_pattern_ty(
            heap,
            &Pattern::parse(heap, pattern),
            &mut std::collections::HashSet::new(),
        );
        if exact.as_ref().is_some_and(Ty::is_any) && !guarded {
            return; // a catch-all: the compiler rejects whatever follows it
        }
        let structural = matches!(
            pattern,
            Value::Keyword(_) | Value::Int(_) | Value::Str(_) | Value::Bool(_) | Value::Nil
        );
        if let Some(ty) = &exact
            && !structural
            && !earlier.is_empty()
            && covered_by(ty, &earlier)
        {
            out.push(Finding::new(
                Lint::UnreachableClause,
                heap.form_pos_only(clause),
                format!(
                    "unreachable clause: {} — every value it matches is matched by an earlier clause",
                    crate::syntax::printer::print(heap, pattern)
                ),
            ));
        }
        if !guarded && let Some(ty) = exact {
            earlier.push(ty);
        }
    }
}

/// The most alternatives an `(or …)` pattern may have and still be read as an exact type: the
/// lattice keeps this many before its widening merge (`union_of_terms.rs`).
const MAX_EXACT_UNION: usize = crate::types::MAX_TY_TERMS;

/// Whether every value of `ty` is one of `earlier`'s. Asked of the alternatives as a list and
/// never of their union, which past the lattice's cap would admit values no clause matches.
fn covered_by(ty: &Ty, earlier: &[Ty]) -> bool {
    let alternatives: Vec<Ty> = earlier.iter().flat_map(Ty::terms_vec).collect();
    ty.terms_vec()
        .iter()
        .all(|term| crate::types::term_relations::term_covered(term, &alternatives))
}

/// The EXACT set of values a `match` pattern admits, or `None` when the lattice cannot say it
/// exactly (std/prelude/match.blsp's grammar): `_` and a first-seen binder admit anything; a
/// keyword, int, string, bool or `nil` literal its singleton; `(p…)` a list of exactly those
/// elements; `[p…]` a vector of exactly those; `(or p…)` the union, when its alternatives bind
/// nothing. A repeated binder is an equality constraint between positions — not a product of
/// sets — so it makes the pattern inexact, as does every other form.
fn exact_pattern_ty(
    heap: &Heap,
    pattern: &Pattern,
    seen: &mut std::collections::HashSet<value::Symbol>,
) -> Option<Ty> {
    match pattern {
        Pattern::Wildcard => Some(Ty::ANY),
        Pattern::Bind(binder) => seen.insert(*binder).then_some(Ty::ANY),
        Pattern::Literal(
            literal @ (Value::Keyword(_) | Value::Int(_) | Value::Bool(_) | Value::Nil),
        ) => Some(Ty::of_value(*literal)),
        Pattern::Literal(Value::Str(id)) => Some(Ty::str_lit(heap.string(*id))),
        Pattern::Vector(items) if !items.is_empty() => {
            let tys = items
                .iter()
                .map(|item| exact_pattern_ty(heap, item, seen))
                .collect::<Option<Vec<Ty>>>()?;
            Some(Ty::tuple_of(tys))
        }
        Pattern::List(seq) if seq.optional.is_empty() && seq.rest.is_none() => {
            let tys = seq
                .required
                .iter()
                .map(|item| exact_pattern_ty(heap, item, seen))
                .collect::<Option<Vec<Ty>>>()?;
            Some(Ty::list_shape_of(tys))
        }
        Pattern::Or(alternatives) => {
            // Alternatives that bind nothing — literals and wildcards — union exactly,
            // while the union stays below the lattice's widening cap: past it, two
            // alternatives merge position-wise (`[:d 4] ∪ [:e 5]` → `[(:d|:e) (4|5)]`),
            // which admits values the pattern does not match.
            let mut alts = Vec::new();
            for alt in alternatives {
                let mut alt_seen = std::collections::HashSet::new();
                let ty = exact_pattern_ty(heap, alt, &mut alt_seen)?;
                if !alt_seen.is_empty() {
                    return None;
                }
                alts.push(ty);
            }
            let terms: usize = alts.iter().map(|alt| alt.terms_vec().len()).sum();
            if terms > MAX_EXACT_UNION {
                crate::types::limits::met(crate::types::limits::Limit::PatternChoices);
                return None;
            }
            alts.into_iter().reduce(Ty::union)
        }
        _ => None,
    }
}

/// The closed set of record ids a type denotes, or `None` when the type is not a record shape
/// carrying a closed keyword-literal `:__id__` (an open `:__id__`, or a non-record type, yields
/// `None` — the scrutinee's ids aren't enumerable, so exhaustiveness defers).
///
/// A union is the ids of its members: `(or circle square)` written out is as closed as the
/// sealed ability that names the two, and one member that is no such record defers.
fn record_id_set(ty: &Ty) -> Option<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    for term in ty.union_members() {
        let fields = term.record_fields()?;
        let (id_ty, _) = fields.get(&value::intern("__id__"))?;
        let literals = id_ty.as_lit()?;
        if literals.is_empty() {
            return None;
        }
        ids.extend(literals.iter().map(|&id| value::symbol_name(id)));
    }
    (!ids.is_empty()).then_some(ids)
}

/// Warn for a clause `(record NAME …)` on a value that is never a NAME: it cannot match, and
/// the `match` goes on to the next clause without a word. Ids are compared by their last
/// segment, as [`check_coverage`] does, so a name spelled another way is not reported.
fn check_foreign_records(
    heap: &Heap,
    clauses: &[Value],
    ids: &BTreeSet<String>,
    out: &mut Vec<Finding>,
) {
    for &clause in clauses {
        let Some(pattern) = list_items(heap, clause).and_then(|items| items.first().copied())
        else {
            continue;
        };
        let Some(name) = record_pattern_id(heap, pattern) else {
            continue;
        };
        if ids.iter().any(|id| last_seg(id) == last_seg(&name)) {
            continue;
        }
        let known: Vec<&str> = ids.iter().map(String::as_str).collect();
        out.push(Finding::new(
            Lint::UnreachableClause,
            heap.form_pos_only(pattern)
                .or_else(|| heap.form_pos_only(clause)),
            format!(
                "unreachable clause: this value is {}, never {name} — the clause cannot match",
                known.join(" or "),
            ),
        ));
    }
}

/// Warn for each id in `ids` no clause provably handles. Sound: an unguarded catch-all makes
/// the match exhaustive; an unguarded `(record NAME …)` covers NAME; any other clause (a
/// `:when` guard, or a non-record non-catch-all pattern that could match any id) defers the
/// whole match.
fn check_coverage(
    heap: &Heap,
    clauses: &[Value],
    ids: &BTreeSet<String>,
    pos: Option<Pos>,
    out: &mut Vec<Finding>,
) {
    let mut covered: BTreeSet<String> = BTreeSet::new();
    for &clause in clauses {
        let Some(clause_items) = list_items(heap, clause) else {
            return;
        };
        let Some(&pat) = clause_items.first() else {
            return;
        };
        // A guard means the clause is not guaranteed to fire; reasoning past it is unsound.
        if matches!(clause_items.get(1), Some(&Value::Keyword(k)) if crate::symbol_is!(k, "when")) {
            return;
        }
        if is_catch_all(pat) {
            return; // total fallback → exhaustive
        }
        if let Some(id) = record_pattern_id(heap, pat) {
            // Over-counting a refutable inner (`{:r 5}`) only under-warns; never a false one.
            covered.insert(last_seg(&id).to_string());
            continue;
        }
        return; // a non-record, non-catch-all arm could match any id → defer (sound)
    }
    for id in ids {
        if !covered.contains(last_seg(id)) {
            out.push(Finding::new(
                Lint::NonExhaustive,
                pos,
                format!(
                    "sealed match: no clause handles :{} (add a clause or a `_` catch-all)",
                    id
                ),
            ));
        }
    }
}

/// A pattern that matches every value: `_` or a bare binder symbol.
fn is_catch_all(pat: Value) -> bool {
    matches!(pat, Value::Sym(_))
}

/// The record id of a record pattern `(record NAME …)` — its `NAME`, ignoring the (optional)
/// field pattern. `None` for a non-record pattern.
fn record_pattern_id(heap: &Heap, pat: Value) -> Option<String> {
    match Pattern::parse(heap, pat) {
        Pattern::Record { name, .. } => Some(value::symbol_name(name)),
        _ => None,
    }
}

/// The special forms and macros whose operands are evaluated in the enclosing scope — they
/// bind no name, so a scrutinee's type passes through them unchanged.
const NON_BINDING_HEADS: &[&str] = &[
    "if", "do", "when", "cond", "and", "or", "not", "->", "->>", "throw",
];

/// Does a form with this head bind nothing? A non-macro function (a global or a local) is
/// called with evaluated arguments, and the [`NON_BINDING_HEADS`] are known. Anything else —
/// a binding macro (`if-let`, `for`, `try`), an unknown head, a clause list `((s) body)` —
/// may bind, and the caller forgets the names it mentions.
fn binds_nothing(heap: &Heap, ctx: &Ctx, head: Value) -> bool {
    let Value::Sym(head) = head else {
        return false;
    };
    if NON_BINDING_HEADS
        .iter()
        .any(|&name| crate::core::value::symbol_is(head, name))
    {
        return true;
    }
    if resolves_to_macro(heap, ctx, head) {
        return false;
    }
    ctx.is_local(head) || super::deps::obs_global(heap, head).is_some()
}

/// `ctx` with every symbol mentioned anywhere in `forms` re-bound with no type — the
/// sound answer to a binder this pass cannot read: a name it might rebind keeps no type,
/// rather than the OUTER binding's type (which is what manufactured the false
/// `sealed match` warnings through a clause binder, `if-let`, `for` or `catch`).
fn forget_symbols_in(heap: &Heap, ctx: &Ctx, forms: &[Value]) -> Ctx {
    let mut symbols = BTreeSet::new();
    let mut pending: Vec<Value> = forms.to_vec();
    while let Some(form) = pending.pop() {
        match form {
            Value::Sym(symbol) => {
                symbols.insert(symbol);
            }
            Value::Pair(_) | Value::Nil => {
                pending.extend(list_items(heap, form).unwrap_or_default());
            }
            Value::Vector(id) => pending.extend(heap.vector(id).iter().copied()),
            Value::Map(id) => {
                for (key, entry) in heap.map_entries(id) {
                    pending.push(key);
                    pending.push(entry);
                }
            }
            _ => {}
        }
    }
    let mut scope = ctx.clone();
    for symbol in symbols {
        // Only a name the scope knows can carry a stale type; re-binding every symbol
        // would clone the scope once per name in a large macro form.
        if scope.get(symbol).is_some() || scope.is_local(symbol) {
            scope = scope.bind(symbol, None);
        }
    }
    scope
}
