//! The runtime's shared code region — what a runtime's processes hold in common.
//!
//! [`RuntimeCode`] is the mutable half of a runtime: the code `def`'d at run time (in the
//! append-only RUNTIME `CodeSlabs`, two generations of them per ADR-091) plus the global
//! bindings table every process consults on every global reference. All of a runtime's
//! inner processes share one behind an `Arc`, which is what makes a `def` visible to a
//! *running* process on its next lookup — and what keeps separate runtimes (nodes)
//! independent, since each has its own.
//!
//! Also here: the `Symbol`-keyed map machinery that table is built from ([`SymbolHasher`]
//! and friends), the name-registry vocabulary a `def` records ([`RegistryOp`],
//! [`NameMeta`], [`SourceLoc`]), [`GlobalsSnapshot`] for `%isolate`'s roll-back, and
//! [`GenPin`], the guard that keeps a generation alive while a handle into it is in play.

use super::*;

/// A fast hasher for `Symbol` (`u32`) keys. The globals table is consulted on
/// every global reference (every operator / prelude call), and the default
/// SipHash is overkill — and notably slow to finalize — for a single `u32`.
/// FxHash-style: one wrapping multiply per key. `write_u32` is the only path that
/// runs for a `Symbol`, and multiplying by an odd constant is a bijection, so
/// distinct symbols never collide.
#[derive(Default)]
pub struct SymbolHasher(u64);

impl std::hash::Hasher for SymbolHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0 ^ i as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        // The hot path for a `VmCacheKey` (its handle `.0`): same odd-multiply
        // bijection as `write_u32`, so distinct handles never collide.
        self.0 = (self.0 ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write(&mut self, bytes: &[u8]) {
        // Fallback for any non-`u32` key (none on the hot path); kept correct.
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

/// A `HashMap` keyed by interned `Symbol`s, using the fast [`SymbolHasher`].
pub type SymbolMap<V> = HashMap<Symbol, V, std::hash::BuildHasherDefault<SymbolHasher>>;

/// A `HashMap` keyed by [`VmCacheKey`], using the fast [`SymbolHasher`] (its
/// manual `Hash` writes a single `u64`, so it takes the `write_u64` fast path).
/// The compiling VM hits this on **every closure call** (`compiled_for`), so the
/// stock `SipHash` was pure per-call overhead (perf #2).
pub type VmCacheMap<V> = HashMap<VmCacheKey, V, std::hash::BuildHasherDefault<SymbolHasher>>;

/// The [`Heap::lookup_closure_template`] cache map: `fn_rest` [`PairId`] → parsed
/// [`ClosureTemplate`] plus a **sighting count**, on the fast [`SymbolHasher`] (a `PairId`
/// writes one `u64`). The count is what gates the const-closure promote — see
/// [`Heap::lookup_closure_template`].
///
/// A [`SmallMap`]: a process typically creates closures from a handful of literals, and a
/// `HashMap` would spend four buckets on the first one.
pub(super) type ClosureTemplateMap =
    SmallMap<PairId, (Arc<ClosureTemplate>, u32), std::hash::BuildHasherDefault<SymbolHasher>>;

/// The [`Heap::lookup_const_closure`] cache map: a capture-free `(fn …)` literal's
/// `fn_rest` [`PairId`] → the **promoted RUNTIME closure handle** built for it once.
pub(super) type ConstClosureMap =
    SmallMap<PairId, Value, std::hash::BuildHasherDefault<SymbolHasher>>;

/// Which update [`Heap::registry_update`] performs. See that method for why the whole
/// One write a MODULE LOAD made to the globals table while an `%isolate` snapshot was
/// outstanding somewhere in the runtime (KI-134, ADR-339). Replayed by `restore_globals`
/// after its wholesale swap, so a load survives a rollback that was only ever meant to undo
/// what a TEST did. Two kinds, because a registry global (`*record-ids*`, `*impls*`,
/// `*features*` …) is one map accumulating entries from many loads: replaying the VALUE it
/// had after this load would resurrect every entry the isolate itself added, so a registry
/// write is journalled as its OPERATION and re-applied to the restored table. Every `Value`
/// here is a RUNTIME handle (promoted before journalling), and an entry lives only while a
/// snapshot is outstanding — the same window `snapshot_globals`'s compaction block covers.
#[derive(Clone)]
pub(crate) enum LoadWrite {
    Define {
        sym: Symbol,
        val: Value,
    },
    Registry {
        sym: Symbol,
        op: RegistryOp,
        path: Vec<Value>,
        val: Value,
        /// Who the write credits (ADR-582) — the module, or the namespace-less file, whose
        /// load staged it — recorded in the writer journal only when the op APPLIES: at the
        /// publish, or as a restore replays it. A load that throws credits nobody.
        writer: Option<RegistryWriter>,
        /// The op applies only while the entry's writer is still this one (ADR-582's
        /// conditional retract and restore), checked again wherever the op is applied.
        guard: Option<RegistryWriter>,
    },
    /// A `reflect/undef` made inside the load (ADR-391): the name leaves the table when
    /// the load publishes, and again when a restore replays the load.
    Undefine {
        sym: Symbol,
    },
}

/// The runtime's suspend-host latches, per function (`RuntimeCode::suspend_latches`, KI-313).
#[cfg(feature = "jit")]
#[derive(Default)]
pub(crate) struct SuspendLatches {
    /// The `share_key`s latched: no copy of these goes native again in this runtime.
    pub(super) latched: std::collections::HashSet<(u64, u16)>,
    /// Every copy admitted toward native code under a key not yet latched — what the latch
    /// takes off native code along with the copy that blocked. Only LIVE copies are worth
    /// keeping, and a dead one is not free: its `Weak` holds the `CompiledArm` allocation.
    /// A re-evaluated def (eval-buffer, a hot reload) admits under a new key and never
    /// revisits the old one, so [`Self::admit`] sweeps the whole map whenever it has grown
    /// to [`Self::sweep_at`] keys.
    pub(super) admitted:
        HashMap<(u64, u16), Vec<std::sync::Weak<crate::eval::compile::CompiledArm>>>,
    /// The key count at which the next admission sweeps dead copies out of
    /// [`Self::admitted`]: twice what survived the last sweep (at least
    /// [`SUSPEND_SWEEP_FLOOR`]), so the sweeps cost O(1) per admission amortised and the
    /// map stays within twice its live keys plus the floor.
    pub(super) sweep_at: usize,
}

/// The fewest keys [`SuspendLatches::admitted`] holds before an admission sweeps it.
#[cfg(feature = "jit")]
pub(crate) const SUSPEND_SWEEP_FLOOR: usize = 64;

#[cfg(feature = "jit")]
impl SuspendLatches {
    /// Record `arm` as admitted under `key` (once per copy), first dropping the key's dead
    /// copies — and, when the map has reached [`Self::sweep_at`] keys, every key whose
    /// copies are all gone.
    pub(super) fn admit(&mut self, key: (u64, u16), arm: &Arc<crate::eval::compile::CompiledArm>) {
        if self.admitted.len() >= self.sweep_at.max(SUSPEND_SWEEP_FLOOR) {
            self.sweep();
        }
        let copies = self.admitted.entry(key).or_default();
        copies.retain(|copy| copy.strong_count() > 0);
        if !copies
            .iter()
            .any(|copy| std::ptr::eq(copy.as_ptr(), Arc::as_ptr(arm)))
        {
            copies.push(Arc::downgrade(arm));
        }
    }

    /// Drop every dead copy, and every key left with none, then set the next sweep at
    /// twice what survived.
    pub(super) fn sweep(&mut self) {
        self.admitted.retain(|_, copies| {
            copies.retain(|copy| copy.strong_count() > 0);
            !copies.is_empty()
        });
        self.sweep_at = (self.admitted.len() * 2).max(SUSPEND_SWEEP_FLOOR);
    }
}

/// One OPEN module load's staging frame (KI-135, ADR-344): the bindings and registry
/// results the load has produced so far — read by the loading process's own lookups before
/// the table, by nobody else — and the ordered writes that publish it. A load is a
/// process-shared fact only once it is complete: before ADR-344 every `def` went straight
/// into the shared table, so a concurrent process that reached a freshly-bound name
/// through a global HIT (ADR-335 waits only on a MISS) ran against a half-loaded module.
/// `bindings` values are RUNTIME handles (promoted at define time); the frame is a
/// collector root for its process until it is published or discarded.
#[derive(Default)]
pub(crate) struct LoadStage {
    pub(crate) bindings: HashMap<Symbol, Value>,
    pub(crate) writes: Vec<LoadWrite>,
    /// Names this load removed with `reflect/undef` (ADR-391) that are still bound in the
    /// shared table: the loading process reads them as unbound until the frame publishes,
    /// exactly as it reads its own staged defines ahead of the table. A later define in
    /// the same frame takes the name back out.
    pub(crate) removed: std::collections::HashSet<Symbol>,
    /// Names this load DEFINED (`def`/`defonce`), as opposed to names it only staged a
    /// registry op on. A registry op made in a nested load belongs to the frame that defined
    /// the registry, if any; a frame that merely registered into it (a test file's
    /// `defmodule` providing itself into `*features*`) does not own the module loads nested
    /// inside it — routing their `provide`s there discarded them with the file.
    pub(crate) defined: std::collections::HashSet<Symbol>,
    /// The frame is a DIRECT `load` of a module file (KI-170), not a `require`: its
    /// publish is journalled like any load so a bystander's restore replays it whole, but
    /// the loading isolate's OWN restore discards it — the file was loaded for that
    /// isolate's run (the scoped test runner's per-file load), not as a runtime-wide fact.
    pub(crate) direct: bool,
    /// The drain epoch in which the values staged up to this frame were found to reach the
    /// draining generation, `0` for none ([`Heap::stages_draining_values`]). It goes with
    /// the frame, so the question is asked again once the load has published.
    pub(crate) draining_epoch: std::cell::Cell<u64>,
}

/// The module-load journal (see [`LoadWrite`]). `outstanding` counts the runtime's live
/// `snapshot_globals` — it lives under this lock rather than in an atomic so that "is a
/// snapshot outstanding?" and "append this entry" are one step, and so are "the first
/// snapshot begins" and "start the journal fresh": no entry can slip in between an
/// observation of zero and the clear that follows it. `next_seq` is monotonic for the life
/// of the runtime; a snapshot records it as its mark and replays every entry at or past it.
/// Each entry also carries the writer's **isolate scope** (`process::self_isolate_scope`,
/// which a spawned child inherits), so a scratch isolate (`%isolate-discard-loads`) can drop
/// exactly its own window's loads on restore while still replaying everyone else's — without
/// the tag, a concurrent `%isolate`'s replay resurrected the scratch module (2 of 15 runs of
/// the guard).
#[derive(Default)]
pub(super) struct LoadJournal {
    pub(super) outstanding: usize,
    pub(super) next_seq: u64,
    /// `(seq, writer's isolate scope, written by a DIRECT load frame, write)`. The third
    /// field is what lets a restore replay a bystander's direct load (KI-170's window) while
    /// discarding its own isolate's (the per-file scoping `nest test` promises).
    pub(super) entries: Vec<(u64, u64, bool, LoadWrite)>,
}

/// Who wrote a registry entry (KI-136, ADR-582): the module whose load made the write, or —
/// for a load with no namespace, a file without a `defmodule` — that FILE, by its absolute
/// path. `%registry-writer` answers a module as a symbol and a file as a string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RegistryWriter {
    Module(Symbol),
    File(Symbol),
}

/// One member of a list registry in the writer journal: the member as it printed when the
/// slot was made, and who added it.
#[derive(Debug, Clone)]
pub(crate) struct MemberSlot {
    pub(crate) printed: String,
    pub(crate) writer: Option<RegistryWriter>,
    /// The op that added the member — `ConsNew` or `AppendNew` — so the stdlib image can
    /// replay it at the same end of the list its source load put it (ADR-595). `None` for a
    /// slot rebuilt writer-less, or one credited without being added (`:credit`).
    pub(crate) added_by: Option<RegistryOp>,
}

/// The writer journal (KI-136, ADR-582) — who wrote each registry entry. A map entry is
/// keyed by its printed key path. A LIST registry's members are kept as one slot per member
/// in the list's own order, so a member is found by POSITION, through the same `equal` the
/// `:remove` op matches with: two closures that print alike (`#<fn>`) are two members with
/// two writers, never one key. Each slot keeps its member's printed form, so a list that
/// changed underneath (a whole-value swap, a `def`) is noticed — the slots answer for
/// nothing until an op realigns them, writer-less. No `Value` is held, so the journal is no
/// collector root. Cloned with a globals snapshot and restored with it (an `%isolate`).
#[derive(Debug, Clone, Default)]
pub(crate) struct RegistryWriters {
    pub(crate) entries: HashMap<(Symbol, String), RegistryWriter>,
    pub(crate) members: HashMap<Symbol, Vec<MemberSlot>>,
}

/// read-modify-write has to happen inside one kernel call (KI-22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryOp {
    /// Set `path` to the value, creating the intermediate map if needed.
    Assoc,
    /// Set `path` only if it is currently absent.
    AssocNew,
    /// Remove a one-key `path`.
    Dissoc,
    /// Prepend to a list-valued global unless already a member.
    ConsNew,
    /// Append to a list-valued global unless already a member — `:cons-new`'s tail-end
    /// twin, for a registry whose ORDER is precedence and whose newcomers rank lowest
    /// (`editor/layers/*system-layers*`, KI-141).
    AppendNew,
    /// Remove the members of a list-valued global equal to the value — the retraction of a
    /// `:cons-new` / `:append-new`, an op (journalled with a load, replayed by an isolate
    /// restore) where a compare-and-swap would be a live write the restore drops. Declines
    /// when the value is not a member.
    Remove,
    /// Merge a map into the map at a one-key `path` (creating it), the whole read-merge-write
    /// under the registry lock — `face-set`'s restyle, where a lost update is a missing key
    /// (`registry_test`: 64 concurrent merges into one face must all land). Non-map values
    /// on either side decline.
    Merge,
    /// Credit an EXISTING entry to the op's writer, leaving the registry's value as it is
    /// (ADR-595) — how a startup image that installs registry values whole says whose load
    /// wrote each entry. `path` is the key path of a map registry's entry, or `[index]` for
    /// a list registry's member at that position. Declines when there is no such entry.
    Credit,
}

