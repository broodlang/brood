//! VM body cache + inline caches (child of heap).
use super::*;

/// One global-read inline-cache entry (ADR-096): the value a compiled
/// `Node::GlobalIc` read from the shared global table, stamped with the epoch.
/// Same validation discipline as [`CallIcEntry`] (sym + epoch), same
/// immovability invariant on `value`.
pub struct GlobalIcEntry {
    pub sym: Symbol,
    pub epoch: u64,
    pub value: Value,
}

/// Number of impl `id → fn` associations one op's dispatch cache holds — a small
/// **polymorphic** cache (ADR-172 §7). A single slot (monomorphic) thrashes on an op
/// applied over mixed identities in one loop (`->string`/`inspect` across a heterogeneous
/// collection, a comparator over several record types), re-resolving on every call; a
/// handful of ways cover the common degree of polymorphism at a fixed, tiny cost.
pub const DISPATCH_IC_WAYS: usize = 4;

/// One op's ability-dispatch inline cache (ADR-172 §7). Held in [`Heap::dispatch_ics`],
/// keyed by an op's `[ability op]` symbol pair packed into a `u64`; memoises up to
/// [`DISPATCH_IC_WAYS`] `id → impl-fn` associations, all validated by a single shared
/// `epoch`. Each `callee` is immovable — it lives in `*impls*`, which `register-impl`
/// promotes to RUNTIME by `def` — and a reload (`def *impls*`) or a RUNTIME compaction
/// bumps `global_epoch`, so the whole entry goes stale and re-resolves. Semantically a
/// pure memo of `impl-for`, invisible to the language.
pub struct DispatchIcEntry {
    pub epoch: u64,
    /// Valid ways `0..len`; the dispatch `id` of each cached association.
    pub ids: [Symbol; DISPATCH_IC_WAYS],
    /// The impl fn cached for the matching `ids[i]`.
    pub callees: [Value; DISPATCH_IC_WAYS],
    /// Number of populated ways (`<= DISPATCH_IC_WAYS`).
    pub len: u8,
    /// Round-robin victim once full — evicts the oldest way, so a genuinely
    /// megamorphic op keeps churning the same slots rather than growing.
    pub cursor: u8,
}

/// [`Heap::vm_cache`]: the compiled-body map, and the memo of native code's computed-head
/// calls that is derived from it ([`ComputedCallEntry`]). The map is private to this module
/// and [`Self::write`] — its mutable accessor — drops the memo, so no write to the map can
/// leave a memo of an earlier lookup behind: whatever the write did (a free-epoch or
/// stale-binding sync, a compaction, a hibernate shrink, a new body), the next call
/// resolves from the map again. One exception, [`Self::write_derived`], for writes that
/// change no lookup's answer. The memo is boxed and allocated at its first entry: inline,
/// it would put ~600 B on every process, most of which never make such a call
/// (`tests/process_floor.rs`).
#[derive(Default)]
pub(crate) struct VmCacheCell {
    map: RefCell<VmCache>,
    // A `Cell`, taken and put back, not a `RefCell`: the borrow flag would be eight more
    // bytes on every process.
    #[cfg(feature = "jit")]
    calls: Cell<Option<Box<ComputedCalls>>>,
}

impl VmCacheCell {
    pub fn borrow(&self) -> std::cell::Ref<'_, VmCache> {
        self.map.borrow()
    }

    pub fn write(&self) -> std::cell::RefMut<'_, VmCache> {
        #[cfg(feature = "jit")]
        self.calls.set(None);
        self.map.borrow_mut()
    }

    /// Mutable access that keeps the memo — for remembering what an existing entry already
    /// implies (an arity's [`ArmHandle`](crate::eval::compile::ArmHandle), derived from the
    /// entry's own body) and nothing else. Every caller resolves on every call, so dropping
    /// the memo here would make each closure lookup forget every computed call.
    pub fn write_derived(&self) -> std::cell::RefMut<'_, VmCache> {
        self.map.borrow_mut()
    }
}

/// Slots in the computed-call memo. A power of two (the slot is a mask of the key).
#[cfg(feature = "jit")]
// (32: every function a native arm reaches by a tail call is resolved here too, since
// d9c8d1d75, and eight slots thrashed between them: a 3D game's tick 2% heavier. The memo is
// allocated at its first entry, so a process that makes no such call pays nothing. 128 once
// keyed by template: every function value a game's step hands `seq/mapv` and `fold` is in
// it, some dozens of them, and 32 slots evicted one another's.)
const COMPUTED_CALL_SLOTS: usize = 128;

#[cfg(feature = "jit")]
type ComputedCalls = [Option<ComputedCallEntry>; COMPUTED_CALL_SLOTS];

/// What native code's computed-head call to a closure resolved to at `argc`: the arm and
/// the arm's IC block — two of the lookups `jit_dispatch_call` otherwise repeats on every
/// call (`compiled_arm_for`, `vm_arm_block`). Keyed on the closure's TEMPLATE — its
/// [`cache_key`](crate::eval::compile::cache_key), the body form every instance of one `fn`
/// shares — not on the instance: a function that makes its `(fn (x) …)` afresh each time it
/// runs hands `seq/mapv` a new instance every time, and an instance's entry was missed on
/// each one's first call (a two-item `mapv` half the time). The env, the one thing an
/// instance fixes, is read from the closure at the call. Held in [`VmCacheCell`], so any
/// write to the body cache drops it. Beyond that, stamped with the `epoch`: a `def`, a
/// module load, a compaction or a freed RUNTIME generation (whose slots are reused with
/// bit-identical handles, so a `Runtime` key's bits can come to name another closure — the
/// free also clears the body cache, which drops the memo, but only when this process next
/// syncs). As for the named-head IC (ADR-096). A key is never a LOCAL handle, so a
/// collection moves nothing an entry holds.
#[cfg(feature = "jit")]
pub(crate) struct ComputedCallEntry {
    key: u64,
    argc: u32,
    epoch: u64,
    arm: crate::eval::compile::ArmRef,
    bases: (u32, u32),
    /// The arm's frame is exactly the call's arguments, then its captures and nil, and the
    /// closure is not a contract's: what [`Heap::computed_call_link`] serves. Fixed for the
    /// entry's life (an arm's shape and a template's module never change), so it is decided
    /// once, at the put.
    linkable: bool,
}

#[cfg(feature = "jit")]
fn computed_call_slot(key: u64, argc: u32) -> usize {
    // A key's bits are a handle's, rotated (`shared_bits`): fold the halves; argc separates
    // one closure's arities.
    ((key ^ (key >> 32) ^ (key >> 1) ^ u64::from(argc)) as usize) & (COMPUTED_CALL_SLOTS - 1)
}

/// What a call site's head resolved to, as far as the call IC caches it: a closure, a
/// builtin or a keyword (the three callable kinds). Any other value is not cached, and
/// the site resolves it again on its next call, as a cold site does.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum CalleeKind {
    Fn,
    Native,
    Keyword,
    /// A contract shim the dispatcher enters (ADR-748): the entry's arm is its ORIGINAL's, for
    /// a call whose arguments the kernel vouches for (ADR-773). Read only through
    /// [`CallIcEntry::contracted_arm`]; to every other reader the entry is arm-less, as a
    /// shim's always was, so nothing links or runs the original without the vouching.
    Shim,
}

/// One call-site inline-cache entry — see the [`Heap::vm_call_ics`] field doc.
///
/// **48 bytes, and the size is the point**: one entry per call site a process has run, so
/// it is the largest single item in a parked green process (`(%ic-stats)`). The callee is
/// held as `kind` + `callee_bits` rather than a `Value`, which is 24 bytes for the sake of
/// `Pid`'s second word and would make this 64 (`call_ic_entry_is_48_bytes`).
///
/// The callee is always an immovable (PRELUDE/RUNTIME/atom) value: global bindings are
/// promoted by `env_define`, so the LOCAL collector never relocates it; the runtime
/// compactor would, but it bumps the epoch this entry is validated against, so a stale
/// handle is never read.
pub struct CallIcEntry {
    sym: Symbol,
    /// The call's argument count. A site with more than `u16::MAX` literal arguments is
    /// never cached.
    argc: u16,
    kind: CalleeKind,
    epoch: u64,
    /// The callee's handle: a `ClosureId`'s or `NativeId`'s word, or a keyword's symbol.
    callee_bits: u64,
    /// The VM fast path: the callee's compiled arm for `argc`, when the callee resolved
    /// to a non-passthrough VM-eligible closure. Held as a process-local
    /// [`ArmHandle`](crate::eval::compile::ArmHandle) so the per-call probe clone is never
    /// contended when the arm is runtime-shared (KI-40).
    arm: Option<crate::eval::compile::ArmRef>,
    /// The arm's captured env. Meaningless when `arm` is `None`.
    env: EnvId,
    /// The callee arm's IC block in **this process** (resolved once at install via
    /// [`Heap::vm_arm_block`]), so entering the callee on an IC hit sets the cursors
    /// without a registry lookup on the hot path. Meaningless when `arm` is `None`.
    callee_bases: (u32, u32),
}

// Pinned at compile time as well as by `call_ic_entry_is_48_bytes`: a field added without
// packing fails the build rather than growing every process.
const _: () = assert!(std::mem::size_of::<Option<CallIcEntry>>() == 48);

impl CallIcEntry {
    /// The entry for `callee` at `sym`/`argc`/`epoch`, or `None` for one the IC does not
    /// hold: a callee that is not a closure, builtin or keyword, or an `argc` past `u16`.
    fn new(
        sym: Symbol,
        argc: u32,
        epoch: u64,
        callee: Value,
        arm: Option<(crate::eval::compile::ArmRef, EnvId)>,
    ) -> Option<CallIcEntry> {
        let (kind, callee_bits) = match callee {
            Value::Fn(id) => (CalleeKind::Fn, id.0),
            Value::Native(id) => (CalleeKind::Native, id.0),
            Value::Keyword(k) => (CalleeKind::Keyword, u64::from(k)),
            _ => return None,
        };
        let (arm, env) = match arm {
            Some((arm, env)) => (Some(arm), env),
            None => (None, EnvId::GLOBAL),
        };
        Some(CallIcEntry {
            sym,
            argc: u16::try_from(argc).ok()?,
            kind,
            epoch,
            callee_bits,
            arm,
            env,
            // Overwritten inside `vm_call_ic_put`, which resolves the callee's block.
            callee_bases: (0, 0),
        })
    }

    fn callee(&self) -> Value {
        match self.kind {
            CalleeKind::Fn | CalleeKind::Shim => {
                Value::Fn(crate::core::value::ClosureId(self.callee_bits))
            }
            CalleeKind::Native => Value::Native(crate::core::value::NativeId(self.callee_bits)),
            CalleeKind::Keyword => Value::Keyword(self.callee_bits as Symbol),
        }
    }

    /// The callee's own arm — never a shim's original's (see [`CalleeKind::Shim`]).
    fn arm(&self) -> Option<(&crate::eval::compile::ArmRef, EnvId)> {
        if self.kind == CalleeKind::Shim {
            return None;
        }
        self.held_arm()
    }

    /// A shim entry's original's arm.
    #[cfg(feature = "jit")]
    fn contracted_arm(&self) -> Option<(&crate::eval::compile::ArmRef, EnvId)> {
        if self.kind != CalleeKind::Shim {
            return None;
        }
        self.held_arm()
    }

    /// Whichever arm the entry holds, for the install's own bookkeeping.
    fn held_arm(&self) -> Option<(&crate::eval::compile::ArmRef, EnvId)> {
        self.arm.as_ref().map(|arm| (arm, self.env))
    }

    fn matches(&self, sym: Symbol, argc: u32, epoch: u64) -> bool {
        self.sym == sym && u32::from(self.argc) == argc && self.epoch == epoch
    }
}

