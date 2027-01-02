//! The recursive walk: visit every sub-form, open the right scope at each binder, and
//! at every call site cross-check arity + per-argument type against what the callee
//! accepts. This file is `check_into` — the dispatch over special heads and the generic
//! call-form path — with the rest as child modules: `shape` (the syntax-shape readers
//! the whole checker shares), `calls` (call-site argument and callback checking),
//! `binders` (the `fn`/`def`/`defn`/`if`/`let` checkers), `unbound` (the unbound-symbol
//! diagnostic and the `check-allow` mask) and `impls` (ability impl return checking).

use super::ctx::{Ctx, PathKey};
use super::guards::{
    find_redundant_clause, guard_assertion, is_syntactic_keyword, literal_eq_test_raw,
    path_guard_assertion, render_literal_pattern,
};
use super::infer::{expr_ty, global_value_ty};
use super::sigs::{
    arity_of, arity_str, declared_heap_overload, declared_heap_sig, declared_heap_value_ty,
    has_curated_sig, infer_overload_of, is_globally_bound, sig_of,
};
use crate::core::heap::{Heap, SymbolMap};
use crate::core::keywords as kw;
use crate::core::value::{self, Arity, Symbol, Value};
use crate::types::check::{Finding, Lint};
use crate::types::{GradualTy, Sig, Ty};
use std::collections::HashSet;
use std::sync::LazyLock;

mod binders;
mod calls;
mod every_copy;
mod handed;
mod impls;
mod let_scope;
mod result_positions;
mod shape;
mod unbound;

pub(in crate::types::check) use binders::*;
pub(in crate::types::check) use calls::*;
pub(in crate::types::check) use every_copy::check_top_level;
pub(in crate::types::check) use handed::*;
pub(in crate::types::check) use impls::*;
pub(in crate::types::check) use let_scope::*;
pub(in crate::types::check) use result_positions::*;
pub(in crate::types::check) use shape::*;
pub(in crate::types::check) use unbound::*;

/// Flag a bare-symbol form sitting in an evaluated *value* position when it's
/// unbound, attributing the warning to `parent` (the enclosing call / `def` /
/// `if` / `let` form the reader positioned — a bare operand symbol carries no
/// `Pos` of its own). A no-op for any non-symbol form, which `check_into` walks
/// instead. Shared by the call-operand loop and the `def`/`let`/`if` value
/// slots so every evaluated-leaf site applies the one [`is_unbound`] rule.
fn check_value_leaf(heap: &Heap, form: Value, parent: Value, ctx: &Ctx, out: &mut Vec<Finding>) {
    // Operand / value-slot checking is whole-file-only — a bare fragment's free
    // variables are legitimately ambiguous (see `Ctx::check_operands`).
    if !ctx.checks_operands() {
        return;
    }
    if let Value::Sym(s) = form {
        if is_unbound(heap, ctx, s) && !ctx.is_suppressed(super::ctx::SUPPRESS_UNBOUND) {
            out.push(Finding::new(
                Lint::Unbound,
                heap.form_pos_only(parent),
                unbound_msg_in(ctx, name_of(s)),
            ));
        }
        if !ctx.is_suppressed(super::ctx::SUPPRESS_DEPRECATED)
            && let Some((lint, msg)) = stability_msg_in(heap, ctx, s)
        {
            out.push(Finding::new(lint, heap.form_pos_only(parent), msg));
        }
    }
}

/// Walk a quasiquote template looking for **escapes** — `~x` / `~@x` at the current
/// nesting level — and check each escaped form as ordinary code. Everything else in a
/// template is data: a bare `foo` inside `` `(foo ~x) `` is the *symbol* `foo`, not a
/// reference to it, so it must never be flagged.
///
/// `level` is the quasiquote depth: a nested `` ` `` raises it, an `~` lowers it, and
/// only an escape that brings the depth back to 0 is code *here* (an inner template's
/// `~` belongs to that template). Containers are walked too — `` `[~a {:k ~b}] `` — for
/// the same reason KI-70 gave.
fn check_unquoted(heap: &Heap, form: Value, level: u32, ctx: &Ctx, out: &mut Vec<Finding>) {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        match form {
            Value::Vector(id) => {
                for item in heap.vector(id).to_vec() {
                    check_unquoted(heap, item, level, ctx, out);
                }
            }
            Value::Map(mid) => {
                for (k, v) in heap.map_entries(mid) {
                    check_unquoted(heap, k, level, ctx, out);
                    check_unquoted(heap, v, level, ctx, out);
                }
            }
            Value::Pair(_) => {
                let Some(items) = list_items(heap, form) else {
                    return;
                };
                if let Some(&Value::Sym(h)) = items.first() {
                    if crate::symbol_is!(h, kw::QUASIQUOTE) {
                        for &it in &items[1..] {
                            check_unquoted(heap, it, level + 1, ctx, out);
                        }
                        return;
                    }
                    if crate::symbol_is!(h, kw::UNQUOTE)
                        || crate::symbol_is!(h, kw::UNQUOTE_SPLICING)
                    {
                        for &it in &items[1..] {
                            if level <= 1 {
                                check_into(heap, it, ctx, out); // code, at this level
                            } else {
                                check_unquoted(heap, it, level - 1, ctx, out);
                            }
                        }
                        return;
                    }
                }
                for &it in &items {
                    check_unquoted(heap, it, level, ctx, out);
                }
            }
            _ => {}
        }
    })
}

pub(super) fn check_into(heap: &Heap, form: Value, ctx: &Ctx, out: &mut Vec<Finding>) {
    // The walk recurses per nesting level of the checked form, and a
    // deeply-nested-but-legal form (the kernel's deep-value tests build
    // 60k-deep lists) would blow the native stack. Grow it in heap-backed
    // segments instead (host-panic hardening — the same stacker remedy as
    // the kernel's deep-value walkers); unlike a depth cap this still CHECKS
    // the deep form, and termination is structural (immutable data has no
    // cycles).
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        check_into_inner(heap, form, ctx, out)
    })
}

/// Is `arg` the name of a global that is a function now, and of nothing nearer: a local, or a
/// global this file gives a value that is no function? A name that is rebound as a matter of
/// course (`defdyn`, `*earmuffs*`) says nothing, as in `infer::global_value_ty`.
fn names_a_function(heap: &Heap, arg: Value, function: &Ty, ctx: &Ctx) -> bool {
    let Value::Sym(name) = arg else {
        return false;
    };
    !ctx.is_lexical_local(name)
        && !heap.is_dynamic(name)
        && !super::infer::is_earmuffed(name)
        && ctx
            .get(name)
            .is_none_or(|known| !known.is_disjoint(function))
        && super::deps::obs_global(heap, name)
            .is_some_and(|value| matches!(value, Value::Fn(_) | Value::Native(_)))
}