/// What a `(meta name …)` form records about a global (ADR-283): three independent facts,
/// each optional, each spent in a different place. `since` is documentation only; `deprecated`
/// drives an advisory checker diagnostic naming `use_instead`; `beta` warns that a surface is
/// not settled. Held as owned data rather than a heap `Value` so it is independent of any one
/// process's heap, the way `Sig` is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NameMeta {
    /// The version this name first appeared in.
    pub since: Option<String>,
    /// The version it was deprecated in.
    pub deprecated: Option<String>,
    /// What to use instead — the half that makes a deprecation actionable rather than
    /// merely discouraging.
    pub use_instead: Option<Symbol>,
    /// Why this surface is not settled yet.
    pub beta: Option<String>,
}

/// A runtime's mutable, shared code region: the code `def`'d at runtime plus the
/// global bindings table. All of a runtime's inner processes share one of these
/// (via `Arc::clone`), which is what makes a `def` propagate to them — and what
/// keeps separate runtimes (nodes) independent (each has its own).
pub struct RuntimeCode {
    /// The **two** code generations (ADR-091 2-generation code collector).
    /// New code (`def`/`promote`) lands in `gens[current_gen]`; the *other* slot
    /// holds the previous generation's still-referenced code during a migration
    /// (freed once no live process references it). A RUNTIME handle self-describes
    /// its generation ([`code_gen`](crate::core::value::PairId::code_gen)), so a
    /// read resolves `gens[handle.code_gen()]` — no shared read on the hot path.
    /// Until aging is wired, `current_gen` stays `0` and `gens[1]` is empty, so this
    /// behaves exactly like the former single `code: CodeSlabs`.
    ///
    /// Each slot is an [`ArcSwap`] so a drained generation can be **freed while the
    /// runtime is shared** (ADR-091 Stage 4): [`Heap::free_runtime_gen`] stores a
    /// fresh empty `CodeSlabs`, and the old `Arc` drops once the last reader releases
    /// its [`Guard`]. Reads stay lock-free (`gens[g].load()`); appends push into the
    /// loaded slab's `boxcar` in place (visible to every holder of that `Arc`), so a
    /// store only ever happens on a free — never on the `def`/`promote` hot path.
    pub(super) gens: [ArcSwap<CodeSlabs>; RT_GENS],
    /// Index (0 or 1) of the current code generation — read at `promote`/collect,
    /// never on the hot read path (the handle carries its own generation).
    pub(super) current_gen: AtomicUsize,
    /// The data space's current generation (2 or 3, ADR-1031): where a value promoted as
    /// plain data lands. A data cycle flips it, and so does a code cycle that finds data
    /// there, because that data may name the code the cycle frees.
    pub(super) current_data_gen: AtomicUsize,
    /// A process-wide-unique tag for this runtime instance — a plain `u64` the
    /// background JIT compiler keys its per-runtime publish cache by. Carried
    /// inside compile work items INSTEAD of the runtime `Arc` (or a `Weak`):
    /// either would park a reference in the queue and break the single-process
    /// RUNTIME compactor's `Arc::get_mut` uniqueness gate. Distinct per runtime,
    /// so shared native code never leaks across independent runtimes. (Read only
    /// by the JIT publish path — dead in a no-`jit` build, but kept unconditional
    /// so the struct layout and construction don't fork on the feature.)
    #[cfg_attr(not(feature = "jit"), allow(dead_code))]
    pub(super) runtime_tag: u64,
    /// Set once by the embedded host's teardown (`Interp`'s drop, through
    /// `process::shutdown_runtime_parked`), before it reaps this runtime's parked processes.
    /// A process of this runtime that comes to park after it is set is retired instead: the
    /// reap sweeps the waiter slots once, and a process between marking itself waiting and
    /// taking its slot (it drops the lock to collect its garbage on the way) would otherwise
    /// park after the sweep, for good (KI-397).
    pub(super) parking_closed: std::sync::atomic::AtomicBool,
    /// Per-generation count of **in-flight shared-closure messages** — a queued
    /// `Message::FnShared` holding a RUNTIME handle into that generation.
    ///
    /// Why a counter rather than the reachability probe. A shared handle that has *landed*
    /// in a receiver's LOCAL heap is already sound: the drain's Phase 2 walks the whole
    /// local heap, so `runtime_gen_referenced` sees it (this is ADR-194's argument for the
    /// L1 path). A handle **still queued** is in no heap and no process's roots, so nothing
    /// walks it — and it cannot be found by extending the probe either, because
    /// `report_gen_liveness` caches a process's clean ack for the whole epoch on the
    /// explicit grounds that *"an old-gen handle can never arrive by message (messages
    /// deep-copy)"*. This counter restores that guarantee from the other side: while a
    /// generation has messages in flight against it, `free_runtime_gen` refuses. The pin is
    /// released by `GenPin`'s `Drop`, so every path that discards a message — a dead target,
    /// a dropped mailbox, a routing failure — releases it without a manual decrement.
    pub(super) gen_inflight: [AtomicUsize; RT_GENS],
    /// Monotonic version of the `gens` **`Arc` identities**, bumped only when a slot's
    /// `Arc<CodeSlabs>` is *replaced* — a Stage-4 free or a compaction store, both rare
    /// (never on the `def`/`promote`/append hot path, which mutates a loaded slab's
    /// `boxcar` in place without swapping the `Arc`). It gates the per-process pinned
    /// read cache ([`Heap::code_gen_ref`]): a RUNTIME deref borrows the *cached* `Arc`
    /// when this version is unchanged, avoiding the `ArcSwap::load` hybrid-strategy cost
    /// that dominated global-data-heavy hot loops. An aging flip changes `current_gen`
    /// but not either slot's `Arc`, so it deliberately does **not** bump this — a cached
    /// pin stays valid across it (a handle carries its own generation index). `Relaxed`
    /// suffices: the cache re-`load_full`s on any change, which republishes the `Arc`.
    pub(super) gen_version: AtomicU64,
    /// The global bindings (prelude + user `def`s). Read on every global lookup,
    /// written on `def` (the only mutation). The values point into PRELUDE or RUNTIME.
    pub(super) globals: RwLock<SymbolMap<Value>>,
    /// Per-global **rebinding generation**: the value of `version` at each name's most
    /// recent `def`. Answers "is the binding I wrote still the one that is bound?" —
    /// what a temporary rebinding (`debug/trace-fn`'s wrapper, `nest test --cover`'s
    /// shim) must ask before *restoring*, or it overwrites a redefinition the user made
    /// in between. Comparing handles cannot answer it (a `def` promotes the closure, so
    /// the bound handle is not the local one); a generation can. Read by
    /// `%global-generation`.
    pub(super) global_generations: RwLock<SymbolMap<u64>>,
    /// Serialises a **registry update** — the read-modify-write of a global that holds a
    /// whole registry map (`*impls*`, `*features*`, `*abilities*`, … — see
    /// [`Heap::registry_update`]). `def` itself is atomic, but `(def *X* (assoc *X* …))` is
    /// three steps in the language, and two processes registering at once each read the old
    /// map and each write their own successor, so the later write silently drops the
    /// earlier one (KI-22: ~40% of concurrent registrations lost). This lock lets the whole
    /// sequence happen inside ONE kernel call.
    ///
    /// Separate from `globals` on purpose: the update needs `&mut Heap` for the map ops
    /// between the read and the write, which it could not do while holding a guard borrowed
    /// from `self`. Nothing acquires this while holding the `globals` lock, so there is no
    /// ordering hazard. Registration is a load-time/hot-reload event, so the contention is
    /// nil and holding it briefly on the worker thread is free.
    ///
    /// It guards a *value*, not `()`: the set of globals a registry update has actually
    /// written, which [`Heap::registry_names`] reports. A registry is precisely a global that
    /// loading MUTATES rather than creates, so the `(reflect/global-names)` diff a startup image is
    /// built from cannot see it — and a registry left out of the image is lost with no error
    /// (ADR-218). Naming them by hand went stale three times; this set is derived from the writes
    /// themselves, so a registry added later is carried without anyone remembering to.
    /// Recorded on the write path only, under the lock already held, so it costs one
    /// `HashSet` insert per registration and nothing at all per lookup.
    pub(super) registry_lock: Mutex<HashSet<Symbol>>,
    /// KI-136 / ADR-582: WHO wrote each registry entry (see [`RegistryWriters`]) — the
    /// module whose load made the write (its compile namespace at the time), or the file a
    /// namespace-less load was reading, for every entry a `%registry-update!` set. A
    /// registration is data about the module that made it, and the startup image has to
    /// carry it with THAT module: attributing by the key's qualifier credited
    /// `:syntax/comment` — a face `editor/highlight` declared then — to the registry's own
    /// module, so materialising `editor/face` registered twenty-six faces where its source
    /// load registers six. Written ONLY under `registry_lock` (lock order: `registry_lock`
    /// → this), read by `%registry-writer`. A write with no writer (a prelude or run-time
    /// write) clears the entry: nothing owns it, so the image keeps it in the registry's
    /// own value rather than replaying it.
    pub(super) registry_writers: Mutex<RegistryWriters>,
    /// ADR-419: the modules whose LOAD evaluated source text — `reflect/eval-string`,
    /// `%load-string`, `%eval-in` with a namespace open — or spawned a process (ADR-964). What
    /// such a load defines depends on a string the module computed, which no scan of its file
    /// can see, or on code another process ran, whose reads no frame of the load records; so
    /// the project image never reuses its section across an edit: it always reloads. Grows
    /// only; read when the image is written.
    pub(super) dynamic_loaders: Mutex<HashSet<Symbol>>,
    /// ADR-964: the project root (`app/`) whose module loads record what they read, while a
    /// project build has armed it (`%load-reads-watch!`); nil otherwise.
    pub(super) load_read_root: Mutex<Option<std::sync::Arc<str>>>,
    /// ADR-964: each module a recorded load completed for, with the modules under the root it
    /// read or ran. Replaced at each load of the module; read when the image is written.
    pub(super) load_reads: Mutex<HashMap<Symbol, Vec<Symbol>>>,
    /// ADR-964 (amended 2026-12-22): each module a recorded load completed for, with the
    /// registry parts it read — `(registry, printed key)`, `None` for the whole registry.
    pub(super) load_registry_reads: Mutex<HashMap<Symbol, Vec<(Symbol, Option<String>)>>>,
    /// ADR-968: the globals and declared signatures written while a check's partial rebuild
    /// watches (`%global-writes-watch!`), so the check knows which recorded facts the rebuild
    /// can have moved; `None` when nothing watches.
    pub(super) global_writes: Mutex<Option<HashSet<Symbol>>>,
    /// Whether `global_writes` is recording: one relaxed load on every `def` when it is not.
    pub(super) global_writes_on: AtomicBool,
    /// KI-134: the module-load writes to replay after an `%isolate` restore. See
    /// [`LoadJournal`]. Lock order where both are taken: `registry_lock` → this.
    pub(super) load_journal: Mutex<LoadJournal>,
    /// **Reserved** names — everything the language itself ships, which a user `def`
    /// may not rebind (ADR-166). Seeded with every symbol bound at runtime-seed time
    /// (the prelude's 443 definitions plus every Rust builtin), and extended with each
    /// name an *embedded* std module defines as it loads. The rule the boundary
    /// encodes: **if it shipped inside the `brood` binary it is reserved; if you or a
    /// package author wrote it, it is yours** — so hot-reloading your own code, and a
    /// dependency's, is untouched, which is all the live-editing story ever needed.
    ///
    /// Read only when a global `def` runs (rare), so a `HashSet` probe costs nothing
    /// on any hot path. Shared through the runtime `Arc`, so every inner process sees
    /// one reserved set.
    pub(super) sealed: RwLock<std::collections::HashSet<Symbol>>,
    /// Module-private globals (ADR-146): the qualified [`Symbol`] of every global
    /// defined with `defn-`/`def-`. Privacy is a **recorded fact** declared by the
    /// def FORM, not derived from the name — the name is clean (no `--` marker), so
    /// this set is the ONLY authority and `is_private` MUST consult it for every
    /// name (there is no "name without `--`" fast-negative; adding one would silently
    /// make every clean private public). Populated by the `%mark-private` primitive a
    /// `defn-`/`def-` emits (and `unmark_private` on any plain def, so privacy tracks
    /// the latest def form across hot reload); the prelude's privates are seeded from
    /// the builder heap in [`RuntimeCode::seeded`] (the prelude is inserted, not
    /// re-`eval`ed). Shared through the runtime `Arc`, so every inner process sees one
    /// set.
    pub(super) private: RwLock<std::collections::HashSet<Symbol>>,
    /// The `defdyn` dynamic-variable marks: which globals `binding` may rebind, which
    /// a module may not redefine bare (ADR-722), and which are never IC-cached. Per
    /// RUNTIME, not per OS process (KI-224): `%isolate` snapshots and restores this set
    /// wholesale, and a process-wide set let one runtime's restore drop the marks another
    /// runtime in the same process had added meanwhile. Seeded from the prelude's marks
    /// (the prelude is inserted, so its `defdyn`s never re-run), and shared through the
    /// runtime `Arc`, so a `defdyn` in one process is visible to its siblings.
    pub(super) dynamics: RwLock<std::collections::HashSet<Symbol>>,
    /// **Stability metadata** per global (ADR-283): when a name appeared, whether it is
    /// deprecated and what replaces it, whether it is beta. Recorded by the `%register-meta`
    /// primitive a `(meta …)` form emits, and cleared by `env_define` on any redefinition —
    /// the same rule privacy follows, and for the same reason: a `def` that rebinds a name
    /// mid-run must not leave the OLD name's "deprecated" fact attached to the new one
    /// (ADR-013's late binding applies to the facts about code, not only to the code).
    pub(super) meta: RwLock<SymbolMap<NameMeta>>,
    /// Monotonic version of `globals`, bumped on every binding change (`def`
    /// rebind, `restore_globals`). Per-process global **inline caches**
    /// (`Heap::global_ic`) stamp the version they resolved at and re-resolve only
    /// when it has moved — so a steady-state global read is an atomic load + a
    /// local hash hit instead of taking the shared `RwLock`. Late-binding stays
    /// exact: any `def` makes every stamped cache entry stale at once. `Relaxed`
    /// is sufficient — a global value is an immovable PRELUDE/RUNTIME handle, so
    /// there's no data it gates publication of; the counter only has to *change*.
    pub(super) version: AtomicU64,
    /// Monotonic **code** epoch — [`Heap::global_epoch`], the one the JIT guards on
    /// (ADR-217). Bumped by everything `version` is bumped by *except a `def` that
    /// binds a name for the FIRST time*, which cannot invalidate compiled code:
    ///
    /// - an inlined prim requires `resolve_prim`'s `env_get(global, head)?` to have
    ///   succeeded, so its head was already bound at compile time;
    /// - an entry-hoisted global that is unbound *deopts* rather than baking a value,
    ///   and the hoist re-resolves on every activation anyway;
    /// - `env_get` resolves a global by a single flat symbol lookup — namespace
    ///   resolution happened before compilation — so a new binding of some *other*
    ///   symbol can never redirect a symbol an arm already holds.
    ///
    /// Every dependency a compiled arm can have therefore already existed when it
    /// compiled, and any change to one is a **rebind**, which does bump this.
    ///
    /// Split from `version` because the two have opposite cost profiles: re-resolving
    /// a stale global IC is a hash hit, while a stale `compile_epoch` throws away
    /// native code and re-tiers the arm. Sharing one counter meant a bulk load —
    /// which is nothing but first-time `def`s — invalidated every JIT'd arm ~100
    /// times per module: 12 distinct arms re-lowered 2294 times each over a
    /// 4000-module load, and the JIT came out a net 43% *loss* against no JIT at all.
    /// `version` keeps its exact old meaning for the inline caches.
    pub(super) code_epoch: AtomicU64,
    /// Bumped whenever RUNTIME code handles are rewritten — a generation migration, a freed
    /// generation, a compaction — so a handle recorded before it may now address something
    /// else. `code_epoch` moves for those too, but also for every rebind; a cache that keys
    /// on handle identity and re-checks bindings itself (a leaf derivation's callees,
    /// [`crate::eval::compile::LeafInline`]) needs to tell the two apart.
    pub(super) relocations: AtomicU64,
    /// Bumped whenever a binding LEAVES the table — `reflect/undef` (ADR-391), an
    /// `%isolate` restore. Before removal existed the table only grew between restores, so
    /// the checker keyed its export and namespace indexes on the global COUNT; a removal
    /// followed by a first-time `def` keeps the count and changes the set, so those
    /// indexes key on `(count, removals)` instead ([`Heap::globals_shape`]).
    pub(super) removals: AtomicU64,
    /// Names `reflect/undef` removed and nothing has bound since (ADR-391). Read only by
    /// the unbound-symbol diagnostic, so a compiled caller that still names a removed
    /// global says WHY it is unbound; cleared by the next `def` of the name. Written on
    /// removal and — only while non-empty — on a `def`, so an ordinary define pays one
    /// read-lock probe.
    pub(super) undefined: RwLock<std::collections::HashSet<Symbol>>,
    /// Where each global was *defined* — file + form position, recorded at load
    /// time before macroexpansion (ADR-031). Lives here, beside `globals`, so it
    /// is shared across a runtime's processes and updated by a redefinition, the
    /// same as the bindings it describes. Read by `(source-location 'name)`; the
    /// image-query foundation for cross-file goto-definition.
    pub(super) def_sites: RwLock<HashMap<Symbol, SourceLoc>>,
    /// Source positions of RUNTIME *list forms*, keyed by [`rt_pos_key`] — the pair's
    /// **`(code_gen, slab index)`** — the RUNTIME counterpart of the per-heap LOCAL
    /// [`Heap::form_pos`] map. The reader stamps positions on LOCAL pairs; `promote`
    /// carries them here when a form is frozen into RUNTIME (a `defn` body, or a
    /// top-level inline lambda baked for VM-compilation), so `(form-pos …)` still
    /// resolves and a position survives a cross-node send (`Message::List`). Shared
    /// across the runtime's processes via `Arc`.
    ///
    /// **The generation is part of the key** (ADR-091). The two generations share one
    /// index space, so a bare slab index conflates gen-0 #5 with gen-1 #5: once aging is
    /// active, a `def` into the fresh generation silently overwrote the recorded position
    /// of a live form in the retained one, and `(form-pos …)` / an error message on gen-0
    /// code reported a stranger's line. The same conflation also made
    /// [`Heap::free_runtime_gen_locked`]'s reclamation invisible here — a freed
    /// generation's leftovers aliased newly-minted pairs at reused indices and
    /// accumulated forever. Keying by generation fixes the first and lets the free purge
    /// exactly its own entries (the KI-7/KI-8 class).
    pub(super) positions: RwLock<crate::core::hashing::FastMap<u64, FormPos>>,
    /// Shared JIT native-code cache (ADR-101, the spawn lever): maps a simple
    /// fixed-arity RUNTIME/PRELUDE closure arm's `(closure_id, argc)` key (see
    /// `CompiledArm::share_key`) to its compiled native code as
    /// `(code_ptr_as_usize, compile_epoch)`. The first process to JIT such an arm
    /// publishes here; every other process of this runtime installs the pointer
    /// directly (epoch-checked) instead of re-tiering + recompiling its own copy — so
    /// a hot shared function (`fib` under `spawn`) compiles to native ONCE, not once
    /// per process (the spawn-14× cause). The code lives in the process-lifetime
    /// GLOBAL_JIT module (never freed or moved), so the raw pointer is valid across
    /// processes/threads; the `compile_epoch` is checked against `version` (this
    /// struct's `global_epoch`) on install, so a `def` or RUNTIME compaction — both
    /// bump `version` — invalidates every entry without a sweep. Stored as `usize`
    /// because a raw code pointer isn't `Send`/`Sync`; reconstituted on read. Empty
    /// unless the JIT runs.
    pub(super) jit_code_cache: RwLock<HashMap<(u64, u16), (usize, u64)>>,
    /// **Shared compiled-closure cache** (ADR-175 Phase B — the shared module-area move):
    /// PRELUDE closure handle bits → the compiled closure, shared by every process of
    /// this runtime. Before this, each green process compiled its own copy of every
    /// prelude function it called (~18 KB per distinct callee per process — the
    /// spawn-live 4.5 GB cause). Eligibility is strict (see `compiled_arm_for`):
    /// PRELUDE-region key (never freed/recycled, so no ADR-091 free-epoch discipline
    /// needed here) and **immortal** arms (no RUNTIME-region handle anywhere, so
    /// `runtime_collect`'s per-process rewrite never touches them — a shared arm
    /// rewritten by two processes would double-forward its handles). Publish is
    /// idempotent: every process compiles the identical closure from the same shared
    /// AST, so last-writer-wins is safe. Arm site ids are arm-relative (Phase A), so a shared arm's ICs
    /// work in every process, each against its own block.
    /// Value is `(free_epoch_at_compile, closure)`. The stamp is read **before** the
    /// publisher compiles and validated against the live `free_epoch` on lookup, so a
    /// closure compiled against a generation that was freed mid-compile can never be
    /// installed by anyone (ADR-091: a freed slot is reused with bit-identical
    /// `(gen, index)` handles, which is exactly what the per-process `vm_cache` guards
    /// with `sync_free_epoch`).
    pub(super) shared_closures:
        RwLock<HashMap<super::VmCacheKey, (u64, Arc<crate::eval::compile::CompiledClosure>)>>,
    /// Companion to `jit_code_cache` for the two-stage-tiering **inlined** upgrade
    /// (the deferred, self-inlined body). Same `(closure_id, argc)` key and
    /// `(code_ptr, compile_epoch)` value, but a separate map because a slot holds
    /// either the small native (that cache) or the inlined native (this one), never
    /// both. Sharing the inlined native across a runtime's processes — exactly as the
    /// small native already is — means ONE inlined compile serves every process instead
    /// of each of N spawned workers compiling (and, for a short fan-out like `pfib`,
    /// finishing before) its own copy; the inlined win then lands for short parallel
    /// bursts too. Safe because `inline_nslots` is deterministic for a given bytecode
    /// (so a peer sizes its own frame correctly on install) and the epoch guard flushes
    /// it on `def`/compaction just like the small-native cache. See
    /// [`Heap::jit_inline_lookup`] / [`Heap::jit_inline_publish`].
    pub(super) jit_inline_cache: RwLock<HashMap<(u64, u16), (usize, u64)>>,
    /// The suspend-host latch per FUNCTION rather than per compiled copy (KI-313): the
    /// `share_key`s whose native code has blocked a worker under a `receive`, and every copy
    /// of an arm that may yet go native under a key not latched so far. A function can have
    /// more than one `CompiledArm` at once — a recompile after a module load staled the
    /// first (ADR-366), a peer compiling the same closure concurrently — and a latch on one
    /// copy left the others native, so the next process through blocked its worker again.
    /// See [`Heap::jit_suspend_admit`] and [`Heap::jit_suspend_latch_function`].
    #[cfg(feature = "jit")]
    pub(super) suspend_latches: Mutex<SuspendLatches>,
    /// User-declared `(sig name type)` signatures, keyed by the **module-qualified**
    /// global `Symbol` (the same key `def` produces for `name`) and holding the raw
    /// type-expression as a promoted RUNTIME `Value` (e.g. the `(int -> int)` form).
    /// Registered by the `%register-sig` primitive when a `(sig …)` form evaluates,
    /// so a declared sig is visible to the checker's `sig_of` *first* — ahead of
    /// primitive/curated/inferred — both intra-module (the call resolves to the
    /// qualified name the file-local ctx misses) and cross-module (`nest check`
    /// loads the whole project image, so b's sig is present when a's caller is
    /// checked). The stored value is a `Value`, not a `types::Sig`: the `core`
    /// layer must not depend on `types` (the checker parses it on read). Shared
    /// across the runtime's processes via `Arc`, like `globals`.
    pub(super) declared_sigs: RwLock<SymbolMap<Value>>,
    /// Bumped on every `declared_sigs` insert. What a per-process cache over the store
    /// (`Heap::type_alias_cache`, the contract's alias lookup) checks before trusting itself.
    pub(super) declared_sigs_version: AtomicU64,
    /// `declared_sigs`' names grouped by the module that owns them (the spelling before the
    /// last `/`; `""` for a root name), kept beside the store by its two writers
    /// (`Heap::set_declared_sig`, `Heap::env_undefine`). What a module's contract sweep reads
    /// (`Heap::declared_sig_names_of`): it used to walk every declaration in the runtime once
    /// per provided module, quadratic in a project's size.
    pub(super) declared_sig_owners: RwLock<HashMap<Box<str>, Vec<Symbol>>>,
    /// The module whose load declared a signature, for each `declared_sigs` name declared
    /// OUTSIDE the module the name is under (`(sig lib/same …)` written in `decl`). An image
    /// files such a sig in its declarer's section, so it comes and goes with the load that
    /// wrote it rather than with the named module's kept section (KI-424). A name its own
    /// module declares has no entry.
    pub(super) sig_declarers: RwLock<SymbolMap<Symbol>>,
    /// The same grouping over the frozen prelude store, built on first use: that store never
    /// changes after the freeze.
    pub(super) prelude_sig_owners: std::sync::OnceLock<HashMap<Box<str>, Vec<Symbol>>>,
    /// Which modules each module `(:use …)`s, by namespace: recorded by `%refer` while the
    /// using module compiles. A bare type name in a `sig` resolves in its own module, then
    /// in these (`builtins::type_scope`); nothing else reads it.
    pub(super) module_uses: RwLock<SymbolMap<Vec<Symbol>>>,
    /// Declarations whose bare type name had no meaning in their module yet, by namespace:
    /// `(name, declaration key)`. A `type-alias` or `defrecord` of `ns/name` arriving later
    /// scopes them again (`builtins::type_scope`).
    pub(super) type_scope_pending: RwLock<SymbolMap<Vec<(Symbol, Symbol)>>>,
    /// The stdlib/project image files this runtime has indexed, by path, each held open
    /// (KI-119, KI-224): a directory `%image-index` read and every section `%image-load-section`
    /// later reads for it must come from the same inode, and the pairing is per RUNTIME —
    /// another runtime in the same process may index a rebuilt file at the same path. Dropped
    /// with the runtime, so its descriptors close with it.
    pub(super) image_files: Mutex<HashMap<String, Arc<crate::boot::image::ImageFile>>>,
    /// The kind index of the images this runtime has indexed (ADR-335, KI-226): the modules
    /// they hold, and which of those modules' names are macros. Additive — a stdlib and a
    /// project image both register. Per runtime because another runtime in the same process
    /// may have opened a different image, or none: trusting its index defers a module whose
    /// name is a macro here past expansion.
    pub(super) image_modules: RwLock<HashSet<Symbol>>,
    pub(super) image_macros: RwLock<HashSet<Symbol>>,
    /// Modules a `require` has failed to FIND, with nothing loaded since (KI-226). Whether a
    /// module can be found depends on `*load-path*`, a global of this runtime.
    pub(super) absent_modules: RwLock<HashSet<Symbol>>,
    /// **RUNTIME collector — Stage 3b (cooperative drain coordination, ADR-091).**
    /// When an aged-out generation is being reclaimed, each of the runtime's
    /// processes cooperatively reports — at its safepoint / before parking —
    /// whether it still references the draining generation
    /// ([`Heap::runtime_gen_referenced`]). The old generation is dead (Stage 4 may
    /// free it) only once *every* live process has reported clean for the current
    /// drain epoch. Shared across the runtime's processes via `Arc`, like `globals`.
    ///
    /// `drain_active` is `false` when no drain is in progress (the always-case until
    /// Stage 4 arms one, so the whole mechanism is inert by default). `drain_gen` is
    /// the generation being reclaimed. `drain_epoch` is **strictly monotonic** (a new
    /// drain bumps it and clears `drain_acks`), so a stale ack from a previous drain
    /// can never be mistaken for a current-epoch one. `drain_acks` maps a process's
    /// pid → the epoch it last reported *clean* for; a process still referencing the
    /// draining generation has no current-epoch entry, so it pins the generation.
    pub(super) drain_active: AtomicBool,
    pub(super) drain_gen: AtomicUsize,
    pub(super) drain_epoch: AtomicU64,
    /// **O(1) drain-completion gate (ADR-091).** A running count of *distinct*
    /// processes that have reported clean for the current drain epoch (reset to 0
    /// by `begin_gen_drain`, bumped once per new ack in `report_gen_liveness`). The
    /// process layer's `old_gen_drained` compares it to the live-process count as a
    /// cheap gate: while `drain_acked < live` some process still pins the generation,
    /// so it skips the O(live-process) parked-liveness registry scan + mailbox-lock
    /// sweep entirely — the whole cost of a lingering drain (a `spawn` fan-out where
    /// every child's body pins the draining gen made this ~300× at scale). It only
    /// grows within an epoch (an acked process that later exits is not decremented),
    /// which is sound: the count can only *over*-report completion, and the actual
    /// free is still gated by the authoritative `gen_drained` scan below the gate —
    /// so a stale count can at worst run the scan a bit early (never free early).
    pub(super) drain_acked: AtomicU64,
    /// RUNTIME-churn dirty bit: set true whenever a closure is minted into the
    /// current code generation (`promote_closure` — i.e. every `def`/`spawn`/
    /// hot-reload `promote`). The eval safepoint reads it to decide whether the
    /// (relatively costly) `rt_gc_due` probe — an `ArcSwap` load + a closure count
    /// — is worth running: the RUNTIME region only grows on a mint, which never
    /// happens inside a hot compute loop, so a def-free loop (`fib`, `reduce`,
    /// `apply`) skips the probe entirely. Cleared once the safepoint has run the
    /// probe. A plain relaxed `bool`: a read keeps the cache line Shared across
    /// worker cores (no invalidation), a mint writes it once.
    pub(super) rt_dirty: AtomicBool,
    pub(super) drain_acks: RwLock<HashMap<u64, u64>>,
    /// **RUNTIME collector — Stage 4 (free-generation epoch, ADR-091).** Bumped each
    /// time a generation is freed ([`Heap::free_runtime_gen`]). A freed slot is later
    /// reused by aging, minting handles with bit-identical `(gen, index)` to the freed
    /// ones — so a per-process `vm_cache` entry (keyed on the closure handle bits, not
    /// version-stamped) could otherwise alias *old* compiled code onto *new* code. Each
    /// process compares this against its own [`Heap::seen_free_epoch`] on the
    /// `vm_cache` read path and clears its `vm_cache` once when it advances. The
    /// version-stamped caches (`global_ic`, the call/global ICs, the shared JIT caches)
    /// self-invalidate on the `version` bump a free also does, so only `vm_cache` needs
    /// this. Relaxed: it only has to *change* (a lazy one-shot cache clear, no data
    /// publication gated on it — the freed slab is already unreachable by the drain).
    pub(super) free_epoch: AtomicU64,
    /// Bumped each time a compiled arm is marked `stale_bindings` (ADR-366) — a body
    /// compiled before a module it references was lazily loaded. Each process compares it
    /// against its own [`Heap::seen_stale_gen`] on the `vm_cache` read path (beside the
    /// `free_epoch` compare it already does) and, once per advance, drops its cached entries
    /// whose arms carry the mark, so the next resolution recompiles them. Rare — once per
    /// module a running program lazily loads — so the per-lookup cost is one load of a field
    /// on the line the lookup reads anyway; the arm's own flag (a cold line) is read only
    /// during that scan.
    pub(super) stale_gen: AtomicU64,
    /// **RUNTIME collector — Stage 4 (single-flight aging, ADR-091).** Held for the
    /// duration of an `age + migrate_live_globals + begin_gen_drain` sequence so at
    /// most one process ages at a time. Two processes racing the safepoint could both
    /// observe the other slot empty and both run the migration, double-copying the
    /// live image into the new generation (wasteful, and the second's reconcile would
    /// mostly no-op). A plain CAS gate ([`Heap::begin_aging`]/[`Heap::end_aging`]) —
    /// the loser skips this safepoint and retries at the next one.
    pub(super) aging: AtomicBool,
    /// **RUNTIME collector — Stage 4 (aging counter, ADR-091).** Bumped by
    /// [`Heap::age_runtime`]; surfaced via [`Heap::runtime_aged_count`] so a test can
    /// confirm the multi-generation collector aged, even when a full free is timing-
    /// dependent.
    pub(super) aged_count: AtomicU64,
    /// The current generation's size right after the last aging cycle migrated the live
    /// globals into it ([`CodeSlabs::size_units`]): what was live then, and what the next
    /// cycle's trigger is measured against. Zero until a first cycle.
    pub(super) migrated_units: AtomicUsize,
    /// The same for the data space's current generation: what a data cycle, or the code
    /// cycle that took the data space along, left live in it.
    pub(super) migrated_data_units: AtomicUsize,
    /// How many times a process copied its data out of a draining generation
    /// ([`Heap::rehome_drain_pins`], ADR-720); surfaced via [`Heap::runtime_rehomed_count`]
    /// so a test can tell a drain that completed because a pinning process copied out from
    /// one that completed because nothing was found pinning it (KI-388).
    pub(super) rehomed_count: AtomicU64,
    /// How many times what an open load stages was walked for a re-home
    /// ([`Heap::runtime_stage_walks`]).
    pub(super) stage_walks: AtomicU64,
    /// **The current drain's forwarding map** (old-generation handle → its copy in the
    /// current generation). [`Heap::migrate_live_globals`] fills it while it copies the
    /// live globals out of the aged generation, and it is kept for the whole drain so
    /// every later copy of the same old value — a process re-homing what its own data
    /// still holds ([`Heap::rehome_drain_pins`]), a `def` of an old-generation value
    /// ([`Heap::rehome_to_current_locked`]) — lands on the SAME new handle. `=` on
    /// functions is handle identity, so one old closure copied twice would compare
    /// unequal to itself. Dropped when the drain ends; `None` when no drain has a map
    /// (a drain armed without a migration — a test's, never the collector's).
    pub(super) drain_forward: Mutex<Option<super::gc_runtime::RuntimeForward>>,
    /// **RUNTIME collector — Stage 4 (promote⇄age mutual exclusion, ADR-091).** A
    /// generation flip ([`Heap::age_runtime`]) must not interleave with an in-flight
    /// [`Heap::promote`] on another process: promote reserves a slot in the current
    /// generation and then fills it, re-reading `cur_code()` — if aging flipped
    /// `current_gen` in between, the fill would target the *wrong* generation's slab
    /// (a panic or cross-generation-split closure). Promotion holds this **read** lock
    /// (many concurrent promotes are fine — they append to a lock-free `boxcar`);
    /// aging holds the **write** lock, so the flip waits for every in-flight promote to
    /// finish and no promote ever spans it. Uncontended on the default single-generation
    /// path (nothing ever ages), so it's a bare read-lock acquire per `def`/`spawn`.
    pub(super) promote_lock: RwLock<()>,
}