/// IR-readable mirror of one call site's fast-link, indexed by site id in
/// [`Heap::vm_fast_links`]. `#[repr(C)]` with no niche so JIT'd code can load each
/// field at a fixed offset (epoch at +0, code at +8, …). A `code` of 0 marks an
/// empty/invalidated slot; a slot is only honoured when `epoch == global_epoch()`,
/// which the IR checks before reading the rest. `code` is the native entry pointer as
/// a `u64` (not a `*const u8`) — like [`CallIcEntry::fast`], so the table stays
/// `Send`/`Sync` for a process that migrates worker threads; the IR loads it as a
/// pointer. `env` is an [`EnvId`]'s raw word.
#[repr(C)]
#[derive(Clone, Copy)]
#[cfg_attr(not(feature = "jit"), allow(dead_code))]
pub struct FastLink {
    pub epoch: u64,
    pub code: u64,
    pub env: u64,
    pub nslots: u32,
    /// The IC entry's callee symbol and arity this slot was resolved for. The IR's
    /// fast path checks them against the call site's *baked* `head`/`argc` (alongside
    /// the epoch guard) before honouring the slot — without this, a call-site id reused
    /// across a [`Self::runtime_collect`] table clear (ADR-096) lets one arm read a
    /// fast-link another arm populated for a *different* callee, then jump into the wrong
    /// native code with the wrong arity (a SIGSEGV in release). The IC probe paths already
    /// validate sym+argc+epoch; mirroring them here closes the same hole on the raw-load
    /// fast path. `u32::MAX` head/`0` argc in an [`Self::EMPTY`] slot match nothing real.
    pub sym: u32,
    pub argc: u32,
    /// The callee arm's IC block bases in **this process** (its `(cur_ic_base, cur_gic_base)`),
    /// mirrored from the [`CallIcEntry::callee_bases`] this slot was resolved from. The IR
    /// loads them alongside `code`/`nslots`/`env` and hands them to `brood_rt_fast_frame`, so
    /// [`jit_run_fast_link`] can install the callee's cursors around its native call the same
    /// way the cloning native-link path does (KI-20) — without re-reading the table on the hot
    /// path. `0` for a native flat cell (a builtin runs no IC-using arm). The `set_ic_bases`
    /// this feeds is two `Cell` writes, so it costs no lookup — the whole point of riding here
    /// rather than being re-resolved in the runtime callback.
    ///
    /// [`jit_run_fast_link`]: crate::eval::compile::jit_run_fast_link
    pub callee_ic_base: u32,
    pub callee_gic_base: u32,
}

impl FastLink {
    /// An empty slot: `code == 0` and an epoch (`u64::MAX`) no real `global_epoch`
    /// reaches, so the IR's `epoch == global_epoch()` guard misses it either way.
    const EMPTY: FastLink = FastLink {
        epoch: u64::MAX,
        code: 0,
        env: 0,
        nslots: 0,
        sym: u32::MAX,
        argc: 0,
        callee_ic_base: 0,
        callee_gic_base: 0,
    };
}

/// A key into the compiling-VM body cache ([`Heap::vm_cache_arm`]). Two stable
/// handle spaces are namespaced apart (ADR-076 §2c): a top-level closure is keyed
/// by its own RUNTIME [`ClosureId`] handle; a local-capturing closure is keyed by
/// the immovable **body-code handle** its (recycled LOCAL) `ClosureId` points at.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum VmCacheKey {
    /// A closure keyed by its closure-handle `.0` — the fallback, for a closure whose
    /// body has no stable handle to key on.
    Runtime(u64),
    /// A closure keyed by the `.0` of its first arm's first body form, which must be a
    /// **non-LOCAL** (PRELUDE/RUNTIME) pair. This is the *AST* identity, and it is the
    /// preferred key for every region (ADR-215): a closure INSTANCE handle is not stable
    /// — a `spawn` thunk, or any no-capture closure, is promoted afresh on every creation
    /// and so gets a new RUNTIME handle each time — while its `fn` form is one cell in
    /// shared code, identical in every process of the runtime. Keying on it is what lets
    /// the compiled form be reused across creations *and* shared across processes.
    Body(u64),
}

/// One compiling-VM body-cache entry: the compiled closure, plus the process-local
/// [`ArmHandle`](crate::eval::compile::ArmHandle) memo that
/// [`Heap::vm_cache_arm_handle`] fills on the first call of each arity.
///
/// The memo lives *inside* the entry so it shares the entry's lifetime exactly — every
/// `vm_cache` `clear()` (free-epoch sync, hibernate's deep shrink, post-compaction) drops
/// the handles with the arms they name, and a re-`put` replaces both together. That is what
/// makes it obligation-free where a side table would not be; see `vm_cache_arm_handle`.
pub struct VmCacheEntry {
    /// The compiled body, or `None` for a closure this VM cannot compile (defer to the
    /// tree-walker) — the state the cache records so the decision is made once.
    cc: Option<Arc<crate::eval::compile::CompiledClosure>>,
    /// `(argc, handle)`, memoized on first resolution. Inline for the arities a closure is
    /// actually called at — nearly always one, occasionally two.
    handles: smallvec::SmallVec<[(u32, Option<crate::eval::compile::ArmRef>); 2]>,
}

impl VmCacheEntry {
    fn new(cc: Option<Arc<crate::eval::compile::CompiledClosure>>) -> Self {
        Self {
            cc,
            handles: smallvec::SmallVec::new(),
        }
    }
}

impl VmCacheKey {
    /// The key's identity as one `u64`, for the computed-call memo (whose key space must
    /// distinguish the two variants; the same fold as [`Hash`]).
    #[inline]
    pub fn shared_bits(self) -> u64 {
        let (tag, v) = match self {
            VmCacheKey::Runtime(x) => (0u64, x),
            VmCacheKey::Body(x) => (1u64, x),
        };
        v.rotate_left(1) ^ tag
    }
}

impl std::hash::Hash for VmCacheKey {
    /// Hash to a single `u64` (variant bit folded into the handle), so the fast
    /// [`SymbolHasher::write_u64`] path runs instead of the derived multi-write.
    /// The two handle spaces are already disjoint by construction, but the variant
    /// fold keeps the key total even if that ever changed.
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        let (tag, v) = match *self {
            VmCacheKey::Runtime(x) => (0u64, x),
            VmCacheKey::Body(x) => (1u64, x),
        };
        h.write_u64(v.rotate_left(1) ^ tag);
    }
}

impl Heap {
    // ===== Compiling-VM body cache and inline caches (ADR-076/096) =============

    /// The memoised resolve of a computed-head call from native code to closure `callee`
    /// with `argc` args — `None` on a miss, when the caller resolves and
    /// [`Self::computed_call_put`]s. See [`ComputedCallEntry`] for what each stamp guards.
    #[cfg(feature = "jit")]
    #[inline]
    pub fn computed_call_probe(
        &self,
        callee: crate::core::value::ClosureId,
        argc: u32,
        epoch: u64,
    ) -> Option<(crate::eval::compile::ArmRef, EnvId, (u32, u32))> {
        self.computed_call_lookup(callee, argc, epoch, false)
    }

    /// [`Self::computed_call_probe`] for a call native code may link straight to — the
    /// memoised entry when it is [`ComputedCallEntry::linkable`], else `None` (and the call
    /// takes the general dispatch, which resolves and links what it can).
    #[cfg(feature = "jit")]
    #[inline]
    pub fn computed_call_link(
        &self,
        callee: crate::core::value::ClosureId,
        argc: u32,
        epoch: u64,
    ) -> Option<(crate::eval::compile::ArmRef, EnvId, (u32, u32))> {
        self.computed_call_lookup(callee, argc, epoch, true)
    }

    #[cfg(feature = "jit")]
    #[inline]
    fn computed_call_lookup(
        &self,
        callee: crate::core::value::ClosureId,
        argc: u32,
        epoch: u64,
        linkable_only: bool,
    ) -> Option<(crate::eval::compile::ArmRef, EnvId, (u32, u32))> {
        // ADR-964: while a module load records its reads, `compiled_arm_for` sends the
        // project's functions to the tree-walker; an entry made before it must not link
        // them past that.
        if self.recording_load_reads() {
            return None;
        }
        let key = crate::eval::compile::cache_key(self, callee)?.shared_bits();
        // A peer freeing a generation clears our body cache here, which drops the memo.
        self.sync_free_epoch();
        let slots = self.vm_cache.calls.take()?;
        let hit = slots[computed_call_slot(key, argc)]
            .as_ref()
            .filter(|e| {
                e.key == key && e.argc == argc && e.epoch == epoch && (e.linkable || !linkable_only)
            })
            .map(|e| (e.arm.clone(), e.bases));
        self.vm_cache.calls.set(Some(slots));
        let (arm, bases) = hit?;
        let env = self.closure(callee).env.unwrap_or_else(|| self.global());
        Some((arm, env, bases))
    }

    /// Forget every computed-head call this process memoised, so a test can ask whether a
    /// run made one (ADR-966's guard: a tail call made in place makes none).
    // (`debug_assertions` as well: the tests that ask are built only then, `jit_runtime/link.rs`)
    #[cfg(all(test, feature = "jit", debug_assertions))]
    pub(crate) fn computed_calls_forget(&self) {
        self.vm_cache.calls.set(None);
    }

    /// Remember what a computed-head call to `callee` just resolved to — after the resolve,
    /// which may itself have written the body cache (and so dropped the memo).
    #[cfg(feature = "jit")]
    pub fn computed_call_put(
        &self,
        callee: crate::core::value::ClosureId,
        argc: u32,
        epoch: u64,
        arm: &crate::eval::compile::ArmRef,
        bases: (u32, u32),
    ) {
        let Some(key) = crate::eval::compile::cache_key(self, callee) else {
            return;
        };
        let key = key.shared_bits();
        let linkable = arm.nslots > 0
            && !arm.receive_at_head
            && arm.frame_is_exactly_args(argc as usize)
            && !crate::builtins::contracts::authored_by_contracts(self, callee);
        let mut slots = self
            .vm_cache
            .calls
            .take()
            .unwrap_or_else(|| Box::new(std::array::from_fn(|_| None)));
        slots[computed_call_slot(key, argc)] = Some(ComputedCallEntry {
            key,
            argc,
            epoch,
            arm: arm.clone(),
            bases,
            linkable,
        });
        self.vm_cache.calls.set(Some(slots));
    }

    /// **RUNTIME collector — Stage 4.** Clear this process's [`Self::vm_cache`] once
    /// if a generation was freed since it was last synced. A freed slot is reused by
    /// aging with bit-identical `(gen, index)` handles, and `vm_cache` keys on those
    /// bits (not `version`), so a stale compiled body could otherwise be served for a
    /// *new* closure. The version-stamped caches self-heal on the `version` bump a
    /// free also does; only `vm_cache` needs this one-shot clear. Called on the
    /// `vm_cache` read path — one acquire load + compare in the common (no-free) case
    /// (free on x86; see [`Self::free_epoch_now`] for why it is not `Relaxed`).
    #[inline]
    fn sync_free_epoch(&self) {
        let cur = self.free_epoch_now();
        if self.seen_free_epoch.get() != cur {
            self.vm_cache.write().clear();
            self.seen_free_epoch.set(cur);
        }
        // ADR-366: a body compiled before a module it references was lazily loaded has been
        // marked stale somewhere in the runtime. Drop this process's cached entries that carry
        // the mark — once per advance, so the arms' (cold) flags are read only here.
        let stale = self.runtime.stale_gen.load(Ordering::Relaxed);
        if self.seen_stale_gen.get() != stale {
            self.vm_cache
                .write()
                .retain(|_, e| !e.cc.as_ref().is_some_and(|cc| cc.stale_bindings()));
            self.seen_stale_gen.set(stale);
        }
    }

    /// Mark `arm` as compiled against bindings a module load has since changed (ADR-366): set
    /// its flag, advance the runtime's `stale_gen` so every process's next cache lookup drops
    /// it, and remember its `uid` so a running loop of this process adopts the recompile.
    pub fn mark_arm_stale(&self, arm: &crate::eval::compile::CompiledArm) {
        arm.stale_bindings.store(true, Ordering::Release);
        self.stale_arm_uid.set(arm.uid);
        self.runtime.stale_gen.fetch_add(1, Ordering::Release);
    }

    /// The `uid` of the arm this process most recently marked stale, or 0 (ADR-366).
    #[inline]
    pub fn stale_arm_hint(&self) -> u64 {
        self.stale_arm_uid.get()
    }

    /// [`Self::vm_cache_arm`] WITHOUT the sync — the entry exactly as this process holds it,
    /// stale mark and all. For the `%vm-arm-stale?` probe, whose question is whether an
    /// entry is still waiting to be dropped; the syncing readers would answer it by dropping
    /// it.
    pub fn vm_cache_arm_raw(
        &self,
        k: VmCacheKey,
        argc: usize,
    ) -> Option<Arc<crate::eval::compile::CompiledArm>> {
        self.vm_cache
            .borrow()
            .get(&k)
            .and_then(|e| e.cc.as_ref().and_then(|cc| cc.arm_for(argc).cloned()))
    }

    /// Read-only lookup of the `argc` arm for closure key `k` — no handle, no memo.
    ///
    /// For the two readers that want the arm itself and must leave the cache exactly as they
    /// found it: the JIT's leaf probe (`probe_arm_for`, which must not install anything) and
    /// the tiering election's `cached_arm_for` (a pure "is this still the same arm?" read,
    /// where compiling would be re-entrant). Every path that is about to *call* the arm wants
    /// [`Self::vm_cache_arm_handle`] instead.
    pub fn vm_cache_arm(
        &self,
        k: VmCacheKey,
        argc: usize,
    ) -> Option<Option<Arc<crate::eval::compile::CompiledArm>>> {
        self.sync_free_epoch();
        self.vm_cache
            .borrow()
            .get(&k)
            .map(|e| e.cc.as_ref().and_then(|cc| cc.arm_for(argc).cloned()))
    }

