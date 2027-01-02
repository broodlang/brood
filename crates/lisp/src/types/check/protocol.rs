//! Ability conformance: model each `(defability …)` and check every `(impl …)`
//! against it — a diagnostic per missing required op, arity mismatch, or method the
//! ability doesn't declare. An ability is the one contract mechanism: a module
//! contract is an ability over a value the module defines (ADR-761).
//!
//! Read from the **un-expanded** forms. `defability`/`impl` lower to `defn`s
//! plus registry calls, so the ability structure only survives before macro
//! expansion — the same reason `sig` (see `annot`) reads the un-expanded tree.
//!
//! The checker keys off the surface syntax (`defability`/`impl` as bare heads,
//! op specs `(op (args) …)`); it doesn't need the macros' definitions, so this is a
//! pure static analysis independent of where the macros live (the std/Hatch prototype).

use std::collections::{HashMap, HashSet};

use crate::core::heap::Heap;
use crate::core::keywords as kw;
use crate::core::value::{self, Value};
use crate::error::Pos;
use crate::types::check::{Finding, Lint};

use super::deps::obs_registry;
use super::walk::{head_name, is_fn_head, list_items, unquote};
use crate::core::registries as reg;

/// One declared op: its name, its fixed arity (params before any `&`), and whether it
/// is variadic (has a `&`-rest). A declared op spec is always fixed; an *impl method* may
/// be variadic, in which case it satisfies the op as long as it accepts the declared arity.
struct Op {
    name: String,
    arity: usize,
    variadic: bool,
    /// A **provided** ability op — its `defability` spec carries a default body (ADR-185),
    /// so `defability` registers it as a `:default` impl. An `impl` need not supply it (the
    /// default covers it), but may override it — so it is not *required*, yet is still a
    /// valid op name (an override isn't flagged as unknown). Always false for an impl
    /// method.
    provided: bool,
}

/// A protocol's declared ops.
pub(super) struct Protocol {
    ops: Vec<Op>,
}

/// The abilities an `impl` in this file may name, keyed by their bare name — what each
/// `impl` is checked against: every ability the image has loaded (the `*abilities*`
/// registry, filled by the file's imports in Pass 1), then the file's own `defability`
/// forms over them. Reading the registry is what makes a MODULE CONTRACT checkable: the
/// ability is declared in a framework's module and implemented in the app's, so a
/// file-local read alone saw no ability at all and an `impl` missing a required op passed
/// in silence (ADR-761).
pub(super) fn collect(heap: &Heap, forms: &[Value]) -> HashMap<String, Protocol> {
    let mut abilities = loaded_abilities(heap);
    abilities.extend(forms.iter().filter_map(|&form| parse_protocol(heap, form)));
    abilities
}

/// Every ability in the runtime `*abilities*` registry, modelled as [`parse_protocol`]
/// models a `defability` form. The registry keeps each op spec WITH its default body, so a
/// provided op is told apart from a required one here as in the source.
fn loaded_abilities(heap: &Heap) -> HashMap<String, Protocol> {
    let Some(Value::Map(map_id)) = obs_registry(heap, reg::ABILITIES) else {
        return HashMap::new();
    };
    heap.map_entries(map_id)
        .into_iter()
        .filter_map(|(name, specs)| {
            let name = sym_name(name)?;
            let ops = list_items(heap, specs)
                .unwrap_or_default()
                .iter()
                .filter_map(|&spec| {
                    parse_op(heap, spec).map(|mut op| {
                        op.provided = spec_has_body(heap, spec);
                        op
                    })
                })
                .collect();
            Some((name, Protocol { ops }))
        })
        .collect()
}

/// The name an ability is registered under: its bare last segment, as `impl` registers it
/// (`(impl web/session/SessionStore …)` is `SessionStore`'s impl).
fn ability_key(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// Check each `(defimpl Proto key method…)` against `protos`: a diagnostic per op
/// the impl omits, per op whose arity disagrees with the protocol, and per method
/// the protocol doesn't declare. A `defimpl` of an unknown protocol is left alone —
/// it may be declared in another file.
pub(super) fn check_impls(
    heap: &Heap,
    forms: &[Value],
    expanded: &[Value],
    protos: &HashMap<String, Protocol>,
    ability_info: &AbilityInfo,
    out: &mut Vec<Finding>,
) {
    for (index, &form) in forms.iter().enumerate() {
        let Some(items) = list_items(heap, form) else {
            continue;
        };
        // `(impl Ability key method…)` — an ability impl (`defprotocol`/`defimpl` retired).
        if !head_is(&items, "impl") {
            continue;
        }
        let noun = "ability";
        let Some(written) = items.get(1).and_then(|&v| sym_name(v)) else {
            continue;
        };
        let pname = ability_key(&written).to_string();
        let Some(proto) = protos.get(&pname) else {
            continue;
        };
        let pos = heap.form_pos_only(form);
        // `(defimpl Proto key method…)` — the methods are items[3..]. Keep each method's
        // fixed arity *and* whether it is variadic (a `&`-rest impl satisfies a fixed op as
        // long as it accepts the declared arity — the `defability` variadic-op path).
        let provided: HashMap<String, (usize, bool)> = items
            .get(3..)
            .unwrap_or(&[])
            .iter()
            .filter_map(|&m| parse_op(heap, m).map(|o| (o.name, (o.arity, o.variadic))))
            .collect();
        // The dispatch id this impl registers under, as the runtime spells it — read off
        // its own expansion (`expanded[index]` is `form`'s), where `impl` has already
        // qualified a bare record name.
        let mut registered = HashSet::new();
        if let Some(&expansion) = expanded.get(index) {
            collect_register_impls(heap, expansion, &mut registered, &mut HashSet::new());
        }
        let impl_id = registered
            .into_iter()
            .find(|(ability, _, _)| *ability == pname)
            .map(|(_, _, id)| id);
        // The kernel's collection calls raise on an opaque record without asking for a method
        // (ADR-1026), so `%register-impl` refuses one; said here before it is loaded.
        if matches!(
            pname.as_str(),
            "Seqable" | "Counted" | "Lookup" | "Conjable"
        ) && let Some(id) = impl_id.as_deref()
            && super::annot::is_opaque_id(id)
        {
            out.push(Finding::new(
                Lint::Conformance,
                pos,
                format!(
                    "ability {pname}: {id} is an opaque record, which is no collection, so this \
                     impl would never be called — give its module a function that answers the items"
                ),
            ));
            continue;
        }
        // Every declared *required* op must be implemented, at a compatible arity. A
        // provided op (ADR-185) is covered by its default when omitted, so its absence is
        // fine; when present it is an override and is still arity-checked below.
        //
        // The contract is per id, not per `impl` form: an op another `impl` already provides
        // for the same id — in this file or a loaded module — is not missing. A project
        // splits one kind's ops across modules on purpose (bedit's LSP requests: the
        // connection's ops in `lsp`, the editor fold in `lsp/commands`), and a project check
        // has loaded both before it checks either.
        let elsewhere = |op: &str| {
            impl_id
                .as_deref()
                .is_some_and(|id| ability_info.has_impl(&pname, op, id))
        };
        for op in &proto.ops {
            match provided.get(&op.name) {
                None if op.provided || elsewhere(&op.name) => {}
                None => out.push(Finding::new(
                    Lint::Conformance,
                    pos,
                    format!("{} {}: impl is missing op `{}`", noun, pname, op.name),
                )),
                Some(&(arity, impl_variadic)) => {
                    // A variadic OP declares no single arity to pin — accept any impl (mirrors
                    // the behaviour checker's treatment of multi-arity). Otherwise a fixed impl
                    // must match exactly; a variadic impl must accept the declared arity.
                    let compatible = op.variadic
                        || if impl_variadic {
                            arity <= op.arity
                        } else {
                            arity == op.arity
                        };
                    if !compatible {
                        out.push(Finding::new(
                            Lint::Conformance,
                            pos,
                            format!(
                                "{} {}: op `{}` takes {} arg(s), this impl has {}",
                                noun, pname, op.name, op.arity, arity
                            ),
                        ));
                    }
                }
            }
        }
        // A method the interface never declared is almost always a typo. Sorted: two
        // typos in one `defimpl` report in one order, not hash order (B8).
        let mut provided_names: Vec<&String> = provided.keys().collect();
        provided_names.sort();
        for name in provided_names {
            if !proto.ops.iter().any(|o| &o.name == name) {
                out.push(Finding::new(
                    Lint::Conformance,
                    pos,
                    format!("{} {}: has no op `{}`", noun, pname, name),
                ));
            }
        }
    }
}

/// `(defability Name doc? (op (args) …) …)` → (name, model), else `None`.
fn parse_protocol(heap: &Heap, form: Value) -> Option<(String, Protocol)> {
    let items = list_items(heap, form)?;
    if !head_is(&items, "defability") {
        return None;
    }
    let pname = sym_name(*items.get(1)?)?;
    // An op may be *provided* (a default body, ADR-185) — such an op is not required of
    // an impl. The op specs are the remaining list items; a leading docstring (a string,
    // not a list) is skipped by `parse_op` returning `None`.
    let ops = items
        .get(2..)
        .unwrap_or(&[])
        .iter()
        .filter_map(|&op| {
            parse_op(heap, op).map(|mut o| {
                o.provided = spec_has_body(heap, op);
                o
            })
        })
        .collect();
    Some((pname, Protocol { ops }))
}

/// Parse `(name (args) …)` → its op name, fixed arity, and variadic flag. Shared by
/// protocol op specs and `impl` methods. The fixed arity counts params before a `&`-rest.
/// `None` for a non-list (e.g. a docstring) or a malformed spec.
fn parse_op(heap: &Heap, form: Value) -> Option<Op> {
    let items = list_items(heap, form)?;
    let name = sym_name(*items.first()?)?;
    // A parameter list is a list, as in `defn` (ADR-512); the macros refuse a vector, so a
    // spec with one never reaches a running image and is not an op here either.
    let args = match *items.get(1)? {
        params @ (Value::Pair(_) | Value::Nil) => list_items(heap, params)?,
        _ => return None,
    };
    let variadic = args.iter().any(|&a| is_rest_marker(a));
    // Fixed params are those before the `&` marker (a variadic op takes >= that many).
    // `unit: TYPE` is one parameter written as two forms (ADR-420).
    let arity = args
        .iter()
        .take_while(|&&a| !is_rest_marker(a))
        .filter(|&&a| !names_type_next(a))
        .count();
    Some(Op {
        name,
        arity,
        variadic,
        provided: false,
    })
}

/// Is `param` a `name:` whose type is the next form of its parameter list?
fn names_type_next(param: Value) -> bool {
    use crate::syntax::typed::{TypedName, split};
    matches!(param, Value::Sym(s) if matches!(split(value::symbol_name_ref(s)), Some(TypedName::Next(_))))
}

/// True when op spec `spec` carries a default-implementation body — a form beyond the
/// parameter list and the optional `:-> RET`. Such a **provided** op (ADR-185) is registered as a
/// `:default` impl by `defability`, so it is satisfied for every id and is never demanded
/// of a sealed member. The `:->` arrow, when present, always sits at index 2 (right after
/// the parameter list), so the body — if any — starts at index 4, else at index 2.
fn spec_has_body(heap: &Heap, spec: Value) -> bool {
    let Some(items) = list_items(heap, spec) else {
        return false;
    };
    let body_start = match items.get(2) {
        Some(&Value::Keyword(k)) if crate::symbol_is!(k, "->") => 4,
        _ => 2,
    };
    items.len() > body_start
}

/// True when `items`' head is the symbol `name`.
fn head_is(items: &[Value], name: &str) -> bool {
    matches!(items.first(), Some(&Value::Sym(s)) if crate::core::value::symbol_is(s, name))
}

/// The name of a symbol `Value` (and of a keyword, whose inner is a symbol), or
/// `None` otherwise.
pub(super) fn sym_name(v: Value) -> Option<String> {
    match v {
        Value::Sym(s) | Value::Keyword(s) => Some(value::symbol_name(s)),
        _ => None,
    }
}

fn is_rest_marker(v: Value) -> bool {
    matches!(v, Value::Sym(s) if crate::symbol_is!(s, "&") || crate::symbol_is!(s, "&rest"))
}

// ---- ability missing-impl at call sites (Slice 3) ---------------------------
//
// Warn on a call to an ability op whose FIRST argument has a *statically known*
// identity — a literal, or a direct `defrecord` constructor call — for which no
// impl (and no `:default`) is registered.
//
// Soundness (the checker's no-false-positives rule): an op fn is recognised only by
// its EXACT def symbol, fingerprinted by a `(%dispatch *impls* (quote [A op]) …)` in its
// body — so a same-named non-ability function is never mistaken for one, and a
// cross-file op call (whose def isn't in this tree) is simply not checked. An id is
// taken only when certain. The impl set unions this file's own `register-impl` forms
// (not eval'd at check time) with the runtime `*impls*` registry (cross-file
// reachable impls), so an impl in either place suppresses the warning.

/// The last body form of `(fn ARGS BODY…)`, or `None` for a non-fn.
fn fn_last_body(heap: &Heap, v: Value) -> Option<Value> {
    let items = list_items(heap, v)?;
    let is_fn = matches!(items.first(), Some(&Value::Sym(s)) if is_fn_head(s));
    if !is_fn {
        return None;
    }
    items.last().copied()
}

/// Search `form` for an ability op's dispatch call → `(ability, op)`. `defability` emits
/// `(%dispatch *impls* (quote [A op]) id)` (the op-key at index 2, ADR-172 §7's inline
/// cache). Nothing else counts: a plain `%impl-for` lookup (`json`'s `custom`) is a
/// question about an impl, not an op.
fn find_op_key(heap: &Heap, form: Value) -> Option<(String, String)> {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        let items = list_items(heap, form)?;
        if let Some(&Value::Sym(h)) = items.first()
            && crate::symbol_is!(h, "%dispatch")
            && let Some(Value::Vector(vid)) = items.get(2).and_then(|&v| unquote(heap, v))
        {
            let vec = heap.vector(vid);
            if let (Some(&a), Some(&o)) = (vec.first(), vec.get(1))
                && let (Some(an), Some(on)) = (sym_name(a), sym_name(o))
            {
                return Some((an, on));
            }
        }
        items.iter().find_map(|&item| find_op_key(heap, item))
    })
}