/// Where a global was defined: the file, and the start position of its
/// `def`/`defn`/`defmacro` form. Captured pre-macroexpansion so `defn`/`defmacro`
/// definitions are located accurately (ADR-031).
#[derive(Clone, Debug)]
pub struct SourceLoc {
    pub file: String,
    pub pos: crate::error::Pos,
}

/// A rolled-back-on-restore snapshot of the runtime globals, plus the RUNTIME-compaction
/// suppression it holds (KI-6). Constructed **only** by [`Heap::snapshot_globals`] — and
/// the sole argument type [`Heap::restore_globals`] accepts — so the snapshot↔restore
/// protocol can't be misused: a restore can't run without a paired snapshot (no way to
/// forge one), and `restore_globals` takes it *by value* so the same snapshot can't be
/// restored twice. `#[must_use]`: dropping a snapshot without restoring it leaves the
/// globals mutated AND compaction suppressed, so the compiler flags an ignored one.
#[must_use = "a globals snapshot must be handed to heap.restore_globals — dropping it \
              leaves the globals table mutated and RUNTIME compaction suppressed (KI-6)"]
pub struct GlobalsSnapshot {
    /// How many saved tables the snapshotting process held once this one was pushed
    /// ([`HeapExtras::globals_snapshots`](super::HeapExtras)): the table itself stays in
    /// the process, where the RUNTIME collector can see and re-home it.
    pub(super) saved_depth: usize,
    /// The load journal's `next_seq` when this snapshot was taken: every journalled
    /// module-load write at or past it landed after the table was read, and is replayed
    /// over the restored table (KI-134).
    pub(super) journal_mark: u64,
    /// The writer journal as it stood with `saved` (ADR-582): restored with the table, and
    /// the journalled loads' writes re-credited as they are replayed over it.
    pub(super) writers: RegistryWriters,
    /// The `rt_collect_block` depth this snapshot established (post-increment). Restore
    /// asserts the live depth still matches — catching an out-of-order (non-LIFO) restore,
    /// which would release the wrong scope's suppression.
    pub(super) block_depth: u32,
}

