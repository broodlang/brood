//! Phase-2 incremental-check dependency capture (ADR-119).
//!
//! While `check_file` runs under [`begin_record`], every observation of GLOBAL
//! state — a global binding, a declared `(sig …)`, a known-namespace prefix, a
//! module's exports — is recorded through the `obs_*`
//! wrappers here (the ONLY way the checker is allowed to read global state, so the
//! recorded set is complete by construction). [`take_dep_keys`] turns the record
//! into a serializable per-file "dep-keys" value; [`fingerprint`] re-observes those
//! keys against the *current* image and returns a compact stamp. A file's cached
//! warnings are reusable iff its text (mtime) AND its dep-fingerprint are unchanged
//! — so a change to any global it observed (including transitively, since inference
//! walks a callee's body and thereby records the callee's own references) flips the
//! stamp and forces a re-check.
//!
//! Soundness of a key's fingerprint (what could change its contribution to the
//! file's warnings, and how it's captured):
//!   - a user global → its DEFINING FILE's mtime (a body/arity/sig change ⟺ that
//!     file changed) PLUS its declared-sig value (which may live in another file),
//!   - a prelude/builtin global → its kind (stable within a build; the whole cache
//!     is stamped with `(system/build-id)`, so a rebuild drops it),
//!   - an unbound name → "U" (so it invalidates the day something defines it),
//!   - a known-ns prefix → whether it is currently known,
//!   - a `:use`d module → which of the names the file looks up it exports, and whether it
//!     exports any ([`ModuleExports`]): a new export is nothing to a file that never says it,
//!   - a name's privacy, and the deprecation or beta note a `(meta …)` gives it → part of its
//!     fact as a global,
//!   - a type name → the alias it resolved to, under that alias's store key; one that resolved
//!     by search, or to nothing → every alias that could have answered ([`obs_type_search`]),
//!   - the file's own names → the signatures OTHER modules declare over them
//!     ([`foreign_sigs_fact`]).
//! The def-site-mtime assumption (every mutable user global has a def-site) is
//! verified by the differential battery, not by trust.

use crate::core::heap::Heap;
use crate::core::registries as reg;
use crate::core::value::{self, Symbol, Value};

// The recorder itself lives on the **heap** (`Heap::check_dep_rec` +
// `rec_check_dep_*`), so it's per-process and safe under parallel dep-capture and
// green-process migration — see the field's doc. This module only wraps the
// checker's global reads to feed it, and turns the record into keys + a fingerprint.

/// Start recording global observations on `heap`. Pair with [`take_dep_keys`].
pub(super) fn begin_record(heap: &Heap) {
    heap.begin_check_dep_record();
}

// ── observation wrappers — the ONLY sanctioned reads of global state in check/ ──

/// Record + read a global binding (`heap.env_get(global, sym)`).
pub(super) fn obs_global(heap: &Heap, sym: Symbol) -> Option<Value> {
    heap.rec_check_dep_sym(sym);
    if let Some(v) = heap.env_get(heap.global(), sym) {
        return Some(v);
    }
    // Mirror eval's `compile_ns` rooting: a BARE name unbound at root retries under the
    // namespace currently being compiled into (`compile_ns/name`), so the checker
    // resolves an interactive / in-`%in-ns` reference exactly as eval does — e.g. a bare
    // project fn at the prompt after `nest repl` entered the project's `:main` namespace
    // (ADR-070). Sound: this only ever FINDS a binding eval would also reach (eval roots
    // the same way), so it suppresses a false "unbound" and can never mask a real one. A
    // name that already carries a `/` is qualified — don't double-root it.
    let ns = heap.compile_ns()?;
    let name = value::symbol_name_ref(sym);
    if name.contains('/') {
        return None;
    }
    let rooted = value::intern(&format!("{}/{}", value::symbol_name_ref(ns), name));
    heap.rec_check_dep_sym(rooted);
    heap.env_get(heap.global(), rooted)
}

/// Record + read the FUNCTION a global names, for a reading of its body or its arms: the
/// original closure when a contract shim stands in its place (ADR-381/383), else the
/// global itself. With contracts armed a `sig`'d global holds the shim, whose body only
/// checks and forwards — inferring from it read every such function's result as `any`,
/// and a narrowing of that (`(not vector)` after a `vector?` test) then failed a precise
/// demand that the unarmed check, inferring from the real body, met (KI-384). The original
/// is read from the shim itself (`shim_original`, the closure its frame captures), so a root
/// name, which has no uncontracted alias, and an `:enforced` one, whose alias IS the shim,
/// are read through too.
pub(super) fn obs_function(heap: &Heap, sym: Symbol) -> Option<Value> {
    let global = obs_global(heap, sym)?;
    Some(crate::builtins::contracts::shim_original(heap, global).unwrap_or(global))
}

/// Record + read a global's declared `(sig …)` type-expression value — the type-form
/// alone, unwrapped from the properties a `(sig name T :pure …)` stores beside it
/// (ADR-351; `None` for a name that declared properties and no type).
pub(super) fn obs_declared_sig_value(heap: &Heap, sym: Symbol) -> Option<Value> {
    heap.rec_check_dep_sym(sym);
    crate::builtins::modules::sig_type_of(heap, heap.declared_sig_value(sym))
}

/// Record + read a global's declared signature PROPERTIES (`:pure`, `:total`, … —
/// ADR-351), empty when none were declared.
pub(super) fn obs_declared_sig_props(heap: &Heap, sym: Symbol) -> Vec<Symbol> {
    heap.rec_check_dep_sym(sym);
    crate::builtins::modules::sig_props_of(heap, heap.declared_sig_value(sym))
}

/// Record + read a module's public exports (for `(:use m)` resolution).
pub(super) fn obs_module_exports(heap: &Heap, prefix: &str) -> Vec<(Symbol, Symbol)> {
    heap.rec_check_dep_exports(prefix);
    heap.module_public_exports(prefix)
}

/// Record a known-namespace query (the caller computes the answer from its cached set).
pub(super) fn obs_known_ns(heap: &Heap, prefix: &str) {
    heap.rec_check_dep_ns(prefix);
}

/// Record + read one of the dispatch registries the protocol passes consult (`*impls*`,
/// `*abilities*`, `*sealed*`, `*impls*`, …). Recorded as a dependency on the registry's
/// global, whose fact (see [`registry_fact`]) is the registry's PROJECT content: an
/// `impl` added in another file changes the verdict of a file that never mentions it,
/// and no def site or mtime of the checked file can see that.
pub(super) fn obs_registry(heap: &Heap, name: &str) -> Option<Value> {
    let sym = value::intern(name);
    heap.rec_check_dep_sym(sym);
    heap.env_get(heap.global(), sym)
}

