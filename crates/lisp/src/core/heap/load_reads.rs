//! What a module's load read of other project modules (ADR-964) — child of heap.
//!
//! The project image's partial rebuild reloads a module when something its load READ moved: a
//! global of another module it read at load time, at any call depth, a function of another
//! module it ran (a macro expansion included). The toolchain arms this for a project build with
//! `(%load-reads-watch! "app/")`, naming the root every project module is registered under
//! (ADR-070); each module FILE `reflect/load` then reads opens a frame on this process, and
//! the file's namespace is credited, when it ends, with the modules under that root whose
//! globals were read and whose functions were entered while it was the innermost frame.
//!
//! Two hooks see everything, because the record is per MODULE: the first read of a name is
//! enough. A global read reaches [`Heap::env_get`] on the tree-walker, and on the VM at a
//! site's first execution (its inline cache misses, and a top-level form's sites are all
//! fresh). A function is entered through the tree-walker machine's `enter` because, while a
//! frame is open, a function of a watched module (or of no known module) has no compiled arm
//! and is never skipped as a pass-through ([`Heap::defers_for_load_reads`]). Std code keeps its
//! VM and native arms: it never names a project global, so it reaches project code only by
//! calling a closure value, which the gate sends to the tree-walker. A `use super::*` child,
//! so it reaches `Heap`'s private fields.

use super::*;

/// One open module-file load's reads: the module keys under `root` it read or entered.
pub(crate) struct LoadReadFrame {
    root: std::sync::Arc<str>,
    reads: HashSet<Symbol>,
    /// The registry a [`REGISTRY_READERS`] function entered on this frame is about to read:
    /// its body's read of the registry's global is the read its entry already credited, by
    /// key, so it is not taken for a read of every row.
    reader_pending: Option<Symbol>,
    /// The registry parts the load read: `(registry, printed key)`, `None` for all of it.
    registries_read: HashSet<(Symbol, Option<String>)>,
    /// The parts already in [`Self::registries_read`], by the registry and the keys' structural
    /// hash: a load reads one part over and over (bedit's ownership ledger, once a definition),
    /// so a repeat is answered before its keys are printed. Two distinct parts whose keys hash
    /// alike would record only the first; at 64 bits that is a chance of about 1 in 10^19.
    parts_read_by_hash: HashSet<(Symbol, u64)>,
}

/// The std functions that read a registry's rows, each with the registry's global and which
/// arguments name the path under it that it reads (none: the function reads all of it). While a load
/// records its reads, a call to one runs on the tree-walker and its entry credits the load
/// with the modules that wrote those rows ([`Heap::note_registry_read`]). In the entry hook, not
/// in the readers themselves: a note in `registry/entries` cost every read 50 % outside any
/// build (64 → 98 ns, 2026-12-22), where this costs the check `enter` already makes.
/// `registry_readers_are_bound` holds every name here to a function std defines.
pub(crate) const REGISTRY_READERS: &[(&str, &str, &[usize])] = &[
    ("registry/entries", "registry/*registries*", &[0]),
    // `lookup` reads one row: the registry and the key under it. bedit's ownership ledger has
    // every definition look its own claim up, and a part of the registry alone tied each
    // module to every other.
    ("registry/lookup", "registry/*registries*", &[0, 1]),
    ("registry/ranked", "registry/*registries*", &[0]),
    ("registry/remove", "registry/*registries*", &[0, 1]),
    // A face resolves through its `:inherit` chain, so a read of one is a read of any.
    ("editor/face/face", "editor/face/*faces*", &[]),
    ("editor/face/faces", "editor/face/*faces*", &[]),
    (
        "editor/layers/layers-for-type",
        "editor/layers/*type-layers*",
        &[0],
    ),
];