/// An RAII pin on one RUNTIME generation, held by an in-flight `Message::FnShared` so the
/// generation cannot be freed while a shared handle into it is queued but not yet landed in
/// any heap (see [`RuntimeCode::gen_inflight`]).
///
/// Deliberately RAII rather than a manual increment/decrement pair. A message is dropped on
/// several paths that are easy to miss — an unknown or dead target, a mailbox torn down, a
/// routing failure — and a *leaked* pin is the worst possible failure here: the generation is
/// never reclaimed, so the region grows without bound, silently, which is the very class of
/// bug this whole change exists to fix. Making the release structural means the compiler
/// enforces it instead of a reviewer.
pub struct GenPin {
    pub(super) runtime: Arc<RuntimeCode>,
    pub(super) generation: usize,
}

impl GenPin {
    pub(super) fn new(runtime: Arc<RuntimeCode>, generation: usize) -> Self {
        runtime.gen_inflight[generation].fetch_add(1, Ordering::AcqRel);
        GenPin {
            runtime,
            generation,
        }
    }

    /// The generation this pin holds.
    pub fn generation(&self) -> usize {
        self.generation
    }
}

impl Clone for GenPin {
    fn clone(&self) -> Self {
        GenPin::new(Arc::clone(&self.runtime), self.generation)
    }
}