/// Check argument `i` of a call to `callee` against the parameter type `param` — the ONE
/// per-argument rule, whether the callee is a named function or a computed one (an arrow in
/// head position, `check_computed_call`). `false` when the argument was reported as a
/// function in a slot with no room for one, so the caller skips its callback checks.
///
/// The argument meets the parameter through the **full gradual relation** — the same
/// `gradual_of` / `consistent_with` the return-type check uses (ADR-110; gating "B1",
/// docs/type-gating.md):
///   - a **precise** argument (a literal singleton — B0 makes these faithful, a
///     `(sig …)`-typed param, integer-closed arithmetic) is checked with `⊆`, catching a
///     *merely-wider* misuse (a `number` where `int` is wanted) — closing the
///     return/argument asymmetry;
///   - a **dynamic** argument (a call result, an inferred/redefinable global) is checked
///     with `∩ ≠ ⊥` (`!is_disjoint`), identical to the old behaviour — no new
///     over-warning, reload-safe.
/// A `NEVER` bound means "this branch is unreachable" (a guard narrowed the arg to the
/// empty type); skip it — the code can't run, so there's no real misuse to flag (under the
/// dynamic reading a bare NEVER would else read as disjoint-from-everything).
/// A function LITERAL in a slot with no room for a function: a lambda whose result can't be
/// inferred (`(fn (x) x)`) has no arrow type, so it reads as dynamic and the gradual check
/// stays quiet — but its TAG is never in doubt. If the parameter is disjoint from fn/native
/// entirely, the call is wrong whatever the lambda returns. This is the check that catches
/// a pre-data-first `(map (fn (x) x) xs)` argument order, which the 0.20 migration showed
/// failing only at runtime. A function passed by its global NAME (`(map inc xs)`) is the same
/// case: its type is dynamic, for it can be defined anew, but a function is what it is now.
#[allow(clippy::too_many_arguments)]
fn check_arg_against_param(
    heap: &Heap,
    callee: &str,
    i: usize,
    arg: Value,
    param: &Ty,
    form: Value,
    ctx: &Ctx,
    out: &mut Vec<Finding>,
) -> bool {
    let fn_literal = matches!(arg, Value::Pair(_))
        && list_items(heap, arg)
            .as_deref()
            .and_then(|it| it.first().copied())
            .is_some_and(|h| matches!(h, Value::Sym(hs) if is_fn_head(hs)));
    let function =
        Ty::of(crate::core::value::Tag::Fn).union(Ty::of(crate::core::value::Tag::Native));
    // (a name is judged in a collection's place alone, where the usual reason is the order)
    let takes_a_collection = Ty::LIST.is_subtype(param);
    if param.is_disjoint(&function)
        && (fn_literal || (takes_a_collection && names_a_function(heap, arg, &function, ctx)))
        && !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH)
    {
        out.push(Finding::new(
            Lint::TypeMismatch,
            arg_pos(heap, arg, form),
            format!(
                "{}: argument {} expects {}, got a function ({}){}",
                callee,
                i + 1,
                param,
                crate::syntax::printer::print(heap, arg),
                // (the order of other Lisps, and the usual reason)
                if i == 0 && takes_a_collection {
                    " — Brood takes the collection first and the function last"
                } else {
                    ""
                },
            ),
        ));
        return false;
    }
    // A lambda literal handed to an arrow parameter is typed UNDER that arrow's domain
    // (`lambda_sig_under`): on its own, `(fn (x) (+ x 1))` is `(any) -> number`, which
    // strict inclusion rejects against `(int) -> int` although every call it will receive
    // returns an int.
    let g = match param.as_arrow().filter(|_| fn_literal) {
        Some(expected) => lambda_sig_under(heap, arg, expected, ctx)
            .map(|sig| GradualTy::dynamic_within(Ty::arrow(sig)))
            .unwrap_or_else(GradualTy::dynamic),
        None => gradual_of(heap, arg, ctx),
    };
    // Relax the parameter for the membership test in the two places the lattice
    // deliberately under-approximates (see `relax_param_for_arg`), so the advisory check
    // never misfires; the original `param` is still what the message reports.
    let param_relaxed = relax_param_for_arg(param);
    if !g.bound.is_never()
        && !g.clone().consistent_with_mode(param_relaxed, ctx.strict())
        && !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH)
    {
        let msg = format!(
            "{}: argument {} expects {}, got {} ({}){}{}",
            callee,
            i + 1,
            crate::types::check::annot::display_ty(param),
            crate::types::check::annot::display_ty(&g.bound),
            crate::syntax::printer::print(heap, arg),
            inclusion_reason(&g, param, "the argument's"),
            // (against another record's name the two names say it)
            if reads_fields(param) {
                crate::types::check::annot::opaque_note(&g.bound)
            } else {
                ""
            },
        );
        // Anchor at the offending ARGUMENT when it's a positioned sub-form (a nested
        // call), else the call form.
        let head = list_items(heap, form).and_then(|items| match items.first() {
            Some(&Value::Sym(head)) => Some(head),
            _ => None,
        });
        out.push(
            Finding::new(Lint::TypeMismatch, arg_pos(heap, arg, form), msg)
                .explained(super::explain::argument(heap, head, param, arg, ctx)),
        );
    }
    true
}

/// Why an argument that OVERLAPS its parameter was still reported — the half of the gradual
/// relation a reader cannot see from the two types alone (docs/types.md § "Which reading a
/// value gets"). A disjoint argument needs no reason: none of its values fit. An overlapping
/// one was read by inclusion, either because its type is precise (a literal, a declared
/// parameter, integer-closed arithmetic) or because `--strict` reads every positively-known
/// type that way; the suffix says which, and names the values that would not fit.
/// A failure is reported in both modes (ADR-316), so its reason is its own.
pub(crate) fn inclusion_reason(arg: &GradualTy, param: &Ty, whose: &str) -> String {
    if arg.bound.is_disjoint(param) {
        return String::new();
    }
    if arg.may_be_an_unguarded_failure(param) {
        return " — it may be a failure, which has to be handled first (`failure?` tells one)"
            .to_string();
    }
    let reading = if arg.dynamic {
        "under --strict every value of a known type must fit"
    } else {
        "is precise, so every value must fit"
    };
    let reading = if arg.dynamic {
        reading.to_string()
    } else {
        format!("{whose} type {reading}")
    };
    let leftover = arg.bound.clone().difference(param.clone());
    if leftover.is_never() {
        return format!(" — {reading}");
    }
    format!(
        " — {reading}, and {} would not",
        crate::types::check::annot::display_ty(&leftover)
    )
}

/// **A computed callee** — `((cur 1) "x")`, `((get handlers :k) msg)`: a head that is itself
/// a form. When its TYPE is an arrow, that arrow describes the call exactly as a named
/// function's signature does — the arity is exact and each argument meets its parameter
/// (`check_arg_against_param`); `infer::expr_ty` reads the result from the same arrow, so a
/// curried `(sig cur (int -> (string -> int)))` checks what `(cur 1)` is applied to. A `fn` literal in head
/// position — an immediate application — is checked against its parameters' domains and
/// arity here; `infer.rs` types its result by its body.
fn check_computed_call(
    heap: &Heap,
    form: Value,
    items: &[Value],
    ctx: &Ctx,
    out: &mut Vec<Finding>,
) {
    let Some(&head @ Value::Pair(_)) = items.first() else {
        return;
    };
    let head_ty = expr_ty(heap, head, ctx);
    // An immediately-applied `fn` literal gets what a `let`-bound one gets at its call
    // sites: each parameter's domain over the body, and the literal's arity — its own
    // arrow carries neither, so `((fn (y) (%string-length y)) 5)` would pass unread.
    let Some(sig) = super::sigs::let_bound_lambda_sig(heap, head, head_ty.as_ref(), ctx)
        .or_else(|| head_ty.as_ref().and_then(Ty::as_arrow).cloned())
    else {
        return;
    };
    let callee = elide(&crate::syntax::printer::print(heap, head), 40);
    let argc = items.len() - 1;
    let arity = arity_of_sig(&sig);
    if !arity.accepts(argc) {
        if !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH) {
            out.push(Finding::new(
                Lint::TypeMismatch,
                heap.form_pos_only(form),
                crate::eval::arity_message(&callee, arity.min, arity.max, argc, ""),
            ));
        }
        return;
    }
    for (i, &arg) in items[1..].iter().enumerate() {
        let Some(param) = sig.param(i) else { break };
        check_arg_against_param(heap, &callee, i, arg, &param, form, ctx, out);
    }
}

