//! The environment chain and the global bindings — child of heap.
//!
//! Two halves of *name resolution*, in the order a lookup walks them. First the LOCAL
//! environment chain: real frames are always LOCAL, and the chain bottoms out at the
//! sentinel [`EnvId::GLOBAL`]. Then the shared global table under `runtime.globals` —
//! `def` and its rebinding generation, the per-process global-read cache and the epoch a
//! JIT'd guard loads, the registry ops (`registry_update`/`_cas`/`_member`), dynamic-variable
//! binding stacks, `sig` declarations, and the globals snapshot/restore that `%isolate`
//! rolls back. It closes with the ADR-119 Phase-2 dependency recorder, which is per-process
//! precisely because it observes globals. A `use super::*` child, so it reaches `Heap`'s
//! private fields.

use super::*;
use crate::core::registries as reg;

/// A declaration [`Heap::take_declarations`] took out of the store, whole enough to put back.
pub(crate) struct TakenDeclaration {
    pub(crate) name: Symbol,
    form: crate::process::Message,
    declarer: Option<Symbol>,
}

impl Heap {
    // ===== Environment chain ====================================================
    //
    // Real env frames are always LOCAL. The global scope is the sentinel
    // [`EnvId::GLOBAL`], which routes to the shared `runtime.globals` table; a
    // top-level frame's parent chain bottoms out there. (During prelude *build*
    // the global is instead a real local root frame with no parent.)

    pub(super) fn env_frame(&self, env: EnvId) -> &EnvFrame {
        // `EnvId::GLOBAL` is a sentinel (region bits `0b11`) — there is no
        // frame to return; the global scope routes through
        // `runtime.globals_read()` instead. Callers MUST short-circuit
        // GLOBAL before reaching here (every walker does — see `env_get`).
        // A clear assert when that invariant slips, rather
        // than the `_ => unreachable!()` arm catching it via the
        // undefined-region byte.
        assert!(
            env != EnvId::GLOBAL,
            "env_frame called with EnvId::GLOBAL — global scope has no frame; \
             use env_get / globals_read instead",
        );
        match env.region() {
            LOCAL if env.is_old() => {
                #[cfg(debug_assertions)]
                self.check_epoch_aged(true, env.generation(), env.index(), "env_frame", env.0);
                &self.old().envs[env.index()]
            }
            LOCAL => {
                #[cfg(debug_assertions)]
                self.check_epoch_aged(false, env.generation(), env.index(), "env_frame", env.0);
                &self.local.envs[env.index()]
            }
            RUNTIME => self
                .code_gen_ref(env.code_gen())
                .envs
                .get(env.index())
                .expect("runtime env frame")
                .get()
                .expect("runtime env read before promote filled its slot"),
            _ => unreachable!("env frames live only in the local or runtime region"),
        }
    }

    /// A captured frame's parent link and a borrow of its bindings — no copy.
    /// Used to *serialize* a closure's captured environment into a `Message`
    /// (cross-process / cross-node), mirroring what [`Self::promote_env`] reads
    /// to share it within a runtime. `EnvId::GLOBAL` has no frame (it routes to
    /// the shared global table), so the walk stops there — globals resolve on
    /// the receiver, never travel. The borrow is tied to `&self` (the LOCAL slab
    /// or the stable-ref RUNTIME boxcar), so callers walk a chain without cloning.
    pub fn env_frame_ref(&self, env: EnvId) -> (Option<EnvId>, &[(Symbol, Value)]) {
        let frame = self.env_frame(env);
        let parent = frame.parent;
        (parent, frame.vars.as_slice())
    }

    /// The name `env`'s *immediate* frame binds to `val`, if any — used by the VM's
    /// self-call optimization to recognise a `letrec` self-recursive closure: its
    /// captured frame binds its own name to itself (the `MakeClosure` self-name
    /// `env_define`). Scans the frame only (not parents), newest binding first (so
    /// the self-binding, pushed last, wins). `None` when nothing in the frame is
    /// `val` — e.g. a global-capturing closure, which resolves its name via the
    /// global table rather than a captured binding.
    pub fn env_frame_self_name(&self, env: EnvId, id: ClosureId) -> Option<Symbol> {
        let (_, vars) = self.env_frame_ref(env);
        vars.iter()
            .rev()
            .find(|(_, v)| matches!(v.unpack(), ValueRef::Fn(fid) if fid == id))
            .map(|(s, _)| *s)
    }

    pub fn new_env(&mut self, parent: Option<EnvId>) -> EnvId {
        let idx = self.local.envs.len();
        self.local.envs.push(EnvFrame {
            vars: EnvVars::new(),
            parent,
        });
        EnvId::local_gen(idx, self.local_epoch)
    }

    /// A closure's capture frame under the global scope: `names[i]` bound to the i-th of the
    /// top `names.len()` roots, which are popped. Built whole, in one push: the frame is
    /// fresh and LOCAL, so none of [`Self::env_define`]'s global or tenured-frame cases can
    /// apply, and the per-binding dispatch through it was most of a closure's construction
    /// (`MakeClosure`, on the VM and in native code alike).
    pub(crate) fn capture_env(&mut self, names: &[Symbol]) -> EnvId {
        let top = self.roots_len();
        let first = top - names.len();
        let vars: EnvVars = names
            .iter()
            .enumerate()
            .map(|(index, &name)| (name, self.root_at(first + index)))
            .collect();
        self.truncate_roots(first);
        let idx = self.local.envs.len();
        self.local.envs.push(EnvFrame {
            vars,
            parent: Some(self.global()),
        });
        EnvId::local_gen(idx, self.local_epoch)
    }

    /// Is `sym` bound in a LEXICAL frame of `env`'s chain — a local, not a global? Cold:
    /// an error path names a local callee with it.
    pub(crate) fn is_lexically_bound(&self, env: EnvId, sym: Symbol) -> bool {
        let mut cur = Some(env);
        while let Some(e) = cur {
            if e == EnvId::GLOBAL {
                return false;
            }
            let frame = self.env_frame(e);
            if frame.vars.iter().any(|&(s, _)| s == sym) {
                return true;
            }
            cur = frame.parent;
        }
        false
    }

    /// Does a read of `sym` in `env` reach the GLOBAL scope — is `env` the global scope, or a
    /// closure's env none of whose lexical frames binds `sym`? Then the read may be served by
    /// the site's inline cache, as it is at top level: [`Self::env_get`] would walk the same
    /// frames, find nothing, and end in the global table.
    ///
    /// The inline caches were consulted under the global env only, so every named call and
    /// every global read INSIDE a closure that captures a local walked the chain and hashed
    /// the name on each execution (and a call then looked its arm up by hash as well) — the
    /// body of every `(fn …)` handed to `map`, `fold` or `seq/mapv`. The frames are checked
    /// on each read, not once: a frame can gain a name after the closure was made
    /// (`env_define`), and two instances of one closure share the site.
    #[inline]
    pub(crate) fn reads_global(&self, env: EnvId, sym: Symbol) -> bool {
        env == self.global || !self.is_lexically_bound(env, sym)
    }

    pub fn env_get(&self, env: EnvId, sym: Symbol) -> Option<Value> {
        crate::perf_bump!(env_get);
        let mut cur = Some(env);
        while let Some(e) = cur {
            crate::perf_bump!(env_hops);
            if e == EnvId::GLOBAL {
                // ADR-964: a project build's module load notes what it reads.
                if self.recording_load_reads() {
                    self.note_global_read(sym);
                }
                // A dynamic var resolves to its innermost active `binding`, if
                // any, before the shared global default. The stack is empty
                // unless a `binding` is in scope, so this costs nothing on the
                // ordinary path; when active it shadows only at the global level
                // (dynamic vars are never lexically bound).
                if let Some(v) = self.dynamics.lookup(sym) {
                    return Some(v);
                }
                return self.global_lookup_cached(sym);
            }
            let frame = self.env_frame(e);
            // Scan from the end: a later binding shadows an earlier same-named one.
            if let Some(&(_, v)) = frame.vars.iter().rev().find(|&&(s, _)| s == sym) {
                return Some(v);
            }
            cur = frame.parent;
        }
        None
    }

    /// The global `sym` itself, whatever a `binding` in force has it mean: for who asks whether
    /// a name is DEFINED. A bound value is the running code's for a while and no definition.
    pub(crate) fn global_beneath_bindings(&self, sym: Symbol) -> Option<Value> {
        self.global_lookup_cached(sym)
    }

    /// Read the `k`-th captured lexical (`#3` lexical addressing). Fast path: when the
    /// captured env is a **flat frame** whose `vars[k]` is exactly `name` — the VM-built
    /// closure's snapshot, the common case — return it by direct index, no symbol scan or
    /// chain walk. Fallback: a chained / tree-walker env (or a shadowed misalignment)
    /// resolves by name through [`env_get`] (correct, the old cost). `name` makes the fast
    /// path self-verifying, so the two engines stay in lockstep (the differential gate).
    #[inline]
    pub fn capture_value(&self, env: EnvId, k: usize, name: Symbol) -> Value {
        if env != EnvId::GLOBAL {
            let frame = self.env_frame(env);
            if let Some(&(s, v)) = frame.vars.get(k) {
                // Fast path only if `vars[k]` is `name` AND is its **last** binding in
                // this frame — i.e. exactly what `env_get`'s reverse scan returns. A
                // `letrec` env binds a name twice (a nil placeholder + the wired value),
                // so a bare forward index would read the placeholder; the no-later-dup
                // check rejects that and falls through to `env_get` (correct for both).
                if s == name && !frame.vars[k + 1..].iter().any(|&(s2, _)| s2 == name) {
                    return v;
                }
            }
        }
        self.env_get(env, name).unwrap_or(Value::nil())
    }

    /// The distinct lexical names bound along `env`'s frame chain, innermost-first,
    /// stopping at the global scope (whose names are runtime globals, not lexicals).
    /// Used by the compiling VM (ADR-076 §2c): a nested `(fn …)` must snapshot the
    /// enclosing lexical environment it closes over, so the compiler asks which
    /// names that env actually binds. The set is a static property of the closure's
    /// definition site (every instance of the same source closure binds the same
    /// names), so it's safe to derive once and bake into the cached body.
    pub fn env_chain_names(&self, env: EnvId) -> Vec<Symbol> {
        let mut names: Vec<Symbol> = Vec::new();
        let mut cur = env;
        let mut depth = 0;
        while cur != EnvId::GLOBAL && (cur.region() == LOCAL || cur.region() == RUNTIME) {
            let frame = self.env_frame(cur);
            for &(s, _) in frame.vars.iter() {
                if !names.contains(&s) {
                    names.push(s);
                }
            }
            match frame.parent {
                Some(p) => cur = p,
                None => break,
            }
            depth += 1;
            if depth > 10_000 {
                break; // safety belt — env chains shouldn't be this deep
            }
        }
        names
    }

    /// Resolve a name in the shared global table, going through this process's
    /// [`global_ic`](Self::global_ic) inline cache. On a version match the cached
    /// (immovable PRELUDE/RUNTIME) handle is returned without touching the
    /// `RwLock`; otherwise the locked table is read and the entry re-stamped.
    /// Only reached after the local chain and dynamics have missed, so it never
    /// shadows a lexical or dynamic binding. An *unbound* name isn't cached (so it
    /// resolves the moment it's later `def`'d).
    #[inline]
    fn global_lookup_cached(&self, sym: Symbol) -> Option<Value> {
        let cur = self.runtime.version.load(Ordering::Relaxed);
        if let Some(&(ver, val)) = self.global_ic.borrow().get(&sym)
            && ver == cur
        {
            return Some(val);
        }
        // KI-135 / ADR-344: a name this process's OPEN module load has defined but not yet
        // published — checked BEFORE the table, because a load may REBIND a live name (the
        // image branch's `(def- *std-regs* …)` tables exist live as nil, and the loader must
        // read its own value, or its dependency edges read as none and nothing it needs
        // loads). Only a process with a frame open pays the probe; every other process's
        // lookup falls straight through to the table. Cached like a table hit: a staged
        // rebind and the publish both bump `version`.
        match self.staged_lookup(sym) {
            Some(Some(val)) => {
                self.global_ic.borrow_mut().insert(sym, (cur, val));
                return Some(val);
            }
            // The open load removed it (`reflect/undef`, ADR-391): unbound for the loader
            // until the frame publishes, whatever the table still holds.
            Some(None) => return None,
            None => {}
        }
        if let Some(val) = self.runtime.globals_read().get(&sym).copied() {
            self.global_ic.borrow_mut().insert(sym, (cur, val));
            return Some(val);
        }
        // ADR-070: an intra-package qualified reference resolves through its rooted name
        // (`commands/cmd-open` → `bedit/commands/cmd-open`). Only on the MISS path, so an
        // ordinary hit pays nothing; `root_qualified_ref` memoizes the symbol→symbol answer, and
        // the resolved value is cached under the ORIGINAL symbol, so a hot reference costs
        // the same as any other after the first lookup.
        let rooted = self.root_qualified_ref(sym)?;
        let val = self.runtime.globals_read().get(&rooted).copied();
        if let Some(val) = val {
            self.global_ic.borrow_mut().insert(sym, (cur, val));
        }
        val
    }

    // ===== Global bindings (RUNTIME) ============================================

    /// The current global-binding **epoch** — bumped on every `def`/`defmacro`
    /// (and hot-reload) via `runtime.version`. The compiling VM stamps it into a
    /// `Node::Prim2`'s inline-op guard at compile time and re-validates against it
    /// at run time, so a primitive baked inline (`+` → inline `i64` add) self-heals
    /// to the general call path the moment the operator is redefined. Mirrors the
    /// version `global_lookup_cached` already keys the symbol inline-cache on.
    pub fn global_epoch(&self) -> u64 {
        self.runtime.code_epoch.load(Ordering::Relaxed)
    }

    /// A handle naming this heap's runtime, for a cache that outlives one check and must
    /// know whether a later heap shares its runtime ([`Heap::is_runtime`]). Weak, so it keeps
    /// no runtime alive — only its address from being reused.
    pub(crate) fn runtime_handle(&self) -> std::sync::Weak<RuntimeCode> {
        Arc::downgrade(&self.runtime)
    }

    /// Does `handle` ([`Heap::runtime_handle`]) name this heap's runtime?
    pub(crate) fn is_runtime(&self, handle: &std::sync::Weak<RuntimeCode>) -> bool {
        std::ptr::eq(handle.as_ptr(), Arc::as_ptr(&self.runtime))
    }

