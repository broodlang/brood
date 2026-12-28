//! The unbound-symbol diagnostic and its neighbours: what counts as bound (Step 4), the
//! stability note a deprecated name carries, the file's own `def` names, and the
//! `check-allow` mask.

use super::*;

/// The prefix every unbound-symbol diagnostic starts with. `SpecialHead::ErrorTesting`
/// matches on it to keep unbound warnings while dropping every other lint inside a
/// `try` / `error-of` / `assert-error` body (KI-67).
pub(in crate::types::check) const UNBOUND_PREFIX: &str = "unbound symbol: ";

/// The advisory diagnostic for referencing a name a `(meta …)` marks deprecated or beta
/// (ADR-283), or `None` for an ordinary name.
///
/// **Advisory, not gating.** A deprecation that fails the build is a removal with extra
/// steps: the whole point is to say "this is going away" while the code still works, so
/// its category, `:deprecated`, is advisory: printed but not counted (ADR-698). That is also why
/// this reads the *loaded image* rather than the file — a deprecation is almost always
/// cross-module, and the module that declares it has been loaded by the time its callers
/// are checked.
///
/// **Never for a name the file defines itself.** A deprecation is a message to the module's
/// callers; the module still implements, and may call, what it deprecates. The checked file
/// is not loaded on every path — the cached check reads a loaded image, a fresh one does not
/// — so asking the image about the file's own names answered differently by path (KI-400).
/// Both paths now give the one answer: the defining file is not told. `deprecated_macros`
/// applies the same rule to a macro.
pub(in crate::types::check) fn stability_msg_in(
    heap: &Heap,
    ctx: &Ctx,
    sym: Symbol,
) -> Option<(Lint, String)> {
    if ctx.is_file_global(sym) {
        return None;
    }
    stability_msg(heap, sym)
}

/// [`stability_msg_in`] with no file in view: the image's word on `sym`.
pub(in crate::types::check) fn stability_msg(heap: &Heap, sym: Symbol) -> Option<(Lint, String)> {
    let meta = crate::types::check::deps::obs_name_meta(heap, sym)?;
    let name = name_of(sym);
    if let Some(version) = &meta.deprecated {
        let replacement = match meta.use_instead {
            Some(u) => format!(" — use `{}` instead", name_of(u)),
            None => String::new(),
        };
        return Some((
            Lint::Deprecated,
            format!("`{name}` is deprecated since {version}{replacement}"),
        ));
    }
    meta.beta
        .as_ref()
        .map(|why| (Lint::Beta, format!("`{name}` is beta — {why}")))
}

/// Clip `s` to `max` characters with a trailing ellipsis. A diagnostic names the *reason*;
/// it is not a place to print a type in full. An inferred record shape runs to hundreds of
/// characters, which buries the sentence that matters. The full type is a hover away.
pub(super) fn elide(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{head}…")
}

/// The `unbound symbol: …` diagnostic text for `nm`, with the foreign-construct
/// hint appended when `nm` names a construct from another Lisp that Brood lacks
/// (so the Brood way is visible at write-time). Shared by the call-head and the
/// value-leaf unbound checks so the two messages can't drift apart.
pub(super) fn unbound_msg(nm: &str) -> String {
    let mut msg = format!("{}{}", UNBOUND_PREFIX, nm);
    // A deliberate rename says where the name went (ADR-304) — the same suffix the
    // runtime error carries, from the same ledger.
    if let Some(hint) = crate::renames::rename_hint(nm) {
        msg.push_str(&hint);
    }
    if let Some(hint) = crate::eval::foreign_construct_hint(nm) {
        msg.push_str(" — ");
        msg.push_str(hint);
    }
    msg
}

/// [`unbound_msg`] for a reference walked under `ctx`: a qualified name whose module does
/// not exist anywhere says so, since that — not the name — is what to fix.
pub(super) fn unbound_msg_in(ctx: &Ctx, nm: &str) -> String {
    let mut msg = unbound_msg(nm);
    if let Some(slash) = nm.rfind('/')
        && slash > 0
        && ctx.module_is_absent(&nm[..=slash])
    {
        msg.push_str(&format!(" — no module `{}` exists", &nm[..slash]));
    }
    msg
}

/// The debug-only primitives (registered under `#[cfg(debug_assertions)]`, see
/// `builtins/diagnostics.rs` / `builtins/evaluation.rs`): they exist in a dev build but not a
/// release one, so a `nest check` running in a release binary would flag every
/// (legitimate, `bound?`-guarded) test reference as unbound. They're real
/// primitives, so the checker knows their names regardless of the build config —
/// the honest fix for the "release-only phantom unbound" build artifact.
pub(super) fn is_debug_only_primitive(nm: &str) -> bool {
    matches!(nm, "%blob-ptr" | "%blob-strong-count" | "%force-panic")
}