fn check_into_inner(heap: &Heap, form: Value, ctx: &Ctx, out: &mut Vec<Finding>) {
    // A vector or map **literal in value position is evaluated code**: `[:tag (f x)]`
    // calls `f`, and so does `{:k (f x)}`, so the walk descends into both.
    //
    // Descending is safe on both counts that would otherwise cost false positives:
    // the checker runs on **macroexpanded** forms, so a `match` pattern vector has
    // already been lowered to `let`/`if` binders and no binder vector survives in value
    // position; and `quote`/`quasiquote`/`comment` return at `SpecialHead::SkipBody`
    // above without ever handing their data down here.
    match form {
        Value::Vector(vid) => {
            for item in heap.vector(vid).to_vec() {
                check_into(heap, item, ctx, out);
            }
            return;
        }
        Value::Map(mid) => {
            for (k, v) in heap.map_entries(mid) {
                check_into(heap, k, ctx, out);
                check_into(heap, v, ctx, out);
            }
            return;
        }
        _ => {}
    }
    let Value::Pair(_) = form else { return };
    let Some(items) = list_items(heap, form) else {
        return;
    };
    capture_arg_ty(heap, form, &items, ctx);
    let Some(&head) = items.first() else { return };

    // `(%lint-allow :category body…)` — the expansion of the `check-allow`
    // suppression macro. A runtime no-op (it just yields its body), but here it
    // adds `:category`'s lint to the suppressed set for the wrapped subtree, so a
    // deliberately-lint-tripping form (a redundant `match` clause under test) can silence exactly that lint without
    // a comment (the reader strips those before the checker runs). We still walk
    // the body for every *other* lint.
    if let Value::Sym(s) = head
        && crate::symbol_is!(s, "%lint-allow")
    {
        // `:generated` — the compiler's own copy of code it checks elsewhere (the
        // linear-map rewrite keeps the loop as written behind its seed check, ADR-360).
        // Not walked at all: every diagnostic it could raise is raised by the copy the
        // author's positions belong to, and the pre-run check of `brood file` pays
        // ~12M instructions per definition it walks (KI-150's class).
        if matches!(items.get(1), Some(&Value::Keyword(k)) if crate::symbol_is!(k, "generated")) {
            return;
        }
        // A category the checker does not know suppresses nothing, so a misspelt
        // `(check-allow :type-mismach …)` would leave its lint on with no word why — the
        // header's `(:check-allow …)` clause already says so; this is the form's twin.
        let category = items.get(1).copied();
        let known = matches!(category, Some(Value::Keyword(k))
            if Lint::from_name(value::symbol_name_ref(k)).is_some());
        if !known {
            let message = match category {
                Some(keyword @ Value::Keyword(_)) => format!(
                    "check-allow: `{}` is not a check category",
                    crate::syntax::printer::print(heap, keyword)
                ),
                _ => "check-allow: a check category keyword comes first, like `:type-mismatch`"
                    .to_string(),
            };
            out.push(Finding::new(
                Lint::CheckAllow,
                category.map_or_else(|| heap.form_pos_only(form), |c| arg_pos(heap, c, form)),
                message,
            ));
        }
        let mask = lint_allow_mask(category);
        let inner = ctx.with_suppressed(mask);
        for &arg in &items[1..] {
            check_into(heap, arg, &inner, out);
        }
        return;
    }

    // `(%typed-fn '(T… -> R) (fn …))` — an anonymous `fn` with typed parameters (ADR-420).
    // Its body is walked under the declared parameters and its result held to the declared
    // one, exactly as a `defn`'s is under its registered sig.
    if let Value::Sym(s) = head
        && !ctx.is_lexical_local(s)
        && let Some((sig, lambda)) = crate::types::check::infer::typed_fn_parts(heap, &items)
        && let Some(lambda_items) = list_items(heap, lambda)
    {
        check_fn_seeded(heap, &lambda_items, ctx, out, Some(&sig), None, true);
        return;
    }

    match head {
        Value::Keyword(key) => {
            check_keyword_accessor(heap, form, key, &items, ctx, out);
            return;
        }
        Value::Sym(s) => {
            check_dispatch_hooks(heap, form, s, &items, ctx, out);
            if crate::symbol_is!(s, "get") {
                check_keyword_get(heap, form, &items, ctx, out);
            }
        }
        _ => {}
    }

    // Special-cased forms that introduce scope or refine types. Each handles
    // its own argument-walking and returns; the generic path below doesn't run.
    if let Value::Sym(s) = head {
        // One `SymbolMap` probe dispatches the recognised special-form heads —
        // no `value::symbol_name` allocation for the common short-circuit
        // paths (`if`/`let`/`fn`/…). The fallthrough computes the spelling
        // once for the call-resolution work below (sig/arity/error messages).
        if let Some(&kind) = SPECIAL_HEAD.get(&s) {
            match kind {
                SpecialHead::SkipBody => return,
                SpecialHead::Quasiquote => {
                    for it in items.iter().skip(1) {
                        check_unquoted(heap, *it, 1, ctx, out);
                    }
                    return;
                }
                // A `%try` an author's `try` expanded to is ordinary code: it is where a
                // program handles its errors, and a type misuse in its body is as wrong
                // there as anywhere (`(try (%string-length 6) (catch e e))`). Only the
                // expansions of `error-of` / `assert-error` — whose whole purpose is to
                // provoke the failure — keep the suppression below. Falls through to the
                // generic call path, which walks the thunk and the handler as `fn`s.
                SpecialHead::ErrorTesting
                    if crate::symbol_is!(s, kw::TRY_PRIM)
                        && !provokes_failure_on_purpose(heap, &items) => {}
                SpecialHead::ErrorTesting => {
                    // Walk the body into a scratch buffer and keep ONLY the
                    // unbound-symbol diagnostics. Filtering at the collection
                    // point rather than gating lint-by-lint is deliberate: a
                    // lint added later is suppressed here by default, which is
                    // the right default for a form whose whole purpose is to
                    // exercise a failure. The prefix is the one `unbound_msg`
                    // builds, the single constructor for both unbound sites.
                    let mut inner_out = Vec::new();
                    for it in items.iter().skip(1) {
                        check_into(heap, *it, ctx, &mut inner_out);
                    }
                    out.extend(
                        inner_out
                            .into_iter()
                            .filter(|finding| finding.message.starts_with(UNBOUND_PREFIX)),
                    );
                    return;
                }
                SpecialHead::If => {
                    let mut if_out = Vec::new();
                    check_if(heap, form, &items, ctx, &mut if_out);
                    drop_unwanted_dead_clause(heap, form, &items, ctx, &mut if_out);
                    out.extend(if_out);
                    return;
                }
                SpecialHead::Let => {
                    check_let(heap, form, &items, ctx, out, false);
                    return;
                }
                SpecialHead::Letrec => {
                    // `letrec` pre-binds every name to `nil` so all bindings are
                    // visible in every RHS — that's the mutual-recursion reason
                    // letrec exists. The checker mirrors this: it pre-binds the
                    // names into the inner scope *before* walking the RHSs, so a
                    // self-recursive or mutually-recursive call doesn't get
                    // flagged unbound.
                    check_let(heap, form, &items, ctx, out, true);
                    return;
                }
                SpecialHead::Fn => {
                    check_fn(heap, &items, ctx, out);
                    return;
                }
                SpecialHead::Def => {
                    check_def(heap, form, &items, ctx, out);
                    return;
                }
                SpecialHead::Defn => {
                    check_defn(heap, &items, ctx, out);
                    return;
                }
            }
        }
        check_named_call(heap, form, s, &items, ctx, out);
    }

    check_computed_call(heap, form, &items, ctx, out);
    walk_operands(heap, form, &items, ctx, out);
}

/// The dispatch hooks at a call headed by `head`, read through the inferred types the
/// syntactic pass in `protocol` cannot see:
///
/// - an **ability op** on a record-typed variable with no impl (`(let (c (circle 2))
///   (size c))` when `Size` has none for circle), and each argument against the op's
///   declared `name:T` parameter type (ADR-180) — the gradual relation the sig-param
///   check uses, so a precise arg is checked `⊆`, a dynamic one `∩ ≠ ⊥`;
/// - an **op that dispatches on several arguments** with at least one of them a symbol, each
///   one's identity resolved syntactically or from its inferred record type (ADR-1022);
/// - the **operator sugar** on a record operand — `(+ (usd 1) 2.5)` routes to `num/add`.
///
/// A lexical local named like an op or a generic shadows it.
fn check_dispatch_hooks(
    heap: &Heap,
    form: Value,
    head: Symbol,
    items: &[Value],
    ctx: &Ctx,
    out: &mut Vec<Finding>,
) {
    let shadowed = ctx.is_lexical_local(head);
    if let (Some(info), false) = (ctx.ability(), shadowed)
        && info.op_of(head).is_some()
        && let Some(&Value::Sym(_)) = items.get(1)
        && let Some(ty) = super::infer::expr_ty(heap, items[1], ctx)
    {
        super::protocol::check_ability_call_inferred(
            info,
            head,
            &ty,
            heap.form_pos_only(form),
            out,
        );
    }
    // Each argument against the op's declared `name:T`, however the op dispatches.
    if let (Some(info), false) = (ctx.ability(), shadowed)
        && let Some((ability, op)) = info
            .op_of(head)
            .or_else(|| ctx.joint().and_then(|joint| joint.op_of(head)))
    {
        let param_tys = info.op_params_by_name(ability, op);
        // Param `i` corresponds to argument `items[i + 1]` (`self` is param 0).
        for (i, param_ty) in param_tys.into_iter().flatten().enumerate() {
            let Some(param_ty) = param_ty else { continue };
            let Some(&arg) = items.get(i + 1) else { break };
            let gradual = gradual_of(heap, arg, ctx);
            if !gradual.bound.is_never()
                && !gradual
                    .clone()
                    .consistent_with_mode(relax_param_for_arg(param_ty), ctx.strict())
                && !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH)
            {
                out.push(
                    Finding::new(
                        Lint::TypeMismatch,
                        arg_pos(heap, arg, form),
                        format!(
                            "ability {}/{}: argument {} expects {}, got {} ({})",
                            ability,
                            op,
                            i + 1,
                            param_ty,
                            gradual.bound,
                            crate::syntax::printer::print(heap, arg),
                        ) + &inclusion_reason(&gradual, param_ty, "the argument's"),
                    )
                    .explained(super::explain::argument(heap, None, param_ty, arg, ctx)),
                );
            }
        }
    }
    // An argument tuple no method accepts is a type finding: `:type-mismatch` silences it.
    if let (Some(info), false) = (
        ctx.joint(),
        ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH),
    ) {
        if !shadowed {
            super::protocol::check_joint_call_inferred(
                heap,
                head,
                items,
                info,
                ctx,
                heap.form_pos_only(form),
                out,
            );
        }
        super::protocol::check_operator_sugar(
            heap,
            head,
            items,
            info,
            ctx,
            heap.form_pos_only(form),
            out,
        );
    }
}

/// Does `param` take values for their fields or items: a map, a record or a collection?
fn reads_fields(param: &Ty) -> bool {
    use crate::types::Tag;
    !param.is_disjoint(&Ty::of(Tag::Map)) || !param.is_disjoint(&Ty::of(Tag::Record))
}

/// The receivers a keyword lookup can address: a map (by key), a set (by membership), or
/// nil (empty).
fn keyed_receiver() -> Ty {
    use crate::types::Tag;
    // A record is keyed by its fields (ADR-542).
    Ty::of(Tag::Map)
        .union(Ty::of(Tag::Record))
        .union(Ty::of(Tag::Set))
        .union(Ty::of(Tag::Nil))
}