/// Record + read what a `(meta …)` form said of a name (`:deprecated`, `:beta`).
pub(super) fn obs_name_meta(heap: &Heap, sym: Symbol) -> Option<crate::core::heap::NameMeta> {
    heap.rec_check_dep_sym(sym);
    heap.name_meta(sym)
}

/// Record + read whether a global is module-private.
pub(super) fn obs_is_private(heap: &Heap, sym: Symbol) -> bool {
    heap.rec_check_dep_sym(sym);
    heap.is_private(sym)
}

/// What marks a dep-key that is a question about the type names, not a global:
/// `%types-named:NAME`, whose fact is [`types_named_fact`].
const TYPES_NAMED: &str = "%types-named:";

/// What marks the dep-key for the signatures other modules declare over a module's names:
/// `%sigs-over:MODULE`, whose fact is [`foreign_sigs_fact`].
const SIGS_OVER: &str = "%sigs-over:";

/// The dep-key of a verdict no later check may keep once anything was edited: its fact is a new
/// one every time it is read.
const NEVER_KEPT: &str = "%never-kept";

/// Record that this file's verdict rests on what no dep-key names. A form that does not compile
/// was stopped by whatever its expansion read or ran, and that is not observed: kept, the verdict
/// outlived the repair (KI-425).
pub(super) fn obs_unrecorded(heap: &Heap) {
    heap.rec_check_dep_sym(value::intern(NEVER_KEPT));
}

/// Record that a type name resolved to the alias `qualified`.
pub(super) fn obs_type_alias(heap: &Heap, qualified: &str) {
    heap.rec_check_dep_sym(crate::builtins::modules::type_alias_key(value::intern(
        qualified,
    )));
}

/// Record that the type name `name` was looked for among every alias in scope, found or not:
/// which module declares a type of that name decides the answer.
pub(super) fn obs_type_search(heap: &Heap, name: &str) {
    let bare = name.rsplit('/').next().unwrap_or(name);
    heap.rec_check_dep_sym(value::intern(&format!("{TYPES_NAMED}{bare}")));
}

// ── dep-keys value + fingerprint ──────────────────────────────────────────────

/// What an entry of the dep-keys text names, as the first character of its line.
const K_SYMS: char = 's';
const K_KNS: char = 'k';
/// A name looked up among the file's imports that no `s` line has already. Written before the
/// `e` lines, whose facts are read off these names.
const K_LOOKUP: char = 'i';
const K_EXP: char = 'e';
const K_FILES: char = 'f';

/// Take the recorded observations and build the dep-keys value: ONE string, a line per
/// observation, its kind's character then its name (globals, known-namespace prefixes, export
/// prefixes, files; each sorted, for a stable on-disk form). Empty record → `""`.
///
/// A string and not a map of lists, because nothing in Brood looks inside it: the manifest
/// carries one per file (bedit: 527 entries, 363 000 names), and an edit's check reads and
/// rewrites them all to look into a handful. As lists, each name was a heap value to parse,
/// keep and print again.
pub(super) fn take_dep_keys(heap: &mut Heap) -> Value {
    let dep = heap.take_check_dep_record().unwrap_or_default();
    // Exclude a file's OWN def-name from the dep-keys ONLY when it's fully
    // self-contained — defined here with no external `(sig …)`. Then its every fact
    // is this file's (covered by the file's own mtime), and dropping it avoids the
    // manifest bloat of a def-heavy file recording ~all its own names. But a
    // def-target whose sig lives in ANOTHER file (ADR-110 value-position check) is a
    // real cross-file dependency — keep it, or an edit to that sig goes unseen
    // (regression test: cross_module_value_sig_dependency_is_captured…).
    let mut syms: Vec<String> = dep
        .syms
        .iter()
        .filter(|&&s| !(dep.own.contains(&s) && heap.declared_sig_value(s).is_none()))
        .map(|&s| value::symbol_name(s).to_string())
        .collect();
    // What a dropped own name can still owe another file: a signature declared over it there,
    // now or later. One key a module, not one a name.
    let mut own_modules: Vec<&str> = dep
        .own
        .iter()
        .filter_map(|&sym| module_of(value::symbol_name_ref(sym)))
        .collect();
    own_modules.sort_unstable();
    own_modules.dedup();
    syms.extend(
        own_modules
            .iter()
            .map(|module| format!("{SIGS_OVER}{module}")),
    );
    syms.sort_unstable();
    let mut known_namespaces: Vec<String> = dep.known_ns.into_iter().collect();
    known_namespaces.sort_unstable();
    let mut exports: Vec<String> = dep.exports.into_iter().collect();
    exports.sort_unstable();
    let mut lookups: Vec<String> = if exports.is_empty() {
        Vec::new()
    } else {
        dep.import_lookups
            .iter()
            .filter(|&&bare| !value::is_gensym(bare))
            .map(|&bare| value::symbol_name(bare).to_string())
            .filter(|bare| is_bare(bare) && syms.binary_search(bare).is_err())
            .collect()
    };
    lookups.sort_unstable();
    let mut files: Vec<String> = dep.files.into_iter().collect();
    files.sort_unstable();

    let mut text = String::new();
    for (kind, names) in [
        (K_SYMS, &syms),
        (K_KNS, &known_namespaces),
        (K_LOOKUP, &lookups),
        (K_EXP, &exports),
        (K_FILES, &files),
    ] {
        for name in names {
            text.push(kind);
            push_escaped(&mut text, name);
            text.push('\n');
        }
    }
    heap.alloc_string(&text)
}

/// Append `name` with a newline in it (a file path may hold one) written `\n`, and so a
/// backslash `\\`: a line of the dep-keys text is one name whatever the name is.
fn push_escaped(text: &mut String, name: &str) {
    if !name.contains(['\\', '\n']) {
        text.push_str(name);
        return;
    }
    for character in name.chars() {
        match character {
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            other => text.push(other),
        }
    }
}

/// The name [`push_escaped`] wrote.
fn unescaped(written: &str) -> std::borrow::Cow<'_, str> {
    if !written.contains('\\') {
        return written.into();
    }
    let mut name = String::with_capacity(written.len());
    let mut characters = written.chars();
    while let Some(character) = characters.next() {
        name.push(match character {
            '\\' if characters.next() == Some('n') => '\n',
            other => other,
        });
    }
    name.into()
}

/// Last-modified stamp for `path` (epoch-millis), or a sentinel if it's missing —
/// so a deleted/created file always flips the fingerprint.
fn mtime_stamp(path: &str) -> String {
    match std::fs::metadata(path).and_then(|m| m.modified()) {
        Ok(t) => match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_millis().to_string(),
            Err(_) => "pre-epoch".to_string(),
        },
        Err(_) => "MISSING".to_string(),
    }
}

