//! `(sig name (params… -> ret))` type annotations — the parser from a Brood
//! type-expression *form* to a [`Ty`]/[`Sig`], plus the recogniser that pulls a
//! declaration out of a top-level form. See `docs/type-annotations.md`.
//!
//! Slice 1 is **checker-facing only**: a declared `Sig` is read by the checker as
//! an authoritative signature source (ahead of primitive / curated / inferred).
//! The `sig` form is a runtime no-op (a prelude macro expanding to `nil`), so the
//! scan runs over the *un-expanded* forms. Nothing here
//! enforces the declaration at run time yet; that is slice 2 (the strong arrow).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use crate::core::heap::Heap;
use crate::core::value::{self, Symbol, Tag, Value};
use crate::types::{Sig, Ty};

use super::ctx::{SigTerm, SigWithVars};
use super::walk::list_items;

thread_local! {
    /// Per-file table: an ability's name → its type resolution (ADR-181/186). `Some(members)`
    /// for a **sealed** ability — the closed, ns-qualified member id set that becomes the
    /// finite union of member record shapes; `None` for an **open** ability — no closed set,
    /// so it resolves to the permissive `any` (its safety is enforced at op call sites, not
    /// at the type). A name *absent* from the table isn't an ability at all. Populated at the
    /// start of each `check_file` (`protocol::ability_type_table`), cleared per file. Lets
    /// [`parse_type`] resolve any ability name in type position (`(sig f (Shape -> float))`,
    /// `:-> Shape`, `(sig g (Display -> string))`).
    static ABILITY_TYPES: RefCell<HashMap<String, Option<Vec<String>>>> =
        RefCell::new(HashMap::new());

    /// op-name (last `/` segment) → its sealed ability's member ids — the occurrence-typing
    /// domain (ADR-190). Only ops declared by exactly one ability, that ability SEALED and
    /// `:default`-free, so a `(area s)` use derives `s : Shape` soundly. Built per file from
    /// `AbilityInfo` (which sees this file's abilities, unlike the heap registries under
    /// `--check`) and installed by `set_sealed_op_domains`.
    static SEALED_OP_DOMAINS: RefCell<HashMap<String, Vec<String>>> =
        RefCell::new(HashMap::new());

    /// The record ids `defrecord` has registered (`protocol::record_id_names`). Consulted
    /// only to disambiguate an UNQUALIFIED sealed member that also spells a built-in kind —
    /// see [`sealed_members_ty`]. Populated and cleared with the tables above.
    static RECORD_IDS: RefCell<std::collections::HashSet<String>> =
        RefCell::new(std::collections::HashSet::new());

    /// Those of [`RECORD_IDS`] defined `:opaque` (ADR-1026), each with its fields' type.
    static OPAQUE_IDS: RefCell<std::collections::HashMap<String, Value>> =
        RefCell::new(std::collections::HashMap::new());
}

/// Install this file's registered-record-id sets (call with the ability-type table): every
/// record's, and the opaque ones'.
pub(super) fn set_record_ids(ids: super::protocol::RecordIds) {
    RECORD_IDS.with(|m| *m.borrow_mut() = ids.all);
    OPAQUE_IDS.with(|m| *m.borrow_mut() = ids.opaque);
}

/// Whether the record of identity `id` is opaque.
pub(super) fn is_opaque_id(id: &str) -> bool {
    OPAQUE_IDS.with(|m| m.borrow().contains_key(id))
}

/// The opaque record whose updater is called `name` (`account-with`, qualified or not).
pub(super) fn opaque_updated_by(name: &str) -> Option<String> {
    let record = name.strip_suffix("-with")?;
    OPAQUE_IDS.with(|m| {
        let ids = m.borrow();
        if record.contains('/') {
            return ids.contains_key(record).then(|| record.to_string());
        }
        ids.keys()
            .find(|id| id.rsplit('/').next() == Some(record))
            .cloned()
    })
}

/// Said after a mismatch whose value is an opaque record: the type's name alone does not tell
/// why a value with fields has none to read.
pub(super) fn opaque_note(ty: &Ty) -> &'static str {
    if !ty.is_never() && ty.is_subtype(&Ty::of(Tag::Opaque)) {
        " — an opaque record: only its own module reads its fields, through its accessors"
    } else {
        ""
    }
}

/// What `(%opaque-open x id)` answers: a map of the fields the record declares.
pub(super) fn opaque_fields_ty(heap: &Heap, id: &str) -> Option<Ty> {
    let fields = OPAQUE_IDS.with(|m| m.borrow().get(id).copied())?;
    parse_type(heap, fields)
}

thread_local! {
    /// THIS file's records' declared field types, by record id — read by [`record_ty`]
    /// ahead of the heap, because the file is checked before it is loaded, so its own
    /// constructors' sigs are not on the heap yet. Populated from the `%register-sig`
    /// forms `defrecord` expands to (`check_file`), cleared per file with the tables above.
    static RECORD_FIELD_TYPES: RefCell<HashMap<String, BTreeMap<Symbol, (Ty, bool)>>> =
        RefCell::new(HashMap::new());
}