/// A **keyword accessor** `(:key coll [default])` (ADR-165): a keyword head is not a
/// `Sym`, so none of the sig/arity machinery sees it. Its arity, and whether the
/// receiver's type can possibly be keyed — `(:name deps)` where `deps` is a *list* of
/// maps. Warns only when the receiver is *provably* none of those.
fn check_keyword_accessor(
    heap: &Heap,
    form: Value,
    key: Symbol,
    items: &[Value],
    ctx: &Ctx,
    out: &mut Vec<Finding>,
) {
    let shown = format!(":{}", value::symbol_name_ref(key));
    let argc = items.len() - 1;
    if argc == 0 || argc > 2 {
        out.push(Finding::new(
            Lint::TypeMismatch,
            heap.form_pos_only(form),
            format!("{shown}: a keyword accessor takes 1 or 2 arguments, got {argc}"),
        ));
    } else {
        let gradual = gradual_of(heap, items[1], ctx);
        if !gradual.bound.is_never()
            && gradual.bound.is_disjoint(&keyed_receiver())
            && !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH)
        {
            out.push(Finding::new(
                Lint::TypeMismatch,
                arg_pos(heap, items[1], form),
                format!(
                    "{shown}: expected a map, record, set or nil to look up in, got {} ({}){}",
                    gradual.bound,
                    crate::syntax::printer::print(heap, items[1]),
                    crate::types::check::annot::opaque_note(&gradual.bound),
                ),
            ));
        }
    }
    for &arg in &items[1..] {
        check_into(heap, arg, ctx, out);
    }
}

/// `(get recv :literal-keyword …)` on an integer-indexed receiver — the `get` spelling of
/// the keyword accessor's check (the write-time half of ADR-164's runtime error). A
/// per-argument signature cannot say this: `countable` includes both keyed and indexed
/// kinds, and the conflict is in the relationship between the two arguments. Literal
/// keyword keys only, so a computed key is never guessed at.
fn check_keyword_get(heap: &Heap, form: Value, items: &[Value], ctx: &Ctx, out: &mut Vec<Finding>) {
    if items.len() < 3 || !matches!(items[2], Value::Keyword(_)) {
        return;
    }
    let gradual = gradual_of(heap, items[1], ctx);
    if !gradual.bound.is_never()
        && gradual.bound.is_disjoint(&keyed_receiver())
        // (an opaque record is no indexed collection either: the signature's check says it)
        && crate::types::check::annot::opaque_note(&gradual.bound).is_empty()
        && !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH)
    {
        out.push(Finding::new(
            Lint::TypeMismatch,
            arg_pos(heap, items[1], form),
            format!(
                "get: a keyword key needs a map, record, set or nil, got {} ({}) — an \
                 integer-indexed collection is indexed by position",
                gradual.bound,
                crate::syntax::printer::print(heap, items[1]),
            ),
        ));
    }
}