    /// Look up the compiled body for closure key `k` (see [`VmCacheKey`]) and resolve
    /// straight to the `argc` arm's process-local [`ArmHandle`](crate::eval::compile::ArmHandle)
    /// under the cache borrow — **memoized per `(key, argc)`**, so a repeated call to the
    /// same closure clones a process-local `Arc` and nothing else. Outer `None` = key absent
    /// (a cache miss to compile); `Some(None)` = present but no VM arm for `argc` (defer to
    /// the tree-walker); `Some(Some(handle))` = the compiled arm's handle.
    ///
    /// **Why the memo is here and not at the call sites** (ADR-224 follow-up). Every caller
    /// of `compiled_arm_for` wraps its result in an `ArmHandle`, and a **computed head takes
    /// no inline cache** (`exec_chunk`'s call arm says so explicitly) — so before this, each
    /// transducer step, HOF inner call, callback and message handler paid, *per call*, an
    /// `Arc::new` for the handle **plus** an `Arc<CompiledArm>::clone`, i.e. an atomic RMW on
    /// the one cross-process refcount cache line KI-40 is about. Memoizing the handle inside
    /// the entry the path already consults removes both: no allocation, and the shared arm's
    /// refcount is untouched on the hot path.
    ///
    /// ADR-224 rejected a *separate* `uid -> handle` intern table because it measured a wash
    /// on `spawn-live` (whose processes call each arm about once, so nothing amortises) and
    /// because it "brings a new invalidation obligation". Living inside the `vm_cache` entry,
    /// this has **no** new obligation: it is dropped by the same `clear()` — `sync_free_epoch`
    /// below, `deep_shrink`'s (hibernate) and `runtime_collect`'s post-compaction clear — and
    /// it holds nothing alive that the entry's `CompiledClosure` did not already hold.
    ///
    /// The negative (`argc` has no VM arm) is memoized too, so that case stops re-scanning
    /// `arm_for` on every call as well.
    pub fn vm_cache_arm_handle(
        &self,
        k: VmCacheKey,
        argc: usize,
    ) -> Option<Option<crate::eval::compile::ArmRef>> {
        self.sync_free_epoch();
        let mut cache = self.vm_cache.write_derived();
        let entry = cache.get_mut(&k)?;
        let argc = argc as u32;
        if let Some((_, h)) = entry.handles.iter().find(|(a, _)| *a == argc) {
            return Some(h.clone());
        }
        // First resolution of this arity in this process: derive the handle once, from the
        // arm the entry already owns, and remember it. `ArmHandle::new` is a plain
        // allocation — nothing here re-enters the heap while the borrow is held.
        let handle = entry
            .cc
            .as_ref()
            .and_then(|cc| cc.arm_for(argc as usize).cloned())
            .map(crate::eval::compile::ArmHandle::new);
        entry.handles.push((argc, handle.clone()));
        Some(handle)
    }

    /// The runtime's current free-generation epoch (ADR-091). Read *before* compiling a
    /// closure that may be published to the shared cache, and validated on lookup.
    pub fn free_epoch_now(&self) -> u64 {
        // `Acquire`: this stamp gates whether a cached arm's RUNTIME handles are still
        // addressable, so a reader that observes the bump must also observe everything
        // the freer did before it (the empty-slab store, the cache clears).
        self.runtime.free_epoch.load(Ordering::Acquire)
    }

    /// Look up the runtime-shared compiled closure for `key` (ADR-175).
    /// One read-lock on first touch per process per closure; after that the process's
    /// own `vm_cache` serves every call. An entry stamped with a superseded
    /// `free_epoch` is ignored — its RUNTIME handles may address a freed, since-recycled
    /// slot (the hazard `sync_free_epoch` guards for the per-process cache).
    pub fn shared_closure_lookup(
        &self,
        key: VmCacheKey,
    ) -> Option<Arc<crate::eval::compile::CompiledClosure>> {
        // Take the lock FIRST, then read the epoch. The stamp is the only thing standing
        // between this and a freed generation's arm, and a `Relaxed` load taken *before*
        // the lock carries no happens-before against the freer's `fetch_add` — so the
        // ordering has to come from somewhere. `free_runtime_gen_locked` bumps
        // `free_epoch` and then clears this map under the write lock, so a reader that
        // acquires the read lock either sees the cleared map or, having got in first,
        // reads the already-bumped epoch here and misses on the stamp.
        let m = self.runtime.shared_closures.read().ok()?;
        let cur = self.free_epoch_now();
        match m.get(&key) {
            Some((fe, cc)) if *fe == cur => Some(cc.clone()),
            _ => None,
        }
    }

    /// Publish a compiled closure to the runtime-shared cache under the free-epoch the
    /// publisher observed **before** compiling. Idempotent — every publisher compiles
    /// the identical closure from the same shared AST — and self-invalidating: if a
    /// generation was freed during the compile, `fe` is already stale, so no process
    /// will install it.
    pub fn shared_closure_publish(
        &self,
        key: VmCacheKey,
        fe: u64,
        cc: Arc<crate::eval::compile::CompiledClosure>,
    ) {
        if let Ok(mut m) = self.runtime.shared_closures.write() {
            m.insert(key, (fe, cc));
        }
    }

    /// Drop every runtime-shared compiled closure. Called by the RUNTIME **compactor**
    /// alongside its per-process `vm_cache` clear: compaction rewrites the RUNTIME
    /// handles embedded in arms on this process's execution stack (`live_vm_arms`), but
    /// a shared arm that is merely *cached* sits on no stack and is never visited, so
    /// its handles would still address the pre-compaction region. Sound to do
    /// unconditionally: compaction runs only under `Arc::get_mut` on the runtime — i.e.
    /// when this is the sole process — so no peer can be mid-install.
    pub fn shared_closures_clear(&self) {
        if let Ok(mut m) = self.runtime.shared_closures.write() {
            // Under the bail trace, say so: every arm the runtime shared goes, latches and
            // all, and the next call of each function compiles a fresh one.
            #[cfg(feature = "jit")]
            if crate::diagnostics::debug_flags::jit_bail_trace() {
                eprintln!("[jit-bail] shared-arms-dropped count={}", m.len());
            }
            m.clear();
        }
        #[cfg(feature = "jit")]
        self.jit_suspend_latches_clear();
    }

    /// The runtime-shared compiled closures a lookup would serve now, each with its key.
    pub(super) fn shared_closures_live(
        &self,
    ) -> Vec<(VmCacheKey, Arc<crate::eval::compile::CompiledClosure>)> {
        let shared = crate::core::sync::read(&self.runtime.shared_closures);
        let current = self.free_epoch_now();
        shared
            .iter()
            .filter(|(_, (epoch, compiled))| *epoch == current && !compiled.stale_bindings())
            .map(|(key, (_, compiled))| (*key, Arc::clone(compiled)))
            .collect()
    }

    /// Serve each of `moved` under its new key too. The old keys stay until the vacated
    /// generation is freed: a process still holding the old closure finds its code by them.
    pub(super) fn shared_closures_rekey(
        &self,
        moved: &[(VmCacheKey, Arc<crate::eval::compile::CompiledClosure>)],
    ) {
        let mut shared = crate::core::sync::write(&self.runtime.shared_closures);
        let current = self.free_epoch_now();
        for (key, compiled) in moved {
            shared.insert(*key, (current, Arc::clone(compiled)));
        }
    }

    /// Keep only the shared closures `keep` answers for, stamped for the free epoch the
    /// caller has just begun, and return them. An entry published under any epoch but this
    /// one and the one before it was unservable already and goes.
    pub(super) fn shared_closures_retain(
        &self,
        keep: impl Fn(VmCacheKey, &crate::eval::compile::CompiledClosure) -> bool,
    ) -> Vec<Arc<crate::eval::compile::CompiledClosure>> {
        let mut shared = crate::core::sync::write(&self.runtime.shared_closures);
        let current = self.free_epoch_now();
        let before = shared.len();
        let mut kept = Vec::new();
        shared.retain(|key, (epoch, compiled)| {
            let served = *epoch == current || *epoch + 1 == current;
            if !served || compiled.stale_bindings() || !keep(*key, compiled) {
                return false;
            }
            *epoch = current;
            kept.push(Arc::clone(compiled));
            true
        });
        #[cfg(feature = "jit")]
        if crate::diagnostics::debug_flags::jit_bail_trace() {
            eprintln!(
                "[jit-bail] shared-arms-dropped count={} kept={}",
                before - shared.len(),
                shared.len()
            );
        }
        #[cfg(not(feature = "jit"))]
        let _ = before;
        kept
    }