/// The fingerprint contribution of one referenced global: its definition's content digest
/// (with its defining file, where the site is known), else its defining file's mtime, else
/// "U" (unbound), plus its declared-sig value hash (which can change independently, in
/// another file).
fn fact_of_sym(heap: &Heap, sym: Symbol) -> String {
    let name = value::symbol_name_ref(sym);
    if name == NEVER_KEPT {
        return format!("{:?}", std::time::SystemTime::now());
    }
    if let Some(bare) = name.strip_prefix(TYPES_NAMED) {
        return types_named_fact(heap, bare);
    }
    if let Some(module) = name.strip_prefix(SIGS_OVER) {
        return foreign_sigs_fact(heap, module);
    }
    if let Some(module) = super::op_results::impl_module(name) {
        return impl_fact(heap, name, module);
    }
    // The site is recorded under the name `def` bound, which inside a project is the ROOTED
    // one (ADR-560): a script's `helper/reads` is defined as the project's rooted name, so a
    // lookup by the name the code writes found no site. And a definition with no site at all
    // (one made by an eval, or a load that recorded none) is still a definition whose content
    // the checker reads. Both fell back to the bare kind `F`, which no body edit moves: a file
    // outside the source paths (`nest check tools/x.blsp`) that called a project function
    // replayed its old verdict after that function's body changed what it returns, a stale
    // warning or a stale clean alike (KI-421, 2026-12-12, womanblend's tools/clip-read.blsp).
    let site = heap.def_site(sym).or_else(|| {
        let rooted = heap
            .root_qualified_ref(sym)
            .unwrap_or_else(|| crate::eval::macros::resolve_reference(heap, sym));
        if rooted == sym {
            None
        } else {
            heap.def_site(rooted)
        }
    });
    let base = match (site, definition_digest(heap, sym)) {
        // The DEFINITION's content where it can be read (ADR-485), the defining file's
        // mtime where it cannot.
        (Some(loc), Some(digest)) => format!("D{}#{digest:016x}", loc.file),
        (Some(loc), None) => format!("D{}@{}", loc.file, mtime_stamp(&loc.file)),
        (None, Some(digest)) => format!("B#{digest:016x}"),
        (None, None) => match heap.env_get(heap.global(), sym) {
            Some(Value::Native(_)) => "N".to_string(),
            Some(Value::Fn(_)) => "F".to_string(),
            Some(Value::Macro(_)) => "M".to_string(),
            Some(_) => "V".to_string(),
            None => "U".to_string(),
        },
    };
    let base = match registry_fact(heap, sym) {
        Some(fact) => format!("{base}|R{:016x}", fnv1a(&fact)),
        None => base,
    };
    let base = if heap.is_private(sym) {
        format!("{base}|P")
    } else {
        base
    };
    let base = match heap.name_meta(sym) {
        Some(meta) if meta.deprecated.is_some() || meta.beta.is_some() => {
            let instead = meta.use_instead.map(value::symbol_name);
            let note = format!("{:?} {instead:?} {:?}", meta.deprecated, meta.beta);
            format!("{base}|T{:016x}", fnv1a(&note))
        }
        _ => base,
    };
    // The sig's PRINTED form, not `hash_value`: that hashes symbols by interned id, which
    // depends on interning order and so differs from process to process — `nest check`
    // and `nest run` must agree on a declared function's fact.
    match heap.declared_sig_value(sym) {
        Some(v) => format!(
            "{base}|S{:016x}",
            fnv1a(&crate::syntax::printer::print(heap, v))
        ),
        None => base,
    }
}

/// Every alias a search for the type name `bare` could meet, with what it denotes. A standard
/// module's are left out, as [`registry_fact`] leaves its entries out: they are the build's, and
/// which are loaded differs between the stamp and the test.
fn types_named_fact(heap: &Heap, bare: &str) -> String {
    use crate::builtins::modules::{TYPE_ALIAS_KEY_PREFIX, type_alias_name};
    let mut found: Vec<String> = heap
        .declared_sigs_everywhere()
        .into_iter()
        .filter(|(key, _)| value::symbol_name_ref(*key).starts_with(TYPE_ALIAS_KEY_PREFIX))
        .filter_map(|(key, form)| {
            let name = value::symbol_name(type_alias_name(key));
            let module = module_of(&name);
            let last = name.rsplit('/').next().unwrap_or(&name);
            (last == bare && !is_std_namespace(module))
                .then(|| format!("{name}={}", crate::syntax::printer::print(heap, form)))
        })
        .collect();
    found.sort_unstable();
    found.join(";")
}

/// What the impl `name` (`op_results::impl_name`) is: its body, as a function's fact is. A
/// standard module's is the build's, as [`registry_fact`] has it.
fn impl_fact(heap: &Heap, name: &str, module: &str) -> String {
    if is_std_namespace(Some(module)) {
        return "std".to_string();
    }
    let digest = super::op_results::impl_now(heap, name).map(|closure| kept_digest(heap, closure));
    match digest {
        None => "U".to_string(),
        Some(None) => "F".to_string(),
        Some(Some(digest)) => format!("F#{digest:016x}"),
    }
}

/// Every signature a module other than `module` declares over one of its names.
fn foreign_sigs_fact(heap: &Heap, module: &str) -> String {
    let mut found: Vec<String> = heap
        .sig_declarers_snapshot()
        .into_iter()
        .filter(|(key, _)| module_of(value::symbol_name_ref(*key)) == Some(module))
        .filter_map(|(key, declarer)| {
            let form = heap.declared_sig_value(key)?;
            Some(format!(
                "{}@{}={}",
                value::symbol_name_ref(key),
                value::symbol_name_ref(declarer),
                crate::syntax::printer::print(heap, form)
            ))
        })
        .collect();
    found.sort_unstable();
    found.join(";")
}

// ── a definition's content digest (ADR-485) ──────────────────────────────────
//
// A user global's fact used to be its defining FILE's mtime, which is the right answer
// at the wrong grain: a check that observed one function of a module was stale the moment
// ANY line of that module moved. On bedit (204 files) touching one module re-checked 158
// files, 42 s, because inference walks callee bodies and so nearly every file observes
// something in nearly every module. The fact is now what the checker can actually SEE of
// the definition:
//
//   - a closure or macro: its name and every arm's parameters, optionals and body forms —
//     the very values `infer_sig`, `infer_overload_of`, `arity_of` and `param_names_of`
//     read. A body edit changes the digest; an edit elsewhere in the file does not;
//   - a primitive bound under a user name: the primitive's name (its signature is the
//     build's, and the cache is stamped with the build id);
//   - any other value: its KIND — all `global_value_ty` takes from it, the literal being
//     deliberately ignored there (`(def- dev? (env/dev?))`), so a value computed at load
//     (`(def started (os/now))`) keeps one fact across runs — and for a dynamic or
//     earmuffed global, which is never typed, not even that.
//
// The declared sig, the registries, the export sets and known namespaces are separate
// facts, as before. Anything the walk cannot render process-independently (a function
// value spliced into a body, a pid, a rope) gives `None`, and the fact falls back to the
// file's mtime: never less sound than before.
//
// Process-independent by construction: symbols by NAME (interned ids differ per process),
// a gensym by its first-appearance index within the definition (the counter differs per
// process and per load order — an imaged start and a source load mint different numbers
// for the same expansion), maps and sets order-independently.

