//! The core value type, [`Value`], plus the handle types that address the
//! per-process [`Heap`](crate::core::heap::Heap).
//!
//! After the step-2 migration (see `docs/memory-model.md`), `Value` is `Copy`:
//! its heap variants are small integer **handles** into a `Heap`, not `Rc`
//! pointers. Reading or allocating a heap object goes through the `Heap`. The
//! payoff: a `Heap` is plain `Vec`s of data, so it is `Send` — a process can be
//! moved between scheduler threads — and it gives us one place to do GC.

use crate::core::hashing::FastMap;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use smallvec::SmallVec;

use crate::core::heap::Heap;
use crate::error::LispResult;

/// An interned symbol name (a `u32` id; the spelling lives in a global table).
pub type Symbol = u32;

// The process-wide symbol table, split so reads never take a lock:
//
// - `NAMES` (id -> spelling) is **append-only and never mutated**, so it's a
//   lock-free `boxcar::Vec`: any thread reads `NAMES[id]` without locking, and
//   pushed entries never move (stable refs) — the same structure the shared
//   RUNTIME code region uses. The hot readers go through here (`symbol_name` in
//   the printer, `symbol_is` in the compile-pass walk), so symbol spelling and
//   comparison never serialise every scheduler thread through one mutex.
// - `IDS` (spelling -> id) is read and extended only by `intern`, so it stays
//   behind a `Mutex`; the lock is held across the `NAMES` push so the two tables
//   agree on each new id (two threads can't mint different ids for one name).
//
// Symbol ids are consistent across scheduler threads — a prerequisite for
// sending symbols between process heaps.
static NAMES: LazyLock<boxcar::Vec<String>> = LazyLock::new(boxcar::Vec::new);
static IDS: LazyLock<Mutex<FastMap<String, Symbol>>> =
    LazyLock::new(|| Mutex::new(FastMap::default()));

// `NAME_HASHES[id]` is a hash of that id's SPELLING, pushed in lockstep with `NAMES`
// under the same `IDS` lock, so the two tables always agree (KI-166).
//
// It exists because an id is an index into an append-only table — it says *when* a name
// was first interned, not what it is. Hashing the id made a map's iteration order depend
// on intern order, which differs between a prelude image boot and a source boot: the same
// binary printed `{:a 1, :c 3, :b nil}` warm and `{:c 3, :b nil, :a 1}` cold, and a
// differential comparing two processes' rendered output failed accusing the feature under
// test. Hashing the spelling instead makes the order a property of the program.
//
// Computed once per NEW name, on the cold path beside the two `String` allocations the
// id already costs, so the hot path is an indexed load of a `u64` where it was a `u32`.
static NAME_HASHES: LazyLock<boxcar::Vec<u64>> = LazyLock::new(boxcar::Vec::new);

// How many names containing a `/` have been minted, bumped under the `IDS` lock after the
// new name is in both tables. A reader that found `a/b` absent and then reads the same
// count again knows no qualified name was minted in between, so `a/b` is still absent —
// without taking the lock to ask (see `qualified_names_minted`).
static QUALIFIED_NAMES_MINTED: AtomicU64 = AtomicU64::new(0);

// Recover from a poisoned `IDS` lock rather than letting one panicking thread
// wedge symbol interning everywhere (the tables are append-only, so a recovered
// guard is consistent).
fn ids() -> MutexGuard<'static, FastMap<String, Symbol>> {
    IDS.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    // Per-thread name→id cache in front of the global `IDS` mutex. Symbol ids are
    // append-only and globally consistent, so a cached id is valid forever; the
    // global tables stay the sole *minter* of new ids. This keeps the hot path —
    // re-interning an already-known name, which is the overwhelmingly common case
    // (call heads, keywords, record fields) — a thread-local lookup with no global
    // lock — a global lock on every intern serializes parallel workers. Bounded memory: the symbol set is
    // finite, so each thread caches at most every name it ever interns.
    static CACHE: RefCell<FastMap<String, Symbol>> = RefCell::new(FastMap::default());

    // Per-thread id→spelling-hash cache in front of `NAME_HASHES`, indexed by the id
    // itself: `0` means "not cached here yet", which is why `hash_name` never returns 0.
    // See `symbol_hash` for why the global table alone was too slow to read.
    static HASH_CACHE: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// The `__id__` symbol a record's identity key spells (`kw::RECORD_ID`), interned once.
/// Symbol ids are process-global and never recycled, so one id serves every thread; the
/// record probes on the map-miss and dispatch paths read it per call, where `intern` would
/// pay a thread-local `RefCell` borrow and a hash of the spelling each time.
pub static RECORD_ID_SYMBOL: LazyLock<Symbol> =
    LazyLock::new(|| intern(crate::core::keywords::RECORD_ID));

pub fn intern(name: &str) -> Symbol {
    // `try_with`, not `with`: a thread-local destructor may intern after this thread's
    // cache is already gone (a root context's `RootCtxGuard` retires the pid and interns
    // its exit reason at thread exit, and TLS destruction order is unspecified). The
    // global table answers the same id, so a missing cache only costs the lock.
    if let Ok(Some(id)) = CACHE.try_with(|c| c.borrow().get(name).copied()) {
        return id;
    }
    let id = intern_global(name);
    let _ = CACHE.try_with(|c| c.borrow_mut().insert(name.to_string(), id));
    id
}

// The global intern: mint or fetch the id under the `IDS` mutex. Reached only on a
// thread-local cache miss (first time *this thread* sees `name`).
fn intern_global(name: &str) -> Symbol {
    let mut ids = ids();
    if let Some(&id) = ids.get(name) {
        return id;
    }
    // A new name: its index in the append-only `NAMES` vec *is* its id. Pushing
    // while holding the `IDS` lock keeps a single writer, so ids stay dense and
    // the two tables never disagree. `NAMES` and `IDS` each own their own copy of
    // the name (the `clone` below), so a new name costs two `String` allocations
    // — only on the cold intern-a-new-name path.
    let owned = name.to_string();
    let id = NAMES.push(owned.clone()) as Symbol;
    // In lockstep with `NAMES`, under the same lock, so `NAME_HASHES[id]` is always the
    // hash of `NAMES[id]` — see the table's own note (KI-166).
    let hashed = NAME_HASHES.push(hash_name(&owned)) as Symbol;
    debug_assert_eq!(id, hashed, "NAMES and NAME_HASHES must stay in lockstep");
    let qualified = owned.contains('/');
    ids.insert(owned, id);
    if qualified {
        QUALIFIED_NAMES_MINTED.fetch_add(1, Ordering::Release);
    }
    id
}

/// How many names containing a `/` this process has interned so far. Monotonic: when two
/// reads return the same count, no qualified name was minted between them, so an
/// [`intern_existing`] that missed a qualified spelling after the first read would still
/// miss. Lets a caller remember "`ns/name` is not a symbol" without re-asking under the
/// `IDS` lock, and without interning the spelling just to look it up.
pub fn qualified_names_minted() -> u64 {
    QUALIFIED_NAMES_MINTED.load(Ordering::Acquire)
}

/// FNV-1a over the spelling's bytes. Deterministic across processes and builds — which is
/// the whole point, so it is spelled out here rather than taken from `DefaultHasher`
/// (fixed-seed today, but nothing promises that) or from any seeded hasher.
fn hash_name(name: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // Never 0: the per-thread cache uses 0 as its "not cached yet" slot. One name in 2^64
    // is nudged, which changes nothing — this is a distribution function, not an identity.
    if hash == 0 { 1 } else { hash }
}

/// A hash of `sym`'s SPELLING — stable across processes, boot paths and runs, where the
/// id is stable only within one process's intern order (KI-166). This is what the value
/// hasher feeds for a symbol or a keyword; it never leaves the runtime, so it is an
/// internal distribution function, not a promise about `pr-str`.
/// Read through a per-thread `Vec` in front of the global table, for the same reason
/// `intern` caches name→id: **`boxcar::Vec::get` is too slow for a per-hash lookup.** It is
/// segmented, so a read computes a bucket from the index and takes an atomic load — fine for
/// the cold intern path it was chosen for, but every map and env operation that hashes a
/// symbol would pay it. A plain `Vec` index is two
/// instructions, and the entries are immutable once written, so a per-thread copy can never
/// go stale.
#[inline]
pub fn symbol_hash(sym: Symbol) -> u64 {
    let idx = sym as usize;
    // `try_with`: like `intern`, this can run from a thread-local destructor after the
    // cache is gone; the global table answers then.
    if let Ok(Some(h)) = HASH_CACHE.try_with(|c| c.borrow().get(idx).copied())
        && h != 0
    {
        return h;
    }
    symbol_hash_slow(idx, sym)
}

#[cold]
fn symbol_hash_slow(idx: usize, sym: Symbol) -> u64 {
    // A sentinel / non-symbolic head can reach here through a compound hash; fall back to
    // the id rather than panicking in a hash function.
    let h = NAME_HASHES.get(idx).copied().unwrap_or(sym as u64);
    let _ = HASH_CACHE.try_with(|c| {
        let mut c = c.borrow_mut();
        if c.len() <= idx {
            c.resize(idx + 1, 0);
        }
        c[idx] = h;
    });
    h
}

pub fn symbol_name(sym: Symbol) -> String {
    NAMES.get(sym as usize).expect("interned symbol id").clone()
}

/// Borrowed spelling of `sym` — a `&'static str` straight into the append-only,
/// never-freed `NAMES` table (stable refs, so it's valid for the life of the
/// process). Unlike [`symbol_name`] it allocates **nothing**: use it for
/// transient inspection — compare, `contains`/`starts_with`, push into a buffer,
/// `format!` — which is the hot-path shape in the printer and the compile/macro
/// walk. Reach for [`symbol_name`] only when an owned `String` must outlive the
/// table (stored in a `Value`, returned across an API boundary, collected).
pub fn symbol_name_ref(sym: Symbol) -> &'static str {
    NAMES
        .get(sym as usize)
        .expect("interned symbol id")
        .as_str()
}

/// Non-panicking spelling of `sym`: `None` if `sym` isn't a valid interned id (e.g. a
/// sentinel / a non-symbolic call head). For diagnostics that run over *every* call,
/// where the head may not be a real symbol — never panic the program to print a label.
pub fn symbol_name_opt(sym: Symbol) -> Option<&'static str> {
    NAMES.get(sym as usize).map(|s| s.as_str())
}

/// Look up an existing interned symbol without inserting one. Returns `None` if
/// the name has never been interned in this process. For cold-path checks (e.g.
/// `dist::connect`'s pre-dial de-dup) that don't want to grow the interner with
/// a name that may never be used as a value.
pub fn intern_existing(name: &str) -> Option<Symbol> {
    // This thread's cache holds only names already interned, so a hit answers without the
    // lock; a miss may still be a name another thread minted, which only the table knows.
    if let Ok(Some(id)) = CACHE.try_with(|c| c.borrow().get(name).copied()) {
        return Some(id);
    }
    ids().get(name).copied()
}

/// Does `sym`'s spelling equal `name`? A lock-free read + in-place compare — no
/// `String` allocation, unlike `symbol_name(s) == name`. For the hot compares
/// against fixed words (`&optional`, `quasiquote`, the compile-pass walk).
pub fn symbol_is(sym: Symbol, name: &str) -> bool {
    NAMES
        .get(sym as usize)
        .expect("interned symbol id")
        .as_str()
        == name
}

/// [`symbol_is`] against a FIXED spelling, as an integer compare: the spelling is interned
/// once per call site, on first use, into a process-wide id (ids are never recycled, so one
/// serves every thread and runtime, as [`RECORD_ID_SYMBOL`] does). The checker asks "is this
/// head `let`/`if`/`get`…?" of every form it reads, and the spelling compare behind
/// `symbol_is` was 4% of checking b3d. `$name` must be a constant expression.
#[macro_export]
macro_rules! symbol_is {
    ($sym:expr, $name:expr $(,)?) => {{
        static ID: ::std::sync::LazyLock<$crate::core::value::Symbol> =
            ::std::sync::LazyLock::new(|| $crate::core::value::intern($name));
        $sym == *ID
    }};
}

/// Is `$sym` one of the spellings in the constant list `$names` (a `&[&str]`)? The
/// [`symbol_is!`] of a list: the spellings are interned once per call site.
#[macro_export]
macro_rules! symbol_in {
    ($sym:expr, $names:expr $(,)?) => {{
        static IDS: ::std::sync::LazyLock<::std::vec::Vec<$crate::core::value::Symbol>> =
            ::std::sync::LazyLock::new(|| {
                $names
                    .iter()
                    .map(|name| $crate::core::value::intern(name))
                    .collect()
            });
        IDS.contains(&$sym)
    }};
}