/// The record id a `defrecord` constructor body carries: `(%record :ID {…})` (ADR-542), or
/// `(%opaque :ID {…})` for an opaque one (ADR-1026). A map
/// literal is a plain map whatever keys it spells, so nothing else is a constructor body.
fn record_ctor_id(heap: &Heap, form: Value) -> Option<String> {
    let items = list_items(heap, form)?;
    if !matches!(items.first(), Some(&Value::Sym(h)) if matches!(head_name(h).as_ref(), "%record" | "%opaque"))
    {
        return None;
    }
    sym_name(*items.get(1)?)
}

/// What an impl is registered for, as one name: its id, or for an ability that dispatches on
/// several arguments the vector of them as written.
pub(super) fn impl_key_name(heap: &Heap, key: Value) -> Option<String> {
    sym_name(key).or_else(|| key_ids(heap, Some(key)).map(|ids| spelled_key(&ids)))
}

/// Collect `(…/register-impl (quote A) (quote op) :ID …)` forms from this file.
fn collect_register_impls(
    heap: &Heap,
    form: Value,
    impls: &mut HashSet<(String, String, String)>,
    defaults: &mut HashSet<(String, String)>,
) {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        let Some(items) = list_items(heap, form) else {
            return;
        };
        if let Some(&Value::Sym(h)) = items.first()
            && crate::symbol_is!(h, kw::REGISTER_IMPL)
        {
            let a = items
                .get(1)
                .and_then(|&v| unquote(heap, v))
                .and_then(sym_name);
            let op = items
                .get(2)
                .and_then(|&v| unquote(heap, v))
                .and_then(sym_name);
            let id = items.get(3).copied().and_then(|v| impl_key_name(heap, v));
            if let (Some(a), Some(op), Some(id)) = (a, op, id) {
                if id == "default" {
                    defaults.insert((a, op));
                } else {
                    impls.insert((a, op, id));
                }
            }
        }
        for &item in items.get(1..).unwrap_or(&[]) {
            collect_register_impls(heap, item, impls, defaults);
        }
    })
}

/// Collect `(derive-into (quote A) :id (quote (fields)) (reflect/current-ns))` forms → `(ability A,
/// id)` pairs. `defrecord`'s `:derives` emits these; the recipe runs at *load*, not at check
/// time, so the checker can't see the generated methods directly. Instead it treats a derived
/// id as implementing **every** op of the ability (ADR-185) — so a derived member satisfies
/// call-site missing-impl and `:sealed` exhaustiveness without running the recipe.
fn collect_derive_into(heap: &Heap, form: Value, out: &mut Vec<(String, String)>) {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        let Some(items) = list_items(heap, form) else {
            return;
        };
        if let Some(&Value::Sym(h)) = items.first()
            && crate::symbol_is!(h, kw::DERIVE_INTO)
        {
            let a = items
                .get(1)
                .and_then(|&v| unquote(heap, v))
                .and_then(sym_name);
            let id = items.get(2).copied().and_then(sym_name);
            if let (Some(a), Some(id)) = (a, id) {
                out.push((a, id));
            }
        }
        for &item in items.get(1..).unwrap_or(&[]) {
            collect_derive_into(heap, item, out);
        }
    })
}

/// Union in the runtime `*impls*` registry — `[A op] → {id → …}` — so an impl
/// reachable through a required module (not present as a form in this file) counts.
fn read_impls_registry(
    heap: &Heap,
    impls: &mut HashSet<(String, String, String)>,
    defaults: &mut HashSet<(String, String)>,
) {
    let Some(Value::Map(mid)) = obs_registry(heap, reg::IMPLS) else {
        return;
    };
    for (op_key, inner) in heap.map_entries(mid) {
        let Value::Vector(vid) = op_key else { continue };
        let vec = heap.vector(vid);
        let (Some(&a), Some(&o)) = (vec.first(), vec.get(1)) else {
            continue;
        };
        let (Some(a), Some(o)) = (sym_name(a), sym_name(o)) else {
            continue;
        };
        let Value::Map(inner_id) = inner else {
            continue;
        };
        for (idk, _) in heap.map_entries(inner_id) {
            if let Some(id) = impl_key_name(heap, idk) {
                if id == "default" {
                    defaults.insert((a.clone(), o.clone()));
                } else {
                    impls.insert((a.clone(), o.clone(), id));
                }
            }
        }
    }
}

/// Does the global `sym` denote an ability's op function — the generic `defn` a
/// `defability` emits? Asked of this file's ability facts (an ability declared here is not
/// registered yet) and of the runtime `*op-ability*` registry, which keys the QUALIFIED op
/// symbol every other loaded module's ability bound. A same-file function that merely
/// spells an op's name — `tempo/->iso` beside `datetime`'s `Temporal` op `->iso` — is in
/// neither, which is the point: the sealed-op domain below is keyed by the op's bare name,
/// and applied to that function it demanded a `datetime` member of a `tempo`.
pub(super) fn is_ability_op(heap: &Heap, info: Option<&AbilityInfo>, sym: value::Symbol) -> bool {
    if info.is_some_and(|info| info.op_of(sym).is_some()) {
        return true;
    }
    let Some(Value::Map(mid)) = obs_registry(heap, reg::OP_ABILITY) else {
        return false;
    };
    heap.map_get(mid, Value::Sym(sym)).is_some()
}

/// The occurrence-typing domain of a sealed op (ADR-190): the member-union type
/// `%{__id__: (:a | :b | …)}` an argument to op `op_sym` must have, or `None` when no sound
/// demand exists (read from the per-file table `annot::set_sealed_op_domains` installed).
/// The caller establishes that `op_sym` IS an op ([`is_ability_op`]); this only reads the
/// domain its bare name anchors.
pub(super) fn sealed_op_domain(op_sym: value::Symbol) -> Option<crate::types::Ty> {
    let full = value::symbol_name(op_sym);
    let op_last = full.rsplit('/').next().unwrap_or(&full);
    let members = super::annot::sealed_op_members(op_last)?;
    // The SAME denotation `annot::ability_type` gives the ability's name, deliberately: a
    // value a `(sig f (Shape -> …))` accepts must not be rejected by the `(area s)` inside
    // it. Records become one open `%{__id__: (:a | :b | …)}` shape, built-in kind members
    // (`:int`, `:float`, …) their own lattice points — see `annot::sealed_members_ty`.
    super::annot::sealed_members_ty(&members)
}

