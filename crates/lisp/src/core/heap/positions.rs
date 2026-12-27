//! Source positions, compilation context and definition sites — child of heap.
//!
//! What the reader and the loaders record ABOUT code rather than the code itself: the source
//! position of every LOCAL list form (`set_form_pos`/`form_pos`, the synthetic mark), the
//! per-process compilation context (current file, namespace, package context, the
//! forward-reference name set and the `(:use …)` import table), and the cross-file
//! definition sites + name facts (`def_site`, privacy, `NameMeta`) that goto-definition, the
//! checker and the LSP read (ADR-031, ADR-146). A `use super::*` child, so it reaches
//! `Heap`'s private fields.

use super::*;

impl Heap {
    /// Record the source position of a LOCAL list form (no-op for atoms and
    /// forms in the shared regions). Called by the reader as it builds lists.
    pub fn set_form_pos(&mut self, v: Value, pos: crate::error::Pos) {
        if let Some(id) = v.as_pair()
            && id.region() == crate::core::value::LOCAL
        {
            // The path interned once per load, never built here: building it allocated and
            // copied the path on every single form. See `ColdHeap::current_source_file`.
            let cold = self.cold_mut();
            let file = cold.current_source_file;
            cold.form_pos.insert(
                form_pos_key(id),
                FormPos {
                    pos,
                    file,
                    synthetic: false,
                },
            );
        }
    }

    /// Make room for `additional` more LOCAL form positions at once — for a loader that knows
    /// how many it is about to stamp (the prelude image's header says), so the table is sized
    /// once rather than rehashed at every doubling on the way there.
    pub fn reserve_form_pos(&mut self, additional: usize) {
        self.cold_mut().form_pos.reserve(additional);
    }

    /// Set a LOCAL list form's position **with an explicit file**, bypassing
    /// `current_source_file`. The expander's synthetic stamp needs this: it runs not only at
    /// load time but at LAZY expansion — an arm compiled at first call, a
    /// `%coverage-precompile`, a hot reload — where the file *currently being loaded* is a
    /// different file, or none. The file must travel WITH the position it was derived
    /// from, or coverage attributes a nested load's functions to the outer script.
    pub fn set_form_pos_in_file(
        &mut self,
        v: Value,
        pos: crate::error::Pos,
        file: Option<crate::error::SourceFile>,
    ) {
        if let Some(id) = v.as_pair()
            && id.region() == crate::core::value::LOCAL
        {
            self.cold_mut().form_pos.insert(
                form_pos_key(id),
                FormPos {
                    pos,
                    file,
                    synthetic: false,
                },
            );
        }
    }

    /// Mark a LOCAL list form as expander-built (see [`FormPos`]). The form must already
    /// have a position — the expander stamps one first — so the mark rides that entry and
    /// `promote` carries both together.
    pub fn mark_synthetic(&mut self, v: Value) {
        if let Some(id) = v.as_pair()
            && id.region() == crate::core::value::LOCAL
            && let Some(e) = self.cold_mut().form_pos.get_mut(&form_pos_key(id))
        {
            e.synthetic = true;
        }
    }

    /// Copy `from`'s whole position record — position, file AND synthetic mark — onto the
    /// LOCAL list form `to`. What a REBUILD of a form must do (`macros::rebuild_list`): the
    /// rebuilt list is the same logical form, so it must answer "where are you" and "did the
    /// expander make you" exactly as the original did. Copying the position alone is how
    /// a namespace-rooted rebuild under `(defmodule …)` came to shed the synthetic mark, and
    /// the unused-`let` lint then warned on every destructured name in a module.
    pub fn copy_form_pos(&mut self, from: Value, to: Value) {
        let Some(from_id) = from.as_pair() else {
            return;
        };
        let entry = match from_id.region() {
            crate::core::value::LOCAL => self
                .cold()
                .and_then(|c| c.form_pos.get(&form_pos_key(from_id)).cloned()),
            crate::core::value::RUNTIME => self
                .runtime
                .position_of(from_id.index(), from_id.code_gen()),
            _ => None,
        };
        let (Some(entry), Some(to_id)) = (entry, to.as_pair()) else {
            return;
        };
        if to_id.region() == crate::core::value::LOCAL {
            self.cold_mut().form_pos.insert(form_pos_key(to_id), entry);
        }
    }

    /// Was this list form built by the expander rather than read from source? A form
    /// the user wrote — even one an expansion spliced in unchanged — answers false. Read
    /// from whichever table holds the form, so a promoted form answers the same as it
    /// did while LOCAL.
    pub fn is_synthetic(&self, v: Value) -> bool {
        let Some(id) = v.as_pair() else {
            return false;
        };
        match id.region() {
            crate::core::value::LOCAL => self
                .cold()
                .and_then(|c| c.form_pos.get(&form_pos_key(id)))
                .is_some_and(|e| e.synthetic),
            crate::core::value::RUNTIME => self
                .runtime
                .position_of(id.index(), id.code_gen())
                .is_some_and(|e| e.synthetic),
            _ => false,
        }
    }