    /// How many times RUNTIME code handles have been rewritten in this runtime (see
    /// `RuntimeCode::relocations`): equal readings bracket a span in which a recorded code
    /// handle kept denoting the same object.
    pub fn code_relocations(&self) -> u64 {
        self.runtime.relocations.load(Ordering::Acquire)
    }

    /// Address of the global-epoch counter (`runtime.version`), so JIT'd code can read the
    /// epoch with a **raw load** instead of an FFI *call* on every loop
    /// back-edge / linked call (the call was ~20% of a hoisted-global loop like `loop`). The
    /// counter is an `AtomicU64` living in the `Arc<RuntimeCode>` — a stable address for the
    /// process (`runtime_collect` mutates `version` in place via `Arc::get_mut`, never replaces
    /// the `Arc`), so a JIT'd arm fetches this once at entry and loads through it each iteration.
    /// A plain `u64` load matches the `Relaxed` atomic load (a plain `mov` on the host); the
    /// guard only needs to *eventually* observe a concurrent `def`'s bump, which it does.
    /// It is a formal data race in the abstract model (a plain load vs the writers'
    /// `fetch_add(Relaxed)`), but a benign one on every supported target — and not even
    /// ThreadSanitizer-observable, since TSan instruments rustc-compiled code, not the
    /// Cranelift-JIT'd machine code that performs this load. An atomic op here would buy
    /// nothing on these targets and reinstate the FFI cost, so the plain load stays.
    #[cfg(feature = "jit")]
    pub(crate) fn global_epoch_ptr(&self) -> *const u64 {
        &self.runtime.code_epoch as *const AtomicU64 as *const u64
    }