/// [`REGISTRY_READERS`] interned: `(reader, its module, registry, key argument)`.
static REGISTRY_READER_TABLE: std::sync::LazyLock<Vec<(Symbol, Symbol, Symbol, &'static [usize])>> =
    std::sync::LazyLock::new(|| {
        REGISTRY_READERS
            .iter()
            .map(|&(reader, registry, key)| {
                let module = module_part(reader).expect("a reader is a qualified name");
                (
                    crate::core::value::intern(reader),
                    crate::core::value::intern(module),
                    crate::core::value::intern(registry),
                    key,
                )
            })
            .collect()
    });

/// The registry function `name` of `module` reads and the argument naming its part, when it is
/// a reader. Asked on every closure call while a load records, so the module is compared first:
/// three symbols, where a hash of the name cost a cold build of bedit visibly.
fn registry_reader(
    name: Option<Symbol>,
    module: Option<Symbol>,
) -> Option<(Symbol, &'static [usize])> {
    let module = module?;
    let table = &*REGISTRY_READER_TABLE;
    if !table.iter().any(|&(_, owner, _, _)| owner == module) {
        return None;
    }
    let name = name?;
    table
        .iter()
        .find(|&&(reader, _, _, _)| reader == name)
        .map(|&(_, _, registry, key)| (registry, key))
}

/// The module part of a qualified name: `app/geom` for `app/geom/k`, nil for a bare name.
fn module_part(name: &str) -> Option<&str> {
    name.rfind('/')
        .filter(|&slash| slash > 0)
        .map(|slash| &name[..slash])
}

impl Heap {
    /// Whether a module-file load on this process is recording its reads. One `Cell` read, so
    /// the hooks cost nothing when no project build is running.
    #[inline]
    pub(crate) fn recording_load_reads(&self) -> bool {
        self.recording_load_reads.get()
    }

    /// [`Self::env_get`] for the compiler — macro-head checks and name resolution — whose
    /// lookups are what a module RESOLVES against, not values its load reads: an interface
    /// question the interface digest answers (`%module-interfaces`), so not recorded.
    pub(crate) fn env_get_unrecorded(&self, env: EnvId, sym: Symbol) -> Option<Value> {
        let was = self.recording_load_reads.replace(false);
        let found = self.env_get(env, sym);
        self.recording_load_reads.set(was);
        found
    }

    /// Open a reads frame for a module file this process is about to load, when the runtime is
    /// watching a project root. Returns whether it opened one, for [`Self::close_load_reads`].
    pub(crate) fn open_load_reads(&mut self) -> bool {
        let Some(root) = self.runtime.load_read_root() else {
            return false;
        };
        self.cold_mut()
            .load_read_frames
            .borrow_mut()
            .push(LoadReadFrame {
                root,
                reads: HashSet::new(),
                reader_pending: None,
                registries_read: HashSet::new(),
                parts_read_by_hash: HashSet::new(),
            });
        self.recording_load_reads.set(true);
        true
    }

    /// Close the innermost reads frame. When the load completed and declared module `module`
    /// under the watched root, credit `module` with what it read (itself left out), replacing
    /// whatever an earlier load of it recorded.
    pub(crate) fn close_load_reads(&mut self, module: Option<Symbol>) {
        let frames = &self.cold_mut().load_read_frames;
        let frame = frames.borrow_mut().pop();
        let open = !frames.borrow().is_empty();
        self.recording_load_reads.set(open);
        let (Some(frame), Some(module)) = (frame, module) else {
            return;
        };
        let name = crate::core::value::symbol_name_ref(module);
        if !name.starts_with(&*frame.root) {
            return;
        }
        let mut reads: Vec<Symbol> = frame
            .reads
            .into_iter()
            .filter(|&read| read != module)
            .collect();
        reads.sort_by_key(|read| crate::core::value::symbol_name(*read));
        self.runtime.record_load_reads(module, reads);
        let mut parts: Vec<(Symbol, Option<String>)> = frame.registries_read.into_iter().collect();
        parts.sort_by(|a, b| {
            (crate::core::value::symbol_name_ref(a.0), &a.1)
                .cmp(&(crate::core::value::symbol_name_ref(b.0), &b.1))
        });
        self.runtime.record_load_registry_reads(module, parts);
    }

    /// Credit the innermost frame with `module`, if it is under the watched root.
    fn note_module_read(&self, module: &str) {
        let Some(cold) = self.cold() else {
            return;
        };
        let mut frames = cold.load_read_frames.borrow_mut();
        if let Some(frame) = frames.last_mut()
            && module.starts_with(&*frame.root)
        {
            let key = crate::core::value::intern(module);
            frame.reads.insert(key);
        }
    }

    /// The hook in [`Self::env_get`]: a global read while a frame is open. A name spelled
    /// inside the package (`geom/k` for `app/geom/k`, ADR-070) is credited to the module it
    /// resolves to.
    pub(crate) fn note_global_read(&self, sym: Symbol) {
        let name = crate::core::value::symbol_name_ref(sym);
        // Every data registry is earmuffed: the last byte rules out nearly every read before the
        // table is looked at, on the path every global read of a recorded load takes.
        if name.as_bytes().last() == Some(&b'*')
            && Self::is_data_registry(sym)
            && !self.take_reader_pending(sym)
        {
            self.note_registry_read(sym, &[]);
        }
        let Some(module) = module_part(name) else {
            return;
        };
        let needs_rooting = {
            let Some(cold) = self.cold() else {
                return;
            };
            let frames = cold.load_read_frames.borrow();
            match frames.last() {
                Some(frame) => !name.starts_with(&*frame.root),
                None => return,
            }
        };
        if !needs_rooting {
            self.note_module_read(module);
        } else if let Some(full) = self.root_qualified_ref(sym)
            && let Some(module) = module_part(crate::core::value::symbol_name_ref(full))
        {
            self.note_module_read(module);
        }
    }

    /// A load read registry `sym`'s rows (ADR-964, amended 2026-12-22): the rows under `key`
    /// when one is given (`registry/entries :id` reads one registry of `registry/*registries*`),
    /// else all of them. Kept as the PART read, not as who wrote it: the record's owners say
    /// which modules wrote each entry, and the partial rebuild joins the two once (`std/tool/
    /// project-image.blsp`), where a scan of the writer journal on every read cost a cold
    /// build of bedit 4 % of its instructions. A row another module wrote is read without
    /// running that module's code or naming its globals, so neither of the other two hooks
    /// sees it, and an edit to the writer left the reader's section holding the old rows.
    pub(crate) fn note_registry_read(&self, sym: Symbol, keys: &[Value]) {
        if !self.recording_load_reads() {
            return;
        }
        let Some(cold) = self.cold() else {
            return;
        };
        let mut frames = cold.load_read_frames.borrow_mut();
        let Some(frame) = frames.last_mut() else {
            return;
        };
        let digest = keys.iter().fold(keys.len() as u64, |acc, &key| {
            acc.rotate_left(29) ^ self.hash_value(key)
        });
        if !frame.parts_read_by_hash.insert((sym, digest)) {
            return;
        }
        let part = (!keys.is_empty()).then(|| self.registry_path_key(keys));
        frame.registries_read.insert((sym, part));
    }

    /// Whether `sym` is one of the data registries [`REGISTRY_READERS`] reads: a direct read
    /// of its global (`(get registry/*registries* :id)`) is a read of all its rows. The
    /// kernel's own registries are not among them: the loader reads `*features*` and its
    /// siblings for every module, which would make each load depend on every module loaded
    /// before it; an impl or a method is code, whose entry is the edge.
    fn is_data_registry(sym: Symbol) -> bool {
        REGISTRY_READER_TABLE
            .iter()
            .any(|&(_, _, registry, _)| registry == sym)
    }

    /// The hook in the machine's closure entry: a function `name` of `module` ran on `argv`
    /// while a frame is open. A registry reader also records the part it reads, and answers
    /// the registry: its body has nothing left to show ([`Self::with_load_reads_paused`]).
    pub(crate) fn note_closure_entry(
        &self,
        name: Option<Symbol>,
        module: Option<Symbol>,
        argv: &[Value],
    ) -> Option<Symbol> {
        if let Some(module) = module {
            self.note_module_read(crate::core::value::symbol_name_ref(module));
        }
        let (registry, path) = registry_reader(name, module)?;
        // A reader that reads through another (`registry/lookup` through `registry/entries`):
        // the outer one's entry named the part, and the inner one names a wider one.
        if self.reader_is_pending(registry) {
            return None;
        }
        // Up to the arguments the call passed: `(registry/lookup :id)` with no key reads nothing
        // a key names, so it is read as the registry under `:id`.
        let keys: Vec<Value> = path
            .iter()
            .map_while(|&index| argv.get(index).copied())
            .collect();
        self.note_registry_read(registry, &keys);
        Some(registry)
    }

    /// A reader's body is about to be walked: its read of `registry`'s global is the one its
    /// entry recorded ([`LoadReadFrame::reader_pending`]).
    pub(crate) fn expect_reader_read(&self, registry: Symbol) {
        if let Some(cold) = self.cold()
            && let Some(frame) = cold.load_read_frames.borrow_mut().last_mut()
        {
            frame.reader_pending = Some(registry);
        }
    }

    /// `run` with this process's load-read record paused: a registry reader's compiled body,
    /// whose entry already recorded what it reads, and which runs no project code.
    pub(crate) fn with_load_reads_paused<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        let was = self.recording_load_reads.replace(false);
        let out = run(self);
        self.recording_load_reads.set(was);
        out
    }

    /// Whether a reader of `registry` is being walked and has not read its global yet.
    fn reader_is_pending(&self, registry: Symbol) -> bool {
        self.cold().is_some_and(|cold| {
            cold.load_read_frames
                .borrow()
                .last()
                .is_some_and(|frame| frame.reader_pending == Some(registry))
        })
    }

    /// Whether this read of registry `sym`'s global is the one a reader just entered makes,
    /// clearing it: see [`LoadReadFrame::reader_pending`].
    fn take_reader_pending(&self, sym: Symbol) -> bool {
        let Some(cold) = self.cold() else {
            return false;
        };
        let mut frames = cold.load_read_frames.borrow_mut();
        match frames.last_mut() {
            Some(frame) if frame.reader_pending == Some(sym) => {
                frame.reader_pending = None;
                true
            }
            _ => false,
        }
    }

    /// Arm (`Some("app/")`) or disarm (`None`) the runtime's load-read record.
    pub(crate) fn set_load_read_root(&self, root: Option<&str>) {
        self.runtime.set_load_read_root(root);
    }

    /// Every module a recorded load completed for, with its reads, sorted by module name.
    pub(crate) fn recorded_load_reads(&self) -> Vec<(Symbol, Vec<Symbol>)> {
        self.runtime.load_reads()
    }

    /// Every module a recorded load completed for, with the registry parts it read.
    pub(crate) fn recorded_load_registry_reads(
        &self,
    ) -> Vec<(Symbol, Vec<(Symbol, Option<String>)>)> {
        let mut out: Vec<(Symbol, Vec<(Symbol, Option<String>)>)> = self
            .runtime
            .load_registry_reads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(module, parts)| (*module, parts.clone()))
            .collect();
        out.sort_by_key(|(module, _)| crate::core::value::symbol_name(*module));
        out
    }

    /// Whether closure `id` must run on the tree-walker so a read frame sees what it reads:
    /// a frame is open and the function is not the prelude's and not of a module outside the
    /// watched root. A function of no known module is taken as the project's — it can only be
    /// built by code whose origin was lost, which is never std's sealed code.
    pub(crate) fn defers_for_load_reads(&self, id: ClosureId) -> bool {
        if !self.recording_load_reads() || id.region() == crate::core::value::PRELUDE {
            return false;
        }
        let closure = self.closure(id);
        if registry_reader(closure.name, closure.module).is_some() {
            return true;
        }
        let Some(module) = self.closure(id).module else {
            return true;
        };
        let Some(cold) = self.cold() else {
            return false;
        };
        let frames = cold.load_read_frames.borrow();
        frames.last().is_some_and(|frame| {
            crate::core::value::symbol_name_ref(module).starts_with(&*frame.root)
        })
    }
}