thread_local! {
    /// Digests of closures already walked, keyed by the closure's move-stable identity
    /// and its arms allocation — a closure is immutable, so one walk serves the process.
    /// Thread-local because a worker heap's closures are its own; a fingerprint pass asks
    /// for the same few thousand globals once per file, which is what this saves.
    static CLOSURE_DIGESTS: std::cell::RefCell<std::collections::HashMap<(u64, usize), Option<u64>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// See the section comment. `None` when the definition cannot be digested.
fn definition_digest(heap: &Heap, sym: Symbol) -> Option<u64> {
    let mut digest = Digest::new();
    let bound = heap.env_get(heap.global(), sym)?;
    match bound {
        Value::Fn(cid) | Value::Macro(cid) => {
            let computed = kept_digest(heap, cid);
            // A function and a macro read differently (`resolves_to_macro`,
            // `evaluates_args`), so the kind is part of the fact.
            digest.text(if matches!(bound, Value::Macro(_)) {
                "M"
            } else {
                "F"
            });
            digest.number(computed?);
        }
        Value::Native(id) => {
            digest.text("N");
            digest.text(&heap.native(id).name);
        }
        // A dynamic or earmuffed global's value is never typed (`global_value_ty` stops
        // before reading it), and it is exactly the kind of global a process sets for
        // itself — `*image-path*` is nil in a source-loaded process and a string in an
        // imaged one — so its fact is only that it is bound.
        _ if heap.is_dynamic(sym) || super::infer::is_earmuffed(sym) => digest.text("V*"),
        other => {
            digest.text("V");
            digest.text(&format!("{:?}", value::tag(other)));
        }
    }
    Some(digest.finish())
}

/// [`closure_digest`], worked out once for each closure.
fn kept_digest(heap: &Heap, closure: value::ClosureId) -> Option<u64> {
    let closure = heap.closure(closure);
    let key = (
        closure.identity,
        std::sync::Arc::as_ptr(&closure.arms) as *const () as usize,
    );
    if let Some(known) = CLOSURE_DIGESTS.with(|memo| memo.borrow().get(&key).copied()) {
        return known;
    }
    let computed = closure_digest(heap, closure);
    CLOSURE_DIGESTS.with(|memo| memo.borrow_mut().insert(key, computed));
    computed
}

/// A closure's digest: its name, then each arm's parameters, optionals, rest and body.
fn closure_digest(heap: &Heap, closure: &value::Closure) -> Option<u64> {
    let mut digest = Digest::new();
    let mut gensyms = std::collections::HashMap::new();
    digest.text(&closure.name.map_or_default(value::symbol_name));
    for arm in closure.arms.iter() {
        digest.text("arm");
        for &param in &arm.params {
            digest.symbol(param, &mut gensyms);
        }
        digest.text("&optional");
        for &(name, default) in &arm.optionals {
            digest.symbol(name, &mut gensyms);
            digest.form(heap, default, &mut gensyms)?;
        }
        digest.text("&rest");
        if let Some(rest) = arm.rest {
            digest.symbol(rest, &mut gensyms);
        }
        digest.text("body");
        for &form in &arm.body {
            digest.form(heap, form, &mut gensyms)?;
        }
    }
    Some(digest.finish())
}

/// FNV-1a over a self-delimiting stream: every item is tagged and length-prefixed, so
/// `("ab" "c")` and `("a" "bc")` cannot meet.
struct Digest(u64);

impl Digest {
    fn new() -> Self {
        Digest(0xcbf2_9ce4_8422_2325)
    }
    fn byte(&mut self, byte: u8) {
        self.0 ^= byte as u64;
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
    }
    fn number(&mut self, number: u64) {
        for byte in number.to_le_bytes() {
            self.byte(byte);
        }
    }
    fn text(&mut self, text: &str) {
        self.number(text.len() as u64);
        for &byte in text.as_bytes() {
            self.byte(byte);
        }
    }
    fn finish(&self) -> u64 {
        self.0
    }
    /// A symbol by name, a gensym by its first-appearance index in this definition.
    fn symbol(&mut self, symbol: Symbol, gensyms: &mut std::collections::HashMap<Symbol, u64>) {
        if value::is_gensym(symbol) {
            let next = gensyms.len() as u64;
            let index = *gensyms.entry(symbol).or_insert(next);
            self.byte(b'g');
            self.number(index);
        } else {
            self.byte(b's');
            self.text(&value::symbol_name(symbol));
        }
    }
    /// A code or data form. `None` for anything without a process-independent rendering.
    fn form(
        &mut self,
        heap: &Heap,
        form: Value,
        gensyms: &mut std::collections::HashMap<Symbol, u64>,
    ) -> Option<()> {
        crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || {
            match form {
                Value::Nil => self.byte(b'n'),
                Value::Bool(flag) => {
                    self.byte(b'b');
                    self.byte(u8::from(flag));
                }
                Value::Int(number) => {
                    self.byte(b'i');
                    self.number(number as u64);
                }
                Value::Float(number) => {
                    self.byte(b'f');
                    self.number(number.to_bits());
                }
                Value::BigInt(_) | Value::Decimal(_) | Value::Ratio(_) => {
                    self.byte(b'#');
                    self.text(&crate::syntax::printer::print(heap, form));
                }
                Value::Str(id) => {
                    self.byte(b'"');
                    self.text(heap.string(id));
                }
                Value::Sym(symbol) => self.symbol(symbol, gensyms),
                Value::Keyword(symbol) => {
                    self.byte(b':');
                    self.text(&value::symbol_name(symbol));
                }
                Value::Native(id) => {
                    self.byte(b'N');
                    self.text(&heap.native(id).name);
                }
                Value::Pair(_) => {
                    self.byte(b'(');
                    let mut rest = form;
                    while let Value::Pair(cell) = rest {
                        self.form(heap, heap.car(cell), gensyms)?;
                        rest = heap.cdr(cell);
                    }
                    // the tail: nil for a proper list, the atom of a dotted one
                    self.byte(b'.');
                    self.form(heap, rest, gensyms)?;
                }
                Value::Vector(id) => {
                    self.byte(b'[');
                    let items = heap.vector(id);
                    self.number(items.len() as u64);
                    for &item in items.iter() {
                        self.form(heap, item, gensyms)?;
                    }
                }
                Value::Map(id) | Value::Set(id) => {
                    // Order-independent: a CHAMP map iterates in hash order, and a symbol
                    // hashes by its interned id. Each entry is digested on its own (its
                    // gensyms numbered within it) and the entry digests summed.
                    self.byte(if matches!(form, Value::Set(_)) {
                        b'#'
                    } else {
                        b'{'
                    });
                    let mut sum: u64 = 0;
                    let entries = heap.map_entries(id);
                    for (key, entry) in &entries {
                        let mut part = Digest::new();
                        let mut local = std::collections::HashMap::new();
                        part.form(heap, *key, &mut local)?;
                        part.form(heap, *entry, &mut local)?;
                        sum = sum.wrapping_add(part.finish());
                    }
                    self.number(entries.len() as u64);
                    self.number(sum);
                }
                _ => return None,
            }
            Some(())
        })
    }
}