    /// The rebinding generation of global `sym`: strictly increasing across `def`s of
    /// that name, 0 for a name never `def`'d in this runtime (a prelude binding, or an
    /// unbound one). See `RuntimeCode::global_generations`.
    pub fn global_generation(&self, sym: Symbol) -> u64 {
        self.runtime
            .global_generations
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&sym)
            .copied()
            .unwrap_or(0)
    }

    /// The runtime's global generation now (ADR-603): every later `def` or removal of a
    /// global stamps it with a greater one (`RuntimeCode::global_generations`).
    pub fn runtime_generation(&self) -> u64 {
        self.runtime.version.load(Ordering::Relaxed)
    }

    /// Every global stamped after `generation` — defined, redefined or removed since
    /// (ADR-603). One pass over the stamps; no value is read.
    pub fn rebound_since(&self, generation: u64) -> Vec<Symbol> {
        self.runtime
            .global_generations
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|&(_, &stamped)| stamped > generation)
            .map(|(&sym, _)| sym)
            .collect()
    }

    /// Every global a `def` may rebind — none the language reserves (ADR-166: the prelude, a
    /// builtin, an embedded std module) — with its value now (ADR-606). The table read once
    /// under its lock; the values are `Copy` handles. What a host compares a load against to
    /// learn the value each global the load rebound held before it, however the load spelled
    /// or generated the name.
    pub fn rebindable_globals(&self) -> Vec<(Symbol, Value)> {
        self.runtime
            .globals_read()
            .iter()
            .filter(|&(&sym, _)| !self.runtime.is_sealed(sym))
            .map(|(&sym, &value)| (sym, value))
            .collect()
    }

    /// Is `sym` bound in the global table (prelude + user `def`s)? An authoritative,
    /// non-racy read of `runtime.globals` (which is seeded with the prelude). Used by
    /// the unbound-symbol diagnostic to tell a *spuriously*-unbound known global (the
    /// fan-out race) apart from a genuinely-undefined name (a typo) — so the
    /// scheduler-race hint only fires for the former.
    pub fn global_defined(&self, sym: Symbol) -> bool {
        self.runtime.globals_read().get(&sym).is_some()
    }

    /// Is `sym` **reserved** — a name the language itself ships (prelude, builtin, or
    /// embedded std module)? A global `def` of one is refused (ADR-166); the caller
    /// raises, because that is where a user-facing error belongs. Always false while
    /// this process is loading an embedded module, which is the one context allowed to
    /// (re)define its own surface.
    pub fn is_reserved_global(&self, sym: Symbol) -> bool {
        !self.in_module_load() && self.runtime.is_sealed(sym)
    }

    /// Is `sym` a name the language itself ships, whatever is loading — the test a module's
    /// definition of a bare name is held to (ADR-735). Unlike [`is_reserved_global`], true
    /// while an embedded module loads too: a std module shadowing a root name declares it
    /// like any other.
    ///
    /// [`is_reserved_global`]: Self::is_reserved_global
    pub fn is_root_name(&self, sym: Symbol) -> bool {
        self.runtime.is_sealed(sym)
    }

    /// Reserve `sym`, so a later user `def` of it is refused. Called for every global
    /// an embedded module defines while loading.
    pub fn reserve_global(&self, sym: Symbol) {
        self.runtime.seal(sym);
    }

    /// True while this process is loading an embedded std module.
    pub fn in_module_load(&self) -> bool {
        self.cold().is_some_and(|c| c.module_load_depth > 0)
    }

    /// Enter/leave an embedded-module load. Paired by `%load-module-source`, which
    /// decrements even when the load throws — a leaked exemption would silently
    /// un-reserve the language.
    pub fn enter_module_load(&mut self) {
        self.cold_mut().module_load_depth += 1;
    }
    pub fn leave_module_load(&mut self) {
        let d = &mut self.cold_mut().module_load_depth;
        *d = d.saturating_sub(1);
    }

    /// KI-134/KI-135: is this process inside a `%with-load-journal` — a `require-one` load —
    /// and not in the one place a load-time write must NOT be staged (a registry update's own
    /// whole-map write-back, a restore's replay)? While true, a global define or registry
    /// update lands in the innermost open [`LoadStage`] rather than the shared table.
    pub fn in_journalled_load(&self) -> bool {
        self.cold()
            .is_some_and(|c| !c.load_stages.is_empty() && !c.journal_suppressed)
    }

    /// Open a module load: push a staging frame (ADR-344). Everything the load defines or
    /// registers goes into it; [`Self::publish_module_load`] installs it, or
    /// [`Self::discard_module_load`] drops it when the load throws. RUNTIME compaction is
    /// held off for the frame's life, as `snapshot_globals` holds it off for a snapshot: the
    /// frame holds promoted handles that are not yet on the shared graph.
    pub fn enter_journalled_load(&mut self, direct: bool) {
        self.begin_rt_collect_block();
        // A `load` reached from inside a `require`'s frame IS that require's load — the
        // module is a runtime-wide fact whichever primitive read the file — so only an
        // outermost frame can be direct.
        let outermost = self.cold().is_none_or(|c| c.load_stages.is_empty());
        self.cold_mut().load_stages.push(LoadStage {
            direct: direct && outermost,
            ..LoadStage::default()
        });
    }

    /// A load threw: drop its frame. Nothing it defined or registered ever reaches the
    /// shared table — a broken module leaves no half-module behind.
    pub fn discard_module_load(&mut self) {
        if self.cold_mut().load_stages.pop().is_some() {
            // The loader's own lookups cached the staged values (`global_lookup_cached` keys
            // its cache on `version`), and an arm it ran may have baked one in: both must
            // re-read now that the frame is gone.
            self.runtime.version.fetch_add(1, Ordering::Relaxed);
            self.runtime.code_epoch.fetch_add(1, Ordering::Relaxed);
            self.end_rt_collect_block();
        }
    }

    /// A name one of this process's open loads defined (`Some(Some(value))`) or removed
    /// (`Some(None)`, ADR-391), innermost first; `None` when no open load touched it.
    fn staged_lookup(&self, sym: Symbol) -> Option<Option<Value>> {
        let cold = self.cold()?;
        cold.load_stages.iter().rev().find_map(|st| {
            if let Some(&val) = st.bindings.get(&sym) {
                Some(Some(val))
            } else if st.removed.contains(&sym) {
                Some(None)
            } else {
                None
            }
        })
    }

    /// The index of the innermost open load that defined `sym`, if any.
    fn staged_frame_of(&self, sym: Symbol) -> Option<usize> {
        let cold = self.cold()?;
        cold.load_stages
            .iter()
            .rposition(|st| st.defined.contains(&sym) && st.bindings.contains_key(&sym))
    }

    /// Rebuild every open frame's VIEW of registry `sym` — its staged binding for a registry
    /// it registered into but did not define — as the live value with the frame's own staged
    /// ops re-applied, outermost frame first. Called once a write reaches the live table
    /// behind a frame's back (a nested load's publish, a live swap): a stale view would hide
    /// that write from the loading process until its own load published.
    fn refresh_registry_views(&mut self, sym: Symbol) {
        let depth = self.cold().map_or(0, |c| c.load_stages.len());
        let mut base = self.runtime.globals_read().get(&sym).copied();
        for idx in 0..depth {
            let stage = &self.cold().expect("open load").load_stages[idx];
            if stage.defined.contains(&sym) || !stage.bindings.contains_key(&sym) {
                continue;
            }
            let ops: Vec<LoadWrite> = stage
                .writes
                .iter()
                .filter(|w| matches!(w, LoadWrite::Registry { sym: s, .. } if *s == sym))
                .cloned()
                .collect();
            let mut view = base.unwrap_or(Value::nil());
            for w in ops {
                if let LoadWrite::Registry { op, path, val, .. } = w
                    && let Some(next) = self.registry_next(view, op, &path, val)
                {
                    view = next;
                }
            }
            let view = self.promote_global(view);
            self.cold_mut().load_stages[idx].bindings.insert(sym, view);
            base = Some(view);
        }
        self.runtime.version.fetch_add(1, Ordering::Relaxed);
        self.runtime.code_epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// Every value an open load of this process holds unpublished — collector roots for
    /// exactly the window they are not on the shared graph.
    ///
    /// The staged WRITES count as well as the bindings: a registry write carries its path
    /// and its value until the frame publishes. Left out, a process partway through a load
    /// answered a drain as holding nothing, the generation was freed, and the publish
    /// applied a registry write whose path named a freed string (KI-474).
    pub(crate) fn staged_values(&self) -> impl Iterator<Item = Value> + '_ {
        self.cold()
            .into_iter()
            .flat_map(|c| c.load_stages.iter())
            .flat_map(|stage| {
                let written = stage.writes.iter().flat_map(|write| {
                    let (path, value): (&[Value], Option<Value>) = match write {
                        LoadWrite::Define { val, .. } => (&[], Some(*val)),
                        LoadWrite::Registry { path, val, .. } => (path.as_slice(), Some(*val)),
                        LoadWrite::Undefine { .. } => (&[], None),
                    };
                    path.iter().copied().chain(value)
                });
                stage.bindings.values().copied().chain(written)
            })
    }

    /// Is `sym` one of the registries loads coordinate THROUGH, written live even while a
    /// load is staged? Which ones is policy — the prelude's `*live-registries*` set, defined
    /// beside them (`std/prelude/modules.blsp`) — so it is read from the table here, never
    /// staged and never cached: it is a prelude binding and does not change.
    fn is_live_coordination_registry(&self, sym: Symbol) -> bool {
        static LIVE: std::sync::OnceLock<Symbol> = std::sync::OnceLock::new();
        let live = *LIVE.get_or_init(|| crate::core::value::intern(reg::LIVE_REGISTRIES));
        let set = self.runtime.globals_read().get(&live).copied();
        match set.map(|v| v.unpack()) {
            Some(ValueRef::Set(id)) => self.map_get(id, Value::Sym(sym)).is_some(),
            _ => false,
        }
    }

    /// A load completed: publish its frame (ADR-344). Under `registry_lock` — no registry
    /// read-modify-write interleaves — every staged registry op is re-applied to the LIVE
    /// table (a concurrent process may have registered into the same registry meanwhile),
    /// every value is re-homed into the current generation under the promote guard, and the
    /// whole set lands under ONE write of the globals table: a reader sees the module
    /// entirely or not at all. The writes are journalled for the KI-134 replay here, at the
    /// moment they land, with the same before/after check `env_define` makes.
    pub fn publish_module_load(&mut self) {
        let Some(stage) = self.cold_mut().load_stages.pop() else {
            return;
        };
        let direct = stage.direct;
        let rt = self.runtime.clone();
        let _registry = rt.registry_lock.lock().unwrap_or_else(|e| e.into_inner());
        // Resolve every write to the value it will bind. A registry op reads the LIVE
        // registry (the journal shape KI-134 settled on: replay the OPERATION, never a whole
        // map). `promote` takes the promote guard per value and must not nest inside the
        // guard held below, so this pass runs first.
        let mut pending: Vec<(Symbol, Option<Value>, LoadWrite)> =
            Vec::with_capacity(stage.writes.len());
        let mut staged_regs: std::collections::HashMap<Symbol, Value> =
            std::collections::HashMap::new();
        for w in stage.writes {
            match w {
                LoadWrite::Define { sym, val } => {
                    // A registry op later in this load builds on the map this load bound
                    // (`(defonce *reg* {})`, a swap, then an op — in any order).
                    staged_regs.insert(sym, val);
                    pending.push((sym, Some(val), LoadWrite::Define { sym, val }));
                }
                LoadWrite::Registry {
                    sym,
                    op,
                    path,
                    val,
                    writer,
                    guard,
                } => {
                    // Later ops on one registry within this load build on the earlier ones'
                    // result, not on the live value again.
                    let cur = staged_regs
                        .get(&sym)
                        .copied()
                        .or_else(|| self.runtime.globals_read().get(&sym).copied())
                        .unwrap_or(Value::nil());
                    let mut writers = rt
                        .registry_writers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if !self.writer_guard_holds(&writers, sym, op, &path, val, cur, guard) {
                        continue;
                    }
                    if let Some(next) = self.registry_next(cur, op, &path, val) {
                        // ADR-582: the writer journal changes HERE, for an op that applies —
                        // never at staging, which a declined op or a thrown load undoes.
                        self.record_registry_writer(&mut writers, sym, op, &path, val, cur, writer);
                        drop(writers);
                        let next = self.promote_global(next);
                        staged_regs.insert(sym, next);
                        pending.push((
                            sym,
                            Some(next),
                            LoadWrite::Registry {
                                sym,
                                op,
                                path,
                                val,
                                writer,
                                guard,
                            },
                        ));
                    }
                }
                LoadWrite::Undefine { sym } => {
                    // A registry op later in this load starts from nothing, as it would
                    // once the name has left the live table.
                    staged_regs.insert(sym, Value::nil());
                    pending.push((sym, None, LoadWrite::Undefine { sym }));
                }
            }
        }
        let pre = {
            let j = self
                .runtime
                .load_journal
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            j.outstanding > 0
        };
        let mut rebind = false;
        {
            let _promote_guard = self
                .runtime
                .promote_lock
                .read()
                .unwrap_or_else(|e| e.into_inner());
            // Journalled under the promote guard, as current-generation handles
            // (`write_in_current_gen`), and before the table takes the writes (KI-134).
            if pre {
                for (_, _, write) in &pending {
                    self.journal_load_write(self.write_in_current_gen(write), direct);
                }
            }
            #[cfg(test)]
            super::table_swap_probe::begin(&self.runtime.version, &self.runtime.code_epoch);
            let mut table = self.runtime.globals_write();
            let mut removed_any = false;
            for (sym, val, _) in &pending {
                match val {
                    Some(val) => {
                        let shared = self.rehome_to_current_locked(*val);
                        if table.insert(*sym, shared).is_some() {
                            rebind = true;
                        }
                    }
                    // A removal is a rebind to nothing (ADR-391): whatever baked the old
                    // value in must re-validate, exactly as for a redefinition.
                    None => {
                        if table.remove(sym).is_some() {
                            rebind = true;
                            removed_any = true;
                        }
                    }
                }
            }
            if removed_any {
                self.runtime.removals.fetch_add(1, Ordering::Relaxed);
            }
            // Bump `version` BEFORE the table lock drops (KI-193). Every process's global
            // inline cache is keyed on it, so a reader that takes the table after this
            // publish must also see the new version. Bumped after the unlock, a reader could
            // see the module's names in the table (`bound?` reads it directly) and then
            // serve `*features*` from its cache at the old version: the module visible and
            // not yet provided, which is exactly what ADR-344 exists to rule out. The
            // generations lock is only ever taken on its own, so nesting it here cannot
            // invert an order.
            let mut generations = self
                .runtime
                .global_generations
                .write()
                .unwrap_or_else(|e| e.into_inner());
            let generation = self.runtime.version.fetch_add(1, Ordering::Relaxed) + 1;
            for (sym, _, _) in &pending {
                generations.insert(*sym, generation);
            }
            self.features_audit_table(&table, "module publish");
            // The VM's global-read cache and the JIT key on `code_epoch`, not `version`, and
            // a load REBINDS at least `*features*`: the same window, through the other cache.
            if rebind {
                self.runtime.code_epoch.fetch_add(1, Ordering::Relaxed);
            }
        }
        #[cfg(test)]
        super::table_swap_probe::end(&self.runtime.version, &self.runtime.code_epoch);
        if !pre {
            // A snapshot may have begun between the check above and the insert; its clone
            // may predate these writes. A replayed define is idempotent, so the rare double
            // entry costs nothing.
            let _promote_guard = self
                .runtime
                .promote_lock
                .read()
                .unwrap_or_else(|e| e.into_inner());
            for (_, _, write) in &pending {
                if !self.journal_load_write(self.write_in_current_gen(write), direct) {
                    break;
                }
            }
        }
        // An enclosing load that registered into one of these registries holds a view the
        // writes just landed behind.
        let mut registries: Vec<Symbol> = pending
            .iter()
            .filter_map(|(_, _, w)| match w {
                LoadWrite::Registry { sym, .. } => Some(*sym),
                _ => None,
            })
            .collect();
        registries.sort_unstable();
        registries.dedup();
        for sym in registries {
            self.refresh_registry_views(sym);
        }
        self.end_rt_collect_block();
    }

    /// `write` with every value it carries in the CURRENT generation of the shared region,
    /// which is what the load journal may hold. **The caller holds `promote_lock` (read)**
    /// from here to the journal append, so no cycle starts between the two.
    ///
    /// A load stages its writes when its forms run and journals them when it publishes. A
    /// cycle in between leaves a staged path or value in the generation being drained; the
    /// cycle's own pass over the journal has already run, so an entry appended as staged
    /// stayed there after the generation was freed, and the next restore to replay it
    /// hashed a freed string (KI-474).
    fn write_in_current_gen(&self, write: &LoadWrite) -> LoadWrite {
        match write {
            LoadWrite::Define { sym, val } => LoadWrite::Define {
                sym: *sym,
                val: self.rehome_to_current_locked(*val),
            },
            LoadWrite::Registry {
                sym,
                op,
                path,
                val,
                writer,
                guard,
            } => LoadWrite::Registry {
                sym: *sym,
                op: *op,
                path: path
                    .iter()
                    .map(|key| self.rehome_to_current_locked(*key))
                    .collect(),
                val: self.rehome_to_current_locked(*val),
                writer: *writer,
                guard: *guard,
            },
            LoadWrite::Undefine { sym } => LoadWrite::Undefine { sym: *sym },
        }
    }

    /// Append `w` to the runtime's load journal — only while a snapshot is outstanding, i.e.
    /// while there is a restore that could discard the write; returns whether it did. One
    /// step under the journal's lock, so it cannot interleave with a snapshot's
    /// begin-and-clear or a restore's replay-and-clear (see `LoadJournal`).
    fn journal_load_write(&self, w: LoadWrite, direct: bool) -> bool {
        let mut j = self
            .runtime
            .load_journal
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if j.outstanding == 0 {
            return false;
        }
        let seq = j.next_seq;
        j.next_seq += 1;
        j.entries
            .push((seq, crate::process::self_isolate_scope(), direct, w));
        true
    }

    /// **Atomically** update a global that holds a registry (KI-22).
    ///
    /// Every load-time registry — `*impls*`, `*features*`, `*abilities*`, `*ability-dispatch*`,
    /// `*record-ids*`, … — is one global holding a whole map or list, and Brood updates it
    /// as `(def *X* (assoc *X* …))`. That reads, computes and writes as three separate
    /// steps, so two processes registering at the same time each read the old value and each
    /// write their own successor: the later write silently drops the earlier one, and the
    /// op then dispatches to `:default` — a wrong answer, not a crash.
    ///
    /// The whole read-modify-write happens here, under `registry_lock`, so it is atomic by
    /// construction: no CAS (and so no ABA question), no retry loop, no spinning, and no
    /// callback into Brood while a lock is held. Two earlier in-language attempts failed
    /// exactly there — optimistic retry cannot close the read-write window, and a ticket lock
    /// either burns CPU busy-waiting or desynchronises when a bounded wait times out.
    ///
    /// `op` selects the update; `path` is `[k]` or `[k1 k2]` (nested one level, for
    /// `*impls*`, whose shape is `ability -> id -> fn`):
    /// - `:assoc` — set `path` to `val`, creating the intermediate map if absent.
    /// - `:assoc-new` — the same, but only when `path` is currently **absent**. The
    ///   presence test has to be inside the lock too: a derived method mirror that checks
    ///   "absent?" outside it can clobber an authored impl registered in between.
    /// - `:dissoc` — remove `path` (one key).
    /// - `:cons-new` — prepend `val` to a list-valued global unless it is already a member.
    ///   Was `provide`'s op; `*features*` became a set-shaped map in ADR-216 (the membership
    ///   test has to be O(1)), so this op has no in-tree caller today. Kept as the generic
    ///   list-registry update — it is the only atomic one for a list-valued global.
    ///
    /// Returns true when the registry was written, false when the op declined (`:assoc-new`
    /// onto a present key, `:cons-new` of an existing member) — so Brood can still report
    /// "already there" without a second, racy read.
    ///
    /// `writer` is who the write credits in the writer journal (KI-136, ADR-582) — the
    /// builtin resolves it: the namespace being compiled or the namespace-less file being
    /// loaded by default (`Heap::current_registry_writer`), the module an image replay
    /// names, or nobody. It is journalled when the op APPLIES: here for a live write, at the
    /// publish for one a module load staged (a load that throws credits nobody).
    ///
    /// `guard`, when given, makes the op conditional: it applies only while the entry it
    /// targets (the key path, or for a list op the member) is still credited to that
    /// writer — checked under the registry lock, and again wherever a staged op is applied —
    /// so a retract or restore cannot take an entry another module has since written.
    #[allow(clippy::too_many_arguments)]
    pub fn registry_update(
        &mut self,
        env: EnvId,
        sym: Symbol,
        op: RegistryOp,
        path: &[Value],
        val: Value,
        writer: Option<RegistryWriter>,
        guard: Option<RegistryWriter>,
    ) -> bool {
        // Clone the Arc so the guard borrows a LOCAL, leaving `&mut self` free for the map
        // ops between the read and the write. Recover from a poisoned lock rather than
        // propagate: a panicking registrar leaves the registry structurally sound (values
        // are immutable), and wedging every later registration would be worse.
        let rt = self.runtime.clone();
        let mut lock = rt.registry_lock.lock().unwrap_or_else(|e| e.into_inner());
        if !self.registry_apply(env, sym, op, path, val, writer, guard) {
            return false;
        }
        // Only on the write path: a declined op leaves the registry untouched, and a name
        // that was never written has nothing for an image to carry.
        lock.insert(sym);
        true
    }

    /// A value as it prints — how the writer journal tells that a list registry's member
    /// slots still describe the list (see [`RegistryWriters`]).
    fn printed(&self, value: Value) -> String {
        crate::syntax::printer::print(self, value)
    }

    /// The member position a `:credit` of a list registry names — its path is `[index]` —
    /// when it is one of `length` members.
    fn credit_index(path: &[Value], length: usize) -> Option<usize> {
        match path {
            [index] => index
                .as_int()
                .and_then(|index| usize::try_from(index).ok())
                .filter(|&index| index < length),
            _ => None,
        }
    }

    /// Bring `slots` into line with list `list`, the registry's value before an op: when
    /// they no longer describe it member for member — the list was swapped or redefined
    /// underneath — they are rebuilt with no writers. Returns the list's members.
    fn align_member_slots(&self, slots: &mut Vec<MemberSlot>, list: Value) -> Vec<Value> {
        let items = self.list_to_vec(list).unwrap_or_default();
        let aligned = slots.len() == items.len()
            && slots
                .iter()
                .zip(&items)
                .all(|(slot, &item)| slot.printed == self.printed(item));
        if !aligned {
            *slots = items
                .iter()
                .map(|&item| MemberSlot {
                    printed: self.printed(item),
                    writer: None,
                    added_by: None,
                })
                .collect();
        }
        items
    }

    /// Who added `member` to list registry `sym`, whose value is `list`: the slot at the
    /// member's position, found with the `equal` a `:remove` matches with. `None` when it is
    /// not a member, or the slots no longer describe the list.
    fn member_writer(
        &self,
        writers: &RegistryWriters,
        sym: Symbol,
        list: Value,
        member: Value,
    ) -> Option<RegistryWriter> {
        let slots = writers.members.get(&sym)?;
        let items = self.list_to_vec(list).ok()?;
        if slots.len() != items.len() {
            return None;
        }
        let index = items.iter().position(|&item| self.equal(item, member))?;
        if slots[index].printed != self.printed(items[index]) {
            return None;
        }
        slots[index].writer
    }

    /// Who the entry `op` targets is credited to in `writers` — the member for a list op,
    /// the key path otherwise — given the registry's value `cur` before the op.
    #[allow(clippy::too_many_arguments)]
    fn target_writer(
        &self,
        writers: &RegistryWriters,
        sym: Symbol,
        op: RegistryOp,
        path: &[Value],
        val: Value,
        cur: Value,
    ) -> Option<RegistryWriter> {
        match op {
            RegistryOp::ConsNew | RegistryOp::AppendNew | RegistryOp::Remove => {
                self.member_writer(writers, sym, cur, val)
            }
            RegistryOp::Credit if matches!(cur.unpack(), ValueRef::Pair(_)) => {
                let slots = writers.members.get(&sym)?;
                let items = self.list_to_vec(cur).ok()?;
                let index = Self::credit_index(path, items.len())?;
                (slots.len() == items.len() && slots[index].printed == self.printed(items[index]))
                    .then_some(slots[index].writer)
                    .flatten()
            }
            _ => writers
                .entries
                .get(&(sym, self.registry_path_key(path)))
                .copied(),
        }
    }

    /// Does `guard` (an op's expected writer, ADR-582) still hold for the entry it targets?
    /// An unguarded op always may apply.
    #[allow(clippy::too_many_arguments)]
    fn writer_guard_holds(
        &self,
        writers: &RegistryWriters,
        sym: Symbol,
        op: RegistryOp,
        path: &[Value],
        val: Value,
        cur: Value,
        guard: Option<RegistryWriter>,
    ) -> bool {
        guard.is_none_or(|expected| {
            self.target_writer(writers, sym, op, path, val, cur) == Some(expected)
        })
    }

    /// Record in `writers` who owns the entry `op` just wrote — `cur` is the registry's
    /// value BEFORE the op, which applied. A `:dissoc` or `:remove` retires the entry; any
    /// other write credits `writer`, or clears the entry for a write nobody made (a prelude
    /// or run-time write). A list op moves the member slots exactly as it moved the members.
    #[allow(clippy::too_many_arguments)]
    fn record_registry_writer(
        &self,
        writers: &mut RegistryWriters,
        sym: Symbol,
        op: RegistryOp,
        path: &[Value],
        val: Value,
        cur: Value,
        writer: Option<RegistryWriter>,
    ) {
        match op {
            RegistryOp::Credit if matches!(cur.unpack(), ValueRef::Pair(_)) => {
                let slots = writers.members.entry(sym).or_default();
                let items = self.align_member_slots(slots, cur);
                if let Some(index) = Self::credit_index(path, items.len()) {
                    slots[index].writer = writer;
                }
            }
            RegistryOp::ConsNew | RegistryOp::AppendNew | RegistryOp::Remove => {
                let slots = writers.members.entry(sym).or_default();
                let items = self.align_member_slots(slots, cur);
                match op {
                    RegistryOp::ConsNew => slots.insert(
                        0,
                        MemberSlot {
                            printed: self.printed(val),
                            writer,
                            added_by: Some(op),
                        },
                    ),
                    RegistryOp::AppendNew => slots.push(MemberSlot {
                        printed: self.printed(val),
                        writer,
                        added_by: Some(op),
                    }),
                    _ => {
                        let mut index = 0;
                        slots.retain(|_| {
                            let kept = !self.equal(items[index], val);
                            index += 1;
                            kept
                        });
                    }
                }
                if slots.is_empty() {
                    writers.members.remove(&sym);
                }
            }
            _ => {
                let key = (sym, self.registry_path_key(path));
                match (op, writer) {
                    (RegistryOp::Dissoc, _) | (_, None) => {
                        writers.entries.remove(&key);
                    }
                    (_, Some(writer)) => {
                        writers.entries.insert(key, writer);
                    }
                }
            }
        }
    }

    /// The value registry global `sym` takes after `op` at `path` with `val`, given its
    /// current value `cur` — the read-modify-write's MODIFY, with no read and no write, so
    /// that [`Self::registry_apply`] can run it against the live binding and a restore's
    /// journal replay (KI-134) against the table it is rebuilding. `None` when the op
    /// declines (`:assoc-new` onto a present key, `:cons-new` of a member, a `:dissoc` with
    /// nothing to remove). Allocates the new map LOCALLY; the caller promotes it.
    fn registry_next(
        &mut self,
        cur: Value,
        op: RegistryOp,
        path: &[Value],
        val: Value,
    ) -> Option<Value> {
        let k1 = path.first().copied().unwrap_or(Value::nil());
        let next = match op {
            // The value stays as it is; the op applies only to an entry that exists.
            RegistryOp::Credit => {
                let present = match cur.unpack() {
                    ValueRef::Pair(_) => {
                        let length = self.list_to_vec(cur).map(|items| items.len()).unwrap_or(0);
                        Self::credit_index(path, length).is_some()
                    }
                    ValueRef::Map(id) => match (self.map_get(id, k1), path.get(1)) {
                        (Some(_), None) => path.len() == 1,
                        (Some(inner), Some(&k2)) => match inner.unpack() {
                            ValueRef::Map(inner_id) => self.map_get(inner_id, k2).is_some(),
                            _ => false,
                        },
                        (None, _) => false,
                    },
                    _ => false,
                };
                return present.then_some(cur);
            }
            RegistryOp::ConsNew => {
                if self.list_contains(cur, val) {
                    return None;
                }
                self.alloc_pair(val, cur)
            }
            RegistryOp::AppendNew => {
                if self.list_contains(cur, val) {
                    return None;
                }
                let mut items = self.list_to_vec(cur).unwrap_or_default();
                items.push(val);
                self.list(items)
            }
            RegistryOp::Remove => {
                if !self.list_contains(cur, val) {
                    return None;
                }
                let kept: Vec<Value> = self
                    .list_to_vec(cur)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|&item| !self.equal(item, val))
                    .collect();
                self.list(kept)
            }
            RegistryOp::Merge => {
                let ValueRef::Map(patch) = val.unpack() else {
                    return None;
                };
                let outer = match cur.unpack() {
                    ValueRef::Map(id) => id,
                    _ => match self.alloc_empty_map().unpack() {
                        ValueRef::Map(id) => id,
                        _ => return None,
                    },
                };
                let mut merged = match self.map_get(outer, k1) {
                    Some(v) => match v.unpack() {
                        ValueRef::Map(_) => v,
                        _ => return None,
                    },
                    None => self.alloc_empty_map(),
                };
                for (k, v) in self.map_entries(patch) {
                    let ValueRef::Map(id) = merged.unpack() else {
                        return None;
                    };
                    merged = self.map_assoc(id, k, v);
                }
                self.map_assoc(outer, k1, merged)
            }
            RegistryOp::Dissoc => match cur.unpack() {
                ValueRef::Map(id) => {
                    if path.len() >= 2 {
                        // NESTED dissoc, symmetric with `:assoc`'s two-key path: remove `k2`
                        // from the inner map at `k1`, leaving that map (and every sibling
                        // key) in place. Without this, a two-key `:dissoc` silently used
                        // only `k1` and removed the WHOLE inner map — which is how
                        // `unregister-impl`, retracting one id of `[ability op]`, destroyed
                        // every impl of that op including the language's `:default`.
                        let k2 = path[1];
                        match self.map_get(id, k1).map(|v| v.unpack()) {
                            Some(ValueRef::Map(inner)) => {
                                let inner_next = self.map_dissoc(inner, k2);
                                self.map_assoc(id, k1, inner_next)
                            }
                            // no inner map at `k1`: nothing to remove
                            _ => return None,
                        }
                    } else {
                        self.map_dissoc(id, k1)
                    }
                }
                _ => return None,
            },
            RegistryOp::Assoc | RegistryOp::AssocNew => {
                let outer = match cur.unpack() {
                    ValueRef::Map(id) => id,
                    // An uninitialised registry (nil) starts as an empty map rather than
                    // failing — the same shape `(or *X* {})` had at the call sites.
                    _ => match self.alloc_empty_map().unpack() {
                        ValueRef::Map(id) => id,
                        _ => unreachable!("alloc_empty_map returns a map"),
                    },
                };
                if path.len() >= 2 {
                    let k2 = path[1];
                    let inner_cur = self.map_get(outer, k1);
                    let inner_id = match inner_cur.map(|v| v.unpack()) {
                        Some(ValueRef::Map(id)) => id,
                        _ => match self.alloc_empty_map().unpack() {
                            ValueRef::Map(id) => id,
                            _ => unreachable!("alloc_empty_map returns a map"),
                        },
                    };
                    if op == RegistryOp::AssocNew && self.map_get(inner_id, k2).is_some() {
                        return None;
                    }
                    let inner = self.map_assoc(inner_id, k2, val);
                    // (Allocation cannot invalidate `outer` — collection in this runtime happens
                    // only at eval safepoints, never inside `map_assoc`.)
                    self.map_assoc(outer, k1, inner)
                } else {
                    if op == RegistryOp::AssocNew && self.map_get(outer, k1).is_some() {
                        return None;
                    }
                    self.map_assoc(outer, k1, val)
                }
            }
        };
        Some(next)
    }

    /// The body of [`Self::registry_update`] — the read-modify-write itself, with
    /// `registry_lock` HELD BY THE CALLER. Returns whether the registry was written (false
    /// when the op declined, or its `guard` no longer holds). A write that lands live is
    /// credited in the writer journal here; one a module load stages is credited when the
    /// load publishes it (`publish_module_load`), so a load that throws credits nobody.
    #[allow(clippy::too_many_arguments)]
    fn registry_apply(
        &mut self,
        env: EnvId,
        sym: Symbol,
        op: RegistryOp,
        path: &[Value],
        val: Value,
        writer: Option<RegistryWriter>,
        guard: Option<RegistryWriter>,
    ) -> bool {
        // `def` binds at `env_root(env)`, which is NOT always `EnvId::GLOBAL`: during prelude
        // load the root is a bootstrap env whose bindings later seed the shared runtime. A
        // write straight to the globals table there is silently dropped (it cost the prelude
        // its own `Display`/`Inspect` impls). Read and write the same place `def` would.
        let root = self.env_root(env);
        // This process's open load's staged result for `sym` first (a second op on a live
        // registry within one load builds on the first's), then the table — the order
        // `global_lookup_cached` reads in, so the loader's own view is consistent. Unrecorded:
        // a write's own read of the table is not the load reading its rows (ADR-964).
        let cur = self
            .staged_lookup(sym)
            .unwrap_or_else(|| self.env_get_unrecorded(env, sym))
            .unwrap_or(Value::nil());
        let staged = self.in_journalled_load() && !self.is_live_coordination_registry(sym);
        if guard.is_some() {
            // The writer journal describes the LIVE table, so a staged op's guard is read
            // against it; the publish checks it again against what it applies to.
            let against = if staged {
                self.runtime
                    .globals_read()
                    .get(&sym)
                    .copied()
                    .unwrap_or(Value::nil())
            } else {
                cur
            };
            let rt = self.runtime.clone();
            let writers = rt
                .registry_writers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !self.writer_guard_holds(&writers, sym, op, path, val, against, guard) {
                return false;
            }
        }
        let Some(next) = self.registry_next(cur, op, path, val) else {
            return false;
        };
        // KI-135 / ADR-344: while a module load is open, the OPERATION is staged (with its
        // keys and value promoted, so the frame holds RUNTIME handles) and the resulting map
        // is staged as this process's view of the registry. `publish_module_load` re-applies
        // the op to the live registry — never the map, which would clobber what a concurrent
        // process registered meanwhile — and journals it for the KI-134 replay. The two
        // registries loads coordinate through stay live (`is_live_coordination_registry`).
        if staged {
            let path: Vec<Value> = path.iter().map(|v| self.promote_global(*v)).collect();
            let val = self.promote_global(val);
            let next = self.promote_global(next);
            // Into the frame that DEFINED the registry when one of this process's open loads
            // did (a module defining a registry, then requiring the submodules that register
            // into it): the owner publishes the whole binding, so the op must be its.
            let owner = self.staged_frame_of(sym);
            let stages = &mut self.cold_mut().load_stages;
            let idx = owner.unwrap_or(stages.len() - 1);
            let st = &mut stages[idx];
            st.writes.push(LoadWrite::Registry {
                sym,
                op,
                path,
                val,
                writer,
                guard,
            });
            st.bindings.insert(sym, next);
            self.runtime.version.fetch_add(1, Ordering::Relaxed);
            // And `code_epoch`, as the staged DEFINE branch of `env_define` does for a
            // rebind: a registry op is always a rebind of a live name, and a compiled arm
            // that read the registry through a `GlobalIc` before this op keys that cache on
            // the epoch, not on `version`. Without the bump `%register-impl`'s
            // `(contains? *abilities* aname)` served the map from the FIRST `defability`
            // of a file to every later `impl` — "no `(defmulti mm-cmp …)` is in
            // scope" for the second one of the multimethod tests of the time, deterministic,
            // once KI-170 put a directly loaded file in this frame (a `require`d module of
            // that shape had the same latent bug).
            self.runtime.code_epoch.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        if op == RegistryOp::Credit {
            // Nothing to write back: a credit changes who owns the entry, not the value.
            let rt = self.runtime.clone();
            let mut writers = rt
                .registry_writers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.record_registry_writer(&mut writers, sym, op, path, val, cur, writer);
            return true;
        }
        let was_private = self.runtime.is_private_recorded(sym);
        // The whole-map write-back goes to the live table (a live coordination registry, or
        // no load open); `journal_suppressed` keeps `env_define` from staging or journalling
        // a define whose OPERATION is the real record.
        self.features_audit_write(sym, path, next);
        let prev_suppressed = std::mem::replace(&mut self.cold_mut().journal_suppressed, true);
        self.env_define(root, sym, next);
        self.cold_mut().journal_suppressed = prev_suppressed;
        if was_private {
            self.runtime.mark_private(sym);
        }
        // The writer journal (KI-136, ADR-582): who owns the entry now.
        let rt = self.runtime.clone();
        let mut writers = rt
            .registry_writers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.record_registry_writer(&mut writers, sym, op, path, val, cur, writer);
        true
    }

    /// Does registry global `sym` (a map) contain `key`, read from the SHARED globals table
    /// **bypassing the per-process inline cache**? `env_get`/`global_lookup_cached` gate their
    /// cache on `runtime.version`, loaded `Relaxed`, so a concurrent registrar's just-committed
    /// entry can be momentarily invisible to another process's cached read. That is fine for a
    /// hot lookup, but WRONG for `require`'s load-once guard: a requirer whose `*features*` read
    /// missed a racing loader's `provide` would reload an already-loaded module (the co-located
    /// secondary double-load, ADR-225). A direct `globals_read` synchronises with the writer's
    /// `globals_write`, so it never observes a stale "absent".
    pub fn registry_member(&self, sym: Symbol, key: Value) -> bool {
        match self.runtime.globals_read().get(&sym).map(|v| v.unpack()) {
            Some(ValueRef::Map(id)) => self.map_get(id, key).is_some(),
            _ => false,
        }
    }

    /// `(%registry-cas! 'sym old new)` — compare-and-swap a registry global under the same
    /// lock as [`Self::registry_update`]. Rebinds `sym` to `new` and returns true **only if**
    /// its current value still equals `old`; otherwise leaves it alone and returns false, so
    /// the caller can recompute against the value that won and retry.
    ///
    /// This is the general form of `registry_update`. That one has to name every shape it
    /// supports as an op (`:assoc`, `:cons-new`, …), which covers a registry whose update is
    /// one map/list operation and nothing else. The registries in `std/` are not all like
    /// that: `face-set` merges into the *existing* entry, `attach` strips an id across every
    /// bucket before consing onto one, `register-repl-command` filters by name-overlap and
    /// appends. Expressing those as ops would mean a Rust op per shape — and the transform
    /// itself is policy, which belongs in Brood. A CAS lets the transform stay an ordinary
    /// Brood function (`registry-swap!` in the prelude retries around it) while the
    /// read-decide-write stays indivisible.
    ///
    /// Equality is structural, so an ABA against an equal-valued registry is indistinguishable
    /// — and harmless: the retry would recompute the same answer.
    pub fn registry_cas(&mut self, env: EnvId, sym: Symbol, old: Value, new: Value) -> bool {
        let rt = self.runtime.clone();
        let mut guard = rt.registry_lock.lock().unwrap_or_else(|e| e.into_inner());
        // Read through the chain and write at the root, exactly as `def` does (see
        // `registry_update`: the root is NOT always `EnvId::GLOBAL` during prelude load).
        // Matching `def` is what makes a `defdyn` registry safe to convert — an active
        // `binding` shadows the root write for both spellings identically.
        let root = self.env_root(env);
        // Compare against the view the caller READ: `global_lookup_cached` reaches this
        // process's staged binding before the table (ADR-344), so a live registry rebound in
        // an open load, read staged and compared live, would never match — `%registry-swap!`
        // retried forever (that is how `repl`'s `*require-edges*` edge went missing).
        let cur = self
            .staged_lookup(sym)
            .unwrap_or_else(|| self.env_get(env, sym))
            .unwrap_or(Value::nil());
        if !self.equal(cur, old) {
            return false;
        }
        // Save and restore privacy across `env_define`, exactly as `registry_update` does and
        // for the same reason: `env_define` calls `unmark_private`, which is right for a real
        // `def` (editing `def-` → `def` and reloading must publish the name) and wrong for an
        // in-place registry UPDATE, where no def form changed and nothing re-marks afterwards.
        //
        // `registry_update` grew this guard and its sibling here did not — the two funnels are
        // documented as a pair four lines up, and the fix went into one of them. So a `def-`'d
        // registry reached through `%swap-registry!` rather than `%registry-update!` still
        // turned public on its first write: `*require-edges*` read `reflect/private? = true` at
        // boot and false after the first `require` recorded an edge, which is every program.
        // Found by ADR-320's journal differential, because the name is absent from
        // `(reflect/global-names)` and no per-global gate could see it.
        let was_private = self.runtime.is_private_recorded(sym);
        // ADR-344: a registry this process's OPEN load defined (`(defonce *reg* {})` then a
        // swap in the same module) is not on the shared table yet — the new map replaces the
        // staged binding in the frame that owns it, and publishes with the module. Written
        // live instead, the frame's `Define` would overwrite it at publish. A frame that only
        // holds a view of the registry (it registered into it) takes the swap too: the new map
        // was computed from that view, so written live it would publish the frame's ops early.
        if self.in_journalled_load() {
            let holder = self.cold().and_then(|c| {
                c.load_stages
                    .iter()
                    .rposition(|st| st.bindings.contains_key(&sym))
            });
            if let Some(owner) = holder {
                let shared = self.promote_global(new);
                let st = &mut self.cold_mut().load_stages[owner];
                st.writes.push(LoadWrite::Define { sym, val: shared });
                st.bindings.insert(sym, shared);
                self.runtime.version.fetch_add(1, Ordering::Relaxed);
                self.runtime.code_epoch.fetch_add(1, Ordering::Relaxed);
                guard.insert(sym);
                return true;
            }
        }
        // Otherwise LIVE, never staged or journalled: this funnel writes a WHOLE map, and a
        // whole map cannot be re-applied — staged, it would publish an older copy over what a
        // nested load or a concurrent process added meanwhile; replayed after an isolate, it
        // would clobber what other processes wrote since. The live registries that reach here
        // are bookkeeping whose transform is policy in Brood (`registry-swap!`); a registration
        // that must survive an isolate goes through `%registry-update!`'s ops instead.
        let prev_suppressed = std::mem::replace(&mut self.cold_mut().journal_suppressed, true);
        self.env_define(root, sym, new);
        self.cold_mut().journal_suppressed = prev_suppressed;
        if was_private {
            self.runtime.mark_private(sym);
        }
        guard.insert(sym);
        true
    }

    /// Record `names` as registries without writing them — the prelude-image loader's
    /// counterpart of the insert `registry_update` does on every write. A materialised
    /// prelude never calls `%registry-update!`, so the set the source boot built by
    /// evaluating `(defability Add …)` and friends has to be carried in the
    /// image and re-marked here; `freeze_as_shared_code` then reads it into
    /// `SharedCode::registry_names` exactly as it does after a source boot. Without this the
    /// imaged boot's set was 10 names to the source boot's 12 — missing `*multi-algebra*` and
    /// `*multi-ret*`, the two only the prelude itself writes — and `project-registry-snapshot`
    /// stopped protecting them across a section load (KI-106, the KI-89 mechanism again).
    pub fn mark_registry_names(&self, names: &[Symbol]) {
        let mut guard = self
            .runtime
            .registry_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.extend(names.iter().copied());
    }

    /// The journal key for a map registry write's path: each key printed, space-joined —
    /// the same rendering `registry_writer` asks with, so a Brood caller never has to
    /// reproduce it. (A list registry's members are not keyed by print: see
    /// [`RegistryWriters`].)
    pub(crate) fn registry_path_key(&self, path: &[Value]) -> String {
        path.iter()
            .map(|&k| crate::syntax::printer::print(self, k))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Who wrote registry `sym`'s entry at `path` (KI-136, ADR-582) — the module whose load
    /// made the write, or the namespace-less file — or `None` for an entry nobody owns: a
    /// prelude, root or run-time write, or one a `:dissoc` / `:remove` retired. For a
    /// LIST registry `path` is `[member]`, found as `:remove` finds it (`equal`).
    pub fn registry_writer(&self, sym: Symbol, path: &[Value]) -> Option<RegistryWriter> {
        let live = self
            .runtime
            .globals_read()
            .get(&sym)
            .copied()
            .unwrap_or(Value::nil());
        let writers = self
            .runtime
            .registry_writers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match (live.unpack(), path) {
            (ValueRef::Pair(_), [member]) => self.member_writer(&writers, sym, live, *member),
            (ValueRef::Map(_), _) => writers
                .entries
                .get(&(sym, self.registry_path_key(path)))
                .copied(),
            _ => None,
        }
    }

    /// The registries holding an entry or a member credited to one of `writers` (ADR-604):
    /// what `registry/written-by` walks, so taking a plugin back costs what the plugin wrote
    /// rather than every registry in the runtime. One pass over the writer journal.
    pub fn registries_written_by(&self, writers: &[RegistryWriter]) -> Vec<Symbol> {
        let journal = self
            .runtime
            .registry_writers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut found: std::collections::BTreeSet<Symbol> = journal
            .entries
            .iter()
            .filter(|(_, writer)| writers.contains(writer))
            .map(|((sym, _), _)| *sym)
            .collect();
        for (sym, slots) in &journal.members {
            if slots
                .iter()
                .any(|slot| slot.writer.is_some_and(|writer| writers.contains(&writer)))
            {
                found.insert(*sym);
            }
        }
        found.into_iter().collect()
    }

    /// List registry `sym`'s members in order, each with who added it and the op that did
    /// (`ConsNew` / `AppendNew`) — `(None, None)` for every member when the journal's slots no
    /// longer describe the list (ADR-595). Empty when `sym` is not a list.
    pub fn registry_members(
        &self,
        sym: Symbol,
    ) -> Vec<(Value, Option<RegistryWriter>, Option<RegistryOp>)> {
        let live = self
            .runtime
            .globals_read()
            .get(&sym)
            .copied()
            .unwrap_or(Value::nil());
        if !matches!(live.unpack(), ValueRef::Pair(_)) {
            return Vec::new();
        }
        let items = self.list_to_vec(live).unwrap_or_default();
        let writers = self
            .runtime
            .registry_writers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let slots = writers.members.get(&sym).filter(|slots| {
            slots.len() == items.len()
                && slots
                    .iter()
                    .zip(&items)
                    .all(|(slot, &item)| slot.printed == self.printed(item))
        });
        items
            .iter()
            .enumerate()
            .map(|(index, &item)| match slots {
                Some(slots) => (item, slots[index].writer, slots[index].added_by),
                None => (item, None, None),
            })
            .collect()
    }

    /// Pin the module whose load is open: the project image always reloads it, because what
    /// its load did depends on what no record of it sees. Called when the load evaluates
    /// source text (ADR-419: `reflect/eval-string`, `%load-string`, `%eval-in`) and when it
    /// spawns a process, whose reads happen on a heap no frame of this load watches (ADR-964,
    /// amended 2026-12-21). A no-op outside a module load, or inside one with no namespace (a
    /// headerless file, which the image never reuses across an edit anyway).
    pub fn pin_loading_module(&self) {
        if !self.in_journalled_load() {
            return;
        }
        if let Some(ns) = self.compile_ns() {
            self.runtime
                .dynamic_loaders
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(ns);
        }
    }

    /// The modules [`Self::pin_loading_module`] recorded, sorted by name.
    pub fn dynamic_loaders(&self) -> Vec<Symbol> {
        let mut out: Vec<Symbol> = self
            .runtime
            .dynamic_loaders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .collect();
        out.sort_by_key(|s| crate::core::value::symbol_name(*s));
        out
    }

    /// Is `sym` one of [`registry_names`](Self::registry_names), without building the list?
    pub fn is_registry_name(&self, sym: Symbol) -> bool {
        self.runtime
            .registry_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&sym)
            || self.prelude.registry_names.contains(&sym)
    }

    /// Every global a registry update has written in this runtime — the derived answer to
    /// "which globals does *loading* mutate rather than create?".
    ///
    /// A startup image is built from the `(reflect/global-names)` diff across a load (ADR-218), which
    /// by construction cannot see a global that already existed and was only updated. Those
    /// were named by hand and the list went stale three times, silently: `declared_sigs`
    /// weakened the checker, seven ability registries governed dispatch with no
    /// error when lost, and `*impl-from*` stopped cross-module `impl` conflicts being
    /// reported. Both funnels record here instead, so the set is a consequence of the writes
    /// rather than of anyone's memory. Which of them an image should *carry* stays policy, in
    /// `std/tool/project.blsp`.
    ///
    /// Sorted by spelling, like `(reflect/global-names)` — a set iterates in hash order, and a
    /// caller diffing two runs or asserting on the set wants neither that nor interner order.
    pub fn registry_names(&self) -> Vec<Symbol> {
        let mut names: Vec<Symbol> = self
            .runtime
            .registry_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .collect();
        // …plus the ones the prelude build wrote, which no process re-writes (see the
        // field's note on `SharedCode`).
        names.extend(self.prelude.registry_names.iter().copied());
        names.sort_by_cached_key(|&s| crate::core::value::symbol_name(s));
        names.dedup();
        names
    }

    /// Structural `member?` over a proper list — the `:cons-new` presence test, kept inside
    /// [`Self::registry_update`]'s lock so `provide` cannot double-add under a race.
    fn list_contains(&self, list: Value, needle: Value) -> bool {
        let mut cur = list;
        while let ValueRef::Pair(id) = cur.unpack() {
            let (head, tail) = {
                let p = self.pair(id);
                (p.0, p.1)
            };
            if self.equal(head, needle) {
                return true;
            }
            cur = tail;
        }
        false
    }

    pub fn env_define(&mut self, env: EnvId, sym: Symbol, val: Value) {
        if env == EnvId::GLOBAL {
            self.note_global_define(sym);
            // Privacy (ADR-146) is declared by the def FORM, not the name: clear any
            // prior private mark on every global def (before the dedup early-return,
            // so it fires even on an identical-closure reload). A `defn-`/`def-`
            // re-marks right after via `%mark-private`; a plain `defn`/`def` leaves it
            // public — so editing `defn-` → `defn` and hot-reloading makes the name
            // public. The prelude's privates are seeded in `seeded`, not here.
            self.runtime.unmark_private(sym);
            // …and its stability facts, for the same reason (ADR-283): a redefinition must
            // not inherit the old name's `:deprecated`.
            self.runtime.clear_meta(sym);
            // Dedup an unchanged hot-reload redefinition (Stage 5): if `sym` is
            // already bound to a closure structurally identical to `val`, keep the
            // existing (already-promoted) binding rather than append a duplicate
            // into the append-only RUNTIME region. Bounds the leak for the common
            // save-without-change / formatter-churn path; any *real* edit differs
            // structurally and falls through to the normal promote+rebind.
            let existing = self.runtime.globals_read().get(&sym).copied();
            if let Some(old) = existing {
                let unchanged = match (old.unpack(), val.unpack()) {
                    (ValueRef::Fn(o), ValueRef::Fn(n)) => self.closures_structurally_equal(o, n),
                    (ValueRef::Macro(o), ValueRef::Macro(n)) => {
                        self.closures_structurally_equal(o, n)
                    }
                    _ => false,
                };
                if unchanged {
                    return;
                }
            }
            // Global code/data is shared across inner processes, so promote it into the
            // shared RUNTIME region before binding, re-homing a value promote left in a
            // *non-current* generation (an already-RUNTIME handle passes through
            // unchanged) into the current one — so a `def` can never re-pin a draining
            // generation through the shared globals table (ADR-091 Stage 5 soundness).
            //
            // Promote, re-home and the table insert all happen under ONE `promote_lock`
            // read guard: an aging flip between the re-home and the store would either
            // strand this binding on a generation about to be freed or let migration's
            // reconcile revert it. See `promote_rehome_publish`.
            // KI-135 / ADR-344: an OPEN module load binds into its staging frame, never the
            // shared table; `publish_module_load` installs the frame whole. The loader's own
            // lookups reach it through `staged_lookup`; a rebind of a staged (or live) name
            // bumps `version` so this process's inline cache re-reads, and `code_epoch` so
            // an arm that baked the old value in re-validates.
            if self.in_journalled_load() {
                let shared = self.promote_global(val);
                let was_live = self.runtime.globals_read().contains_key(&sym);
                let was_staged = {
                    let st = self.cold_mut().load_stages.last_mut().expect("open load");
                    st.writes.push(LoadWrite::Define { sym, val: shared });
                    st.removed.remove(&sym);
                    st.defined.insert(sym);
                    st.bindings.insert(sym, shared).is_some()
                };
                self.forget_undefined_mark(sym);
                {
                    let mut generations = self
                        .runtime
                        .global_generations
                        .write()
                        .unwrap_or_else(|e| e.into_inner());
                    let generation = self.runtime.version.fetch_add(1, Ordering::Relaxed) + 1;
                    generations.insert(sym, generation);
                }
                if was_live || was_staged {
                    self.runtime.code_epoch.fetch_add(1, Ordering::Relaxed);
                }
                return;
            }
            let journal = self.in_journalled_load();
            let rebind = self.promote_rehome_publish(val, |h, shared| {
                // Test probe: assert (from inside the window) that the publish really is
                // covered by the read guard. `try_write` fails iff a read guard is held —
                // and this thread holds it, so it must fail. Compiled out entirely
                // otherwise; see `heap::def_publish_probe`.
                #[cfg(test)]
                def_publish_probe::observe(&h.runtime.promote_lock);
                // KI-134: a module-load write is journalled BEFORE it lands, so a restore
                // that swaps the table between the two finds it in the journal; the second
                // attempt after the insert covers a snapshot that began between the first
                // attempt (nothing outstanding, so nothing journalled) and the insert — its
                // clone may predate the write. A replayed define is idempotent, so the rare
                // double entry costs nothing.
                let pre =
                    journal && h.journal_load_write(LoadWrite::Define { sym, val: shared }, false);
                let was = {
                    let mut table = h.runtime.globals_write();
                    let was = table.insert(sym, shared).is_some();
                    h.features_audit_define(sym, &table);
                    was
                };
                if journal && !pre {
                    h.journal_load_write(LoadWrite::Define { sym, val: shared }, false);
                }
                was
            });
            // Invalidate every process's global inline cache (late binding), and stamp
            // this name with the new version — its rebinding generation.
            // The bump happens under the generations lock so two racing `def`s of one
            // name stamp it in the order they took the counter.
            {
                let mut generations = self
                    .runtime
                    .global_generations
                    .write()
                    .unwrap_or_else(|e| e.into_inner());
                let generation = self.runtime.version.fetch_add(1, Ordering::Relaxed) + 1;
                generations.insert(sym, generation);
            }
            // The JIT's code epoch moves only on a REBIND (ADR-217). Binding a name for
            // the first time cannot invalidate compiled code — no arm can have baked in
            // a binding that did not exist when it compiled (see `code_epoch`'s doc) —
            // and bumping here made a bulk load re-tier every JIT'd arm per `def`.
            // That holds for a name `reflect/undef` removed, too: its removal already
            // bumped the epoch, so every arm compiled while it was bound is gone, and an
            // arm compiled since found it unbound (ADR-391).
            if rebind {
                self.runtime.code_epoch.fetch_add(1, Ordering::Relaxed);
            }
            self.forget_undefined_mark(sym);
        } else if env.is_old() {
            // The frame was tenured (a minor collection promoted it while it was
            // still being bound — e.g. a collection during a `let` rhs eval). Mutate
            // it in the old space and remember it: this push can create an
            // OLD->YOUNG edge (`val` is a fresh nursery value), which the next minor
            // collection must trace and rewrite, since it otherwise never scans old.
            // De-dup: repeated binds into the same tenured frame (a long `let`
            // body, a binding loop) would otherwise re-push it every time,
            // growing `remembered` — and the minor's rewrite walk — without
            // bound until the next tenure clears it. The linear scan is fine:
            // deduped, the set holds one entry per *distinct* old frame mutated
            // since the last minor, which is tiny.
            self.old_mut().envs[env.index()].vars.push((sym, val));
            if !self.remembered.contains(&env) {
                self.remembered.push(env);
            }
        } else {
            self.local.envs[env.index()].vars.push((sym, val));
        }
    }

    /// Remove global `sym` from the table — the mechanism under `reflect/undef` (ADR-391).
    /// Returns whether a binding went away (the live one, or one an open load of this
    /// process staged). The caller has already refused a reserved name and rooted a
    /// package-relative one; this is the table operation and what it invalidates.
    ///
    /// **Invalidation is a rebind's** (ADR-217): `version` moves, so every process's
    /// global inline cache re-reads and finds nothing; `code_epoch` moves, so every VM
    /// global-read cache, call-site fast link, inlined prim guard, leaf-/self-inlined
    /// body and JIT'd arm compiled while the name was bound re-validates before it runs
    /// again — and a re-validated reference to the name misses and raises `unbound
    /// symbol`. There is no path on which compiled code keeps calling the removed value:
    /// every cache of a global's value is stamped with one of the two counters. Both bump
    /// under the table's write guard, for KI-193's reason.
    ///
    /// Everything recorded ABOUT the name goes with it — its side facts (privacy, meta,
    /// def site, registry mark, `defdyn` mark), its declared `sig` — and
    /// its generation moves, so a temporary rebinding saved before the removal cannot be
    /// restored over it (`%global-generation`). Inside an open module load the removal is
    /// staged like a define (ADR-344): the loader reads the name as unbound at once, and
    /// the table loses it when the load publishes — or never, if the load throws.
    pub fn env_undefine(&mut self, sym: Symbol) -> bool {
        self.note_global_write(sym);
        self.forget_side_facts(sym);
        self.remove_declared_sig(sym);
        let removed = if self.in_journalled_load() {
            if matches!(self.staged_lookup(sym), Some(None)) {
                return false; // this load already removed it
            }
            let was_live = self.runtime.globals_read().contains_key(&sym);
            let mut was_staged = false;
            // An outer frame of this process may have staged the name too; its publish
            // would bind it again after the inner one removed it. Every frame that holds
            // it drops it and records the removal after its own define.
            for stage in self.cold_mut().load_stages.iter_mut() {
                stage.defined.remove(&sym);
                if stage.bindings.remove(&sym).is_some() {
                    was_staged = true;
                    stage.writes.push(LoadWrite::Undefine { sym });
                }
            }
            let innermost = self.cold_mut().load_stages.last_mut().expect("open load");
            if was_live {
                innermost.removed.insert(sym);
                if !matches!(innermost.writes.last(), Some(LoadWrite::Undefine { sym: s }) if *s == sym)
                {
                    innermost.writes.push(LoadWrite::Undefine { sym });
                }
            }
            if was_live || was_staged {
                let mut generations = self
                    .runtime
                    .global_generations
                    .write()
                    .unwrap_or_else(|e| e.into_inner());
                let generation = self.runtime.version.fetch_add(1, Ordering::Relaxed) + 1;
                generations.insert(sym, generation);
                self.runtime.code_epoch.fetch_add(1, Ordering::Relaxed);
            }
            was_live || was_staged
        } else {
            let mut table = self.runtime.globals_write();
            let removed = table.remove(&sym).is_some();
            if removed {
                let mut generations = self
                    .runtime
                    .global_generations
                    .write()
                    .unwrap_or_else(|e| e.into_inner());
                let generation = self.runtime.version.fetch_add(1, Ordering::Relaxed) + 1;
                generations.insert(sym, generation);
                self.runtime.code_epoch.fetch_add(1, Ordering::Relaxed);
                self.runtime.removals.fetch_add(1, Ordering::Relaxed);
            }
            removed
        };
        if removed {
            self.runtime
                .undefined
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(sym);
        }
        removed
    }

    /// Did `reflect/undef` remove `sym`, with nothing bound since? For the unbound-symbol
    /// diagnostic only (ADR-391).
    pub fn was_undefined(&self, sym: Symbol) -> bool {
        self.runtime
            .undefined
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&sym)
    }

    /// A `def` bound `sym`: it is no longer a removed name. One read-lock probe while no
    /// name has ever been removed, which is every ordinary run.
    fn forget_undefined_mark(&self, sym: Symbol) {
        let any = !self
            .runtime
            .undefined
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
        if any {
            self.runtime
                .undefined
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&sym);
        }
    }

    /// What the checker's export and namespace indexes key on: the global count, and how
    /// many times a binding has left the table. The count alone named the set while the
    /// table only grew; a removal then a first-time `def` keeps it and changes the set.
    fn globals_shape(&self) -> (usize, u64) {
        let count = self.runtime.globals_read().len();
        (count, self.runtime.removals.load(Ordering::Relaxed))
    }

    // ----- dynamic-variable bindings (the `binding` form) -----

    /// Push a dynamic binding of `sym` to `val` (the innermost wins on lookup).
    /// The `%binding` primitive records [`Heap::dynamics_len`] first and truncates back
    /// to it when its body returns — even on error.
    pub fn push_dynamic(&mut self, sym: Symbol, val: Value) {
        self.dynamics.push(sym, val);
    }

    /// How many dynamic bindings are in force — what an inline `try` records, and a bytecode
    /// driver at entry, so an error that skips a `binding`'s exit restores by truncation
    /// (ADR-402).
    pub(crate) fn dynamics_len(&self) -> usize {
        self.dynamics.len()
    }

    /// Drop every dynamic binding pushed since the stack was `len` long.
    pub(crate) fn truncate_dynamics(&mut self, len: usize) {
        self.dynamics.truncate(len);
    }

    /// The debugger's durable per-process trace context (ADR-174), or `None`. A
    /// settable slot (unlike a `binding`): `spawn` copies it into a child, `send`
    /// ships it, `receive` overwrites it on pop. GC-traced with [`dynamics`].
    #[cfg(feature = "dev-tools")]
    pub fn trace_context(&self) -> Option<Value> {
        self.extras().and_then(|e| e.trace_context)
    }

    /// Set (or clear) the durable per-process trace context. `own` marks it as this
    /// process's own context (propagated by `spawn`) versus one adopted from a message
    /// (not propagated). The value must be a promoted/LOCAL handle valid in this heap;
    /// it is then traced like a root.
    #[cfg(feature = "dev-tools")]
    pub fn set_trace_context(&mut self, v: Option<Value>, own: bool) {
        if v.is_none() && self.extras.is_none() {
            return; // clearing a context nobody set
        }
        let extras = self.extras_mut();
        extras.trace_context = v;
        extras.trace_context_own = own;
    }

    /// Whether the current [`trace_context`] is the process's OWN (propagate on spawn),
    /// not merely adopted from a message.
    #[cfg(feature = "dev-tools")]
    pub fn trace_context_own(&self) -> bool {
        self.extras().is_some_and(|e| e.trace_context_own)
    }

    /// Snapshot the runtime's global bindings (`symbol -> value`). Cheap: the
    /// values are `Copy` handles. Pair with [`Heap::restore_globals`] to run code
    /// against a *private copy* of the globals — mutations to the live table can
    /// then be rolled back (this is what the `%isolate` primitive does for
    /// `:isolated` tests). Only meaningful when no other process is writing the
    /// table concurrently.
    pub fn snapshot_globals(&mut self) -> GlobalsSnapshot {
        // The snapshot holds raw RUNTIME handles off the graph; suppress RUNTIME compaction
        // until the paired `restore_globals` reinstalls (or discards) it, so a relocation
        // can't strand those handles (KI-6). Structural — every caller of the protocol is
        // covered, not just `%isolate`. The `#[must_use]` guard + by-value restore make
        // forgetting-to-restore a compiler warning and double-restore impossible.
        self.begin_rt_collect_block();
        // KI-134: register this snapshot BEFORE reading the table, so a module-load write
        // that lands after the clone is journalled (`env_define` checks the journal on both
        // sides of its insert). The first outstanding snapshot starts the journal fresh —
        // with nothing outstanding, nothing before it can need replaying — and one lock
        // covers the count, the clear and the mark together (see `LoadJournal`).
        let journal_mark = {
            let mut j = self
                .runtime
                .load_journal
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if j.outstanding == 0 {
                j.entries.clear();
            }
            j.outstanding += 1;
            j.next_seq
        };
        // An aging cycle may run beside this (KI-259, KI-474): whatever the copy below
        // takes of a generation the cycle vacates is this process's own data from the push
        // on, so the drain that follows finds this process holding it and waits for the
        // copy-out. Let a cycle in flight finish first all the same; it is one less copy.
        while self.runtime.aging.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        // The table and the writer journal read as ONE state (ADR-582): every registry write
        // changes both under `registry_lock`, so holding it here keeps a write from landing
        // between the two copies.
        let _registry = self
            .runtime
            .registry_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let writers = self
            .runtime
            .registry_writers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let saved = self.runtime.globals_read().clone();
        drop(_registry);
        let snapshots = &mut self.extras_mut().globals_snapshots;
        snapshots.push(saved);
        GlobalsSnapshot {
            saved_depth: snapshots.len(),
            block_depth: self.rt_collect_block.get(),
            journal_mark,
            writers,
        }
    }

    /// Every symbol currently bound in the global table (prelude + user `def`s).
    /// For tooling/introspection — `(reflect/global-names)` feeds completion and
    /// workspace-symbol queries (see `docs/lsp.md`). Returns just the keys, so
    /// no `Value`s are cloned.
    pub fn global_symbols(&self) -> Vec<Symbol> {
        self.runtime.globals_read().keys().copied().collect()
    }

    /// The bound symbols whose spelling satisfies `keep`, in the table's iteration order —
    /// the same order [`Heap::global_symbols`] yields them in — and then those only this
    /// process's own open load has defined, as its lookups find them ([`Self::staged_lookup`]):
    /// of several files loaded as one, a later one refers what an earlier one defines (KI-504).
    /// For the module-prefix scans
    /// (`%refer`'s refer-all, the checker's module walk): the test reads each name as a
    /// borrowed `&str` under the read lock, so a scan that keeps a few dozen of ten
    /// thousand globals neither copies the whole key set nor allocates a spelling per
    /// global. `keep` must not touch the global table (it runs under its lock).
    pub fn global_symbols_where(&self, mut keep: impl FnMut(&'static str) -> bool) -> Vec<Symbol> {
        let mut found: Vec<Symbol> = self
            .runtime
            .globals_read()
            .keys()
            .copied()
            .filter(|global| keep(crate::core::value::symbol_name_ref(*global)))
            .collect();
        let Some(cold) = self.cold().filter(|cold| !cold.load_stages.is_empty()) else {
            return found;
        };
        found.retain(|global| !matches!(self.staged_lookup(*global), Some(None)));
        let mut seen: std::collections::HashSet<Symbol> = found.iter().copied().collect();
        for global in cold.load_stages.iter().flat_map(|st| st.bindings.keys()) {
            if keep(crate::core::value::symbol_name_ref(*global))
                && matches!(self.staged_lookup(*global), Some(Some(_)))
                && seen.insert(*global)
            {
                found.push(*global);
            }
        }
        found
    }

    /// The public exports of module `prefix` (a `mod/` segment, trailing slash included) as
    /// `(bare, qualified)` symbol pairs — the set `(:use mod)` refers. Public = a *direct*
    /// `mod/name` global whose bare tail is non-empty and is not private
    /// (matching `%refer`'s scan). Cached + count-keyed (see
    /// [`module_exports_cache`](Self::module_exports_cache)) so the checker's per-file
    /// `(:use …)` resolution builds the index by ONE pass over the globals instead of
    /// rescanning every global per file (O(files²)). Empty when the module isn't loaded (no
    /// `mod/*` globals) — the checker then `require`s it first. Checker use only.
    pub fn module_public_exports(&self, prefix: &str) -> Vec<(Symbol, Symbol)> {
        let shape = self.globals_shape();
        let fresh = self.check.get().is_some_and(
            |c| matches!(c.borrow().exports.as_ref(), Some((built, _)) if *built == shape),
        );
        if !fresh {
            let mut map: std::collections::HashMap<String, Vec<(Symbol, Symbol)>> =
                std::collections::HashMap::new();
            for g in self.global_symbols() {
                let name = crate::core::value::symbol_name_ref(g);
                if let Some(slash) = name.rfind('/') {
                    let bare = &name[slash + 1..];
                    // `g` is a live enumerated global, so `is_private` (the recorded
                    // fact) is exact here; the module is definitionally loaded.
                    if !bare.is_empty() && !self.is_private(g) {
                        let bare_sym = crate::core::value::intern(bare);
                        let module_prefix = &name[..=slash];
                        // An owned key once per module, not once per global.
                        match map.get_mut(module_prefix) {
                            Some(exports) => exports.push((bare_sym, g)),
                            None => {
                                map.insert(module_prefix.to_string(), vec![(bare_sym, g)]);
                            }
                        }
                    }
                }
            }
            self.check_mut().exports = Some((shape, std::sync::Arc::new(map)));
        }
        self.check
            .get()
            .and_then(|c| {
                c.borrow()
                    .exports
                    .as_ref()
                    .and_then(|(_, m)| m.get(prefix).cloned())
            })
            .unwrap_or_default()
    }

    /// The set of `mod/` namespace prefixes present in the loaded image (the checker's
    /// `known_ns`), cached + shared as an `Arc` (see [`known_ns_cache`](Self::known_ns_cache)).
    /// Count-keyed like [`module_public_exports`](Self::module_public_exports) — checker-only,
    /// sound because a whole-project check does no `def`s per file, so an O(1) `Arc` clone on
    /// all but the first file (was an O(globals) scan per file → O(files²)).
    pub fn known_ns_prefixes(&self) -> std::sync::Arc<std::collections::HashSet<String>> {
        let shape = self.globals_shape();
        if let Some(cell) = self.check.get()
            && let Some((c, arc)) = cell.borrow().known_ns.as_ref()
            && *c == shape
        {
            return std::sync::Arc::clone(arc);
        }
        let mut set = std::collections::HashSet::new();
        for sym in self.global_symbols() {
            let name = crate::core::value::symbol_name_ref(sym);
            if let Some(slash) = name.rfind('/')
                && !set.contains(&name[..=slash])
            {
                set.insert(name[..=slash].to_string());
            }
        }
        let arc = std::sync::Arc::new(set);
        self.check_mut().known_ns = Some((shape, std::sync::Arc::clone(&arc)));
        arc
    }

    // ── Phase-2 incremental-check dependency recorder (ADR-119) ───────────────
    // Per-process (this heap travels with the green process), so `check-file-deps`
    // can run concurrently across the worker pool without clobbering. See the
    // `check_dep_rec` field and `types::check::deps`.

    /// Start recording global observations into a fresh record on this heap.
    pub(crate) fn begin_check_dep_record(&self) {
        self.check_mut().dep_rec = Some(CheckDepRec::default());
    }
    /// Drain and return the recorded observations (clearing the recorder).
    pub(crate) fn take_check_dep_record(&self) -> Option<CheckDepRec> {
        self.check.get().and_then(|c| c.borrow_mut().dep_rec.take())
    }
    /// Put back a record [`Heap::take_check_dep_record`] drained, replacing the open one.
    pub(crate) fn put_check_dep_record(&self, record: CheckDepRec) {
        self.check_mut().dep_rec = Some(record);
    }
    /// Record an observed global symbol (binding/arity/sig).
    pub(crate) fn rec_check_dep_sym(&self, sym: Symbol) {
        // A gensym is a macro-expansion temporary, never a global: its counter differs
        // in every process, so recording one made the dependency fingerprint
        // process-specific — `nest check` and `nest run` could never share a verdict.
        // Asked only while recording: every macro expansion reaches here (ADR-485), and
        // outside a check the answer is thrown away.
        if let Some(cell) = self.check.get()
            && let Some(d) = cell.borrow_mut().dep_rec.as_mut()
            && !crate::core::value::is_gensym(sym)
        {
            d.syms.insert(sym);
        }
    }
    /// Record a queried `mod/` known-namespace prefix.
    pub(crate) fn rec_check_dep_ns(&self, prefix: &str) {
        if let Some(cell) = self.check.get()
            && let Some(d) = cell.borrow_mut().dep_rec.as_mut()
            && !d.known_ns.contains(prefix)
        {
            d.known_ns.insert(prefix.to_string());
        }
    }
    /// Record a file a `reflect/load` in the checked file reads, whose definitions the
    /// check took as bound.
    pub(crate) fn rec_check_dep_file(&self, path: &str) {
        if let Some(cell) = self.check.get()
            && let Some(d) = cell.borrow_mut().dep_rec.as_mut()
            && !d.files.contains(path)
        {
            d.files.insert(path.to_string());
        }
    }
    /// Record a `mod/` prefix whose export set was read.
    pub(crate) fn rec_check_dep_exports(&self, prefix: &str) {
        if let Some(cell) = self.check.get()
            && let Some(d) = cell.borrow_mut().dep_rec.as_mut()
            && !d.exports.contains(prefix)
        {
            d.exports.insert(prefix.to_string());
        }
    }
    /// Record a name looked up in the file's import table, or that could have been.
    pub(crate) fn rec_check_dep_import_lookup(&self, bare: Symbol) {
        if let Some(cell) = self.check.get()
            && let Some(record) = cell.borrow_mut().dep_rec.as_mut()
        {
            record.import_lookups.insert(bare);
        }
    }
    /// Record a global DEFINED in the file being checked (excluded from dep-keys).
    pub(crate) fn rec_check_dep_own(&self, sym: Symbol) {
        if let Some(cell) = self.check.get()
            && let Some(d) = cell.borrow_mut().dep_rec.as_mut()
        {
            d.own.insert(sym);
        }
    }

    /// Register a user-declared `(sig name type)` signature: `sym` is the
    /// module-qualified global symbol (the same key `def` would produce), `type_value`
    /// the raw type-expression form (e.g. `(int -> int)`). The value is `promote`d into
    /// the shared RUNTIME region first — the store is shared across the runtime's
    /// processes (`Arc`) and must outlive the LOCAL heap, exactly like a global. Read
    /// by the checker via [`Heap::declared_sig_value`]. Idempotent: a re-`def`/reload
    /// just overwrites. (No `version` bump — declared sigs aren't consulted by the
    /// per-process global inline cache.)
    pub fn set_declared_sig(&mut self, sym: Symbol, type_value: Value) {
        self.note_global_write(sym);
        // Promote + re-home + store under one `promote_lock` read guard, for the same
        // reason as a global `def` (`declared_sigs` is a shared root the drain scans, so
        // a handle stored here against a generation that flipped in between would re-pin
        // a draining generation — ADR-091 Stage 5). See `promote_rehome_publish`.
        self.promote_rehome_publish(type_value, |h, shared| {
            let replaced = h
                .runtime
                .declared_sigs
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(sym, shared);
            h.runtime
                .declared_sigs_version
                .fetch_add(1, std::sync::atomic::Ordering::Release);
            if replaced.is_none() {
                index_sig_owner(&h.runtime, sym);
            }
        });
    }

    /// Record `declarer` as the module whose load declared `sym`'s signature, or with `None`
    /// forget it: a sig the name's own module declares needs no entry (KI-424; see
    /// `RuntimeCode::sig_declarers`).
    pub fn set_sig_declarer(&self, sym: Symbol, declarer: Option<Symbol>) {
        let mut declarers = self
            .runtime
            .sig_declarers
            .write()
            .unwrap_or_else(|e| e.into_inner());
        match declarer {
            Some(module) => {
                declarers.insert(sym, module);
            }
            None => {
                declarers.remove(&sym);
            }
        }
    }

    /// The module that declared `sym`'s signature, when that is not the module `sym` is
    /// under (KI-424).
    pub fn sig_declarer(&self, sym: Symbol) -> Option<Symbol> {
        self.runtime
            .sig_declarers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&sym)
            .copied()
    }

    /// Forget every signature and type `module`'s load declared: those of its own names, its
    /// `type-alias`es, and those it declared over another module's names. What a reload in place
    /// does first, so a declaration the new text no longer makes is gone (KI-425): undefining
    /// the module's globals reaches neither a type, which binds none, nor another module's name.
    pub(crate) fn forget_declarations(&self, module: &str) {
        for key in self.declaration_keys_of(module) {
            self.note_global_write(key);
            self.remove_declared_sig(key);
        }
    }

    /// The declared-sig keys `module`'s load made: its own names, its aliases, and the names of
    /// other modules it declared.
    fn declaration_keys_of(&self, module: &str) -> Vec<Symbol> {
        let types = format!(
            "{}{module}",
            crate::builtins::modules::TYPE_ALIAS_KEY_PREFIX
        );
        let mut keys = self.declared_sig_names_of(Some(module));
        keys.extend(self.declared_sig_names_of(Some(&types)));
        keys.retain(|key| self.sig_declarer(*key).is_none());
        keys.extend(
            self.sig_declarers_snapshot()
                .into_iter()
                .filter(|(_, declarer)| crate::core::value::symbol_name_ref(*declarer) == module)
                .map(|(key, _)| key),
        );
        keys
    }

    /// Take out the declarations `modules` made and those of `names` (a file with no module
    /// declares root names), answering them for [`Heap::restore_declaration`]. What a file
    /// reloaded in place does before its forms run: a signature it no longer declares must not
    /// go on being enforced (KI-461). Copied out as messages, so nothing here is a handle a
    /// collection could move.
    pub(crate) fn take_declarations(
        &mut self,
        modules: &[Symbol],
        names: &[Symbol],
    ) -> Vec<TakenDeclaration> {
        let mut keys: Vec<Symbol> = names.to_vec();
        for module in modules {
            keys.extend(self.declaration_keys_of(crate::core::value::symbol_name_ref(*module)));
        }
        let mut taken = Vec::new();
        for key in keys {
            let own = self
                .runtime
                .declared_sigs
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .copied();
            // One of the prelude's own stays: only a runtime declaration can be taken back.
            let Some(Ok(form)) = own.map(|form| crate::process::to_message(self, form)) else {
                continue;
            };
            taken.push(TakenDeclaration {
                name: key,
                form,
                declarer: self.sig_declarer(key),
            });
            self.note_global_write(key);
            self.remove_declared_sig(key);
        }
        taken
    }

    /// Put back what [`Heap::take_declarations`] took, over whatever was declared since.
    pub(crate) fn restore_declaration(&mut self, taken: TakenDeclaration) {
        let form = crate::process::from_message(self, &taken.form);
        self.set_declared_sig(taken.name, form);
        self.set_sig_declarer(taken.name, taken.declarer);
    }

    /// Remove `sym`'s declaration from the runtime store and its two indexes.
    fn remove_declared_sig(&self, sym: Symbol) {
        let had_sig = self
            .runtime
            .declared_sigs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sym)
            .is_some();
        if had_sig {
            self.runtime
                .declared_sigs_version
                .fetch_add(1, Ordering::Release);
            unindex_sig_owner(&self.runtime, sym);
            self.set_sig_declarer(sym, None);
        }
    }

    /// Every `(signature name, declaring module)` pair [`Heap::sig_declarer`] answers.
    pub fn sig_declarers_snapshot(&self) -> Vec<(Symbol, Symbol)> {
        self.runtime
            .sig_declarers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(sym, module)| (*sym, *module))
            .collect()
    }

    /// The declared names module `owner` owns (`owner/name`, the name holding no further
    /// `/`), or with `None` the root names (no `/` at all), from both stores: what a module's
    /// contract sweep offers to the policy (`builtins::contracts::sweep`). Read from the
    /// owner index, so a sweep costs the module's own declarations, not every declaration in
    /// the runtime.
    pub fn declared_sig_names_of(&self, owner: Option<&str>) -> Vec<Symbol> {
        let key = owner.unwrap_or("");
        let prelude = self.runtime.prelude_sig_owners.get_or_init(|| {
            let mut grouped: HashMap<Box<str>, Vec<Symbol>> = HashMap::new();
            for name in self.prelude.declared_sigs.keys() {
                if let Some(module) = sig_owner_key(&crate::core::value::symbol_name(*name)) {
                    grouped.entry(module.into()).or_default().push(*name);
                }
            }
            grouped
        });
        let mut names: Vec<Symbol> = prelude.get(key).cloned().unwrap_or_default();
        if let Some(own) = self
            .runtime
            .declared_sig_owners
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
        {
            names.extend(own.iter().copied());
        }
        names
    }

    /// The qualified key of the ONE alias (`type-alias`) whose name ends in `/name` — the
    /// contract's fallback for a bare alias name checked away from where it was declared
    /// (KI-165) — or `None` when no alias, or two, answer. `is_alias` decides whether a
    /// store entry is an alias (the `%type` marker is the builtins layer's vocabulary).
    ///
    /// Memoised per process, keyed on the store's version: this is asked per checked VALUE
    /// under contracts, and the scan it answers with walks every declared signature in the
    /// runtime, several times per `conj`. A `type-alias` (a store insert) bumps the version
    /// and drops the memo. Keys only, never handles: a compaction relocates the store's
    /// values, and the caller re-reads the form through the live store by this key.
    pub fn alias_key_by_suffix(
        &self,
        name: Symbol,
        is_alias: impl Fn(&Heap, Symbol) -> bool,
    ) -> Option<Symbol> {
        let version = self
            .runtime
            .declared_sigs_version
            .load(std::sync::atomic::Ordering::Acquire);
        if let Some(cache) = self.type_alias_cache.get() {
            let cache = cache.borrow();
            if cache.0 == version
                && let Some(hit) = cache.1.get(&name)
            {
                return *hit;
            }
        }
        let suffix = format!("/{}", crate::core::value::symbol_name(name));
        let mut found = None;
        for (key, _) in self.declared_sigs_everywhere() {
            if !crate::core::value::symbol_name(key).ends_with(&suffix) {
                continue;
            }
            if is_alias(self, key) {
                if found.is_some() {
                    found = None;
                    break;
                }
                found = Some(key);
            }
        }
        let mut cache = self
            .type_alias_cache
            .get_or_init(|| Box::new(RefCell::new((u64::MAX, HashMap::new()))))
            .borrow_mut();
        if cache.0 != version {
            cache.0 = version;
            cache.1.clear();
        }
        cache.1.insert(name, found);
        found
    }

    /// Every `(sig …)` declared so far, as `(qualified-name, type-expression)`.
    ///
    /// Exists for the startup image (ADR-218): declared sigs live here rather than in the
    /// globals table, so an image that snapshots only globals silently loses them, and the
    /// checker quietly falls back to inferring from the body — `expects int` becomes
    /// `expects number | map`. Weaker advice, no error, which is the worst shape of bug.
    pub fn declared_sigs_snapshot(&self) -> Vec<(Symbol, Value)> {
        self.runtime
            .declared_sigs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect()
    }

    /// Every declaration in BOTH stores — the prelude image's and the runtime's — as
    /// `(qualified-name, type-expression)`. What the checker's type-alias table is built
    /// from (`protocol::type_alias_table`): an alias declared in the prelude or std is in
    /// the prelude store, one from a loaded module in the runtime's, and a bare alias
    /// name has to be resolved against all of them.
    pub fn declared_sigs_everywhere(&self) -> Vec<(Symbol, Value)> {
        let mut out: Vec<(Symbol, Value)> = self
            .prelude
            .declared_sigs
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect();
        out.extend(self.declared_sigs_snapshot());
        out
    }

    /// The raw type-expression `Value` a `(sig …)` declared for the qualified global
    /// `sym`, or `None`. The checker (`sig_of`) parses it to a signature and gives it
    /// precedence over primitive/curated/inferred sigs. See [`Heap::set_declared_sig`].
    pub fn declared_sig_value(&self, sym: Symbol) -> Option<Value> {
        self.runtime
            .declared_sigs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&sym)
            .copied()
            .or_else(|| self.prelude.declared_sigs.get(&sym).copied())
    }

    /// Record that module `ns` `(:use …)`s module `used` (idempotent).
    pub fn note_module_use(&self, ns: Symbol, used: Symbol) {
        let mut uses = self
            .runtime
            .module_uses
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let list = uses.entry(ns).or_default();
        if !list.contains(&used) {
            list.push(used);
        }
    }

    /// The modules `ns` `(:use …)`s, in the order its header named them.
    pub fn module_uses(&self, ns: Symbol) -> Vec<Symbol> {
        self.runtime
            .module_uses
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ns)
            .cloned()
            .unwrap_or_default()
    }

    /// Every module's `(:use …)` list, `(ns, used)` — what a startup image carries so a
    /// module it materialises, whose header it never evaluates, still resolves its sigs'
    /// type names as a source load would (`builtins::type_scope`).
    pub fn module_uses_snapshot(&self) -> Vec<(Symbol, Vec<Symbol>)> {
        self.runtime
            .module_uses
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(ns, used)| (*ns, used.clone()))
            .collect()
    }

    /// Remember that declaration `key` in module `ns` names the bare type `name`, which
    /// means nothing in `ns` yet (idempotent).
    pub fn note_type_scope_pending(&self, ns: Symbol, name: Symbol, key: Symbol) {
        let mut pending = self
            .runtime
            .type_scope_pending
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let list = pending.entry(ns).or_default();
        if !list.contains(&(name, key)) {
            list.push((name, key));
        }
    }

    /// Take the declarations of module `ns` waiting on the bare type `name` — on every name
    /// when `name` is `None` — out of the pending set, as their keys.
    pub fn take_type_scope_pending(&self, ns: Symbol, name: Option<Symbol>) -> Vec<Symbol> {
        let mut pending = self
            .runtime
            .type_scope_pending
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let Some(list) = pending.get_mut(&ns) else {
            return Vec::new();
        };
        let mut keys = Vec::new();
        list.retain(|&(waiting, key)| {
            let taken = name.is_none_or(|n| n == waiting);
            if taken && !keys.contains(&key) {
                keys.push(key);
            }
            !taken
        });
        keys
    }

    /// Restore the runtime's global bindings from a [`Heap::snapshot_globals`]
    /// snapshot, discarding every `def` made since it was taken — so a name `def`'d
    /// since the snapshot becomes unbound again, and a rebound name returns to its
    /// earlier value. The `def`'d code the bindings referenced is now unreachable and
    /// is reclaimed by the next RUNTIME compaction (which this call re-enables — see
    /// [`rt_collect_block`](Self::rt_collect_block) — after `snapshot_globals` suppressed it).
    ///
    /// `discard_scope` (KI-134, ADR-339): `None` replays every module load journalled since
    /// the snapshot over the restored table — `%isolate`'s contract. `Some(scope)` is the
    /// scratch-world contract (`%isolate-discard-loads`, which the stdlib image builder probes
    /// each module under): the loads written under isolate `scope` — this isolate's own thunk
    /// and whatever it spawned — are dropped from the journal and NOT replayed, while loads
    /// other processes made in the same window are replayed exactly as before, so a scratch
    /// probe cannot roll a bystander's module back either.
    ///
    /// Returns the names the replay re-bound — the module loads that survived — so the
    /// caller can keep the side facts a define carries beside its binding (the `defn-`
    /// privacy mark, the `defdyn` mark) for exactly those names when it restores its own
    /// snapshots of them. Without that a kept module came back with every private name
    /// public: the surface audit read forty `defn-` helpers as undocumented public API.
    pub fn restore_globals(
        &mut self,
        snapshot: GlobalsSnapshot,
        discard_scope: Option<u64>,
        own_scope: u64,
    ) -> Vec<Symbol> {
        // LIFO check: the live suppression depth must still equal what this snapshot set,
        // or snapshots were restored out of order and we'd release the wrong scope's
        // suppression (re-exposing an outer snapshot to KI-6). The newtype already rules
        // out restore-without-snapshot and double-restore; this catches reordering.
        debug_assert_eq!(
            self.rt_collect_block.get(),
            snapshot.block_depth,
            "restore_globals out of order — globals snapshots must be restored LIFO"
        );
        // Serialize with the registry read-modify-write (`registry_update`/`registry_cas`,
        // KI-22's lock) — KI-89. Those RMWs hold `registry_lock` from their read of the
        // registry global to their write. Without the lock here, a concurrent registration
        // could read `cur` before the swap and `env_define` its successor after it —
        // writing back a map computed from the PRE-restore table, resurrecting rolled-back
        // `*record-ids*`/`*impls*`/`*features*` entries while the ordinary bindings beside
        // them stayed rolled back (KI-89's orphaned record ids; sticky, since every later
        // snapshot carries them). Under the lock a racing RMW either completes first (and
        // is wiped — the isolation contract) or starts after (and reads the restored
        // table). Lock order is registry_lock → globals lock here and in every RMW, so no
        // inversion.
        // Clone the Arc so the guard borrows a LOCAL, leaving `&mut self` free for the
        // journal replay below (the same shape `registry_update` uses).
        let rt = self.runtime.clone();
        let _registry = rt.registry_lock.lock().unwrap_or_else(|e| e.into_inner());
        // KI-134 (ADR-339): the snapshot rolls back every write since it was taken,
        // including a MODULE LOAD's — this process's own first-use load inside the window,
        // or a concurrent process's — whose bindings and registrations other processes may
        // be using right now. Isolation rolls back what a test did, not what a load did: the
        // journalled load writes are replayed over the snapshot. A define is re-bound as it
        // was; a registry write is re-applied as the OPERATION it was, so the entries the
        // isolate itself registered stay rolled back (see `LoadWrite`).
        //
        // Replayed into a PRIVATE copy first, then installed with the ONE swap below. Readers
        // are not under this lock: swapping the bare snapshot in and replaying into the live
        // table would leave a window in which a worker's `conj` dispatches against an
        // `*impls*` table its record is not in. Copied out under the journal lock, applied after it
        // (the apply allocates and takes `promote_lock`); still under `registry_lock`, so no
        // registry read-modify-write interleaves with the rebuild.
        // The saved table leaves the process's own data here and is in this function's
        // hands until the swap below: the process answers no drain meanwhile
        // (`restoring_globals`), so no generation the table names can be freed under it.
        let mut table = {
            let extras = self.extras_mut();
            debug_assert_eq!(
                extras.globals_snapshots.len(),
                snapshot.saved_depth,
                "restore_globals out of order — globals snapshots must be restored LIFO"
            );
            extras.restoring_globals = true;
            extras.globals_snapshots.pop().unwrap_or_default()
        };
        // The writer journal rolls back with the table (ADR-582): a write the isolate made,
        // or a load it discards, credited or retired a writer the restore must take back too.
        let mut writers = snapshot.writers;
        let mut rebound: Vec<Symbol> = Vec::new();
        let replay: Vec<LoadWrite> = {
            let mut j = self
                .runtime
                .load_journal
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mark = snapshot.journal_mark;
            let mine = |scope: u64| discard_scope == Some(scope);
            // A DIRECT load frame's writes (KI-170) belong to the isolate that loaded the
            // file: replayed for everyone else's restore, so a bystander cannot roll the
            // loader's module back mid-use, and discarded — dropped from the journal too, or
            // a later bystander restore would resurrect them — by the loader's own. Without
            // this, the scoped test runner's per-file `%isolate` replayed the file's own
            // `defmodule` defs over its restore, and every test file's top-level def leaked
            // into the next (`nest::named_files_scoped`, `bare_names_test` — red on
            // `c8c58c41`).
            let own_direct = |scope: u64, direct: bool| direct && scope == own_scope;
            let writes = j
                .entries
                .iter()
                .filter(|(seq, scope, direct, _)| {
                    *seq >= mark && !mine(*scope) && !own_direct(*scope, *direct)
                })
                .map(|(_, _, _, w)| w.clone())
                .collect();
            if discard_scope.is_some() {
                // The scratch window's own loads are gone for good: nobody may replay them.
                j.entries
                    .retain(|(seq, scope, _, _)| !(*seq >= mark && mine(*scope)));
            }
            // This isolate's own direct loads are over with its run: nobody may replay them.
            j.entries
                .retain(|(seq, scope, direct, _)| !(*seq >= mark && own_direct(*scope, *direct)));
            j.outstanding = j.outstanding.saturating_sub(1);
            if j.outstanding == 0 {
                j.entries.clear();
            }
            writes
        };
        if !replay.is_empty() {
            for w in replay {
                match w {
                    LoadWrite::Define { sym, val } => {
                        // `val` is already a RUNTIME handle; the publish re-homes it into the
                        // current generation under the guard `env_define` uses.
                        self.promote_rehome_publish(val, |_h, shared| {
                            table.insert(sym, shared).is_some()
                        });
                        rebound.push(sym);
                    }
                    LoadWrite::Registry {
                        sym,
                        op,
                        path,
                        val,
                        writer,
                        guard,
                    } => {
                        let cur = table.get(&sym).copied().unwrap_or(Value::nil());
                        if !self.writer_guard_holds(&writers, sym, op, &path, val, cur, guard) {
                            continue;
                        }
                        if let Some(next) = self.registry_next(cur, op, &path, val) {
                            // ADR-582: the replayed load's writes are credited over the
                            // writer journal the snapshot restores, as its values are.
                            self.record_registry_writer(
                                &mut writers,
                                sym,
                                op,
                                &path,
                                val,
                                cur,
                                writer,
                            );
                            self.promote_rehome_publish(next, |_h, shared| {
                                table.insert(sym, shared).is_some()
                            });
                        }
                    }
                    LoadWrite::Undefine { sym } => {
                        table.remove(&sym);
                    }
                }
            }
        }
        // Wholesale table swap — invalidate every stamped global inline cache. This one
        // bumps the code epoch too (ADR-217): a restore can *replace or remove* bindings
        // a compiled arm baked in, so it is a rebind in every sense that matters.
        //
        // The bumps happen while the write guard is still held (KI-193). Bumped after the
        // unlock, a reader could take the restored table (a module's names gone) and then
        // serve `*features*` from its cache at the old version, still listing the module:
        // `require-one` short-circuits on it, the `:use` imports nothing, and every bare use
        // in that file dies `unbound symbol`. That is the `[refer] imported NOTHING` shape.
        // An aging cycle may have run since the snapshot (KI-474), and the table may still
        // name the generation it vacated. Install only current-generation handles: wait out
        // a cycle in flight, then, with `promote_lock` held so none can start before the
        // swap, copy what the table holds of the draining generation through the drain's
        // map, the copies the migrated globals already hold.
        let promote_guard = loop {
            let guard = crate::core::sync::read(&rt.promote_lock);
            if !rt.aging.load(Ordering::Acquire) {
                break guard;
            }
            drop(guard);
            std::thread::yield_now();
        };
        if self.drain_active() {
            let (_, generation) = self.drain_identity();
            self.copy_table_out_of_gen_locked(generation, &mut table);
        }
        #[cfg(test)]
        super::table_swap_probe::begin(&self.runtime.version, &self.runtime.code_epoch);
        {
            let mut globals = self.runtime.globals_write();
            *globals = table;
            // Beside the table, under the registry lock both were rebuilt under.
            *self
                .runtime
                .registry_writers
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = writers;
            self.features_audit_table(&globals, "isolate restore");
            self.runtime.version.fetch_add(1, Ordering::Relaxed);
            self.runtime.code_epoch.fetch_add(1, Ordering::Relaxed);
            // A restore can drop bindings as well as add them, so the count alone no
            // longer names the set (see `RuntimeCode::removals`).
            self.runtime.removals.fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(test)]
        super::table_swap_probe::end(&self.runtime.version, &self.runtime.code_epoch);
        drop(promote_guard);
        self.extras_mut().restoring_globals = false;
        // Release the compaction suppression `snapshot_globals` took: the snapshot is no
        // longer outstanding, so a relocation can no longer strand it (KI-6).
        self.end_rt_collect_block();
        rebound
    }

    /// Walk to the global scope at the bottom of the frame chain.
    pub fn env_root(&self, env: EnvId) -> EnvId {
        let mut cur = env;
        loop {
            if cur == EnvId::GLOBAL {
                return EnvId::GLOBAL;
            }
            match self.env_frame(cur).parent {
                Some(p) => cur = p,
                None => return cur, // the prelude builder's local root
            }
        }
    }
}