/// Build the per-file sealed-op occurrence-typing domains from `AbilityInfo` (ADR-190): op-name
/// → member ids, for each op declared by **exactly one** ability, that ability **sealed** (a
/// closed set, so late-bound impls can't widen it), with **no `:default`** impl (which would
/// accept any value). Installed via `annot::set_sealed_op_domains` — `AbilityInfo` sees this
/// file's abilities, which the heap registries don't during `--check`.
pub(super) fn build_sealed_op_domains(info: &AbilityInfo) -> HashMap<String, Vec<String>> {
    let mut op_count: HashMap<&String, usize> = HashMap::new();
    for ops in info.abilities.values() {
        for op in ops {
            *op_count.entry(op).or_default() += 1;
        }
    }
    let mut out = HashMap::new();
    for (ability, members) in &info.sealed {
        let Some(ops) = info.abilities.get(ability) else {
            continue;
        };
        for op in ops {
            if op_count.get(op) == Some(&1)
                && !info.defaults.contains(&(ability.clone(), op.clone()))
            {
                out.insert(op.clone(), members.clone());
            }
        }
    }
    out
}

/// The ability-name-as-a-type table for `annot` (ADR-181/186): every known ability name →
/// `Some(member ids)` if it is **sealed** (the qualified, closed member set → a finite union
/// of record shapes) or `None` if it is **open** (→ the permissive `any`). Unions the file's
/// own `register-ability`/`register-sealed` forms (expanded tree; sealed ids already
/// ns-qualified) with the runtime `*abilities*` + `*sealed*` registries
/// (imported abilities). A name absent from the result is not an ability.
pub(super) fn ability_type_table(
    heap: &Heap,
    expanded: &[Value],
) -> HashMap<String, Option<Vec<String>>> {
    // All ability names (their op names are irrelevant here — just the name set).
    let mut names: HashMap<String, Vec<String>> = HashMap::new();
    let mut ret_forms: HashMap<(String, String), Value> = HashMap::new();
    let mut op_params: HashMap<(String, String), Vec<Option<crate::types::Ty>>> = HashMap::new();
    let mut provided: HashSet<(String, String)> = HashSet::new(); // unused here; the collectors require it
    for &form in expanded {
        collect_register_ability(
            heap,
            form,
            &mut names,
            &mut ret_forms,
            &mut op_params,
            &mut provided,
        );
    }
    read_abilities_registry(
        heap,
        &mut names,
        &mut ret_forms,
        &mut op_params,
        &mut provided,
    );
    // Sealed abilities → their closed member set.
    let mut sealed: HashMap<String, Vec<String>> = HashMap::new();
    for &form in expanded {
        collect_register_sealed(heap, form, &mut sealed);
    }
    read_sealed_registry(heap, &mut sealed, None);
    // Every ability → Some(members) if sealed, else None (open). A sealed ability declared
    // without a `defability` op list still counts (fold it in).
    let mut table: HashMap<String, Option<Vec<String>>> = HashMap::new();
    for name in names.into_keys() {
        let sealed_members = sealed.get(&name).cloned();
        table.insert(name, sealed_members);
    }
    for (name, members) in sealed {
        table.entry(name).or_insert(Some(members));
    }
    table
}

/// The statically-known identity name of a call argument, or `None` if not certain.
fn arg_identity(heap: &Heap, arg: Value, ctors: &HashMap<value::Symbol, String>) -> Option<String> {
    match arg {
        Value::Int(_) | Value::BigInt(_) => Some("int".into()),
        Value::Float(_) => Some("float".into()),
        Value::Str(_) => Some("string".into()),
        Value::Keyword(_) => Some("keyword".into()),
        Value::Bool(_) => Some("bool".into()),
        Value::Map(_) => Some("map".into()),
        Value::Vector(_) => Some("vector".into()),
        // a direct constructor call `(circle …)` → the record's id
        Value::Pair(_) => {
            let items = list_items(heap, arg)?;
            match items.first() {
                Some(&Value::Sym(h)) => ctors.get(&h).cloned(),
                _ => None,
            }
        }
        // a variable, `nil`, a fn, … → not statically certain
        _ => None,
    }
}

/// Walk every call site; warn when an ability op is applied to a known-identity arg
/// with no impl and no `:default`.
#[allow(clippy::too_many_arguments)]
/// Precomputed ability facts for a file: which globals are op fns, which record
/// constructors exist, and which `[ability op id]` are covered (this file's forms +
/// the runtime registry). Shared by the syntactic post-pass and the inference hook in
/// `check_into` (via `Ctx::ability`).
pub(super) struct AbilityInfo {
    op_fns: HashMap<value::Symbol, (String, String)>,
    ctors: HashMap<value::Symbol, String>,
    impls: HashSet<(String, String, String)>,
    /// The impls themselves, for what a call of an op returns.
    impls_of: super::op_results::Impls,
    defaults: HashSet<(String, String)>,
    /// ability name → its declared op names (for the sealed-exhaustiveness check).
    abilities: HashMap<String, Vec<String>>,
    /// `(ability, op)` → its declared **return type** (the `:-> RET` tail of the op
    /// spec, parsed to a `Ty`). Populated from this file's `register-ability` forms and
    /// the runtime `*abilities*` registry, so a return declared in another module is
    /// visible here too. Drives call-site return-type inference (`op_ret_of`) and the
    /// impl-return check.
    op_ret: HashMap<(String, String), crate::types::Ty>,
    /// `(ability, op)` → its declared **parameter types**, one entry per position (the
    /// `name:T` sibling of `:-> RET`, ADR-180). `None` at a position = untyped there (the
    /// common case — `self` is untyped, and most params are bare). Drives call-site argument
    /// checking (`op_params_by_name`) and precise impl-body param binding. Same two sources as
    /// `op_ret`, so a param type declared in another module is visible here too.
    op_params: HashMap<(String, String), Vec<Option<crate::types::Ty>>>,
    /// ability name → its SEALED member id names (closed set), if declared sealed.
    sealed: HashMap<String, Vec<String>>,
    /// ability name → its REQUIRED (super-)abilities (ADR-193): any id implementing this
    /// ability must also implement each of them. Drives `check_requires`.
    requires: HashMap<String, Vec<String>>,
    /// `(ability, op)` pairs that are **provided** — the op carries a default body in its
    /// `defability` spec (ADR-185), registered as a `:default` impl. A provided op is
    /// satisfied for every id, so `check_sealed` never demands it of a sealed member.
    provided: HashSet<(String, String)>,
    /// Same-module op-name collisions: two abilities in this file declaring the same op
    /// name (the second clobbers the first's generic fn). Emitted by `check_op_collisions`.
    collisions: Vec<Finding>,
}

impl AbilityInfo {
    pub(super) fn is_empty(&self) -> bool {
        self.op_fns.is_empty()
    }
    pub(super) fn impls_of(&self) -> &super::op_results::Impls {
        &self.impls_of
    }
    /// Whether some `impl` — this file's or a loaded module's — provides `ability`'s `op`
    /// for dispatch id `id` (a `:default` does not count, as for `:sealed`).
    pub(super) fn has_impl(&self, ability: &str, op: &str, id: &str) -> bool {
        self.impls
            .contains(&(ability.to_string(), op.to_string(), id.to_string()))
    }
    /// The `(ability, op)` an op-fn global symbol denotes, if any.
    pub(super) fn op_of(&self, sym: value::Symbol) -> Option<&(String, String)> {
        self.op_fns.get(&sym)
    }
    /// The declared return type of the ability op the global symbol `sym` denotes, if
    /// any — the bridge that flows an op's `:-> RET` into call-site inference.
    pub(super) fn op_ret_of(&self, sym: value::Symbol) -> Option<&crate::types::Ty> {
        let (a, op) = self.op_fns.get(&sym)?;
        self.op_ret.get(&(a.clone(), op.clone()))
    }
    /// The declared return type of `(ability, op)`, if any — the by-name path used by
    /// the impl-return check (a `register-impl` carries the ability + op names).
    pub(super) fn op_ret_by_name(&self, ability: &str, op: &str) -> Option<&crate::types::Ty> {
        self.op_ret.get(&(ability.to_string(), op.to_string()))
    }
    /// The declared per-position parameter types of `(ability, op)` — the by-name path used
    /// by the impl-body param binding.
    pub(super) fn op_params_by_name(
        &self,
        ability: &str,
        op: &str,
    ) -> Option<&Vec<Option<crate::types::Ty>>> {
        self.op_params.get(&(ability.to_string(), op.to_string()))
    }
    /// True when neither an impl nor a `:default` covers `(ability, op, id)`.
    pub(super) fn missing(&self, ability: &str, op: &str, id: &str) -> bool {
        !self
            .defaults
            .contains(&(ability.to_string(), op.to_string()))
            && !self
                .impls
                .contains(&(ability.to_string(), op.to_string(), id.to_string()))
    }
}

