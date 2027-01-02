//! What an ability's op returns at one call (ADR-1045): the result of the impl the call runs,
//! where the argument the op dispatches on says which that is.
//!
//! An op is declared once, for every implementor, so its `:-> RET` is the widest of them, and a
//! declaration of none says nothing. But an op is the intersection of its impls: `area` takes a
//! circle to what circle's impl answers and a square to what square's does. So a call is typed
//! as a call of the impl, its body read under the call's own argument types exactly as a named
//! function's is ([`super::sigs::specialized_ret`]), and a value that may be one of several
//! kinds answers the union. An impl has no global name to ask by, so it is given one here
//! ([`impl_name`]), which is also the key a verdict that rests on it is kept under.
//!
//! Only an impl for the very kind is read. A call that falls back to a `:default` keeps the
//! declared type: whether a kind has an impl of its own depends on what is loaded.

use super::ctx::Ctx;
use super::deps::obs_registry;
use super::protocol::{impl_key_name, spelled_key, sym_name};
use super::walk::{list_items, unquote};
use crate::core::heap::Heap;
use crate::core::keywords as kw;
use crate::core::registries as reg;
use crate::core::value::{self, ClosureId, Symbol, Value};
use crate::types::Ty;
use std::collections::HashMap;
use std::sync::OnceLock;

/// What marks the name of an impl: `%impl-of:MODULE|ABILITY OP ID`, `MODULE` the one that
/// registered it, nothing for a root file's, and [`THIS_FILE`] for the checked file's own.
const IMPL_OF: &str = "%impl-of:";
/// The module part of an impl written in the file being checked. No module has this name.
const THIS_FILE: &str = ".";

/// The most kinds a dispatched argument may be for its call to be read impl by impl.
const MAX_KINDS: usize = 8;

/// `(ability, op, id)`, the id as its `impl` spells it without the colon: `geo/circle`, or
/// `[:int :geo/circle]` for an ability that dispatches on several arguments.
type Slot = (String, String, String);

/// The impls a file's calls may run: the file's own, and the image's.
#[derive(Default)]
pub(super) struct Impls {
    /// Each `impl` in the file: its method's form, and the module it registers from.
    own: HashMap<Slot, (Value, Option<String>)>,
    own_forms: HashMap<Symbol, Value>,
    loaded: OnceLock<LoadedImpls>,
}

impl Impls {
    pub(super) fn of_file(heap: &Heap, expanded: &[Value]) -> Impls {
        let mut impls = Impls::default();
        for &form in expanded {
            impls.collect(heap, form);
        }
        impls
    }

    fn collect(&mut self, heap: &Heap, form: Value) {
        crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
            let Some(items) = list_items(heap, form) else {
                return;
            };
            if let Some(&Value::Sym(head)) = items.first() {
                if crate::symbol_is!(head, kw::QUOTE) || crate::symbol_is!(head, kw::QUASIQUOTE) {
                    return;
                }
                let named = |index: usize| sym_name(unquote(heap, *items.get(index)?)?);
                if crate::symbol_is!(head, kw::REGISTER_IMPL)
                    && let (Some(ability), Some(op), Some(id), Some(&method)) = (
                        named(1),
                        named(2),
                        items.get(3).and_then(|&id| impl_key_name(heap, id)),
                        items.get(4),
                    )
                {
                    let slot = (ability, op, id);
                    self.own_forms.insert(impl_name(THIS_FILE, &slot), method);
                    self.own.insert(slot, (method, named(5)));
                    return;
                }
            }
            for &item in items.get(1..).unwrap_or(&[]) {
                self.collect(heap, item);
            }
        })
    }

    fn loaded(&self, heap: &Heap) -> &LoadedImpls {
        self.loaded.get_or_init(|| LoadedImpls::read(heap))
    }

    /// The name of the impl in `slot`. `None` for no impl, and where both this file and another
    /// module have one: which of them wins is a matter of precedence, decided as they load.
    fn in_force(&self, heap: &Heap, slot: &Slot) -> Option<Symbol> {
        let loaded = self.loaded(heap).by_slot.get(slot);
        if let Some((_, module)) = self.own.get(slot) {
            let contested = loaded.is_some_and(|(_, registered_by)| registered_by != module);
            return (!contested).then(|| impl_name(THIS_FILE, slot));
        }
        let &(name, _) = loaded?;
        heap.rec_check_dep_sym(name);
        Some(name)
    }

    /// The arms of the impl named `name`, and whether they are the image's.
    pub(super) fn arms_of(
        &self,
        heap: &Heap,
        name: Symbol,
    ) -> Option<(Vec<super::sigs::FixedArm>, bool)> {
        if let Some(&form) = self.own_forms.get(&name) {
            return super::sigs::fixed_arms_of_form(heap, form).map(|arms| (arms, false));
        }
        let &closure = self.loaded(heap).by_name.get(&name)?;
        Some((super::sigs::closure_fixed_arms(heap, closure), true))
    }
}