/// A call whose head is a symbol: resolve the callee's signature and arity (separate
/// concerns — either may be known without the other) and check the call against them,
/// plus the lints that read a named call's shape. A `(sig …)` declaration wins over
/// primitive / curated / inferred sigs; for arity the real callable stays authoritative,
/// and the declared parameter count only fills in when the callee cannot be inspected.
fn check_named_call(
    heap: &Heap,
    form: Value,
    s: Symbol,
    items: &[Value],
    ctx: &Ctx,
    out: &mut Vec<Finding>,
) {
    let declared = if ctx.is_lexical_local(s) {
        None // a fn/let local shadows the name → not the declared global
    } else {
        ctx.declared_sig(s)
    };
    // A name this file `def`s/`defn`s supersedes whatever the image currently
    // binds (the file is checked *before* it loads, so a heap binding — a
    // builtin like `check`, a prelude closure — is by definition the OLD
    // value; ADR-123: a def always wins). Only the file-local declared sig
    // may describe it; never the stale heap signature.
    // `is_lexical_local` guards the heap fallback too: a shadowing local is not
    // the global, so its arg/return types are unknown — never the primitive's.
    // **A variable whose own type is an arrow describes the call it heads.** A
    // parameter declared `(sig apply-it ((int -> string) -> any))` carries a full
    // signature, and `(f "x")` inside the body is the only site that can use it —
    // without this the arrow was inert in both directions: the result had no type
    // (`infer.rs`) and the arguments went unchecked here, so declaring one bought
    // nothing at all. Checked FIRST because a local shadows any global of the same
    // name, and `ctx.get` only answers for a variable actually in scope.
    let local_ty = ctx.get(s);
    let local_arrow = local_ty.as_ref().and_then(Ty::as_arrow).cloned();
    // A `let`-bound `fn` LITERAL carries its parameter domains as a per-name fact
    // (`sigs::let_bound_lambda_sig`) — read ahead of the arrow, which types only the
    // result; same arity either way.
    let bound_literal = super::sigs::let_fn_sig(heap, s, ctx);
    let sig = bound_literal
        .clone()
        .or_else(|| local_arrow.clone())
        .or_else(|| declared.clone())
        .or_else(|| {
            (!ctx.is_lexical_local(s) && !ctx.is_file_global(s))
                .then(|| sig_of(heap, s))
                .flatten()
        })
        .or_else(|| {
            // A same-file function's inferred sig (same-file inference, ADR-190) — now carrying param
            // demands, so a same-file caller's args are checked (the file isn't loaded, so
            // `sig_of`'s heap path above can't see it). A lexical local shadows the global.
            (!ctx.is_lexical_local(s))
                .then(|| ctx.inferred_fn_sig(s))
                .flatten()
        });
    // The real callable's arity is authoritative when known (an `:enforced` sig wrapper
    // preserves the wrapped fn's arity); fall back to the declared param count
    // for a file-local defn the read-only checker can't inspect. A declared
    // sig with a `&` rest type uses `Arity::at_least`; `&optional` params widen
    // a fixed sig to a range instead of an exact count; a fixed-arity sig that
    // applies to a known-variadic global is suppressed (the sig's fixed count
    // is an undercount, so using it as an exact arity would be a false positive).
    //
    // A **lexical local shadows the global** — a `let`/`fn` binding named like a
    // builtin (`(let (exit (get o :exit)) (exit model))`) is the local, not the
    // primitive, so its arity is unknown here. Skip the whole computation, exactly
    // as the declared-sig lookup above does (`is_lexical_local` → `None`);
    // otherwise `arity_of` reads the global's arity and false-flags the call.
    // **An arrow parameter's arity is exact.** `is_lexical_local` skips the whole
    // computation below because a local's arity is normally unknown — but when the
    // local's own TYPE is an arrow, the arrow says precisely how many arguments it
    // takes. `(sig apply-it ((int -> string) -> any))` then catches `(f 1 2)` in the
    // body, which is a certain error rather than a gradual one: the caller of
    // `apply-it` had to supply a one-argument function to satisfy that parameter, so
    // calling it with two always raises. Without this the arrow described the call's
    // types (ADR-273) but not its shape, which is half a contract.
    let arity = if let Some(sg) = bound_literal.as_ref().or(local_arrow.as_ref()) {
        Some(arity_of_sig(sg))
    } else if ctx.is_lexical_local(s) {
        None
    } else {
        (!ctx.is_file_global(s))
            .then(|| arity_of(heap, s))
            .flatten()
            // The def site of a same-file function — the file isn't loaded, so
            // `arity_of` above can't see it. Read *before* the declared sig, so a
            // `(sig …)` that disagrees with the definition can't supply a wrong
            // arity: the definition is what the call actually meets at run time.
            .or_else(|| ctx.file_arity(s))
            .or_else(|| {
                declared
                    .filter(|sg| sg.rest.is_some() || !ctx.is_variadic_global(s))
                    .map(|sg| arity_of_sig(&sg))
            })
    };
    // Unbound-symbol diagnostic: warn only when the head is **truly not
    // resolvable** — not local, not a syntactic keyword, not in the global
    // env (which includes `Value::Macro`s like `test` / `assert=` that
    // `arity_of` doesn't describe), and not in the curated stdlib table.
    // The unbound check is independent of "is the sig informative" —
    // a macro is bound even though it has no value-type sig.
    //
    // `is_syntactic_keyword` is the one piece that still wants the
    // spelling — but only when every other short-circuit has failed.
    // Compute it lazily.
    // A CALLED name gets the same stability diagnostic a referenced one does — the
    // call is the commoner shape by far, and the value-slot check above never sees it.
    if !ctx.is_suppressed(super::ctx::SUPPRESS_DEPRECATED)
        && let Some((lint, msg)) = stability_msg_in(heap, ctx, s)
    {
        out.push(Finding::new(lint, heap.form_pos_only(form), msg));
    }
    if is_unbound(heap, ctx, s) && !ctx.is_suppressed(super::ctx::SUPPRESS_UNBOUND) {
        out.push(Finding::new(
            Lint::Unbound,
            heap.form_pos_only(form),
            unbound_msg_in(ctx, name_of(s)),
        ));
        // Still recurse into args below — they may carry their own issues.
    }

    // Operand-position unbound symbols. When the head evaluates its arguments
    // (primitive / known closure / lexical local — never a macro), a bare
    // symbol operand is a value reference, so an unresolvable one is genuinely
    // unbound. Gated by `evaluates_args` so an unexpanded macro argument or a
    // forward reference under an unknown head is never mistaken for one. The
    // bottom recursion walks Pair operands; this only adds the leaf case (a
    // bare `Sym`, which `check_into` itself skips), so no double-reporting.
    if evaluates_args(heap, ctx, s) {
        for &arg in &items[1..] {
            check_value_leaf(heap, arg, form, ctx, out);
        }
    }

    // Arity check (independent of sig — they're separate concerns).
    if let Some(a) = arity {
        let argc = items.len() - 1;
        // A deliberately wrong call — the failure a test exercises inside a `try` — opts
        // out under `:type-mismatch`, the category every call-shape finding shares.
        if !a.accepts(argc) && !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH) {
            // The SAME function the runtime's arity error raises with
            // (`eval::arity_message`), same parameter names, so one defect never reads
            // as two unrelated messages.
            out.push(Finding::new(
                Lint::TypeMismatch,
                heap.form_pos_only(form),
                crate::eval::arity_message(
                    name_of(s),
                    a.min,
                    a.max,
                    argc,
                    &super::sigs::param_names_of(heap, s).unwrap_or_default(),
                ),
            ));
        }
    }

    // **Function-as-value lint** (advisory). A bare reference to a known
    // zero-arity global passed to an output sink (`print`/`println`/`str`/
    // `format`) is almost always a missing call: it stringifies the function
    // itself (`#<fn name>`) instead of its result. The classic
    // `(print ansi-clear)`-for-`(print (ansi-clear))` slip — otherwise
    // silent (it's legal, types fine, and runs). Restricted to the sinks and
    // to *globals* (a same-named local is left alone — `arity_of` only reads
    // the global env, but `is_local` keeps a shadowing binding quiet) so it
    // stays false-positive-free, per the checker's "rather miss than
    // misfire" rule. Only zero-arity is flagged: a fn that takes args is a
    // plausible intentional callback value.
    // A `(comp f g)` stage handed what it cannot take (`comp_stage_mismatch`).
    if crate::symbol_is!(s, "comp")
        && !ctx.is_local(s)
        && !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH)
    {
        for msg in comp_stage_mismatch(heap, form, ctx) {
            out.push(Finding::new(
                Lint::TypeMismatch,
                heap.form_pos_only(form),
                msg,
            ));
        }
    }
    // …and `(apply f … xs)` handing `f` what it cannot take (`apply_spread_mismatch`).
    if crate::symbol_is!(s, "apply")
        && !ctx.is_local(s)
        && !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH)
    {
        for msg in apply_spread_mismatch(heap, form, ctx) {
            out.push(Finding::new(
                Lint::TypeMismatch,
                heap.form_pos_only(form),
                msg,
            ));
        }
    }
    if is_output_sink(s) {
        for &arg in &items[1..] {
            if let Value::Sym(a) = arg
                && !ctx.is_local(a)
                        && !ctx.is_file_global(a) // a file redefinition supersedes the heap's arity
                        && matches!(arity_of(heap, a), Some(ar) if ar.min == 0 && ar.max == Some(0))
            {
                let n = name_of(a);
                out.push(Finding::new(
                            Lint::Suspicious,
                            heap.form_pos_only(form),
                            format!(
                                "{n}: function used as a value — did you mean ({n})? \
                                 the bare zero-arg function stringifies as #<fn {n}>, not its result"
                            ),
                        ));
            }
        }
    }
    if is_space_joining_sink(s) && !ctx.is_local(s) {
        out.extend(
            doubled_space_literals(heap, &items[1..])
                .into_iter()
                .map(|message| Finding::new(Lint::Suspicious, heap.form_pos_only(form), message)),
        );
    }

    // **Match-exhaustiveness lint** (ADR-118). `match` compiles a no-catch-
    // all form's failure to `(%raise (%match-error 'context target
    // 'patterns))` — recognising that exact shape here (the generic
    // raise call path, not a dedicated `match`/`SPECIAL_HEAD` entry,
    // since by now `match` has already macroexpanded to this) is enough
    // to flag a literal-enum scrutinee whose clauses don't cover every
    // member. See `guards::match_coverage`.
    // A SPECIAL FORM's name sitting in an ARGUMENT slot: the commonest paren slip in
    // the language. `(reduce xs '() fn (acc token) acc)` reported only
    // `unbound symbol: acc`, twice — a symptom two levels down — and said nothing about
    // the `fn` that lost its parentheses. `is_unbound` deliberately exempts a syntactic
    // keyword (it is not a global and never will be), which is why nothing spoke up.
    //
    // Checked HERE, in the call walk, rather than in `check_value_leaf`: that path is
    // gated on whole-file operand checking and on `evaluates_args`, and the editor's
    // entry (`check-string-structured`, which is what bedit's `:diagnostics` service
    // calls) did not reach it — the diagnostic would have shown on the command line and
    // not where the slip is actually made. A local of that name is exempt: several
    // keyword names are ordinary words, and both `std/editor/keymap.blsp` and
    // `std/prelude/control.blsp` bind a local called `binding`.
    if !ctx.is_suppressed(super::ctx::SUPPRESS_UNBOUND) {
        for &arg in &items[1..] {
            if let Value::Sym(a) = arg {
                let nm = name_of(a);
                if !ctx.is_local(a) && super::guards::is_syntactic_keyword(nm) {
                    out.push(Finding::new(
                        Lint::Unbound,
                        arg_pos(heap, arg, form),
                        format!(
                            "{nm} is a special form, not a value — it has to be called, \
                                 as `({nm} …)`; a missing pair of parentheses turns its own \
                                 parts into arguments here"
                        ),
                    ));
                }
            }
        }
    }

    if super::guards::is_raise_head(s) && items.len() == 2 {
        match super::guards::match_coverage(heap, items[1], ctx) {
            // Its category is `:type-mismatch`: the scrutinee's (literal) type has
            // members no pattern accepts — a test provoking the match failure on
            // purpose says so with that directive. It had none before, so nothing
            // but `:generated` could silence it.
            Some(super::guards::MatchCoverage::Missing(msg))
                if !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH) =>
            {
                out.push(Finding::new(
                    Lint::TypeMismatch,
                    heap.form_pos_only(form),
                    msg,
                ));
            }
            Some(super::guards::MatchCoverage::Missing(_)) => {}
            // A `:total` function (ADR-351) may not reach a `match` failure the
            // checker cannot prove unreachable: a scrutinee that is not a closed
            // literal type, or a pattern that is not a literal, is a case the
            // declaration promised and nothing here establishes.
            Some(super::guards::MatchCoverage::Unknown) => {
                if let Some(total) = ctx
                    .total_fn()
                    .filter(|_| !ctx.is_suppressed(super::ctx::SUPPRESS_TOTAL))
                {
                    out.push(Finding::new(
                        Lint::Total,
                        heap.form_pos_only(form),
                        format!(
                            "{} is declared :total but a match in its body has no \
                                 catch-all clause and the checker cannot prove it covers \
                                 every case",
                            name_of(total)
                        ),
                    ));
                }
            }
            Some(super::guards::MatchCoverage::Covered) | None => {}
        }
    }

    // A type predicate whose argument CANNOT hold that type: the test can never be
    // true, so the branch behind it is dead. This is the check ADR-315 wanted for the
    // failure channel — `(failure? n)` on something that has no way to be a failure is
    // a guard the author believes is doing work and is not — and it costs nothing to
    // ask it of every predicate in the table, since `Ty::tested_by` already names what
    // each one proves.
    //
    // Sound because `GradualTy::bound` is an UPPER bound ("every materialisation is
    // ⊆ bound", asserted by `soundness_oracle`): if the bound is disjoint from the
    // tested type, no runtime value can satisfy the predicate. A `dynamic` bound is
    // therefore fine to judge — dynamic means it may materialise NARROWER, never
    // wider. `ANY` and `NEVER` are skipped: the first knows nothing, the second marks
    // a branch a guard already proved unreachable.
    // A GENSYM argument is not the author's test. `ok->`, `with` and the `match`
    // lowering all emit `(if (pred g__N) …)` over a temporary they made up: where the
    // checker can prove that step's value is not of the tested type, the guard is
    // indeed dead — but the macro had to emit it and there is nothing to fix. Ten of
    // the first run's `failure?` hits were `ok->`/`with`'s own expansion and twelve
    // `pair?` hits were `match`'s. Same exemption the unused-binder lints already make.
    //
    // And only a NAME or a computed expression is worth judging. A predicate applied
    // to a written-out literal — `(decimal? 1.5)`, `(ref? 0)` — is either a deliberate
    // negative assertion (which is what 53 of the first run's 57 remaining hits were,
    // in the predicate test files) or a mistake already visible on the line. The lint
    // earns its keep where the type came from INFERENCE and the reader cannot see it.
    // …though only for the WIDER predicate set. `failure?` had no literal hits at all
    // across std/ + tests/, and `(failure? 42)` is precisely the "checked where it
    // cannot exist" case worth naming, so the literal skip does not apply to it.
    // Its category is `:type-mismatch` — a statement about the argument's type. Where the
    // call is the TEST of a branch the dead-clause lint proves dead, the finding is the
    // dead clause instead: `drop_unwanted_dead_clause` drops this warning and reports
    // the clause once, naming the symbol the author tested, under `:unreachable-clause`.
    // "Never" is a claim about every run of the call, so it is judged over every copy the
    // expansion made of it (`every_copy`), not from one.
    if !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH)
        && let Some((predicate, argument, tested)) = judged_predicate_call(heap, items, ctx)
    {
        match never_true_verdict(heap, predicate, argument, &tested, ctx) {
            PredicateVerdict::Unreachable => {}
            PredicateVerdict::Possible => every_copy::report(heap, form, None, out),
            PredicateVerdict::Never(message) => {
                let finding =
                    Finding::new(Lint::TypeMismatch, arg_pos(heap, argument, form), message);
                every_copy::report(heap, form, Some(finding), out);
            }
        }
    }

    // **A comparison that can never be true** (ADR-1014). Two values of different kinds are
    // never `=`: `1` and `1.0`, a list and a vector of the same items, an index and the `-1` it
    // never is. The test then decides nothing, in silence. Same rules as the predicate above.
    if !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH)
        && let Some((left, right)) = judged_comparison(heap, items, ctx)
    {
        match never_equal_verdict(heap, s, left, right, ctx) {
            PredicateVerdict::Unreachable => {}
            PredicateVerdict::Possible => every_copy::report(heap, form, None, out),
            PredicateVerdict::Never(message) => {
                let finding = Finding::new(Lint::TypeMismatch, arg_pos(heap, left, form), message);
                every_copy::report(heap, form, Some(finding), out);
            }
        }
    }

    if let Some(sig) = sig {
        check_args_against_sig(heap, form, s, &sig, items, ctx, out);
    }
    match crate::types::check::annot::opaque_updated_by(name_of(s)) {
        Some(id) if !ctx.is_lexical_local(s) => {
            check_opaque_update(heap, form, s, &id, items, ctx, out)
        }
        _ => check_overload_call(heap, form, s, items, ctx, out),
    }
}