/// Gather the ability facts for a file from its expanded tree + the runtime registry, with
/// the registry's sealed and `:requires` declarations restricted
/// to the abilities the file can SEE — `visible` is its require closure, the same world
/// [`JointForms::read_registries`] reads (B8). The registry is process state: checking
/// `user.blsp other.blsp` in one process left `user`'s imported module's abilities
/// registered, and `other.blsp` — with no path to that module — was told about its sealed
/// gaps. An ability's namespace is its `*ability-owner*` entry; a root-namespace ability
/// (no owner) is everyone's. `None` reads everything.
pub(super) fn build_ability_info_visible(
    heap: &Heap,
    expanded: &[Value],
    visible: Option<&HashSet<String>>,
) -> AbilityInfo {
    let DispatchDefs {
        mut op_fns,
        ambiguous,
        collisions,
        ctors,
        ..
    } = DispatchDefs::collect(heap, expanded);
    // Drop op-fn symbols two different abilities bound (a same-name clobber): their
    // attribution is uncertain, so they're excluded from the static missing-impl pass.
    for sym in &ambiguous {
        op_fns.remove(sym);
    }
    let mut impls = HashSet::new();
    let mut defaults = HashSet::new();
    for &form in expanded {
        collect_register_impls(heap, form, &mut impls, &mut defaults);
    }
    read_impls_registry(heap, &mut impls, &mut defaults);
    let mut abilities = HashMap::new();
    let mut sealed = HashMap::new();
    let mut requires: HashMap<String, Vec<String>> = HashMap::new();
    // `(ability, op)` → its `:-> RET` return-type *form* (unparsed). Filled from this
    // file's `register-ability` forms and the runtime registry, then parsed to `Ty`.
    let mut ret_forms: HashMap<(String, String), Value> = HashMap::new();
    // `(ability, op)` → its per-position parameter types (parsed eagerly, unlike `ret_forms`,
    // since `spec_param_types` already produces `Ty`s).
    let mut op_params: HashMap<(String, String), Vec<Option<crate::types::Ty>>> = HashMap::new();
    let mut provided: HashSet<(String, String)> = HashSet::new();
    for &form in expanded {
        collect_register_ability(
            heap,
            form,
            &mut abilities,
            &mut ret_forms,
            &mut op_params,
            &mut provided,
        );
        collect_register_sealed(heap, form, &mut sealed);
        collect_register_ability_requires(heap, form, &mut requires);
    }
    read_abilities_registry(
        heap,
        &mut abilities,
        &mut ret_forms,
        &mut op_params,
        &mut provided,
    );
    read_sealed_registry(heap, &mut sealed, visible);
    read_requires_registry(heap, &mut requires, visible);
    // `:derives [A]` on a record (ADR-185) registers A's impl for that id at LOAD, not at
    // check time — so expand each `derive-into` form into the impls set here: a derived id
    // implements every op of the ability. This makes a derived member satisfy the call-site
    // and `:sealed` checks (which read `impls`) without running the recipe.
    let mut derives: Vec<(String, String)> = Vec::new();
    for &form in expanded {
        collect_derive_into(heap, form, &mut derives);
    }
    for (a, id) in &derives {
        if let Some(ops) = abilities.get(a) {
            for op in ops {
                impls.insert((a.clone(), op.clone(), id.clone()));
            }
        }
    }
    let op_ret = ret_forms
        .into_iter()
        .filter_map(|(k, form)| super::annot::parse_type(heap, form).map(|ty| (k, ty)))
        .collect();
    AbilityInfo {
        op_fns,
        ctors,
        impls,
        impls_of: super::op_results::Impls::of_file(heap, expanded),
        defaults,
        abilities,
        op_ret,
        op_params,
        sealed,
        requires,
        provided,
        collisions,
    }
}

/// The `:-> RET` return-type form of an op spec `(op (params) :-> RET)`, or `None` when
/// the spec declares no return type. The arrow token is the keyword `:->` (a keyword
/// named `->`); the return type is the form that follows it.
fn spec_ret_form(heap: &Heap, spec: Value) -> Option<Value> {
    let items = list_items(heap, spec)?;
    let arrow = items
        .iter()
        .position(|&v| matches!(v, Value::Keyword(k) if crate::symbol_is!(k, "->")))?;
    items.get(arrow + 1).copied()
}

/// The per-position parameter types of an op spec `(op (p0 (p1 T1) …) …)`: `Some(ty)` for a
/// typed entry, `(name T)` once `defability` has read it, `None` for a bare symbol (or a `&`-rest marker). `None` (the
/// whole result) when the spec has no parameter list or declares no type at all — so an op
/// with all-bare params contributes nothing to argument checking. The parameter list is a
/// LIST (ADR-512).
fn spec_param_types(heap: &Heap, spec: Value) -> Option<Vec<Option<crate::types::Ty>>> {
    let items = list_items(heap, spec)?;
    let params = match *items.get(1)? {
        params @ Value::Pair(_) => list_items(heap, params)?,
        _ => return None,
    };
    let types: Vec<Option<crate::types::Ty>> = params
        .iter()
        .map(|&p| {
            // `(name T)` → parse T; a bare symbol / `&` → no type.
            list_items(heap, p)
                .and_then(|it| it.get(1).copied())
                .and_then(|t| super::annot::parse_type(heap, t))
        })
        .collect();
    // Skip an all-untyped op — nothing to check, and no need to store a vec of `None`s.
    types.iter().any(Option::is_some).then_some(types)
}

/// Same-module op-name collisions (two abilities in this file declaring the same op name).
/// One diagnostic per collision — advisory in the live image, ship-blocking under
/// `nest check` (which exits nonzero on any warning), so op names stay unique per module.
pub(super) fn check_op_collisions(info: &AbilityInfo, out: &mut Vec<Finding>) {
    out.extend(info.collisions.iter().cloned());
}

/// Collect `(…/register-ability (quote A) (quote OPS))` → ability A's op names, plus each
/// op's `:-> RET` return-type form into `rets` (keyed by `(ability, op)`).
fn collect_register_ability(
    heap: &Heap,
    form: Value,
    out: &mut HashMap<String, Vec<String>>,
    rets: &mut HashMap<(String, String), Value>,
    params: &mut HashMap<(String, String), Vec<Option<crate::types::Ty>>>,
    provided: &mut HashSet<(String, String)>,
) {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        let Some(items) = list_items(heap, form) else {
            return;
        };
        if let Some(&Value::Sym(h)) = items.first()
            && crate::symbol_is!(h, kw::REGISTER_ABILITY)
            && let (Some(a), Some(ops_form)) = (
                items
                    .get(1)
                    .and_then(|&v| unquote(heap, v))
                    .and_then(sym_name),
                items.get(2).and_then(|&v| unquote(heap, v)),
            )
        {
            let mut ops = Vec::new();
            for &spec in list_items(heap, ops_form).unwrap_or_default().iter() {
                let Some(op) = list_items(heap, spec)
                    .and_then(|it| it.first().copied())
                    .and_then(sym_name)
                else {
                    continue;
                };
                if let Some(ret) = spec_ret_form(heap, spec) {
                    rets.entry((a.clone(), op.clone())).or_insert(ret);
                }
                if let Some(ptys) = spec_param_types(heap, spec) {
                    params.entry((a.clone(), op.clone())).or_insert(ptys);
                }
                if spec_has_body(heap, spec) {
                    provided.insert((a.clone(), op.clone()));
                }
                ops.push(op);
            }
            out.insert(a, ops);
        }
        for &item in items.get(1..).unwrap_or(&[]) {
            collect_register_ability(heap, item, out, rets, params, provided);
        }
    })
}

/// Collect `(…/register-sealed (quote A) (list :id …))` → ability A's sealed member ids.
fn collect_register_sealed(heap: &Heap, form: Value, out: &mut HashMap<String, Vec<String>>) {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        let Some(items) = list_items(heap, form) else {
            return;
        };
        if let Some(&Value::Sym(h)) = items.first()
            && crate::symbol_is!(h, kw::REGISTER_SEALED)
            && let (Some(a), Some(&list_form)) = (
                items
                    .get(1)
                    .and_then(|&v| unquote(heap, v))
                    .and_then(sym_name),
                items.get(2),
            )
        {
            // the members are the args of the `(list :id …)` form
            if let Some(litems) = list_items(heap, list_form) {
                let members = litems
                    .get(1..)
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(|&m| sym_name(m))
                    .collect();
                out.insert(a, members);
            }
        }
        for &item in items.get(1..).unwrap_or(&[]) {
            collect_register_sealed(heap, item, out);
        }
    })
}

/// Collect `(…/register-ability-requires (quote A) (list (quote R) …))` → ability A's required
/// (super-)abilities (ADR-193). The required names are emitted *quoted*, so each is unquoted.
fn collect_register_ability_requires(
    heap: &Heap,
    form: Value,
    out: &mut HashMap<String, Vec<String>>,
) {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        let Some(items) = list_items(heap, form) else {
            return;
        };
        if let Some(&Value::Sym(h)) = items.first()
            && crate::symbol_is!(h, kw::REGISTER_ABILITY_REQUIRES)
            && let (Some(a), Some(&list_form)) = (
                items
                    .get(1)
                    .and_then(|&v| unquote(heap, v))
                    .and_then(sym_name),
                items.get(2),
            )
            && let Some(litems) = list_items(heap, list_form)
        {
            let reqs = litems
                .get(1..)
                .unwrap_or(&[])
                .iter()
                .filter_map(|&r| unquote(heap, r).and_then(sym_name))
                .collect();
            out.insert(a, reqs);
        }
        for &item in items.get(1..).unwrap_or(&[]) {
            collect_register_ability_requires(heap, item, out);
        }
    })
}

/// Union in the runtime `*ability-requires*` registry — name → its required abilities (bare
/// name symbols) — so a `:requires` declared in an imported module is visible here too.
fn read_requires_registry(
    heap: &Heap,
    out: &mut HashMap<String, Vec<String>>,
    visible: Option<&HashSet<String>>,
) {
    let Some(Value::Map(mid)) = obs_registry(heap, reg::ABILITY_REQUIRES) else {
        return;
    };
    for (name, reqs) in heap.map_entries(mid) {
        if !ability_is_visible(heap, name, visible) {
            continue;
        }
        if let Some(a) = sym_name(name) {
            let rs = list_items(heap, reqs)
                .unwrap_or_default()
                .iter()
                .filter_map(|&r| sym_name(r))
                .collect();
            out.entry(a).or_insert(rs);
        }
    }
}

/// Union in the runtime `*abilities*` registry — name → op specs — recording each
/// op's name and its `:-> RET` return-type form (the latter into `rets`).
fn read_abilities_registry(
    heap: &Heap,
    out: &mut HashMap<String, Vec<String>>,
    rets: &mut HashMap<(String, String), Value>,
    params: &mut HashMap<(String, String), Vec<Option<crate::types::Ty>>>,
    provided: &mut HashSet<(String, String)>,
) {
    let Some(Value::Map(mid)) = obs_registry(heap, reg::ABILITIES) else {
        return;
    };
    for (name, specs) in heap.map_entries(mid) {
        if let Some(a) = sym_name(name) {
            let mut ops = Vec::new();
            for &spec in list_items(heap, specs).unwrap_or_default().iter() {
                let Some(op) = list_items(heap, spec)
                    .and_then(|it| it.first().copied())
                    .and_then(sym_name)
                else {
                    continue;
                };
                if let Some(ret) = spec_ret_form(heap, spec) {
                    rets.entry((a.clone(), op.clone())).or_insert(ret);
                }
                if let Some(ptys) = spec_param_types(heap, spec) {
                    params.entry((a.clone(), op.clone())).or_insert(ptys);
                }
                if spec_has_body(heap, spec) {
                    provided.insert((a.clone(), op.clone()));
                }
                ops.push(op);
            }
            out.entry(a).or_insert(ops);
        }
    }
}