/// The first character of `sym`'s spelling, if any — to recognise the `&`-marker
/// family without allocating the whole name first.
pub fn symbol_first_char(sym: Symbol) -> Option<char> {
    NAMES
        .get(sym as usize)
        .expect("interned symbol id")
        .chars()
        .next()
}

// ----- handles into the Heap -----

/// A handle is a packed `u64`: the two top bits tag the heap **region**, the
/// next 30 bits are a **generation** stamp, and the low 32 bits are the slab
/// index (≈4 billion objects per region — ample). See `docs/shared-code.md`.
///
/// - [`LOCAL`] — the process's own data heap (mutable, per-process).
/// - [`PRELUDE`] — the immutable prelude/builtins, shared by *all* runtimes.
/// - [`RUNTIME`] — a runtime's mutable, append-only code region, shared by all
///   of that runtime's inner (spawned) processes. This is where `def`'d code
///   and the global bindings live, so an update is visible to running processes.
///
/// **Generation stamp (ADR-054 / `docs/memory-review.md`).** A LOCAL handle
/// carries its generation's *epoch* at the moment it was minted. Every
/// collection that moves a generation ([`Heap::collect`]) bumps that
/// epoch and re-mints the survivors, so a handle held across it without
/// being re-rooted carries a *stale* epoch. The LOCAL accessors in `heap.rs`
/// `debug_assert!` the stamp matches the current epoch, turning use-after-flip
/// (a moved object) into a precise panic **at the bad deref** instead of a
/// far-away out-of-bounds index or a silent wrong-slot read. PRELUDE/RUNTIME
/// handles never move, so their stamp is always 0 and is not checked. The width
/// is free: `Value` already carries 8-byte payloads (`Int`/`Float`/`Ref`), so a
/// `u64` handle doesn't grow it. **Equality/hashing ignore the stamp** — two
/// handles to the same region+index are the same object regardless of epoch.
pub const REGION_SHIFT: u32 = 62;
/// Bit 61: the **generation age** of a LOCAL handle — `0` = young (nursery), `1` =
/// old (tenured). Stolen from the top of the old 30-bit gen field (now 29 bits),
/// so the generational collector can tell, from the handle alone, which LOCAL
/// space a slot lives in — without a boundary scan that a *stale* handle could
/// fool. Meaningless (always 0) for PRELUDE/RUNTIME, which don't move.
pub const AGE_SHIFT: u32 = 61;
pub const GEN_SHIFT: u32 = 32;
/// How many generations the RUNTIME region has, and the bits of a RUNTIME handle that say
/// which (bits 32 and 33). Two spaces of two generations each (ADR-1031): generations 0 and
/// 1 are the **code space**, 2 and 3 the **data space**. A generation's partner, the other
/// one of its space, is [`rt_partner_gen`].
pub const RT_GENS: usize = 4;
/// The mask of a RUNTIME handle's generation, before shifting.
pub const RT_GEN_MASK: u64 = (RT_GENS as u64) - 1;
/// The first generation of the data space.
pub const RT_DATA_GEN: usize = 2;
/// The other generation of `generation`'s space: 0 and 1 are partners, and 2 and 3.
#[inline]
pub const fn rt_partner_gen(generation: usize) -> usize {
    generation ^ 1
}
/// Is `generation` one of the data space's two?
#[inline]
pub const fn rt_is_data_gen(generation: usize) -> bool {
    generation >= RT_DATA_GEN
}
/// Low 32 bits: the slab index.
pub const INDEX_MASK: u64 = (1u64 << GEN_SHIFT) - 1;
/// 29 bits between the index and the age bit: the generation stamp (epoch). One
/// bit narrower than before to make room for [`AGE_SHIFT`]; 2^29 epochs is ample
/// for a *debug-only* stale-deref tripwire (a collision needs that many flips of
/// one space between a handle's mint and its stale use).
pub const GEN_MASK: u64 = (1u64 << (AGE_SHIFT - GEN_SHIFT)) - 1;
/// The age bit, pre-shifted — OR'd into an old (tenured) LOCAL handle.
pub const AGE_OLD: u64 = 1u64 << AGE_SHIFT;
pub const LOCAL: u8 = 0b00;
pub const PRELUDE: u8 = 0b01;
pub const RUNTIME: u8 = 0b10;
/// The two region bits `0b11` are **reserved as un-mintable**: [`EnvId::GLOBAL`]
/// is `u64::MAX`, whose region field is `0b11`, so it round-trips through
/// `canonical()` as a distinct sentinel that no real handle can collide with.
/// Every handle constructor debug-asserts its region stays below this — a guard
/// against a future fourth region quietly stealing `0b11` and aliasing GLOBAL.
pub const REGION_RESERVED: u8 = 0b11;

macro_rules! handle {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug)]
        pub struct $name(pub u64);
        impl $name {
            /// A LOCAL handle with no generation stamp (epoch 0) — the prelude
            /// build and any caller that doesn't track epochs. Runtime
            /// allocations use [`local_gen`](Self::local_gen) to stamp the
            /// heap's current epoch.
            #[inline]
            pub fn local(index: usize) -> Self {
                Self::local_gen(index, 0)
            }
            /// A LOCAL handle stamped with generation `gen` (the allocating
            /// heap's current epoch). The debug-assert catches a slab growing
            /// past `2^32` (where the index would collide with the gen bits).
            #[inline]
            pub fn local_gen(index: usize, generation: u32) -> Self {
                debug_assert!(
                    index < (1usize << GEN_SHIFT),
                    "handle index {} overflows the 32-bit index field",
                    index,
                );
                let h = $name((index as u64) | (((generation as u64) & GEN_MASK) << GEN_SHIFT));
                debug_assert!(
                    h.region() < REGION_RESERVED,
                    "region 0b11 is reserved for EnvId::GLOBAL"
                );
                h
            }
            /// A LOCAL handle in the **old (tenured) generation**, stamped with the
            /// old-space epoch `gen`. Same index space as the nursery but the
            /// [`AGE_OLD`] bit routes accessors / `check_epoch` to the old slabs.
            #[inline]
            pub fn local_old_gen(index: usize, generation: u32) -> Self {
                debug_assert!(
                    index < (1usize << GEN_SHIFT),
                    "handle index {} overflows the 32-bit index field",
                    index,
                );
                let h = $name(
                    (index as u64) | (((generation as u64) & GEN_MASK) << GEN_SHIFT) | AGE_OLD,
                );
                debug_assert!(
                    h.region() < REGION_RESERVED,
                    "region 0b11 is reserved for EnvId::GLOBAL"
                );
                h
            }
            /// A handle into the immutable shared prelude region (no generation).
            #[inline]
            pub fn prelude(index: usize) -> Self {
                debug_assert!(
                    index < (1usize << GEN_SHIFT),
                    "prelude index {} overflows",
                    index
                );
                debug_assert!(
                    PRELUDE < REGION_RESERVED,
                    "region 0b11 is reserved for EnvId::GLOBAL"
                );
                $name((index as u64) | ((PRELUDE as u64) << REGION_SHIFT))
            }
            /// A handle into the runtime's mutable shared code region, in code
            /// **generation 0** (the shorthand for the common single-generation
            /// case). See [`runtime_gen`](Self::runtime_gen) for the
            /// generational RUNTIME collector (ADR-091): `code_gen` selects which
            /// of the `CodeSlabs` this handle addresses.
            #[inline]
            pub fn runtime(index: usize) -> Self {
                Self::runtime_gen(index, 0)
            }
            /// A handle into the runtime shared code region in code generation
            /// `code_gen` (0 or 1). The generation occupies **bit 32** (the low bit
            /// of the `GEN` field, unused by RUNTIME handles otherwise), so it is
            /// preserved by [`canonical`](Self::canonical) for RUNTIME — two handles
            /// at the same index in *different* generations are distinct objects.
            /// It does **not** touch the `AGE` bit, so `is_old()` stays `false` for
            /// RUNTIME (the LOCAL accessors that read `is_old()`/`generation()` are
            /// never reached for a RUNTIME handle — region-guarded in `region_ref!`).
            #[inline]
            pub fn runtime_gen(index: usize, code_gen: usize) -> Self {
                debug_assert!(
                    index < (1usize << GEN_SHIFT),
                    "runtime index {} overflows",
                    index
                );
                debug_assert!(
                    code_gen < RT_GENS,
                    "a RUNTIME generation is 0 to 3, got {code_gen}"
                );
                debug_assert!(
                    RUNTIME < REGION_RESERVED,
                    "region 0b11 is reserved for EnvId::GLOBAL"
                );
                $name(
                    (index as u64)
                        | (((code_gen as u64) & RT_GEN_MASK) << GEN_SHIFT)
                        | ((RUNTIME as u64) << REGION_SHIFT),
                )
            }
            /// Which of the two RUNTIME code generations this handle addresses
            /// (bit 32). Only meaningful when `region() == RUNTIME`; `0` otherwise.
            #[inline]
            pub fn code_gen(self) -> usize {
                ((self.0 >> GEN_SHIFT) & RT_GEN_MASK) as usize
            }
            /// Which region this handle addresses ([`LOCAL`]/[`PRELUDE`]/[`RUNTIME`]).
            #[inline]
            pub fn region(self) -> u8 {
                (self.0 >> REGION_SHIFT) as u8
            }
            /// The slab index, with the region tag and generation masked off.
            #[inline]
            pub fn index(self) -> usize {
                (self.0 & INDEX_MASK) as usize
            }
            /// The generation stamp (the heap epoch this LOCAL handle was minted
            /// in; 0 for PRELUDE/RUNTIME). Checked by the LOCAL accessors.
            #[inline]
            pub fn generation(self) -> u32 {
                ((self.0 >> GEN_SHIFT) & GEN_MASK) as u32
            }
            /// Whether a LOCAL handle addresses the **old (tenured)** generation
            /// ([`AGE_OLD`]). Only meaningful when `region() == LOCAL`; always
            /// `false` for PRELUDE/RUNTIME (their age bit is 0).
            #[inline]
            pub fn is_old(self) -> bool {
                (self.0 >> AGE_SHIFT) & 1 == 1
            }
            /// Region + index with the generation cleared — the identity used for
            /// equality and hashing, so a handle compares equal to itself across
            /// epochs (same object) while the stamp still flags stale *derefs*.
            ///
            /// **Region-aware:** for LOCAL the whole `GEN` epoch is masked (a LOCAL
            /// object keeps its identity across collections). For RUNTIME the low
            /// `GEN` bit is the **code generation** ([`runtime_gen`](Self::runtime_gen)) —
            /// a real object distinction (two live `CodeSlabs`), *not* an epoch
            /// stamp — so it is kept in the identity; only the unused high `GEN`
            /// bits are masked. Without this, a gen-0 and a gen-1 handle at the same
            /// slab index would wrongly compare equal during the migration overlap.
            #[inline]
            fn canonical(self) -> u64 {
                if self.region() == RUNTIME {
                    // Keep region + index + the two generation bits; mask only the
                    // unused high GEN bits (34..) and the AGE bit (always 0 for RUNTIME).
                    self.0 & !(((GEN_MASK >> 2) << (GEN_SHIFT + 2)) | AGE_OLD)
                } else {
                    self.0 & !(GEN_MASK << GEN_SHIFT)
                }
            }
        }
        impl PartialEq for $name {
            #[inline]
            fn eq(&self, other: &Self) -> bool {
                self.canonical() == other.canonical()
            }
        }
        impl Eq for $name {}
        impl ::core::hash::Hash for $name {
            #[inline]
            fn hash<H: ::core::hash::Hasher>(&self, state: &mut H) {
                self.canonical().hash(state);
            }
        }
    };
}
handle!(PairId);
handle!(VecId);
handle!(StrId);
handle!(BigIntId);
handle!(DecimalId);
handle!(RatioId);
handle!(BytesId);
handle!(RopeId);
handle!(ClosureId);
handle!(NativeId);
handle!(MapId);
handle!(EnvId);

/// Which kind of heap object a [`HeapHandle`] addresses: one per handle-carrying `Value`
/// variant. Kinds that share a slab say so in [`slab`](Self::slab).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum HandleKind {
    Pair,
    Vector,
    Range,
    SeqView,
    Map,
    Set,
    Failure,
    Record,
    Opaque,
    Str,
    BigInt,
    Decimal,
    Ratio,
    Bytes,
    Rope,
    Fn,
    Macro,
}