    /// Record again, under the keys the arms have now, which functions are latched off
    /// native code and which copies a later latch must reach
    /// ([`Self::jit_suspend_latches_clear`] forgot both with the keys they had).
    #[cfg(feature = "jit")]
    pub(super) fn jit_suspend_latches_follow<'arm>(
        &self,
        arms: impl Iterator<Item = &'arm Arc<crate::eval::compile::CompiledArm>>,
    ) {
        let mut latches = crate::core::sync::lock(&self.runtime.suspend_latches);
        for arm in arms {
            let Some(key) = arm.share_key(self.code_relocations()) else {
                continue;
            };
            if arm
                .bail_reason
                .get()
                .is_some_and(|reason| &**reason == "suspend-latched")
            {
                latches.latched.insert(key);
            } else if !arm.jit_code.load(Ordering::Acquire).is_null() {
                latches.admit(key, arm);
            }
        }
    }

    /// Record the compile result for closure key `k` (eligible body or `None`). Any
    /// previously memoized [`ArmHandle`](crate::eval::compile::ArmHandle)s go with the old
    /// entry — a fresh compile means fresh arms, so a carried-over handle would name the
    /// superseded one.
    pub fn vm_cache_put(
        &self,
        k: VmCacheKey,
        v: Option<Arc<crate::eval::compile::CompiledClosure>>,
    ) {
        self.vm_cache.write().insert(k, VmCacheEntry::new(v));
    }

    /// Resolve **this process's IC block** for `arm` (ADR-175 Phase A): the pair of
    /// contiguous base offsets — `(call-site base, global-site base)` — under which the
    /// arm's arm-relative site ids index this process's IC tables. Lazily allocated on
    /// first activation: the tables grow by `nsites`/`ngsites` and the block is
    /// remembered under the arm's process-independent [`CompiledArm::uid`], so a shared
    /// arm gets one block per process that actually runs it (and a process that never
    /// runs it pays nothing). The compiling process is not special — it resolves a
    /// block exactly like an installer would.
    pub fn vm_arm_block(&self, arm: &crate::eval::compile::CompiledArm) -> (u32, u32) {
        if arm.nsites == 0 && arm.ngsites == 0 {
            return (0, 0); // site-free arm: any base works, never indexed
        }
        if let Some(&b) = self.arm_ic_blocks.borrow().get(&arm.uid) {
            return b;
        }
        // Reserve INDEX SPACE only (M2b): the tables grow on publish (`vm_call_ic_put`
        // / `vm_global_ic_put`), so a site that is never entered never materialises an
        // `Option<CallIcEntry>` slot — the mirror's proven lazy-by-its-only-writer
        // pattern, extended to the fat tables. Every probe reads `.get(abs)`, and a
        // missing slot is indistinguishable from an unpublished one.
        let base = {
            let base = self.next_ic_base.get();
            self.next_ic_base.set(base + arm.nsites);
            base
        };
        // Copy the arm's compile-time site positions into the absolute debug table — only
        // under BROOD_JIT_VERIFY: a copy per arm block entered was 129 B on every parked
        // process of a debug build (`process_floor`), for reports nothing reads otherwise.
        #[cfg(debug_assertions)]
        if crate::diagnostics::debug_flags::jit_verify() {
            let mut dbg = self.dbg_site_pos.borrow_mut();
            dbg.resize(base as usize + arm.nsites as usize, None);
            for (i, p) in arm.site_pos.iter().enumerate() {
                if i < arm.nsites as usize {
                    dbg[base as usize + i] = *p;
                }
            }
        }
        let gbase = {
            let gbase = self.next_gic_base.get();
            self.next_gic_base.set(gbase + arm.ngsites);
            gbase
        };
        self.arm_ic_blocks
            .borrow_mut()
            .insert(arm.uid, (base, gbase));
        (base, gbase)
    }

    /// **Test-only.** Every compiled arm currently in this process's VM body cache — the
    /// corpus a frame-layout invariant test needs, since the shapes that matter live in
    /// the standard library rather than in a hand-written chunk. Returns the arms rather
    /// than their code so nothing has to clone `Inst` (a hot type, deliberately not
    /// `Clone`).
    #[cfg(test)]
    pub fn dbg_compiled_arms(&self) -> Vec<std::sync::Arc<crate::eval::compile::CompiledArm>> {
        let mut out = Vec::new();
        for entry in self.vm_cache.borrow().values() {
            let Some(cc) = entry.cc.as_ref() else {
                continue;
            };
            for arm in cc.compiled_arms() {
                out.push(arm.clone());
            }
        }
        out
    }

    /// **Test-only.** The symbol cached at absolute global-read slot `abs`, if any — for the
    /// guard that a native tail call's head lands in its arm's own block.
    #[cfg(test)]
    pub fn dbg_global_ic_sym(&self, abs: u32) -> Option<Symbol> {
        let t = self.vm_global_ics.borrow();
        t.get(abs as usize)?.as_ref().map(|e| e.sym)
    }

    /// The current activation's IC block bases — set by the drivers at every arm
    /// transition (call/tail/return/resume/native entry), read by every site-indexed
    /// method below. Returns the previous pair, for save/restore around a transition.
    #[inline]
    pub fn set_ic_bases(&self, bases: (u32, u32)) -> (u32, u32) {
        let old = (self.cur_ic_base.get(), self.cur_gic_base.get());
        self.cur_ic_base.set(bases.0);
        self.cur_gic_base.set(bases.1);
        old
    }

    /// Set only the global-IC cursor (a global read's assert, rung A1).
    #[inline]
    pub fn set_gic_base(&self, gic: u32) {
        self.cur_gic_base.set(gic);
    }

    /// [`vm_fast_links_base`](Self::vm_fast_links_base) for an explicit block cursor — what
    /// a native call site reads from its own `JitCallCtx` (rung A1), so the per-call table
    /// fetch writes nothing into the heap.
    pub fn vm_fast_links_base_for(&self, ic_base: u32) -> (*const FastLink, usize) {
        // SAFETY: single-threaded per process; nothing mutates the table between this read
        // and the IR's use of the pointer (a `def`/compaction that would clear it can't run
        // concurrently with this process executing an arm).
        let v = unsafe { &*self.vm_fast_links.as_ptr() };
        // `min` guards a stale cursor after a `runtime_collect` table clear (the IR then
        // sees len 0 → every site misses → slow path, exactly the pre-existing degradation
        // semantics for a live arm across a clear).
        let tail = &v[(ic_base as usize).min(v.len())..];
        (tail.as_ptr(), tail.len())
    }

    /// Take the local head a native arm's tail call left before it exited (see
    /// [`Heap::jit_tail_local_head`]), resetting it. EVERY consumer of a native tail exit takes
    /// it first, so a name is read only for the call that stored it.
    #[inline]
    #[cfg_attr(not(feature = "jit"), allow(dead_code))] // native tail exits only
    pub(crate) fn take_jit_tail_local_head(&mut self) -> Option<crate::core::value::Symbol> {
        let local = std::mem::replace(&mut self.jit_tail_local_head, u32::MAX);
        (local != u32::MAX).then_some(local)
    }

    /// The current activation's IC block bases (see [`Self::set_ic_bases`]).
    #[inline]
    pub fn ic_bases(&self) -> (u32, u32) {
        (self.cur_ic_base.get(), self.cur_gic_base.get())
    }

    /// DEBUG ONLY: look up a call site's recorded source position as `file:line:col`.
    /// `site` is arm-relative (the current activation's block is added, like every
    /// site-indexed path).
    #[cfg(debug_assertions)]
    pub fn dbg_site_loc(&self, site: u32) -> String {
        match self
            .dbg_site_pos
            .borrow()
            .get((self.cur_ic_base.get() + site) as usize)
            .and_then(|o| *o)
        {
            Some((p, file)) => format!("{}:{}:{}", file.unwrap_or("?"), p.line, p.col),
            None => format!("<site {site}: no recorded pos; BROOD_JIT_VERIFY=1 records them>"),
        }
    }

    /// Probe global-read site `site`: a hit requires the same symbol and the
    /// current epoch (see [`Self::vm_call_ic_probe`] for the validation story).
    #[inline]
    pub fn vm_global_ic_probe(&self, site: u32, sym: Symbol, epoch: u64) -> Option<Value> {
        let t = self.vm_global_ics.borrow();
        let e = t.get((self.cur_gic_base.get() + site) as usize)?.as_ref()?;
        if e.sym == sym && e.epoch == epoch {
            Some(e.value)
        } else {
            None
        }
    }

    /// [`Self::vm_global_ic_probe`] for native code: on a hit, the entry's value is copied
    /// from the table straight into `out` and the answer is true. Returning the 24-byte
    /// `Value` in an `Option` built it in a stack temporary, its padding bytes as two
    /// overlapping 4-byte stores (before `Value` became `repr(C, u64)`, KI-417), which the caller's copy into `out` then re-read across both
    /// — a load the CPU cannot forward from its stores, so every native global read waited
    /// for them to retire (`wordcount` +18% wall at an unchanged instruction count,
    /// `brood_rt_global_ic` 40% of the run's store-forward blocks; 2026-12-06).
    #[inline]
    pub fn vm_global_ic_probe_into(
        &self,
        site: u32,
        sym: Symbol,
        epoch: u64,
        out: &mut Value,
    ) -> bool {
        let table = self.vm_global_ics.borrow();
        let Some(Some(entry)) = table.get((self.cur_gic_base.get() + site) as usize) else {
            return false;
        };
        if entry.sym != sym || entry.epoch != epoch {
            return false;
        }
        // SAFETY: `entry.value` and `out` are both live, aligned `Value`s, distinct (one is
        // borrowed from the cache table, the other is the caller's slot); `Value` is `Copy`,
        // so a bitwise copy is a valid copy of it.
        unsafe { std::ptr::copy_nonoverlapping(&entry.value, out, 1) };
        true
    }

    /// Install global-read site `site`'s entry. Same skip rules as
    /// [`Self::vm_call_ic_put`]: out-of-range sites and movable (builder-heap)
    /// values are ignored.
    pub fn vm_global_ic_put(&self, site: u32, sym: Symbol, epoch: u64, value: Value) {
        if is_movable(value) {
            return;
        }
        let mut t = self.vm_global_ics.borrow_mut();
        let abs = (self.cur_gic_base.get() + site) as usize;
        // Grow on publish (M2b) — same shape and guard as `vm_call_ic_put`.
        if abs >= t.len() {
            if abs >= self.next_gic_base.get() as usize {
                return;
            }
            t.resize_with(abs + 1, || None);
        }
        if let Some(slot) = t.get_mut(abs) {
            *slot = Some(GlobalIcEntry { sym, epoch, value });
        }
    }

    /// Ability dispatch with a per-op inline cache (ADR-172 §7) — the `%dispatch`
    /// primitive's engine. Given the current `*impls*` map (passed by the op, so the
    /// kernel stays decoupled from the global's name), the op's `[ability op]` key
    /// vector, and the first argument's dispatch `id` keyword, return the impl `fn` (or
    /// `nil` when none, so the op raises `no-impl`). A HIT — same op-key, same id, current
    /// `global_epoch` — returns the cached fn without touching `*impls*`; a MISS resolves
    /// `impls[op-key][id]` (falling back to `:default`), caches it, and returns it. The
    /// result is always identical to the pure `impl-for`: `*impls*` is immutable within an
    /// epoch, and any `def *impls*` / compaction bumps the epoch so the entry misses.
    pub fn vm_dispatch(&self, impls: Value, op_key: Value, id: Value) -> Value {
        // op-key is the constant 2-symbol vector `[ability op]`; id is a keyword. If either
        // isn't the shape `defability` emits, skip the cache and resolve purely.
        let (key, id_sym) = match (self.dispatch_key(op_key), id) {
            (Some(k), Value::Keyword(s)) => (k, s),
            _ => return self.dispatch_resolve(impls, op_key, id),
        };
        let epoch = self.global_epoch();
        if let Some(e) = self.dispatch_ics.borrow().get(&key)
            && e.epoch == epoch
        {
            for i in 0..e.len as usize {
                if e.ids[i] == id_sym {
                    return e.callees[i];
                }
            }
        }
        let callee = self.dispatch_resolve(impls, op_key, id);
        // Cache only an immovable fn (mirrors `vm_global_ic_put`): a resolved impl lives in
        // the RUNTIME-promoted `*impls*`, so this holds; the guard is belt-and-braces.
        if !is_movable(callee) {
            let mut ics = self.dispatch_ics.borrow_mut();
            if ics.get(&key).is_none() {
                ics.insert(
                    key,
                    DispatchIcEntry {
                        epoch,
                        ids: [0; DISPATCH_IC_WAYS],
                        callees: [Value::nil(); DISPATCH_IC_WAYS],
                        len: 0,
                        cursor: 0,
                    },
                );
            }
            let e = ics.get_mut(&key).expect("inserted above");
            // A stale epoch invalidates every way at once — reset before inserting.
            if e.epoch != epoch {
                e.epoch = epoch;
                e.len = 0;
                e.cursor = 0;
            }
            // Update in place if this id is already a way (a benign re-resolve race);
            // else append into a free way, or round-robin evict the oldest when full.
            let mut slot = None;
            for i in 0..e.len as usize {
                if e.ids[i] == id_sym {
                    slot = Some(i);
                    break;
                }
            }
            let slot = slot.unwrap_or_else(|| {
                if (e.len as usize) < DISPATCH_IC_WAYS {
                    let s = e.len as usize;
                    e.len += 1;
                    s
                } else {
                    let s = e.cursor as usize;
                    e.cursor = (e.cursor + 1) % DISPATCH_IC_WAYS as u8;
                    s
                }
            });
            e.ids[slot] = id_sym;
            e.callees[slot] = callee;
        }
        callee
    }

    /// Pack an op-key `[ability op]` vector's two interned symbols into a `u64` cache key,
    /// or `None` if it isn't a 2-symbol vector.
    fn dispatch_key(&self, op_key: Value) -> Option<u64> {
        let v = match op_key {
            Value::Vector(id) => self.vector(id),
            _ => return None,
        };
        match (v.first(), v.get(1)) {
            (Some(&Value::Sym(a)), Some(&Value::Sym(b))) if v.len() == 2 => {
                Some(((a as u64) << 32) | (b as u64))
            }
            _ => None,
        }
    }

    /// **The dispatch identity of `v` — the one definition.**
    ///
    /// Mirrors `%identity-of` (`std/prelude/abilities.blsp`) exactly: a record (ADR-542)
    /// answers with its nominal id keyword, everything else with its `type-of` kind.
    ///
    /// It exists as a shared function because until now it did not: the identity was written
    /// out once in Brood and **re-derived by hand** in the compiler's devirtualization
    /// (`inline::mono_arg_identity`, whose doc comment says "mirrors `identity-of`" — a claim,
    /// not a mechanism), with the checker reasoning about `:__id__` shapes independently
    /// beside them. Speculative dispatch (docs/archive/dispatch-speculation.md) adds a fourth reader
    /// in native code, and a guard is only as sound as the agreement between the identity it
    /// compares and the one dispatch actually uses. Divergence there is not a slow path — it
    /// is the wrong impl, silently. So: one definition, and `identity_agreement.rs` pins it to
    /// the Brood one.
    pub fn dispatch_identity(&self, v: Value) -> Value {
        if let Value::Record { id, .. } | Value::Opaque { id, .. } = v {
            return Value::keyword(id);
        }
        Value::keyword(crate::core::value::tag(v).keyword())
    }

    /// The inline answer to `(get m k)` on map `mid`, or `None` when only the prelude
    /// `get` may answer — the one rule [`PrimOp::MapGet`](crate::eval::compile::PrimOp)
    /// follows in the VM (`prim2_inline_exec`) and in native code (`brood_rt_map_get`).
    ///
    /// The inline `(get coll k)` for a map or a record (ADR-542), or `None` to decline. A
    /// plain map always answers: the value, or `nil` on a miss (absent key, or a stored `nil`
    /// — treated alike by `get`), exactly what `%map-get` gives. A **record** answers a field
    /// it holds (non-nil); its miss declines, since only `get`'s `%lookup-miss` consults the
    /// `Lookup` ability a custom-collection record answers through. A vector answers an
    /// integer index (the element, or `nil` out of range). Anything else declines.
    /// A plain map's miss pays no second probe (before ADR-542 every miss looked for a hidden
    /// `:__id__`).
    pub fn map_get_inline(&self, coll: Value, k: Value) -> Option<Value> {
        match coll {
            Value::Map(mid) => Some(self.map_get(mid, k).unwrap_or(Value::nil())),
            Value::Record { fields, .. } => {
                self.map_get(fields, k).filter(|v| !matches!(v, Value::Nil))
            }
            // `nil` is the empty collection: `(get nil k)` and `(:k nil)` are nil for every
            // key. Declined, an optional `opts` left nil deopted every read of it until the
            // arm latched off the JIT (`regex-opts-pattern`, `table-read-declined`).
            Value::Nil => Some(Value::nil()),
            // A vector at an integer index: the element, or `nil` out of range, `get`'s
            // `(nth coll k nil)`. Declined, every `get-in` through a vector (`[:joints index
            // :extras]`) left native code at its middle step: b3d's hair took ~50 such deopts a
            // frame (`%get-in-walk`, `table-read-declined`). A non-integer key still declines,
            // so the prelude `get` raises its type error.
            Value::Vector(_) => self.nth3_inline(coll, k, Value::nil()),
            _ => None,
        }
    }

    /// `(get coll k default)` — the 3-arity twin of [`Self::map_get_inline`], and exactly
    /// `get`'s own arm: a map answers the stored value (a stored `nil` included), or `default`
    /// when the key is absent; a record answers a field it holds (non-nil) and declines its
    /// miss, which the `Lookup` ability may resolve even under a non-nil default (KI-298).
    /// Shared by the VM's `Inst::Prim3` arm and `brood_rt_map_get3`, so the two cannot
    /// disagree (ADR-368).
    pub fn map_get3_inline(&self, coll: Value, k: Value, default: Value) -> Option<Value> {
        match coll {
            Value::Map(mid) => Some(self.map_get(mid, k).unwrap_or(default)),
            Value::Record { fields, .. } => {
                self.map_get(fields, k).filter(|v| !matches!(v, Value::Nil))
            }
            // `(get nil k default)` is `default`, as `map_get_inline` answers nil for nil.
            Value::Nil => Some(default),
            // A vector at an integer index, the default out of range, as `map_get_inline`.
            Value::Vector(_) => self.nth3_inline(coll, k, default),
            _ => None,
        }
    }

    /// The inline `(%set-has? s x)` (`PrimOp::SetHas`): a set answers whether it holds `x`;
    /// anything else declines, so the native raises its own type error. Shared by the VM's
    /// `Prim2` arm and `brood_rt_set_has`, so the two cannot disagree.
    pub fn set_has_inline(&self, coll: Value, x: Value) -> Option<Value> {
        match coll {
            Value::Set(id) => Some(Value::boolean(self.map_get(id, x).is_some())),
            _ => None,
        }
    }

    /// The inline `(%opaque-open x id)` (`PrimOp::OpaqueOpen`, ADR-1026): the field map of an
    /// opaque record of that identity; anything else declines, so the native raises. The map
    /// is the record's own, so nothing is copied or allocated.
    pub fn opaque_open_inline(&self, value: Value, id: Value) -> Option<Value> {
        match (value, id) {
            (Value::Opaque { id: own, fields }, Value::Keyword(wanted)) if own == wanted => {
                Some(Value::map(fields))
            }
            _ => None,
        }
    }

    /// The inline `(%opaque-over r id fields)` (`PrimOp3::OpaqueOver`, ADR-1026): the opaque
    /// record `r` of identity `id` over `fields`, when `fields` is a map of as many keys as
    /// `r` holds. An updater hands it `r`'s own map with fields set, where as many keys
    /// means none was added. Anything else declines to the prelude's `%opaque-over`, whose
    /// test is this one. Shared by the VM's `Prim3` arm and `brood_rt_opaque_over`.
    pub fn opaque_over_inline(&self, record: Value, id: Value, fields: Value) -> Option<Value> {
        match (record, id, fields) {
            (
                Value::Opaque {
                    id: own,
                    fields: old,
                },
                Value::Keyword(wanted),
                Value::Map(new),
            ) if own == wanted && self.map_size(old) == self.map_size(new) => {
                Some(Value::opaque(own, new))
            }
            _ => None,
        }
    }

    /// The inline `(assoc coll k v)` for a map, a record (which stays the same record,
    /// ADR-542) or a vector at an integer index it has: a fresh vector with that element
    /// replaced, as `%vector-assoc` makes it. `None` declines (an index out of range or not
    /// an int, any other collection: the wrapper owns those and their errors).
    ///
    /// The vector arm is what keeps a function that sets one element of a pose or a list of
    /// points on the native tier: declined, every such call deopted, and the arm latched
    /// off after a few (`map-assoc-declined`).
    pub fn map_assoc_inline(&mut self, coll: Value, k: Value, v: Value) -> Option<Value> {
        match coll {
            Value::Map(mid) => Some(self.map_assoc(mid, k, v)),
            Value::Record { id, fields } => match self.map_assoc(fields, k, v) {
                Value::Map(fields) => Some(Value::record(id, fields)),
                other => Some(other),
            },
            Value::Vector(vid) => {
                let Value::Int(index) = k else {
                    return None;
                };
                let items = self.vector(vid);
                if index < 0 || index as usize >= items.len() {
                    return None;
                }
                let mut items = items.to_vec();
                items[index as usize] = v;
                Some(self.alloc_vector(items))
            }
            _ => None,
        }
    }

    /// The pure resolution `impl-for` does: `impls[op-key][id]`, else `[:default]`, else nil.
    fn dispatch_resolve(&self, impls: Value, op_key: Value, id: Value) -> Value {
        let impls_id = match impls {
            Value::Map(m) => m,
            _ => return Value::nil(),
        };
        let methods_id = match self.map_get(impls_id, op_key) {
            Some(Value::Map(m)) => m,
            _ => return Value::nil(),
        };
        if let Some(f) = self.map_get(methods_id, id) {
            return f;
        }
        self.map_get(
            methods_id,
            Value::Keyword(crate::core::value::intern("default")),
        )
        .unwrap_or_else(Value::nil)
    }

    /// Probe call-site `site`'s inline cache: a hit requires the same callee
    /// symbol, the same argument count, **and** the current global epoch (so any
    /// `def`/compaction since the entry was installed misses). Returns the cached
    /// callee value plus the VM fast-path payload. Sym + argc are validated (not
    /// just the epoch) so a site id recycled by [`Self::runtime_collect`]'s table
    /// clear can never serve a *different* call site a wrong resolution.
    /// The self-tail question of [`Self::vm_call_ic_probe`], answered inside the borrow:
    /// does `site` hold a current entry for exactly the arm `arm` running in `env`? Returns
    /// the cached callee when it does. For the interpreter's inline self-tail loop, which
    /// only compares identity — the cloning probe paid an `Arc` increment and decrement per
    /// iteration for a handle it dropped at once.
    #[inline]
    pub(crate) fn vm_call_ic_self(
        &self,
        site: u32,
        sym: Symbol,
        argc: u32,
        epoch: u64,
        arm: *const crate::eval::compile::CompiledArm,
        env: EnvId,
    ) -> Option<Value> {
        let t = self.vm_call_ics.borrow();
        let e = t.get((self.cur_ic_base.get() + site) as usize)?.as_ref()?;
        let (a, cenv) = e.arm()?;
        (e.matches(sym, argc, epoch) && cenv == env && std::ptr::eq(Arc::as_ptr(a.arc()), arm))
            .then(|| e.callee())
    }

    pub fn vm_call_ic_probe(
        &self,
        site: u32,
        sym: Symbol,
        argc: u32,
        epoch: u64,
    ) -> Option<(
        Value,
        Option<(crate::eval::compile::ArmRef, EnvId, (u32, u32))>,
    )> {
        let t = self.vm_call_ics.borrow();
        let e = t.get((self.cur_ic_base.get() + site) as usize)?.as_ref()?;
        if e.matches(sym, argc, epoch) {
            Some((
                e.callee(),
                e.arm().map(|(a, env)| (a.clone(), env, e.callee_bases)),
            ))
        } else {
            None
        }
    }

    /// [`Self::vm_call_ic_probe`] for the bytecode call site, which can vouch for a contract
    /// shim's call (ADR-773): for a shim's entry the arm is its ORIGINAL's and the flag is
    /// set, and the caller may run that arm only once it has vouched for the arguments.
    /// One borrow, and no larger an answer than the plain probe's.
    #[inline]
    #[allow(clippy::type_complexity)]
    pub(crate) fn vm_call_ic_probe_shim(
        &self,
        site: u32,
        sym: Symbol,
        argc: u32,
        epoch: u64,
    ) -> Option<(
        Value,
        Option<(crate::eval::compile::ArmRef, EnvId, (u32, u32))>,
        bool,
    )> {
        let t = self.vm_call_ics.borrow();
        let e = t.get((self.cur_ic_base.get() + site) as usize)?.as_ref()?;
        if !e.matches(sym, argc, epoch) {
            return None;
        }
        Some((
            e.callee(),
            e.held_arm()
                .map(|(arm, env)| (arm.clone(), env, e.callee_bases)),
            e.kind == CalleeKind::Shim,
        ))
    }

    /// The ORIGINAL's arm a current entry at `site` caches for the contract shim `shim`
    /// (ADR-773) — `None` for any other entry, or one cached for another callee. The caller
    /// still owes the vouching: the arm may run only once the shim's arguments are vouched
    /// for, and its result is checked unless the declared result is `any`.
    #[cfg(feature = "jit")]
    pub(crate) fn vm_call_ic_contracted(
        &self,
        site: u32,
        sym: Symbol,
        argc: u32,
        epoch: u64,
        shim: Value,
    ) -> Option<(crate::eval::compile::ArmRef, EnvId, (u32, u32))> {
        let t = self.vm_call_ics.borrow();
        let e = t.get((self.cur_ic_base.get() + site) as usize)?.as_ref()?;
        let same = matches!((e.callee(), shim), (Value::Fn(a), Value::Fn(b)) if a == b);
        if !(same && e.matches(sym, argc, epoch)) {
            return None;
        }
        e.contracted_arm()
            .map(|(arm, env)| (arm.clone(), env, e.callee_bases))
    }

    /// Fast-link probe for the JIT's native-to-native call path — like
    /// [`Self::vm_call_ic_probe`] but does the *entire* fast-link validation (sym/argc/
    /// epoch match, native code installed + epoch-current, simple arm: `nslots > 0` and a
    /// frame that is exactly the args — `CompiledArm::frame_is_exactly_args`) inside the borrow and returns only **Copy** data: the native
    /// entry pointer, the frame `nslots`, and the captured env. **No `Arc` clone** — the
    /// one real atomic-RMW the hot recursive call (`fib` &c.) otherwise pays per call
    /// (~30M times). Returns `None` when not fast-linkable; the caller falls back to the
    /// cloning [`Self::vm_call_ic_probe`] / slow path (which also covers deopt). Mirrors
    /// `jit_dispatch_call`'s native-link guard — the two must stay in sync.
    ///
    /// The epoch the flat mirror at `site` was published under, or `None` for an empty
    /// slot. For the debug cross-check in `jit_dispatch_fast_frame`: the IR validated the
    /// mirror against the global epoch with a raw load, and a concurrent `def` can bump
    /// the epoch before the callback re-reads it — the authoritative probe then answers
    /// for the NEW epoch, and a mirror that was valid when the IR read it looks desynced.
    /// Every published mirror slot with its ABSOLUTE index — for the test that rebuilds
    /// the race's state around one.
    #[cfg(all(feature = "jit", test))]
    pub fn vm_fast_links_published(&self) -> Vec<(usize, FastLink)> {
        self.vm_fast_links
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, fl)| fl.code != 0 && fl.nslots != u32::MAX)
            .map(|(i, fl)| (i, *fl))
            .collect()
    }

    /// **Test-only.** Every call-IC entry naming `sym`, with the arm it holds and the
    /// fast-link cell at the same absolute site — what a "never published" failure needs to
    /// say WHY: no entry, an arm-less entry, an arm not native or stale, an epoch behind,
    /// or a builtin cell (`nslots == u32::MAX`) where a Brood link was expected (KI-281).
    #[cfg(all(feature = "jit", test))]
    pub fn dbg_call_ics_for(&self, sym: Symbol) -> Vec<String> {
        use std::sync::atomic::Ordering::Relaxed;
        let ics = self.vm_call_ics.borrow();
        let fls = self.vm_fast_links.borrow();
        ics.iter()
            .enumerate()
            .filter_map(|(abs, e)| e.as_ref().filter(|e| e.sym == sym).map(|e| (abs, e)))
            .map(|(abs, e)| {
                let callee = match e.callee().unpack() {
                    crate::core::value::ValueRef::Fn(_) => "closure",
                    crate::core::value::ValueRef::Native(_) => "native",
                    _ => "other",
                };
                let arm = match e.arm() {
                    None => "arm-less".to_string(),
                    Some((arm, _)) => {
                        let code = arm.jit_code.load(Relaxed);
                        let state = if code.is_null() {
                            "uncompiled"
                        } else if code == crate::jit::QUEUED {
                            "QUEUED"
                        } else if code == crate::jit::BAILED {
                            "BAILED"
                        } else {
                            "native"
                        };
                        format!(
                            "arm uid {} {state} compile-epoch {} stale {} captures {} nslots {}",
                            arm.uid,
                            arm.compile_epoch.load(Relaxed),
                            arm.stale_bindings.load(Relaxed),
                            arm.capture_names.len(),
                            arm.nslots,
                        )
                    }
                };
                let cell = match fls.get(abs) {
                    Some(fl) if fl.code != 0 => format!(
                        "cell epoch {} {} sym-match {}",
                        fl.epoch,
                        if fl.nslots == u32::MAX {
                            "BUILTIN".to_string()
                        } else {
                            format!("nslots {}", fl.nslots)
                        },
                        fl.sym == sym
                    ),
                    _ => "no cell".to_string(),
                };
                // Would a call through `jit_dispatch_call` publish this site NOW? Yes with
                // no cell means the native caller stopped reaching the call (KI-281's
                // second occurrence read that way: every gate passed, nothing published).
                let linkable = self
                    .fast_link_from_entry(abs, sym, u32::from(e.argc), self.global_epoch())
                    .is_some();
                format!(
                    "site {abs} argc {} epoch {} callee {callee} {arm}; {cell}; linkable now {linkable}",
                    e.argc, e.epoch
                )
            })
            .collect()
    }

    #[cfg(all(feature = "jit", debug_assertions))]
    pub fn vm_fast_link_epoch(&self, site: u32) -> Option<u64> {
        let abs = (self.cur_ic_base.get() + site) as usize;
        let fls = self.vm_fast_links.borrow();
        fls.get(abs).filter(|fl| fl.code != 0).map(|fl| fl.epoch)
    }

    /// [`Self::fast_link_from_entry`] by site id — the debug cross-check's view of the
    /// authoritative entry, bypassing the mirror.
    #[cfg(all(feature = "jit", debug_assertions))]
    pub fn vm_fast_link_authoritative(
        &self,
        site: u32,
        sym: Symbol,
        argc: u32,
        epoch: u64,
    ) -> Option<(*const u8, usize, EnvId, (u32, u32))> {
        let abs = (self.cur_ic_base.get() + site) as usize;
        self.fast_link_from_entry(abs, sym, argc, epoch)
    }

    #[cfg(feature = "jit")]
    pub fn vm_call_ic_fast_link(
        &self,
        site: u32,
        sym: Symbol,
        argc: u32,
        epoch: u64,
    ) -> Option<(*const u8, usize, EnvId, (u32, u32))> {
        let abs = (self.cur_ic_base.get() + site) as usize;
        // Memoised hot path — read the [`FastLink`] mirror *alone*. It already carries
        // everything the guard needs (`sym`/`argc`/`epoch`) plus the validated result, so
        // a hit never touches the fat `CallIcEntry` at all: one 40-byte flat load instead
        // of a 48-byte entry load. Valid because within an epoch an installed arm's code pointer is stable (a `def`
        // or a recompile bumps the epoch).
        //
        // A NATIVE flat cell (`vm_fast_link_publish_native`: `nslots == u32::MAX`, `code` a
        // builtin's fn pointer) is NOT a Brood link and must miss here. The IR never reaches
        // this probe for one — it branches to the native trampoline on the marker first —
        // but the VM's direct call (`exec_chunk`'s `Inst::Call`) has no pre-check, and would
        // run a builtin's fn pointer as an arm with a 4-billion-slot frame. Refused here so
        // every caller is safe by construction.
        {
            let fls = self.vm_fast_links.borrow();
            if let Some(fl) = fls.get(abs)
                && fl.code != 0
                && fl.nslots != u32::MAX
                && fl.epoch == epoch
                && fl.sym == sym
                && fl.argc == argc
            {
                return Some((
                    fl.code as *const u8,
                    fl.nslots as usize,
                    EnvId(fl.env),
                    (fl.callee_ic_base, fl.callee_gic_base),
                ));
            }
        }
        let (code, active_ns, env, callee_bases) =
            self.fast_link_from_entry(abs, sym, argc, epoch)?;
        #[cfg(debug_assertions)]
        record_published_fast_link(code as usize, active_ns);
        // Fully validated + installed at this epoch — publish into the one flat table that
        // both this probe's hot path (above) and JIT'd code (an epoch-guarded raw load)
        // read. One representation, one write.
        if let Some(slot) = self.fastlink_slot_grown(abs).get_mut(abs) {
            *slot = FastLink {
                epoch,
                code: code as u64,
                env: env.0,
                nslots: active_ns as u32,
                // `sym`/`argc` matched `e.sym`/`e.argc` in `fast_link_from_entry`, so they
                // identify exactly the callee this slot links to — the IR re-checks them
                // against its baked head/argc so a reused site id (ADR-096) can never read
                // another arm's link. See [`FastLink`].
                sym,
                argc,
                callee_ic_base: callee_bases.0,
                callee_gic_base: callee_bases.1,
            };
        }
        Some((code, active_ns, env, callee_bases))
    }

    /// The AUTHORITATIVE half of [`Self::vm_call_ic_fast_link`]: resolve site `abs`'s
    /// fast-link from the fat `CallIcEntry` at `epoch`, publishing nothing. Split out so
    /// the debug cross-check in `jit_dispatch_fast_frame` can compare the flat mirror
    /// against the entry it mirrors — the probe above reads the mirror FIRST, so probing
    /// through it compared the mirror with itself (and only ever reached the entry when
    /// the epoch had moved, which is when it was wrong to compare at all).
    #[cfg(feature = "jit")]
    pub fn fast_link_from_entry(
        &self,
        abs: usize,
        sym: Symbol,
        argc: u32,
        epoch: u64,
    ) -> Option<(*const u8, usize, EnvId, (u32, u32))> {
        let t = self.vm_call_ics.borrow();
        let e = t.get(abs)?.as_ref()?;
        let (arm, code, active_ns, env, callee_bases) = Self::linkable(e, sym, argc, epoch)?;
        // Not an arm whose body holds shared literals: the link knows no arm, so it cannot
        // register one as live for the collector, which would free or move those literals
        // under the running code (KI-477). `vm_call_ic_registered_link` answers for those.
        if arm.has_runtime_handles {
            return None;
        }
        Some((code, active_ns, env, callee_bases))
    }

    /// The direct link of a call site whose callee holds shared literals (KI-477): what
    /// [`Self::vm_call_ic_fast_link`] answers for any other, by the same rules, with the arm,
    /// which the caller registers as live for the length of the call. Never published into the
    /// flat table, so native code always asks here, through `jit_dispatch_call`.
    #[cfg(feature = "jit")]
    #[inline]
    #[allow(clippy::type_complexity)]
    pub(crate) fn vm_call_ic_registered_link(
        &self,
        site: u32,
        sym: Symbol,
        argc: u32,
        epoch: u64,
    ) -> Option<(
        crate::eval::compile::ArmRef,
        *const u8,
        usize,
        EnvId,
        (u32, u32),
    )> {
        let abs = (self.cur_ic_base.get() + site) as usize;
        let t = self.vm_call_ics.borrow();
        let e = t.get(abs)?.as_ref()?;
        if !e.arm.as_ref()?.has_runtime_handles {
            return None;
        }
        let (arm, code, active_ns, env, callee_bases) = Self::linkable(e, sym, argc, epoch)?;
        Some((arm.clone(), code, active_ns, env, callee_bases))
    }

    /// Whether entry `e` can be entered straight from native code for `sym`/`argc` at `epoch`,
    /// and with what: the rules both links above share.
    #[cfg(feature = "jit")]
    #[inline]
    #[allow(clippy::type_complexity)]
    fn linkable(
        e: &CallIcEntry,
        sym: Symbol,
        argc: u32,
        epoch: u64,
    ) -> Option<(
        &crate::eval::compile::ArmRef,
        *const u8,
        usize,
        EnvId,
        (u32, u32),
    )> {
        use std::sync::atomic::Ordering::Acquire;
        if !e.matches(sym, argc, epoch) {
            return None;
        }
        // The callee arm's IC block, resolved authoritatively when the entry was installed
        // (`vm_call_ic_put` → `vm_arm_block`). Read it straight off the entry — no
        // `vm_arm_block` call here (which would want `vm_call_ics` mutably while `t` holds it
        // immutably), and no lookup on the hot path since it rides into the slot below.
        let callee_bases = e.callee_bases;
        let (arm, env) = e.arm()?;
        let code = arm.jit_code.load(Acquire);
        if code.is_null() || code == crate::jit::BAILED || code == crate::jit::QUEUED {
            return None;
        }
        // A receive loop's native code is the driver's alone (ADR-410): never fast-linked.
        // `frame_is_exactly_args`, not `frame_is_args_then_nil`: what this publishes is also
        // what the JIT's inline fast frame enters, which leaves the optionals to the caller.
        if arm.nslots == 0 || !arm.frame_is_exactly_args(argc as usize) || arm.receive_at_head {
            return None;
        }
        // A closure WITH captures can't fast-link: the fast-link / fast-frame frame setup
        // (`jit_run_fast_link`, `brood_rt_fast_frame`) places only params and nil-fills the
        // rest — it skips `push_frame`, which is where capture slots are filled from the
        // captured env. Linking one would leave its captured lexicals nil (read as nil in
        // the body). A capturing closure `def`'d globally and called via a free-global head
        // would otherwise hit this. Fall back to the native-link block / slow path, which
        // fill captures. (Top-level `defn`s have no captures, so the hot recursive case is
        // unaffected.)
        if !arm.capture_names.is_empty() {
            return None;
        }
        if arm.compile_epoch.load(Acquire) != epoch {
            return None;
        }
        // Tier work only an entry does (an upgrade to queue or to swap in): leave the call to
        // the driver, which does it and settles the arm, then link.
        if crate::eval::compile::needs_tier_entry(arm, code) {
            return None;
        }
        // Two-stage tiering: the frame the *installed* native runs against — the inlined
        // upgrade (post-swap) needs the larger `inline_nslots`.
        //
        // ⚠ The small→inlined swap does NOT bump the epoch (KI-48): `jit_tier`'s swap
        // deliberately leaves `global_epoch` alone — a bump cascaded under `pfib` — it stores `inline_installed`/`jit_code` and then calls
        // `invalidate_fast_links_for(arm.inline_name)`. So what protects a memo written here
        // is that TARGETED invalidation, not an epoch bump.
        //
        // Note the asymmetry that leaves: the `inline_installed.store(true)` is unconditional
        // while the invalidation is `if let Some(sym) = arm.inline_name`. An arm that became
        // inline-installed without a name would leave this slot holding the small `nslots`
        // against the larger installed frame. Not known to be reachable (the swap needs
        // `inline_code`, which is only built for a qualifying named arm) — but it is an
        // invariant held by construction elsewhere rather than enforced here.
        //
        // Size from the CODE POINTER we are about to record, never from `inline_installed`.
        // This whole slot's value is that it is a self-consistent `(code, nslots)` snapshot —
        // a reader enters through the pointer recorded here, so the size must be the one that
        // pointer wants. Re-reading the flag is a second, independently-racing read: a peer's
        // swap landing between the `code` load above and this line would pair the **small**
        // native with an `inline_nslots` frame, and its outcome-4 tail staging is then written
        // at `base+nslots` and read back at `base+inline_nslots`. Same KI-48 family as the
        // `jit_tier` torn read, in the one place that was still spelled the old way.
        let active_ns = crate::eval::compile::frame_size_for_code(arm, code);
        Some((arm, code as *const u8, active_ns, env, callee_bases))
    }

    /// Which of [`Self::fast_link_from_entry`]'s rules refuses site `site` at `epoch`, in
    /// words — the diagnostic KI-395 asked for. That check's `None` arm fired twice (a debug
    /// `nest check --strict` over the corpus, 2026-11-16 and on CI 2026-11-18, both with
    /// `nslots=26`) with every epoch agreeing and native code installed, which rules out the
    /// moves it tolerates; this names the rule that refused instead of leaving it to guess.
    #[cfg(all(feature = "jit", debug_assertions))]
    pub fn vm_fast_link_refusal(&self, site: u32, sym: Symbol, argc: u32, epoch: u64) -> String {
        use std::sync::atomic::Ordering::Acquire;
        let abs = (self.cur_ic_base.get() + site) as usize;
        let t = self.vm_call_ics.borrow();
        let Some(e) = t.get(abs).and_then(|entry| entry.as_ref()) else {
            return "no call-IC entry at the site".to_string();
        };
        if !e.matches(sym, argc, epoch) {
            return format!(
                "the entry does not match: it is for `{}`/{} at epoch {}",
                crate::core::value::symbol_name(e.sym),
                e.argc,
                e.epoch
            );
        }
        let Some((arm, _)) = e.arm() else {
            return "the entry names no arm".to_string();
        };
        let code = arm.jit_code.load(Acquire);
        let state = if code.is_null() {
            "null"
        } else if code == crate::jit::BAILED {
            "BAILED"
        } else if code == crate::jit::QUEUED {
            "QUEUED"
        } else {
            "native"
        };
        if state != "native" {
            return format!("the arm's code is {state}");
        }
        if arm.nslots == 0 || !arm.frame_is_exactly_args(argc as usize) || arm.receive_at_head {
            return format!(
                "the frame does not fast-link (nslots {}, exactly-args {}, receive-at-head {})",
                arm.nslots,
                arm.frame_is_exactly_args(argc as usize),
                arm.receive_at_head
            );
        }
        if !arm.capture_names.is_empty() {
            return format!("the arm captures {} name(s)", arm.capture_names.len());
        }
        if arm.has_runtime_handles {
            return "the arm holds shared literals".to_string();
        }
        let compiled = arm.compile_epoch.load(Acquire);
        if compiled != epoch {
            return format!("the arm was compiled at epoch {compiled}, not {epoch}");
        }
        if crate::eval::compile::needs_tier_entry(arm, code) {
            return "the arm needs a tier entry (an upgrade to queue or swap in)".to_string();
        }
        "no rule refuses it now (it changed after the check read it)".to_string()
    }

    /// The epoch the fat `CallIcEntry` at `site` is installed for — for the debug
    /// cross-check: an entry whose epoch moved past the mirror's is a rebind that landed
    /// between the IR's raw epoch load and the callback, not a desync.
    #[cfg(all(feature = "jit", debug_assertions))]
    pub fn vm_call_ic_entry_epoch(&self, site: u32) -> Option<u64> {
        let abs = (self.cur_ic_base.get() + site) as usize;
        let t = self.vm_call_ics.borrow();
        t.get(abs)?.as_ref().map(|e| e.epoch)
    }

    /// Whether a `(code, nslots)` pair was ever PUBLISHED into a fast-link mirror — by this
    /// process or any peer — i.e. was once the authoritative answer for some arm. The debug
    /// cross-check's tolerance for a mirror that is an EARLIER self-consistent snapshot of a
    /// shared arm: the two-stage swap (small → inlined, `nslots` → `inline_nslots`) and the
    /// §7.5 xcall re-lowering re-point only the swapping process's links, so a peer sharing
    /// the arm (ADR-175) keeps `(old code, old frame)` — valid by construction (the old native
    /// is correct, just thinner, and its frame is the one it wants), and exactly what
    /// `d7600bea`'s entry-side comparison read as a desync (`mirror=(…, nslots=1)` against
    /// `auth=Some((…, 3, …))`, twice in one suite run). A pair NO publish ever produced —
    /// `mirror_check_still_fires_on_a_real_desync`'s `nslots + 1` — is still refused.
    #[cfg(all(feature = "jit", debug_assertions))]
    pub fn fast_link_snapshot_was_published(code: usize, nslots: usize) -> bool {
        crate::core::sync::lock(&PUBLISHED_FAST_LINKS).get(&code) == Some(&nslots)
    }

    /// Whether call-site `site`'s entry names an arm whose native code is INSTALLED right
    /// now and linkable — `false` for one demoted since the mirror was published (`BAILED` by
    /// the deopt-thrash latch, `null`/`QUEUED` by ADR-372's re-lowering) or one whose upgrade
    /// landed since and waits for the entry that swaps it in (`needs_tier_entry`; this
    /// process clears such links on its next driver entry), `None` with no entry.
    /// The debug cross-check's third legitimate reason for a mirror the entry refuses: a
    /// demotion never clears the mirror (`vm_fast_link_clear_site`'s doc — the old native is
    /// still valid code, it only deopts), so the mirror outlives the entry's willingness to
    /// link it until an epoch bump or a targeted invalidation.
    #[cfg(all(feature = "jit", debug_assertions))]
    pub fn vm_call_ic_entry_native_installed(&self, site: u32) -> Option<bool> {
        use std::sync::atomic::Ordering::Acquire;
        let abs = (self.cur_ic_base.get() + site) as usize;
        let t = self.vm_call_ics.borrow();
        let e = t.get(abs)?.as_ref()?;
        let (arm, _) = e.arm()?;
        let code = arm.jit_code.load(Acquire);
        Some(
            !(code.is_null()
                || code == crate::jit::BAILED
                || code == crate::jit::QUEUED
                || crate::eval::compile::needs_tier_entry(arm, code)),
        )
    }

    /// Clear every [`FastLink`] mirror slot whose call-site entry names an arm that now
    /// needs a tier entry (`needs_tier_entry`: an upgrade landed for it after it was linked),
    /// so its next call misses, takes the driver and swaps the upgrade in. Run when
    /// `INLINE_LANDED` moved past [`Self::inline_landed_seen`] — once per landing, not per
    /// call.
    #[cfg(feature = "jit")]
    #[cold]
    pub(crate) fn unlink_arms_needing_tier_entry(&self) {
        use std::sync::atomic::Ordering::Acquire;
        let t = self.vm_call_ics.borrow();
        let mut fls = self.vm_fast_links.borrow_mut();
        for (abs, fl) in fls.iter_mut().enumerate() {
            if fl.code == 0 || fl.nslots == u32::MAX {
                continue;
            }
            let Some((arm, _)) = t.get(abs).and_then(|e| e.as_ref()).and_then(|e| e.arm()) else {
                continue;
            };
            let code = arm.jit_code.load(Acquire);
            if !code.is_null()
                && code != crate::jit::BAILED
                && code != crate::jit::QUEUED
                && crate::eval::compile::needs_tier_entry(arm, code)
            {
                *fl = FastLink::EMPTY;
            }
        }
    }

    /// Grow the IR-readable [`FastLink`] mirror far enough to hold absolute site `abs`,
    /// then hand back a mutable slot. **The only place that grows it.**
    ///
    /// Grown on publish rather than on arm entry: most short-lived processes never get hot
    /// enough to link a single slot, so sizing the mirror per call site the arm *has* would
    /// cost 48 B per site for nothing — in exactly the parked state all N processes share.
    ///
    /// Growing here instead is safe by construction rather than by luck: every reader already
    /// tolerates a short table. The VM probe reads it with `.get(abs)`, both publish paths went
    /// through `.get_mut(abs)`, and JIT'd code bounds-checks `site < len` against the length
    /// from [`brood_rt_fastlink_base`], which it **re-fetches after each Brood→Brood call
    /// precisely because a cold nested call may grow and realloc this table**. A missing slot
    /// therefore reads exactly like an unpublished one: fall to the slow path.
    ///
    /// It grows to the full `vm_call_ics` length rather than to `abs + 1`, so a process that
    /// does tier pays one allocation and lands back on the old layout instead of reallocating
    /// per newly-linked site.
    #[cfg(feature = "jit")]
    fn fastlink_slot_grown(&self, abs: usize) -> std::cell::RefMut<'_, Vec<FastLink>> {
        let mut fls = self.vm_fast_links.borrow_mut();
        if abs >= fls.len() {
            let want = self.vm_call_ics.borrow().len().max(abs + 1);
            fls.resize(want, FastLink::EMPTY);
        }
        fls
    }

    /// Publish a NATIVE (builtin) callee into the IR-readable [`FastLink`] mirror:
    /// `code` = the `NativeFnPtr` bits, `nslots == u32::MAX` is the native marker the
    /// IR branches on (a Brood link's `nslots` is a real frame size, never MAX). The
    /// caller pre-validates arity for exactly this `argc`, so the IR-side trampoline
    /// needs no arity check; the epoch/sym/argc guards invalidate it exactly like a
    /// Brood link (a `def` bumps the epoch → miss → re-resolve).
    #[cfg(feature = "jit")]
    pub(crate) fn vm_fast_link_publish_native(
        &self,
        site: u32,
        sym: Symbol,
        argc: u32,
        epoch: u64,
        func: u64,
    ) {
        let abs = (self.cur_ic_base.get() + site) as usize;
        if let Some(slot) = self.fastlink_slot_grown(abs).get_mut(abs) {
            *slot = FastLink {
                epoch,
                code: func,
                env: 0,
                nslots: u32::MAX,
                sym,
                argc,
                // A native flat cell runs a builtin, not an IC-using Brood arm, so it needs
                // no callee cursors — the IR branches to the native trampoline before ever
                // consulting these.
                callee_ic_base: 0,
                callee_gic_base: 0,
            };
        }
    }

    /// Base pointer + length of the IR-readable [`FastLink`] mirror, for the JIT to read a
    /// call site's fast-link with a raw load (no `RefCell` borrow on the hot path). Uses
    /// [`RefCell::as_ptr`] so it never takes a borrow; valid until the table next grows
    /// (`vm_site_alloc`, only during compilation — never mid-arm-call, like `roots_base`).
    /// The JIT re-fetches it after each Brood→Brood call, exactly as it does the roots base.
    #[cfg(feature = "jit")]
    #[inline]
    pub fn vm_fast_links_base(&self) -> (*const FastLink, usize) {
        // Block-adjusted for the current activation (ADR-175 Phase A): the IR indexes
        // with the arm-relative site id, so hand it the current arm's block as if it
        // were the whole table.
        self.vm_fast_links_base_for(self.cur_ic_base.get())
    }

    /// Cache what call site `site` resolved global `sym` to — the one install every call
    /// path (the node walker, the bytecode loop, native code's dispatch) goes through.
    /// A *dynamic* symbol is never cached: a `binding` re-binds it without bumping the
    /// epoch, so a cached resolution would bypass the binding. (A later `defdyn` of a
    /// cached symbol bumps the epoch, so that entry self-invalidates.)
    pub fn vm_call_ic_install(
        &self,
        site: u32,
        sym: Symbol,
        argc: u32,
        epoch: u64,
        callee: Value,
        arm: Option<(crate::eval::compile::ArmRef, EnvId)>,
    ) {
        if self.is_dynamic(sym) {
            return;
        }
        if let Some(entry) = CallIcEntry::new(sym, argc, epoch, callee, arm) {
            self.vm_call_ic_put(site, entry);
        }
    }

    /// Cache that call site `site` resolved global `sym` to the contract shim `shim`, with
    /// its ORIGINAL's arm `original` for `argc` arguments (ADR-773) — read back only by
    /// [`Self::vm_call_ic_contracted`]. Every other reader sees the arm-less entry a shim
    /// had before, so no path runs or links the original without vouching for the call.
    pub(crate) fn vm_call_ic_install_contracted(
        &self,
        site: u32,
        sym: Symbol,
        argc: u32,
        epoch: u64,
        shim: Value,
        original: (crate::eval::compile::ArmRef, EnvId),
    ) {
        if self.is_dynamic(sym) || !matches!(shim, Value::Fn(_)) {
            return;
        }
        if let Some(mut entry) = CallIcEntry::new(sym, argc, epoch, shim, Some(original)) {
            entry.kind = CalleeKind::Shim;
            self.vm_call_ic_put(site, entry);
        }
    }

    /// Install (or overwrite) call-site `site`'s inline cache entry. An
    /// out-of-range site (a live arm compiled before the last
    /// [`Self::runtime_collect`] table clear) is ignored. Refuses to cache a
    /// movable (LOCAL) callee or captured env — the entry lives outside the GC
    /// root graph, so it must hold only immovable handles. A *process* heap's
    /// globals are promoted on `def`, so that never skips; the prelude *builder*
    /// heap (whose "global" env is a plain LOCAL frame of unpromoted values)
    /// simply never caches, which is correct — its handles are re-tagged
    /// wholesale by `freeze_as_shared_code`.
    fn vm_call_ic_put(&self, site: u32, mut entry: CallIcEntry) {
        if is_movable(entry.callee()) {
            return;
        }
        if let Some((_, env)) = entry.held_arm()
            && env != EnvId::GLOBAL
            && env.region() == LOCAL
        {
            return;
        }
        // Resolve the callee arm's IC block BEFORE borrowing the table below —
        // `vm_arm_block` may grow `vm_call_ics` (a nested mutable borrow otherwise).
        entry.callee_bases = match entry.held_arm() {
            Some((arm, _)) => self.vm_arm_block(arm),
            None => (0, 0),
        };
        let abs = (self.cur_ic_base.get() + site) as usize;
        let mut t = self.vm_call_ics.borrow_mut();
        // Grow on publish (M2b) — this is the fat table's only writer, and
        // `vm_arm_block` now reserves index space without materialising slots.
        // Guard against an abs outside reserved space (a stale base after a
        // `runtime_collect` reset): never grow past the reservation counter.
        if abs >= t.len() {
            if abs >= self.next_ic_base.get() as usize {
                return;
            }
            t.resize_with(abs + 1, || None);
        }
        if let Some(slot) = t.get_mut(abs) {
            *slot = Some(entry);
            // Clear the IR-readable mirror so a stale link never leads the fresh entry.
            // It is re-populated the next time
            // [`Self::vm_call_ic_fast_link`] validates the (now installed) arm.
            if let Some(fl) = self.vm_fast_links.borrow_mut().get_mut(abs) {
                *fl = FastLink::EMPTY;
            }
        }
    }

    /// Invalidate **this process's** cached call-site fast-links to callee `sym` — both the
    /// [`CallIcEntry::fast`] memo and its IR-readable [`FastLink`] mirror — so the next call
    /// re-probes [`Self::vm_call_ic_fast_link`] and picks up freshly-installed native code
    /// (and its frame size). Cheap: one pass over the (small) per-process call-IC table,
    /// touching only entries for `sym`.
    ///
    /// Used by the two-stage-tiering inline-upgrade swap ([`crate::eval::compile::jit_tier`])
    /// **instead of bumping the shared `global_epoch`**. The swap is local to this process's
    /// own [`CompiledArm`] (arms are per-process — [`Self::vm_cache_arm`]), so a global bump
    /// would needlessly invalidate every *other* process's arms: their `compile_epoch` would
    /// go stale, they'd nuke their installed code, re-tier, re-enqueue their own inline
    /// upgrade, re-swap and re-bump — a cross-process cascade that under `pfib` diverted
    /// nearly every call from the in-IR fast-link to the slow IC-dispatch path (~2× the
    /// instructions). Scoping the invalidation to this process's links to this callee keeps
    /// the upgrade's effect where it belongs and leaves peers' fast-links intact.
    #[cfg(feature = "jit")]
    pub(crate) fn invalidate_fast_links_for(&self, sym: Symbol) {
        let mut fls = self.vm_fast_links.borrow_mut();
        for fl in fls.iter_mut() {
            if fl.sym == sym {
                *fl = FastLink::EMPTY;
            }
        }
    }

    /// Clear this process's [`FastLink`] slots that point at either of `codes` (an arm's
    /// native code and its inlined upgrade's, as addresses; 0 names none): the links to an
    /// arm whose code is being taken away, whatever name each call site reaches it by.
    /// [`Self::invalidate_fast_links_for`] finds a link by the symbol its call site spells,
    /// which is not the arm's own name when the call goes through an alias.
    #[cfg(feature = "jit")]
    pub(crate) fn invalidate_fast_links_to_code(&self, codes: [u64; 2]) {
        let mut fls = self.vm_fast_links.borrow_mut();
        for fl in fls.iter_mut() {
            if fl.code != 0 && codes.contains(&fl.code) {
                *fl = FastLink::EMPTY;
            }
        }
    }

    /// Clear ONE call site's [`FastLink`] mirror slot (relative `site`, resolved against
    /// the current IC base like every probe). For the suspend-host latch: a latched arm's
    /// `jit_code` goes `BAILED`, but the mirror's hit path — and the raw load emitted into
    /// JIT'd callers — never consult `jit_code`, so an already-populated slot keeps
    /// steering a LONG-LIVED process into the latched native until an epoch bump. The
    /// gateway that latches clears the one site it was entered through; other sites to
    /// the same arm converge the same way, each on its own next parked receive.
    #[cfg(feature = "jit")]
    pub(crate) fn vm_fast_link_clear_site(&self, site: u32) {
        let abs = (self.cur_ic_base.get() + site) as usize;
        let mut fls = self.vm_fast_links.borrow_mut();
        if let Some(fl) = fls.get_mut(abs) {
            *fl = FastLink::EMPTY;
        }
    }

    /// Push a live compiled arm onto the execution-stack registry; returns its depth
    /// (the index to [`live_arm_truncate`](Self::live_arm_truncate) back to on return).
    /// See [`live_vm_arms`](Self::live_vm_arms).
    pub fn live_arm_push(&mut self, arm: crate::eval::compile::ArmRef) -> usize {
        let i = self.live_vm_arms.len();
        self.live_vm_arms.push(arm);
        i
    }

    /// Replace the arm at depth `i` — a tail call into a different arm reuses the slot
    /// rather than growing the stack (the trampoline never recurses).
    pub fn live_arm_set(&mut self, i: usize, arm: crate::eval::compile::ArmRef) {
        self.live_vm_arms[i] = arm;
    }

    /// Pop the registry back to depth `n` (teardown paired with `live_arm_push`,
    /// also self-healing on an error unwind).
    pub fn live_arm_truncate(&mut self, n: usize) {
        self.live_vm_arms.truncate(n);
    }

    /// Current depth of the live-arm registry — captured at the bytecode driver's
    /// entry so a multi-frame error unwind can truncate every frame's registration
    /// back in one call (`vm_run_bc`).
    pub fn live_arm_len(&self) -> usize {
        self.live_vm_arms.len()
    }

    /// Shared-JIT cache lookup (ADR-101, the spawn lever): the native code published
    /// for a RUNTIME/PRELUDE arm's `(closure_id, argc)` `share_key`, as
    /// `(code_ptr, compile_epoch)`. The caller ([`crate::eval::compile::jit_tier`])
    /// checks `compile_epoch == global_epoch()` before installing — a `def` or RUNTIME
    /// compaction bumps `version`, so a stale entry is never used. See
    /// `RuntimeCode::jit_code_cache`.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_shared_lookup(&self, key: (u64, u16)) -> Option<(*mut u8, u64)> {
        let cache = self.runtime.jit_code_cache.read().ok()?;
        cache.get(&key).map(|&(ptr, epoch)| (ptr as *mut u8, epoch))
    }

    /// Publish a RUNTIME/PRELUDE arm's freshly-installed native code to the shared
    /// cache so the runtime's other processes can install it directly instead of
    /// recompiling. Idempotent overwrite (last writer wins — all writers store the
    /// same code for the same epoch; a newer epoch's recompile correctly replaces an
    /// older entry). See `RuntimeCode::jit_code_cache`.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_shared_publish(&self, key: (u64, u16), code: *mut u8, epoch: u64) {
        if let Ok(mut cache) = self.runtime.jit_code_cache.write() {
            cache.insert(key, (code as usize, epoch));
        }
    }

    /// Retract an arm's published native from BOTH shared caches, so no process adopts it
    /// again: for a re-lowering the arm itself asked for (`jit_any_deopt_feedback`'s
    /// polymorphic-param reset), where the published code is exactly the code being
    /// replaced. Without this the reset arm re-tiered by ADOPTING its own stale pointer —
    /// `json/emit` re-adopted the Int-carried body and went on deopting. The code stays
    /// alive (its compiler's keepalive), so a peer still running it is unaffected.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_shared_retract(&self, key: (u64, u16)) {
        if let Ok(mut cache) = self.runtime.jit_code_cache.write() {
            cache.remove(&key);
        }
        if let Ok(mut cache) = self.runtime.jit_inline_cache.write() {
            cache.remove(&key);
        }
    }

    /// May `arm` head for native code? Asked at the two places a copy of an arm leaves the
    /// untried state — adopting a peer's published native, and the election that queues
    /// its own compile — so every copy that could ever run native passes here first
    /// (KI-313). `false`: its function was suspend-latched, and so is this copy, now. `true`:
    /// the copy is admitted, and a later latch of its function reaches it.
    ///
    /// One lock orders this against [`Self::jit_suspend_latch_function`]: an admission
    /// either sees the key latched, or is in the list the latch sweeps. A copy the sweep
    /// latches between its admission and its install loses that compare-and-swap
    /// (`replace_code` over `BAILED` fails), so it never goes native. An arm with no
    /// `share_key` has no other copies, and is admitted as before.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_suspend_admit(&self, arm: &Arc<crate::eval::compile::CompiledArm>) -> bool {
        let Some(key) = arm.share_key(self.code_relocations()) else {
            return true;
        };
        let mut latches = crate::core::sync::lock(&self.runtime.suspend_latches);
        if latches.latched.contains(&key) {
            drop(latches);
            arm.latch_bailed("suspend-latched");
            return false;
        }
        latches.admit(key, arm);
        true
    }

    /// How many function keys hold admitted copies — what [`Self::jit_suspend_admit`]'s
    /// sweep bounds (tests).
    #[cfg(all(feature = "jit", test))]
    pub(crate) fn jit_suspend_admitted_keys(&self) -> usize {
        crate::core::sync::lock(&self.runtime.suspend_latches)
            .admitted
            .len()
    }

    /// Latch the function `key` names off native code for this runtime: every admitted
    /// copy, and any copy admitted from now on ([`Self::jit_suspend_admit`]). The latch of
    /// the copy that blocked is the caller's; this takes the rest (KI-313).
    #[cfg(feature = "jit")]
    pub(crate) fn jit_suspend_latch_function(&self, key: (u64, u16)) {
        let copies = {
            let mut latches = crate::core::sync::lock(&self.runtime.suspend_latches);
            latches.latched.insert(key);
            latches.admitted.remove(&key).unwrap_or_default()
        };
        for copy in copies.iter().filter_map(std::sync::Weak::upgrade) {
            copy.latch_bailed("suspend-latched");
        }
    }

    /// Forget every function latch: the key is a closure handle, which a freed generation
    /// recycles for another function, so it goes when the shared closures do — latches and
    /// all, as `shared-arms-dropped` says.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_suspend_latches_clear(&self) {
        let mut latches = crate::core::sync::lock(&self.runtime.suspend_latches);
        latches.latched.clear();
        latches.admitted.clear();
        latches.sweep_at = 0;
    }

    /// Shared-JIT lookup for the **inlined** upgrade — the [`Self::jit_shared_lookup`]
    /// counterpart over `jit_inline_cache`. Lets a process install another process's
    /// already-compiled inlined native for the same `(closure_id, argc)` instead of
    /// waiting on its own deferred compile; the caller checks `compile_epoch ==
    /// global_epoch()` before installing, so a `def`/compaction invalidates it.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_inline_lookup(&self, key: (u64, u16)) -> Option<(*mut u8, u64)> {
        let cache = self.runtime.jit_inline_cache.read().ok()?;
        cache.get(&key).map(|&(ptr, epoch)| (ptr as *mut u8, epoch))
    }

    /// Publish a freshly-installed **inlined** native to the shared inline cache — the
    /// [`Self::jit_shared_publish`] counterpart over `jit_inline_cache`. Idempotent
    /// overwrite (last writer wins; all writers store equivalent code for the same
    /// epoch). See `RuntimeCode::jit_inline_cache`.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_inline_publish(&self, key: (u64, u16), code: *mut u8, epoch: u64) {
        if let Ok(mut cache) = self.runtime.jit_inline_cache.write() {
            cache.insert(key, (code as usize, epoch));
        }
    }
}