/// The record identities a check knows ([`record_id_names`]).
#[derive(Default)]
pub(super) struct RecordIds {
    pub(super) all: HashSet<String>,
    /// Those defined `:opaque` (ADR-1026), each with the type of its fields as written.
    pub(super) opaque: HashMap<String, Value>,
}

/// The record ids `defrecord` has registered (`*record-ids*`, the same ground truth the
/// optimizer's constructor detection uses). Needed to disambiguate a sealed member: an
/// UNQUALIFIED member that also spells a built-in kind (`ratio`, `map`, `int`, …) could be
/// either, because a **root-namespace** `(defrecord ratio …)` registers under the bare
/// `:ratio` — the very same dispatch key the built-in kind uses. The language itself
/// conflates them (a real `1/2` dispatches to that record's impl), so the type has to pick
/// the same side the runtime does, and only the registry can say which exists.
pub(super) fn record_id_names(heap: &Heap, expanded: &[Value]) -> RecordIds {
    let mut out = RecordIds::default();
    // Imported/already-loaded records: the runtime registry.
    if let Some(Value::Map(mid)) = obs_registry(heap, reg::RECORD_IDS) {
        for (id, _) in heap.map_entries(mid) {
            if let Some(name) = sym_name(id) {
                out.all.insert(name);
            }
        }
    }
    if let Some(Value::Map(mid)) = obs_registry(heap, reg::OPAQUE_IDS) {
        for (id, fields) in heap.map_entries(mid) {
            out.opaque.extend(sym_name(id).map(|id| (id, fields)));
        }
    }
    // THIS file's records, which the registry cannot know: `nest check` expands the file but
    // never evaluates it, so its `defrecord`s have not run. Same two-source union
    // `ability_type_table` needs for the same reason.
    for &form in expanded {
        collect_record_registers(heap, form, &mut out);
    }
    out
}

/// The type aliases in scope for a check of `expanded` (ADR-327): every `(type-alias …)` a
/// loaded module registered — a `(%type T)`-wrapped entry in the declared-sig store — plus
/// THIS file's, read off its expanded `(%register-type (quote name) (quote T))` forms and
/// qualified to `file_ns` as the runtime would qualify them, since a checked file has not
/// been evaluated. Same two-source union as `record_id_names`, for the same reason.
pub(super) fn type_alias_table(
    heap: &Heap,
    expanded: &[Value],
    file_ns: Option<&str>,
) -> std::collections::HashMap<String, Value> {
    let mut out = std::collections::HashMap::new();
    for (sym, form) in heap.declared_sigs_everywhere() {
        if let Some(inner) = unwrap_type_alias(heap, form) {
            out.insert(
                value::symbol_name(crate::builtins::modules::type_alias_name(sym)),
                inner,
            );
        }
    }
    for &form in expanded {
        collect_register_types(heap, form, file_ns, &mut out);
    }
    out
}

/// The `T` of a `(%type T)` alias entry, or `None` for an ordinary signature.
fn unwrap_type_alias(heap: &Heap, form: Value) -> Option<Value> {
    let items = list_items(heap, form)?;
    match items.as_slice() {
        [Value::Sym(h), inner]
            if crate::symbol_is!(*h, crate::builtins::modules::TYPE_ALIAS_MARKER) =>
        {
            Some(*inner)
        }
        _ => None,
    }
}

/// [`collect_register_types`] for a caller outside this module — the shape-budget
/// diagnostic in `check_file` reads this file's own aliases through it.
pub(super) fn collect_register_types_into(
    heap: &Heap,
    form: Value,
    file_ns: Option<&str>,
    out: &mut std::collections::HashMap<String, Value>,
) {
    collect_register_types(heap, form, file_ns, out)
}

/// Walk for `(%register-type (quote name) (quote T))` — what `type-alias` expands to —
/// through the `(do …)` wrappers a top-level macro may leave.
fn collect_register_types(
    heap: &Heap,
    form: Value,
    file_ns: Option<&str>,
    out: &mut std::collections::HashMap<String, Value>,
) {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        let Some(items) = list_items(heap, form) else {
            return;
        };
        let Some(&Value::Sym(h)) = items.first() else {
            return;
        };
        if crate::symbol_is!(h, "do") {
            for &it in &items[1..] {
                collect_register_types(heap, it, file_ns, out);
            }
            return;
        }
        if !crate::symbol_is!(h, "%register-type") || items.len() != 3 {
            return;
        }
        let (Some(Value::Sym(name)), Some(ty)) = (unquote(heap, items[1]), unquote(heap, items[2]))
        else {
            return;
        };
        let bare = value::symbol_name(name);
        let qualified = match file_ns {
            Some(ns) if !bare.contains('/') => format!("{ns}/{bare}"),
            _ => bare,
        };
        out.insert(qualified, ty);
    })
}

/// Walk for `(%record-register :ns/name (quote name))` — what `defrecord` expands to. The id
/// is a BARE keyword here, unlike `%register-sealed`'s quoted ability name, so it is read
/// directly rather than through `unquote`.
fn collect_record_registers(heap: &Heap, form: Value, out: &mut RecordIds) {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        let Some(items) = list_items(heap, form) else {
            return;
        };
        if let Some(&Value::Sym(h)) = items.first()
            && crate::symbol_is!(h, "%record-register")
            && let Some(name) = items.get(1).copied().and_then(sym_name)
        {
            // This file's word is the later one: it may have changed which kind a loaded
            // record of the same name is.
            match items.get(3).and_then(|&fields| unquote(heap, fields)) {
                Some(fields) => out.opaque.insert(name.clone(), fields),
                None => out.opaque.remove(&name),
            };
            out.all.insert(name);
        }
        for &item in items.get(1..).unwrap_or(&[]) {
            collect_record_registers(heap, item, out);
        }
    })
}

/// Union in the runtime `*sealed*` registry — name → member id keywords.
fn read_sealed_registry(
    heap: &Heap,
    out: &mut HashMap<String, Vec<String>>,
    visible: Option<&HashSet<String>>,
) {
    let Some(Value::Map(mid)) = obs_registry(heap, reg::SEALED) else {
        return;
    };
    for (name, members) in heap.map_entries(mid) {
        if !ability_is_visible(heap, name, visible) {
            continue;
        }
        if let Some(a) = sym_name(name) {
            let ids = list_items(heap, members)
                .unwrap_or_default()
                .iter()
                .filter_map(|&m| sym_name(m))
                .collect();
            out.entry(a).or_insert(ids);
        }
    }
}

/// Sealed-ability exhaustiveness: every sealed member must have a *direct* impl of every
/// declared **required** op (a `:default` doesn't count — sealing means each member is
/// handled explicitly). A **provided** op (one with a default body, ADR-185) is satisfied
/// by its default for every member, so it is skipped. One warning per missing
/// (ability, op, member).
/// Super-ability conformance (ADR-193): if ability `A` declares `:requires [R …]`, every id
/// that implements `A` must also implement each `R` (every op of `R`, directly or via a
/// `:default`/provided op). Advisory, like `check_sealed` — a declared conformance contract,
/// not a gate. An unknown required ability (not in the registry) is skipped (no false
/// positive). The implementor set is `A`'s sealed members plus any id with a direct `A` impl.
pub(super) fn check_requires(info: &AbilityInfo, out: &mut Vec<Finding>) {
    // Ability order is the report order, so it is sorted, not hash order (B8).
    let mut requires: Vec<(&String, &Vec<String>)> = info.requires.iter().collect();
    requires.sort();
    for (ability, reqs) in requires {
        // Ids that implement `ability`: its sealed members (the intended set) + any id with a
        // direct impl of one of its ops.
        let mut implementors: std::collections::BTreeSet<&String> =
            std::collections::BTreeSet::new();
        if let Some(members) = info.sealed.get(ability) {
            implementors.extend(members);
        }
        for (a, _op, id) in &info.impls {
            if a == ability {
                implementors.insert(id);
            }
        }
        for req in reqs {
            let Some(req_ops) = info.abilities.get(req) else {
                continue; // required ability unknown here — can't check, no false positive
            };
            for id in &implementors {
                for op in req_ops {
                    // A provided op is satisfied by its default; a `:default` impl covers any id.
                    if info.provided.contains(&(req.clone(), op.clone()))
                        || info.defaults.contains(&(req.clone(), op.clone()))
                        || info
                            .impls
                            .contains(&(req.clone(), op.clone(), (*id).clone()))
                    {
                        continue;
                    }
                    out.push(Finding::new(
                        Lint::Conformance,
                        None,
                        format!(
                            "ability {} requires {}: :{} implements {} but has no impl of `{}` for {}",
                            ability, req, id, ability, op, req
                        ),
                    ));
                }
            }
        }
    }
}

pub(super) fn check_sealed(info: &AbilityInfo, out: &mut Vec<Finding>) {
    let mut sealed: Vec<(&String, &Vec<String>)> = info.sealed.iter().collect();
    sealed.sort(); // report order, not hash order (B8)
    for (ability, members) in sealed {
        let Some(ops) = info.abilities.get(ability) else {
            continue;
        };
        for op in ops {
            if info.provided.contains(&(ability.clone(), op.clone())) {
                continue;
            }
            for member in members {
                if !info
                    .impls
                    .contains(&(ability.clone(), op.clone(), member.clone()))
                {
                    out.push(Finding::new(
                        Lint::Conformance,
                        None,
                        format!(
                            "sealed ability {}: no impl of `{}` for :{}",
                            ability, op, member
                        ),
                    ));
                }
            }
        }
    }
}

/// The nominal id name of a record `Ty` — its `:__id__` field's `keyword_lit` singleton
/// — or `None` if `ty` isn't a record shape with a single known identity.
pub(super) fn ty_record_id(ty: &crate::types::Ty) -> Option<String> {
    let fields = ty.record_fields()?;
    let (id_ty, _) = fields.get(&value::intern("__id__"))?;
    let lits = id_ty.as_lit()?;
    let mut it = lits.iter();
    let only = it.next()?;
    if it.next().is_none() {
        Some(value::symbol_name(*only))
    } else {
        None
    }
}