/// `(account-with acc :id 1 :balance 2)`: an opaque record's updater (ADR-1026). Its signature
/// describes one pair, so each is judged as the call it amounts to. A field that is not there
/// and a pair with half missing are named for what they are; both raise when they run.
fn check_opaque_update(
    heap: &Heap,
    form: Value,
    updater: Symbol,
    id: &str,
    items: &[Value],
    ctx: &Ctx,
    out: &mut Vec<Finding>,
) {
    let (Some(&record), Some(pairs)) = (items.get(1), items.get(2..)) else {
        return;
    };
    let declared = crate::types::check::annot::opaque_fields_ty(heap, id);
    let declared = declared.as_ref().and_then(Ty::record_fields);
    let mut report = |message: String| {
        if !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH) {
            let position = heap.form_pos_only(form);
            out.push(Finding::new(Lint::TypeMismatch, position, message));
        }
    };
    let mut known = Vec::new();
    for pair in pairs.chunks(2) {
        let shown = crate::syntax::printer::print(heap, pair[0]);
        if let (Value::Keyword(field), Some(declared)) = (pair[0], declared)
            && !declared.contains_key(&field)
        {
            let fields: Vec<String> = declared
                .keys()
                .map(|&name| format!(":{}", value::symbol_name_ref(name)))
                .collect();
            report(format!(
                "{}: {id} has no field {shown} — it has {}",
                name_of(updater),
                fields.join(", "),
            ));
        } else if let &[field, value] = pair {
            known.push([items[0], record, field, value]);
        } else {
            report(format!(
                "{}: the field {shown} is given no value",
                name_of(updater)
            ));
        }
    }
    for call in known {
        check_overload_call(heap, form, updater, &call, ctx, out);
    }
}

/// Each argument of a call against its parameter in the callee's `sig`, and a callback
/// argument against the arrow its parameter declares: its arity, the types it will be
/// handed (disjointness per position), and its result.
fn check_args_against_sig(
    heap: &Heap,
    form: Value,
    s: Symbol,
    sig: &Sig,
    items: &[Value],
    ctx: &Ctx,
    out: &mut Vec<Finding>,
) {
    // A self-call's arguments are typed under the caller's own demands (the induction
    // step — `Ctx::under_self_demands`); every other call, and the callback checks
    // below, in the scope as it is.
    let hypothesis = ctx.under_self_demands(s);
    let argument_ctx = hypothesis.as_ref().unwrap_or(ctx);
    for (i, &arg) in items[1..].iter().enumerate() {
        let Some(param) = sig.param(i) else { continue };
        if !check_arg_against_param(heap, name_of(s), i, arg, &param, form, argument_ctx, out) {
            continue;
        }

        // Callback-arity check (ADR-078 arrows): when the parameter is a
        // function arrow with a fixed arity — a higher-order combinator
        // (`map`/`filter`/`reduce`/`fold`) that calls its callback with a
        // known argument count — flag a callback that provably can't
        // accept that count. Conservative: only fires when the callback's
        // arity is *known* (a named global fn, or a simple single-clause
        // lambda literal); a local, variadic, or multi-clause callback is
        // skipped — no false positives.
        if let Some(expected) = param.as_arrow()
            && expected.rest.is_none()
        {
            let wanted = expected.params.len();
            if let Some(cb) = callback_arity(heap, arg, ctx)
                && !cb.accepts(wanted)
            {
                let msg = format!(
                    "{}: argument {} is a callback called with {} \
                                     argument{}, but {} takes {}",
                    name_of(s),
                    i + 1,
                    wanted,
                    if wanted == 1 { "" } else { "s" },
                    callback_desc(arg),
                    arity_str(cb),
                );
                out.push(Finding::new(
                    Lint::TypeMismatch,
                    arg_pos(heap, arg, form),
                    msg,
                ));
            }
            // Callback **parameter-type** check. The arity check above asks
            // whether the callback can be called at all; this asks whether it
            // can accept what it will be handed. A `sig`-declared higher-order
            // parameter (`(sig g (((int -> int)) -> int))`) was annotated and
            // then not enforced — passing `%string-length` to it was silent.
            //
            // Disjointness only, per position, and never on the *result*: an
            // inferred return over-approximates, so comparing results would
            // false-positive at every call site (a `(any) -> any` callback is
            // not a subtype of `(int) -> int`, but it is perfectly valid).
            // Sound with an inferred callback sig too: an inferred parameter
            // demand is a *superset* of what the function really accepts, so
            // disjoint-from-the-superset is disjoint from the truth.
            if let Some(cb) =
                callback_sig(heap, arg, ctx).or_else(|| lambda_sig_under(heap, arg, expected, ctx))
            {
                for (k, wanted) in expected.params.iter().enumerate() {
                    let Some(accepts) = cb.param(k) else { continue };
                    if wanted.is_never()
                        || accepts.is_never()
                        || !wanted.is_disjoint(&accepts)
                        || ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH)
                    {
                        continue;
                    }
                    let msg = format!(
                        "{}: argument {} is a callback handed {} at position {}, \
                                     but {} takes {} there",
                        name_of(s),
                        i + 1,
                        wanted,
                        k + 1,
                        callback_desc(arg),
                        accepts,
                    );
                    out.push(Finding::new(
                        Lint::TypeMismatch,
                        arg_pos(heap, arg, form),
                        msg,
                    ));
                }
                // …and the **result**. This was left out on the grounds that
                // an inferred return over-approximates, so comparing it by
                // *subtyping* would false-positive at every call site — a
                // `(any) -> any` callback is not a subtype of `(int) -> int`
                // and is perfectly valid. Disjointness has no such problem
                // and is sound in the same way the parameter direction is:
                // the inferred return is a superset of the truth, so if the
                // superset shares nothing with what the caller will do with
                // it, neither does the truth.
                let (wants, gives) = (&expected.ret, &cb.ret);
                if !wants.is_any()
                    && !gives.is_any()
                    && !wants.is_never()
                    && !gives.is_never()
                    && wants.is_disjoint(gives)
                    && !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH)
                {
                    let msg = format!(
                        "{}: argument {} is a callback whose result is used as \
                                     {}, but {} returns {}",
                        name_of(s),
                        i + 1,
                        wants,
                        callback_desc(arg),
                        gives,
                    );
                    out.push(Finding::new(
                        Lint::TypeMismatch,
                        arg_pos(heap, arg, form),
                        msg,
                    ));
                }
            }
        }
    }
}