/// Whether `name` is one an import can be called by: an alias (`short/`) and a grant are kept
/// in the same table under keys with a slash.
fn is_bare(name: &str) -> bool {
    name == "/" || !name.contains('/')
}

/// What a `:use`d module exports now: each bare name with the global it stands for, sorted.
///
/// A file's fact about the module is the part it can tell: those of its looked-up names the
/// module exports (one gained or lost resolves otherwise, or clashes), and whether there is
/// any export at all (an unloaded module is not reported on). Its whole export set would have
/// every importer checked again for a function none of them calls: 360 of bedit's 527 files.
/// What an exported global IS is the fact of its own `mod/name`.
struct ModuleExports(Vec<(String, String)>);

impl ModuleExports {
    fn of(heap: &Heap, prefix: &str) -> ModuleExports {
        let mut exports: Vec<(String, String)> = heap
            .module_public_exports(prefix)
            .into_iter()
            .map(|(bare, global)| (value::symbol_name(bare), value::symbol_name(global)))
            .collect();
        exports.sort_unstable();
        ModuleExports(exports)
    }

    /// Feed the fact for a file that looks up `names`: the exports it names, in the export
    /// list's sorted order whichever side is walked.
    fn feed(&self, names: &std::collections::HashSet<std::borrow::Cow<str>>, hash: &mut FnvStream) {
        hash.feed(if self.0.is_empty() { "none" } else { "some" });
        for index in self.named(names) {
            let (bare, global) = &self.0[index];
            hash.feed(",");
            hash.feed(bare);
            hash.feed(">");
            hash.feed(global);
        }
    }

    /// The positions in the export list of the exports `names` holds, ascending. The
    /// smaller side is walked: a file looks up a few hundred names and a prelude-sized
    /// module exports more, so each name is searched for in the sorted list; a module of a
    /// handful of exports is scanned, each looked up in `names`.
    fn named(&self, names: &std::collections::HashSet<std::borrow::Cow<str>>) -> Vec<usize> {
        if names.len() >= self.0.len() {
            return (0..self.0.len())
                .filter(|&index| names.contains(self.0[index].0.as_str()))
                .collect();
        }
        let mut found = Vec::new();
        for name in names {
            let name = name.as_ref();
            let start = self.0.partition_point(|(bare, _)| bare.as_str() < name);
            found.extend((start..self.0.len()).take_while(|&index| self.0[index].0 == name));
        }
        // `names` holds each name once, so no position is found twice.
        found.sort_unstable();
        found
    }
}

/// Facts already rendered while fingerprinting a batch of files (`%check-deps-fps`).
///
/// A file's dep-keys name hundreds of globals, and the files of one project name mostly the
/// same ones: bedit's 527 entries hold 363 000 symbol references between them. Rendering
/// each fact once per batch instead of once per reference is what makes the reuse test of a
/// warm `nest check` cost the distinct globals, not the sum over files. Valid for as long as
/// the image cannot change — one builtin call, which runs no Brood code between files.
#[derive(Default)]
pub(crate) struct FactMemo {
    syms: std::collections::HashMap<String, String>,
    exports: std::collections::HashMap<String, ModuleExports>,
    mtimes: std::collections::HashMap<String, String>,
}

/// A compact, deterministic stamp of the current-image facts for `dep_keys`.
/// Two calls return the same string iff every observed global fact is unchanged.
pub(super) fn fingerprint(heap: &Heap, dep_keys: Value) -> String {
    fingerprint_memo(heap, dep_keys, &mut FactMemo::default())
}

/// Every observation of a dep-keys text, as its kind and its name, in order: one pass, since a
/// warm check reads every file's.
fn observations(dep_keys: &str) -> impl Iterator<Item = (char, std::borrow::Cow<'_, str>)> {
    let escaped = dep_keys.contains('\\');
    dep_keys.split('\n').filter_map(move |line| {
        let kind = line.chars().next()?;
        let written = &line[kind.len_utf8()..];
        Some((
            kind,
            if escaped {
                unescaped(written)
            } else {
                written.into()
            },
        ))
    })
}

/// The fact `compute` renders for `name`, from `memo` when this batch already rendered it.
fn memoised<'memo>(
    memo: &'memo mut std::collections::HashMap<String, String>,
    name: &str,
    compute: impl FnOnce() -> String,
) -> &'memo str {
    if !memo.contains_key(name) {
        memo.insert(name.to_string(), compute());
    }
    &memo[name]
}

/// A 64-bit FNV-1a hash fed piece by piece: the same value as [`fnv1a`] over the
/// concatenation of the pieces, without building it. A file's fact string runs to tens of
/// kilobytes (bedit: ~690 observed globals a file), and growing it was most of what a
/// fingerprint cost once each fact was memoised.
struct FnvStream(u64);

impl FnvStream {
    fn new() -> Self {
        FnvStream(0xcbf2_9ce4_8422_2325)
    }