impl HandleKind {
    /// The kind's name, as diagnostics print it.
    pub fn name(self) -> &'static str {
        match self {
            HandleKind::Pair => "pair",
            HandleKind::Vector => "vector",
            HandleKind::Range => "range",
            HandleKind::SeqView => "seq-view",
            HandleKind::Map => "map",
            HandleKind::Set => "set",
            HandleKind::Failure => "failure",
            HandleKind::Record => "record",
            HandleKind::Opaque => "opaque",
            HandleKind::Str => "string",
            HandleKind::BigInt => "bigint",
            HandleKind::Decimal => "decimal",
            HandleKind::Ratio => "ratio",
            HandleKind::Bytes => "bytes",
            HandleKind::Rope => "rope",
            HandleKind::Fn => "fn",
            HandleKind::Macro => "macro",
        }
    }

    /// The slab the object lives in: a range and a seq-view are stored as vectors, a set,
    /// a failure and a record's fields as maps, and a macro as a closure.
    pub fn slab(self) -> HandleKind {
        match self {
            HandleKind::Range | HandleKind::SeqView => HandleKind::Vector,
            HandleKind::Set | HandleKind::Failure | HandleKind::Record | HandleKind::Opaque => {
                HandleKind::Map
            }
            HandleKind::Macro => HandleKind::Fn,
            kind => kind,
        }
    }
}

/// A heap handle with its type erased. Every `handle!` type shares one bit layout, so
/// region, index, epoch and age read the same whatever the kind: the questions the
/// collectors, the rooting gate and the debug checks ask of "any handle" are asked here,
/// once, instead of in a switch over the variants that each copy must keep complete.
#[derive(Clone, Copy, Debug)]
pub struct HeapHandle {
    pub kind: HandleKind,
    raw: u64,
}

impl HeapHandle {
    /// Which region the object lives in ([`LOCAL`]/[`PRELUDE`]/[`RUNTIME`]).
    #[inline]
    pub fn region(self) -> u8 {
        (self.raw >> REGION_SHIFT) as u8
    }
    /// The handle's bits, as its typed id holds them ([`Value::from_handle`]).
    #[inline]
    pub fn raw(self) -> u64 {
        self.raw
    }
    /// The slab index.
    #[inline]
    pub fn index(self) -> usize {
        (self.raw & INDEX_MASK) as usize
    }
    /// The epoch a LOCAL handle was minted in.
    #[inline]
    pub fn generation(self) -> u32 {
        ((self.raw >> GEN_SHIFT) & GEN_MASK) as u32
    }
    /// Whether a LOCAL handle addresses the old (tenured) generation.
    #[inline]
    pub fn is_old(self) -> bool {
        (self.raw >> AGE_SHIFT) & 1 == 1
    }
    /// Which RUNTIME code generation the handle addresses; meaningful only for RUNTIME.
    #[inline]
    pub fn code_gen(self) -> usize {
        ((self.raw >> GEN_SHIFT) & RT_GEN_MASK) as usize
    }
}

impl Value {
    /// The heap handle `self` carries, or `None` for an atom (and for a native, whose
    /// table is never collected).
    #[inline]
    pub fn heap_handle(self) -> Option<HeapHandle> {
        let (kind, raw) = match self {
            Value::Pair(id) => (HandleKind::Pair, id.0),
            Value::Vector(id) => (HandleKind::Vector, id.0),
            Value::Range(id) => (HandleKind::Range, id.0),
            Value::SeqView(id) => (HandleKind::SeqView, id.0),
            Value::Map(id) => (HandleKind::Map, id.0),
            Value::Set(id) => (HandleKind::Set, id.0),
            Value::Failure(id) => (HandleKind::Failure, id.0),
            Value::Record { fields, .. } => (HandleKind::Record, fields.0),
            Value::Opaque { fields, .. } => (HandleKind::Opaque, fields.0),
            Value::Str(id) => (HandleKind::Str, id.0),
            Value::BigInt(id) => (HandleKind::BigInt, id.0),
            Value::Decimal(id) => (HandleKind::Decimal, id.0),
            Value::Ratio(id) => (HandleKind::Ratio, id.0),
            Value::Bytes(id) => (HandleKind::Bytes, id.0),
            Value::Rope(id) => (HandleKind::Rope, id.0),
            Value::Fn(id) => (HandleKind::Fn, id.0),
            Value::Macro(id) => (HandleKind::Macro, id.0),
            // Listed, not `_`: a new variant must say here whether it carries a handle,
            // or every collector and debug check would silently pass over it.
            Value::Nil
            | Value::Bool(_)
            | Value::Int(_)
            | Value::Float(_)
            | Value::Sym(_)
            | Value::Keyword(_)
            | Value::Native(_)
            | Value::Pid { .. }
            | Value::Ref(_)
            | Value::Socket(_)
            | Value::Subprocess(_)
            | Value::Table(_) => return None,
        };
        Some(HeapHandle { kind, raw })
    }

    /// The inverse of [`heap_handle`](Self::heap_handle): the value of `kind` whose handle
    /// bits are `raw`. `record` is the identity of a record, plain or opaque, and unused by
    /// every other kind.
    #[inline]
    pub fn from_handle(kind: HandleKind, record: Symbol, raw: u64) -> Value {
        match kind {
            HandleKind::Pair => Value::Pair(PairId(raw)),
            HandleKind::Vector => Value::Vector(VecId(raw)),
            HandleKind::Range => Value::Range(VecId(raw)),
            HandleKind::SeqView => Value::SeqView(VecId(raw)),
            HandleKind::Map => Value::Map(MapId(raw)),
            HandleKind::Set => Value::Set(MapId(raw)),
            HandleKind::Failure => Value::Failure(MapId(raw)),
            HandleKind::Record => Value::Record {
                id: record,
                fields: MapId(raw),
            },
            HandleKind::Opaque => Value::Opaque {
                id: record,
                fields: MapId(raw),
            },
            HandleKind::Str => Value::Str(StrId(raw)),
            HandleKind::BigInt => Value::BigInt(BigIntId(raw)),
            HandleKind::Decimal => Value::Decimal(DecimalId(raw)),
            HandleKind::Ratio => Value::Ratio(RatioId(raw)),
            HandleKind::Bytes => Value::Bytes(BytesId(raw)),
            HandleKind::Rope => Value::Rope(RopeId(raw)),
            HandleKind::Fn => Value::Fn(ClosureId(raw)),
            HandleKind::Macro => Value::Macro(ClosureId(raw)),
        }
    }
}

impl EnvId {
    /// The runtime's global scope. Not a real frame — a sentinel that the
    /// environment routines special-case to the shared global bindings table
    /// (`RuntimeCode::globals`). A local frame chain bottoms out here, and a
    /// top-level closure captures it symbolically (`Closure.env == None`), so a
    /// shared closure resolves globals against whichever process runs it.
    ///
    /// **Encoding.** `u64::MAX` sets both region bits to `0b11`, an otherwise
    /// undefined region — `LOCAL` / `PRELUDE` / `RUNTIME` are `0b00` / `0b01`
    /// / `0b10`. This is the marker `Heap::env_frame` and the env walkers
    /// short-circuit on (`env == EnvId::GLOBAL`) before touching the region
    /// dispatch; a stray dispatch on a GLOBAL panics with a clear message
    /// (see `Heap::env_frame`), not the `_ => unreachable!()` fall-through.
    /// (`u64::MAX` survives the gen-masked equality — its region+index bits are
    /// all-ones, which no real handle produces.)
    ///
    /// **Not the global scope during a source boot.** The prelude's builder heap keeps its
    /// globals in an ordinary frame (`boot::builder_heap`, `Heap::global`), so a compile-time
    /// lookup `env_get(EnvId::GLOBAL, …)` there misses everything the prelude has defined so
    /// far — silently: ADR-423's template pass found no root names until it asked
    /// `env_get(heap.global(), …)`. Code that runs while the prelude compiles and must see its
    /// definitions asks `heap.global()`. (Aliasing GLOBAL to the frame inside `env_get` was
    /// tried and breaks the source boot: some of the 122 call sites rely on the miss.)
    pub const GLOBAL: EnvId = EnvId(u64::MAX);
}