/// The syntactic dispatch-coverage pass: warn on a call whose dispatch identity is known
/// from *syntax alone* — every relevant argument a literal or a direct `defrecord`
/// constructor call — and that nothing covers: an ability op with no impl for its first
/// argument's identity, or an op of several with no impl (and no `:default`) for
/// its argument tuple (ADR-179). The inference hooks in `check_into` complement it for
/// record-typed *variables*.
///
/// Scope-aware: a `let`/`fn` binder named like an op or a generic shadows it, so
/// `(let (area …) (area (circle 1)))` calls the local. Every evaluated position is
/// walked — vector literals and lists whose head is not a symbol included.
pub(super) fn check_dispatch_calls(
    heap: &Heap,
    expanded: &[Value],
    abilities: &AbilityInfo,
    joint: &JointDispatch,
    out: &mut Vec<Finding>,
) {
    if abilities.is_empty() && joint.is_empty() {
        return;
    }
    let facts = DispatchFacts { abilities, joint };
    for &form in expanded {
        facts.walk(heap, form, &HashSet::new(), out);
    }
}

struct DispatchFacts<'a> {
    abilities: &'a AbilityInfo,
    joint: &'a JointDispatch,
}

impl DispatchFacts<'_> {
    fn walk(
        &self,
        heap: &Heap,
        form: Value,
        locals: &HashSet<value::Symbol>,
        out: &mut Vec<Finding>,
    ) {
        crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
            if let Value::Vector(id) = form {
                for item in heap.vector(id).to_vec() {
                    self.walk(heap, item, locals, out);
                }
                return;
            }
            let Some(items) = list_items(heap, form) else {
                return;
            };
            if let Some(&Value::Sym(head)) = items.first() {
                if crate::symbol_is!(head, kw::QUOTE) || crate::symbol_is!(head, kw::QUASIQUOTE) {
                    return;
                }
                if super::walk::is_fn_head(head) {
                    let mut inner = locals.clone();
                    inner.extend(fn_binders(heap, &items));
                    for &item in &items[1..] {
                        self.walk(heap, item, &inner, out);
                    }
                    return;
                }
                if crate::symbol_is!(head, kw::LET) || crate::symbol_is!(head, kw::LETREC) {
                    self.walk_let(
                        heap,
                        &items,
                        crate::symbol_is!(head, kw::LETREC),
                        locals,
                        out,
                    );
                    return;
                }
                if !locals.contains(&head) {
                    self.check_call(heap, form, head, &items, out);
                }
            }
            for &item in &items {
                self.walk(heap, item, locals, out);
            }
        })
    }

    /// A `let`'s binders scope over the RHSs after them and the body; a `letrec`'s over
    /// every RHS too.
    fn walk_let(
        &self,
        heap: &Heap,
        items: &[Value],
        recursive: bool,
        locals: &HashSet<value::Symbol>,
        out: &mut Vec<Finding>,
    ) {
        let bindings = items
            .get(1)
            .and_then(|&b| super::walk::bindings(heap, b))
            .unwrap_or_default();
        let mut inner = locals.clone();
        if recursive {
            for pair in bindings.chunks(2) {
                super::properties::collect_pattern_names(heap, pair[0], &mut inner);
            }
        }
        for pair in bindings.chunks(2) {
            if let Some(&rhs) = pair.get(1) {
                self.walk(heap, rhs, &inner, out);
            }
            super::properties::collect_pattern_names(heap, pair[0], &mut inner);
        }
        for &item in items.get(2..).unwrap_or(&[]) {
            self.walk(heap, item, &inner, out);
        }
    }

    fn check_call(
        &self,
        heap: &Heap,
        form: Value,
        head: value::Symbol,
        items: &[Value],
        out: &mut Vec<Finding>,
    ) {
        if let Some((ability, op)) = self.abilities.op_of(head)
            && let Some(&arg) = items.get(1)
            && let Some(id) = arg_identity(heap, arg, &self.abilities.ctors)
            && self.abilities.missing(ability, op, &id)
        {
            out.push(Finding::new(
                Lint::TypeMismatch,
                heap.form_pos_only(form),
                format!("ability {ability}: no impl of `{op}` for :{id}"),
            ));
        }
        if let Some((ability, op)) = self.joint.ops.get(&head)
            && let Some(args) = self.joint.dispatched_args(ability, items)
        {
            // Only a call whose every dispatched argument has a certain identity is judged —
            // one unknown one (a variable, a call result) leaves the key unknown.
            let key: Option<Vec<String>> = args
                .iter()
                .map(|&arg| arg_identity(heap, arg, &self.joint.ctors))
                .collect();
            if let Some(key) = key
                && self.joint.missing(op, &key)
            {
                out.push(Finding::new(
                    Lint::TypeMismatch,
                    heap.form_pos_only(form),
                    joint_missing_warning(ability, op, &key),
                ));
            }
        }
    }
}

/// Every name a `(fn …)` form binds — each clause's parameters, for a multi-clause one.
fn fn_binders(heap: &Heap, items: &[Value]) -> HashSet<value::Symbol> {
    let mut binders = HashSet::new();
    for arm in super::walk::fn_arms(heap, items) {
        super::properties::collect_pattern_names(heap, arm.params, &mut binders);
    }
    binders
}

/// The file's definitions dispatch coverage reads, collected in one walk: ability op
/// functions (`def sym → (ability, op)`), those that dispatch on several arguments, and
/// record constructors (`def sym → id`). Recurses — a `def` can nest inside a macro's `do`.
///
/// `ambiguous` records an op-fn symbol two DIFFERENT abilities bind (two abilities in one
/// module declaring the same op name, so the later `defn` clobbers the earlier's generic
/// function): its attribution is uncertain, so it is dropped from the static missing-impl
/// pass, and `collisions` carries the diagnostic.
#[derive(Default)]
struct DispatchDefs {
    op_fns: HashMap<value::Symbol, (String, String)>,
    ambiguous: HashSet<value::Symbol>,
    collisions: Vec<Finding>,
    joint_ops: HashMap<value::Symbol, (String, String)>,
    ctors: HashMap<value::Symbol, String>,
}

impl DispatchDefs {
    fn collect(heap: &Heap, expanded: &[Value]) -> Self {
        let mut defs = DispatchDefs::default();
        for &form in expanded {
            defs.collect_in(heap, form);
        }
        defs
    }

    fn collect_in(&mut self, heap: &Heap, form: Value) {
        crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
            let Some(items) = list_items(heap, form) else {
                return;
            };
            if let Some(&Value::Sym(head)) = items.first() {
                if crate::symbol_is!(head, kw::QUOTE) || crate::symbol_is!(head, kw::QUASIQUOTE) {
                    return;
                }
                if crate::symbol_is!(head, kw::DEF)
                    && let (Some(&Value::Sym(name)), Some(&rhs)) = (items.get(1), items.get(2))
                {
                    self.record_def(heap, form, name, rhs);
                }
            }
            for &item in &items {
                self.collect_in(heap, item);
            }
        })
    }

    fn record_def(&mut self, heap: &Heap, form: Value, name: value::Symbol, rhs: Value) {
        let Some(body) = fn_last_body(heap, rhs) else {
            return;
        };
        if let Some(key) = find_op_key(heap, body) {
            match self.op_fns.get(&name) {
                // A second, DIFFERENT ability binds the same op-fn symbol in this module:
                // op names must be unique per module (a different module's same-named op
                // binds a distinct `<module>/op` global and is fine).
                Some(previous) if *previous != key => {
                    self.ambiguous.insert(name);
                    self.collisions.push(Finding::new(
                        Lint::Conformance,
                        heap.form_pos_only(form),
                        format!(
                            "ability {}: op `{}` is already declared by ability {} in this \
                             module — op names must be unique per module (rename one)",
                            key.0, key.1, previous.0
                        ),
                    ));
                }
                _ => {
                    self.op_fns.insert(name, key);
                }
            }
        }
        if let Some(joint) = find_joint_op(heap, body) {
            self.joint_ops.insert(name, joint);
        }
        if let Some(id) = record_ctor_id(heap, body) {
            self.ctors.insert(name, id);
        }
    }
}

/// The inference hook: at an ability op call on a *variable* whose inferred type is a
/// record, warn when no impl covers that record's identity. Called from `check_into`
/// (which has the local + global type context), complementing the syntactic pass.
pub(super) fn check_ability_call_inferred(
    info: &AbilityInfo,
    head: value::Symbol,
    arg_ty: &crate::types::Ty,
    pos: Option<Pos>,
    out: &mut Vec<Finding>,
) {
    let Some((a, op)) = info.op_of(head) else {
        return;
    };
    if let Some(id) = ty_record_id(arg_ty)
        && info.missing(a, op, &id)
    {
        out.push(Finding::new(
            Lint::TypeMismatch,
            pos,
            format!("ability {}: no impl of `{}` for :{}", a, op, id),
        ));
    }
}

// ---- abilities that dispatch on several arguments, at call sites (ADR-1022) ----------
//
// `check_dispatch_calls` warns on a direct call to such an op when EVERY argument it
// dispatches on has a statically-known identity — a literal or a direct `defrecord`
// constructor call — and no impl, mirror or `:default` covers the vector of them. Sound like
// the one-argument check: an op is recognised only by the exact def symbol whose body looks
// its impl up with `(%pair-impl-for '[A op] …)`, and one unknown argument defers.

/// How an ability with a `:dispatch` clause chooses an impl.
#[derive(Clone, Default)]
struct JointClause {
    /// The argument positions whose identities make the key, in order.
    positions: Vec<usize>,
    /// Does an impl for `[a b]` answer for `[b a]` too (`:mirror`)?
    mirrored: bool,
}

/// The facts of a file's jointly-dispatching abilities: which globals are their ops, which
/// record constructors exist, and which identity vectors each op covers (this file's
/// `%register-impl` forms and the runtime `*impls*` registry).
pub(super) struct JointDispatch {
    /// op-fn global symbol → its `(ability, op)`.
    ops: HashMap<value::Symbol, (String, String)>,
    /// record constructor symbol → its `:module/name` id-name (`(circle …)` → circle's id).
    ctors: HashMap<value::Symbol, String>,
    /// op name → the identity vectors it has an impl for, mirrors included.
    impls: HashMap<String, HashSet<Vec<String>>>,
    /// op names with a `:default` impl.
    defaults: HashSet<String>,
    /// ability name → its `:dispatch` clause.
    clauses: HashMap<String, JointClause>,
    /// id-names that are genuine `defrecord` identities (this file's ctors + the runtime
    /// `*record-ids*` registry). Lets the operator-sugar check tell a record operand from a
    /// plain number, so `(+ 1 2)` is never checked but `(+ (usd 1) 2.5)` is.
    record_ids: HashSet<String>,
    /// op name → its declared `:-> RET`. The prelude's own ops (`compare-to`) are called by
    /// every file and declared by none, so they are read here from the registry by name.
    rets: HashMap<String, crate::types::Ty>,
}