#[cfg(test)]
mod call_ic_entry_tests {
    use super::*;

    /// The entry is one per call site a process has run — the largest item in a parked
    /// green process — so its size is pinned. Holding the callee as a `Value` (24 bytes)
    /// made it 64; a field added without packing fails here rather than silently growing
    /// every process.
    #[test]
    fn call_ic_entry_is_48_bytes() {
        assert_eq!(std::mem::size_of::<Option<CallIcEntry>>(), 48);
    }

    /// The three callable kinds come back as the exact handle that was cached, and
    /// anything else is not cached at all, so a probe can only ever hand back a callee it
    /// was given.
    #[test]
    fn the_callee_round_trips_and_only_callables_are_cached() {
        let sym = crate::core::value::intern("ic-entry-test");
        for callee in [
            Value::Fn(crate::core::value::ClosureId(0xDEAD_BEEF_0000_0042)),
            Value::Native(crate::core::value::NativeId(7)),
            Value::Keyword(crate::core::value::intern("k")),
        ] {
            let e = CallIcEntry::new(sym, 2, 9, callee, None).expect("a callable is cached");
            let same = match (e.callee(), callee) {
                (Value::Fn(a), Value::Fn(b)) => a.0 == b.0,
                (Value::Native(a), Value::Native(b)) => a.0 == b.0,
                (Value::Keyword(a), Value::Keyword(b)) => a == b,
                _ => false,
            };
            assert!(
                same,
                "the cached callee must be the handle that was installed"
            );
            assert!(e.matches(sym, 2, 9));
            assert!(!e.matches(sym, 3, 9));
        }
        assert!(CallIcEntry::new(sym, 2, 9, Value::int(1), None).is_none());
        assert!(
            CallIcEntry::new(
                sym,
                u32::from(u16::MAX) + 1,
                9,
                Value::Native(crate::core::value::NativeId(7)),
                None
            )
            .is_none()
        );
    }
}