/// The owner index key of a declared name: the module part (before the last `/`), `""` for a
/// root name with no `/`, and `None` for a name the sweep never offers (`/` itself, whose
/// slash leads). The same partition `builtins::contracts`' sweep made by spelling.
fn sig_owner_key(text: &str) -> Option<&str> {
    match text.rfind('/') {
        None => Some(""),
        Some(0) => None,
        Some(slash) => Some(&text[..slash]),
    }
}

fn index_sig_owner(runtime: &RuntimeCode, sym: Symbol) {
    let text = crate::core::value::symbol_name(sym);
    if let Some(module) = sig_owner_key(&text) {
        runtime
            .declared_sig_owners
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .entry(module.into())
            .or_default()
            .push(sym);
    }
}

fn unindex_sig_owner(runtime: &RuntimeCode, sym: Symbol) {
    let text = crate::core::value::symbol_name(sym);
    if let Some(module) = sig_owner_key(&text) {
        let mut owners = runtime
            .declared_sig_owners
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(names) = owners.get_mut(module) {
            names.retain(|name| *name != sym);
        }
    }
}

#[cfg(test)]
mod dynamics_index_tests {
    use super::*;

    /// The index a global read consults before scanning the dynamic stack must name exactly
    /// the symbols on it: a stale entry costs a scan, but a MISSING one would hide a live
    /// `binding` and read the global default instead.
    #[test]
    fn a_global_read_sees_exactly_the_bindings_left_on_the_dynamic_stack() {
        let mut heap = Heap::new();
        let (a, b) = (
            crate::core::value::intern("dyn-index-a"),
            crate::core::value::intern("dyn-index-b"),
        );
        // `Value` has no `==`; every value bound here is an int.
        let read = |heap: &Heap, s| {
            heap.env_get(EnvId::GLOBAL, s).map(|v| match v.unpack() {
                ValueRef::Int(n) => n,
                _ => panic!("only ints are bound here"),
            })
        };

        heap.push_dynamic(a, Value::int(1));
        heap.push_dynamic(b, Value::int(2));
        heap.push_dynamic(a, Value::int(3));
        assert_eq!(read(&heap, a), Some(3), "the innermost binding wins");
        assert_eq!(read(&heap, b), Some(2));

        // Dropping the inner `a` leaves the outer one visible: a count, not a set.
        heap.truncate_dynamics(2);
        assert_eq!(read(&heap, a), Some(1), "the outer `a` is still bound");
        assert_eq!(read(&heap, b), Some(2));

        heap.truncate_dynamics(1);
        assert_eq!(read(&heap, b), None, "`b` has left the stack");
        assert_eq!(read(&heap, a), Some(1));
        assert!(heap.dynamics.binds(a) && !heap.dynamics.binds(b));

        // Rebinding after a truncation is indexed again.
        heap.push_dynamic(b, Value::int(4));
        assert_eq!(read(&heap, b), Some(4));

        heap.truncate_dynamics(0);
        assert_eq!((read(&heap, a), read(&heap, b)), (None, None));
        assert!(!heap.dynamics.binds(a) && !heap.dynamics.binds(b));
    }
}