impl JointDispatch {
    fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// The type op `name`'s impls COVER at dispatch position `position` — the union of the
    /// nominal shape of every identity with an impl there. `any` when it has a `:default`
    /// (any value may dispatch); `never` when no impl exists at all (every call would raise
    /// `no-impl`, so no value is in its domain).
    ///
    /// This is a parameter type read off the registry rather than declared: what `+` accepts
    /// beyond numbers is exactly what `Add` has impls for.
    pub(super) fn domain_ty(&self, name: &str, position: usize) -> crate::types::Ty {
        if self.defaults.contains(name) {
            return crate::types::Ty::ANY;
        }
        let ids: Vec<String> = self
            .impls
            .get(name)
            .map(|keys| {
                let mut ids: Vec<String> = keys
                    .iter()
                    .filter_map(|key| key.get(position).cloned())
                    .collect();
                ids.sort();
                ids.dedup();
                ids
            })
            .unwrap_or_default();
        if ids.is_empty() {
            return crate::types::Ty::NEVER;
        }
        super::annot::sealed_members_ty(&ids).unwrap_or(crate::types::Ty::ANY)
    }

    /// The declared return type of the op a global symbol denotes: one this file declares, or
    /// one of the prelude's, whose ops are root globals of exactly their own name.
    pub(super) fn ret_of(&self, sym: value::Symbol) -> Option<&crate::types::Ty> {
        match self.ops.get(&sym) {
            Some((_, op)) => self.rets.get(op),
            None => self.rets.get(value::symbol_name_ref(sym)),
        }
    }

    /// The `(ability, op)` a global symbol denotes, when the op dispatches on several arguments.
    pub(super) fn op_of(&self, sym: value::Symbol) -> Option<&(String, String)> {
        self.ops.get(&sym)
    }

    /// The argument positions `ability` dispatches on, when it has a `:dispatch` clause.
    pub(super) fn positions_of(&self, ability: &str) -> Option<&[usize]> {
        self.clauses
            .get(ability)
            .map(|clause| clause.positions.as_slice())
    }

    /// The arguments of a call `items` to an op of `ability` that choose its impl, or `None`
    /// when the call does not pass them all.
    fn dispatched_args(&self, ability: &str, items: &[Value]) -> Option<Vec<Value>> {
        self.positions_of(ability)?
            .iter()
            .map(|position| items.get(position + 1).copied())
            .collect()
    }

    /// True when neither an impl nor a `:default` covers `op` for the identity vector `key`.
    fn missing(&self, op: &str, key: &[String]) -> bool {
        !self.defaults.contains(op) && !self.impls.get(op).is_some_and(|keys| keys.contains(key))
    }
}

/// The diagnostic for a call no impl covers.
fn joint_missing_warning(ability: &str, op: &str, key: &[String]) -> String {
    format!(
        "ability {ability}: no impl of `{op}` for {}",
        spelled_key(key)
    )
}

/// `[:int :shop/usd]`, as an `impl`'s key is written.
pub(super) fn spelled_key(key: &[String]) -> String {
    let ids: Vec<String> = key.iter().map(|id| format!(":{id}")).collect();
    format!("[{}]", ids.join(" "))
}

/// Search `form` for a jointly-dispatching op's lookup → `(ability, op)`: `defability` emits
/// `(%pair-impl-for (quote [A op]) key mirror)`. The counterpart of [`find_op_key`].
fn find_joint_op(heap: &Heap, form: Value) -> Option<(String, String)> {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        let items = list_items(heap, form)?;
        if let Some(&Value::Sym(head)) = items.first()
            && crate::symbol_is!(head, kw::PAIR_IMPL_FOR)
            && let Some([ability, op]) =
                key_ids(heap, items.get(1).and_then(|&v| unquote(heap, v))).as_deref()
        {
            return Some((ability.clone(), op.clone()));
        }
        items.iter().find_map(|&item| find_joint_op(heap, item))
    })
}

/// A vector of symbols/keywords → their names, or `None` for anything else.
fn key_ids(heap: &Heap, key: Option<Value>) -> Option<Vec<String>> {
    let Some(Value::Vector(vector)) = key else {
        return None;
    };
    heap.vector(vector).iter().map(|&id| sym_name(id)).collect()
}

/// What this file's forms say about joint dispatch: `(%register-impl 'A 'op [id …] …)` and
/// `(%register-ability-dispatch 'A [position …] mirror)`.
fn collect_joint_forms(heap: &Heap, form: Value, found: &mut JointForms) {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
        let Some(items) = list_items(heap, form) else {
            return;
        };
        let quoted = |index: usize| {
            items
                .get(index)
                .and_then(|&v| unquote(heap, v))
                .and_then(sym_name)
        };
        if let Some(&Value::Sym(head)) = items.first() {
            if crate::symbol_is!(head, kw::REGISTER_IMPL)
                && let (Some(ability), Some(op)) = (quoted(1), quoted(2))
            {
                found.note_impl(heap, ability, op, items.get(3).copied());
            }
            if crate::symbol_is!(head, kw::REGISTER_ABILITY_DISPATCH)
                && let Some(ability) = quoted(1)
                && let Some(clause) =
                    joint_clause(heap, items.get(2).copied(), items.get(3).copied())
            {
                found.clauses.insert(ability, clause);
            }
        }
        for &item in items.get(1..).unwrap_or(&[]) {
            collect_joint_forms(heap, item, found);
        }
    })
}

/// A `:dispatch` clause as its registration carries it: the positions, and the mirror.
fn joint_clause(
    heap: &Heap,
    positions: Option<Value>,
    mirror: Option<Value>,
) -> Option<JointClause> {
    let Some(Value::Vector(vector)) = positions else {
        return None;
    };
    let positions = heap
        .vector(vector)
        .iter()
        .map(|&position| match position {
            Value::Int(position) => usize::try_from(position).ok(),
            _ => None,
        })
        .collect::<Option<Vec<usize>>>()?;
    Some(JointClause {
        positions,
        mirrored: matches!(mirror, Some(Value::Keyword(_))),
    })
}

#[derive(Default)]
struct JointForms {
    impls: HashMap<(String, String), HashSet<Vec<String>>>,
    defaults: HashSet<String>,
    clauses: HashMap<String, JointClause>,
}

impl JointForms {
    fn note_impl(&mut self, heap: &Heap, ability: String, op: String, key: Option<Value>) {
        match key {
            Some(Value::Keyword(id)) if crate::symbol_is!(id, "default") => {
                self.defaults.insert(op);
            }
            key => {
                if let Some(ids) = key_ids(heap, key) {
                    self.impls.entry((ability, op)).or_default().insert(ids);
                }
            }
        }
    }

    /// Union in the runtime registries, so an impl reachable through a required module (not a
    /// form in this file) counts — restricted to what the file being checked can SEE (B8).
    /// They are process state: an impl a module registers stays after that module's load, so
    /// read whole, the domain of `<` — `number` plus every record `Comparable` has an impl
    /// for — would depend on which files were checked earlier. `visible` is the file's
    /// require closure (its own namespaces, what it requires, transitively through std); an
    /// impl registered by a namespace outside it is for a value the file cannot construct.
    /// `None` reads everything (a bare fragment, the registry-only fallback).
    ///
    /// Provenance is `*impl-from*` (`[ability op key] → registering ns`). The prelude and a
    /// root file register from no namespace and are visible to everyone; a key with no
    /// provenance at all is kept — unknown is the sound direction here, since this filter can
    /// only narrow a domain.
    fn read_registries(&mut self, heap: &Heap, visible: Option<&HashSet<String>>) {
        if let Some(Value::Map(declared)) = obs_registry(heap, reg::ABILITY_DISPATCH) {
            for (ability, clause) in heap.map_entries(declared) {
                let Value::Vector(parts) = clause else {
                    continue;
                };
                let parts = heap.vector(parts);
                if let (Some(ability), Some(clause)) = (
                    sym_name(ability),
                    joint_clause(heap, parts.first().copied(), parts.get(1).copied()),
                ) {
                    self.clauses.entry(ability).or_insert(clause);
                }
            }
        }
        let mut hidden: HashSet<(String, String, Vec<String>)> = HashSet::new();
        if let Some(visible) = visible
            && let Some(Value::Map(provenance)) = obs_registry(heap, reg::IMPL_FROM)
        {
            for (slot, namespace) in heap.map_entries(provenance) {
                let Value::Vector(parts) = slot else { continue };
                let parts = heap.vector(parts);
                if let (Some(ability), Some(op), Some(ids), Some(namespace)) = (
                    parts.first().copied().and_then(sym_name),
                    parts.get(1).copied().and_then(sym_name),
                    key_ids(heap, parts.get(2).copied()),
                    sym_name(namespace),
                ) && !visible.contains(&namespace)
                {
                    hidden.insert((ability, op, ids));
                }
            }
        }
        let Some(Value::Map(registry)) = obs_registry(heap, reg::IMPLS) else {
            return;
        };
        for (op_key, by_id) in heap.map_entries(registry) {
            let Some([ability, op]) =
                key_ids(heap, Some(op_key)).and_then(|names| <[String; 2]>::try_from(names).ok())
            else {
                continue;
            };
            let Value::Map(by_id) = by_id else { continue };
            for (key, _) in heap.map_entries(by_id) {
                let unseen = key_ids(heap, Some(key))
                    .is_some_and(|ids| hidden.contains(&(ability.clone(), op.clone(), ids)));
                if !unseen {
                    self.note_impl(heap, ability.clone(), op.clone(), Some(key));
                }
            }
        }
    }
}