/// A Brood value. `Copy`: primitives inline, heap objects as handles.
///
/// `#[repr(C, u64)]` is **load-bearing for the JIT** (ADR-101 / `docs/jit-stage1.md` §2):
/// it pins a stable tagged-union layout — a `u64` discriminant at offset 0 (in
/// *declaration order*: `Nil`=0, `Bool`=1, `Int`=2, …; native code reads its low byte)
/// and the payload at offset 8 — so JIT'd code can read a `Value` out of a `Heap::roots`
/// slot, tag-check it, and extract the `i64`/`f64` without a runtime callback. It makes
/// `Value` 24 bytes, which `docs/value-repr.md` measured perf-neutral for the operand stack.
/// The layout is pinned by `value_layout_is_stable_for_the_jit` — treat a change as an ABI
/// break the JIT codegen must follow.
///
/// The discriminant is a whole word, not a `u8`, so a `Value` has **no padding**: under
/// `repr(C, u8)` bytes 1–7 were padding, which LLVM moved as overlapping 4-byte pieces when
/// it took a `Value` apart, and a load that spans two such stores cannot be forwarded from
/// them — every move of a `Value` through a temporary stalled on it (KI-417). It also means
/// all 24 bytes are initialised, so reading a `Value` as three words is sound. Native code
/// writes the tag as a whole word (`iconst(I64, TAG_…)`), never one byte.
#[derive(Clone, Copy, Debug)]
#[repr(C, u64)]
pub enum Value {
    Nil,
    Bool(bool),
    Int(i64),
    /// An arbitrary-precision integer that does **not** fit in `i64` — a heap
    /// leaf handle into the per-process `bigints` slab (mirrors [`Value::Str`]).
    /// The **normalize invariant**: a `BigInt` is *always* strictly outside
    /// `[i64::MIN, i64::MAX]`; any operation that produces one in range returns
    /// a `Value::Int` instead (see `Heap::int_from_bigint`). Consequence: an
    /// `Int` and a `BigInt` are never numerically equal (disjoint ranges).
    /// Transparently an integer to the language — [`tag`] maps it to
    /// [`Tag::Int`], so `int?`/`number?`/`type-of` all treat it as `int`.
    BigInt(BigIntId),
    Float(f64),
    Sym(Symbol),
    Keyword(Symbol),
    Str(StrId),
    /// A text **rope** — the editor's buffer storage (ADR-045). Backed by a
    /// `ropey::Rope` (an `Arc`-shared B-tree); immutable like every Brood value,
    /// so every editing primitive (`rope-insert`/`rope-delete`) returns a *fresh*
    /// rope that structurally shares the unchanged parts. Process-local: a rope
    /// lives in exactly one process's heap and never crosses in a message — its
    /// content moves as a string via `rope->string` (mirrors how a `Pid` is the
    /// handle, not the process). The one heap object kind that wraps a Rust
    /// crate's structure rather than being built from `Value`s.
    Rope(RopeId),
    /// A cons cell. Proper lists are pairs chained to a final `Nil`.
    Pair(PairId),
    Vector(VecId),
    /// A lazy integer range `lo..hi` by `step`, backed by a 3-element
    /// `[lo hi step]` vector (so it rides the `Vector` GC / region / forwarding
    /// machinery for free). It is never materialised: `fold` / `reduce` / `sum`
    /// / `count` iterate it in a counted loop with zero allocation, while every
    /// other op realises it to a list on demand. [`tag`] reports it as a
    /// [`Tag::Pair`] so the type system and `type-of` treat it exactly like the
    /// list it stands in for. Constructed only by `%range`, which returns `Nil`
    /// for an empty range — so a `Range` always has at least one element.
    Range(VecId),
    /// A **lazy seq-view** — the fused, non-materialising result of `map` /
    /// `filter` / `keep` / `remove` (compute-frontier lever 3). Backed by a
    /// 2-element `[source xform]` vector (so it rides the `Vector` GC / region /
    /// forwarding machinery exactly like a [`Range`]): `source` is the underlying
    /// collection and `xform` a transducer composing every pending stage.
    /// `fold` fuses straight over it — `(fold (xform rf) init source)` — so a
    /// `(reduce + 0 (map sq (seq/filter p (range n))))` walks the range once with no
    /// intermediate lists; `seq` (and the prelude `first`/`rest`/`count`/…)
    /// realise it to a list on demand by running the transducer. Like `Range`,
    /// [`tag`] reports it as a [`Tag::Pair`] so the type system treats it as the
    /// list it stands in for. Constructed only by `%seqview`. Realising it needs
    /// the Brood transducer (a closure), so unlike `Range` the kernel cannot
    /// realise it inline — the pure-heap paths (equal/hash/print/message) get a
    /// safe fallback and the prelude realises before they are reached (ADR: lazy
    /// seq-view).
    SeqView(VecId),
    /// An immutable map (`{ }`): key→value associations. Insertion-ordered; keys
    /// compared by structural equality, so any value can be a key. Every
    /// operation (`assoc`/`dissoc`) returns a *fresh* map (ADR-026 immutability).
    Map(MapId),
    /// A closure (`fn`).
    Fn(ClosureId),
    /// A macro — same `Closure` storage, invoked on unevaluated forms.
    Macro(ClosureId),
    /// A builtin implemented in Rust.
    Native(NativeId),
    /// A unique, opaque reference token from `(ref)` — a fresh monotonic id, the
    /// only way to make one. Distinct from `Int` so a reply tagged with a ref can
    /// never be confused with a pid or a user integer. Sent
    /// by value across processes; compared by identity.
    Ref(u64),
    /// A process identifier, carrying **node identity** (`node`, an interned node
    /// name) alongside the process-local id. A *local* pid carries this node's
    /// name; a *remote* pid (received from a peer) carries the peer's. The same
    /// value addresses a process whether it's here or across a node link —
    /// `send` dispatches on `node` (see `crate::dist`). Compared by value.
    Pid {
        node: Symbol,
        id: u64,
    },
    /// A TCP socket — an id into the global socket registry (`crate::host::net`). Like a
    /// `Pid`/`Ref` it is a scalar handle, not a heap object: the GC never traces or
    /// moves it, and it carries a live OS resource. Process-local mechanism (the
    /// owning process drives it via the non-blocking `tcp-*` primitives); **never**
    /// sent across processes. The TLS counterpart reuses this same handle.
    Socket(u64),
    /// A child process — an id into the global subprocess registry
    /// (`crate::host::subprocess`). Like a `Socket` it is a scalar handle, not a heap object:
    /// the GC never traces or moves it, and it carries a live OS resource (a spawned
    /// process plus its stdin pipe and stdout/stderr reader threads). Process-local
    /// mechanism (the owning process drives it via the `proc-*` primitives and
    /// receives its output as mailbox messages); **never** sent across processes.
    Subprocess(u64),
    /// An **in-memory table** (the shared mutable table, ADR-107) — an id into the global table
    /// registry (`crate::core::table`). Like a `Socket`/`Subprocess` it is a scalar handle,
    /// not a heap object: the GC never traces or moves it. **Unlike** them it is
    /// *shared, not process-local* — the handle is sent by value across processes and
    /// every copy indexes the same shared store (the way a `Pid` names one shared
    /// process). The store holds deep clones in `Message` form, so it is genuine
    /// mutable state behind primitives (`table-*`), never a mutable `Value`. Local to
    /// this runtime (the registry is global to the OS process); not node-portable.
    Table(u64),
    /// **Raw bytes** — an immutable byte-clean leaf backed by one
    /// `crate::core::blob::SharedBlob`: a heap
    /// leaf handle into the per-process `bytes` slab holding no `Value` children,
    /// whose bytes are arbitrary (NOT valid UTF-8) and must never flow through the
    /// UTF-8-only string accessors. Shared across processes by Arc refcount;
    /// `promote`/GC copy the Arc byte-clean.
    Bytes(BytesId),
    /// An arbitrary-precision base-10 **decimal** — a heap leaf handle into the
    /// per-process `decimals` slab, mirroring [`Value::BigInt`] exactly (an
    /// immutable leaf holding no `Value` children, backed by `bigdecimal::BigDecimal`
    /// which builds on `num-bigint`). For *exact* base-10 numbers (money, Postgres
    /// `numeric`) that a binary `Float` cannot represent without precision loss.
    /// **Unlike** `BigInt` (which [`tag`] folds into `Tag::Int`), a decimal is its
    /// OWN type: `type-of` is `:decimal`, distinct from `int`/`float`. Numerically
    /// equal decimals (`1.5M` / `1.50M`) compare and hash equal (normalized).
    /// Added at the END of the enum to preserve the JIT's pinned discriminant order.
    Decimal(DecimalId),
    /// An immutable **set** (`#{ }`): a collection of distinct elements, compared
    /// by structural equality. Backed by the same CHAMP trie as [`Value::Map`] — a
    /// set *is* a map whose values are all `true`, so element membership/insertion
    /// reuse the map machinery verbatim — but it is its OWN kind: `set?` is true,
    /// `map?` is false, `type-of` is `:set`, it prints `#{…}`, and a set never
    /// compares equal to a map (ADR-060; the library `(require 'set)` predates this
    /// and is now sugar over the kernel type). Every op returns a *fresh* set
    /// (ADR-026 immutability). Added at the END, after `Decimal`, to preserve the
    /// JIT's pinned discriminant order.
    Set(MapId),
    /// An exact **rational** number (`1/2`) — a heap leaf handle into the per-process
    /// `ratios` slab, mirroring [`Value::Decimal`] (an immutable leaf holding no
    /// `Value` children, backed by `num_rational::BigRational` = `Ratio<BigInt>`,
    /// always kept reduced with a positive denominator). Its OWN type: `type-of` is
    /// `:ratio`, distinct from `int`/`float`/`decimal`. `/` on two integers that do
    /// not divide evenly yields a ratio (exact), not a float — reach for `->float`
    /// for an inexact value. A ratio whose denominator is 1 is demoted to an `Int`
    /// on construction, so a `Ratio` never numerically equals an integer. Added at
    /// the END to preserve the JIT's pinned discriminant order.
    Ratio(RatioId),
    /// A **known failure** — the value a function returns when it cannot interpret
    /// its input (`(string/->number "abc")`), as distinct from raising. Backed by the
    /// same CHAMP trie as [`Value::Map`] (so it rides the map GC / region / forwarding
    /// machinery verbatim, the way [`Value::Set`] does) and always carries at least
    /// `:message`; `:kind` and any producer-supplied fields ride alongside.
    ///
    /// Two properties make it a kind rather than a convention. It is **not `nil`**, so
    /// "no value" and "could not produce one" stop sharing a signal — `nil` goes back
    /// to meaning absence. And it is **falsy** (see `eval::truthy`), so it short-circuits
    /// `if`/`when`/`or`/`and` exactly where a `nil` failure used to, while carrying why.
    ///
    /// This is the *return* channel; raising stays the bug/unexpected channel. The two
    /// cannot be confused because they do not travel the same way, which is why no
    /// error-kind split is needed to tell them apart. Added at the END to preserve the
    /// JIT's pinned discriminant order.
    Failure(MapId),
    /// A **record** (ADR-542): a `defrecord` value. Its nominal identity `id` (the
    /// `:module/name` id, interned) lives in the value; its fields are an ordinary CHAMP
    /// map (so the field map rides the map GC / region / forwarding machinery verbatim,
    /// the way [`Value::Set`] and [`Value::Failure`] do). Nothing that operates on a map
    /// can see or write the identity, so a record cannot be forged from a map, nor turn
    /// into one by accident. `type-of` is `:record`; `map?` is false. Added at the END
    /// to preserve the JIT's pinned discriminant order.
    Record {
        id: Symbol,
        fields: MapId,
    },
    /// An **opaque** record (`(defrecord … :opaque)`, ADR-1026): what [`Value::Record`]
    /// holds, as a kind of its own so that nothing which reads fields knows it. Only
    /// `%opaque-open` answers its fields. At the END, as `Record` was.
    Opaque {
        id: Symbol,
        fields: MapId,
    },
}

/// The highest valid [`Value`] discriminant — currently [`Value::Opaque`], the last
/// variant (new kinds are appended at the END to preserve the JIT's pinned order).
///
/// `eval::compile::dispatch::dbg_check_args` reads this to tell a real value from
/// corrupt memory: a tag above it is non-`Value` bytes, which under debug-assertions
/// aborts with the frame that carried it.
///
/// **Keeping it here, beside the enum, is the whole point**: a literal at the check site
/// goes stale when a variant is appended, and every legitimate value of the new kind then
/// trips the corruption panic. [`max_value_discriminant_is_the_last_variant`] does not
/// compile if a variant is appended without updating this.
///
/// Gated to match its consumers: the only non-test reader is `dbg_check_args`, which is
/// `#[cfg(debug_assertions)]`, so a plain `--release` build (what `make install` does)
/// has no user for it and warns dead-code. `cargo clippy --all-targets` does NOT catch
/// that — the test target keeps it live — so the warning only ever appeared in a real
/// install build.
#[cfg(any(debug_assertions, test))]
pub(crate) const MAX_VALUE_DISCRIMINANT: u8 = 28;

/// The **unpacked** view of a [`Value`] — the form you `match` against.
///
/// Today this is a zero-cost alias for [`Value`] (which *is* the 24-byte enum),
/// so `ValueRef::Int` *is* `Value::Int` and matching through it is identical and
/// perf-flat (Stage 0, `docs/value-representation.md` §8). In a later stage
/// `Value` becomes a tagged `struct Value(u64)` and `ValueRef` becomes a distinct
/// enum — the *decoded* view — while every call site already matches through
/// `value.unpack()`, so only [`Value::unpack`] (the decode point) changes.
pub type ValueRef = Value;

/// Stage-0 accessor layer (`docs/value-representation.md` §8). Every call site
/// goes through these — `unpack()` for matching, the lowercase constructors to
/// build, the `as_*` accessors for hot reads — so a later stage can swap the
/// representation (24-byte enum → 8-byte tagged word) entirely behind this layer
/// without touching the call sites. Today every method is a no-op / direct
/// variant construct, so the abstraction compiles to the same code (perf-flat).
impl Value {
    /// The same heap object as `other`: the same kind of handle with the same id. Always
    /// `false` for a value that is not on a heap (`nil`, a boolean, number, symbol,
    /// keyword, pid, …) — it has no identity apart from its value.
    pub fn same_heap_object(self, other: Value) -> bool {
        use Value as V;
        match (self, other) {
            (V::BigInt(a), V::BigInt(b)) => a.0 == b.0,
            (V::Str(a), V::Str(b)) => a.0 == b.0,
            (V::Rope(a), V::Rope(b)) => a.0 == b.0,
            (V::Pair(a), V::Pair(b)) => a.0 == b.0,
            (V::Vector(a), V::Vector(b))
            | (V::Range(a), V::Range(b))
            | (V::SeqView(a), V::SeqView(b)) => a.0 == b.0,
            (V::Map(a), V::Map(b)) | (V::Set(a), V::Set(b)) | (V::Failure(a), V::Failure(b)) => {
                a.0 == b.0
            }
            (V::Record { id: x, fields: a }, V::Record { id: y, fields: b })
            | (V::Opaque { id: x, fields: a }, V::Opaque { id: y, fields: b }) => {
                x == y && a.0 == b.0
            }
            (V::Fn(a), V::Fn(b)) | (V::Macro(a), V::Macro(b)) => a.0 == b.0,
            (V::Bytes(a), V::Bytes(b)) => a.0 == b.0,
            (V::Decimal(a), V::Decimal(b)) => a.0 == b.0,
            (V::Ratio(a), V::Ratio(b)) => a.0 == b.0,
            _ => false,
        }
    }

    /// Decode this `Value` into its [`ValueRef`] (unpacked) view for matching.
    /// A no-op copy today (`Value` is `Copy` and `ValueRef` *is* `Value`); the
    /// decode point a later stage hooks.
    #[inline]
    pub fn unpack(self) -> ValueRef {
        self
    }

    // ----- constructors (one per variant; lowercase so they don't collide with
    // the `Int`/`Float`/… variants) -----

    #[inline]
    pub fn nil() -> Value {
        Value::Nil
    }
    #[inline]
    pub fn boolean(b: bool) -> Value {
        Value::Bool(b)
    }
    #[inline]
    pub fn int(i: i64) -> Value {
        Value::Int(i)
    }
    #[inline]
    pub fn bigint(id: BigIntId) -> Value {
        Value::BigInt(id)
    }
    #[inline]
    pub fn float(f: f64) -> Value {
        Value::Float(f)
    }
    #[inline]
    pub fn symbol(s: Symbol) -> Value {
        Value::Sym(s)
    }
    #[inline]
    pub fn keyword(s: Symbol) -> Value {
        Value::Keyword(s)
    }
    #[inline]
    pub fn str_(id: StrId) -> Value {
        Value::Str(id)
    }
    #[inline]
    pub fn rope(id: RopeId) -> Value {
        Value::Rope(id)
    }
    #[inline]
    pub fn pair(id: PairId) -> Value {
        Value::Pair(id)
    }
    #[inline]
    pub fn vector(id: VecId) -> Value {
        Value::Vector(id)
    }
    #[inline]
    pub fn range(id: VecId) -> Value {
        Value::Range(id)
    }
    #[inline]
    pub fn seqview(id: VecId) -> Value {
        Value::SeqView(id)
    }
    #[inline]
    pub fn map(id: MapId) -> Value {
        Value::Map(id)
    }
    /// Wrap a CHAMP node id as a **set** (`#{…}`) — the same backing store as a
    /// map, tagged as its own kind. The elements are the map's keys; the values are
    /// all `true` by construction (see `Heap::set_from_elems`).
    #[inline]
    pub fn set(id: MapId) -> Value {
        Value::Set(id)
    }
    /// A map's entries as another kind over the same backing store (a failure, a record, an
    /// opaque value). Any other value is itself.
    pub(crate) fn with_fields_as(self, wrap: impl FnOnce(MapId) -> Value) -> Value {
        match self {
            Value::Map(id) => wrap(id),
            other => other,
        }
    }