    /// The recorded source position (and originating file, if known) of a list form.
    /// LOCAL pairs read the per-heap reader-stamped table; RUNTIME pairs read the
    /// shared table `promote` carried the position into (so `form-pos` works on a
    /// frozen `defn`/lambda body and a position survives a cross-node send). PRELUDE
    /// forms carry none.
    ///
    /// Use [`form_pos_only`](Self::form_pos_only) when only the line/col is needed.
    pub fn form_pos(
        &self,
        v: Value,
    ) -> Option<(crate::error::Pos, Option<crate::error::SourceFile>)> {
        if let Some(id) = v.as_pair() {
            match id.region() {
                crate::core::value::LOCAL => {
                    return self
                        .cold()
                        .and_then(|c| c.form_pos.get(&form_pos_key(id)))
                        .map(|e| (e.pos, e.file));
                }
                // Read with the handle's OWN generation: the two RUNTIME generations
                // share an index space, so an index-only lookup answers with whichever
                // generation last wrote that slot (see `RuntimeCode::positions`).
                crate::core::value::RUNTIME => {
                    return self
                        .runtime
                        .position_of(id.index(), id.code_gen())
                        .map(|e| (e.pos, e.file));
                }
                _ => {}
            }
        }
        None
    }

    /// Convenience: just the `Pos` part of [`form_pos`](Self::form_pos), for
    /// callers that don't need the file.
    pub fn form_pos_only(&self, v: Value) -> Option<crate::error::Pos> {
        self.form_pos(v).map(|(p, _)| p)
    }

    /// Set the file currently being loaded, returning the previous value so the
    /// caller can restore it (loads nest).
    pub fn set_current_file(&mut self, file: Option<String>) -> Option<String> {
        // Intern the path once per `load`, not once per form — see `current_source_file`.
        let shared = file.as_deref().map(crate::error::source_file);
        let cold = self.cold_mut();
        cold.current_source_file = shared;
        std::mem::replace(&mut cold.current_file, file)
    }

    /// The file currently being loaded, exposed to Brood via `(current-file)`.
    pub fn current_file(&self) -> Option<&str> {
        self.cold().and_then(|c| c.current_file.as_deref())
    }

    // ----- current namespace (ADR-065) -----

    /// Set the namespace being compiled into (`None` = root), returning the prior
    /// value so the caller can restore it. File/module loaders save + reset to
    /// `None` per file; the `%in-ns` primitive sets it from an `(ns …)` form.
    pub fn set_compile_ns(&mut self, ns: Option<Symbol>) -> Option<Symbol> {
        std::mem::replace(&mut self.cold_mut().compile_ns, ns)
    }

    /// The namespace currently being compiled into, or `None` at root.
    pub fn compile_ns(&self) -> Option<Symbol> {
        self.cold().and_then(|c| c.compile_ns)
    }

    /// Set the namespace-less file a `reflect/load` is reading (ADR-582), returning the
    /// prior value so the caller can restore it (loads nest). See `ColdHeap::root_load_file`.
    pub fn set_root_load_file(&mut self, file: Option<Symbol>) -> Option<Symbol> {
        if file.is_none() && self.cold().is_none() {
            return None;
        }
        std::mem::replace(&mut self.cold_mut().root_load_file, file)
    }

    /// Who a registry write made now credits when the caller names nobody (ADR-582): the
    /// namespace being compiled, else the namespace-less file being loaded, else the
    /// process's ACTING writer (ADR-596) — the load that spawned it, or what
    /// `registry/with-acting-writer` set — else nobody. What `spawn` hands a child as its
    /// acting writer, too.
    pub(crate) fn current_registry_writer(&self) -> Option<crate::core::heap::RegistryWriter> {
        use crate::core::heap::RegistryWriter;
        self.compile_ns()
            .map(RegistryWriter::Module)
            .or_else(|| {
                self.cold()
                    .and_then(|c| c.root_load_file)
                    .map(RegistryWriter::File)
            })
            .or(self.acting_writer)
    }

    /// The process's acting writer (ADR-596), set for an extent by
    /// `registry/with-acting-writer`; returns the one it replaces.
    pub(crate) fn set_acting_writer(
        &mut self,
        writer: Option<crate::core::heap::RegistryWriter>,
    ) -> Option<crate::core::heap::RegistryWriter> {
        std::mem::replace(&mut self.acting_writer, writer)
    }

    // ----- package-rooted namespaces (ADR-070) -----