/// The suppression bitmask a `(check-allow :category …)` marker's category
/// keyword names. Unknown / missing → `0` (suppress nothing — a typo'd category
/// is thus a no-op that still lints, never a silent blanket suppression). Keep
/// the recognised names in sync with the `check-allow` docstring.
pub(super) fn lint_allow_mask(category: Option<Value>) -> u16 {
    let Some(Value::Keyword(k)) = category else {
        return 0;
    };
    if crate::symbol_is!(k, "unreachable-clause") {
        crate::types::check::ctx::SUPPRESS_UNREACHABLE
    } else if crate::symbol_is!(k, "type-mismatch") {
        crate::types::check::ctx::SUPPRESS_TYPE_MISMATCH
    } else if crate::symbol_is!(k, "unbound") {
        crate::types::check::ctx::SUPPRESS_UNBOUND
    } else if crate::symbol_is!(k, "deprecated") {
        crate::types::check::ctx::SUPPRESS_DEPRECATED
    } else if crate::symbol_is!(k, "total") {
        crate::types::check::ctx::SUPPRESS_TOTAL
    } else if crate::symbol_is!(k, "pure") {
        crate::types::check::ctx::SUPPRESS_PURE
    } else if crate::symbol_is!(k, "trusted") {
        crate::types::check::ctx::SUPPRESS_TRUSTED
    } else if crate::symbol_is!(k, "constant-condition") {
        crate::types::check::ctx::SUPPRESS_CONSTANT_COND
    } else if crate::symbol_is!(k, "list-truthiness") {
        crate::types::check::ctx::SUPPRESS_LIST_TRUTHINESS
    } else if crate::symbol_is!(k, "shadowed-local") {
        crate::types::check::ctx::SUPPRESS_SHADOWED_LOCAL
    } else {
        0
    }
}

/// A symbol in *reference* position that resolves to nothing — not a local
/// binder, not a syntactic keyword, not a curated stdlib name, and not in the
/// heap's globals (which includes macros and, once the project is loaded,
/// file-local defs). The single predicate behind **both** the call-head and the
/// operand unbound diagnostics, so the two never drift apart.
pub(in crate::types::check) fn is_unbound(heap: &Heap, ctx: &Ctx, s: Symbol) -> bool {
    // An imaged module's function the check did not load is BOUND for this question: the
    // stdlib image's footer names it and carries its signature (ADR-370).
    if ctx.is_local(s)
        || is_globally_bound(heap, s)
        || has_curated_sig(s)
        || crate::eval::derive::image_sig_arity(heap, s).is_some()
    {
        return false;
    }
    // A name the enclosing top-level form tests with `(bound? 'name)` is *meant* to be
    // absent from some images — the guard is the handling. Warning there would flag
    // correct code (`std/prelude/abilities.blsp`'s `%impl-app?` reading the project ambients).
    if ctx.is_bound_guarded(s) {
        return false;
    }
    // An ambiguous `(:use …)` import (ADR-235) is not "unbound" — it has candidate
    // bindings, just no single one. The compile pass already reports the precise
    // ambiguity ("imported from more than one module"), so don't double-flag it as unbound.
    if heap.ambiguous_import_of(s).is_some() {
        return false;
    }
    let nm = name_of(s);
    if is_syntactic_keyword(nm) || is_debug_only_primitive(nm) {
        return false;
    }
    // A *qualified* reference (`mod/name`) whose module we don't know — no `mod/*`
    // is loaded — can't be proven unbound: the module may be defined dynamically
    // (`%load-string`, a required temp module) or live in a file a single-file
    // check didn't load. Stay silent. A typo in a *known* module (some `mod/*`
    // loaded) still falls through to the warning, so real qualified typos are kept.
    if let Some(slash) = nm.rfind('/') {
        // Record the known-ns query for the Phase-2 cache (heap-resident recorder):
        // this file's unbound verdict depends on whether the prefix is known.
        crate::types::check::deps::obs_known_ns(heap, &nm[..=slash]);
        // ...unless no module of that name could be loaded at all: then nothing defines
        // it dynamically either, and the reference is a misspelt module (`net/http/post`
        // for `http/post`), unbound at run time.
        if !ctx.module_is_known(&nm[..=slash]) && !ctx.module_is_absent(&nm[..=slash]) {
            return false;
        }
    }
    true
}

