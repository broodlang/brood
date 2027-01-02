//! Where the types in a finding come from (`nest check --explain`, ADR-1044): beside what was
//! wanted and what was got, who says so — a declaration, a builtin, a body the checker read —
//! followed back through the names between the call and the value.
//!
//! Asked for by a process-wide switch, as `--strict` is, and made only for a finding that is
//! reported, so a check without it does none of this.

use super::ctx::Ctx;
use super::infer::expr_ty;
use super::sigs::{SigSource, sig_and_source};
use super::walk::{list_items, name_of};
use crate::core::heap::Heap;
use crate::core::keywords as kw;
use crate::core::value::{Symbol, Value};
use crate::types::Ty;
use std::sync::atomic::{AtomicBool, Ordering};

static EXPLAINS: AtomicBool = AtomicBool::new(false);

/// Are findings explained in this process?
pub fn explains() -> bool {
    EXPLAINS.load(Ordering::Relaxed)
}

/// The switch behind `nest check --explain`.
pub fn set_explains(on: bool) {
    EXPLAINS.store(on, Ordering::Relaxed);
}

/// How many names and calls are followed back from one argument.
const MAX_STEPS: usize = 6;
/// How much of an expression is quoted.
const MAX_QUOTED: usize = 60;

/// Why an argument met the parameter it did not fit: who declares the parameter of `callee`,
/// then where `arg`'s type comes from. Empty when explaining is off.
pub(super) fn argument(
    heap: &Heap,
    callee: Option<Symbol>,
    param: &Ty,
    arg: Value,
    ctx: &Ctx,
) -> Vec<String> {
    if !explains() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    if let Some(callee) = callee {
        lines.push(format!(
            "`{}` takes {} here: {}",
            name_of(callee),
            shown(param),
            source_of(heap, callee, ctx)
        ));
    }
    value(heap, arg, ctx, &mut lines);
    lines
}

/// Why a body's result is what it is. Empty when explaining is off.
pub(super) fn result(heap: &Heap, form: Value, ctx: &Ctx) -> Vec<String> {
    let mut lines = Vec::new();
    if explains() {
        value(heap, form, ctx, &mut lines);
    }
    lines
}

fn shown(ty: &Ty) -> String {
    super::annot::display_ty(ty).to_string()
}

fn quoted(heap: &Heap, form: Value) -> String {
    let text = crate::syntax::printer::print(heap, form);
    if text.chars().count() <= MAX_QUOTED {
        return format!("`{text}`");
    }
    let start: String = text.chars().take(MAX_QUOTED).collect();
    format!("`{start}…`")
}

fn on_line(heap: &Heap, form: Value) -> String {
    heap.form_pos_only(form)
        .map_or_else(String::new, |pos| format!(" on line {}", pos.line))
}

/// Say where the type of `form` comes from, one line a step.
fn value(heap: &Heap, form: Value, ctx: &Ctx, lines: &mut Vec<String>) {
    if lines.len() >= MAX_STEPS {
        return;
    }
    match form {
        Value::Sym(name) if ctx.is_lexical_local(name) => local(heap, name, ctx, lines),
        Value::Sym(name) => {
            if let Some(ty) = ctx.declared_value_ty(name) {
                lines.push(format!("`{}` is declared {}", name_of(name), shown(&ty)));
            } else if let Some(ty) = expr_ty(heap, form, ctx) {
                lines.push(format!("`{}` is defined as {}", name_of(name), shown(&ty)));
            }
        }
        Value::Pair(_) => compound(heap, form, ctx, lines),
        _ => {}
    }
}