impl Drop for GenPin {
    fn drop(&mut self) {
        self.runtime.gen_inflight[self.generation].fetch_sub(1, Ordering::AcqRel);
    }
}

impl std::fmt::Debug for GenPin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GenPin(gen={})", self.generation)
    }
}

impl Heap {
    /// Pin the generation `id` lives in, for as long as the returned guard is held. Returns
    /// `None` for a non-RUNTIME handle (PRELUDE is never freed; LOCAL is not shareable).
    pub fn pin_gen_of(&self, id: crate::core::value::ClosureId) -> Option<GenPin> {
        if id.region() != RUNTIME {
            return None;
        }
        Some(GenPin::new(Arc::clone(&self.runtime), id.code_gen()))
    }

    /// [`Self::pin_gen_of`] for a code FORM: pins the RUNTIME generation a shared form lives
    /// in, so a queued message carrying a closure's arms by handle keeps them alive. `None`
    /// for anything that is not a RUNTIME pair (a PRELUDE form is never freed; an immediate
    /// needs no pin).
    pub fn pin_gen_of_form(&self, form: crate::core::value::Value) -> Option<GenPin> {
        match form.unpack() {
            crate::core::value::ValueRef::Pair(p) if p.region() == RUNTIME => {
                Some(GenPin::new(Arc::clone(&self.runtime), p.code_gen()))
            }
            _ => None,
        }
    }