/// True when call head `s` resolves to a **macro the checker did not expand** — a
/// file-local `defmacro` (single-file mode, or one defined inside a deferred
/// `test`/`describe` thunk) or a `Value::Macro` in the heap. A lexical local
/// shadows any such name, so it isn't a macro then.
///
/// Such a call's arguments are *opaque syntax*: a macro may quote them, splice
/// them into a binder, or `def` a symbol argument — none of which is evaluated
/// code. So the walk must not descend into them (it would false-flag a template
/// like `(let ((a b) v) (+ a b))`'s spliced `(+ a b)`). Only a macro the compile
/// pass *couldn't* expand reaches the walk, so the lost coverage is inherent.
pub(in crate::types::check) fn resolves_to_macro(heap: &Heap, ctx: &Ctx, s: Symbol) -> bool {
    if ctx.is_lexical_local(s) {
        return false;
    }
    ctx.is_file_macro(s)
        || matches!(
            crate::types::check::deps::obs_global(heap, s),
            Some(Value::Macro(_))
        )
}

/// Walk `form` recursively, adding to `ctx.file_globals` every name introduced
/// by a `(def name …)` or `(defmacro name …)` — at any depth, since Brood's
/// `def` always binds globally regardless of where it textually sits (a
/// `(when … (def x 1))` makes `x` a global when the `when` runs).
///
/// Recursion stops at forms whose body is data, not code (`quote` /
/// `quasiquote`) — a `(quote (def x …))` is a literal list, not a binder.
/// Doesn't recurse into a `fn`/`lambda` body either: a `def` *inside* a
/// closure body only fires when the closure is called, but since the body
/// runs later and Brood's `def` is global, the result is the same — we still
/// want the name in scope. So we *do* recurse there. The only thing we skip
/// is `quote`/`quasiquote`.
pub(in crate::types::check) fn collect_def_names(heap: &Heap, form: Value, ctx: &mut Ctx) {
    // Deep-form stack safety — same stacker remedy as check_into above.
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        collect_def_names_inner(heap, form, ctx)
    })
}

pub(super) fn collect_def_names_inner(heap: &Heap, form: Value, ctx: &mut Ctx) {
    let Some(items) = list_items(heap, form) else {
        return;
    };
    let Some(&Value::Sym(head)) = items.first() else {
        return;
    };
    // Lock-free `symbol_is` instead of allocating the head's spelling — the
    // walk visits every nested form, and only four comparisons are needed.
    if crate::symbol_is!(head, kw::QUOTE) || crate::symbol_is!(head, kw::QUASIQUOTE) {
        return;
    }
    if crate::symbol_is!(head, kw::DEF) || crate::symbol_is!(head, kw::DEFMACRO) {
        if let Some(&Value::Sym(name)) = items.get(1) {
            // Tag a macro definition (so the walk treats its calls' arguments as
            // opaque syntax); a plain `def` is just a global. `defmacro` lowers to
            // `(def name (%make-macro …))` in the *expanded* tree, so detect the
            // value shape too — the bare `defmacro` head only survives on the
            // un-expanded fragment path.
            let is_macro_def = crate::symbol_is!(head, kw::DEFMACRO)
                || items.get(2).is_some_and(|&v| is_make_macro_form(heap, v));
            if is_macro_def {
                ctx.add_file_macro(name);
            } else {
                ctx.add_file_global(name);
            }
            // This file defines `name`, so it's not an external dependency — mark it
            // own so the Phase-2 dep-keys exclude it (self-deps ride the file's mtime).
            heap.rec_check_dep_own(name);
            // If the value is a variadic `fn` (a `&` rest param), record it so a
            // later fixed-arity `(sig …)` declaration isn't misread as an exact
            // arity for a variadic callee (a false positive). A sig that itself
            // declares a `&` rest type is fine — it yields `Arity::at_least`.
            if items
                .get(2)
                .is_some_and(|&v| def_value_is_variadic(heap, v))
            {
                ctx.mark_variadic_global(name);
            }
            // Record the arity the *definition* admits, so a call to a same-file
            // function is arity-checked at all (the file isn't loaded, so
            // `sigs::arity_of` sees nothing) and so a `(sig …)` that disagrees with
            // the definition can't silently supply a wrong one.
            if let Some(arity) = items.get(2).and_then(|&v| fn_form_arity(heap, v)) {
                ctx.add_file_arity(name, arity);
            }
        }
    } else if crate::symbol_is!(head, "reflect/load") {
        // A script that loads another (`(reflect/load "tools/kit.blsp")`) calls what that
        // file defines: with a literal path, those names are bound here too.
        if let Some(&Value::Str(id)) = items.get(1) {
            let path = heap.string(id).to_string();
            collect_loaded_names(heap, &path, ctx, &mut Vec::new());
        }
    } else if ctx.is_file_macro(head) {
        // A call to a file-local macro the checker can't expand (single-file mode,
        // or a macro defined in a deferred `test` thunk). A bare-symbol argument may
        // be a name the macro *defines* — `(pm-def-fac pm-qfac)` → `pm-qfac` — so
        // record those as file-globals; a later reference then isn't flagged
        // unbound. Sound: this only widens the bound set, never adds a warning. The
        // macro's source order puts its `defmacro` before this use, so it's already
        // in `file_macros` by now.
        for &arg in &items[1..] {
            if let Value::Sym(s) = arg {
                ctx.add_file_global(s);
            }
        }
    }
    for &item in &items[1..] {
        collect_def_names(heap, item, ctx);
    }
}