#[cfg(all(test, feature = "jit"))]
mod fast_link_tests {
    use super::*;

    /// A NATIVE flat cell (`vm_fast_link_publish_native`) is a builtin's fn pointer with
    /// `nslots == u32::MAX` as its marker. It is not a Brood link and the Brood-link probe
    /// must miss it: the VM's direct call has no pre-check and would run the builtin's
    /// pointer as an arm with a 4-billion-slot frame. Sabotage: drop the
    /// `nslots != u32::MAX` clause and this returns `Some`.
    #[test]
    fn the_fast_link_probe_refuses_a_native_flat_cell() {
        let heap = Heap::new();
        let sym = crate::core::value::intern("%table-incr");
        let epoch = heap.global_epoch();
        heap.vm_fast_link_publish_native(3, sym, 3, epoch, 0xdead_beef);
        assert!(
            heap.vm_call_ic_fast_link(3, sym, 3, epoch).is_none(),
            "a native flat cell was handed back as a Brood fast link"
        );
        // The same slot IS still honoured as what it is: a native cell the IR can read.
        let (fls, len) = heap.vm_fast_links_base();
        assert!(len > 3);
        // SAFETY: `fls` points at `len` initialised `FastLink`s; index 3 < len.
        let fl = unsafe { std::ptr::read(fls.add(3)) };
        assert_eq!(fl.nslots, u32::MAX);
        assert_eq!(fl.code, 0xdead_beef);
    }
}

/// Every `(code, nslots)` pair a fast-link mirror was ever published with, runtime-wide —
/// see [`Heap::fast_link_snapshot_was_published`]. Debug builds only; bounded by the number
/// of natives ever installed.
#[cfg(all(feature = "jit", debug_assertions))]
static PUBLISHED_FAST_LINKS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<usize, usize>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(all(feature = "jit", debug_assertions))]
fn record_published_fast_link(code: usize, nslots: usize) {
    crate::core::sync::lock(&PUBLISHED_FAST_LINKS).insert(code, nslots);
}