    fn feed(&mut self, text: &str) {
        for byte in text.as_bytes() {
            self.0 ^= *byte as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

/// [`fingerprint`], reading and filling `memo` — the same stamp, computed once per fact.
pub(crate) fn fingerprint_memo(heap: &Heap, dep_keys: Value, memo: &mut FactMemo) -> String {
    let Value::Str(id) = dep_keys else {
        return "∅".to_string();
    };
    let observed = heap.string(id);
    // The stamp is the FNV-1a of `s:<name>=<fact>;` for each observed global, then the
    // `k:`, `e:` and `f:` entries the same way, hashed as they are produced.
    let mut hash = FnvStream::new();
    let known = heap.known_ns_prefixes();
    // The bare names the file looks up, read before the `e` lines that ask for them.
    let mut looked_up: std::collections::HashSet<std::borrow::Cow<str>> =
        std::collections::HashSet::new();
    for (kind, name) in observations(observed) {
        if kind == K_LOOKUP || (kind == K_SYMS && is_bare(&name)) {
            looked_up.insert(name.clone());
        }
        let name = name.as_ref();
        let fact = match kind {
            K_LOOKUP => continue,
            K_EXP => {
                hash.feed("e:");
                hash.feed(name);
                hash.feed("=");
                if !memo.exports.contains_key(name) {
                    memo.exports
                        .insert(name.to_string(), ModuleExports::of(heap, name));
                }
                memo.exports[name].feed(&looked_up, &mut hash);
                hash.feed(";");
                continue;
            }
            K_SYMS => memoised(&mut memo.syms, name, || {
                fact_of_sym(heap, value::intern(name))
            }),
            K_KNS if known.contains(name) => "1",
            K_KNS => "0",
            // A `reflect/load`ed file's definitions were taken as bound: any edit of it may
            // change which names are, so its mtime is its fact.
            _ => memoised(&mut memo.mtimes, name, || mtime_stamp(name)),
        };
        hash.feed(kind.encode_utf8(&mut [0; 4]));
        hash.feed(":");
        hash.feed(name);
        hash.feed("=");
        hash.feed(fact);
        hash.feed(";");
    }
    // FNV-1a is fixed-constant → deterministic within a build; the cache carries a
    // (system/build-id) stamp so cross-build reuse can't happen anyway.
    format!("{:016x}", hash.0)
}

fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

// ── what an edit's reload moved (ADR-968) ─────────────────────────────────────
//
// A stamp is a hash of every observed fact, so it can only be compared whole, and every fact
// must be read from the heap the stamp was taken in: a fully loaded one. After an edit the
// check does not load the project to re-read facts the reload cannot have changed. A fact of a
// name moves only when its module was reloaded (a removed name included), when a load wrote the
// name's binding or signature (a write outside the writer's own module included), or when the
// registry it names changed; a known-namespace answer moves only when a name below the prefix
// moved, an export set only when its module was reloaded, and a read file's mtime is not the
// reload's to know. A verdict that observed none of these keeps its stamp unread.

/// What an edit's reload moved: the reloaded modules, the names written (binding, signature,
/// or a changed registry), and the namespace (`a/b/`) of each. `root` is the project root (`app/`)
/// its modules are registered under: a header spells a module short (`geom` for `app/geom`,
/// ADR-070), and a dep-key is recorded as spelled, so each moved name is held in both forms.
pub(super) struct Moved {
    modules: std::collections::HashSet<String>,
    names: std::collections::HashSet<String>,
    prefixes: std::collections::HashSet<String>,
    /// The last segment of each type alias written or taken back.
    types: std::collections::HashSet<String>,
}

impl Moved {
    pub(super) fn new(modules: &[String], names: &[String], root: Option<&str>) -> Self {
        let both = |text: &str| -> Vec<String> {
            let mut forms = vec![text.to_string()];
            if let Some(short) = root.and_then(|root| text.strip_prefix(root))
                && !short.is_empty()
            {
                forms.push(short.to_string());
            }
            forms
        };
        let modules: std::collections::HashSet<String> =
            modules.iter().flat_map(|module| both(module)).collect();
        let names: std::collections::HashSet<String> =
            names.iter().flat_map(|name| both(name)).collect();
        // A namespace is known while a global sits directly in it, and an export set is one
        // module's: each moves only with a name of exactly that module, not of one below it
        // (`heap.known_ns_prefixes`, `module_public_exports`).
        let mut prefixes: std::collections::HashSet<String> =
            modules.iter().map(|module| format!("{module}/")).collect();
        for name in &names {
            if let Some(module) = module_of(name) {
                prefixes.insert(format!("{module}/"));
            }
        }
        let types = names
            .iter()
            .filter_map(|name| name.strip_prefix(crate::builtins::modules::TYPE_ALIAS_KEY_PREFIX))
            .map(|name| name.rsplit('/').next().unwrap_or(name).to_string())
            .collect();
        Moved {
            modules,
            names,
            prefixes,
            types,
        }
    }

    /// Whether `name`'s fact may have moved: it, or its module, or the module of the name
    /// it resolves to, is moved.
    fn name_moved(&self, heap: &Heap, name: &str) -> bool {
        if name == NEVER_KEPT {
            return true;
        }
        // A `type-alias` and the forgetting of one are both recorded writes, under the alias's key.
        if let Some(bare) = name.strip_prefix(TYPES_NAMED) {
            return self.types.contains(bare);
        }
        if let Some(module) = name.strip_prefix(SIGS_OVER) {
            return self.prefixes.contains(&format!("{module}/"));
        }
        // Another module's impl taking its place is the registry's to tell.
        if let Some(module) = super::op_results::impl_module(name) {
            return self.modules.contains(module);
        }
        if self.names.contains(name) || module_of(name).is_some_and(|m| self.modules.contains(m)) {
            return true;
        }
        let sym = value::intern(name);
        let rooted = heap
            .root_qualified_ref(sym)
            .unwrap_or_else(|| crate::eval::macros::resolve_reference(heap, sym));
        if rooted == sym {
            return false;
        }
        let rooted = value::symbol_name(rooted);
        self.names.contains(&rooted) || module_of(&rooted).is_some_and(|m| self.modules.contains(m))
    }

    /// Whether dep-keys value `dep_keys` observed anything moved. `memo` holds each name's
    /// answer across a batch.
    pub(super) fn touches(
        &self,
        heap: &Heap,
        dep_keys: Value,
        memo: &mut std::collections::HashMap<String, bool>,
    ) -> bool {
        let Value::Str(id) = dep_keys else {
            return true;
        };
        let observed = heap.string(id);
        // A known-namespace prefix and an export set's key are both spelled `a/b/`.
        let under = |prefix: &str| {
            let module = prefix.trim_end_matches('/');
            !module.is_empty() && self.prefixes.contains(&format!("{module}/"))
        };
        observations(observed).any(|(kind, name)| match kind {
            K_SYMS => match memo.get(name.as_ref()) {
                Some(answer) => *answer,
                None => {
                    let answer = self.name_moved(heap, &name);
                    memo.insert(name.into_owned(), answer);
                    answer
                }
            },
            K_KNS | K_EXP => under(&name),
            // No fact of its own: the `e` lines answer for it.
            K_LOOKUP => false,
            // A read file's mtime is not the reload's to know: re-stamp.
            _ => true,
        })
    }
}

/// The module part of a qualified name: `a/b` for `a/b/c`, `None` for a bare name. A type's
/// store key (`%type:a/b/c`) is its module's as the name is.
fn module_of(name: &str) -> Option<&str> {
    let name = name
        .strip_prefix(crate::builtins::modules::TYPE_ALIAS_KEY_PREFIX)
        .unwrap_or(name);
    name.rfind('/')
        .filter(|&slash| slash > 0)
        .map(|slash| &name[..slash])
}

/// The modules holding what `batch` observed, as each name is spelled and as it resolves:
/// what the check loads before it stamps those verdicts afresh, so every fact is read from
/// its module as a fully loaded heap would hold it (ADR-968).
pub(super) fn observed_modules(heap: &Heap, batch: &[Value]) -> Vec<String> {
    let mut seen_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut modules: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for dep_keys in batch {
        let Value::Str(id) = *dep_keys else {
            continue;
        };
        let observed = heap.string(id);
        for (kind, name) in observations(observed) {
            match kind {
                K_SYMS => {
                    if seen_names.contains(name.as_ref())
                        || name.starts_with(TYPES_NAMED)
                        || name.starts_with(SIGS_OVER)
                        || name == NEVER_KEPT
                    {
                        continue;
                    }
                    if let Some(module) = super::op_results::impl_module(&name) {
                        if !module.is_empty() {
                            modules.insert(module.to_string());
                        }
                        continue;
                    }
                    if let Some(module) = module_of(&name) {
                        modules.insert(module.to_string());
                    }
                    let sym = value::intern(&name);
                    let rooted = heap
                        .root_qualified_ref(sym)
                        .unwrap_or_else(|| crate::eval::macros::resolve_reference(heap, sym));
                    if rooted != sym
                        && let Some(module) = module_of(value::symbol_name_ref(rooted))
                    {
                        modules.insert(module.to_string());
                    }
                    seen_names.insert(name.into_owned());
                }
                K_KNS | K_EXP => {
                    let module = name.trim_end_matches('/');
                    if !module.is_empty() {
                        modules.insert(module.to_string());
                    }
                }
                _ => {}
            }
        }
    }
    modules.into_iter().collect()
}

/// The fact of each observed dispatch registry, by name: what the check compares across a
/// reload to learn whether a registry moved (ADR-968).
pub(super) fn registry_facts(heap: &Heap) -> Vec<(String, String)> {
    OBSERVED_REGISTRIES
        .iter()
        .map(|name| {
            let fact = registry_fact(heap, value::intern(name)).unwrap_or_default();
            (name.to_string(), fact)
        })
        .collect()
}

/// The registries whose content is a checker input ([`obs_registry`]).
const OBSERVED_REGISTRIES: &[&str] = &[
    reg::IMPLS,
    reg::OP_ABILITY,
    reg::ABILITIES,
    reg::SEALED,
    reg::ABILITY_REQUIRES,
    reg::IMPL_FROM,
    reg::ABILITY_DISPATCH,
    reg::RECORD_IDS,
    reg::OPAQUE_IDS,
    "*ability-owner*",
];

/// The fact of a dispatch registry: a canonical rendering of its entries, minus those a
/// STANDARD-LIBRARY module registered. `None` for any other global.
///
/// Why std entries are left out: the reuse test runs once the project's sources are
/// loaded, while the entry was stamped after the re-check — which materialises every module
/// a loaded body names (`project-preload!`). A std module registers the same entries on
/// every run of one build (and the cache is stamped with the build id), so its entries say
/// nothing about the project; counted, they made a file whose check loaded `datetime` miss
/// the cache on every run. A root-namespace entry (the prelude's, a module-less file's) is
/// kept: the prelude is always loaded, so it is stable, and the file's is the project's.
///
/// Canonical: map entries sorted by their printed form, a function printed as `fn` — a
/// CHAMP map iterates in hash order and a symbol hashes by its interned id, which differs
/// from process to process, and a fingerprint written by one `nest check` is compared by
/// the next.
fn registry_fact(heap: &Heap, sym: Symbol) -> Option<String> {
    let name = value::symbol_name(sym);
    if !OBSERVED_REGISTRIES.contains(&name.as_str()) {
        return None;
    }
    let Some(Value::Map(registry)) = heap.env_get(heap.global(), sym) else {
        return Some("none".to_string());
    };
    let provenance =
        |registry_name: &str| match heap.env_get(heap.global(), value::intern(registry_name)) {
            Some(Value::Map(id)) => Some(id),
            _ => None,
        };
    let owners = provenance("*ability-owner*");
    let impl_from = provenance("*impl-from*");
    let owner_of = |ability: Value| -> Option<String> {
        owners
            .and_then(|id| heap.map_get(id, ability))
            .and_then(namespace_name)
    };
    let mut entries: Vec<String> = Vec::new();
    let mut provenance_index: Option<std::collections::HashMap<String, Option<String>>> = None;
    for (key, entry) in heap.map_entries(registry) {
        match name.as_str() {
            // `[ability op] → {id → fn}`: each id's impl carries its own provenance.
            n if n == reg::IMPLS => {
                let Value::Map(inner) = entry else { continue };
                let index = provenance_index.get_or_insert_with(|| {
                    impl_from
                        .map(|from| {
                            heap.map_entries(from)
                                .into_iter()
                                .map(|(provenance, namespace)| {
                                    (canonical(heap, provenance), namespace_name(namespace))
                                })
                                .collect::<std::collections::HashMap<_, _>>()
                        })
                        .unwrap_or_default()
                });
                for (inner_key, _) in heap.map_entries(inner) {
                    // `*impl-from*` keys `[ability op id]`.
                    let wanted = match key {
                        Value::Vector(outer_id) => {
                            let mut parts: Vec<String> = heap
                                .vector(outer_id)
                                .iter()
                                .map(|&part| canonical(heap, part))
                                .collect();
                            parts.push(canonical(heap, inner_key));
                            format!("[{}]", parts.join(" "))
                        }
                        _ => format!("[{} {}]", canonical(heap, key), canonical(heap, inner_key)),
                    };
                    let namespace = index
                        .get(&wanted)
                        .cloned()
                        .flatten()
                        .or_else(|| qualifier_of(heap, key));
                    if !is_std_namespace(namespace.as_deref()) {
                        entries.push(format!(
                            "{}/{}",
                            canonical(heap, key),
                            canonical(heap, inner_key)
                        ));
                    }
                }
            }
            n if n == reg::OP_ABILITY => {
                if !is_std_namespace(owner_of(entry).as_deref()) {
                    entries.push(format!(
                        "{}={}",
                        canonical(heap, key),
                        canonical(heap, entry)
                    ));
                }
            }
            n if n == reg::ABILITIES
                || n == reg::SEALED
                || n == reg::ABILITY_REQUIRES
                || n == reg::ABILITY_DISPATCH
                || n == "*ability-owner*" =>
            {
                if !is_std_namespace(owner_of(key).as_deref()) {
                    entries.push(format!(
                        "{}={}",
                        canonical(heap, key),
                        canonical(heap, entry)
                    ));
                }
            }
            // `*impl-from*` says who registered each entry; `*record-ids*` is keyed by a
            // qualified name, which says whose it is.
            _ => {
                let namespace = match name.as_str() {
                    n if n == reg::IMPL_FROM => namespace_name(entry),
                    _ => qualifier_of(heap, key),
                };
                if !is_std_namespace(namespace.as_deref()) {
                    entries.push(format!(
                        "{}={}",
                        canonical(heap, key),
                        canonical(heap, entry)
                    ));
                }
            }
        }
    }
    entries.sort_unstable();
    Some(entries.join(";"))
}

/// The namespace a provenance value names (a symbol, keyword or string), `None` for nil —
/// a registration made at the root.
fn namespace_name(value: Value) -> Option<String> {
    match value {
        Value::Sym(s) | Value::Keyword(s) => Some(value::symbol_name(s)),
        _ => None,
    }
}

/// The namespace qualifier of a registry key: `ns` of a qualified `ns/name` symbol or
/// keyword, or of the first element of a vector key. `None` for a bare (root) name.
fn qualifier_of(heap: &Heap, key: Value) -> Option<String> {
    let name = match key {
        Value::Sym(s) | Value::Keyword(s) => value::symbol_name(s),
        Value::Vector(id) => return heap.vector(id).first().and_then(|&k| qualifier_of(heap, k)),
        _ => return None,
    };
    name.rfind('/').map(|slash| name[..slash].to_string())
}

/// Is `namespace` a baked-in standard-library module? The root (`None`) is not.
fn is_std_namespace(namespace: Option<&str>) -> bool {
    namespace.is_some_and(|namespace| {
        crate::builtins::modules::embedded_module_source(namespace).is_some()
    })
}

/// A process-independent rendering of a registry value: maps sorted by printed entry,
/// functions reduced to `fn` (their identity is the defining file's business, and a
/// printed closure is not stable).
fn canonical(heap: &Heap, v: Value) -> String {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, || match v {
        Value::Map(id) => {
            let mut entries: Vec<String> = heap
                .map_entries(id)
                .into_iter()
                .map(|(key, entry)| format!("{} {}", canonical(heap, key), canonical(heap, entry)))
                .collect();
            entries.sort_unstable();
            format!("{{{}}}", entries.join(", "))
        }
        Value::Vector(id) => {
            let items: Vec<String> = heap
                .vector(id)
                .iter()
                .map(|&e| canonical(heap, e))
                .collect();
            format!("[{}]", items.join(" "))
        }
        Value::Fn(_) | Value::Native(_) => "fn".to_string(),
        _ => crate::syntax::printer::print(heap, v),
    })
}

#[cfg(test)]
mod fnv_stream_tests {
    use super::{FnvStream, fnv1a};

    #[test]
    fn a_streamed_hash_is_the_hash_of_the_concatenation() {
        // The fingerprint used to be `fnv1a` of one built string; the stream must give the
        // same stamp for the same pieces, empty and multi-byte ones included.
        let pieces = [
            "s:",
            "mod/name",
            "=",
            "D/src/mod.blsp#00ff",
            ";",
            "",
            "k:é",
            "=1;",
        ];
        let mut stream = FnvStream::new();
        for piece in pieces {
            stream.feed(piece);
        }
        assert_eq!(stream.0, fnv1a(&pieces.concat()));
        assert_eq!(FnvStream::new().0, fnv1a(""));
    }
}

#[cfg(test)]
mod observation_text_tests {
    use super::{K_FILES, K_SYMS, observations, push_escaped};

    #[test]
    fn an_observed_name_comes_back_from_its_line_whatever_it_holds() {
        let names = [
            "plain/name",
            "two\nlines",
            "back\\slash",
            "\\n",
            "ends\r",
            "",
        ];
        let mut text = String::new();
        for name in names {
            for kind in [K_SYMS, K_FILES] {
                text.push(kind);
                push_escaped(&mut text, name);
                text.push('\n');
            }
        }
        let expected: Vec<(char, &str)> = names
            .iter()
            .flat_map(|&name| [(K_SYMS, name), (K_FILES, name)])
            .collect();
        let read: Vec<_> = observations(&text).collect();
        let read: Vec<(char, &str)> = read.iter().map(|(kind, name)| (*kind, &**name)).collect();
        assert_eq!(read, expected);
    }
}

#[cfg(test)]
mod module_exports_tests {
    use super::ModuleExports;
    use std::borrow::Cow;
    use std::collections::HashSet;

    #[test]
    fn the_named_exports_are_the_same_whichever_side_is_walked() {
        // `named` searches the sorted list per name when the file names fewer than the
        // module exports, and scans the list otherwise; the stamp feeds what it answers, so
        // both must give the positions a scan gives, in its order. A bare name exported
        // under two globals is found at both.
        let mut exports: Vec<(String, String)> = [
            ("alpha", "lib/alpha"),
            ("beta", "lib/beta"),
            ("beta", "other/beta"),
            ("delta", "lib/delta"),
            ("gamma", "lib/gamma"),
            ("zeta", "lib/zeta"),
        ]
        .iter()
        .map(|(bare, global)| (bare.to_string(), global.to_string()))
        .collect();
        exports.sort_unstable();
        let module = ModuleExports(exports);
        let scan = |names: &HashSet<Cow<str>>| -> Vec<usize> {
            (0..module.0.len())
                .filter(|&index| names.contains(module.0[index].0.as_str()))
                .collect()
        };
        let lookups: [&[&str]; 5] = [
            &["zeta", "beta", "missing"],
            &["alpha"],
            &[],
            &[
                "a", "zz", "beta", "gamma", "delta", "alpha", "zeta", "omega",
            ],
            &[
                "beta", "gamma", "delta", "alpha", "zeta", "omega", "epsilon",
            ],
        ];
        for names in lookups {
            let names: HashSet<Cow<str>> = names.iter().map(|&name| Cow::Borrowed(name)).collect();
            assert_eq!(module.named(&names), scan(&names), "{names:?}");
        }
        let few: HashSet<Cow<str>> = [Cow::Borrowed("zeta"), Cow::Borrowed("beta")].into();
        assert_eq!(module.named(&few), vec![1, 2, 5]);
    }
}