/// **Overload argument check** (ADR-116). A callee with a declared overload (`(sig f (and
/// (int -> int) (bool -> bool)))`) or inferred arms has no single `sig`, so the
/// per-argument check skips it; flag a call whose arguments match *no* arm. Sound by
/// construction (`overload_arg_mismatch`): disjointness, and only when every
/// arity-relevant arm is ruled out.
fn check_overload_call(
    heap: &Heap,
    form: Value,
    s: Symbol,
    items: &[Value],
    ctx: &Ctx,
    out: &mut Vec<Finding>,
) {
    if !ctx.is_lexical_local(s)
        && let Some(arms) = ctx
            .declared_overload(s)
            .cloned()
            .or_else(|| declared_heap_overload(heap, s))
            // …and, failing a declaration, the arms *inferred* from a multi-arm
            // definition: same-file first (the file isn't loaded), else the loaded
            // closure's — a multi-arm callee has no single `Sig` for the per-argument loop.
            .or_else(|| ctx.inferred_overload(s))
            .or_else(|| {
                (!ctx.is_file_global(s))
                    .then(|| infer_overload_of(heap, s))
                    .flatten()
            })
    {
        // A keyword literal is also a function of one or two arguments (`(:k m)`,
        // `(:k m default)`), so where an arm wants an arrow it fits: `(reduce xs {} :a)` was
        // "no clause accepts these arguments" though `(:a acc item)` is a lookup with a
        // default. Typed as keyword-or-function, it still rules out an arm wanting an int.
        let callable =
            Ty::of(crate::core::value::Tag::Fn).union(Ty::of(crate::core::value::Tag::Native));
        let arg_tys: Vec<Option<Ty>> = items[1..]
            .iter()
            .map(|&a| match a {
                Value::Keyword(_) => expr_ty(heap, a, ctx).map(|t| t.union(callable.clone())),
                _ => expr_ty(heap, a, ctx),
            })
            .collect();
        if overload_arg_mismatch(&arms, &arg_tys)
            && !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH)
        {
            out.push(Finding::new(
                Lint::TypeMismatch,
                heap.form_pos_only(form),
                format!(
                    "{}: no clause accepts these arguments — the clauses take {}",
                    name_of(s),
                    clause_domains_desc(&arms, items.len() - 1),
                ),
            ));
        }
    }
}

/// Recurse into a call's arguments (and nested forms) — unless the head is an
/// unexpandable macro, whose operands are opaque syntax, not evaluated code (see
/// `resolves_to_macro`): walking them as code would false-flag a template's spliced
/// binders (`(wp v (+ a b))` where `wp` binds `a`/`b`). A `fold`/`map` callback is held
/// to, or walked under, the types its combinator hands it.
fn walk_operands(heap: &Heap, form: Value, items: &[Value], ctx: &Ctx, out: &mut Vec<Finding>) {
    let head_is_macro =
        matches!(items.first(), Some(&Value::Sym(s)) if resolves_to_macro(heap, ctx, s));
    // A `do`'s non-final forms are a body sequence, so a bare symbol among them is
    // evaluated and discarded — see `lint_discarded`, which also recognises the
    // `f(x)` shape that lands there.
    if matches!(items.first(), Some(&Value::Sym(s)) if crate::symbol_is!(s, kw::DO)) {
        lint_discarded(heap, &items[1..], form, ctx, out);
    }
    if !head_is_macro {
        // A `fold`/`reduce` callback written as a `fn` literal is walked with its
        // parameters SEEDED: the accumulator to the fold's own result type (the fixpoint
        // `infer::seq_aware_call_ty` computes — a superset of every accumulator value, by
        // induction) and the element to the collection's element type. Unseeded, `h` in
        // `(fold s 5381 (fn (h c) (bit/xor (* h 31) …)))` read as `any` and `(* h 31)` as
        // `number`, while the fold as a whole was already known to be an int.
        let handed_literal = callback_seed(heap, form, items, ctx, &literal_fits(heap));
        // A callback that is NOT a literal — a named function, a keyword, a `(comp …)` —
        // has a signature of its own, so it is not walked with seeded parameters; it is
        // held to the seed instead: `(map xs inc)` over strings hands `inc` a string.
        // Disjointness per position, as every callback check is.
        // A RECORD collection is skipped: one with a `Seqable` impl iterates its own way
        // (`record_test`'s `stack` yields its `:items`), while the element type reads it as a
        // map's entries — a hint fine for seeding a literal, wrong as a reason to report.
        let collection_may_iterate_itself = super::sigs::combinator_args(items)
            .and_then(|(coll, _)| expr_ty(heap, coll, ctx))
            .is_some_and(|t| {
                t.record_field_ty(value::intern("__id__"))
                    .is_some_and(|id| !id.is_subtype(&Ty::of(crate::core::value::Tag::Nil)))
            });
        if !ctx.is_suppressed(super::ctx::SUPPRESS_TYPE_MISMATCH) && !collection_may_iterate_itself
        {
            // A typed `fn` — `(%typed-fn 'SIG (fn …))` — declares its parameters, so it is
            // held to the seed like a named one.
            let named_fits = |arg: Value, _wanted: usize| {
                !matches!(arg, Value::Pair(_))
                    || list_items(heap, arg).is_some_and(|f| {
                        matches!(f.first(), Some(&Value::Sym(h)) if crate::symbol_is!(h, "comp")
                        || crate::symbol_is!(h, crate::eval::macros::TYPED_FN))
                    })
            };
            if let Some((index, seed)) = callback_seed(heap, form, items, ctx, &named_fits) {
                let arg = items[index];
                if let (Some(cb), Some(&Value::Sym(head))) =
                    (callback_sig(heap, arg, ctx), items.first())
                {
                    for (k, handed) in seed.types.iter().enumerate() {
                        let Some(handed) = handed else { continue };
                        let Some(accepts) = cb.param(k) else { continue };
                        if handed.is_any()
                            || handed.is_never()
                            || accepts.is_never()
                            || !handed.is_disjoint(&accepts)
                        {
                            continue;
                        }
                        out.push(Finding::new(
                            Lint::TypeMismatch,
                            arg_pos(heap, arg, form),
                            format!(
                                "{}: argument {} is a callback handed {} at position {}, \
                                 but {} takes {} there",
                                name_of(head),
                                index,
                                handed,
                                k + 1,
                                callback_desc(arg),
                                accepts,
                            ),
                        ));
                    }
                }
            }
        }
        // A body sequence threads its scope: a **guard that diverges** narrows every form
        // after it (see [`diverging_guard_scope`]). Only for a `do` — in any other form
        // the items are arguments, evaluated in one scope, and there is no "after".
        let is_body = matches!(items.first(), Some(&Value::Sym(s)) if crate::symbol_is!(s, kw::DO));
        let mut seq_ctx = ctx.clone();
        for (i, &item) in items.iter().enumerate() {
            let item_ctx = if is_body { &seq_ctx } else { ctx };
            match &handed_literal {
                Some((index, handed)) if *index == i => {
                    if let Some(fn_items) = list_items(heap, item) {
                        // Handed the elements of what this file's callers pass, its
                        // parameters are as derived as that is.
                        let derived = items.iter().any(|&argument| {
                            let known = expr_ty(heap, argument, item_ctx);
                            super::guards::type_for_any_caller(
                                heap,
                                argument,
                                known.as_ref(),
                                item_ctx,
                            )
                            .is_some()
                        });
                        check_fn_handed(heap, &fn_items, item_ctx, out, handed, derived);
                    }
                }
                _ => check_into(heap, item, item_ctx, out),
            }
            // Nothing follows the last form, so its guard narrows nothing.
            if is_body
                && i + 1 < items.len()
                && let Some(next) = diverging_guard_scope(heap, item, &seq_ctx)
            {
                seq_ctx = next;
            }
        }
    }
}

/// The never-true type-predicate lint's verdict for a call `(pred x)`: the message, when
/// `pred` is a type predicate whose tested type is disjoint from everything `x` can be.
/// Ignores the suppression set — the caller decides whether to report. Shared with
/// `check_if`'s dead-clause lint ([`drop_unwanted_dead_clause`]) so that one dead
/// clause is reported once.
fn never_true_predicate(heap: &Heap, items: &[Value], ctx: &Ctx) -> Option<String> {
    if let Some((left, right)) = judged_comparison(heap, items, ctx)
        && let Some(&Value::Sym(operator)) = items.first()
    {
        return match never_equal_verdict(heap, operator, left, right, ctx) {
            PredicateVerdict::Never(message) => Some(message),
            PredicateVerdict::Unreachable | PredicateVerdict::Possible => None,
        };
    }
    let (predicate, argument, tested) = judged_predicate_call(heap, items, ctx)?;
    match never_true_verdict(heap, predicate, argument, &tested, ctx) {
        PredicateVerdict::Never(message) => Some(message),
        PredicateVerdict::Unreachable | PredicateVerdict::Possible => None,
    }
}

/// What the never-true lint concludes of one judged call in one scope.
enum PredicateVerdict {
    /// The scope cannot run: the argument is `never`. It says nothing about the call.
    Unreachable,
    /// A true answer is possible, or nothing proves it impossible.
    Possible,
    /// The argument is nothing the predicate admits.
    Never(String),
}

/// The call the never-true lint judges — `(pred x)` with `pred` a type predicate whose true
/// answer states a type, applied to a name the author wrote or a computed expression — as
/// `(pred, x, the type a true answer asserts)`. `None` for every other call.
fn judged_predicate_call(heap: &Heap, items: &[Value], ctx: &Ctx) -> Option<(Symbol, Value, Ty)> {
    let Some(&Value::Sym(predicate)) = items.first() else {
        return None;
    };
    if items.len() != 2 {
        return None;
    }
    let argument = items[1];
    let judged = crate::symbol_is!(predicate, "failure?")
        || matches!(argument, Value::Sym(_) | Value::Pair(_));
    let author_wrote_it = judged && !matches!(argument, Value::Sym(a) if is_gensym_sym(a));
    if !author_wrote_it || ctx.is_local(predicate) {
        return None;
    }
    let facts = super::guards::predicate_guard_ty(heap, Some(ctx), predicate)?;
    let tested = facts.then;
    if !facts.stated || tested.is_any() {
        return None; // a truthy result proves nothing, so nothing makes it impossible
    }
    Some((predicate, argument, tested))
}