    /// Wrap a CHAMP node id as a **failure** — the same backing store as a map,
    /// tagged as its own kind. The fields are the map's entries (always at least
    /// `:message`). See [`Value::Failure`].
    #[inline]
    pub fn failure(id: MapId) -> Value {
        Value::Failure(id)
    }
    /// A **record** of identity `id` over the CHAMP field map `fields`. See
    /// [`Value::Record`].
    #[inline]
    pub fn record(id: Symbol, fields: MapId) -> Value {
        Value::Record { id, fields }
    }
    /// An **opaque** record of identity `id`. See [`Value::Opaque`].
    #[inline]
    pub fn opaque(id: Symbol, fields: MapId) -> Value {
        Value::Opaque { id, fields }
    }
    #[inline]
    pub fn func(id: ClosureId) -> Value {
        Value::Fn(id)
    }
    #[inline]
    pub fn macro_(id: ClosureId) -> Value {
        Value::Macro(id)
    }
    #[inline]
    pub fn native(id: NativeId) -> Value {
        Value::Native(id)
    }
    #[inline]
    pub fn ref_(id: u64) -> Value {
        Value::Ref(id)
    }
    #[inline]
    pub fn pid(node: Symbol, id: u64) -> Value {
        Value::Pid { node, id }
    }
    #[inline]
    pub fn socket(id: u64) -> Value {
        Value::Socket(id)
    }
    #[inline]
    pub fn subprocess(id: u64) -> Value {
        Value::Subprocess(id)
    }
    #[inline]
    pub fn table(id: u64) -> Value {
        Value::Table(id)
    }
    #[inline]
    pub fn bytes(id: BytesId) -> Value {
        Value::Bytes(id)
    }
    #[inline]
    pub fn decimal(id: DecimalId) -> Value {
        Value::Decimal(id)
    }
    pub fn ratio(id: RatioId) -> Value {
        Value::Ratio(id)
    }

    // ----- hot accessors (for the `if let Value::X(..) = v` shape) -----

    /// This value's runtime [`Tag`] (its discriminant, with `BigInt`→`Int` and
    /// `Range`/`SeqView`→`Pair` folded as the type system sees them).
    #[inline]
    pub fn tag(self) -> Tag {
        tag(self)
    }
    /// The `i64` if this is a (machine-word) `Int`. A `BigInt` is deliberately
    /// **not** returned here — it's out of `i64` range by the normalize invariant.
    #[inline]
    pub fn as_int(self) -> Option<i64> {
        match self {
            Value::Int(i) => Some(i),
            _ => None,
        }
    }
    /// The `f64` if this is a `Float`.
    #[inline]
    pub fn as_f64(self) -> Option<f64> {
        match self {
            Value::Float(f) => Some(f),
            _ => None,
        }
    }
    /// The [`PairId`] if this is a `Pair` (not a `Range`/`SeqView`).
    #[inline]
    pub fn as_pair(self) -> Option<PairId> {
        match self {
            Value::Pair(p) => Some(p),
            _ => None,
        }
    }
}

/// The runtime type tags — the discriminant of [`Value`] made first-class, so it
/// can be named (`type-of`), reported in self-identifying type errors, and used
/// as the base of the (future, advisory) inference lattice. This *is* Brood's
/// entire type universe; the language has no other types. Names mirror the
/// `int?`/`string?`/… predicates (`Sym` → `symbol`, `Str` → `string`).
///
/// `#[repr(u8)]` is load-bearing: `Tag as u8` is the bit position of this tag in
/// a [`crate::types::Ty`] set, so the *declaration order is the lattice bit
/// order*. Adding a variant just extends the universe; reordering renumbers the
/// bits (harmless — `Ty` values aren't persisted — but keep `types::ALL_TAGS` in
/// the same order, which a test checks).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Tag {
    Nil,
    Bool,
    Int,
    Float,
    Sym,
    Keyword,
    Str,
    Pair,
    Vector,
    Fn,
    Macro,
    Native,
    Map,
    Ref,
    Pid,
    Rope,
    Socket,
    Subprocess,
    Table,
    Bytes,
    Decimal,
    Set,
    Ratio,
    Failure,
    Record,
    Opaque,
}

impl Tag {
    /// The canonical name — the `type-of` keyword spelling and the word used in
    /// type-error messages.
    pub fn name(self) -> &'static str {
        match self {
            Tag::Nil => "nil",
            Tag::Bool => "bool",
            Tag::Int => "int",
            Tag::Float => "float",
            Tag::Sym => "symbol",
            Tag::Keyword => "keyword",
            Tag::Str => "string",
            Tag::Pair => "pair",
            Tag::Vector => "vector",
            Tag::Fn => "fn",
            Tag::Macro => "macro",
            Tag::Native => "native",
            Tag::Map => "map",
            Tag::Ref => "ref",
            Tag::Pid => "pid",
            Tag::Rope => "rope",
            Tag::Socket => "socket",
            Tag::Subprocess => "subprocess",
            Tag::Table => "table",
            Tag::Bytes => "bytes",
            Tag::Decimal => "decimal",
            Tag::Set => "set",
            Tag::Ratio => "ratio",
            Tag::Failure => "failure",
            Tag::Record => "record",
            Tag::Opaque => "opaque",
        }
    }

    /// The `type-of` keyword *id* for this tag, interned **once** and cached.
    /// `type-of` (and the seq predicates built on it — `pair?`/`empty?`/… hit it
    /// per element) must not re-intern the tag name on every call, which would dominate
    /// `intern` on map/list-heavy code. Indexed by the `#[repr(u8)]` discriminant.
    pub fn keyword(self) -> Symbol {
        static KW: LazyLock<[Symbol; Tag::ALL.len()]> = LazyLock::new(|| {
            let mut out = [0u32; Tag::ALL.len()];
            for t in Tag::ALL {
                out[t as usize] = intern(t.name());
            }
            out
        });
        KW[self as usize]
    }

    /// Every tag, in discriminant order — the one list; the type lattice's atoms
    /// (`types::ALL_TAGS`) and the keyword cache above both read it. The check below
    /// pins each entry to its own discriminant, so a reorder or a gap fails to compile;
    /// a tag appended after `Opaque` must extend this list and move that check's end.
    pub const ALL: [Tag; 26] = [
        Tag::Nil,
        Tag::Bool,
        Tag::Int,
        Tag::Float,
        Tag::Sym,
        Tag::Keyword,
        Tag::Str,
        Tag::Pair,
        Tag::Vector,
        Tag::Fn,
        Tag::Macro,
        Tag::Native,
        Tag::Map,
        Tag::Ref,
        Tag::Pid,
        Tag::Rope,
        Tag::Socket,
        Tag::Subprocess,
        Tag::Table,
        Tag::Bytes,
        Tag::Decimal,
        Tag::Set,
        Tag::Ratio,
        Tag::Failure,
        Tag::Record,
        Tag::Opaque,
    ];
}

const _: () = {
    let mut i = 0;
    while i < Tag::ALL.len() {
        assert!(
            Tag::ALL[i] as usize == i,
            "Tag::ALL out of discriminant order"
        );
        i += 1;
    }
    assert!(
        Tag::Opaque as usize + 1 == Tag::ALL.len(),
        "Tag::ALL must end at the last tag"
    );
};

/// Re-wrap a forwarded/promoted CHAMP `id` in the same kind `original` had, so a
/// storage walk that moved the trie preserves map-vs-set-vs-failure-vs-record identity
/// (a record keeps its id). [`Value::Map`], [`Value::Set`], [`Value::Failure`] and a
/// [`Value::Record`]'s fields share one storage representation, so every storage-level
/// walk matches all four in one arm.
#[inline]
pub fn champ_rewrap(original: Value, id: MapId) -> Value {
    match original {
        Value::Set(_) => Value::set(id),
        Value::Failure(_) => Value::failure(id),
        Value::Record { id: rid, .. } => Value::record(rid, id),
        Value::Opaque { id: rid, .. } => Value::opaque(rid, id),
        _ => Value::map(id),
    }
}

/// The runtime [`Tag`] of `v` — the canonical discriminant of [`Value`]. The one
/// place the value-to-tag mapping lives.
pub fn tag(v: Value) -> Tag {
    match v {
        Value::Nil => Tag::Nil,
        Value::Bool(_) => Tag::Bool,
        Value::Int(_) => Tag::Int,
        // A BigInt is transparently an integer — no lattice change (ADR bignums).
        Value::BigInt(_) => Tag::Int,
        Value::Float(_) => Tag::Float,
        Value::Sym(_) => Tag::Sym,
        Value::Keyword(_) => Tag::Keyword,
        Value::Str(_) => Tag::Str,
        Value::Pair(_) => Tag::Pair,
        // A range stands in for the list it would materialise to — report it as a
        // pair so `type-of`, the type lattice, and every `pair?`/list check treat
        // it identically. (The fold-family fast path matches `Value::Range`
        // directly in Rust, not via this tag.)
        Value::Range(_) => Tag::Pair,
        // A lazy seq-view stands in for the list it realises to — report it as a
        // pair, exactly like a range (the `fold` fast path matches
        // `Value::SeqView` directly in Brood via `seqview?`, not via this tag).
        Value::SeqView(_) => Tag::Pair,
        Value::Vector(_) => Tag::Vector,
        Value::Fn(_) => Tag::Fn,
        Value::Macro(_) => Tag::Macro,
        Value::Native(_) => Tag::Native,
        Value::Map(_) => Tag::Map,
        Value::Ref(_) => Tag::Ref,
        Value::Pid { .. } => Tag::Pid,
        Value::Rope(_) => Tag::Rope,
        Value::Socket(_) => Tag::Socket,
        Value::Subprocess(_) => Tag::Subprocess,
        Value::Table(_) => Tag::Table,
        Value::Bytes(_) => Tag::Bytes,
        // A decimal is its OWN type — distinct from int/float (unlike BigInt).
        Value::Decimal(_) => Tag::Decimal,
        // A set is its OWN type — distinct from map (unlike a range/pair alias).
        Value::Set(_) => Tag::Set,
        Value::Failure(_) => Tag::Failure,
        Value::Record { .. } => Tag::Record,
        Value::Opaque { .. } => Tag::Opaque,
        // A ratio is its OWN exact type — distinct from int/float/decimal.
        Value::Ratio(_) => Tag::Ratio,
    }
}

/// One arity-clause of a [`Closure`]: a parameter list plus the body run when the
/// call's argument count selects this arm. A single-arity `fn`/`defn` has exactly
/// one arm; a **multi-arity** one (e.g. `(fn (() 0) ((a) a) ((a b) (%add a b))
/// ((a b & more) …))`) has one arm per clause, dispatched by argument count in
/// `bind_params` (Clojure-style — each fixed arm binds its params *directly*, no
/// rest-list, so the common small-arity call is cheap). Only *arity* clauses —
/// plain symbol params plus optional `&optional`/`&` rest — become arms; clauses
/// with literal/destructuring *patterns* (e.g. `((3 _) …)`) are lowered to the
/// `%match` engine instead (see `eval::macros::lower_fn`).
#[derive(Clone, Default)]
pub struct ClosureArm {
    pub params: Vec<Symbol>,
    pub optionals: Vec<(Symbol, Value)>,
    pub rest: Option<Symbol>,
    pub body: Vec<Value>,
    /// Precomputed thin-wrapper analysis (perf). `Some` when this arm is a pure
    /// pass-through — no `&optional`/`&` rest and a single body form
    /// `(head p_i p_j …)` whose arguments are all the arm's own parameters used
    /// directly — so a call can redirect straight to `head` on the already-bound
    /// `argv`, skipping the scope alloc + param bind + body walk. Computed once at
    /// closure-allocation time (`Heap::alloc_closure`) and carried verbatim across
    /// promote/freeze/message copies, since it's a pure function of the immutable
    /// arm. `None` for any arm that isn't a redirectable wrapper. This is what
    /// keeps the prelude operator wrappers (`(+ a b)` → `(%add a b)`) cheap without
    /// re-deriving the forwarding map on every call (see `eval::passthrough_arm`).
    pub passthrough: Option<Passthrough>,
}

/// A resolved thin-wrapper redirect for a [`ClosureArm`] — see
/// [`ClosureArm::passthrough`]. `head` is the inner call's head (always a
/// `Value::Sym`, so it is region-independent and copies verbatim across
/// promote/freeze/message); `map[k]` is the `argv` index that the inner call's
/// `k`th argument forwards.
#[derive(Clone)]
pub struct Passthrough {
    pub head: Value,
    pub map: SmallVec<[usize; 4]>,
}