    /// Withdraw this process's "clean" ack of the current drain — the shared `drain_acks`
    /// entry as well as the local cache — so it re-walks at its next safepoint and pins
    /// the generation if it now holds a handle into it.
    ///
    /// `report_gen_liveness` treats a clean ack as final for the epoch ("clean stays
    /// clean"), justified by "an old-gen handle can never arrive by message (messages
    /// deep-copy)". A closure shared by handle — `Message::FnShared`, or the L1 path's
    /// `copy_cross_heap` — breaks exactly that. Resetting only the local `Cell` was not
    /// enough (KI-188): the re-walk finds the process dirty and takes no action, so the
    /// table still said clean and the drain completed on the SENDER's later ack, freeing
    /// the generation under the receiver. Called only on those two paths; the fast case
    /// (no ack of the current epoch) is a `Cell` compare and takes no lock.
    pub fn rearm_drain_ack(&self) {
        let acked = self.acked_drain_epoch.get();
        // `0` is the "never acked" sentinel the constructors use; a real epoch is >= 1.
        self.acked_drain_epoch.set(0);
        let rt = &self.runtime;
        if acked == 0
            || !rt.drain_active.load(Ordering::Acquire)
            || rt.drain_epoch.load(Ordering::Relaxed) != acked
        {
            // No ack of the CURRENT drain to withdraw: a newer drain cleared the table.
            return;
        }
        let pid = self.acked_drain_pid.get();
        let mut acks = rt.drain_acks.write().unwrap_or_else(|e| e.into_inner());
        if acks.get(&pid) == Some(&acked) {
            acks.remove(&pid);
            rt.drain_acked.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// The next [`RuntimeCode::runtime_tag`] — a process-wide monotonic counter.
fn next_runtime_tag() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Default for RuntimeCode {
    fn default() -> Self {
        RuntimeCode {
            gens: std::array::from_fn(|_| ArcSwap::from_pointee(CodeSlabs::default())),
            current_gen: AtomicUsize::new(0),
            current_data_gen: AtomicUsize::new(crate::core::value::RT_DATA_GEN),
            runtime_tag: next_runtime_tag(),
            parking_closed: std::sync::atomic::AtomicBool::new(false),
            gen_inflight: std::array::from_fn(|_| AtomicUsize::new(0)),
            gen_version: AtomicU64::new(0),
            globals: RwLock::new(SymbolMap::default()),
            global_generations: RwLock::new(SymbolMap::default()),
            meta: RwLock::new(SymbolMap::default()),
            registry_lock: Mutex::new(HashSet::new()),
            registry_writers: Mutex::new(RegistryWriters::default()),
            dynamic_loaders: Mutex::new(HashSet::new()),
            load_read_root: Mutex::new(None),
            load_reads: Mutex::new(HashMap::new()),
            load_registry_reads: Mutex::new(HashMap::new()),
            global_writes: Mutex::new(None),
            global_writes_on: AtomicBool::new(false),
            load_journal: Mutex::new(LoadJournal::default()),
            // A default (un-seeded) runtime reserves nothing — the prelude hasn't run.
            sealed: RwLock::new(std::collections::HashSet::new()),
            // Likewise no private names until the prelude has been seeded.
            private: RwLock::new(std::collections::HashSet::new()),
            dynamics: RwLock::new(std::collections::HashSet::new()),
            version: AtomicU64::new(0),
            code_epoch: AtomicU64::new(0),
            relocations: AtomicU64::new(0),
            removals: AtomicU64::new(0),
            undefined: RwLock::new(std::collections::HashSet::new()),
            def_sites: RwLock::new(HashMap::new()),
            positions: RwLock::new(crate::core::hashing::FastMap::default()),
            jit_code_cache: RwLock::new(HashMap::new()),
            shared_closures: RwLock::new(HashMap::new()),
            jit_inline_cache: RwLock::new(HashMap::new()),
            #[cfg(feature = "jit")]
            suspend_latches: Mutex::new(SuspendLatches::default()),
            declared_sigs: RwLock::new(SymbolMap::default()),
            declared_sigs_version: AtomicU64::new(0),
            declared_sig_owners: RwLock::new(HashMap::new()),
            sig_declarers: RwLock::new(SymbolMap::default()),
            prelude_sig_owners: std::sync::OnceLock::new(),
            module_uses: RwLock::new(SymbolMap::default()),
            type_scope_pending: RwLock::new(SymbolMap::default()),
            image_files: Mutex::new(HashMap::new()),
            image_modules: RwLock::new(HashSet::new()),
            image_macros: RwLock::new(HashSet::new()),
            absent_modules: RwLock::new(HashSet::new()),
            drain_active: AtomicBool::new(false),
            rt_dirty: AtomicBool::new(true),
            drain_gen: AtomicUsize::new(0),
            drain_epoch: AtomicU64::new(0),
            drain_acked: AtomicU64::new(0),
            drain_acks: RwLock::new(HashMap::new()),
            free_epoch: AtomicU64::new(0),
            stale_gen: AtomicU64::new(0),
            aging: AtomicBool::new(false),
            aged_count: AtomicU64::new(0),
            migrated_units: AtomicUsize::new(0),
            migrated_data_units: AtomicUsize::new(0),
            rehomed_count: AtomicU64::new(0),
            stage_walks: AtomicU64::new(0),
            drain_forward: Mutex::new(None),
            promote_lock: RwLock::new(()),
        }
    }
}

impl RuntimeCode {
    /// Close parking for this runtime: from now on a process of it that would park is
    /// retired instead (see [`parking_closed`](Self::parking_closed)). Never reopened.
    pub(crate) fn close_parking(&self) {
        self.parking_closed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether [`close_parking`](Self::close_parking) has run.
    pub(crate) fn parking_closed(&self) -> bool {
        self.parking_closed
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The current code generation's index (0 or 1). Where new code lands.
    #[inline]
    pub(super) fn cur_gen(&self) -> usize {
        self.current_gen.load(Ordering::Relaxed)
    }
    /// The data space's current generation: where plain data lands (ADR-1031).
    #[inline]
    pub(super) fn cur_data_gen(&self) -> usize {
        self.current_data_gen.load(Ordering::Relaxed)
    }
    /// The current generation of the space `generation` belongs to.
    #[inline]
    pub(super) fn current_of(&self, generation: usize) -> usize {
        if crate::core::value::rt_is_data_gen(generation) {
            self.cur_data_gen()
        } else {
            self.cur_gen()
        }
    }
    /// A guard on the data space's current slabs.
    #[inline]
    pub(super) fn cur_data(&self) -> Guard<Arc<CodeSlabs>> {
        self.gens[self.cur_data_gen()].load()
    }
    /// A guard on the current code generation's slabs — the target of `promote`/`def`
    /// and the region the single-process compactor operates on. Derefs to
    /// `&CodeSlabs`; hold it (don't re-call) across a multi-step read so the slab
    /// can't be freed mid-use.
    #[inline]
    pub(super) fn cur_code(&self) -> Guard<Arc<CodeSlabs>> {
        self.gens[self.cur_gen()].load()
    }
    // Append a value into generation `generation` — the current one of the space the
    // promotion targets (`Heap::promote_gen`) — and mint a handle tagged
    // with that generation, so a read later resolves the right slab (2-generation
    // collector, ADR-091). Centralised so every RUNTIME mint is gen-tagged the same
    // way — the push slab and the handle's `code_gen` can never disagree.
    //
    // A string, a blob and a vector count their bytes toward the generation's size and arm
    // the safepoint's probe, as a closure does (`rt_dirty`): data is reclaimed by the same
    // collector, which has to be told the region grew (KI-474).
    #[inline]
    pub(super) fn push_str(&self, generation: usize, v: String) -> StrId {
        let code = self.gens[generation].load();
        code.note_payload(v.len());
        self.rt_dirty.store(true, Ordering::Relaxed);
        StrId::runtime_gen(code.strings.push(LocalString::inline(v)), generation)
    }
    #[inline]
    pub(super) fn push_bigint(&self, generation: usize, v: num_bigint::BigInt) -> BigIntId {
        BigIntId::runtime_gen(self.gens[generation].load().bigints.push(v), generation)
    }
    #[inline]
    pub(super) fn push_decimal(&self, generation: usize, v: bigdecimal::BigDecimal) -> DecimalId {
        DecimalId::runtime_gen(self.gens[generation].load().decimals.push(v), generation)
    }
    #[inline]
    pub(super) fn push_ratio(&self, generation: usize, v: num_rational::BigRational) -> RatioId {
        RatioId::runtime_gen(self.gens[generation].load().ratios.push(v), generation)
    }
    #[inline]
    pub(super) fn push_bytes(&self, generation: usize, v: Arc<SharedBlob>) -> BytesId {
        let code = self.gens[generation].load();
        code.note_payload(v.len());
        self.rt_dirty.store(true, Ordering::Relaxed);
        BytesId::runtime_gen(code.bytes.push(v), generation)
    }
    #[inline]
    pub(super) fn push_rope(&self, generation: usize, v: ropey::Rope) -> RopeId {
        RopeId::runtime_gen(self.gens[generation].load().ropes.push(v), generation)
    }
    #[inline]
    pub(super) fn push_vec(&self, generation: usize, v: VecStore) -> VecId {
        let code = self.gens[generation].load();
        code.note_payload(v.len() * std::mem::size_of::<Value>());
        self.rt_dirty.store(true, Ordering::Relaxed);
        VecId::runtime_gen(code.vectors.push(v), generation)
    }
    /// A fresh runtime whose global table is seeded with the prelude bindings
    /// (`symbol -> prelude value`). The code slabs start empty — user `def`s
    /// append to them. Inner processes share this whole thing via `Arc`.
    pub fn seeded(
        bindings: &[(Symbol, Value)],
        prelude_private: &[Symbol],
        prelude_dynamics: &[Symbol],
        prelude_meta: &[(Symbol, NameMeta)],
    ) -> Self {
        let mut globals = SymbolMap::with_capacity_and_hasher(bindings.len(), Default::default());
        for &(s, v) in bindings {
            globals.insert(s, v);
        }
        RuntimeCode {
            gens: std::array::from_fn(|_| ArcSwap::from_pointee(CodeSlabs::default())),
            current_gen: AtomicUsize::new(0),
            current_data_gen: AtomicUsize::new(crate::core::value::RT_DATA_GEN),
            runtime_tag: next_runtime_tag(),
            parking_closed: std::sync::atomic::AtomicBool::new(false),
            gen_inflight: std::array::from_fn(|_| AtomicUsize::new(0)),
            gen_version: AtomicU64::new(0),
            // The prelude's stability metadata, threaded in for exactly the reason its
            // privacy set is: `seeded` INSERTS the prelude's bindings rather than
            // re-evaluating them, so the `%register-meta` a `(meta …)` emits never fires
            // in a live runtime and the facts would be silently absent — which is how
            // `not=`'s deprecation first came out invisible in every process but the
            // builder heap.
            meta: RwLock::new(prelude_meta.iter().cloned().collect()),
            // Reserved at seed time: every shipped **function**, macro and builtin.
            // Deliberately NOT the prelude's data globals — `*features*`,
            // `*load-path*`, `*module-docs*`, `*reload-diagnostics*` are registries
            // that prelude functions rebind with `def` at runtime (Brood's one
            // mutation), so `require`/`defmodule`/`provide` would break if they were
            // reserved. The rule is exactly "a shipped FUNCTION can't be redefined";
            // shipped mutable state stays rebindable, which is how it works at all.
            sealed: RwLock::new(
                bindings
                    .iter()
                    .filter(|(_, v)| {
                        matches!(
                            v.unpack(),
                            ValueRef::Fn(_) | ValueRef::Macro(_) | ValueRef::Native(_)
                        )
                    })
                    .map(|&(s, _)| s)
                    .collect(),
            ),
            // The prelude's own module-private names (ADR-146). `seeded` *inserts*
            // the bindings (it does not re-`eval` them, so `%mark-private` never
            // fires for a prelude name in the live runtime), and privacy is no
            // longer derivable from the clean name — so the set is collected when
            // the prelude is built (every `defn-`/`def-` head recorded in the
            // builder heap's runtime) and threaded in here, the same way the
            // bindings themselves are.
            private: RwLock::new(prelude_private.iter().copied().collect()),
            // The prelude's `defdyn` marks (`*out*`, `*require-parent*`, …), threaded in
            // for the reason privacy is: the bindings are inserted, so no `defdyn` re-runs.
            dynamics: RwLock::new(prelude_dynamics.iter().copied().collect()),
            globals: RwLock::new(globals),
            global_generations: RwLock::new(SymbolMap::default()),
            registry_lock: Mutex::new(HashSet::new()),
            registry_writers: Mutex::new(RegistryWriters::default()),
            dynamic_loaders: Mutex::new(HashSet::new()),
            load_read_root: Mutex::new(None),
            load_reads: Mutex::new(HashMap::new()),
            load_registry_reads: Mutex::new(HashMap::new()),
            global_writes: Mutex::new(None),
            global_writes_on: AtomicBool::new(false),
            load_journal: Mutex::new(LoadJournal::default()),
            version: AtomicU64::new(0),
            code_epoch: AtomicU64::new(0),
            relocations: AtomicU64::new(0),
            removals: AtomicU64::new(0),
            undefined: RwLock::new(std::collections::HashSet::new()),
            def_sites: RwLock::new(HashMap::new()),
            positions: RwLock::new(crate::core::hashing::FastMap::default()),
            jit_code_cache: RwLock::new(HashMap::new()),
            shared_closures: RwLock::new(HashMap::new()),
            jit_inline_cache: RwLock::new(HashMap::new()),
            #[cfg(feature = "jit")]
            suspend_latches: Mutex::new(SuspendLatches::default()),
            declared_sigs: RwLock::new(SymbolMap::default()),
            declared_sigs_version: AtomicU64::new(0),
            declared_sig_owners: RwLock::new(HashMap::new()),
            sig_declarers: RwLock::new(SymbolMap::default()),
            prelude_sig_owners: std::sync::OnceLock::new(),
            module_uses: RwLock::new(SymbolMap::default()),
            type_scope_pending: RwLock::new(SymbolMap::default()),
            image_files: Mutex::new(HashMap::new()),
            image_modules: RwLock::new(HashSet::new()),
            image_macros: RwLock::new(HashSet::new()),
            absent_modules: RwLock::new(HashSet::new()),
            drain_active: AtomicBool::new(false),
            rt_dirty: AtomicBool::new(true),
            drain_gen: AtomicUsize::new(0),
            drain_epoch: AtomicU64::new(0),
            drain_acked: AtomicU64::new(0),
            drain_acks: RwLock::new(HashMap::new()),
            free_epoch: AtomicU64::new(0),
            stale_gen: AtomicU64::new(0),
            aging: AtomicBool::new(false),
            aged_count: AtomicU64::new(0),
            migrated_units: AtomicUsize::new(0),
            migrated_data_units: AtomicUsize::new(0),
            rehomed_count: AtomicU64::new(0),
            stage_walks: AtomicU64::new(0),
            drain_forward: Mutex::new(None),
            promote_lock: RwLock::new(()),
        }
    }

    /// Read/write the global table, recovering from a poisoned lock instead of
    /// propagating the panic. The values are `Copy` handles and writers only
    /// `insert`/replace, so a writer that panicked left the map structurally
    /// sound — recovering keeps one bad process from wedging every other one
    /// that later looks up or defines a global.
    pub(super) fn globals_read(&self) -> RwLockReadGuard<'_, SymbolMap<Value>> {
        self.globals.read().unwrap_or_else(|e| e.into_inner())
    }
    pub(super) fn globals_write(&self) -> RwLockWriteGuard<'_, SymbolMap<Value>> {
        self.globals.write().unwrap_or_else(|e| e.into_inner())
    }
    /// Is `sym` a reserved (language-shipped) name? See [`RuntimeCode::sealed`].
    ///
    /// A **dynamic variable is never reserved**, whatever it holds. `defdyn` (or
    /// `%declare-dynamic`) *declares a name rebindable* — that is the entire meaning
    /// of the declaration — so reserving one would contradict it. This matters
    /// concretely for `*out*`/`*err*`: an output port IS a function
    /// (`(fn (s) …)`), so the function-valued test would otherwise reserve them and
    /// make a permanent output redirect impossible, leaving only the scoped
    /// `binding` form. The check lives here rather than in the seed filter so it also
    /// covers a `defdyn` inside an embedded module, and so a name declared dynamic
    /// *after* the seed is exempt too.
    pub(super) fn is_sealed(&self, sym: Symbol) -> bool {
        !self.is_dynamic(sym)
            && self
                .sealed
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&sym)
    }
    /// Reserve `sym` — called for each name an embedded std module defines as it
    /// loads, so the module's own surface becomes reserved once it exists.
    pub(super) fn seal(&self, sym: Symbol) {
        self.sealed
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sym);
    }

    /// Record `sym` (a qualified global name) as module-private — called by the
    /// `%mark-private` primitive that a `defn-`/`def-` emits (after its `def`).
    /// Idempotent insert. See [`RuntimeCode::private`].
    pub(super) fn mark_private(&self, sym: Symbol) {
        self.private
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sym);
    }
    /// Clear any private mark on `sym` — called from `env_define` on EVERY global
    /// definition, so a name redefined public (an author editing `defn-` → `defn`
    /// and hot-reloading) stops being private. A `defn-`/`def-` re-marks immediately
    /// via `%mark-private`, which runs after the `def`; a plain `defn`/`def` does
    /// not, leaving the name public. So privacy always tracks the latest def form.
    pub(super) fn unmark_private(&self, sym: Symbol) {
        self.private
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sym);
    }
    /// Replace the whole private set (the `%isolate` restore — see
    /// [`Heap::restore_private_names`]). Set-level because the caller cannot enumerate
    /// what the isolated thunk marked; one write-lock swap, not a diff.
    pub(super) fn restore_private(&self, names: Vec<Symbol>) {
        *self.private.write().unwrap_or_else(|e| e.into_inner()) = names.into_iter().collect();
    }
    /// Has `sym` been declared dynamic (`defdyn`) in this runtime? See
    /// [`RuntimeCode::dynamics`]. On the global-IC fill paths: one read lock, no allocation.
    #[inline]
    pub(super) fn is_dynamic(&self, sym: Symbol) -> bool {
        self.dynamics
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&sym)
    }
    /// Mark `sym` dynamic (idempotent) — `%declare-dynamic`, an image restoring its marks.
    pub(super) fn mark_dynamic(&self, sym: Symbol) {
        self.dynamics
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sym);
    }
    /// Drop `sym`'s dynamic mark — `reflect/undef` removing a `defdyn` global (ADR-391).
    pub(super) fn unmark_dynamic(&self, sym: Symbol) {
        self.dynamics
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sym);
    }
    /// Every symbol marked dynamic, unordered.
    pub(super) fn dynamics_snapshot(&self) -> Vec<Symbol> {
        self.dynamics
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .collect()
    }
    /// Replace the whole dynamic set (the `%isolate` restore), as [`Self::restore_private`].
    pub(super) fn restore_dynamics(&self, names: Vec<Symbol>) {
        *self.dynamics.write().unwrap_or_else(|e| e.into_inner()) = names.into_iter().collect();
    }
    /// Record `sym`'s stability metadata, replacing whatever was there. See [`NameMeta`].
    pub(super) fn set_meta(&self, sym: Symbol, meta: NameMeta) {
        self.meta
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sym, meta);
    }
    /// Drop `sym`'s metadata — called from `env_define` on every global definition, so a
    /// redefined name does not inherit the old one's `:deprecated`/`:beta` facts. A
    /// `(meta …)` form re-records immediately, exactly as `%mark-private` does for privacy.
    pub(super) fn clear_meta(&self, sym: Symbol) {
        self.meta
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sym);
    }
    /// `sym`'s recorded metadata, if any.
    pub(super) fn meta_of(&self, sym: Symbol) -> Option<NameMeta> {
        self.meta
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&sym)
            .cloned()
    }

    /// Is `sym` recorded module-private? The authoritative (and, since ADR-146 step 2,
    /// the *only*) half of [`Heap::is_private`].
    pub(super) fn is_private_recorded(&self, sym: Symbol) -> bool {
        self.private
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&sym)
    }

    /// As `globals_read`/`globals_write`, for the def-site table (same
    /// poison-recovery rationale — entries are owned data, never structurally
    /// corrupting on a panicked writer).
    pub(super) fn def_sites_read(&self) -> RwLockReadGuard<'_, HashMap<Symbol, SourceLoc>> {
        self.def_sites.read().unwrap_or_else(|e| e.into_inner())
    }
    /// RUNTIME-form source position + file by `(code_gen, slab index)`, or `None`.
    /// See [`Self::positions`].
    pub(super) fn position_of(&self, idx: usize, code_gen: usize) -> Option<FormPos> {
        self.positions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&rt_pos_key(idx, code_gen))
            .cloned()
    }
    /// Record a RUNTIME-form source position + file (called by `promote`). See [`Self::positions`].
    pub(super) fn set_position(&self, idx: usize, code_gen: usize, entry: FormPos) {
        self.positions
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(rt_pos_key(idx, code_gen), entry);
    }

    /// [`set_position`](Self::set_position) for many forms under ONE write lock — a
    /// builder that stamps a whole value's lists ([`Heap::build_shared`]) would otherwise
    /// take the lock once per list.
    pub(super) fn set_positions(&self, entries: Vec<(u64, FormPos)>) {
        if entries.is_empty() {
            return;
        }
        let mut positions = self.positions.write().unwrap_or_else(|e| e.into_inner());
        positions.reserve(entries.len());
        positions.extend(entries);
    }

    pub(super) fn def_sites_write(&self) -> RwLockWriteGuard<'_, HashMap<Symbol, SourceLoc>> {
        self.def_sites.write().unwrap_or_else(|e| e.into_inner())
    }
}