    /// Enter a dependency's load: `prefix` is the dep's local name, `modules` the
    /// short module names it provides. While set, `root_module_name` roots an
    /// intra-package module reference to `prefix/name`. Returns the prior
    /// `(prefix, modules)` so the caller restores it (dep loads nest — a dep may
    /// `require` another dep). Passing `None` clears the context (root project / std).
    pub fn set_package_context(
        &mut self,
        prefix: Option<Symbol>,
        modules: HashSet<Symbol>,
    ) -> (Option<Symbol>, HashSet<Symbol>) {
        // Setting the EMPTY context on a heap that has no cold state is a no-op — and
        // `cold_mut` would allocate the whole `ColdHeap` to record it. `spawn` propagates
        // the spawner's context to every child, so without this every spawned process
        // outside a package would carry a `ColdHeap` (`runtime-frontier.md` §B).
        if prefix.is_none() && modules.is_empty() && self.cold().is_none() {
            return (None, HashSet::new());
        }
        let cold = self.cold_mut();
        let prev_prefix = std::mem::replace(&mut cold.package_prefix, prefix);
        let prev_modules = std::mem::replace(&mut cold.package_modules, modules);
        // Both memos are properties of the context we just replaced — drop them so a
        // nested dep load doesn't inherit the outer package's answers: `rooted_ref_ic`
        // holds `mod/name` → rooted spellings, and `global_ic` may hold a value cached
        // under an unrooted key that resolved through one (see `global_lookup_cached`).
        // Context switches are load-time and rare, so clearing costs nothing at run time.
        cold.rooted_ref_ic.get_mut().clear();
        self.global_ic.borrow_mut().clear();
        (prev_prefix, prev_modules)
    }

    /// The active package prefix (a dep's local name), or `None` outside a dep load.
    pub fn package_prefix(&self) -> Option<Symbol> {
        self.cold().and_then(|c| c.package_prefix)
    }

    /// The active package context as `(prefix, modules)` — the pair
    /// [`set_package_context`](Self::set_package_context) takes. Read to *propagate* the
    /// context to a spawned process: "which package is this code from?" is a property of
    /// the code, not of the process running it (see `spawn_impl`).
    pub fn package_context(&self) -> (Option<Symbol>, HashSet<Symbol>) {
        match self.cold() {
            Some(c) => (c.package_prefix, c.package_modules.clone()),
            None => (None, HashSet::new()),
        }
    }

    /// Root a referenced module name to the active package: if a dep load is active
    /// and `module` is one of that dep's provided modules, return `prefix/module`;
    /// otherwise return `module` unchanged. This is the one place the `foo/` prefix
    /// is applied — used by `%in-ns` (rooting a declared `(defmodule b)`) and the
    /// loader's `%root-module-name` (rooting `(:use b)`/`(:alias b …)`/`require`
    /// targets). An external name (std, another dep, already `foo/…`) is left alone.
    pub fn root_module_name(&self, module: Symbol) -> Symbol {
        let Some(prefix) = self.package_prefix() else {
            return module;
        };
        let is_intra = self
            .cold()
            .is_some_and(|c| c.package_modules.contains(&module));
        if !is_intra {
            return module;
        }
        let rooted = format!(
            "{}/{}",
            crate::core::value::symbol_name(prefix),
            crate::core::value::symbol_name(module)
        );
        crate::core::value::intern(&rooted)
    }

    /// Root an intra-package **qualified reference** — the counterpart of
    /// [`root_module_name`](Self::root_module_name) for a `mod/name` symbol appearing in
    /// *code*, rather than a module name in a `(:use …)`/`(:alias …)` clause. Inside
    /// project `bedit`, `commands/cmd-open` roots to `bedit/commands/cmd-open`.
    ///
    /// Without this the rooted model is asymmetric: `(:use commands)` roots its target, so
    /// the bare names import fine, but every explicit `commands/cmd-open` — and every
    /// `(eval 'commands/cmd-open)` behind a late-bound keymap — goes unbound. Rooting is
    /// meant to be *implied* (ADR-070), which has to include the qualified spelling.
    ///
    /// The module part is everything before the **last** `/` (a global's own name never
    /// contains one), so a nested module splits correctly: `editor/treesit/point-forward`
    /// asks about module `editor/treesit`, which no project provides, and is left bare.
    /// An already-rooted `bedit/commands/cmd-open` asks about `bedit/commands` — also not
    /// in the short-name set — so rooting is idempotent. `None` = nothing to root.
    ///
    /// A name bound EXACTLY whose rooted spelling is not bound is left as it is (ADR-604): a
    /// plugin's module `org`, loaded apart from the project's `org`
    /// (`reflect/with-modules-apart`), defines `org/f`, and a late-bound `'org/f` — a keymap
    /// command, a hook — must reach it rather than an unbound `bedit/org/f`. Checked outside
    /// the memo, since a load can bind either name after the first lookup.
    pub(crate) fn root_qualified_ref(&self, sym: Symbol) -> Option<Symbol> {
        // Outside a package there is nothing to root, and no cold state to memoise in.
        let cold = self.cold().filter(|c| c.package_prefix.is_some())?;
        let cached = cold.rooted_ref_ic.borrow().get(&sym).copied();
        let answer = match cached {
            Some(answer) => answer,
            None => {
                let answer = self.root_qualified_ref_uncached(sym);
                cold.rooted_ref_ic.borrow_mut().insert(sym, answer);
                answer
            }
        };
        let rooted = answer?;
        let globals = self.runtime.globals_read();
        if globals.contains_key(&sym) && !globals.contains_key(&rooted) {
            return None;
        }
        Some(rooted)
    }