impl ClosureArm {
    /// This arm's parameter list as its source spells it — `(coll f)`, `(n &optional m)`,
    /// `(x & more)` — each name through [`source_symbol`], so a macro-written function
    /// whose params hygiene renamed reads as written. Every place a person sees a
    /// parameter list (an arglist, an arity error, the checker's arity warning) reads it here.
    pub fn source_params(&self) -> Vec<Symbol> {
        let mut out: Vec<Symbol> = self.params.iter().map(|&p| source_symbol(p)).collect();
        if !self.optionals.is_empty() {
            out.push(intern("&optional"));
            out.extend(self.optionals.iter().map(|&(p, _)| source_symbol(p)));
        }
        if let Some(rest) = self.rest {
            out.push(intern("&"));
            out.push(source_symbol(rest));
        }
        out
    }
    /// [`source_params`](Self::source_params) as one line: `coll f`, `x & more`.
    pub fn source_param_text(&self) -> String {
        let names: Vec<&str> = self
            .source_params()
            .into_iter()
            .map(symbol_name_ref)
            .collect();
        names.join(" ")
    }
    /// Smallest argument count this arm accepts.
    pub fn min_arity(&self) -> usize {
        self.params.len()
    }
    /// Largest argument count this arm accepts (`None` = unbounded, has `&` rest).
    pub fn max_arity(&self) -> Option<usize> {
        if self.rest.is_some() {
            None
        } else {
            Some(self.params.len() + self.optionals.len())
        }
    }
    /// Does this arm accept a call of `argc` arguments?
    pub fn accepts(&self, argc: usize) -> bool {
        self.shape().accepts(argc)
    }
    /// The arity shape [`select_arm_by`] ranks this arm by.
    pub(crate) fn shape(&self) -> ArmShape {
        ArmShape {
            required: self.params.len(),
            optional: self.optionals.len(),
            rest: self.rest.is_some(),
        }
    }
}

/// An arm's arity: what [`select_arm_by`] needs to decide whether it accepts a call and
/// how specific it is.
#[derive(Clone, Copy)]
pub(crate) struct ArmShape {
    pub required: usize,
    pub optional: usize,
    pub rest: bool,
}

impl ArmShape {
    pub(crate) fn accepts(self, argc: usize) -> bool {
        argc >= self.required && (self.rest || argc <= self.required + self.optional)
    }
}

/// The arm a call of `argc` arguments runs, or `None` (an arity error). The ONE rule the
/// tree-walker ([`Closure::select_arm`]) and the VM (`CompiledClosure::arm_for`) both
/// apply, each over its own arm type, so the tiers cannot run different arms of one
/// function.
///
/// The FIRST arm, in clause order, that accepts `argc` (ADR-619) — the rule pattern clauses
/// have always had, so one `fn` has one dispatch rule whatever its heads. A clause an
/// earlier one shadows is refused when the `fn` is built
/// (`eval::macros::shadowed_clause_error`), so order never silently decides between two
/// arms that both take every call of a count.
pub(crate) fn select_arm_by<T>(
    arms: &[T],
    argc: usize,
    shape: impl Fn(&T) -> ArmShape,
) -> Option<&T> {
    // Fast path: a single-arity function — the overwhelming majority, one select per call.
    if let [only] = arms {
        return shape(only).accepts(argc).then_some(only);
    }
    arms.iter().find(|arm| shape(arm).accepts(argc))
}

/// A user-defined function. Captures its defining environment (an [`EnvId`]) for
/// lexical scoping.
#[derive(Clone, Default)]
pub struct Closure {
    pub name: Option<Symbol>,
    /// Arity clauses, dispatched by argument count (always ≥ 1). A single-arity
    /// function has one arm; see [`ClosureArm`].
    ///
    /// **Shared behind an `Arc`** so building a closure from a parsed
    /// [`ClosureTemplate`] (`eval::build_closure`) is a refcount bump, not a deep
    /// clone of the arm `Vec` — every closure created in a loop (a `receive`
    /// matcher, a per-frame callback) reuses one immutable arms allocation. The GC
    /// rewrites arm handles in place through `Arc::get_mut` (unique) / `Arc::make_mut`
    /// (shared, only on the rare RUNTIME compaction); a *shared* arms only ever holds
    /// RUNTIME handles (it comes solely from the RUNTIME-keyed template cache), which
    /// a minor collection never relocates — so the frequent minor-flush path skips a
    /// shared arms entirely. See `eval::make_closure_cached` and the flush/compaction
    /// sites in `heap.rs`.
    pub arms: Arc<[ClosureArm]>,
    /// The docstring: a leading string literal in the `fn`/`defn` body, when
    /// more body follows it (a lone string is the return value, not docs — the
    /// CL/Elisp rule). Read by `(doc f)`; powers hover / signature help. See
    /// ADR-025 / `docs/lsp.md`.
    pub doc: Option<String>,
    /// The captured lexical environment. `None` means the **global** env —
    /// resolved per-process at call time, so a (shared) top-level closure works
    /// in any process. `Some(id)` is a specific local enclosing scope.
    pub env: Option<EnvId>,
    /// The module whose SOURCE this closure's code was written in (ADR-383) — the
    /// contract boundary: a call from this code to a contracted function of the same
    /// module reads the uncontracted binding. Inherited from the compiled arm that
    /// built it (a nested `(fn …)`, a named loop, a callback) and from a module's
    /// top-level forms while the module loads; `None` when the origin is unknown, in
    /// which case a `def`'d closure's own qualified name stands in at compile time and
    /// an anonymous one is contracted like a stranger's — more checking, never less.
    /// Carried verbatim across promote/freeze/message/image copies: a symbol, so it is
    /// region-independent.
    pub module: Option<Symbol>,
    /// A move-stable token for HASHING this closure (see [`fresh_closure_identity`]).
    /// `=` on functions is handle identity, and a handle is not stable: a collection
    /// moves the cell (new slab index, epoch, age bit), and so do `promote`, the
    /// prelude freeze and the shared-code collector. Every one of them rewrites the
    /// handles that point at the cell consistently, so `=` survives a move — but a
    /// map's trie is laid out by the hash its keys had when inserted and is copied,
    /// not re-hashed, so a hash of the handle bits lost a function key at the first
    /// collection. Assigned where a closure is CREATED and copied verbatim wherever
    /// one is MOVED; equal handles are one cell, so they always agree on it. A
    /// `clone` with altered fields (a contract shim) keeps it — a collision between
    /// two unequal closures only costs a bucket, never a wrong answer.
    pub identity: u64,
}

/// Each thread draws closure identities from its own block of 2^32, so creating a
/// closure costs a thread-local increment rather than a contended atomic. Uniqueness
/// is a matter of distribution only — [`Closure::identity`] feeds a hash, and two
/// closures sharing one are told apart by `=`.
static CLOSURE_IDENTITY_BLOCKS: AtomicU64 = AtomicU64::new(1);

/// A fresh [`Closure::identity`] for a closure being created (not moved).
pub fn fresh_closure_identity() -> u64 {
    thread_local! {
        static NEXT_CLOSURE_IDENTITY: std::cell::Cell<u64> = std::cell::Cell::new(
            CLOSURE_IDENTITY_BLOCKS.fetch_add(1, Ordering::Relaxed) << 32,
        );
    }
    NEXT_CLOSURE_IDENTITY.with(|next| {
        let identity = next.get();
        next.set(identity.wrapping_add(1));
        identity
    })
}

impl Closure {
    /// Build a single-arity closure (the common case) from a flat param spec.
    pub fn single(
        name: Option<Symbol>,
        params: Vec<Symbol>,
        optionals: Vec<(Symbol, Value)>,
        rest: Option<Symbol>,
        body: Vec<Value>,
        doc: Option<String>,
        env: Option<EnvId>,
    ) -> Self {
        Closure {
            name,
            arms: Arc::from([ClosureArm {
                params,
                optionals,
                rest,
                body,
                // Filled by `Heap::alloc_closure` once the closure is interned.
                passthrough: None,
            }]),
            doc,
            env,
            module: None,
            identity: fresh_closure_identity(),
        }
    }

    /// The arm to run for a call of `argc` arguments, by [`select_arm_by`]'s rule.
    /// `None` if no arm accepts `argc` (an arity error).
    pub fn select_arm(&self, argc: usize) -> Option<&ClosureArm> {
        select_arm_by(&self.arms, argc, ClosureArm::shape)
    }
}

/// The parse-once result of a `(fn …)` literal: everything about a closure that
/// is a pure function of its (immutable) AST — the arity arms and the docstring —
/// with each arm's [`Passthrough`] already analysed. Only the captured environment
/// varies between instantiations, so this is cached per `MakeClosure` site and
/// cloned to build each closure, sparing the per-creation re-parse of the param
/// lists and the RUNTIME-AST walk (`parse_params`/`list_to_vec`). Keyed and
/// invalidated exactly like [`crate::core::heap::Heap::code_gen_ref`]'s cache —
/// a bump of the RUNTIME `gen_version` (the only event that moves the AST handles
/// the arms hold) drops it. See `eval::make_closure_cached`.
pub struct ClosureTemplate {
    /// Shared arms, so `build_closure` hands each instance an `Arc::clone` of this
    /// exact allocation (the whole point of the cache) rather than a fresh copy.
    pub arms: Arc<[ClosureArm]>,
    pub doc: Option<String>,
}

/// Signature of a builtin: already-evaluated args, the call-site environment,
/// and the heap (to read/allocate values and call back into `eval`).
pub type NativeFnPtr = fn(&[Value], EnvId, &mut Heap) -> LispResult;

/// How many arguments a primitive accepts — declared once per builtin, the single
/// source of truth for the arity check the evaluator runs before every native
/// call. (Closures derive theirs from their parameter list instead.) `max: None`
/// is variadic.
#[derive(Clone, Copy, Debug)]
pub struct Arity {
    pub min: usize,
    pub max: Option<usize>,
}

impl Arity {
    /// Exactly `n` arguments.
    pub const fn exact(n: usize) -> Self {
        Arity {
            min: n,
            max: Some(n),
        }
    }
    /// `n` or more (variadic tail).
    pub const fn at_least(n: usize) -> Self {
        Arity { min: n, max: None }
    }
    /// Between `min` and `max` inclusive (e.g. an optional trailing arg).
    pub const fn range(min: usize, max: usize) -> Self {
        Arity {
            min,
            max: Some(max),
        }
    }
    /// Any number of arguments.
    pub const fn any() -> Self {
        Arity { min: 0, max: None }
    }
    /// Does this arity admit a call with `n` arguments?
    pub fn accepts(self, n: usize) -> bool {
        n >= self.min && self.max.is_none_or(|m| n <= m)
    }
}

pub struct NativeFn {
    pub name: String,
    pub arity: Arity,
    pub func: NativeFnPtr,
    /// Parameter names for hover / signature help (e.g. `["a", "b"]`, or
    /// `["&", "xs"]` for a variadic tail) — the builtin analogue of a closure's
    /// params, so `arglist` and the LSP treat primitives and Brood functions
    /// uniformly. Empty when undocumented.
    pub params: &'static [&'static str],
    /// One-line docstring shown on hover / by `(doc 'name)`. Empty when
    /// undocumented. Primitives can't carry a `defn` leading-string docstring
    /// (they're Rust), so this is their equivalent; sourced from the
    /// `PRIMITIVE_DOCS` table in `builtins.rs` (mirrors `docs/primitives.md`).
    pub doc: &'static str,
    /// The primitive's type signature — what the advisory checker reads to flag
    /// provably-wrong calls. **Required:** the compatibility-contract point #6
    /// (every primitive declares its type) is enforced *here* — there is no
    /// way to construct a `NativeFn` without one. A primitive whose args/result
    /// aren't usefully typed uses `Sig::any()`, the explicit "no useful info"
    /// signature (which still satisfies the contract). See `types.rs` and
    /// `types/check.rs`.
    pub sig: crate::types::Sig,
    /// Is this the `apply` builtin? Set once, from the name, when the primitive is
    /// registered: both dispatchers unfold `(apply f … xs)` inline instead of calling
    /// it, and asking per call compared the name as a string on every native callee.
    pub is_apply: bool,
    /// Is this `proc/interruptible`? The bytecode driver runs a call of it over a VM thunk
    /// as an interrupt region on its own frame stack (ADR-491) instead of calling it.
    pub is_interruptible: bool,
}

// ----- handle-free constructors (interned; no heap needed) -----

pub fn sym(name: &str) -> Value {
    Value::Sym(intern(name))
}

pub fn kw(name: &str) -> Value {
    Value::Keyword(intern(name))
}