fn local(heap: &Heap, name: Symbol, ctx: &Ctx, lines: &mut Vec<String>) {
    let here = ctx.get(name);
    let spelled = name_of(name);
    if let Some(origin) = ctx.origin(name) {
        lines.push(format!(
            "`{spelled}` is bound to {}{}",
            quoted(heap, origin),
            on_line(heap, origin)
        ));
        // What is known here of a name is of the nearest of that name, so of the one outside no
        // more than its type can be told.
        if matches!(origin, Value::Sym(inner) if inner == name) {
            let outside = here.map_or_else(|| "unknown".to_string(), |ty| shown(&ty));
            lines.push(format!("the `{spelled}` outside is {outside}"));
            return;
        }
        // The value was read before the name was bound: in it, the name is the one outside.
        let outside = ctx.without_origin(name);
        if let (Some(here), Some(bound)) = (&here, expr_ty(heap, origin, &outside))
            && bound != *here
        {
            lines.push(format!(
                "that is {}, and a test on the way here leaves {}",
                shown(&bound),
                shown(here)
            ));
        }
        value(heap, origin, &outside, lines);
        return;
    }
    let Some(ty) = here else { return };
    let ty = shown(&ty);
    lines.push(if ctx.is_sig_param(name) {
        format!("`{spelled}` is a parameter, declared; here it is {ty}")
    } else if ctx.is_derived_local(name) {
        format!("`{spelled}` is {ty}: what the calls in this file hand it")
    } else {
        format!("`{spelled}` is {ty} by the tests around this")
    });
}

fn compound(heap: &Heap, form: Value, ctx: &Ctx, lines: &mut Vec<String>) {
    let Some(items) = list_items(heap, form) else {
        return;
    };
    let Some(&Value::Sym(head)) = items.first() else {
        return;
    };
    let answers = expr_ty(heap, form, ctx);
    if !ctx.is_lexical_local(head) && crate::symbol_is!(head, kw::IF) {
        for &branch in items.iter().skip(2) {
            let ty = expr_ty(heap, branch, ctx).unwrap_or(Ty::ANY);
            lines.push(format!(
                "one branch, {}{}, is {}",
                quoted(heap, branch),
                on_line(heap, branch),
                shown(&ty)
            ));
        }
        return;
    }
    if !ctx.is_lexical_local(head) && crate::symbol_is!(head, kw::DO) {
        if let Some(&last) = items[1..].last() {
            value(heap, last, ctx, lines);
        }
        return;
    }
    let Some(answers) = answers.filter(|ty| !ty.is_any()) else {
        return;
    };
    if super::guards::is_syntactic_keyword(name_of(head)) && !ctx.is_lexical_local(head) {
        return;
    }
    let source = match super::op_results::impls_answering(heap, head, &items[1..], ctx) {
        Some(ids) => format!("what its impl for {} does", ids.join(", ")),
        None => source_of(heap, head, ctx),
    };
    lines.push(format!(
        "`{}` answers {} here: {source}",
        name_of(head),
        shown(&answers)
    ));
}

/// Who says what `name` takes and answers, in the order a call's check asks them
/// (`walk::check_named_call`, then [`sig_and_source`]).
fn source_of(heap: &Heap, name: Symbol, ctx: &Ctx) -> String {
    if ctx.is_lexical_local(name) {
        return "it is a local function".to_string();
    }
    let line = || {
        ctx.fn_form(name)
            .map_or_else(String::new, |form| on_line(heap, form))
    };
    if ctx.declared_sig(name).is_some() {
        return format!("declared in this file{}", line());
    }
    if ctx.is_file_global(name) {
        return format!("worked out from its body in this file{}", line());
    }
    let site = heap.def_site(name).map_or_else(String::new, |site| {
        format!(", {}:{}", site.file, site.pos.line)
    });
    match sig_and_source(heap, name).map(|(_, source)| source) {
        Some(SigSource::Operator | SigSource::Primitive) => "built into Brood".to_string(),
        Some(SigSource::Declared) => format!("declared{site}"),
        Some(SigSource::Image) => "declared in the standard library".to_string(),
        Some(SigSource::Curated) => "the checker has it in a table".to_string(),
        Some(SigSource::Inferred) => format!("worked out from its body{site}"),
        None => format!("worked out from this call{site}"),
    }
}