    /// Could [`root_qualified_ref`](Self::root_qualified_ref) root a name `ns_name/…` — is
    /// a package active whose modules include `ns_name`? Asked without interning `ns_name`:
    /// the compile namespace is the one the resolver passes, so its symbol answers; any
    /// other spelling answers yes whenever a package is active, which only costs the caller
    /// the intern it would have paid anyway.
    pub(crate) fn package_may_root(&self, ns_name: &str) -> bool {
        let Some(cold) = self.cold().filter(|c| c.package_prefix.is_some()) else {
            return false;
        };
        match cold.compile_ns {
            Some(ns) if crate::core::value::symbol_name_ref(ns) == ns_name => {
                cold.package_modules.contains(&ns)
            }
            _ => true,
        }
    }

    /// [`root_qualified_ref`](Self::root_qualified_ref) without the memo — the rule itself.
    fn root_qualified_ref_uncached(&self, sym: Symbol) -> Option<Symbol> {
        let prefix = self.package_prefix()?;
        let name = crate::core::value::symbol_name_ref(sym);
        let split = name.rfind('/')?;
        let module = crate::core::value::intern(&name[..split]);
        if !self
            .cold()
            .is_some_and(|c| c.package_modules.contains(&module))
        {
            return None;
        }
        Some(crate::core::value::intern(&format!(
            "{}/{}",
            crate::core::value::symbol_name_ref(prefix),
            name
        )))
    }

    /// Record the bare names the current-namespace file will define, so the
    /// resolver can qualify forward references. Returns the prior set so the
    /// caller can restore it (loads nest).
    pub fn set_ns_known_names(&mut self, names: HashSet<Symbol>) -> HashSet<Symbol> {
        std::mem::replace(&mut self.cold_mut().ns_known_names, names)
    }

    /// Is `sym` (a bare name) known to be defined in the current namespace's file?
    pub fn ns_knows_name(&self, sym: Symbol) -> bool {
        self.cold().is_some_and(|c| c.ns_known_names.contains(&sym))
    }

    /// Install the per-module forward-ref pre-scan (ADR-223), returning the prior map so
    /// the caller can restore it (loads nest). Keyed by the **bare** module name each
    /// `(defmodule …)` declares — what `%in-ns` receives before rooting.
    pub fn set_ns_known_by_module(
        &mut self,
        map: HashMap<Symbol, HashSet<Symbol>>,
    ) -> HashMap<Symbol, HashSet<Symbol>> {
        std::mem::replace(&mut self.cold_mut().ns_known_by_module, map)
    }

    /// Make module `bare`'s region the active forward-ref set: each `%in-ns` switches
    /// `ns_known_names` to the module it opens, so a bare forward reference qualifies only
    /// against the CURRENT module's defs — the region model that lets several modules
    /// share one file (ADR-223). A no-op when no region is recorded for `bare` (the sticky
    /// REPL path, which has no whole-file pre-scan and relies on `ns_assume_own` instead),
    /// so it never clobbers that path's set.
    pub fn activate_ns_region(&mut self, bare: Symbol) {
        let names = self
            .cold()
            .and_then(|c| c.ns_known_by_module.get(&bare).cloned());
        if let Some(names) = names {
            self.cold_mut().ns_known_names = names;
        }
    }