// ── the globals a rebuild wrote (ADR-968) ──────────────────────────────────────
//
// `nest check` keeps a verdict whose recorded facts the rebuild cannot have moved without
// loading the modules the verdict read. A fact is the binding, the declared signature or the
// registry content of a name; the binding and the signature of a name move only when a load
// writes them, and a load may write a name outside its own module (`(def other/x …)`, a `sig`
// for another module's function). So the check watches every write while the rebuild runs,
// on the runtime, because the rebuild loads through the worker pool and every worker shares
// the one globals table.

thread_local! {
    /// Whether this thread is restoring an image section (`%image-load-section`): what that
    /// binds is exactly what the image held, so it moves no fact.
    static RESTORING_IMAGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Held while an image section is being restored: no write under it is recorded.
pub(crate) struct ImageRestoreScope(bool);

impl ImageRestoreScope {
    pub(crate) fn enter() -> Self {
        ImageRestoreScope(RESTORING_IMAGE.with(|restoring| restoring.replace(true)))
    }
}

impl Drop for ImageRestoreScope {
    fn drop(&mut self) {
        RESTORING_IMAGE.with(|restoring| restoring.set(self.0));
    }
}

impl Heap {
    /// Start (`true`) or stop (`false`) the runtime's record of global and declared-signature
    /// writes, discarding what an earlier watch recorded.
    pub(crate) fn watch_global_writes(&self, on: bool) {
        let mut written = self
            .runtime
            .global_writes
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *written = on.then(HashSet::new);
        self.runtime
            .global_writes_on
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// The hook in [`Self::env_define`], [`Self::env_undefine`] and
    /// [`Self::set_declared_sig`]: `sym`'s binding or signature is being written.
    pub(crate) fn note_global_write(&self, sym: Symbol) {
        self.note_global_write_of(sym, false);
    }

    /// [`Self::note_global_write`] for a `def`. An earmuffed global's fact is only that it
    /// is bound (`deps::definition_digest`), so rebinding one that is bound moves nothing:
    /// the registries, which every load rewrites and every check observes, are compared by
    /// their content instead.
    pub(crate) fn note_global_define(&self, sym: Symbol) {
        // Off (every `def` outside a load the checker reads): no name to look at.
        if !self
            .runtime
            .global_writes_on
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        let name = crate::core::value::symbol_name_ref(sym);
        let earmuffed = name
            .rsplit('/')
            .next()
            .is_some_and(|last| last.len() > 2 && last.starts_with('*') && last.ends_with('*'));
        self.note_global_write_of(sym, earmuffed);
    }

    fn note_global_write_of(&self, sym: Symbol, unless_bound: bool) {
        if !self
            .runtime
            .global_writes_on
            .load(std::sync::atomic::Ordering::Relaxed)
            || RESTORING_IMAGE.with(|restoring| restoring.get())
        {
            return;
        }
        let mut guard = self
            .runtime
            .global_writes
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(written) = guard.as_mut() else {
            return;
        };
        if unless_bound && self.runtime.globals_read().contains_key(&sym) {
            return;
        }
        written.insert(sym);
    }

    /// Every name written since the watch began, sorted by name; empty when nothing watches.
    pub(crate) fn global_writes(&self) -> Vec<Symbol> {
        let mut out: Vec<Symbol> = self
            .runtime
            .global_writes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|written| written.iter().copied().collect())
            .unwrap_or_default();
        out.sort_by_key(|sym| crate::core::value::symbol_name(*sym));
        out
    }
}

impl RuntimeCode {
    /// The project root module loads are recording their reads under, if a build armed it.
    pub(crate) fn load_read_root(&self) -> Option<std::sync::Arc<str>> {
        self.load_read_root
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Arm (`Some("app/")`) or disarm (`None`) the recording of module loads' reads.
    fn set_load_read_root(&self, root: Option<&str>) {
        *self
            .load_read_root
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = root.map(Into::into);
    }

    fn record_load_registry_reads(&self, module: Symbol, parts: Vec<(Symbol, Option<String>)>) {
        self.load_registry_reads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(module, parts);
    }

    fn record_load_reads(&self, module: Symbol, reads: Vec<Symbol>) {
        self.load_reads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(module, reads);
    }

    fn load_reads(&self) -> Vec<(Symbol, Vec<Symbol>)> {
        let mut out: Vec<(Symbol, Vec<Symbol>)> = self
            .load_reads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(module, reads)| (*module, reads.clone()))
            .collect();
        out.sort_by_key(|(module, _)| crate::core::value::symbol_name(*module));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::REGISTRY_READERS;
    use crate::Interp;

    /// A row is compared by a digest two loads agree on: plain data by its structural hash, a
    /// closure by its parameters, body forms and captured values, so one made again from the
    /// same source digests alike and an edited one does not (every closure hashes alike under
    /// `%hash`, so an edited hook would compare equal to the old one). What no digest describes
    /// (a table) is nil, taken for changed. Sabotage: hash a closure by `hash_value`, red.
    #[test]
    fn a_row_digest_tells_closures_apart_by_their_source() {
        let mut interp = Interp::new();
        let probe = "(let (make (fn (n) (fn () n))) \
                      [(= (%registry-row-digest {:hook (fn (x) (+ x 1))}) (%registry-row-digest {:hook (fn (x) (+ x 1))})) \
                       (= (%registry-row-digest {:hook (fn (x) (+ x 1))}) (%registry-row-digest {:hook (fn (x) (+ x 2))})) \
                       (= (%registry-row-digest (make 1)) (%registry-row-digest (make 1))) \
                       (= (%registry-row-digest (make 1)) (%registry-row-digest (make 2))) \
                       (%registry-row-digest [(table/new)]) \
                       (int? (%registry-row-digest (failure/with {:status 1} \"x\"))) \
                       (= (%registry-row-digest {:a [1 2] :b #{:k}}) (%registry-row-digest {:b #{:k} :a [1 2]})) \
                       (= (%registry-row-digest {:a [1 2]}) (%registry-row-digest {:a [1 3]}))])";
        let answer = interp.eval_str(probe).expect("the probe runs");
        assert_eq!(
            crate::syntax::printer::print(&interp.heap, answer),
            "[true false true false nil true true false]"
        );
    }

    /// A closure that calls itself holds itself, so its digest has to stop at the reference back:
    /// walked on, it ends as nil, which a partial rebuild takes for changed, or overflows a
    /// thread's stack. Nesting too deep to walk is nil, whatever the stack.
    /// Sabotage: drop the `open_closures` check, or the depth check, and this goes red.
    #[test]
    fn a_row_digest_ends_on_a_closure_that_holds_itself() {
        let mut interp = Interp::new();
        let probe = "(let (down (fn (step) (letrec (walk-down (fn (n) (if (= n 0) step (walk-down (- n step))))) walk-down)) \
                           both (fn (last) (letrec (evens (fn (n) (if (= n 0) last (odds (- n 1)))) \
                                                    odds (fn (n) (if (= n 0) nil (evens (- n 1))))) {:evens evens :odds odds})) \
                           nested (fn (levels) (reduce (range levels) [] (fn (acc _) [acc])))) \
                      [(int? (%registry-row-digest (down 1))) \
                       (= (%registry-row-digest (down 1)) (%registry-row-digest (down 1))) \
                       (= (%registry-row-digest (down 1)) (%registry-row-digest (down 2))) \
                       (int? (%registry-row-digest (both 1))) \
                       (= (%registry-row-digest (both 1)) (%registry-row-digest (both 1))) \
                       (= (%registry-row-digest (both 1)) (%registry-row-digest (both 2))) \
                       (int? (%registry-row-digest (nested 500))) \
                       (%registry-row-digest (nested 50000))])";
        let answer = interp.eval_str(probe).expect("the probe runs");
        assert_eq!(
            crate::syntax::printer::print(&interp.heap, answer),
            "[true true false true true false true nil]"
        );
    }

    /// Every reader the table names is a function std defines, taking the argument the table
    /// reads the registry's part from, and every registry is a global std binds to a table:
    /// a rename on either side would otherwise leave the edge silently unrecorded.
    /// Sabotage: misspell an entry and this goes red.
    #[test]
    fn registry_readers_are_bound() {
        let mut interp = Interp::new();
        for &(reader, registry, path) in REGISTRY_READERS {
            let probe = format!(
                "[(fn? {reader}) (or (map? (reflect/bound-value '{registry})) (list? (reflect/bound-value '{registry})))]"
            );
            let answer = interp
                .eval_str(&probe)
                .unwrap_or_else(|e| panic!("{reader}: {e:?}"));
            let printed = crate::syntax::printer::print(&interp.heap, answer);
            assert_eq!(printed, "[true true]", "{reader} reading {registry}");
            if let Some(&index) = path.iter().max() {
                let arity = interp
                    .eval_str(&format!("(count (first (reflect/arglists {reader})))"))
                    .unwrap_or_else(|e| panic!("{reader} arglists: {e:?}"));
                let printed = crate::syntax::printer::print(&interp.heap, arity);
                let params: usize = printed.parse().unwrap_or(0);
                assert!(
                    index < params,
                    "{reader} has no argument {index}: {printed}"
                );
            }
        }
    }
}