/// The impls the image holds: each slot's winner, and who registered it.
#[derive(Default)]
struct LoadedImpls {
    by_slot: HashMap<Slot, (Symbol, Option<String>)>,
    by_name: HashMap<Symbol, ClosureId>,
}

impl LoadedImpls {
    fn read(heap: &Heap) -> LoadedImpls {
        let mut loaded = LoadedImpls::default();
        let (Some(Value::Map(impls)), Some(Value::Map(from))) = (
            obs_registry(heap, reg::IMPLS),
            obs_registry(heap, reg::IMPL_FROM),
        ) else {
            return loaded;
        };
        let registered_by: HashMap<Slot, Option<String>> = heap
            .map_entries(from)
            .into_iter()
            .filter_map(|(slot, module)| {
                let Value::Vector(parts) = slot else {
                    return None;
                };
                let parts = heap.vector(parts);
                let slot = (
                    parts.first().copied().and_then(sym_name)?,
                    parts.get(1).copied().and_then(sym_name)?,
                    impl_key_name(heap, *parts.get(2)?)?,
                );
                Some((slot, sym_name(module)))
            })
            .collect();
        for (op_key, methods) in heap.map_entries(impls) {
            let (Value::Vector(op_key), Value::Map(methods)) = (op_key, methods) else {
                continue;
            };
            let op_key = heap.vector(op_key);
            let (Some(ability), Some(op)) = (
                op_key.first().copied().and_then(sym_name),
                op_key.get(1).copied().and_then(sym_name),
            ) else {
                continue;
            };
            for (id, method) in heap.map_entries(methods) {
                let (Some(id), Value::Fn(closure)) = (impl_key_name(heap, id), method) else {
                    continue;
                };
                let slot = (ability.clone(), op.clone(), id);
                let module = registered_by.get(&slot).cloned().flatten();
                let name = impl_name(module.as_deref().unwrap_or(""), &slot);
                loaded.by_name.insert(name, closure);
                loaded.by_slot.insert(slot, (name, module));
            }
        }
        loaded
    }
}

fn impl_name(module: &str, (ability, op, id): &Slot) -> Symbol {
    value::intern(&format!("{IMPL_OF}{module}|{ability} {op} {id}"))
}

/// Is `name` an impl's ([`impl_name`])?
pub(super) fn is_impl_name(name: Symbol) -> bool {
    value::symbol_name_ref(name).starts_with(IMPL_OF)
}

/// The module that registered the impl named `name`, `None` when it names no impl.
pub(super) fn impl_module(name: &str) -> Option<&str> {
    let (module, _) = name.strip_prefix(IMPL_OF)?.split_once('|')?;
    Some(module)
}

/// The closure the impl named `name` is now, read from the registries: what a kept verdict
/// that rests on it is compared by. `None` when there is none, or another module's is in force.
pub(super) fn impl_now(heap: &Heap, name: &str) -> Option<ClosureId> {
    let global = |registry: &str| match heap.env_get(heap.global(), value::intern(registry)) {
        Some(Value::Map(id)) => Some(id),
        _ => None,
    };
    let (module, slot) = name.strip_prefix(IMPL_OF)?.split_once('|')?;
    let mut parts = slot.splitn(3, ' ');
    let (ability, op, id) = (parts.next()?, parts.next()?, parts.next()?);
    let names = |parts: &[Value], index: usize, text: &str| {
        matches!(parts.get(index), Some(&Value::Sym(part) | &Value::Keyword(part))
            if value::symbol_name_ref(part) == text)
    };
    let of_id =
        |key: Option<&Value>| key.and_then(|&key| impl_key_name(heap, key)).as_deref() == Some(id);
    let registered_by = heap
        .map_entries(global(reg::IMPL_FROM)?)
        .into_iter()
        .find_map(|(slot, from)| {
            let Value::Vector(parts) = slot else {
                return None;
            };
            let parts = heap.vector(parts);
            (names(parts, 0, ability) && names(parts, 1, op) && of_id(parts.get(2)))
                .then(|| sym_name(from).unwrap_or_default())
        })
        .unwrap_or_default();
    if registered_by != module {
        return None;
    }
    heap.map_entries(global(reg::IMPLS)?)
        .into_iter()
        .find_map(|(op_key, methods)| {
            let (Value::Vector(parts), Value::Map(methods)) = (op_key, methods) else {
                return None;
            };
            let parts = heap.vector(parts);
            (names(parts, 0, ability) && names(parts, 1, op)).then_some(methods)
        })
        .and_then(|methods| {
            heap.map_entries(methods)
                .into_iter()
                .find_map(|(key, method)| match method {
                    Value::Fn(closure) if of_id(Some(&key)) => Some(closure),
                    _ => None,
                })
        })
}