    /// Compile the next form(s) as a namespace's **own** code with no whole-file
    /// pre-scan available — a runtime `eval`. A file loader scans every form's def
    /// head up front, so a forward reference inside a file has positive evidence
    /// (`ns_known_names`) and qualifies; `eval` sees one form at a time and cannot,
    /// so a reference to a name a *later* `eval` will define is left bare and then
    /// misses the module-qualified global (KI-24). With this set, the resolver's
    /// last resort flips: a bare name that is bound at root/prelude still falls
    /// through (so `+`/`map` keep working), but one bound *nowhere* is taken to be
    /// this namespace's, matching what the file pre-scan would have concluded.
    /// Returns the prior value so the caller can restore it (evals nest).
    pub fn set_ns_assume_own(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.cold_mut().ns_assume_own, on)
    }

    /// Should an otherwise-unresolvable bare name be taken as this namespace's own?
    pub fn ns_assume_own(&self) -> bool {
        self.cold().is_some_and(|c| c.ns_assume_own)
    }

    /// Record one more bare name as defined in the current namespace's file. Used
    /// by the resolver when it qualifies a `def` head whose name the up-front
    /// forward-ref scan missed — a name produced by a *macro* expansion (e.g.
    /// `defserver` → `(def counter …)`), which `scan_def_names` can't see in the
    /// raw form. Registering it before the def's body is resolved lets self-
    /// references (the recursion in `counter`'s loop) qualify to the same name.
    pub fn add_ns_known_name(&mut self, sym: Symbol) {
        self.cold_mut().ns_known_names.insert(sym);
    }

    /// Replace the current file's `(:use …)` import table, returning the prior one
    /// so the caller can restore it (loads nest). Maps bare → [`ImportEntry`].
    pub fn set_imports(&mut self, imports: ImportTable) -> ImportTable {
        std::mem::replace(&mut self.cold_mut().imports, imports)
    }

    /// Every `(:use …)` import in this process, `(bare, entry)`, sorted by bare name —
    /// the read half of [`set_imports`](Self::set_imports), for `%compile-context`.
    pub fn imports_snapshot(&self) -> Vec<(Symbol, ImportEntry)> {
        let mut out: Vec<(Symbol, ImportEntry)> = self
            .cold()
            .map_or_default(|cold| cold.imports.iter().map(|(k, v)| (*k, v.clone())).collect());
        out.sort_by_key(|(bare, _)| crate::core::value::symbol_name(*bare));
        out
    }

    /// Add one imported binding (bare name → qualified global). Used by `%refer`.
    /// The clash-handling in `%refer` (`refer_add`) calls the ambiguity helpers below
    /// instead when a second module contributes the same bare name.
    pub fn add_import(&mut self, bare: Symbol, qualified: Symbol) {
        self.cold_mut()
            .imports
            .insert(bare, ImportEntry::One(qualified));
    }

    /// Add an imported binding, demoting to ambiguous on a clash (ADR-235): a fresh name
    /// becomes `One`; a second module contributing the same name (or a further one on an
    /// already-`Ambiguous` entry) becomes `Ambiguous`; re-adding the identical qualified is
    /// a no-op. The lazy counterpart of `add_import`, sharing `%refer`'s clash semantics so
    /// the checker's import setup agrees with the runtime's. (No shadow warning — that is a
    /// runtime-only concern handled in `refer_add`.)
    pub fn add_import_lazy(&mut self, bare: Symbol, qualified: Symbol) {
        match self.import_entry(bare) {
            Some(ImportEntry::One(existing)) if *existing == qualified => {} // idempotent
            Some(_) => self.mark_import_ambiguous(bare, qualified),
            None => self.add_import(bare, qualified),
        }
    }

    /// The import table's entry for a name, with no word to a check that is recording what it
    /// observes: for building the table. Reading it goes through the two below.
    fn import_entry(&self, bare: Symbol) -> Option<&ImportEntry> {
        self.cold().and_then(|cold| cold.imports.get(bare))
    }

    /// The qualified global a bare name was `(:use …)`-imported to, if it resolves to a
    /// single module. `None` for an unimported name **and** for an ambiguous one — an
    /// ambiguous bare name has no single target, so callers that want a definite import
    /// (aliases, the resolver's happy path) correctly see nothing; use
    /// [`ambiguous_import_of`](Self::ambiguous_import_of) to detect the ambiguous case.
    pub fn import_of(&self, bare: Symbol) -> Option<Symbol> {
        self.rec_check_dep_import_lookup(bare);
        match self.import_entry(bare) {
            Some(ImportEntry::One(q)) => Some(*q),
            _ => None,
        }
    }

    /// Could the current file's import table hold a module alias (`(:alias …)`, keyed
    /// `short/`)? False means no alias lookup can hit, so a qualified reference need not
    /// spell and intern its `prefix/` key to ask. See [`ImportTable`].
    pub fn imports_may_have_aliases(&self) -> bool {
        self.cold().is_some_and(|c| c.imports.may_have_aliases())
    }

    /// Could the current file's import table hold a `(:use-internals …)` grant? False
    /// means no grant lookup can hit. See [`ImportTable`].
    pub fn imports_may_grant_internals(&self) -> bool {
        self.cold().is_some_and(|c| c.imports.may_grant_internals())
    }

    /// The candidate qualified names a bare name is `(:use …)`-imported to from **more
    /// than one** module — `Some(sorted candidates)` iff the name is ambiguous, else
    /// `None`. Used by the resolver to raise a use-site clash error (ADR-235).
    pub fn ambiguous_import_of(&self, bare: Symbol) -> Option<Vec<Symbol>> {
        self.rec_check_dep_import_lookup(bare);
        match self.import_entry(bare) {
            Some(ImportEntry::Ambiguous(v)) => Some(v.clone()),
            _ => None,
        }
    }

    /// Record that a bare name is imported from two modules at once — demote a prior
    /// `One` to `Ambiguous`, or append a further candidate to an existing `Ambiguous`.
    /// Candidates are kept sorted and deduped so the use-site error reads deterministically.
    pub fn mark_import_ambiguous(&mut self, bare: Symbol, candidate: Symbol) {
        let entry = self
            .cold_mut()
            .imports
            .entry_or_insert(bare, ImportEntry::Ambiguous(Vec::new()));
        let mut names = match entry {
            ImportEntry::One(q) => vec![*q],
            ImportEntry::Ambiguous(v) => std::mem::take(v),
        };
        if !names.contains(&candidate) {
            names.push(candidate);
        }
        names.sort_unstable(); // Symbol = u32; deterministic dedup order (the resolver sorts by name when it formats)
        *entry = ImportEntry::Ambiguous(names);
    }

    /// Every `(bare, qualified)` import pair in the current file's table — for the
    /// LSP to offer imported names as bare completion candidates (ADR-065 §6). Only the
    /// unambiguous (`One`) imports; an ambiguous name is not usable bare.
    pub fn imported_pairs(&self) -> Vec<(Symbol, Symbol)> {
        self.cold()
            .map(|c| {
                c.imports
                    .iter()
                    .filter_map(|(&b, e)| match e {
                        ImportEntry::One(q) => Some((b, *q)),
                        ImportEntry::Ambiguous(_) => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    // ===== Definition sites (cross-file xref; ADR-031) =========================

    /// Every recorded def site, for the prelude image (ADR-314) to carry. The imaged boot
    /// evaluates no `def`, so nothing calls [`Heap::note_definition`] there and stdlib
    /// `M-.` would otherwise go dark.
    pub fn def_sites_snapshot(&self) -> Vec<(Symbol, SourceLoc)> {
        self.runtime
            .def_sites_read()
            .iter()
            .map(|(k, v)| (*k, v.clone()))
            .collect()
    }

    /// The recorded def site of every global a `def` may rebind — none the language reserves
    /// (ADR-166) — the sites [`Heap::rebindable_globals`]' values were defined at (ADR-606).
    /// What a host keeps before a load so a global it gives back its old value also reads
    /// as defined where that value was.
    pub fn rebindable_def_sites(&self) -> Vec<(Symbol, SourceLoc)> {
        self.runtime
            .def_sites_read()
            .iter()
            .filter(|&(&sym, _)| !self.runtime.is_sealed(sym))
            .map(|(&sym, loc)| (sym, loc.clone()))
            .collect()
    }

    /// The globals recorded as defined in `path`, under any spelling of it, that a `def` may
    /// rebind.
    pub fn def_sites_in_file(&self, path: &str) -> Vec<(Symbol, SourceLoc)> {
        let absolute = std::path::absolute(path).ok();
        self.rebindable_def_sites()
            .into_iter()
            .filter(|(_, location)| {
                location.file == path
                    || (absolute.is_some() && std::path::absolute(&location.file).ok() == absolute)
            })
            .collect()
    }

    /// Forget `name`'s def site — what a global put back to a value of no recorded site reads.
    pub fn forget_def_site(&self, name: Symbol) {
        self.runtime.def_sites_write().remove(&name);
    }

    /// Reinstate a def site verbatim — the restore half of [`Heap::def_sites_snapshot`].
    /// Unlike `note_definition` this takes the file explicitly rather than reading
    /// `current_file`, because the imaged boot is not "inside" a file when it runs.
    pub fn set_def_site(&self, name: Symbol, loc: SourceLoc) {
        self.runtime.def_sites_write().insert(name, loc);
    }

    /// If `form` is a top-level `def`/`defn`/`defmacro`, record its name's source
    /// location (the [`current_file`] + `pos`). Called by the file loaders on each
    /// *un-expanded* top-level form — before macroexpansion, so `defn`/`defmacro`
    /// (which lower to `def`) are still recognisable by their head and their span
    /// is intact. A no-op when no file is set (e.g. the REPL) or the form isn't a
    /// definition.
    ///
    /// A `(do …)` is descended into: a definer macro like `defrecord`/`defability`
    /// expands to a `do` wrapping several inner `def`/`defn`s (the constructor, its
    /// accessors, the ability's op dispatchers). The loaders call this on the
    /// *expanded* form too, so recording each inner def at the same call-site `pos`
    /// gives those macro-synthesized globals a def-site — otherwise cross-file
    /// goto-definition on a record constructor or ability op finds nothing (ADR-031).
    ///
    /// [`current_file`]: Self::current_file
    pub fn note_definition(&mut self, form: Value, pos: crate::error::Pos) {
        let Some(file) = self.cold().and_then(|c| c.current_file.clone()) else {
            return;
        };
        self.note_definition_with_file(form, &file, pos);
    }

    /// Record `form`'s def-site under `file`, descending into a `(do …)`. Split from
    /// [`note_definition`] so the `do` recursion resolves `current_file` just once.
    fn note_definition_with_file(&mut self, form: Value, file: &str, pos: crate::error::Pos) {
        if let Some(name) = self.def_form_name(form) {
            self.runtime.def_sites_write().insert(
                name,
                SourceLoc {
                    file: file.to_string(),
                    pos,
                },
            );
            return;
        }
        // Not a definer itself — if it's a `(do child…)`, record each child.
        let ValueRef::Pair(p) = form.unpack() else {
            return;
        };
        let ValueRef::Sym(head) = self.car(p).unpack() else {
            return;
        };
        if !crate::symbol_is!(head, kw::DO) {
            return;
        }
        let mut rest = self.cdr(p);
        while let ValueRef::Pair(cell) = rest.unpack() {
            self.note_definition_with_file(self.car(cell), file, pos);
            rest = self.cdr(cell);
        }
    }

    /// The name a top-level `def`/`defn`/`defmacro` form binds, reading the head
    /// and first argument from the *un-expanded* form. `None` for anything else
    /// (including `(def (pattern) …)`, which has no plain name — deferred).
    fn def_form_name(&self, form: Value) -> Option<Symbol> {
        let ValueRef::Pair(p) = form.unpack() else {
            return None;
        };
        let ValueRef::Sym(head) = self.car(p).unpack() else {
            return None;
        };
        if !(crate::symbol_is!(head, kw::DEF)
            || crate::symbol_is!(head, kw::DEF_PRIVATE)
            || crate::symbol_is!(head, kw::DEFN)
            || crate::symbol_is!(head, kw::DEFN_PRIVATE)
            || crate::symbol_is!(head, kw::DEFMACRO))
        {
            return None;
        }
        let ValueRef::Pair(rest) = self.cdr(p).unpack() else {
            return None;
        };
        match self.car(rest).unpack() {
            // Qualify the recorded name to the current namespace (ADR-065) so the
            // def-site key matches the global the resolver will actually define
            // (`foo/name`); a no-op at root or for an already-qualified name.
            // Then rooted exactly as the `def` arm roots its target (ADR-604), so the site
            // is recorded under the global the definition actually binds — a root-escaped
            // `/org/f` inside project `bedit` binds `bedit/org/f`, and its site said `org/f`.
            ValueRef::Sym(name) => {
                let qualified = match self.compile_ns() {
                    Some(ns) => crate::eval::macros::qualify_name(
                        &crate::core::value::symbol_name(ns),
                        name,
                    ),
                    None => name,
                };
                let spelled = crate::core::value::symbol_name(qualified);
                let exact = match spelled.strip_prefix('/') {
                    Some(rest) if !rest.is_empty() => crate::core::value::intern(rest),
                    _ => qualified,
                };
                Some(self.root_qualified_ref(exact).unwrap_or(exact))
            }
            _ => None,
        }
    }

    /// Where `name`'s global definition was loaded from, if recorded. Backs
    /// `(source-location 'name)`. The runtime table (user/project `def`s) takes
    /// precedence over the immutable prelude table, so redefining a prelude name
    /// reports the user's site, not the standard library's.
    pub fn def_site(&self, name: Symbol) -> Option<SourceLoc> {
        self.runtime
            .def_sites_read()
            .get(&name)
            .cloned()
            .or_else(|| self.prelude.def_sites.get(&name).cloned())
    }

    /// Is the global `sym` module-private (ADR-146)? The single predicate every
    /// semantic privacy check consults (see [`RuntimeCode::private`]). A private is
    /// spelled exactly like a public, so every query is the O(1) recorded-set lookup;
    /// callers pre-filter (intra-module refs and granted modules never reach here).
    pub fn is_private(&self, sym: Symbol) -> bool {
        self.runtime.is_private_recorded(sym)
    }

    /// Record the qualified global `sym` as module-private (ADR-146). The public
    /// face of [`RuntimeCode::mark_private`], called by the `%mark-private`
    /// primitive that `defn-`/`def-` emit. Privacy is now a property the def form
    /// declares (recorded here), not one derived from the name.
    pub fn mark_private(&self, sym: Symbol) {
        self.runtime.mark_private(sym);
    }

    /// Record `sym`'s stability metadata (ADR-283) — the public face of
    /// [`RuntimeCode::set_meta`], called by the `%register-meta` primitive a `(meta …)`
    /// form emits.
    pub fn set_name_meta(&self, sym: Symbol, meta: NameMeta) {
        self.runtime.set_meta(sym, meta);
    }

    /// `sym`'s stability metadata, if a `(meta …)` recorded any.
    pub fn name_meta(&self, sym: Symbol) -> Option<NameMeta> {
        self.runtime.meta_of(sym)
    }

    /// A snapshot of this runtime's recorded module-private names. Used once, at
    /// prelude-build time, to capture the privates `%mark-private` recorded in the
    /// builder heap so they can seed each live runtime (the prelude is inserted, not
    /// re-evaluated — see [`RuntimeCode::seeded`]).
    /// Also the *snapshot* half of the `%isolate` bracket — see
    /// [`restore_private_names`](Self::restore_private_names).
    /// A snapshot of this runtime's recorded stability metadata (ADR-283) — the
    /// `(meta …)` facts, the sibling of [`private_names_snapshot`](Self::private_names_snapshot)
    /// and used at the same one place, for the same reason: the prelude is inserted into
    /// each live runtime, not re-evaluated, so a fact recorded by evaluating it in the
    /// builder heap has to be carried across explicitly or it is lost.
    pub fn name_meta_snapshot(&self) -> Vec<(Symbol, NameMeta)> {
        self.runtime
            .meta
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(s, m)| (*s, m.clone()))
            .collect()
    }

    pub fn private_names_snapshot(&self) -> Vec<Symbol> {
        self.runtime
            .private
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .collect()
    }

    /// **Replace** this runtime's recorded module-private set with `names` — the restore
    /// half of [`private_names_snapshot`](Self::private_names_snapshot).
    ///
    /// `%isolate` restores only the global *binding* table, so the Rust-side mark
    /// registries leaked across the boundary: a `defn-`/`def-` evaluated inside an
    /// isolate left its name marked private forever, even though the binding it
    /// described was rolled back. Bracketing the thunk with snapshot/restore fixes that.
    ///
    /// **Replaces, never unions** — that is the whole point. A mark added inside the
    /// isolate must be *dropped*, which a union would keep; and because the isolate also
    /// rolls back the bindings, a mark left behind describes a name that no longer
    /// exists. (`unmark_private` can only undo marks you can enumerate, which the caller
    /// cannot.) Takes the same `Vec<Symbol>` the snapshot produces, so the pair composes
    /// with no conversion.
    pub fn restore_private_names(&self, names: Vec<Symbol>) {
        self.runtime.restore_private(names);
    }
}

#[cfg(test)]
mod rt_position_tests {
    use super::*;
    use crate::error::Pos;

    /// The `(code_gen, index)` of a RUNTIME pair value — the identity
    /// [`RuntimeCode::positions`] is keyed by.
    fn rt_pair(v: Value) -> (usize, usize) {
        match v.unpack() {
            ValueRef::Pair(id) => {
                assert_eq!(id.region(), RUNTIME, "expected a promoted RUNTIME pair");
                (id.code_gen(), id.index())
            }
            _ => panic!("expected a pair"),
        }
    }

    /// Regression: the shared RUNTIME source-position table must be keyed by
    /// **`(code_gen, slab index)`**, not by the bare index.
    ///
    /// The two RUNTIME generations share one index space and a fresh generation starts
    /// its slabs at 0, so once aging is active a `def` into the new generation lands on
    /// the same index as a live form in the retained one. Keyed by index alone, the
    /// second write silently clobbered the first, and `(form-pos …)` — plus every error
    /// message and test-framework line lookup that goes through it — reported a
    /// stranger's position for still-live old-generation code.
    // The synthetic mark (ADR-297) rides the position record, so `promote` carries it: it
    // once lived in a side set beside the LOCAL table, and a promoted form silently lost
    // it — the checker then warned "unused let binding" on destructured names in every
    // loaded file while the LOCAL-heap unit test stayed green.
    #[test]
    fn the_synthetic_mark_survives_promotion() {
        let mut h = Heap::new();
        let pos = Pos { line: 3, col: 7 };
        let generated = h.alloc_pair(Value::int(1), Value::nil());
        h.set_form_pos(generated, pos);
        h.mark_synthetic(generated);
        let written = h.alloc_pair(Value::int(2), Value::nil());
        h.set_form_pos(written, pos);
        assert!(h.is_synthetic(generated));
        assert!(!h.is_synthetic(written));
        let (rg, rw) = (h.promote(generated), h.promote(written));
        assert_eq!(h.form_pos_only(rg), Some(pos), "the position still travels");
        assert!(h.is_synthetic(rg), "…and so does the mark");
        assert!(
            !h.is_synthetic(rw),
            "a form the user wrote stays not-synthetic"
        );
    }

    #[test]
    fn runtime_form_positions_are_keyed_by_generation() {
        let mut h = Heap::new();
        let pos_a = Pos { line: 11, col: 2 };
        let pos_b = Pos { line: 22, col: 4 };

        // A positioned form promoted into the current generation.
        let a = h.alloc_pair(Value::int(1), Value::nil());
        h.set_form_pos(a, pos_a);
        let ra = h.promote(a);
        assert_eq!(h.form_pos_only(ra), Some(pos_a));

        // Age: subsequent promotes land in the other generation, whose slab indices
        // restart at 0 and therefore collide with the retained generation's.
        assert!(h.age_runtime(), "the other generation slot should be empty");
        let b = h.alloc_pair(Value::int(2), Value::nil());
        h.set_form_pos(b, pos_b);
        let rb = h.promote(b);

        let ((gen_a, idx_a), (gen_b, idx_b)) = (rt_pair(ra), rt_pair(rb));
        assert_ne!(
            gen_a, gen_b,
            "the two forms must be in different generations"
        );
        assert_eq!(
            idx_a, idx_b,
            "the test only proves anything if the slab indices actually collide",
        );

        assert_eq!(h.form_pos_only(rb), Some(pos_b), "new-generation position");
        assert_eq!(
            h.form_pos_only(ra),
            Some(pos_a),
            "a promote into the fresh generation overwrote a LIVE old-generation form's \
             recorded position — the RUNTIME position table is keyed by bare slab index",
        );
    }
}