thread_local! {
    /// The type aliases in scope — `(type-alias name T)`, ADR-327 — by QUALIFIED name, the
    /// raw type-expression each denotes. Loaded modules' from the heap's declared-sig
    /// store, this file's from its expanded `%register-type` forms
    /// (`protocol::type_alias_table`), since a checked file has not been evaluated.
    /// Populated and cleared per file with the tables above.
    static TYPE_ALIASES: RefCell<HashMap<String, Value>> = RefCell::new(HashMap::new());
    /// The namespace of the file being checked — a bare alias name resolves there first,
    /// so a module's own `(type-alias pane …)` is the `pane` its sigs mean even when another
    /// loaded module declared one too.
    static ALIAS_FILE_NS: RefCell<Option<String>> = const { RefCell::new(None) };
    /// The file's imports: the rooted names of its `(:use …)` modules, and its
    /// `(:alias mod :as short)` prefixes — a bare alias name resolves to a `:use`d
    /// module's before the loaded-module-wide unique-suffix rule, and `short/name`
    /// reaches `mod/name`. What a reader of the header expects (ADR-327 follow-up).
    static ALIAS_IMPORTS: RefCell<super::ImportScope> = RefCell::new(super::ImportScope::default());
    /// The aliases currently being expanded, one entry per level — a recursive alias
    /// (`(type-alias tree (or nil (record :v int :l tree :r tree)))`) would otherwise expand
    /// forever. The checker has no recursive types, so a name met on its own path is
    /// UNROLLED: it expands [`RECURSIVE_UNROLL`] more times and then reads as `any`, the
    /// gradual unknown. Sound at every depth (`any` is a superset of what the name
    /// denotes), and one level of unrolling is what types the field reads a tree walk
    /// actually writes — `(:v (:l t))` is `nil | int`, where it was `any`.
    static ALIASES_EXPANDING: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// What each expanded alias LOOKS like, back to the name it was written as — so a
    /// diagnostic can say `declared return type model` rather than print the forty-field
    /// record `model` stands for. Keyed by the expansion's display string (a `Ty` has no
    /// identity beyond its shape); filled as aliases resolve, cleared with the table.
    static ALIAS_DISPLAY: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

/// How many times a recursive alias re-expands inside its own expansion before the
/// occurrence reads as `any` (see [`ALIASES_EXPANDING`]). One: the outer expansion holds
/// one unrolled copy, whose own self-references are the unknown. Bounded so a shape with
/// `k` self-references costs `k` copies, not `k^n`.
const RECURSIVE_UNROLL: usize = 1;

/// How deep a chain of DISTINCT aliases (`(type-alias p1 p2)`, `(type-alias p2 p3)`, …) may expand
/// before the rest of it reads as `any` — sound, since `any` is a superset of whatever the
/// tail denotes. Each link is a Rust frame pair ([`alias_ty`] → [`parse_type`]), so an
/// unbounded chain overflows the stack and aborts the checker outside any `catch_unwind`.
/// No written type nests this deep; the recursion also grows its stack
/// on the heap past a red zone, so a chain under the bound is never the overflow either.
const MAX_ALIAS_CHAIN: usize = 256;

/// How to SHOW a type in a diagnostic: the alias it was declared through, when one in
/// scope expands to exactly this shape (the `model` a `sig` named, not its record), else
/// the type's own rendering. Only a shape an alias produced during THIS check is known —
/// the map is filled as sigs resolve — which is the right scope: a type the author never
/// spelled by that name is not presented as if they had.
pub(crate) fn display_ty(ty: &Ty) -> String {
    let shown = ty.to_string();
    ALIAS_DISPLAY.with(|m| m.borrow().get(&shown).cloned().unwrap_or(shown))
}

/// Run `f` with EVERY per-file table above empty — no aliases, records, abilities or
/// sealed domains in scope — and the tables restored after. The reading a type form gets in
/// a process that has not loaded the module declaring those names: what an image-carried
/// signature (ADR-370) must parse to identically, at write time and at read time, so the
/// footer never carries a form whose meaning depends on which modules a check happens to
/// have loaded.
pub(super) fn without_tables<R>(f: impl FnOnce() -> R) -> R {
    let ability = ABILITY_TYPES.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let sealed = SEALED_OP_DOMAINS.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let records = RECORD_IDS.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let opaque = OPAQUE_IDS.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let fields = RECORD_FIELD_TYPES.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let aliases = TYPE_ALIASES.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let ns = ALIAS_FILE_NS.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let imports = ALIAS_IMPORTS.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let display = ALIAS_DISPLAY.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let out = f();
    ABILITY_TYPES.with(|t| *t.borrow_mut() = ability);
    SEALED_OP_DOMAINS.with(|t| *t.borrow_mut() = sealed);
    RECORD_IDS.with(|t| *t.borrow_mut() = records);
    OPAQUE_IDS.with(|t| *t.borrow_mut() = opaque);
    RECORD_FIELD_TYPES.with(|t| *t.borrow_mut() = fields);
    TYPE_ALIASES.with(|t| *t.borrow_mut() = aliases);
    ALIAS_FILE_NS.with(|t| *t.borrow_mut() = ns);
    ALIAS_IMPORTS.with(|t| *t.borrow_mut() = imports);
    ALIAS_DISPLAY.with(|t| *t.borrow_mut() = display);
    out
}

thread_local! {
    /// The qualified names whose DECLARED signatures are being parsed, innermost last —
    /// see [`in_declaring_scope`].
    static DECLARING: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Run `f` — a parse of `sym`'s heap-declared signature — with bare alias names resolving
/// in `sym`'s own module first. `vt`'s `(sig line (row any -> …))` means `vt/row` from
/// every file that calls `vt/line`; read from the caller's namespace instead, a second
/// loaded `row` (`editor/section`'s) made it ambiguous (KI-187).
pub(super) fn in_declaring_scope<R>(sym: Symbol, f: impl FnOnce() -> R) -> R {
    DECLARING.with(|d| d.borrow_mut().push(value::symbol_name(sym)));
    // A signature's `?A` is its own, also when it is read for a name in an alias's body.
    ALIAS_FRAMES.with(|frames| frames.borrow_mut().push(AliasFrame::default()));
    let out = f();
    ALIAS_FRAMES.with(|frames| frames.borrow_mut().pop());
    DECLARING.with(|d| {
        d.borrow_mut().pop();
    });
    out
}

/// Install the type-alias table for this file (see [`TYPE_ALIASES`]).
pub(super) fn set_type_aliases(
    map: HashMap<String, Value>,
    file_ns: Option<String>,
    imports: super::ImportScope,
) {
    TYPE_ALIASES.with(|m| *m.borrow_mut() = map);
    ALIAS_FILE_NS.with(|n| *n.borrow_mut() = file_ns);
    ALIAS_IMPORTS.with(|i| *i.borrow_mut() = imports);
    ALIAS_DISPLAY.with(|m| m.borrow_mut().clear());
}

/// The type an alias `name` denotes, or `None` when no alias is in scope by that name.
/// Resolution, nearest first: the file's own namespace (`ns/name` — a module's own alias
/// is the one its sigs mean); the spelling itself (already qualified); through an
/// `(:alias mod :as short)` prefix (`short/name` is `mod/name`); the ONE `(:use …)`d module
/// declaring it; then the ONE alias in scope whose qualified name ends in `/name`. Two
/// candidates at any step decline, as a record name's `record_id_for` does, so an
/// ambiguous bare name is reported as unknown rather than silently picking a module.
fn alias_ty(heap: &Heap, name: &str) -> Option<Ty> {
    let (qualified, form) = find_alias(heap, name)?;
    // A generic alias is a type only once it is applied: `(tree int)`.
    if generic_alias(heap, form).is_some() {
        return None;
    }
    expand_alias(heap, name, qualified, form, AliasFrame::default())
}

/// The alias `name` denotes and its body, resolved in [`alias_ty`]'s order.
fn find_alias(heap: &Heap, name: &str) -> Option<(String, Value)> {
    let found = TYPE_ALIASES.with(|m| {
        let aliases = m.borrow();
        // Inside an alias's own body, a bare name means what it meant where the alias was
        // DECLARED: `vt`'s `(type-alias terminal (record … :grid (vector row)))` names `vt/row`
        // whichever file is being checked. Resolved from the checked file instead, the
        // name fell to the unique-suffix rule, and a second loaded module declaring a
        // `row` (`editor/section`) made it ambiguous — `any` — so what a file inferred
        // depended on which modules the check had loaded before it (KI-187).
        // A loaded module's `(sig …)` is the same case one level out ([`in_declaring_scope`]).
        let declaring = ALIASES_EXPANDING
            .with(|v| v.borrow().last().cloned())
            .or_else(|| DECLARING.with(|d| d.borrow().last().cloned()))
            .and_then(|q| q.rsplit_once('/').map(|(ns, _)| format!("{ns}/{name}")));
        if let Some(form) = declaring.as_ref().and_then(|id| aliases.get(id)) {
            return Some((declaring.clone().unwrap_or_default(), *form));
        }
        let own = ALIAS_FILE_NS.with(|n| n.borrow().as_ref().map(|ns| format!("{ns}/{name}")));
        if let Some(form) = own.as_ref().and_then(|own| aliases.get(own)) {
            return Some((own.clone().unwrap_or_default(), *form));
        }
        if let Some(form) = aliases.get(name) {
            return Some((name.to_string(), *form));
        }
        let imported = ALIAS_IMPORTS.with(|i| {
            let imports = i.borrow();
            if let Some((short, bare)) = name.rsplit_once('/') {
                let mut hits = imports
                    .aliases
                    .iter()
                    .filter(|(prefix, _)| prefix == short)
                    .map(|(_, module)| format!("{module}/{bare}"))
                    .filter(|id| aliases.contains_key(id));
                let first = hits.next();
                return if hits.next().is_some() { None } else { first };
            }
            let mut hits = imports
                .used
                .iter()
                .map(|module| format!("{module}/{name}"))
                .filter(|id| aliases.contains_key(id));
            let first = hits.next();
            if hits.next().is_some() { None } else { first }
        });
        // From here the answer is what a search found, which another module's `type-alias` can
        // change.
        super::deps::obs_type_search(heap, name);
        if let Some(id) = imported {
            let form = *aliases.get(&id)?;
            return Some((id, form));
        }
        let suffix = format!("/{name}");
        let mut hits = aliases.iter().filter(|(id, _)| id.ends_with(&suffix));
        let first = hits.next().map(|(id, form)| (id.clone(), *form))?;
        if hits.next().is_some() {
            return None;
        }
        Some(first)
    })?;
    super::deps::obs_type_alias(heap, &found.0);
    Some(found)
}

/// What a generic alias's body is read with: its parameters and the types they stand for.
/// Empty for a plain alias, whose body has none.
#[derive(Default)]
struct AliasFrame {
    alias: String,
    params: Vec<Symbol>,
    args: Vec<Ty>,
    /// The application is the outermost expansion, so the same one inside it is the
    /// recursive reference.
    binds_self: bool,
}

thread_local! {
    /// The [`AliasFrame`] of each alias body being read, innermost last. A `?A` in a body is
    /// its own alias's parameter, never an outer one's.
    static ALIAS_FRAMES: RefCell<Vec<AliasFrame>> = const { RefCell::new(Vec::new()) };
}

/// The name and the body of a written `(type-alias name T)` or `(type-alias (name ?A) T)`.
pub(super) fn alias_decl_parts(heap: &Heap, form: Value) -> Option<(String, Value)> {
    let items = list_items(heap, form)?;
    let [Value::Sym(head), named, body] = items.as_slice() else {
        return None;
    };
    if !crate::symbol_is!(*head, "type-alias") {
        return None;
    }
    let name = match named {
        Value::Pair(_) => *list_items(heap, *named)?.first()?,
        name => *name,
    };
    match name {
        Value::Sym(name) => Some((value::symbol_name(name), *body)),
        _ => None,
    }
}

/// A generic alias's parameters and body — `(type-alias (tree ?A) T)` is stored as
/// `(%forall (?A) T)` — or `None` for a plain alias.
pub(super) fn generic_alias(heap: &Heap, form: Value) -> Option<(Vec<Symbol>, Value)> {
    let items = list_items(heap, form)?;
    let [Value::Sym(head), params, body] = items.as_slice() else {
        return None;
    };
    if !crate::symbol_is!(*head, crate::builtins::modules::GENERIC_ALIAS_MARKER) {
        return None;
    }
    let params = list_items(heap, *params)?
        .into_iter()
        .filter_map(|param| match param {
            Value::Sym(name) => Some(name),
            _ => None,
        })
        .collect();
    Some((params, *body))
}

/// `(name T …)`, a generic alias applied to types — `None` when `name` is no generic alias, or
/// takes another number of them.
fn applied_alias_ty(heap: &Heap, name: &str, args: &[Value]) -> Option<Ty> {
    let (qualified, form) = find_alias(heap, name)?;
    let (params, body) = generic_alias(heap, form)?;
    if params.len() != args.len() {
        return None;
    }
    let args: Vec<Ty> = args
        .iter()
        .map(|&arg| parse_type(heap, arg))
        .collect::<Option<_>>()?;
    let is_self = ALIAS_FRAMES.with(|frames| {
        frames
            .borrow()
            .first()
            .is_some_and(|frame| frame.binds_self && frame.alias == qualified && frame.args == args)
    });
    if is_self {
        return Some(Ty::rec_ref());
    }
    if super::sigs::logging_view() {
        super::sigs::note_view(super::sigs::ViewRead::TypeName {
            name: name.into(),
            scope: reading_scope().map(String::into_boxed_str),
            found: super::sigs::fingerprint(&generic_alias_ty(heap, name)),
        });
    }
    let frame = AliasFrame {
        alias: qualified.clone(),
        params,
        args,
        binds_self: nothing_expanding() && !form_mentions_rec(heap, body),
    };
    expand_alias(heap, name, qualified, body, frame)
}

/// The generic alias `name` with a type of its own for each parameter: what tells two aliases
/// of one name apart, where [`named_type`] has no type for either.
fn generic_alias_ty(heap: &Heap, name: &str) -> Option<Ty> {
    let (qualified, form) = find_alias(heap, name)?;
    let (params, body) = generic_alias(heap, form)?;
    let args = params.iter().map(|param| Ty::keyword_lit(*param)).collect();
    let frame = AliasFrame {
        alias: qualified.clone(),
        params,
        args,
        binds_self: false,
    };
    expand_alias(heap, name, qualified, body, frame)
}

/// The declaration being read, whose module a bare name is looked up in first.
fn reading_scope() -> Option<String> {
    ALIASES_EXPANDING
        .with(|v| v.borrow().last().cloned())
        .or_else(|| DECLARING.with(|d| d.borrow().last().cloned()))
}

/// Is no alias being expanded and no `(rec X …)` being read?
fn nothing_expanding() -> bool {
    ALIASES_EXPANDING.with(|v| v.borrow().is_empty()) && REC_BOUND.with(|b| b.borrow().is_empty())
}

/// The type `?A` stands for in the alias body being read; `None` outside one.
fn alias_parameter(name: Symbol) -> Option<Ty> {
    ALIAS_FRAMES.with(|frames| {
        let frames = frames.borrow();
        let frame = frames.last()?;
        let at = frame.params.iter().position(|param| *param == name)?;
        frame.args.get(at).cloned()
    })
}

/// The type of `form`, the body of the alias `qualified` (written `name`), read with `frame`.
fn expand_alias(
    heap: &Heap,
    name: &str,
    qualified: String,
    form: Value,
    frame: AliasFrame,
) -> Option<Ty> {
    let depth = ALIASES_EXPANDING.with(|v| v.borrow().iter().filter(|q| **q == qualified).count());
    if depth > RECURSIVE_UNROLL {
        return Some(Ty::ANY);
    }
    if ALIASES_EXPANDING.with(|v| v.borrow().len()) >= MAX_ALIAS_CHAIN {
        crate::types::limits::met(crate::types::limits::Limit::AliasChain);
        return Some(Ty::ANY);
    }
    // A SELF-REFERENTIAL alias becomes a real μ type (C14): bind its own name the way
    // `(rec X …)` binds `X`, so the self-reference inside the body parses as the recursive
    // reference and the whole is `Ty::mu` of it. Without this the alias merely UNROLLED
    // `RECURSIVE_UNROLL` times and read `any` below that, so `(type-alias tree (or nil (record
    // :v int :l tree :r tree)))` caught a bad `:v` at depth 0 and 1 and missed it at depth
    // 2 — sound (a wider type accepts more) and incomplete, where the explicit `(rec …)`
    // spelling of the same shape checked every depth.
    //
    // Two conditions, and both are about the ONE binder this lattice has: `Ty` carries a
    // single `mu` flag and a boolean `rec_ref`, not de Bruijn indices, so a reference
    // inside two binders cannot say which one it means. So bind only at the OUTERMOST
    // expansion (nothing else holding a binder), and only when the body has no `(rec …)`
    // of its own. Anything nested keeps the old unrolling, which is sound. This is exactly
    // the "nested self-reference across binders stays out" the item reserved.
    let applied = !frame.params.is_empty();
    let bind_self = if applied {
        frame.binds_self
    } else {
        nothing_expanding() && !form_mentions_rec(heap, form)
    };
    // The body writes the self-reference however the author spelled it — bare (`tree`)
    // inside a module whose alias is stored as `m/tree` — so bind both spellings.
    let bound: Vec<Symbol> = if bind_self && !applied {
        let bare = name.rsplit('/').next().unwrap_or(name);
        let mut syms = vec![value::intern(name)];
        if bare != name {
            syms.push(value::intern(bare));
        }
        syms
    } else {
        Vec::new()
    };
    REC_BOUND.with(|b| b.borrow_mut().extend(bound.iter().copied()));
    ALIASES_EXPANDING.with(|v| v.borrow_mut().push(qualified));
    ALIAS_FRAMES.with(|frames| frames.borrow_mut().push(frame));
    let ty = crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || parse_type(heap, form));
    let frame = ALIAS_FRAMES.with(|frames| frames.borrow_mut().pop());
    ALIASES_EXPANDING.with(|v| {
        v.borrow_mut().pop();
    });
    REC_BOUND.with(|b| {
        let mut b = b.borrow_mut();
        let keep = b.len() - bound.len();
        b.truncate(keep);
    });
    // `Ty::mu` normalises itself away when the body holds no reference, so a
    // non-recursive alias is untouched by this.
    //
    // …and the μ must be CONTRACTIVE — see [`mu_if_contractive`], which both this and the
    // explicit `(rec X …)` go through.
    let ty = ty.map(|t| if bind_self { mu_if_contractive(t) } else { t });
    if let Some(t) = &ty {
        // remembered under the name as WRITTEN (`model`, not `bedit/model/model`): that is
        // the spelling the reader of the diagnostic has in front of them
        ALIAS_DISPLAY.with(|m| {
            m.borrow_mut().entry(t.to_string()).or_insert_with(|| {
                let args = frame.map(|frame| frame.args).unwrap_or_default();
                if args.is_empty() {
                    return name.to_string();
                }
                let args: Vec<String> = args.iter().map(Ty::to_source_or_display).collect();
                format!("({name} {})", args.join(" "))
            });
        });
    }
    ty
}

/// `μ body`, when that is a type at all — else `any`.
///
/// A μ is only meaningful when it is **contractive**: the recursive reference must occur
/// GUARDED, under a constructor, never as a bare alternative of the body itself. Three
/// writable shapes are not, and each denotes nothing:
///
/// ```text
/// (rec X X)                                μX.X          — the reference alone
/// (type-alias loop loop)                      μX.X
/// (type-alias a (or b)) (type-alias b (or a))    μX.X          — a one-member `or` IS its member
/// (rec X (or nil X))                       μX.(nil | X)  — an unguarded alternative
/// ```
///
/// Each diverges the moment a relation unrolls it: substituting the body for the reference
/// reproduces a bare reference, forever. A call site took the checker to a **stack
/// overflow** — `(sig f ((rec X (or nil X)) -> int))` with one caller was enough, which is
/// a crash any sig could reach since ADR-349 shipped `(rec …)`. So the test is on the
/// body's top-level terms, and `any` — the type with no content — is the answer for one
/// that fails it. `μX.(nil | {v: int, l: X, r: X})` passes: its reference is inside the
/// record, where a value must be consumed to reach it.
fn mu_if_contractive(body: Ty) -> Ty {
    if body.terms_vec().iter().any(|term| term.is_rec_ref()) {
        return Ty::ANY;
    }
    Ty::mu(body)
}

/// Does this type-expression contain a `(rec …)` form anywhere? A syntactic scan, used to
/// keep [`alias_ty`]'s self-binding away from a body that already carries a binder of its
/// own — with one `mu` flag and a boolean `rec_ref` per [`Ty`], two nested binders cannot
/// be told apart (C14).
fn form_mentions_rec(heap: &Heap, form: Value) -> bool {
    match form {
        Value::Pair(_) => match list_items(heap, form) {
            Some(items) => {
                matches!(items.first(), Some(&Value::Sym(h)) if crate::symbol_is!(h, "rec"))
                    || items.iter().any(|&it| form_mentions_rec(heap, it))
            }
            None => false,
        },
        _ => false,
    }
}

/// Install this file's records' declared field types (see [`RECORD_FIELD_TYPES`]).
pub(super) fn set_record_field_types(map: HashMap<String, BTreeMap<Symbol, (Ty, bool)>>) {
    RECORD_FIELD_TYPES.with(|m| *m.borrow_mut() = map);
}

/// Install this file's ability-type table (call before parsing sigs). Overwrites any prior
/// file's table.
pub(super) fn set_ability_types(map: HashMap<String, Option<Vec<String>>>) {
    ABILITY_TYPES.with(|m| *m.borrow_mut() = map);
}

/// Drop the ability-type table — per-file hygiene, mirroring [`super::sigs::clear_sig_memo`].
pub(super) fn clear_ability_types() {
    ABILITY_TYPES.with(|m| m.borrow_mut().clear());
    RECORD_IDS.with(|m| m.borrow_mut().clear());
    OPAQUE_IDS.with(|m| m.borrow_mut().clear());
    RECORD_FIELD_TYPES.with(|m| m.borrow_mut().clear());
    // Per-file too: left installed, the previous file's sealed ops answered for a
    // fragment `(check 'form)` in which no such ability was in scope.
    SEALED_OP_DOMAINS.with(|m| m.borrow_mut().clear());
}

/// Install this file's sealed-op occurrence-typing domains (ADR-190). Overwrites the prior
/// file's (an empty map when nothing is eligible, so nothing leaks across files).
pub(super) fn set_sealed_op_domains(map: HashMap<String, Vec<String>>) {
    SEALED_OP_DOMAINS.with(|m| *m.borrow_mut() = map);
}

/// The member ids of the sealed ability an op-name anchors, if it is an eligible occurrence-
/// typing op (see `set_sealed_op_domains`), else `None`.
pub(super) fn sealed_op_members(op_name: &str) -> Option<Vec<String>> {
    let found = SEALED_OP_DOMAINS.with(|m| m.borrow().get(op_name).cloned());
    if super::sigs::logging_view() {
        super::sigs::note_view(super::sigs::ViewRead::SealedOp {
            op: op_name.into(),
            found: super::sigs::fingerprint(&found),
        });
    }
    found
}

/// An ability `name` as a **type**. A **sealed** ability → the union of its members' record
/// shapes, each a `(record :__id__ :<member>)` (the nominal identity a `defrecord` value
/// carries); the `:__id__`-only shape is intentionally minimal — records are open, so a real
/// `(circle 2)` with extra fields is still a subtype, and the singleton `:__id__` is exactly
/// what nominal dispatch keys on. An **open** ability → `any`: it has no closed member set
/// and impls (incl. `:default`) may cover any value, so no argument can be soundly rejected
/// on the type — but naming it keeps the rest of a `sig` alive (its return, its other
/// params) instead of dropping the whole declaration. `None` when `name` isn't an ability.
fn ability_type(name: &str) -> Option<Ty> {
    // A **qualified** spelling names the same ability: the registry (`*abilities*`) is
    // keyed by the bare CamelCase name (ADR-255), one flat namespace — `(:use shapes)`
    // does not create a second `Shape`. So `shapes/Shape` in a `sig` resolves through
    // its last segment, which is the only part that identifies anything. The module
    // half cannot be *verified* for the same reason it is not needed: nothing records
    // which module declared an ability. Before this, a qualified spelling read as an
    // unknown type — silently widening the annotated position to `any` until ADR-259
    // started reporting it.
    let bare = name.rsplit('/').next().unwrap_or(name);
    ABILITY_TYPES.with(|m| {
        match m.borrow().get(bare)? {
            // Open ability: permissive — the type checks nothing, but the sig survives.
            None => Some(Ty::ANY),
            // Sealed ability: the finite union its member set denotes.
            // A sealed ability with no members is degenerate → permissive, not NEVER.
            Some(members) => Some(sealed_members_ty(members).unwrap_or(Ty::ANY)),
        }
    })
}

/// The type a **sealed** ability's member set denotes (ADR-181) — shared by the
/// ability-name-as-a-type resolution above and the occurrence-typing domain
/// (`protocol::sealed_op_domain`), which must agree or a value accepted by a `sig` is
/// rejected at the op call inside it.
///
/// Members come in two kinds, because `impl` dispatches on both:
///
/// - A **record** member is ns-qualified (`shapes/circle` — `%ability-id-kw` qualifies a bare
///   record symbol with the current ns) and denotes the open record shape whose `:__id__` is
///   that keyword. All of them collapse into ONE shape whose `:__id__` is the union of their
///   literals: `%{__id__: (:c | :r | …)}`. That is *equal as a set of values* to
///   `⋃ₘ %{__id__: :m}` precisely because each member shape is an OPEN record constraining
///   only `:__id__` — so the union is exactly "maps whose `:__id__` ∈ members". We build the
///   single shape directly rather than `Ty::union`-ing the member shapes, because `Ty::union`
///   widens a differing `fields` map away (a sound over-approximation → `map`, but it drops
///   the member set). Field-wise-merging arbitrary records in `Ty::union` would be UNSOUND (it
///   invents cross terms), so that stays as-is; only *this* union, where the shapes differ
///   solely in `:__id__`, collapses soundly to a lit-union field. The preserved `:__id__` lit
///   set is what drives both a precise non-member rejection and sealed-`match` exhaustiveness
///   (ADR-187 part 2).
/// - A **built-in kind** member (`(impl Numeric :int …)` — the numeric tower, `:string`,
///   `:vector`, …) is not a record at all, so it denotes its own lattice point via
///   [`base_ty`]. An int is an int; it is not a map carrying `:__id__ :int`.
///
/// A seal may **mix** the two. The record half then degrades to `map` in the union, because
/// `Ty::union` widens a differing `fields` map away — sound (it only ever accepts more), and
/// the alternative, field-wise-merging arbitrary records, would be unsound. So a mixed seal
/// trades `:__id__` precision for coverage; a purely-record seal (the common case) keeps it.
///
/// Treating every member as a record shape was the defect: sealing over kinds produced a
/// domain that **rejected its own members**. `(defability Sizey :sealed [:int :float] …)` with
/// both impls present warned that `(use-it 42)` "expects `{__id__: :float | :int, ...}`, got
/// 42" — a `nest check` false positive on a program that runs correctly. It read as working
/// because the two paths that *do* only need the id set were unaffected: the exhaustiveness
/// gate, and rejecting a non-member. Only passing a real member exposed it. Nothing in-tree is
/// kind-sealed, which is why ADR-181's own false-positive audit came back clean.
pub(super) fn sealed_members_ty(members: &[String]) -> Option<Ty> {
    let found = sealed_members_ty_unlogged(members);
    if super::sigs::logging_view() {
        super::sigs::note_view(super::sigs::ViewRead::SealedMembers {
            members: members.into(),
            found: super::sigs::fingerprint(&found),
        });
    }
    found
}

/// [`sealed_members_ty`]'s work, which reads the record ids in the file's view.
fn sealed_members_ty_unlogged(members: &[String]) -> Option<Ty> {
    let mut record_ids: Option<Ty> = None;
    let mut opaque_ids: Option<Ty> = None;
    let mut kind_ty: Option<Ty> = None;
    for member in members {
        // A member is a built-in kind when it is unqualified, `base_ty` knows the spelling,
        // and **no registered record claims that id**. The last clause is not paranoia: a
        // record declared at ROOT namespace registers under its bare name, so
        // `(defrecord ratio …)` outside any `defmodule` owns the id `:ratio` — the identical
        // dispatch key the built-in ratio kind uses. The language conflates them (a real
        // `1/2` reaches that record's impl), so the registry is the only thing that can say
        // which one a seal meant, and a record that exists wins. With the registry
        // unreadable we fall through to the kind, which is right for every member that is
        // one and wrong only for the root-namespace collision that made the id ambiguous.
        let is_kind = !member.contains('/')
            && !RECORD_IDS.with(|m| m.borrow().contains(member))
            && base_ty(member).is_some();
        match if is_kind { base_ty(member) } else { None } {
            Some(t) => {
                kind_ty = Some(match kind_ty {
                    Some(acc) => acc.union(t),
                    None => t,
                })
            }
            None => {
                let lit = Ty::keyword_lit(value::intern(member));
                let ids = if is_opaque_id(member) {
                    &mut opaque_ids
                } else {
                    &mut record_ids
                };
                *ids = Some(match ids.take() {
                    Some(acc) => acc.union(lit),
                    None => lit,
                });
            }
        }
    }
    let records = record_ids.map(|id| {
        let mut fields = BTreeMap::new();
        fields.insert(value::intern("__id__"), (id, true));
        // **Open** (ADR-264): a real `(circle 2)` carries `:radius` as well as `:__id__`, so a
        // shape that pinned the id and nothing else would, closed, describe no record at all.
        Ty::record_of_open(fields)
    });
    [records, opaque_ids.map(Ty::opaque_of), kind_ty]
        .into_iter()
        .flatten()
        .reduce(Ty::union)
}

/// A **record** name as a type: `(sig area (circle -> float))`, `:-> circle`.
///
/// A record is the language's nominal type, and `defrecord` already emits one in its own
/// constructor sig (`(any any -> (record :__id__ :ns/pt …))`) — but the *name* could not be
/// written in a type position, so the natural spelling warned "unknown type `pt`" about a
/// type the checker held in `*record-ids*` all along. Sealed abilities have resolved this way
/// since ADR-181; a record is the more obvious case.
///
/// The shape is the nominal `:__id__` singleton and nothing else, **open** — the same
/// denotation `ability_type` gives a sealed member, and for the same reason: a real
/// `(pt 1 2)` carries `:x`/`:y` beside `:__id__`, and `(assoc (pt 1 2) :z 3)` is still a
/// `pt`, so pinning the fields would describe no value anyone passes.
///
/// A **qualified** spelling (`shapes/circle`) hits the registry directly. A **bare** one is
/// how you name a record inside its own module, and is accepted only when exactly one
/// registered record ends in that segment: two modules may each define `pt`, and choosing
/// between them would produce a *wrong* type where declining produces a missing one. Sound,
/// not complete — the ADR-181 discipline.
pub(super) fn record_ty(heap: &Heap, name: &str) -> Option<Ty> {
    let id = record_id_for(name)?;
    // An opaque record's fields are its module's (ADR-1026): the name says which it is only.
    if is_opaque_id(&id) {
        return Some(Ty::opaque_of(Ty::keyword_lit(value::intern(&id))));
    }
    // The record's DECLARED field types travel with the name. `defrecord` puts them on the
    // constructor's sig (`(sig pt (int int -> (record :__id__ :pt :x int …)))`); resolving
    // `(sig f (pt -> …))` to the bare `:__id__` shape would lose every one at the parameter
    // (`(get dt :hour 0)` on a `datetime` would read `any`). The shape stays OPEN for the reason given
    // above (`(assoc (pt 1 2) :z 3)` is still a `pt`); only the declared keys are typed. An
    // undeclared field is a `?var` on the constructor, which parses as `any` — the same
    // reading the open rest gives it, so nothing is narrowed that was not declared.
    let declared = RECORD_FIELD_TYPES
        .with(|m| m.borrow().get(&id).cloned())
        .or_else(|| {
            super::sigs::declared_heap_sig(heap, value::intern(&id))
                .and_then(|sig| sig.ret.record_fields().cloned())
        });
    let mut fields = declared.unwrap_or_default();
    fields.insert(
        value::intern("__id__"),
        (Ty::keyword_lit(value::intern(&id)), true),
    );
    Some(Ty::record_of_open(fields))
}

/// A bare type `name` as the module that wrote it means it: that module's own alias or
/// record (`ns/name`), else the ONE `(:use …)`d module's — `None` to leave it to the global
/// rules. The module is the one whose sig or alias is being read (a loaded module's, see
/// [`in_declaring_scope`]), else the checked file's; the file's `:use` list answers only
/// for the file's own declarations, being the only list the checker holds.
fn scoped_ty(heap: &Heap, name: &str) -> Option<Ty> {
    if name.contains('/') {
        return None;
    }
    let file_ns = ALIAS_FILE_NS.with(|n| n.borrow().clone());
    let declaring = ALIASES_EXPANDING
        .with(|v| v.borrow().last().cloned())
        .or_else(|| DECLARING.with(|d| d.borrow().last().cloned()))
        .and_then(|q| q.rsplit_once('/').map(|(ns, _)| ns.to_string()));
    let ns = declaring.clone().or_else(|| file_ns.clone())?;
    let names_a_type = |qualified: &str| {
        TYPE_ALIASES.with(|m| m.borrow().contains_key(qualified))
            || RECORD_IDS.with(|ids| ids.borrow().contains(qualified))
    };
    let qualified = format!("{ns}/{name}");
    let found = if names_a_type(&qualified) {
        Some(qualified)
    } else if declaring.is_none() || declaring == file_ns {
        let mut hits = ALIAS_IMPORTS.with(|i| {
            i.borrow()
                .used
                .iter()
                .map(|module| format!("{module}/{name}"))
                .filter(|q| names_a_type(q))
                .collect::<Vec<_>>()
        });
        if hits.len() == 1 { hits.pop() } else { None }
    } else {
        None
    }?;
    // An alias is read by its bare name: [`alias_ty`] resolves it in the same order (the
    // module's own, then the one used module's), and keys the display name and a
    // self-reference's binder on the name as written. A record by its qualified id.
    if TYPE_ALIASES.with(|m| m.borrow().contains_key(&found)) {
        alias_ty(heap, name)
    } else {
        record_ty(heap, &found)
    }
}

/// The registered record id `name` denotes — `name` itself when registered, else the one
/// registered id ending in `/name` (two candidates decline: see [`record_ty`]).
fn record_id_for(name: &str) -> Option<String> {
    RECORD_IDS.with(|m| {
        let ids = m.borrow();
        let id = if ids.contains(name) {
            name.to_string()
        } else {
            let suffix = format!("/{name}");
            let mut hits = ids.iter().filter(|id| id.ends_with(&suffix));
            let first = hits.next()?.clone();
            if hits.next().is_some() {
                return None; // ambiguous across modules — decline rather than guess
            }
            first
        };
        Some(id)
    })
}

/// The lattice point a base type *name* denotes — the spellings `type-of`
/// returns, plus the named unions (`number` = int∪float, `list` = nil∪pair,
/// `fn` = fn∪native). `None` for an unknown name, so an unrecognised annotation
/// is dropped rather than guessed (never a false signal).
pub(super) fn base_ty(name: &str) -> Option<Ty> {
    Some(match name {
        "any" => Ty::ANY,
        "never" => Ty::NEVER,
        "int" => Ty::of(Tag::Int),
        "float" => Ty::of(Tag::Float),
        "number" => Ty::NUMBER,
        "string" => Ty::of(Tag::Str),
        "symbol" => Ty::of(Tag::Sym),
        "keyword" => Ty::of(Tag::Keyword),
        "bool" => Ty::of(Tag::Bool),
        "nil" => Ty::of(Tag::Nil),
        "pair" => Ty::of(Tag::Pair),
        "vector" => Ty::of(Tag::Vector),
        "list" => Ty::LIST,
        "map" => Ty::of(Tag::Map),
        "set" => Ty::of(Tag::Set),
        // The **seqable** union — every collection the sequence combinators (`fold`/`map`/
        // `filter`/`count`/`first`/…) walk: a list (`nil`/`pair` — a range/seqview reads as
        // `pair`), a vector, a set, a map (as `[k v]` pairs), or `bytes`. Deliberately
        // excludes `string` (not seqable — bridge with `string->list`). Lets a `sig` name a
        // polymorphic-sequence parameter precisely instead of falling back to `any`, so a
        // vector caller is no longer false-flagged by a `(list T)` annotation. Mirrors the
        // internal `seq` domain the curated combinator sigs already use.
        "seqable" => Ty::SEQABLE,
        "countable" => Ty::COUNTABLE,
        "numeric" | "ordered" => super::sigs::named_cover(None, name)?,
        // Every runtime tag needs a spelling here as well as a Tag (the compatibility
        // contract in `docs/types.md`), or no signature can mention its values.
        "bytes" => Ty::of(Tag::Bytes),
        "decimal" => Ty::of(Tag::Decimal),
        "ratio" => Ty::of(Tag::Ratio),
        "failure" => Ty::of(Tag::Failure),
        "record" => Ty::of(Tag::Record),
        "opaque" => Ty::of(Tag::Opaque),
        "fn" => Ty::of(Tag::Fn).union(Ty::of(Tag::Native)),
        "rope" => Ty::of(Tag::Rope),
        "pid" => Ty::of(Tag::Pid),
        "ref" => Ty::of(Tag::Ref),
        "socket" => Ty::of(Tag::Socket),
        "subprocess" => Ty::of(Tag::Subprocess),
        "table" => Ty::of(Tag::Table),
        _ => return None,
    })
}

/// The two ends of an interval spelling: an int, or `_` for unbounded.
fn parse_range(lo: Value, hi: Value) -> Option<crate::types::Range> {
    let end = |v: Value| match v {
        Value::Int(n) => Some(Some(n)),
        Value::Sym(s) if crate::symbol_is!(s, "_") => Some(None),
        _ => None,
    };
    let r = crate::types::Range::new(end(lo)?, end(hi)?);
    (!r.is_empty()).then_some(r)
}

thread_local! {
    /// The names bound by the `(rec X …)` binders enclosing the type expression being
    /// parsed — a symbol among them is the self-reference.
    static REC_BOUND: std::cell::RefCell<Vec<value::Symbol>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Parse a type-expression form to a [`Ty`]. Handles base names, type
/// variables (`?A` → `Ty::ANY`), arrows `(p… -> r)`, `(list E)` /
/// `(vector E)`, `(or A B …)`, `(and A B …)`, `(map K V)` (flat
/// `Ty::Map` in slice 1), `(record …)`, and `(tuple T1 T2 …)` (ADR-128,
/// a fixed-arity positional vector shape). `None` for anything unrecognised
/// — the annotation is then dropped, never guessed.
/// The type a NAME in type position denotes: a base type, then the name as its module means
/// it, an ability, a record, an alias (see [`parse_type`] for why in that order). Everything
/// past the base types reads the checked file's view of the image, so the lookup is logged
/// for an image answer being worked out (`sigs::summaries`).
fn named_type(heap: &Heap, name: &str) -> Option<Ty> {
    if let Some(base) = base_ty(name) {
        return Some(base);
    }
    let found = scoped_ty(heap, name)
        .or_else(|| ability_type(name))
        .or_else(|| record_ty(heap, name))
        .or_else(|| alias_ty(heap, name));
    if super::sigs::logging_view() {
        super::sigs::note_view(super::sigs::ViewRead::TypeName {
            name: name.into(),
            scope: reading_scope().map(String::into_boxed_str),
            found: super::sigs::fingerprint(&found),
        });
    }
    found
}

/// [`named_type`] asked again with `scope` as the declaring module — a logged lookup
/// replayed in another file. A generic alias answers as [`generic_alias_ty`].
pub(super) fn named_type_in(heap: &Heap, name: &str, scope: Option<&str>) -> Option<Ty> {
    let found = || named_type(heap, name).or_else(|| generic_alias_ty(heap, name));
    let Some(scope) = scope else {
        return found();
    };
    DECLARING.with(|d| d.borrow_mut().push(scope.to_string()));
    let found = found();
    DECLARING.with(|d| {
        d.borrow_mut().pop();
    });
    found
}

pub fn parse_type(heap: &Heap, form: Value) -> Option<Ty> {
    match form {
        Value::Sym(s) => {
            let name = value::symbol_name_ref(s);
            // Type variables (`?A`, `?el`, etc.) — static-only, no runtime meaning.
            // Unknown to `type-matches?` → accepts everything (correct: it's a
            // static constraint, not a runtime one). Resolve to ANY here so the
            // checker uses the widest safe type at positions it can't unify.
            // In a generic alias's body it is the type the alias was applied to.
            if name.starts_with('?') {
                return Some(alias_parameter(s).unwrap_or(Ty::ANY));
            }
            // `_` — a position the declaration leaves open (ADR-420): an untyped parameter
            // in `(defn f (x:int y) …)` is `any`; an open RESULT is read off the form by
            // [`arrow_ret_is_open`], so the checker keeps inferring it.
            if name == "_" {
                return Some(Ty::ANY);
            }
            // The name bound by an enclosing `(rec X …)` is the self-reference (ADR-349).
            if REC_BOUND.with(|b| b.borrow().contains(&s)) {
                return Some(Ty::rec_ref());
            }
            // A base type name wins; then a bare **sealed ability** name (ADR-181) — the
            // union of its members' record shapes — then a **record** name. An unknown
            // symbol still yields `None` (dropped, never guessed).
            //
            // Base types win the tie deliberately: in a *type expression* `int` means the
            // int kind, even where a root-namespace record has claimed the id `:int`. That
            // is the opposite precedence to `sealed_members_ty`, and for the opposite
            // reason — there the members are `impl` dispatch keys, here they are type
            // syntax.
            //
            // Before any of those, the name as its MODULE means it (`scoped_ty`): its own
            // `type-alias` or `defrecord`, then a `(:use …)`d module's — as the runtime contract
            // resolves it (`builtins/type_scope.rs`). The global rules below pick ONE
            // candidate across every loaded module, which let another module's `(type-alias
            // conn …)` stand for this module's record `conn`.
            named_type(heap, name)
        }
        // `nil` reads as the literal `Value::Nil`, not a symbol — so a type-expr
        // like `(or int nil)` lands here, not in `base_ty`.
        Value::Nil => Some(Ty::of(Tag::Nil)),
        // A bare keyword in type position is a literal (singleton) type — exactly
        // that value. Unambiguous (base types are bare *symbols*), and the form
        // `(or :maximized :fullboth nil)` composes via the `(or …)` union above.
        Value::Keyword(s) => Some(Ty::keyword_lit(s)),
        // A bare int literal in type position, likewise (ADR-117) — no
        // ambiguity with a symbol-spelled base type either. `(or 200 404 500)`
        // composes the same way via the `(or …)` union. A `BigInt` (outside
        // `i64` range) isn't handled — falls through to `_ => None` below,
        // dropped rather than guessed.
        Value::Int(n) => Some(Ty::int_lit(n)),
        // Bare bool/string literals, same story (ADR-120).
        Value::Bool(b) => Some(Ty::bool_lit(b)),
        Value::Str(id) => Some(Ty::str_lit(heap.string(id))),
        Value::Pair(_) => {
            let items = list_items(heap, form)?;
            // An arrow: a list containing the `->` marker. Detect it first, so
            // `(int -> int)` isn't mistaken for an `(int …)` application.
            if let Some(pos) = items.iter().position(|v| is_arrow_marker(*v)) {
                return parse_arrow(heap, &items, pos).map(Ty::arrow);
            }
            let Value::Sym(head) = *items.first()? else {
                return None;
            };
            // (list E) / (vector E) — element-typed sequences. A `(list E)` may be EMPTY
            // (ADR-350): it is `nil | list<E>`, which is what the runtime contract has
            // always accepted (`list?` holds of `nil`) — so a declared `(list
            // string)` parameter narrowed by `(empty? xs)` is not a dead clause.
            if crate::symbol_is!(head, "list") && items.len() == 2 {
                return Some(Ty::list_of(parse_type(heap, items[1])?).union(Ty::of(Tag::Nil)));
            }
            // (list T U …) — two or more positions: a fixed-arity positional LIST shape,
            // the list sibling of `(tuple …)`. One type is the uniform list
            // above; a shape of one position has no spelling, and needs none.
            if crate::symbol_is!(head, "list") && items.len() > 2 {
                let mut elems = Vec::with_capacity(items.len() - 1);
                for &it in &items[1..] {
                    elems.push(parse_type(heap, it)?);
                }
                return Some(Ty::list_shape_of(elems));
            }
            if crate::symbol_is!(head, "vector") && items.len() == 2 {
                return Some(Ty::vector_of(parse_type(heap, items[1])?));
            }
            if crate::symbol_is!(head, "set") && items.len() == 2 {
                return Some(Ty::set_of(parse_type(heap, items[1])?));
            }
            // (seqable E) — a SEQUENCE of `E`, whichever shape it is built as: `nil |
            // list<E> | vector<E> | set<E>` (C11, ADR-365). Bare `seqable` carries no
            // element type, and the longhand `(or (list E) (vector E) (set E))` is what
            // authors wrote instead — `stats/percentile` still shows it. `map` and `bytes`
            // are in bare `seqable` and NOT here: their element types are fixed by the
            // kind (`[k v]` entries, octets), so neither is a collection of an arbitrary
            // `E`. See `Ty::seqable_of`.
            if crate::symbol_is!(head, "seqable") && items.len() == 2 {
                return Some(Ty::seqable_of(parse_type(heap, items[1])?));
            }
            // (or A B …) — a union.
            if crate::symbol_is!(head, "or") && items.len() >= 2 {
                let mut acc: Option<Ty> = None;
                for &it in &items[1..] {
                    let t = parse_type(heap, it)?;
                    acc = Some(match acc {
                        Some(a) => a.union(t),
                        None => t,
                    });
                }
                return acc;
            }
            // (and A B …) — an intersection.  Ty::intersect is already
            // well-tested set intersection; no new Ty variant needed.
            // A bare (and) with no args is Ty::ANY (vacuously true).
            if crate::symbol_is!(head, "and") {
                if items.len() == 1 {
                    return Some(Ty::ANY);
                }
                let mut acc: Option<Ty> = None;
                for &it in &items[1..] {
                    let t = parse_type(heap, it)?;
                    acc = Some(match acc {
                        Some(a) => a.intersect(t),
                        None => t,
                    });
                }
                return acc;
            }
            // (not T) — the complement: every value that is NOT a `T`. The lattice
            // has had `negate`/`difference` since ADR-023 (the else-branch of a guard
            // is a complement), but there was no way to *write* one — so the most
            // wanted annotation in a nil-carrying language, "anything but nil", could
            // not be said. `(and any (not nil))` says it now.
            //
            // Exact on the flat tag lattice; a complement of a *refined* type widens
            // to that tag (see `Ty::negate`), which over-approximates — sound, and it
            // can only ever suppress a warning.
            if crate::symbol_is!(head, "not") && items.len() == 2 {
                return Some(parse_type(heap, items[1])?.negate());
            }
            // (map K V) — key/value typed map.  Full refinement: produce Ty::map_of
            // so the checker can derive `get`/`keys`/`vals`/`assoc` result types.
            if crate::symbol_is!(head, "map") && items.len() == 3 {
                let k = parse_type(heap, items[1])?;
                let v = parse_type(heap, items[2])?;
                return Some(Ty::map_of(k, v));
            }
            // (tuple T1 T2 …) — a fixed-arity positional vector shape
            // (ADR-128). `(tuple)` (zero elements) is a legitimate empty
            // tuple, so no minimum-length check — unlike `(list E)`/
            // `(vector E)`, which take exactly one element type, every
            // remaining item here is its own position's type.
            if crate::symbol_is!(head, "tuple") {
                let mut elems = Vec::with_capacity(items.len() - 1);
                for &it in &items[1..] {
                    elems.push(parse_type(heap, it)?);
                }
                return Some(Ty::tuple_of(elems));
            }
            // `(int lo hi)` — an int within an interval, `_` for an unbounded end;
            // `(len T lo hi)` — `T` with its countable members' length within one (ADR-350).
            if crate::symbol_is!(head, "int") && items.len() == 3 {
                let range = parse_range(items[1], items[2])?;
                return Some(Ty::int_in(range));
            }
            if crate::symbol_is!(head, "len") && items.len() == 4 {
                let inner = parse_type(heap, items[1])?;
                let range = parse_range(items[2], items[3])?;
                // Of `T`, what has a length: a symbol is in no `(len (or symbol vector) 1 _)`, as
                // the runtime contract (`%type-match`) says.
                return Some(inner.intersect(Ty::with_a_length()).with_len(range));
            }
            // `(rec X body)` — a recursive type (ADR-349): `X` inside `body` is the whole.
            // `(rec json (or nil bool number string (vector json) (map string json)))`.
            if crate::symbol_is!(head, "rec") && items.len() == 3 {
                let Value::Sym(name) = items[1] else {
                    return None;
                };
                REC_BOUND.with(|b| b.borrow_mut().push(name));
                let body = parse_type(heap, items[2]);
                REC_BOUND.with(|b| {
                    b.borrow_mut().pop();
                });
                // `mu_if_contractive`, not `Ty::mu`: `(rec X X)` and `(rec X (or nil X))`
                // are writable and denote nothing, and a single call site on one took the
                // checker to a stack overflow — since ADR-349, independent of aliases.
                return body.map(mu_if_contractive);
            }
            // (record :k1 T1 :k2 T2 …) — a keyword-keyed heterogeneous map
            // shape. A field's type may be wrapped `(optional T)` to allow
            // the field to be absent/`nil`; every other field is required.
            // `Ty::record_of` carries the full field map so the checker can
            // derive `get`'s exact per-field result type (see
            // docs/type-records.md).
            if crate::symbol_is!(head, "record") {
                let mut rest = &items[1..];
                // `(record &open :a int)` — the leading marker makes the shape OPEN: a
                // value may carry keys it does not declare. Without it a record is
                // **closed** (ADR-264), which is what makes it say what a value is *not*.
                let open = matches!(rest.first(), Some(&Value::Sym(m))
                    if crate::symbol_is!(m, "&open"));
                if open {
                    rest = &rest[1..];
                }
                if rest.len() % 2 != 0 {
                    return None; // malformed — odd field-list length
                }
                let mut fields = std::collections::BTreeMap::new();
                for pair in rest.as_chunks::<2>().0 {
                    let Value::Keyword(name) = pair[0] else {
                        return None;
                    };
                    let (field_form, required) = match unwrap_optional(heap, pair[1]) {
                        Some(inner) => (inner, false),
                        None => (pair[1], true),
                    };
                    let field_ty = parse_type(heap, field_form)?;
                    fields.insert(name, (field_ty, required));
                }
                return Some(if open {
                    Ty::record_of_open(fields)
                } else {
                    Ty::record_of(fields)
                });
            }
            applied_alias_ty(heap, value::symbol_name_ref(head), &items[1..])
        }
        _ => None,
    }
}

/// The base type names [`parse_type`]'s symbol arm accepts — kept beside it for the same
/// reason [`TYPE_HEADS`] is; `base_type_names_all_parse` pins the two together.
pub(super) const BASE_TYPE_NAMES: [&str; 32] = [
    "any",
    "never",
    "int",
    "float",
    "number",
    "string",
    "symbol",
    "keyword",
    "bool",
    "nil",
    "pair",
    "vector",
    "list",
    "map",
    "set",
    "seqable",
    "countable",
    "numeric",
    "ordered",
    "bytes",
    "decimal",
    "ratio",
    "failure",
    "record",
    "opaque",
    "fn",
    "rope",
    "pid",
    "ref",
    "socket",
    "subprocess",
    "table",
];

/// Is `name` a word of the type grammar itself — a base type or a constructor head — as
/// opposed to a name that resolves only where some module is loaded (an alias, a record,
/// an ability)? What an image-carried signature may be spelled from (ADR-370).
pub(super) fn is_type_word(name: &str) -> bool {
    BASE_TYPE_NAMES.contains(&name) || TYPE_HEADS.contains(&name)
}

/// The type constructors the grammar knows, by head symbol — the vocabulary
/// [`type_expr_problem`] validates an unrecognised head against. Kept beside
/// [`parse_type`]'s dispatch (which is the authority); a head added there and not
/// here would be reported as unknown, so `sig_grammar_heads_are_all_validated`
/// pins the two lists together.
pub(super) const TYPE_HEADS: [&str; 13] = [
    "list", "vector", "set", "seqable", "or", "and", "not", "map", "tuple", "record", "rec", "int",
    "len",
];

/// A generic alias `name` with the wrong number of types.
fn takes_types(name: &str, takes: usize, given: usize) -> String {
    let types = if takes == 1 { "type" } else { "types" };
    let example = vec!["int"; takes].join(" ");
    format!("`{name}` takes {takes} {types}, given {given}: `({name} {example})`")
}

/// Why this type-expression can't be read as a type, or `None` if it can.
///
/// [`parse_type`] answers "did it parse", and its `None` is silently discarded —
/// so on its own a misspelled type name (`strng`, `(tupel int)`) would widen the annotated
/// position to `any` with no diagnostic: an annotation that is ignored when wrong is a
/// gate that cannot fail. This finds the *innermost* offending
/// sub-expression and says what is wrong with it.
///
/// A capitalised name is read as an ability used as a type (ADR-181/186). Abilities resolve
/// by bare name through `ABILITY_TYPES`, which holds the file's own declarations AND every
/// ability in the image's registry (`protocol::ability_type_table`) — and a check loads what
/// the file requires first. So a capitalised name that resolves to nothing is a misspelling
/// (`x:Strng`), and is reported like a lowercase one. It used to be the one deliberate
/// silence, on the theory that the ability's module might not be loaded; that left every
/// capitalised typo unreported, even under `--strict`.
///
/// The name is read by its **last `/` segment**: `shapes/Shape` and `Shape` name the same
/// ability, because the registry is keyed by the bare CamelCase name (ADR-255).
pub(super) fn type_expr_problem(heap: &Heap, form: Value) -> Option<String> {
    if parse_type(heap, form).is_some() {
        return None;
    }
    match form {
        Value::Sym(s) => {
            let name = value::symbol_name_ref(s);
            let bare = name.rsplit('/').next().unwrap_or(name);
            if bare.starts_with(|c: char| c.is_uppercase()) {
                return Some(format!(
                    "unknown type `{name}` — no loaded ability, record or type-alias has that name"
                ));
            }
            if let Some((params, _)) =
                find_alias(heap, name).and_then(|(_, alias)| generic_alias(heap, alias))
            {
                return Some(takes_types(name, params.len(), 0));
            }
            Some(format!("unknown type `{name}`"))
        }
        Value::Pair(_) => {
            let Some(items) = list_items(heap, form) else {
                return Some("malformed type expression".to_string());
            };
            // An arrow: every part must be a type, and the shape must be
            // `params… [&optional …] [& rest] -> ret` with exactly one result.
            if let Some(pos) = items.iter().position(|v| is_arrow_marker(*v)) {
                for &part in items.iter() {
                    if is_arrow_marker(part) || is_param_marker(part) {
                        continue;
                    }
                    // A part that doesn't parse decides the whole expression —
                    // *including* when its verdict is a deliberate silence (an unknown
                    // capitalised name). Reporting a structural problem instead would
                    // name the wrong thing: `(Shape -> int)` is not a malformed arrow,
                    // it is an arrow over an ability this check could not resolve.
                    if parse_type(heap, part).is_none() {
                        return type_expr_problem(heap, part);
                    }
                }
                return Some(if pos + 2 != items.len() {
                    "malformed function type: exactly one result type must follow `->`".to_string()
                } else {
                    "malformed function type: `&optional` and `&` must trail the parameters"
                        .to_string()
                });
            }
            let Some(&Value::Sym(head)) = items.first() else {
                return Some("malformed type expression".to_string());
            };
            let head_name = value::symbol_name(head);
            if !TYPE_HEADS.contains(&head_name.as_str())
                && let Some((_, alias)) = find_alias(heap, &head_name)
            {
                let args = items.len() - 1;
                return Some(match generic_alias(heap, alias) {
                    Some((params, _)) if params.len() == args => {
                        let wrong = items[1..]
                            .iter()
                            .find_map(|&arg| type_expr_problem(heap, arg));
                        return wrong.or_else(|| {
                            Some(format!(
                                "the body of the type-alias `{head_name}` is not a type"
                            ))
                        });
                    }
                    Some((params, _)) => takes_types(&head_name, params.len(), args),
                    None => format!("the type-alias `{head_name}` takes no types"),
                });
            }
            if !TYPE_HEADS.contains(&head_name.as_str()) {
                return Some(format!("unknown type constructor `{head_name}`"));
            }
            // `(int lo hi)` / `(len T lo hi)`: the ends are ints or `_`, not types.
            if head_name == "int" || head_name == "len" {
                if parse_type(heap, form).is_some() {
                    return None;
                }
                return Some(if head_name == "int" {
                    "`int` as a constructor takes two interval ends: `(int 0 _)`".to_string()
                } else {
                    "`len` takes a type and two interval ends: `(len (vector int) 1 _)`".to_string()
                });
            }
            // `(rec X body)`: the name is a binder, not a type; the body reads with it
            // bound, which is what `parse_type` does for the whole form.
            if head_name == "rec" {
                if items.len() == 3 && matches!(items[1], Value::Sym(_)) {
                    if parse_type(heap, form).is_some() {
                        return None;
                    }
                    return type_expr_problem(heap, items[2]);
                }
                return Some(
                    "`rec` takes a name and a body: `(rec X (or nil (vector X)))`".to_string(),
                );
            }
            // A known constructor: report a bad argument before the arity, so the
            // innermost real problem wins.
            let args = if head_name == "record" {
                // `(record [&open] :k T …)` — the keys are keywords, only the values
                // are types.
                let body = match items.get(1) {
                    Some(&Value::Sym(m)) if crate::symbol_is!(m, "&open") => &items[2..],
                    _ => &items[1..],
                };
                if body.len() % 2 != 0 {
                    return Some(
                        "malformed `record` type: each field needs a keyword and a type"
                            .to_string(),
                    );
                }
                for pair in body.as_chunks::<2>().0 {
                    if !matches!(pair[0], Value::Keyword(_)) {
                        return Some(
                            "malformed `record` type: field names must be keywords".to_string(),
                        );
                    }
                    let value_form = unwrap_optional(heap, pair[1]).unwrap_or(pair[1]);
                    if parse_type(heap, value_form).is_none() {
                        return type_expr_problem(heap, value_form);
                    }
                }
                Vec::new()
            } else {
                items[1..].to_vec()
            };
            for &arg in &args {
                if parse_type(heap, arg).is_none() {
                    return type_expr_problem(heap, arg);
                }
            }
            // Every part reads as a type, so the arity of the constructor is what's wrong.
            Some(match head_name.as_str() {
                "list" => {
                    "`list` takes one element type, or two or more position types".to_string()
                }
                "vector" => "`vector` takes exactly one element type".to_string(),
                // `set` must also be in `TYPE_HEADS`, or `(set)` reports "unknown type
                // constructor" instead of this arity message.
                "set" => "`set` takes exactly one element type".to_string(),
                "seqable" => {
                    "`seqable` takes exactly one element type, or is used bare".to_string()
                }
                "map" => "`map` takes exactly two types — a key and a value".to_string(),
                "or" => "`or` needs at least one member type".to_string(),
                _ => format!("malformed `{head_name}` type"),
            })
        }
        _ => Some("unrecognised type expression".to_string()),
    }
}

/// A parameter-list marker inside an arrow type-expr (`&`, `&optional`) — not a
/// type, and not an error either.
fn is_param_marker(v: Value) -> bool {
    matches!(v, Value::Sym(s)
        if crate::symbol_is!(s, "&") || crate::symbol_is!(s, "&optional"))
}

/// If a field type is wrapped `(optional T)`, peel it to `Some(T)`; anything
/// else (including a malformed `(optional …)` with the wrong arity) is
/// `None` — a plain, required field type.
fn unwrap_optional(heap: &Heap, form: Value) -> Option<Value> {
    let items = list_items(heap, form)?;
    if let [Value::Sym(h), inner] = items[..]
        && crate::symbol_is!(h, "optional")
    {
        return Some(inner);
    }
    None
}

fn is_arrow_marker(v: Value) -> bool {
    matches!(v, Value::Sym(s) if crate::symbol_is!(s, "->"))
}

/// Parse the items of an arrow type-expr (the `->` at index `pos`) to a [`Sig`]:
/// the items before `->` are parameter types, the single item after is the
/// result. `params... [&optional opt...] [& rest] -> ret`, mirroring a
/// closure's `(req &optional opt & rest)` param shape:
///   - `(int & number -> int)` → `Sig::with_rest([int], number, int)`
///   - `(int &optional string -> int)` → `Sig::with_optional([int], [string], int)`
///   - `(int &optional string & number -> int)` →
///     `Sig::with_optional_and_rest([int], [string], number, int)`
/// `&optional` must come before `&` when both are present. `None` if
/// malformed (no single result, markers out of order, or any part
/// unparseable).
fn parse_arrow(heap: &Heap, items: &[Value], pos: usize) -> Option<Sig> {
    if pos + 2 != items.len() {
        return None; // exactly one result type must follow `->`
    }
    // `(is T)` — a type guard (ADR-301): the result is a bool, and a truthy one proves the
    // first argument is `T`. Read here, in return position only; anywhere else `is` is an
    // unknown type constructor and the declaration is dropped as before.
    let (ret, guard) = match guard_ret(heap, items[pos + 1]) {
        Some(t) => (Ty::of(Tag::Bool), Some(t)),
        None => (parse_type(heap, items[pos + 1])?, None),
    };

    let params_region = &items[..pos];
    let amp = params_region
        .iter()
        .position(|v| matches!(v, Value::Sym(s) if crate::symbol_is!(*s, "&")));
    let amp_opt = params_region
        .iter()
        .position(|v| matches!(v, Value::Sym(s) if crate::symbol_is!(*s, "&optional")));

    // `&` before `&optional` is a malformed order (rest must trail everything).
    if let (Some(a), Some(o)) = (amp, amp_opt)
        && a < o
    {
        return None;
    }

    let parse_all = |types: &[Value]| -> Option<Vec<Ty>> {
        types.iter().map(|&p| parse_type(heap, p)).collect()
    };

    match (amp_opt, amp) {
        (Some(opos), Some(apos)) => {
            // Must be exactly one type after `&` before `->`.
            if apos + 2 != pos {
                return None;
            }
            let params = parse_all(&params_region[..opos])?;
            let optional = parse_all(&params_region[opos + 1..apos])?;
            let rest = parse_type(heap, items[apos + 1])?;
            Some(with_guard(
                Sig::with_optional_and_rest(params, optional, rest, ret),
                guard,
            ))
        }
        (Some(opos), None) => {
            let params = parse_all(&params_region[..opos])?;
            let optional = parse_all(&params_region[opos + 1..])?;
            Some(with_guard(Sig::with_optional(params, optional, ret), guard))
        }
        (None, Some(apos)) => {
            // Must be exactly one type after `&` before `->`.
            if apos + 2 != pos {
                return None;
            }
            let params = parse_all(&params_region[..apos])?;
            let rest = parse_type(heap, items[apos + 1])?;
            Some(with_guard(Sig::with_rest(params, rest, ret), guard))
        }
        (None, None) => {
            let params = parse_all(params_region)?;
            Some(with_guard(Sig::new(params, ret), guard))
        }
    }
}

/// The `T` of a `(is T)` result form, or `None` for any other result type-expression.
fn guard_ret(heap: &Heap, form: Value) -> Option<Ty> {
    let items = list_items(heap, form)?;
    match items.as_slice() {
        [Value::Sym(h), inner] if crate::symbol_is!(*h, "is") => parse_type(heap, *inner),
        _ => None,
    }
}

/// A declared `(is T)` proves `T` when truthy and `¬T` when falsy — both of the function's
/// guard arrows (ADR-725).
fn with_guard(sig: Sig, guard: Option<Ty>) -> Sig {
    let guard_else = guard.clone().map(Ty::negate);
    Sig {
        guard,
        guard_else,
        ..sig
    }
}

/// Parse a type-expression form into a [`SigTerm`], tracking type-variable
/// assignments in `vars` (variable name → sequential index). Every `?`-prefixed
/// symbol that hasn't been seen before gets the next index.
fn parse_type_term(heap: &Heap, form: Value, vars: &mut HashMap<String, u32>) -> Option<SigTerm> {
    match form {
        Value::Sym(s) => {
            let name = value::symbol_name_ref(s);
            if name.starts_with('?') {
                let next = vars.len() as u32;
                let idx = *vars.entry(name.to_owned()).or_insert(next);
                return Some(SigTerm::Var(idx));
            }
            named_type(heap, name).map(SigTerm::Ty)
        }
        Value::Nil => Some(SigTerm::Ty(Ty::of(Tag::Nil))),
        Value::Pair(_) => {
            let items = list_items(heap, form)?;
            // Arrow markers are only valid at top level — skip nested arrows.
            if items.iter().any(|v| is_arrow_marker(*v)) {
                return None;
            }
            let Value::Sym(head) = *items.first()? else {
                return None;
            };
            if crate::symbol_is!(head, "list") && items.len() == 2 {
                let inner = parse_type_term(heap, items[1], vars)?;
                return Some(SigTerm::ListOf(Box::new(inner)));
            }
            if crate::symbol_is!(head, "vector") && items.len() == 2 {
                let inner = parse_type_term(heap, items[1], vars)?;
                return Some(SigTerm::VectorOf(Box::new(inner)));
            }
            if crate::symbol_is!(head, "set") && items.len() == 2 {
                let inner = parse_type_term(heap, items[1], vars)?;
                return Some(SigTerm::SetOf(Box::new(inner)));
            }
            if crate::symbol_is!(head, "seqable") && items.len() == 2 {
                let inner = parse_type_term(heap, items[1], vars)?;
                return Some(SigTerm::SeqableOf(Box::new(inner)));
            }
            // `(record [&open] :k T …)` with a `?var` in some field: the same grammar
            // `parse_type` accepts, each field parsed as a term. With no variable anywhere
            // it is the concrete shape, exactly as before.
            if crate::symbol_is!(head, "record") {
                let mut rest = &items[1..];
                let open = matches!(rest.first(), Some(&Value::Sym(m))
                    if crate::symbol_is!(m, "&open"));
                if open {
                    rest = &rest[1..];
                }
                if rest.len() % 2 != 0 {
                    return None;
                }
                let mut fields: Vec<(value::Symbol, SigTerm, bool)> = Vec::new();
                let mut any_var = false;
                for pair in rest.as_chunks::<2>().0 {
                    let Value::Keyword(name) = pair[0] else {
                        return None;
                    };
                    let (field_form, required) = match unwrap_optional(heap, pair[1]) {
                        Some(inner) => (inner, false),
                        None => (pair[1], true),
                    };
                    let term = parse_type_term(heap, field_form, vars)?;
                    any_var |= !matches!(term, SigTerm::Ty(_));
                    fields.push((name, term, required));
                }
                if any_var {
                    return Some(SigTerm::RecordOf { fields, open });
                }
                return parse_type(heap, form).map(SigTerm::Ty);
            }
            // `(or …)` / `(and …)` with a variable inside: each alternative a term. Without
            // one, the concrete type as before.
            if crate::symbol_is!(head, "or") || crate::symbol_is!(head, "and") {
                let mut parts = Vec::with_capacity(items.len() - 1);
                let mut any_var = false;
                for &it in &items[1..] {
                    let t = parse_type_term(heap, it, vars)?;
                    any_var |= !matches!(t, SigTerm::Ty(_));
                    parts.push(t);
                }
                if any_var {
                    return Some(if crate::symbol_is!(head, "or") {
                        SigTerm::Or(parts)
                    } else {
                        SigTerm::And(parts)
                    });
                }
                return parse_type(heap, form).map(SigTerm::Ty);
            }
            // Compound forms without inner-var support — delegate to parse_type
            // (a type var inside `map` widens to Ty::ANY there).
            parse_type(heap, form).map(SigTerm::Ty)
        }
        _ => parse_type(heap, form).map(SigTerm::Ty),
    }
}

/// Parse the items of an arrow type-expr to a [`SigWithVars`], tracking type
/// variables in `vars`. Mirrors [`parse_arrow`] but produces `SigTerm`s.
fn parse_arrow_with_vars(
    heap: &Heap,
    items: &[Value],
    pos: usize,
    vars: &mut HashMap<String, u32>,
) -> Option<SigWithVars> {
    if pos + 2 != items.len() {
        return None;
    }
    let ret = parse_type_term(heap, items[pos + 1], vars)?;
    let amp = items[..pos]
        .iter()
        .position(|v| matches!(v, Value::Sym(s) if crate::symbol_is!(*s, "&")));
    let (params, rest) = if let Some(apos) = amp {
        if apos + 2 != pos {
            return None;
        }
        let mut params = Vec::with_capacity(apos);
        for &p in &items[..apos] {
            params.push(parse_type_term(heap, p, vars)?);
        }
        let rest_term = parse_type_term(heap, items[apos + 1], vars)?;
        (params, Some(rest_term))
    } else {
        let mut params = Vec::with_capacity(pos);
        for &p in &items[..pos] {
            params.push(parse_type_term(heap, p, vars)?);
        }
        (params, None)
    };
    Some(SigWithVars { params, rest, ret })
}

/// If `form` is a `(sig name (… -> …))` declaration whose arrow contains at
/// least one type variable (`?A`, `?B` …), return `(name, sig_with_vars)`.
/// Returns `None` for non-`sig` forms, non-arrow type-exprs, or arrows with
/// no variables — the plain [`parse_sig_decl`] path handles those.
/// An arrow TYPE expression (the value part of a `(sig name type)`) as a [`SigWithVars`],
/// or `None` when it declares no variable at all — a plain [`Sig`] then serves. The
/// type-level half of [`parse_sig_decl_with_vars`], so the heap-recorded raw type value a
/// loaded module registered (`declared_heap_sig_with_vars`) resolves per call exactly as a
/// same-file declaration does — otherwise a constructor's `?x` fields read as `any` from
/// hover and `reflect/expr-type` while `nest check` on the file got them right.
pub(super) fn parse_arrow_type_with_vars(heap: &Heap, type_value: Value) -> Option<SigWithVars> {
    let ty_items = list_items(heap, type_value)?;
    let pos = ty_items.iter().position(|v| is_arrow_marker(*v))?;
    let mut vars: HashMap<String, u32> = HashMap::new();
    let sig = parse_arrow_with_vars(heap, &ty_items, pos, &mut vars)?;
    if vars.is_empty() {
        return None;
    }
    Some(sig)
}

pub(super) fn parse_sig_decl_with_vars(heap: &Heap, form: Value) -> Option<(Symbol, SigWithVars)> {
    let (name, type_value, _) = sig_decl_head(heap, form)?;
    Some((name, parse_arrow_type_with_vars(heap, type_value?)?))
}

/// The pieces of any `(sig name T prop…)` / `(sig … :enforced)` declaration: the name, the
/// type-form `T` when one is written, and the property keywords after it (ADR-351) —
/// `(sig f (int -> int) :pure :total)`, or `(sig f :pure)` with no type at all. `None` for
/// anything that is not a `sig` form of that shape (a property must be a keyword, and
/// only the FIRST item after the name may be a type-form).
/// Does the arrow type-form `form` — `(T… -> _)` — leave its result open (ADR-420)? A typed
/// parameter list with no `-> TYPE` declares exactly that: the parameters it names, and a
/// result the checker goes on inferring rather than reading as `any`.
pub(super) fn arrow_ret_is_open(heap: &Heap, form: Value) -> bool {
    let Some(items) = list_items(heap, form) else {
        return false;
    };
    matches!(items.as_slice(), [.., Value::Sym(arrow), Value::Sym(ret)]
        if crate::symbol_is!(*arrow, "->") && crate::symbol_is!(*ret, "_"))
}

pub(super) fn sig_decl_head(
    heap: &Heap,
    form: Value,
) -> Option<(Symbol, Option<Value>, Vec<Symbol>)> {
    let items = list_items(heap, form)?;
    let Some(&Value::Sym(head)) = items.first() else {
        return None;
    };
    if !crate::symbol_is!(head, "sig") {
        return None;
    }
    let Some(&Value::Sym(name)) = items.get(1) else {
        return None;
    };
    let mut rest = &items[2..];
    let type_value = match rest.first() {
        Some(&Value::Keyword(_)) | None => None,
        Some(&t) => {
            rest = &rest[1..];
            Some(t)
        }
    };
    let mut props = Vec::with_capacity(rest.len());
    for &p in rest {
        let Value::Keyword(k) = p else {
            return None;
        };
        props.push(k);
    }
    if type_value.is_none() && props.is_empty() {
        return None;
    }
    Some((name, type_value, props))
}

/// The `(name, type-form)` of any `(sig name T)` / `(sig name T :enforced)` declaration,
/// whatever `T` turns out to be — the shape-only recogniser the *validation* pass
/// needs, since every other recogniser here returns `None` for a declaration it
/// cannot parse, which is exactly the case being reported on.
pub(super) fn sig_decl_parts(heap: &Heap, form: Value) -> Option<(Symbol, Value)> {
    let (name, type_value, _) = sig_decl_head(heap, form)?;
    Some((name, type_value?))
}

/// If `form` is a `(sig name (… -> …))` declaration whose type-expr is an arrow,
/// return `(name, sig)`. `None` for a non-`sig` form, a malformed one, or a
/// non-arrow type-expr (`(sig x int)` — accepted by the grammar but not a call
/// signature, so nothing to record in slice 1).
pub(super) fn parse_sig_decl(heap: &Heap, form: Value) -> Option<(Symbol, Sig)> {
    // `sig` (static only) and `:enforced` (also runtime-enforced) declare the same
    // signature as far as the checker is concerned — it reads both.
    let (name, type_value, _) = sig_decl_head(heap, form)?;
    // Only an arrow type-expr is a callable signature worth recording.
    let sig = parse_type(heap, type_value?)?.as_arrow()?.clone();
    Some((name, sig))
}

/// If `form` is a `(sig name (… -> …))` declaration whose type-expr is an
/// **overload** — an `(and …)` of 2+ distinct arrows, e.g. `(sig f (and (int
/// -> int) (bool -> bool)))` — return `(name, sigs)`. `None` for anything
/// [`parse_sig_decl`] already handles (a single arrow, or no arrow at all);
/// mirrors [`parse_sig_decl_with_vars`]'s parallel-path pattern. See
/// `docs/type-arrow-intersection.md`.
pub(super) fn parse_sig_decl_overload(heap: &Heap, form: Value) -> Option<(Symbol, Vec<Sig>)> {
    let (name, type_value, _) = sig_decl_head(heap, form)?;
    let sigs = parse_type(heap, type_value?)?.overload_sigs()?.clone();
    Some((name, sigs))
}

/// If `form` is a `(sig name T)` declaration whose type-expr `T` is a **value
/// type** (not an arrow), return `(name, T)`. The non-function counterpart of
/// [`parse_sig_decl`]: `(sig x int)` declares the *value* `x` has type `int`,
/// which the gradual-assignment check consults to verify `(def x …)`. Returns
/// `None` for a non-`sig` form or an arrow type-expr (that's `parse_sig_decl`'s).
pub(super) fn parse_value_sig_decl(heap: &Heap, form: Value) -> Option<(Symbol, Ty)> {
    let (name, type_value, _) = sig_decl_head(heap, form)?;
    let ty = parse_type(heap, type_value?)?;
    // A function arrow is a *callable* signature — that's `parse_sig_decl`'s job;
    // here we only take a plain value type.
    if ty.as_arrow().is_some() {
        return None;
    }
    Some((name, ty))
}