/// The impls a call of op `head` with `args` may run, each with the argument types it is then
/// handed: `None` when `head` is no op, or the arguments do not say, or an impl is missing.
fn impls_run(
    heap: &Heap,
    head: Symbol,
    args: &[Value],
    ctx: &Ctx,
) -> Option<Vec<(Symbol, String, Vec<Option<Ty>>)>> {
    let info = ctx.ability()?;
    let joint = ctx.joint();
    let joint_op = joint.and_then(|joint| joint.op_of(head));
    let (ability, op) = match joint_op.or_else(|| info.op_of(head)) {
        Some(own) => own.clone(),
        None => loaded_op(heap, head)?,
    };
    let positions = joint
        .and_then(|joint| joint.positions_of(&ability))
        .unwrap_or(&[0]);
    // The dispatched arguments first: they say whether the others are worth typing.
    let mut combinations: Vec<(Vec<String>, Vec<(usize, Ty)>)> = vec![Default::default()];
    for &position in positions {
        let ty = super::infer::expr_ty(heap, *args.get(position)?, ctx)?;
        let kinds = kinds_of(heap, &ty)?;
        combinations = combinations
            .iter()
            .flat_map(|(ids, handed)| {
                kinds.iter().map(move |(id, kind)| {
                    let (mut ids, mut handed) = (ids.clone(), handed.clone());
                    ids.push(id.clone());
                    handed.push((position, kind.clone()));
                    (ids, handed)
                })
            })
            .collect();
        if combinations.len() > MAX_KINDS {
            return None;
        }
    }
    let chosen: Vec<(Symbol, String, Vec<(usize, Ty)>)> = combinations
        .into_iter()
        .map(|(ids, handed)| {
            let id = match ids.as_slice() {
                [only] if positions.len() == 1 && joint_op.is_none() => only.clone(),
                several => spelled_key(several),
            };
            let slot = (ability.clone(), op.clone(), id);
            Some((info.impls_of().in_force(heap, &slot)?, slot.2, handed))
        })
        .collect::<Option<_>>()?;
    let others = super::sigs::operand_types(heap, args, ctx)?;
    Some(
        chosen
            .into_iter()
            .map(|(name, id, handed)| {
                let mut inputs = others.clone();
                for (position, kind) in handed {
                    inputs[position] = Some(kind);
                }
                (name, id, inputs)
            })
            .collect(),
    )
}

/// The `(ability, op)` of an op another module declares.
fn loaded_op(heap: &Heap, head: Symbol) -> Option<(String, String)> {
    let Some(Value::Map(ops)) = obs_registry(heap, reg::OP_ABILITY) else {
        return None;
    };
    let ability = heap.map_get(ops, Value::Sym(head)).and_then(sym_name)?;
    let name = value::symbol_name_ref(head);
    let op = name.rsplit('/').next().unwrap_or(name);
    Some((ability, op.to_string()))
}

/// The kinds a value of type `ty` may be, as an impl names them, each with what `ty` is then.
/// `None` when that is not known: anything at all, a record of an unknown name, too many.
fn kinds_of(heap: &Heap, ty: &Ty) -> Option<Vec<(String, Ty)>> {
    if ty.is_any() || ty.is_never() {
        return None;
    }
    let mut kinds: Vec<(String, Ty)> = Vec::new();
    for tag in value::Tag::ALL {
        let of_tag = ty.clone().intersect(Ty::of(tag));
        if of_tag.is_never() {
            continue;
        }
        if matches!(tag, value::Tag::Record | value::Tag::Opaque) {
            for id in of_tag.nominal_ids()? {
                let id = value::symbol_name(id);
                let record = super::annot::record_ty(heap, &id);
                let kind = match record.map(|record| of_tag.clone().intersect(record)) {
                    Some(kind) if !kind.is_never() => kind,
                    _ => of_tag.clone(),
                };
                kinds.push((id, kind));
            }
        } else {
            kinds.push((tag.name().to_string(), of_tag));
        }
        if kinds.len() > MAX_KINDS {
            return None;
        }
    }
    Some(kinds)
}

/// What a call of op `head` returns, read from the impls it may run; `None` when it is no op,
/// or that cannot be told.
pub(super) fn op_result(heap: &Heap, head: Symbol, args: &[Value], ctx: &Ctx) -> Option<Ty> {
    let mut answer = Ty::NEVER;
    for (name, _, inputs) in impls_run(heap, head, args, ctx)? {
        answer = answer.union(super::sigs::specialized_ret(heap, name, &inputs, ctx)?);
    }
    Some(answer)
}

/// The ids of the impls a call of op `head` may run, when they are what gives it its type.
pub(super) fn impls_answering(
    heap: &Heap,
    head: Symbol,
    args: &[Value],
    ctx: &Ctx,
) -> Option<Vec<String>> {
    op_result(heap, head, args, ctx)?;
    let run = impls_run(heap, head, args, ctx)?;
    Some(run.into_iter().map(|(_, id, _)| id).collect())
}