/// The names the file at `path` defines at its top level (and in its `do`/`when` bodies),
/// taken as bound in the checked file that `reflect/load`s it, the file recorded as a
/// dependency of the check. Its own literal `reflect/load`s are followed too (`seen` keeps a
/// cycle out). A file that is a module (`defmodule`) defines its names in that module, not
/// in the loader, and a file that cannot be read or parsed adds nothing: the load fails at
/// run time, which is no question for the checker. Read as written, not expanded: a name
/// a macro of its own would define is not seen.
fn collect_loaded_names(heap: &Heap, path: &str, ctx: &mut Ctx, seen: &mut Vec<String>) {
    if seen.iter().any(|p| p == path) || seen.len() > 8 {
        return;
    }
    seen.push(path.to_string());
    heap.rec_check_dep_file(path);
    let Ok(source) = std::fs::read_to_string(path) else {
        return;
    };
    let mut reader_heap = Heap::new();
    let Ok(forms) = crate::syntax::reader::read_all(&mut reader_heap, &source) else {
        return;
    };
    let is_module = forms.iter().any(|&form| {
        list_items(&reader_heap, form)
            .and_then(|items| items.first().copied())
            .is_some_and(|head| matches!(head, Value::Sym(s) if crate::symbol_is!(s, "defmodule")))
    });
    if is_module {
        return;
    }
    for &form in &forms {
        loaded_def_names(heap, &reader_heap, form, ctx, seen);
    }
}

/// The names one form of a loaded file defines (`reader_heap` holds the file as read; `heap`
/// is the checked file's, for a nested load's dependency).
fn loaded_def_names(
    heap: &Heap,
    reader_heap: &Heap,
    form: Value,
    ctx: &mut Ctx,
    seen: &mut Vec<String>,
) {
    let Some(items) = list_items(reader_heap, form) else {
        return;
    };
    let Some(&Value::Sym(head)) = items.first() else {
        return;
    };
    if crate::symbol_is!(head, kw::QUOTE) || crate::symbol_is!(head, kw::QUASIQUOTE) {
        return;
    }
    let defines = [
        kw::DEF,
        kw::DEF_PRIVATE,
        kw::DEFN,
        kw::DEFN_PRIVATE,
        kw::DEFDYN,
    ]
    .iter()
    .any(|spelling| crate::core::value::symbol_is(head, spelling));
    if defines {
        if let Some(&Value::Sym(name)) = items.get(1) {
            ctx.add_file_global(name);
        }
        return;
    }
    if crate::symbol_is!(head, kw::DEFMACRO) {
        if let Some(&Value::Sym(name)) = items.get(1) {
            ctx.add_file_macro(name);
        }
        return;
    }
    if crate::symbol_is!(head, "reflect/load") {
        if let Some(&Value::Str(id)) = items.get(1) {
            let path = reader_heap.string(id).to_string();
            collect_loaded_names(heap, &path, ctx, seen);
        }
        return;
    }
    for &item in &items[1..] {
        loaded_def_names(heap, reader_heap, item, ctx, seen);
    }
}

