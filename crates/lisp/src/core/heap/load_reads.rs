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

    /// The hook in the machine's closure entry: a function of `module` ran while a frame is
    /// open.
    pub(crate) fn note_closure_entry(&self, module: Option<Symbol>) {
        if let Some(module) = module {
            self.note_module_read(crate::core::value::symbol_name_ref(module));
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

    /// Whether closure `id` must run on the tree-walker so a read frame sees what it reads:
    /// a frame is open and the function is not the prelude's and not of a module outside the
    /// watched root. A function of no known module is taken as the project's — it can only be
    /// built by code whose origin was lost, which is never std's sealed code.
    pub(crate) fn defers_for_load_reads(&self, id: ClosureId) -> bool {
        if !self.recording_load_reads() || id.region() == crate::core::value::PRELUDE {
            return false;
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