// Process-wide so the uniqueness guarantee below holds across scheduler threads:
// a green process expanding macros on a worker thread must not mint the same name
// as the root thread. (A `thread_local` counter would reset per worker and clash.)
static GENSYM_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A fresh, interned symbol `<prefix>__<n>` for hygiene-by-convention. Shared by
/// the `gensym` builtin and the compile pass (so a macro-time temporary and a
/// pattern-lowering temporary can never collide), across all threads.
pub fn gensym(prefix: &str) -> Value {
    let n = GENSYM_COUNTER.fetch_add(1, Ordering::Relaxed);
    sym(&format!("{}__{}", prefix, n))
}

/// Was this symbol minted by [`gensym`] — i.e. is it `<prefix>__<digits>`?
///
/// A gensym is invisible to the author by construction: nothing anyone wrote refers to
/// it, so a diagnostic naming one is never actionable. The type checker uses this to
/// decline inferring anything about a macro's generated temporaries — the linear-map
/// rewrite defines one to hold a fold's result, and typing it made the checker flag a
/// branch of the rewrite's own wrapper that cannot run with that value.
pub fn is_gensym(sym: Symbol) -> bool {
    let name = symbol_name(sym);
    match name.rsplit_once("__") {
        Some((prefix, digits)) => {
            !prefix.is_empty() && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        }
        None => false,
    }
}

/// The name a person wrote for `sym`: a gensym's prefix (`coll__60` → `coll`), else `sym`.
///
/// A macro template's binders are renamed to gensyms so they cannot capture the caller's
/// code (ADR-500), and an `x#` or `(gensym "x")` is one too — but nobody wrote the `__60`, and
/// a parameter list that shows it (`(map coll__60 f)` in a doc pane) shows something no
/// source contains. Display only: the binding itself keeps the fresh name.
pub fn source_symbol(sym: Symbol) -> Symbol {
    if !is_gensym(sym) {
        return sym;
    }
    let name = symbol_name_ref(sym);
    match name.rsplit_once("__") {
        Some((prefix, _)) => intern(prefix),
        None => sym,
    }
}

/// The gensym counter's current value — recorded into the boot cache so a
/// cache-booted process can [`gensym_floor`] past every name the cached
/// expansion minted.
pub fn gensym_counter() -> u64 {
    GENSYM_COUNTER.load(Ordering::Relaxed)
}

/// Raise the gensym counter to at least `n` (never lowers it). A cache-booted
/// process starts its counter at 0 but evaluates prelude expansions whose
/// gensyms were minted up to `n` in the caching boot — without this floor, a
/// runtime `gensym` could re-mint one of those names and capture it.
pub fn gensym_floor(n: u64) {
    GENSYM_COUNTER.fetch_max(n, Ordering::Relaxed);
}

impl Value {
    /// The discriminant's low byte at offset 0 — the tag JIT code checks, and what the debug
    /// tripwires compare against `MAX_VALUE_DISCRIMINANT`. Only those tripwires and the
    /// layout test read it, so it exists where they do.
    #[cfg(any(debug_assertions, test))]
    pub(crate) fn raw_tag(&self) -> u8 {
        // SAFETY: `Value` is `repr(C, u64)` (pinned by `value_layout_is_stable_for_the_jit`):
        // its first word is the initialised discriminant, whose first byte (little-endian, as
        // every target native code runs on) is the tag.
        unsafe { *(self as *const Value as *const u8) }
    }

    /// The value as the three machine words native code moves it as (`repr(C, u64)`, 24
    /// bytes, pinned by `value_layout_is_stable_for_the_jit`).
    ///
    /// # Safety
    /// A variant whose payload is narrower than the two payload words (`Bool`, `Sym`, a
    /// one-word handle) leaves the rest of them uninitialised; the words are only for what
    /// native code does anyway and for diagnostics. Never branch on a payload word the tag
    /// does not use.
    #[cfg(feature = "jit")]
    pub(crate) unsafe fn raw_words(self) -> [i64; 3] {
        // SAFETY: `Value` is 24 bytes (`repr(C, u64)`, pinned by the layout test), so the
        // sizes match; the discriminant word is always initialised. Unused payload bytes may
        // not be; the caller accepts that per this function's `# Safety` contract.
        unsafe { std::mem::transmute::<Value, [i64; 3]>(self) }
    }

    /// The value native code hands back as three words.
    ///
    /// # Safety
    /// `words` must be the bytes of a real `Value` (read out of one by native code or by
    /// [`raw_words`](Self::raw_words)) — any other bit pattern is an invalid enum.
    #[cfg(feature = "jit")]
    pub(crate) unsafe fn from_raw_words(words: [i64; 3]) -> Value {
        // SAFETY: the sizes match (24 bytes, pinned by the layout test), and the caller
        // guarantees `words` are the bytes of a real `Value` — the whole first word a valid
        // discriminant (native code writes it whole) — so the discriminant and payload form
        // a valid variant.
        unsafe { std::mem::transmute::<[i64; 3], Value>(words) }
    }
}

/// JIT layout constants for [`Value`] (`#[repr(C, u64)]`). JIT codegen hardcodes these
/// to read a `Value` out of a `Heap::roots` slot — the discriminant at offset 0 (its low
/// byte is the tag native code compares; it writes the whole word),
/// the payload at [`jit_layout::PAYLOAD_OFFSET`]. Pinned by the layout test below; a
/// reorder of `Value`'s variants breaks both, intentionally (an ABI break the JIT
/// codegen must follow — see `docs/jit-stage1.md` §2).
#[cfg(any(test, feature = "jit"))]
pub(crate) mod jit_layout {
    /// The payload sits after the `u64` discriminant under `repr(C, u64)`.
    pub const PAYLOAD_OFFSET: usize = 8;
    /// `Value::Bool`'s discriminant (declaration order: `Nil`=0, `Bool`=1, `Int`=2). The
    /// JIT boxes a comparison result (`<`/`<=`/`=`, an `i8` 0/1) as a `Value::Bool` with
    /// this tag — a Brood comparison yields `true`/`false`, not the integers 0/1.
    pub const TAG_BOOL: u8 = 1;
    /// `Value::Int`'s discriminant (declaration order: `Nil`=0, `Bool`=1, `Int`=2).
    pub const TAG_INT: u8 = 2;
    /// `Value::Float`'s discriminant — `Int`=2, `BigInt`=3, `Float`=4 (see `TAG_PAIR`'s
    /// note on why `Value`'s tags differ from `Tag`'s). The float JIT tag-checks a slot's
    /// discriminant against this before reading its `f64` payload. Pinned by the layout test.
    pub const TAG_FLOAT: u8 = 4;
    /// `Value::Sym`'s discriminant (`… Float=4, Sym=5, Keyword=6`). The JIT's `=`
    /// lowering compares interned immediates (symbol/keyword identity) inline —
    /// the codegen twin of the VM's keyword fast path. Pinned by the layout test.
    pub const TAG_SYM: u8 = 5;
    /// `Value::Keyword`'s discriminant — see `TAG_SYM`. Pinned by the layout test.
    pub const TAG_KEYWORD: u8 = 6;
    /// `Value::Pair`'s discriminant. Note this is **not** `Tag::Pair` (7): `Value` has an
    /// extra `BigInt` after `Int` (folded into `int` by `Tag`) *and* a `Rope` before
    /// `Pair`, so `Value`'s discriminants run `… Int=2, BigInt=3, Float=4, …, Str=7,
    /// Rope=8, Pair=9`. A `car`/`cdr` tag-check compares a slot's discriminant byte
    /// against this. Pinned by the layout test.
    pub const TAG_PAIR: u8 = 9;
    /// `Value::Vector`'s discriminant (`… Pair=9, Vector=10, Range=11`). The JIT
    /// tag-checks a slot's discriminant byte against this before an inline
    /// small-vector element read (`Range`/`SeqView` share the backing slab but
    /// carry their own tags, so they deopt to the VM). Pinned by the layout test.
    pub const TAG_VECTOR: u8 = 10;
    /// `Value::Range`'s and `Value::SeqView`'s discriminants (`… Vector=10, Range=11,
    /// SeqView=12`). Both are `pair` to the language (`tag`, `pair?`, `type-of`), so the
    /// JIT's inline `pair?` (`PrimOp1::IsPair`) must accept all three bytes — it compared
    /// against `TAG_PAIR` alone from the day it was written, on the strength of a comment
    /// saying ranges "also carry TAG_PAIR", and `(pair? (range 3))` was `false` in native
    /// code and `true` everywhere else (KI-178). Pinned by the layout test.
    pub const TAG_RANGE: u8 = 11;
    pub const TAG_SEQVIEW: u8 = 12;
    /// `Value::Native`'s discriminant (`… Map=13, Fn=14, Macro=15, Native=16`): a native tail
    /// call tests its callee's byte against this to call a builtin in place (ADR-811). Pinned
    /// by the layout test.
    pub const TAG_NATIVE: u8 = 16;
    /// `Value::Failure`'s discriminant: native code leaves a branch on one to the VM, which
    /// raises (ADR-1012). Pinned by the layout test.
    pub const TAG_FAILURE: u8 = 26;

    /// Discriminant-byte → `type-of` keyword id, for the JIT's `PrimOp1::TypeOf`
    /// lowering: one `u32` load indexed by a value's tag byte replaces the whole
    /// native-dispatch protocol. Built from one exemplar per `Value` variant
    /// (dummy handles — only the discriminant byte is ever read, never the
    /// payload) mapped through the canonical [`super::tag`] + [`super::Tag::
    /// keyword`], so the collapsing rules (`BigInt`→`int`, `Range`/`SeqView`→
    /// `pair`) hold by construction and a new variant is covered the moment the
    /// exemplar list is (the exhaustive-`match` test below forces that).
    #[cfg(feature = "jit")]
    pub(crate) fn type_of_kw_table() -> &'static [u32; 256] {
        use super::*;
        static T: LazyLock<[u32; 256]> = LazyLock::new(|| {
            let mut out = [0u32; 256];
            for v in exemplars() {
                // SAFETY: `Value` is `repr(C, u64)`, so its first byte is the initialised
                // discriminant's low byte; `v` is a live local and only that byte is read.
                let d = unsafe { *(&v as *const Value as *const u8) };
                out[d as usize] = tag(v).keyword();
            }
            out
        });
        &T
    }

    /// One dummy-handle exemplar per `Value` variant. The `match` on a probe
    /// value is exhaustive, so adding a `Value` variant fails compilation here
    /// until its exemplar (and thus its `type_of_kw_table` entry) exists.
    #[cfg(feature = "jit")]
    fn exemplars() -> Vec<super::Value> {
        use super::*;
        let all = vec![
            Value::Nil,
            Value::Bool(false),
            Value::Int(0),
            Value::BigInt(BigIntId::local(0)),
            Value::Float(0.0),
            Value::Sym(0),
            Value::Keyword(0),
            Value::Str(StrId::local(0)),
            Value::Rope(RopeId::local(0)),
            Value::Pair(PairId::local(0)),
            Value::Vector(VecId::local(0)),
            Value::Range(VecId::local(0)),
            Value::SeqView(VecId::local(0)),
            Value::Map(MapId::local(0)),
            Value::Fn(ClosureId::local(0)),
            Value::Macro(ClosureId::local(0)),
            Value::Native(NativeId::local(0)),
            Value::Ref(0),
            Value::Pid { node: 0, id: 0 },
            Value::Socket(0),
            Value::Subprocess(0),
            Value::Table(0),
            Value::Bytes(BytesId::local(0)),
            Value::Decimal(DecimalId::local(0)),
            Value::Set(MapId::local(0)),
            Value::Ratio(RatioId::local(0)),
            Value::Failure(MapId::local(0)),
            Value::Record {
                id: 0,
                fields: MapId::local(0),
            },
            Value::Opaque {
                id: 0,
                fields: MapId::local(0),
            },
        ];
        // Exhaustiveness guard: this match must name every variant. When a new
        // variant appears, add it here AND to `all` above.
        for v in &all {
            match v {
                Value::Nil
                | Value::Bool(_)
                | Value::Int(_)
                | Value::BigInt(_)
                | Value::Float(_)
                | Value::Sym(_)
                | Value::Keyword(_)
                | Value::Str(_)
                | Value::Rope(_)
                | Value::Pair(_)
                | Value::Vector(_)
                | Value::Range(_)
                | Value::SeqView(_)
                | Value::Map(_)
                | Value::Fn(_)
                | Value::Macro(_)
                | Value::Native(_)
                | Value::Ref(_)
                | Value::Pid { .. }
                | Value::Socket(_)
                | Value::Subprocess(_)
                | Value::Table(_)
                | Value::Bytes(_)
                | Value::Decimal(_)
                | Value::Set(_)
                | Value::Failure(_)
                | Value::Record { .. }
                | Value::Opaque { .. }
                | Value::Ratio(_) => {}
            }
        }
        all
    }
}

#[cfg(test)]
mod runtime_gen_handle_tests {
    use super::*;