/// The verdict on a judged call: never true when `argument` can be nothing `tested` admits.
fn never_true_verdict(
    heap: &Heap,
    predicate: Symbol,
    argument: Value,
    tested: &Ty,
    ctx: &Ctx,
) -> PredicateVerdict {
    let bound = gradual_of(heap, argument, ctx).bound;
    if bound.is_never() {
        return PredicateVerdict::Unreachable;
    }
    if bound == Ty::ANY || !bound.is_disjoint(tested) {
        return PredicateVerdict::Possible;
    }
    // What this file's callers pass (the caller-derived parameter pass) does not make a guard
    // dead: it may be there for a caller in another file, or one that does not exist yet. So
    // the verdict must also hold with those parameters unknown — and with every `*setting*`.
    let for_any_caller = gradual_of(heap, argument, &ctx.with_nothing_assumed()).bound;
    if for_any_caller == Ty::ANY || !for_any_caller.is_disjoint(tested) {
        return PredicateVerdict::Possible;
    }
    PredicateVerdict::Never(format!(
        "{}: this can never be true — {} is {}, which is never {}",
        name_of(predicate),
        elide(&crate::syntax::printer::print(heap, argument), 60),
        elide(&bound.to_string(), 80),
        tested,
    ))
}

/// The comparison the never-equal lint judges — `(= left right)` or `(not= left right)`, at
/// least one side a name the author wrote or a computed expression. Two literals are a
/// deliberate statement, and a macro's own gensym is its business: `assert=` compares two.
fn judged_comparison(heap: &Heap, items: &[Value], ctx: &Ctx) -> Option<(Value, Value)> {
    let &[Value::Sym(operator), left, right] = items else {
        return None;
    };
    if !(crate::symbol_is!(operator, "=") || crate::symbol_is!(operator, "not="))
        || ctx.is_local(operator)
    {
        return None;
    }
    let is_gensym = |side: Value| matches!(side, Value::Sym(name) if is_gensym_sym(name));
    let quoted = |side: Value| {
        matches!(side, Value::Pair(pair)
            if matches!(heap.car(pair), Value::Sym(head) if crate::symbol_is!(head, kw::QUOTE)))
    };
    let computed = |side: Value| matches!(side, Value::Sym(_) | Value::Pair(_)) && !quoted(side);
    (!is_gensym(left) && !is_gensym(right) && (computed(left) || computed(right)))
        .then_some((left, right))
}

/// The verdict on a judged comparison: never equal when the two sides share no value.
fn never_equal_verdict(
    heap: &Heap,
    operator: Symbol,
    left: Value,
    right: Value,
    ctx: &Ctx,
) -> PredicateVerdict {
    let bounds = |scope: &Ctx| {
        (
            gradual_of(heap, left, scope).bound,
            gradual_of(heap, right, scope).bound,
        )
    };
    let share_a_value =
        |(one, other): &(Ty, Ty)| *one == Ty::ANY || *other == Ty::ANY || !one.is_disjoint(other);
    let here = bounds(ctx);
    if here.0.is_never() || here.1.is_never() {
        return PredicateVerdict::Unreachable;
    }
    // (as for a predicate, what this file's callers pass proves nothing about another's)
    if share_a_value(&here) || share_a_value(&bounds(&ctx.with_nothing_assumed())) {
        return PredicateVerdict::Possible;
    }
    let shown = |side: Value| elide(&crate::syntax::printer::print(heap, side), 60);
    PredicateVerdict::Never(format!(
        "{}: these can never be equal, so this is always {} — {} is {}, and {} is {}",
        name_of(operator),
        crate::symbol_is!(operator, "not="),
        shown(left),
        elide(&here.0.to_string(), 80),
        shown(right),
        elide(&here.1.to_string(), 80),
    ))
}

/// Remove THIS `if`'s dead-clause warning (`unreachable clause: …`, pushed by `check_if`)
/// from `if_out` when it must not be reported: under `(check-allow :unreachable-clause …)`,
/// its one category — and, when the never-true predicate lint reported the same branch,
/// fold the two into one: one dead clause, one warning, naming the symbol the author's
/// test named (a `match` guard's own binder rather than the scrutinee it aliases).
///
/// The warning is identified exactly: it is re-derived here from the same guard and
/// narrowing `check_if` used, so a nested `if`'s warning (already judged by its own
/// visit) is never the one removed.
fn drop_unwanted_dead_clause(
    heap: &Heap,
    form: Value,
    items: &[Value],
    ctx: &Ctx,
    if_out: &mut Vec<Finding>,
) {
    let test = items.get(1).copied().unwrap_or(Value::nil());
    let Some(guard) = guard_assertion(heap, test, ctx) else {
        return;
    };
    if guard.else_only {
        return;
    }
    let then_ctx = ctx.narrow(guard.sym, guard.ty.clone());
    let Some((binding, known)) = then_ctx.newly_dead_binding(ctx, guard.sym) else {
        return;
    };
    let suppressed = ctx.is_suppressed(super::ctx::SUPPRESS_UNREACHABLE);
    // The never-true predicate's own warning for this test, computed whatever suppression
    // is in force, and the symbol it tested.
    let test_items = list_items(heap, test).unwrap_or_default();
    let predicate_warning = never_true_predicate(heap, &test_items, ctx).map(|message| {
        Finding::new(
            Lint::TypeMismatch,
            arg_pos(heap, test_items[1], test),
            message,
        )
    });
    if !suppressed && predicate_warning.is_none() {
        return;
    }
    let dead_clause = |name: Symbol| {
        format!(
            "unreachable clause: {} is {}, which can never be {} — this branch is dead code",
            name_of(name),
            known,
            guard.ty,
        )
    };
    let position = heap.form_pos_only(form);
    let message = dead_clause(binding);
    let Some(index) = if_out
        .iter()
        .position(|finding| finding.pos == position && finding.message == message)
    else {
        return;
    };
    if_out.remove(index);
    let Some(predicate_warning) = predicate_warning else {
        return; // suppressed, and nothing else reported this clause
    };
    // The predicate's warning (pushed while the test was walked, unless `:type-mismatch`
    // held it back) is the same finding: drop it, and report the clause once, under
    // `:unreachable-clause`, naming the symbol the author's test named — a `match`
    // guard's own binder, not the scrutinee it aliases.
    if let Some(earlier) = if_out.iter().position(|entry| *entry == predicate_warning) {
        if_out.remove(earlier);
    }
    if suppressed {
        return;
    }
    let named = match test_items.get(1) {
        Some(&Value::Sym(tested)) => tested,
        _ => binding,
    };
    if_out.insert(
        index.min(if_out.len()),
        Finding::new(Lint::UnreachableClause, position, dead_clause(named)),
    );
}

/// Is this `(%try thunk handler)` the expansion of `assert-error` or `error-of` — a form
/// that provokes a failure ON PURPOSE, whose body the walk keeps quiet about (KI-67)?
///
/// `assert-error` expands to `(try (do body… false) (catch e true))` and `error-of` to
/// `(try (do body… nil) (catch e (test/error-of-render e)))`; by the time the walk sees
/// them they are `(%try (fn () (do … false)) (fn (e) true))` and the `nil` /
/// `error-of-render` counterpart. Read structurally, because the macro name does not
/// survive expansion. An author who writes the `assert-error` shape out by hand meant the
/// same thing and is treated the same way.
fn provokes_failure_on_purpose(heap: &Heap, items: &[Value]) -> bool {
    let (Some(&thunk), Some(&handler)) = (items.get(1), items.get(2)) else {
        return false;
    };
    // `(fn PARAMS BODY)` → its one body form.
    let single_body = |lambda: Value| -> Option<Value> {
        let parts = list_items(heap, lambda)?;
        match parts.as_slice() {
            [Value::Sym(head), _, body] if crate::symbol_is!(*head, kw::FN) => Some(*body),
            _ => None,
        }
    };
    let (Some(thunk_body), Some(handler_body)) = (single_body(thunk), single_body(handler)) else {
        return false;
    };
    // The thunk's `(do body… LAST)`.
    let Some(thunk_items) = list_items(heap, thunk_body) else {
        return false;
    };
    let last = match thunk_items.as_slice() {
        [Value::Sym(head), .., last] if crate::symbol_is!(*head, kw::DO) => *last,
        _ => return false,
    };
    match last {
        // `assert-error`: the handler answers `true`.
        Value::Bool(false) => matches!(handler_body, Value::Bool(true)),
        // `error-of`: the handler renders the caught error.
        Value::Nil => list_items(heap, handler_body).is_some_and(|handler_items| {
            matches!(handler_items.first(), Some(&Value::Sym(render))
                if value::symbol_name(render).ends_with("error-of-render"))
        }),
        _ => false,
    }
}