/// A bare symbol in a NON-FINAL body position: evaluated, discarded, and — since reading a
/// name has no effect — dead. It is worth a diagnostic on its own, and it is also how
/// `f(x)` call syntax reads to a Lisp reader: `string?(num)` is not a call, it is the symbol
/// `string?` followed by the list `(num)`, so the symbol lands in exactly this position.
/// That is the slip this catches, and `foreign_construct_hint` cannot: it keys on unbound
/// NAMES, and `string?` is bound.
///
/// `_`-prefixed names are exempt (the deliberate-discard convention), and so is a symbol
/// that is not resolvable — an unbound one already has its own, better diagnostic.
pub(super) fn lint_discarded(
    heap: &Heap,
    body: &[Value],
    parent: Value,
    ctx: &Ctx,
    out: &mut Vec<Finding>,
) {
    if body.len() < 2 || ctx.is_suppressed(crate::types::check::ctx::SUPPRESS_UNBOUND) {
        return;
    }
    // `(try (do (assoc v 0 :a 5) "no error") (catch …))`: a body that ends in a constant runs
    // what is before it to see whether it raises.
    let asks_whether_it_raises = !matches!(
        body.last(),
        Some(Value::Sym(_) | Value::Pair(_) | Value::Vector(_) | Value::Map(_) | Value::Set(_))
    );
    for (i, &form) in body.iter().enumerate().take(body.len() - 1) {
        let Value::Sym(sym) = form else {
            if !asks_whether_it_raises {
                lint_discarded_result(heap, form, parent, ctx, out);
            }
            continue;
        };
        let name = name_of(sym);
        if name.starts_with('_') || is_gensym_sym(sym) || is_unbound(heap, ctx, sym) {
            continue;
        }
        let followed_by_list = matches!(body.get(i + 1), Some(Value::Pair(_)));
        // A QUALIFIED name read for effect is a real idiom, not dead code: `mod/name`
        // auto-loads its module (ADR-227), which is exactly why
        // `(do rand/int term/raw-enter … nil)` sits at the top of `introspection_test` —
        // "referencing the function values auto-requires the module without calling them",
        // as its own comment says. So reading a name is NOT always effect-free, and the
        // premise this lint started from was wrong. It stays exempt unless a list follows
        // it, which is the `mod/f(x)` shape rather than the auto-load one.
        //
        // And a list that is itself a STATEMENT — a call whose head is a bound global, as in
        // `(do json/encode (io/puts "x") 1)` — is not an argument list: `mod/f(x)` passes a
        // local or a literal, never a call to a known function. Only a list that reads as
        // arguments keeps the qualified name in scope of the lint.
        let next_is_statement = body.get(i + 1).is_some_and(|&next| {
            matches!(list_items(heap, next).as_deref(), Some([Value::Sym(head), ..])
                if !ctx.is_local(*head) && !is_unbound(heap, ctx, *head))
        });
        if name.contains('/') && (!followed_by_list || next_is_statement) {
            continue;
        }
        let msg = if followed_by_list && !next_is_statement {
            format!(
                "{name} is evaluated here and discarded — and the form after it is a list, \
                 which is how `{name}(x)` reads to the reader: two forms, not a call. \
                 A call is `({name} x)`"
            )
        } else {
            format!("{name} is evaluated here and discarded — reading a name has no effect")
        };
        out.push(Finding::new(
            Lint::Suspicious,
            arg_pos(heap, form, parent),
            msg,
        ));
    }
}

/// The functions whose only effect is their result, and whose name reads as a change to their
/// argument: what `(assoc state :n 1)` in the middle of a body was written to do, and does not,
/// data being immutable.
const READS_AS_A_CHANGE: &[&str] = &[
    "assoc",
    "dissoc",
    "conj",
    "merge",
    "map/assoc-in",
    "map/dissoc-in",
];

/// A call in a NON-FINAL body position whose result was its whole point: a "change" to a value
/// that is immutable, or an opaque record's updater. It runs, answers the changed value, and
/// nothing holds it.
fn lint_discarded_result(
    heap: &Heap,
    form: Value,
    parent: Value,
    ctx: &Ctx,
    out: &mut Vec<Finding>,
) {
    let Some(&Value::Sym(head)) = list_items(heap, form)
        .as_ref()
        .and_then(|items| items.first())
    else {
        return;
    };
    if ctx.is_lexical_local(head) {
        return;
    }
    let name = name_of(head);
    if !READS_AS_A_CHANGE.contains(&name)
        && crate::types::check::annot::opaque_updated_by(name).is_none()
    {
        return;
    }
    out.push(Finding::new(
        Lint::Suspicious,
        arg_pos(heap, form, parent),
        format!(
            "the result of `{name}` is discarded — data is immutable, so this changes \
             nothing; use the value the call answers, or bind it to `_` to drop it"
        ),
    ));
}