    // The RUNTIME handle's generation (ADR-091), four of them in two spaces (ADR-1031).
    #[test]
    fn runtime_gen_round_trips_and_stays_runtime() {
        for generation in 0..RT_GENS {
            let h = PairId::runtime_gen(1234, generation);
            assert_eq!(h.region(), RUNTIME);
            assert_eq!(h.index(), 1234);
            assert_eq!(h.code_gen(), generation);
            assert_eq!(
                Value::pair(h).heap_handle().map(|handle| handle.code_gen()),
                Some(generation)
            );
            // The AGE bit is untouched, so RUNTIME handles never read as "old"
            // (the LOCAL accessors that key off `is_old()` are never reached).
            assert!(!h.is_old(), "RUNTIME code-gen must not set the AGE bit");
        }
        // `runtime(i)` is generation 0.
        assert_eq!(PairId::runtime(7).code_gen(), 0);
        assert_eq!(PairId::runtime(7), PairId::runtime_gen(7, 0));
    }

    #[test]
    fn different_code_generations_are_distinct_objects() {
        // Same slab index, different generation → NOT equal / distinct hash key
        // (they address different live `CodeSlabs` during a migration overlap).
        let g0 = ClosureId::runtime_gen(42, 0);
        let g1 = ClosureId::runtime_gen(42, 1);
        assert_ne!(g0, g1, "gen-0 and gen-1 at the same index must differ");
        use std::collections::HashSet;
        let set: HashSet<ClosureId> = [g0, g1].into_iter().collect();
        assert_eq!(set.len(), 2, "distinct generations must hash distinctly");
        // …but a handle equals itself.
        assert_eq!(g1, ClosureId::runtime_gen(42, 1));
        // All four are apart: a data-space handle is never taken for the code-space one
        // at its index.
        let all: HashSet<ClosureId> = (0..RT_GENS)
            .map(|generation| ClosureId::runtime_gen(42, generation))
            .collect();
        assert_eq!(all.len(), RT_GENS);
    }

    #[test]
    fn a_generations_partner_is_the_other_one_of_its_space() {
        assert_eq!(rt_partner_gen(0), 1);
        assert_eq!(rt_partner_gen(1), 0);
        assert_eq!(rt_partner_gen(RT_DATA_GEN), RT_DATA_GEN + 1);
        assert_eq!(rt_partner_gen(RT_DATA_GEN + 1), RT_DATA_GEN);
    }

    #[test]
    fn local_identity_still_ignores_the_generation_epoch() {
        // Region-aware `canonical`: LOCAL keeps identity across epochs (the point
        // of masking GEN), unaffected by the RUNTIME carve-out above.
        assert_eq!(PairId::local_gen(9, 3), PairId::local_gen(9, 100));
    }
}

#[cfg(test)]
mod discriminant_bound_tests {
    use super::*;

    /// [`MAX_VALUE_DISCRIMINANT`] must name the LAST `Value` variant.
    ///
    /// The guard is the exhaustive `match` below, not the assertion: it has no
    /// wildcard arm, so appending a variant to `Value` stops this file compiling and
    /// sends the author here. That matters because the failure mode of a stale bound
    /// is not a compile error or a wrong answer — it is `dbg_check_args` reporting a
    /// perfectly valid value as *corrupt memory*, which reads as a JIT frame-slot
    /// corruption and cost a red CI to diagnose when ADR-310 appended `Failure`.
    #[test]
    fn max_value_discriminant_is_the_last_variant() {
        fn variant_index(v: &Value) -> u8 {
            match v {
                Value::Nil => 0,
                Value::Bool(_) => 1,
                Value::Int(_) => 2,
                Value::BigInt(_) => 3,
                Value::Float(_) => 4,
                Value::Sym(_) => 5,
                Value::Keyword(_) => 6,
                Value::Str(_) => 7,
                Value::Rope(_) => 8,
                Value::Pair(_) => 9,
                Value::Vector(_) => 10,
                Value::Range(_) => 11,
                Value::SeqView(_) => 12,
                Value::Map(_) => 13,
                Value::Fn(_) => 14,
                Value::Macro(_) => 15,
                Value::Native(_) => 16,
                Value::Ref(_) => 17,
                Value::Pid { .. } => 18,
                Value::Socket(_) => 19,
                Value::Subprocess(_) => 20,
                Value::Table(_) => 21,
                Value::Bytes(_) => 22,
                Value::Decimal(_) => 23,
                Value::Set(_) => 24,
                Value::Ratio(_) => 25,
                Value::Failure(_) => 26,
                Value::Record { .. } => 27,
                // Keep this arm LAST, and keep MAX_VALUE_DISCRIMINANT equal to it.
                Value::Opaque { .. } => 28,
            }
        }

        // The tag byte the tripwire reads must agree with the declared order, so a
        // value of the last variant sits exactly at the bound — not past it.
        let last = Value::Opaque {
            id: 0,
            fields: MapId::local(0),
        };
        assert_eq!(variant_index(&last), MAX_VALUE_DISCRIMINANT);
        let tag = last.raw_tag();
        assert_eq!(
            tag, MAX_VALUE_DISCRIMINANT,
            "the last variant's tag byte must equal the bound dbg_check_args compares against"
        );

        // And a sample of ordinary values must be inside it.
        for v in [
            Value::Nil,
            Value::Bool(true),
            Value::Int(7),
            Value::Float(1.5),
        ] {
            let t = v.raw_tag();
            assert!(t <= MAX_VALUE_DISCRIMINANT, "tag {t} above the bound");
        }
    }
}

#[cfg(test)]
mod jit_layout_tests {
    use super::*;

    /// Pins the `Value` byte layout the JIT depends on. If `Value`'s variant order or
    /// `repr` changes, this fails — forcing the JIT codegen (and `jit_layout`) to be
    /// updated rather than silently miscompiling. See `docs/jit-stage1.md` §2.
    #[test]
    fn value_layout_is_stable_for_the_jit() {
        assert_eq!(
            std::mem::align_of::<Value>(),
            8,
            "Value must stay 8-aligned"
        );
        // The JIT addresses a roots slot as `roots_base + k * size_of::<Value>()` (its
        // `STRIDE`) and copies a whole handle word-by-word across all `size_of` bytes — a
        // change here is an ABI break the JIT codegen must follow. It is **not** 16: the
        // `Pid { node, id }` variant needs two payload words (the second at offset 16),
        // which a tag+payload-only copy would drop.
        assert_eq!(
            std::mem::size_of::<Value>(),
            24,
            "Value size (the JIT's STRIDE) drifted"
        );
        // `Value::Pair`'s discriminant byte must match `TAG_PAIR` (the JIT's car/cdr
        // tag-check); a variant reorder breaks it.
        let p = Value::Pair(PairId::local_gen(0, 0));
        // SAFETY: `p` is a live local of exactly `size_of::<Value>()` bytes, borrowed shared
        // for the slice's lifetime. The padding bytes in the view are not guaranteed
        // initialised; soundness relies on reading only the discriminant `[0]`.
        let pbytes = unsafe {
            std::slice::from_raw_parts(
                &p as *const Value as *const u8,
                std::mem::size_of::<Value>(),
            )
        };
        assert_eq!(
            pbytes[0],
            jit_layout::TAG_PAIR,
            "Value::Pair discriminant drifted"
        );
        // The discriminant is a whole word (`repr(C, u64)`, KI-417): bytes 1–7 are its zero
        // high bytes, not padding, so native code may compare or copy the first word whole and
        // no move of a `Value` copies padding piecewise.
        assert_eq!(
            std::mem::size_of::<std::mem::Discriminant<Value>>(),
            8,
            "Value's discriminant is no longer a whole word"
        );
        // `Value::Vector`'s discriminant must match `TAG_VECTOR` (the JIT's inline
        // small-vector element read tag-check); a variant reorder breaks it.
        let vv = Value::Vector(VecId::local_gen(0, 0));
        // SAFETY: as for `pbytes` — a live local of `size_of::<Value>()` bytes; only the
        // discriminant `[0]` is read, never the possibly uninitialised padding.
        let vbytes = unsafe {
            std::slice::from_raw_parts(
                &vv as *const Value as *const u8,
                std::mem::size_of::<Value>(),
            )
        };
        assert_eq!(
            vbytes[0],
            jit_layout::TAG_VECTOR,
            "Value::Vector discriminant drifted"
        );
        // `Value::Range` / `Value::SeqView` must match `TAG_RANGE` / `TAG_SEQVIEW`: the
        // JIT's inline `pair?` accepts exactly these three bytes (KI-178).
        for (v, expected, what) in [
            (
                Value::Range(VecId::local_gen(0, 0)),
                jit_layout::TAG_RANGE,
                "Value::Range",
            ),
            (
                Value::SeqView(VecId::local_gen(0, 0)),
                jit_layout::TAG_SEQVIEW,
                "Value::SeqView",
            ),
            (
                Value::Native(NativeId::local(0)),
                jit_layout::TAG_NATIVE,
                "Value::Native",
            ),
            (
                Value::failure(MapId::local(0)),
                jit_layout::TAG_FAILURE,
                "Value::Failure",
            ),
        ] {
            // SAFETY: as for `pbytes` — `v` is a live local of `size_of::<Value>()` bytes;
            // only the discriminant `[0]` is read, never the possibly uninitialised padding.
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    &v as *const Value as *const u8,
                    std::mem::size_of::<Value>(),
                )
            };
            assert_eq!(bytes[0], expected, "{what} discriminant drifted");
        }
        // `Value::Sym` / `Value::Keyword` discriminants must match `TAG_SYM` /
        // `TAG_KEYWORD` (the JIT's inline interned-immediate `=`); a reorder breaks them.
        let sy = Value::Sym(0);
        // SAFETY: as for `pbytes` — a live local of `size_of::<Value>()` bytes; only the
        // discriminant `[0]` is read, never the possibly uninitialised padding.
        let sybytes = unsafe {
            std::slice::from_raw_parts(
                &sy as *const Value as *const u8,
                std::mem::size_of::<Value>(),
            )
        };
        assert_eq!(
            sybytes[0],
            jit_layout::TAG_SYM,
            "Value::Sym discriminant drifted"
        );
        let kw = Value::Keyword(0);
        // SAFETY: as for `pbytes` — a live local of `size_of::<Value>()` bytes; only the
        // discriminant `[0]` is read, never the possibly uninitialised padding.
        let kwbytes = unsafe {
            std::slice::from_raw_parts(
                &kw as *const Value as *const u8,
                std::mem::size_of::<Value>(),
            )
        };
        assert_eq!(
            kwbytes[0],
            jit_layout::TAG_KEYWORD,
            "Value::Keyword discriminant drifted"
        );
        // `Value::Bool`'s discriminant must match `TAG_BOOL` (the JIT boxes a comparison
        // result as a Bool, not an Int); a variant reorder breaks it.
        let bt = Value::Bool(true);
        // SAFETY: as for `pbytes` — a live local of `size_of::<Value>()` bytes; only the
        // discriminant `[0]` is read, never the possibly uninitialised padding.
        let btbytes = unsafe {
            std::slice::from_raw_parts(
                &bt as *const Value as *const u8,
                std::mem::size_of::<Value>(),
            )
        };
        assert_eq!(
            btbytes[0],
            jit_layout::TAG_BOOL,
            "Value::Bool discriminant drifted"
        );
        // `Value::Float`'s discriminant must match `TAG_FLOAT` (the float JIT's slot
        // tag-check); a variant reorder breaks it.
        let f = Value::Float(1.5);
        // SAFETY: as for `pbytes` — a live local of `size_of::<Value>()` bytes; only the
        // discriminant `[0]` is read, never the possibly uninitialised padding.
        let fbytes = unsafe {
            std::slice::from_raw_parts(
                &f as *const Value as *const u8,
                std::mem::size_of::<Value>(),
            )
        };
        assert_eq!(
            fbytes[0],
            jit_layout::TAG_FLOAT,
            "Value::Float discriminant drifted"
        );
        let v = Value::Int(0x0123_4567_89ab_cdef_u64 as i64);
        // Read the raw bytes (no transmute size constraint).
        // SAFETY: as for `pbytes` — a live local of `size_of::<Value>()` bytes; only the
        // discriminant `[0]` and the `i64` payload at `PAYLOAD_OFFSET` are read, both
        // initialised, never the padding between them.
        let bytes = unsafe {
            std::slice::from_raw_parts(
                &v as *const Value as *const u8,
                std::mem::size_of::<Value>(),
            )
        };
        assert_eq!(
            bytes[0],
            jit_layout::TAG_INT,
            "Value::Int discriminant drifted"
        );
        let off = jit_layout::PAYLOAD_OFFSET;
        let payload = i64::from_ne_bytes(bytes[off..off + 8].try_into().unwrap());
        assert_eq!(
            payload, 0x0123_4567_89ab_cdef_u64 as i64,
            "Value::Int payload not at offset {off}",
        );
    }
}