/// Gather the joint-dispatch facts for a file from its expanded tree + the runtime registry.
/// `visible`: the namespaces whose registry entries the file can see (its require
/// closure) — see [`JointForms::read_registries`]; `None` reads the whole registry.
pub(super) fn build_joint_dispatch(
    heap: &Heap,
    expanded: &[Value],
    visible: Option<&HashSet<String>>,
) -> JointDispatch {
    let DispatchDefs {
        joint_ops, ctors, ..
    } = DispatchDefs::collect(heap, expanded);
    let mut found = JointForms::default();
    for &form in expanded {
        collect_joint_forms(heap, form, &mut found);
    }
    found.read_registries(heap, visible);
    let JointForms {
        impls: by_ability,
        defaults,
        clauses,
    } = found;
    let mut impls: HashMap<String, HashSet<Vec<String>>> = HashMap::new();
    for ((ability, op), keys) in by_ability {
        let mirrored = clauses.get(&ability).is_some_and(|clause| clause.mirrored);
        let covered = impls.entry(op).or_default();
        for key in keys {
            if mirrored && let [first, second] = key.as_slice() {
                covered.insert(vec![second.clone(), first.clone()]);
            }
            covered.insert(key);
        }
    }
    let mut specs = HashMap::new();
    let mut ret_forms = HashMap::new();
    let (mut params, mut provided) = (HashMap::new(), HashSet::new());
    for &form in expanded {
        collect_register_ability(
            heap,
            form,
            &mut specs,
            &mut ret_forms,
            &mut params,
            &mut provided,
        );
    }
    read_abilities_registry(heap, &mut specs, &mut ret_forms, &mut params, &mut provided);
    let rets = ret_forms
        .into_iter()
        .filter(|((ability, _), _)| clauses.contains_key(ability))
        .filter_map(|((_, op), form)| super::annot::parse_type(heap, form).map(|ty| (op, ty)))
        .collect();
    // Record ids: this file's own ctors' ids, plus the runtime `*record-ids*` registry.
    let mut record_ids: HashSet<String> = ctors.values().cloned().collect();
    read_record_ids_registry(heap, &mut record_ids);
    JointDispatch {
        ops: joint_ops,
        ctors,
        impls,
        defaults,
        clauses,
        record_ids,
        rets,
    }
}

/// Union in the runtime `*record-ids*` registry — id-keyword → record name (ADR-182) — so a
/// record type loaded from another module is known here too. Only the ids (keys) are needed.
fn read_record_ids_registry(heap: &Heap, out: &mut HashSet<String>) {
    let Some(Value::Map(mid)) = obs_registry(heap, reg::RECORD_IDS) else {
        return;
    };
    for (id, _name) in heap.map_entries(mid) {
        if let Some(id) = sym_name(id) {
            out.insert(id);
        }
    }
}

/// The op an arithmetic/comparison operator routes to on a record operand (ADR-179):
/// `+`/`-`/`*`/`/` → `num-*`, and `<`/`<=`/`>`/`>=` → `compare-to` (the antisymmetric mirror
/// makes the direction irrelevant). `None` for a non-operator head.
fn operator_op(head: value::Symbol) -> Option<&'static str> {
    Some(if crate::symbol_is!(head, "+") {
        "num/add"
    } else if crate::symbol_is!(head, "-") {
        "num/sub"
    } else if crate::symbol_is!(head, "*") {
        "num/mul"
    } else if crate::symbol_is!(head, "/") {
        "num/div"
    } else if crate::symbol_is!(head, "<")
        || crate::symbol_is!(head, "<=")
        || crate::symbol_is!(head, ">")
        || crate::symbol_is!(head, ">=")
    {
        "compare-to"
    } else {
        return None;
    })
}

/// Operator-sugar coverage (ADR-179): a 2-arg `(+ a b)` / `(< a b)` etc. routes to an ability's op
/// when a record is an operand. Warn when both operand identities are known, at
/// least one is a record (so pure `(+ 1 2)` is never touched), and the routed op has
/// no impl for the pair. Only the 2-arg form — a variadic fold's intermediate type is unknown.
pub(super) fn check_operator_sugar(
    heap: &Heap,
    head: value::Symbol,
    items: &[Value],
    info: &JointDispatch,
    ctx: &super::ctx::Ctx,
    pos: Option<Pos>,
    out: &mut Vec<Finding>,
) {
    if info.record_ids.is_empty() {
        return;
    }
    let args = items.get(1..).unwrap_or(&[]);
    // `(sort xs)` compares the items with each other. With one item it compares nothing, so a
    // missing `compare-to` waits for the first list of two.
    if crate::symbol_is!(head, "sort") && args.len() == 1 {
        let item = super::infer::expr_ty(heap, args[0], ctx)
            .and_then(|items| items.elem_ty_union())
            .and_then(|item| ty_record_id(&item));
        if let Some(id) = item.filter(|id| info.record_ids.contains(id)) {
            let key = vec![id.clone(), id];
            if info.missing("compare-to", &key) {
                out.push(Finding::new(
                    Lint::TypeMismatch,
                    pos,
                    format!(
                        "sort: no impl of `compare-to` for {} — implement `Comparable`, or \
                         pass the order: `(sort xs less?)`, `(seq/sort-by xs f)`",
                        spelled_key(&key)
                    ),
                ));
            }
        }
        return;
    }
    let Some(op) = operator_op(head) else {
        return;
    };
    if args.len() != 2 {
        return;
    }
    let (Some(a), Some(b)) = (
        joint_arg_identity(heap, args[0], info, ctx),
        joint_arg_identity(heap, args[1], info, ctx),
    ) else {
        return;
    };
    // Only when a record is actually involved — else the kernel handles it (no `num-*` method
    // exists for `[int int]`, and warning there would be nonsense).
    if !info.record_ids.contains(&a) && !info.record_ids.contains(&b) {
        return;
    }
    let tuple = vec![a, b];
    if info.missing(op, &tuple) {
        out.push(Finding::new(
            Lint::TypeMismatch,
            pos,
            format!(
                "{}: no impl of `{}` for {}",
                value::symbol_name(head),
                op,
                spelled_key(&tuple)
            ),
        ));
    }
}

/// An argument's dispatch identity for a call to a jointly-dispatching op: syntactic (a literal or a direct
/// `defrecord` ctor call) first, else the record id of its *inferred* type (a record-typed
/// variable). `None` when neither is certain — the tuple then stays unknown and the call is
/// not judged (sound: no false positive on an unknown operand).
pub(super) fn joint_arg_identity(
    heap: &Heap,
    arg: Value,
    info: &JointDispatch,
    ctx: &super::ctx::Ctx,
) -> Option<String> {
    if let Some(id) = arg_identity(heap, arg, &info.ctors) {
        return Some(id);
    }
    let ty = super::infer::expr_ty(heap, arg, ctx)?;
    ty_record_id(&ty)
}

/// The inference hook: at a call to such an op at least one of whose dispatched args is a *symbol*
/// (so the syntactic pass deferred — a symbol never resolves syntactically), resolve every
/// arg's identity syntactically-or-by-inferred-record-type and warn when the full tuple has no
/// impl and no `:default`. Complements `check_dispatch_calls`; the symbol gate prevents a
/// double warning (a call the syntactic pass could fully resolve has no symbol arg).
pub(super) fn check_joint_call_inferred(
    heap: &Heap,
    head: value::Symbol,
    items: &[Value],
    info: &JointDispatch,
    ctx: &super::ctx::Ctx,
    pos: Option<Pos>,
    out: &mut Vec<Finding>,
) {
    let Some((ability, op)) = info.ops.get(&head) else {
        return;
    };
    let Some(args) = info.dispatched_args(ability, items) else {
        return;
    };
    if !args.iter().any(|a| matches!(a, Value::Sym(_))) {
        return;
    }
    let tuple: Option<Vec<String>> = args
        .iter()
        .map(|&a| joint_arg_identity(heap, a, info, ctx))
        .collect();
    if let Some(tuple) = tuple
        && info.missing(op, &tuple)
    {
        out.push(Finding::new(
            Lint::TypeMismatch,
            pos,
            joint_missing_warning(ability, op, &tuple),
        ));
    }
}

/// The domains of the **operator sugar** over the arithmetic abilities, derived from what
/// the registry covers (ADR-299): `+ - * /` accept a number or any record with an impl of
/// `num/add`/`num/sub`/`num/mul`/`num/div` (either position); `< <= > >=` a number or any
/// record `compare-to` has an impl for. With no such record loaded, an operator's domain is
/// exactly `number` — the `number | map` the natives declare was the widest reading of the
/// same fact, and it read as noise (`(or map number)`) in every inferred signature.
pub(super) fn operator_domains(info: &JointDispatch) -> HashMap<value::Symbol, crate::types::Ty> {
    let mut out = HashMap::new();
    let mut arithmetic = crate::types::Ty::NUMBER;
    for op in ["num/add", "num/sub", "num/mul", "num/div"] {
        for position in 0..2 {
            arithmetic = arithmetic.union(info.domain_ty(op, position));
        }
    }
    for op in ["+", "-", "*", "/"] {
        out.insert(value::intern(op), arithmetic.clone());
    }
    let mut ordered = crate::types::Ty::NUMBER;
    for position in 0..2 {
        ordered = ordered.union(info.domain_ty("compare-to", position));
    }
    for op in ["<", "<=", ">", ">=", "%max", "%min", "math/max", "math/min"] {
        out.insert(value::intern(op), ordered.clone());
    }
    out
}

/// Is the registry's ability `name` in the file's world? Its namespace is its
/// `*ability-owner*` entry (`defability`'s defining namespace, ADR-172); an ability with no
/// owner was declared at the root and is visible everywhere, and `None` for `visible`
/// reads the whole registry.
/// Did `namespace` declare the ability `name`? Abilities are registered by their bare name,
/// not as globals, so an `(:use m :only [Ability])` entry is found here or nowhere.
pub(super) fn ability_declared_by(heap: &Heap, name: value::Symbol, namespace: &str) -> bool {
    let Some(Value::Map(owners)) = obs_registry(heap, "*ability-owner*") else {
        return false;
    };
    heap.map_get(owners, Value::Sym(name))
        .and_then(sym_name)
        .as_deref()
        == Some(namespace)
}

fn ability_is_visible(heap: &Heap, name: Value, visible: Option<&HashSet<String>>) -> bool {
    let Some(visible) = visible else {
        return true;
    };
    let Some(Value::Map(owners)) = obs_registry(heap, "*ability-owner*") else {
        return true;
    };
    match heap.map_get(owners, name).and_then(sym_name) {
        Some(namespace) => visible.contains(&namespace),
        None => true,
    }
}
