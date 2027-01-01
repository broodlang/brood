//! The slab substrate — child of heap.
//!
//! Where LOCAL and shared values physically live: [`VecStore`] (a vector's elements, inline in
//! the slab slot up to [`INLINE_VEC_CAP`] and spilled to a `Vec` past it), [`Slabs`] (one `Vec`
//! per kind — the LOCAL nursery/old generations and the frozen PRELUDE are all this shape) with
//! the live-count / capacity / park-trim helpers the collector's sizing reads, [`CodeSlabs`]
//! (the append-only `boxcar` slabs of one RUNTIME code generation). An accessor's borrow into
//! a RUNTIME generation is a plain `&T`: `Heap::code_gen_ref`'s per-process cache keeps every
//! generation it has handed out alive until `&mut self`. Fields and constructors are
//! `pub(super)` because `heap.rs`, `gc.rs` and `gc_runtime.rs` address the slabs directly;
//! `heap.rs` re-exports `VecStore` and `INLINE_VEC_CAP`.

use super::*;

/// How many elements a vector stores **inline in its slab slot** before it
/// spills to a heap `Vec` (see [`VecStore`]). Set to 2 — the hot small-vector
/// case (2-element tuples like `bintree` nodes, 2-element `SeqView` backings) —
/// kept small so an inline slot (~64 B) stays *below* the old `Vec<Value>`
/// handle-plus-`malloc` footprint (a 24 B slot + a ≥48 B heap block). A larger
/// cap would inline 3-element `Range` backings too, but at a bigger slot for
/// *every* vector, which added GC-copy traffic on the copy-bound `bintree`
/// (whose whole tree is live at once) — net CPU-negative in measurement.
pub(crate) const INLINE_VEC_CAP: usize = 2;

/// Element storage for one heap vector: **inline** in the slab slot for the
/// common small case, or **spilled** to a heap `Vec` for larger vectors. This
/// replaced a bare `Vec<Value>` per slot (`vectors: Vec<Vec<Value>>`), which
/// paid a `malloc` on *every* vector allocation and forced element reads through
/// a double indirection the JIT couldn't inline. A small vector is now a plain
/// bump-push (like a pair), and its elements sit at a fixed offset in the slot
/// so the JIT can inline the read the way it inlines a pair car/cdr.
///
/// An **enum** (not a struct with an always-present spill field), so the inline
/// and spill forms share storage and a small vector costs no more than its two
/// `Value`s plus a length. Both present as `&[Value]` through [`Deref`]/
/// [`DerefMut`], so every reader (accessors, GC, message copy, builtins) is
/// oblivious to which form backs a given vector. `#[repr(u8)]` pins the layout
/// (tag byte at 0; the `Inline` variant's `len` at 8, `items` at 16) for the
/// JIT's inline element read — see `jit_lower.rs`.
#[repr(u8)]
pub(crate) enum VecStore {
    Inline {
        len: u8,
        items: [Value; INLINE_VEC_CAP],
    },
    // Rust never reads `ptr`/`len` by name — JIT-lowered native code loads them
    // through the `#[repr(u8)]`-pinned byte offsets (see jit_lower.rs), which
    // dead_code analysis can't see.
    #[allow(dead_code)]
    Spill {
        /// Cached `vec.as_ptr()`, so the JIT reads spilled elements through one
        /// raw load instead of an FFI slab call (the ~20 ns/element that gated
        /// nbody's field reads and the json/regex code-vector scans). Sound
        /// because a spilled buffer never moves: vector contents are immutable
        /// (never pushed/resized after construction; `DerefMut` element writes
        /// don't reallocate), and moving the `VecStore` struct itself (slab
        /// growth, GC copy) moves three words — not the heap buffer they point
        /// to. A GC relocation builds a NEW store via [`VecStore::spill`], which
        /// re-derives the pointer.
        ptr: *const Value,
        /// Cached element count for the JIT's bounds check.
        len: u64,
        vec: Vec<Value>,
    },
    /// The first `len` elements of an [`AppendBuf`] this vector may share with the vectors
    /// appended from it (ADR-511), so a `conj` onto the newest one writes one element
    /// instead of copying them all. `ptr` and `len` sit where `Spill`'s do, so the JIT
    /// reads both the same way.
    #[allow(dead_code)]
    Shared {
        ptr: *const Value,
        len: u64,
        buf: Arc<AppendBuf>,
    },
    /// `len` elements in the [`VecArena`] of the [`Slabs`] this store sits in: a vector made
    /// in the nursery, its buffer bumped off the arena with no `malloc` and given back with
    /// no `free` when the nursery's slabs are dropped. `ptr` and `len` sit where `Spill`'s
    /// do, so the JIT reads all three the same way.
    ///
    /// It never leaves its `Slabs`: a collection copies a survivor's elements into a store
    /// of the destination's own (`flush_vector`), a clone is a `Spill` (`Clone`), and the
    /// arena is cut back with the slab (`Heap::reset_local_to`).
    #[allow(dead_code)]
    Arena { ptr: *const Value, len: u64 },
}

/// The buffers of a nursery's small vectors (`VecStore::Arena`): chunks bumped through and
/// dropped whole with the [`Slabs`] that owns them.
///
/// A point `[x y z]`, a quaternion, a 4×4 matrix: longer than a slab slot holds inline, so
/// each was a `malloc` when made and a `free` when its nursery was dropped, for a vector
/// that mostly dies before its first collection (a 3D game makes tens of thousands a frame;
/// inlining four items in EVERY slot instead cost the rows that hold many small vectors).
/// The chunks start small and double, so a process that makes one such vector pays for
/// sixteen items, not a page.
///
/// One pointer until the first vector is bumped (`Chunks` is boxed): every green process
/// carries a `Slabs`, most make no such vector, and its size is the floor a parked process
/// costs (`tests/process_floor.rs`).
#[derive(Default)]
pub(super) struct VecArena {
    state: Option<Box<Chunks>>,
}

#[derive(Default)]
struct Chunks {
    chunks: Vec<Box<[std::mem::MaybeUninit<Value>]>>,
    /// Items handed out of the last chunk.
    used: usize,
}

impl VecArena {
    /// The longest vector the arena holds; a longer one has a buffer of its own (`Spill`).
    pub(super) const MAX_ITEMS: usize = 32;
    const FIRST_CHUNK: usize = 16;
    const LARGEST_CHUNK: usize = 4096;

    /// Room for `len` items, uninitialised: the caller writes every one before the vector
    /// over them is visible. The pointer holds until the arena is dropped or cut back past
    /// it (`reset_to`); chunks never move.
    #[inline]
    pub(super) fn alloc(&mut self, len: usize) -> *mut Value {
        let arena = self.state.get_or_insert_with(Box::default);
        if let Some(chunk) = arena.chunks.last_mut()
            && chunk.len() - arena.used >= len
        {
            // SAFETY: `used + len <= chunk.len()`, so the offset stays inside the chunk.
            let at = unsafe { chunk.as_mut_ptr().add(arena.used) };
            arena.used += len;
            return at.cast();
        }
        arena.grow(len)
    }

    /// Where the arena stands, for [`Self::reset_to`].
    #[inline]
    pub(super) fn mark(&self) -> (usize, usize) {
        self.state
            .as_ref()
            .map_or((0, 0), |arena| (arena.chunks.len(), arena.used))
    }

    /// Give back everything bumped since `mark`. The vectors over it must be gone already.
    pub(super) fn reset_to(&mut self, mark: (usize, usize)) {
        if let Some(arena) = self.state.as_mut()
            && mark.0 <= arena.chunks.len()
        {
            arena.chunks.truncate(mark.0);
            arena.used = if mark.0 == 0 { 0 } else { mark.1 };
        }
    }
}

impl Chunks {
    #[cold]
    fn grow(&mut self, len: usize) -> *mut Value {
        let size = self
            .chunks
            .last()
            .map_or(VecArena::FIRST_CHUNK, |chunk| {
                (chunk.len() * 2).min(VecArena::LARGEST_CHUNK)
            })
            .max(len);
        let mut chunk = Box::<[Value]>::new_uninit_slice(size);
        let at = chunk.as_mut_ptr();
        self.chunks.push(chunk);
        self.used = len;
        at.cast()
    }
}

/// The buffer a [`VecStore::Shared`] vector reads its elements from (ADR-511): a `Vec`
/// whose length is how far it is CLAIMED — the longest vector built over it — and whose
/// spare capacity is room for the next. Every vector over it reads only its own first `len`
/// elements, which never change once written. An append writes past the claimed length,
/// where no vector over the buffer reads, and only when the vector appended to ends exactly
/// there: two `conj`s onto one vector cannot both claim a slot, because the second finds it
/// claimed and copies. No value is ever changed — the buffer only grows into space nothing
/// can see.
///
/// One heap holds it, and so one thread: the buffer is LOCAL-only. A promotion, a message
/// and a [`VecStore`] clone all copy the elements out, and the shared regions build their
/// own stores, so no other heap ever reaches it.
pub(crate) struct AppendBuf {
    items: std::cell::UnsafeCell<Vec<Value>>,
    /// An old-generation vector has held this buffer: set when the collector tenures a vector
    /// over it, never cleared. A dead nursery vector over a buffer without it shares it with
    /// nothing live, so the collector hands its hold to the reclaimer untouched (`gc/reclaim.rs`).
    old_held: std::sync::atomic::AtomicBool,
}

// SAFETY: see the type's doc — one heap holds the buffer, and a heap runs on one thread at a
// time; moving the heap to another worker moves the buffer with it, never shares it.
unsafe impl Send for AppendBuf {}
// SAFETY: as for `Send` — no two threads ever hold a reference to the same buffer.
unsafe impl Sync for AppendBuf {}

impl AppendBuf {
    pub(super) fn new(items: Vec<Value>) -> Arc<Self> {
        Arc::new(AppendBuf {
            items: std::cell::UnsafeCell::new(items),
            old_held: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn items(&self) -> &Vec<Value> {
        // SAFETY: one thread (the type's doc), and no `&mut` to the `Vec` outlives
        // `append_in_place`.
        unsafe { &*self.items.get() }
    }

    pub(super) fn as_ptr(&self) -> *const Value {
        self.items().as_ptr()
    }

    pub(super) fn capacity(&self) -> usize {
        self.items().capacity()
    }

    /// Mark the buffer held by an old-generation vector (see `old_held`).
    pub(super) fn mark_old_held(&self) {
        self.old_held
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether an old-generation vector has held the buffer.
    pub(super) fn old_held(&self) -> bool {
        self.old_held.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How far the buffer is claimed: the length of the longest vector built over it.
    pub(super) fn claimed(&self) -> usize {
        self.items().len()
    }

    /// Append `tail` after the first `len` elements, in place: only when nothing is claimed
    /// past `len` and `tail` fits without moving the buffer. `false` means copy instead.
    pub(super) fn append_in_place(&self, len: usize, tail: &[Value]) -> bool {
        // SAFETY: one thread (the type's doc). Readers go through a vector's cached `ptr`
        // and `len`, never this `Vec`, and the capacity check rules out the reallocation
        // that would move what they read.
        let items = unsafe { &mut *self.items.get() };
        if items.len() != len || items.capacity() - len < tail.len() {
            return false;
        }
        items.extend_from_slice(tail);
        true
    }

    /// The elements, cut to `len`, when `this` is the buffer's only holder — the collector
    /// relocating the last vector over it, which then rewrites them in place.
    pub(super) fn into_unique(this: Arc<Self>, len: usize) -> Result<Vec<Value>, Arc<Self>> {
        Arc::try_unwrap(this).map(|buf| {
            let mut items = buf.items.into_inner();
            items.truncate(len);
            items
        })
    }
}

// SAFETY: `Spill::ptr` always points into `Spill::vec`'s own buffer (established
// by the one constructor and re-derived on clone), so it is exactly as sendable/
// sharable as the `Vec` it caches.
unsafe impl Send for VecStore {}
// SAFETY: as for `Send` — the cached pointer is no more shareable than the `Vec` it points into.
unsafe impl Sync for VecStore {}

impl Clone for VecStore {
    fn clone(&self) -> Self {
        match self {
            VecStore::Inline { len, items } => VecStore::Inline {
                len: *len,
                items: *items,
            },
            // NOT derived: a derived clone would copy `ptr` — pointing the clone
            // at the ORIGINAL buffer. Re-derive from the cloned Vec.
            VecStore::Spill { vec, .. } => VecStore::spill(vec.clone()),
            // A copy of its own elements: a clone may land in another heap, and an append
            // buffer never leaves the one it was made in (`AppendBuf`).
            VecStore::Shared { .. } => VecStore::spill(self.as_slice().to_vec()),
            // As `Shared`: the arena stays with the slabs it was bumped from.
            VecStore::Arena { .. } => VecStore::spill(self.as_slice().to_vec()),
        }
    }
}

impl VecStore {
    /// The bytes of this vector's own buffer: a spilled vector's elements, nothing for an
    /// inline one (its elements live in the slab entry). What the collector's byte trigger
    /// counts for a vector, and [`owned_bytes`] sums.
    #[inline]
    pub(super) fn buffer_bytes(&self) -> usize {
        match self {
            VecStore::Spill { vec, .. } => vec.capacity() * std::mem::size_of::<Value>(),
            VecStore::Shared { buf, .. } => buf.capacity() * std::mem::size_of::<Value>(),
            // (its share of the arena: the collector's byte trigger counts it as it would
            // the buffer it stands in for)
            VecStore::Arena { len, .. } => *len as usize * std::mem::size_of::<Value>(),
            VecStore::Inline { .. } => 0,
        }
    }

    /// The one `Spill` constructor: caches the buffer pointer + length.
    #[inline]
    pub(super) fn spill(vec: Vec<Value>) -> Self {
        VecStore::Spill {
            ptr: vec.as_ptr(),
            len: vec.len() as u64,
            vec,
        }
    }

    /// A vector of the first `len` elements of `buf`, which must hold at least that many.
    #[inline]
    pub(super) fn shared(buf: Arc<AppendBuf>, len: usize) -> Self {
        VecStore::Shared {
            ptr: buf.as_ptr(),
            len: len as u64,
            buf,
        }
    }

    /// Wrap owned elements, inlining when they fit (no heap allocation) and
    /// spilling otherwise. Consumes `items` so the spill path is a move, not a copy.
    #[inline]
    pub(super) fn from_vec(items: Vec<Value>) -> Self {
        if items.len() <= INLINE_VEC_CAP {
            let mut inline = [Value::nil(); INLINE_VEC_CAP];
            inline[..items.len()].copy_from_slice(&items);
            VecStore::Inline {
                len: items.len() as u8,
                items: inline,
            }
        } else {
            VecStore::spill(items)
        }
    }

    /// Build from a known element count + a per-index producer, inlining without
    /// a temporary `Vec` when it fits. The GC copy path ([`flush_vector`]) uses
    /// this so relocating a small survivor allocates nothing.
    #[inline]
    pub(super) fn from_flushed(len: usize, mut producer: impl FnMut(usize) -> Value) -> Self {
        if len <= INLINE_VEC_CAP {
            let mut inline = [Value::nil(); INLINE_VEC_CAP];
            for (i, slot) in inline[..len].iter_mut().enumerate() {
                *slot = producer(i);
            }
            VecStore::Inline {
                len: len as u8,
                items: inline,
            }
        } else {
            VecStore::spill(Vec::from_fn(len, producer))
        }
    }

    #[inline]
    pub(super) fn as_slice(&self) -> &[Value] {
        match self {
            VecStore::Inline { len, items } => &items[..*len as usize],
            VecStore::Spill { vec, .. } => vec,
            // SAFETY: `ptr` is the buffer's start and its first `len` elements are written
            // and never change (`AppendBuf`); the buffer lives as long as `buf` does.
            VecStore::Shared { ptr, len, .. } => unsafe {
                std::slice::from_raw_parts(*ptr, *len as usize)
            },
            // SAFETY: `ptr` is `len` written items in the arena of the slabs this store
            // sits in, which outlives it (`VecArena`).
            VecStore::Arena { ptr, len } => unsafe {
                std::slice::from_raw_parts(*ptr, *len as usize)
            },
        }
    }

    /// The elements, writable — by a builder before the vector is visible, or the collector
    /// rewriting handles it relocated. A `Shared` vector is first given a buffer of its own
    /// unless it already holds its buffer alone: a write must never reach a vector that
    /// shares it.
    #[inline]
    pub(super) fn as_mut_slice(&mut self) -> &mut [Value] {
        if let VecStore::Shared { buf, .. } = self
            && Arc::get_mut(buf).is_none()
        {
            *self = VecStore::spill(self.as_slice().to_vec());
        }
        match self {
            VecStore::Inline { len, items } => &mut items[..*len as usize],
            VecStore::Spill { vec, .. } => vec,
            // SAFETY: as in `as_slice`, and `Arc::get_mut` above found no other holder, so
            // nothing else reads these elements.
            VecStore::Shared { ptr, len, .. } => unsafe {
                std::slice::from_raw_parts_mut(*ptr as *mut Value, *len as usize)
            },
            // SAFETY: as in `as_slice`; one store reads each run of the arena.
            VecStore::Arena { ptr, len } => unsafe {
                std::slice::from_raw_parts_mut(*ptr as *mut Value, *len as usize)
            },
        }
    }

    // ---- Byte layout for the JIT's inline element read (jit_lower.rs) ----
    // A `#[repr(u8)]` enum is laid out per RFC 2195 as a union of repr(C)
    // variant-structs, each prefixed by the u8 discriminant. So for the `Inline`
    // variant: discriminant @0, `len` @1, `items` @8 (8-aligned). The
    // discriminant of the first variant (`Inline`) is 0. `JIT_STRIDE` is the
    // slab stride. These are asserted against reality by `vecstore_jit_layout`.

    /// Slab stride: bytes per `VecStore` slot.
    #[cfg(feature = "jit")]
    pub(crate) const JIT_STRIDE: i64 = std::mem::size_of::<VecStore>() as i64;
    /// Discriminant byte offset within a slot.
    #[cfg(feature = "jit")]
    pub(crate) const JIT_TAG_OFF: i32 = 0;
    /// Discriminant value that means `Inline` (inline-readable).
    #[cfg(feature = "jit")]
    pub(crate) const JIT_INLINE_TAG: i64 = 0;
    /// `Inline.len` (u8) byte offset within a slot.
    #[cfg(feature = "jit")]
    pub(crate) const JIT_LEN_OFF: i32 = 1;
    /// `Inline.items[0]` byte offset within a slot.
    #[cfg(feature = "jit")]
    pub(crate) const JIT_ITEMS_OFF: i32 = 8;
    /// Discriminant value that means `Spill` (pointer-readable).
    #[cfg(feature = "jit")]
    pub(crate) const JIT_SPILL_TAG: i64 = 1;
    /// Discriminant value that means `Shared`, pointer-readable exactly like `Spill`: its
    /// `ptr` and `len` sit at the same offsets (ADR-511).
    #[cfg(feature = "jit")]
    pub(crate) const JIT_SHARED_TAG: i64 = 2;
    /// Discriminant value that means `Arena`, pointer-readable as `Spill` and `Shared` are.
    #[cfg(feature = "jit")]
    pub(crate) const JIT_ARENA_TAG: i64 = 3;
    /// `Spill.ptr` byte offset within a slot (u8 tag, padded to the pointer's align).
    #[cfg(feature = "jit")]
    pub(crate) const JIT_SPILL_PTR_OFF: i32 = 8;
    /// `Spill.len` byte offset within a slot.
    #[cfg(feature = "jit")]
    pub(crate) const JIT_SPILL_LEN_OFF: i32 = 16;
}

// The JIT reads a vector through its cached `ptr`/`len` when the tag is at least `Spill`'s
// (`jit_lower::emit`), which is right only while `Inline` sorts first and `Spill` and `Shared`
// after it.
#[cfg(feature = "jit")]
const _: () = assert!(
    VecStore::JIT_INLINE_TAG < VecStore::JIT_SPILL_TAG
        && VecStore::JIT_SPILL_TAG < VecStore::JIT_SHARED_TAG
        && VecStore::JIT_SHARED_TAG < VecStore::JIT_ARENA_TAG
);

impl std::ops::Deref for VecStore {
    type Target = [Value];
    #[inline]
    fn deref(&self) -> &[Value] {
        self.as_slice()
    }
}

impl std::ops::DerefMut for VecStore {
    #[inline]
    fn deref_mut(&mut self) -> &mut [Value] {
        self.as_mut_slice()
    }
}

/// A slab for a kind most processes never allocate — bigints, decimals, ratios, ropes,
/// local natives: one pointer until the first push, where a `Vec` is three words. Every
/// process carries two sets of slabs (nursery and old generation), so five of these are
/// 80 bytes a set off the floor of a process that holds none of them (`process_floor.rs`).
/// Reads go through the slice it dereferences to, empty while unallocated.
#[allow(clippy::box_collection)] // the box is the point: one word until the first push
pub(super) struct LazyVec<T>(Option<Box<Vec<T>>>);

impl<T> Default for LazyVec<T> {
    fn default() -> Self {
        LazyVec(None)
    }
}

impl<T> LazyVec<T> {
    pub(super) fn with_capacity(n: usize) -> Self {
        LazyVec((n > 0).then(|| Box::new(Vec::with_capacity(n))))
    }

    #[inline]
    pub(super) fn push(&mut self, value: T) {
        self.0.get_or_insert_with(Default::default).push(value);
    }

    pub(super) fn capacity(&self) -> usize {
        self.0.as_ref().map_or(0, |v| v.capacity())
    }

    pub(super) fn truncate(&mut self, len: usize) {
        if let Some(v) = self.0.as_mut() {
            v.truncate(len);
        }
    }

    /// Releases the box too once empty, so a process that allocated one bigint long ago
    /// goes back to costing one pointer.
    pub(super) fn shrink_to_fit(&mut self) {
        match self.0.as_mut() {
            Some(v) if v.is_empty() => self.0 = None,
            Some(v) => v.shrink_to_fit(),
            None => {}
        }
    }
}

impl<T> std::ops::Deref for LazyVec<T> {
    type Target = [T];
    #[inline]
    fn deref(&self) -> &[T] {
        self.0.as_deref().map_or(&[], |v| v.as_slice())
    }
}

impl<T> std::ops::DerefMut for LazyVec<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut [T] {
        match self.0.as_deref_mut() {
            Some(v) => v.as_mut_slice(),
            None => &mut [],
        }
    }
}

/// The slabs holding heap objects in the LOCAL data heap and the PRELUDE region.
#[derive(Default)]
pub(super) struct Slabs {
    pub(super) pairs: Vec<(Value, Value)>,
    pub(super) vectors: Vec<VecStore>,
    /// The indices in `vectors` of every `VecStore::Shared` store over a buffer an old vector
    /// has held (`AppendBuf::old_held`; in the old generation's slabs, every shared store),
    /// in about the order they were pushed (slots are only ever pushed and truncated, never
    /// reused). A collection that hands its dead space to the reclaimer releases those holds
    /// in its pause — the only ones a live vector can share — and visits them alone, not
    /// every vector (`gc/reclaim.rs`). [`Slabs::note_vector`] keeps it.
    pub(super) shared_vectors: Vec<u32>,
    /// The buffers of the `VecStore::Arena` vectors in `vectors`, and of no other slabs'.
    pub(super) vec_arena: VecArena,
    /// Maps as a flat slab of CHAMP nodes (ADR-040). Each [`MapNode`] is
    /// either a branch (two bitmaps + packed data/children arrays) or a
    /// max-depth collision leaf. The handle in `Value::Map(MapId)` points
    /// at the trie's *root* node; child sub-nodes live in the same slab,
    /// referenced by `MapId`. The root is the only entry-point — internal
    /// nodes are reachable only through the trie itself.
    pub(super) maps: Vec<MapNode>,
    pub(super) strings: Vec<LocalString>,
    /// Arbitrary-precision integers (the bignum leaf, mirrors `strings`). One
    /// `num_bigint::BigInt` per live value that overflowed i64; immutable, holds
    /// no `Value` children. Every entry satisfies the normalize invariant
    /// (strictly outside the i64 range) — `Heap::int_from_bigint` enforces it.
    pub(super) bigints: LazyVec<num_bigint::BigInt>,
    /// Arbitrary-precision base-10 decimals (mirrors `bigints` exactly). One
    /// `bigdecimal::BigDecimal` per live `Value::Decimal`; immutable, holds no
    /// `Value` children. Unlike `bigints` there is no normalize-into-`Int`
    /// invariant — a decimal is its own type and any value is stored as-is.
    pub(super) decimals: LazyVec<bigdecimal::BigDecimal>,
    /// Exact rationals (mirrors `decimals`). One `num_rational::BigRational` per live
    /// `Value::Ratio`; immutable, holds no `Value` children. Always reduced with a
    /// positive denominator; a denominator of 1 is demoted to `Int` at construction
    /// (`Heap::alloc_ratio`), so no entry here is ever integer-valued.
    pub(super) ratios: LazyVec<num_rational::BigRational>,
    /// **Raw bytes** — byte-clean immutable leaves, one `Arc<SharedBlob>` per live
    /// value (arbitrary bytes, never UTF-8, own slab + handle). The `Arc` is the unit
    /// of cross-process sharing (a refcount bump, not a byte copy).
    pub(super) bytes: Vec<Arc<SharedBlob>>,
    /// Text ropes (ADR-045). A `ropey::Rope` is itself `Arc`-shared internally,
    /// so this slab owns one cheap handle per live rope; cloning for an edit
    /// bumps refcounts, not bytes. Always inline (no SharedBlob split — ropes
    /// don't cross processes, so there's no cross-heap aliasing to optimise).
    pub(super) ropes: LazyVec<ropey::Rope>,
    pub(super) closures: Vec<Closure>,
    pub(super) natives: LazyVec<NativeFn>,
    pub(super) envs: Vec<EnvFrame>,
}

/// Live object count of a [`Slabs`] (`Σ slab.len()`). The collector is a moving
/// copy collector that never reuses a slot in place — survivors are relocated
/// into fresh slabs and the dead dropped wholesale — so there is no free list to
/// subtract and the slab lengths *are* the live count. Shared by both
/// [`Heap::local_live_count`] (the nursery) and [`Heap::old_live_count`] (the old
/// gen), which were identical sums. `natives` is excluded (it's never GC'd — see
/// the byte-weighted [`slab_bytes`], which does count it for footprint).
impl Slabs {
    /// How many objects the slab holding `kind` has — the bound a valid handle's index
    /// stays under.
    pub(super) fn len_of(&self, kind: crate::core::value::HandleKind) -> usize {
        use crate::core::value::HandleKind;
        match kind.slab() {
            HandleKind::Pair => self.pairs.len(),
            HandleKind::Vector => self.vectors.len(),
            HandleKind::Map => self.maps.len(),
            HandleKind::Str => self.strings.len(),
            HandleKind::BigInt => self.bigints.len(),
            HandleKind::Decimal => self.decimals.len(),
            HandleKind::Ratio => self.ratios.len(),
            HandleKind::Bytes => self.bytes.len(),
            HandleKind::Rope => self.ropes.len(),
            HandleKind::Fn => self.closures.len(),
            other => unreachable!("{} is not a slab of its own", other.name()),
        }
    }

    /// Note slot `index` of `vectors` (its store in place) in `shared_vectors` when it is a
    /// `VecStore::Shared` over a buffer an old-generation vector has held — or over any
    /// buffer, for the old generation's own slabs (`old`), whose shared stores all are.
    pub(super) fn note_vector(&mut self, index: usize, old: bool) {
        if let VecStore::Shared { buf, .. } = &self.vectors[index] {
            if old {
                buf.mark_old_held();
            }
            if buf.old_held() {
                self.shared_vectors.push(index as u32);
            }
        }
    }

    /// Cut `vectors` back to `len` slots and `shared_vectors` with it. (The list is nearly in
    /// slot order — a collection notes a vector after the ones its elements reach — so it is
    /// filtered whole, and only when its newest entry is cut.)
    pub(super) fn truncate_vectors(&mut self, len: usize) {
        self.vectors.truncate(len);
        if self
            .shared_vectors
            .last()
            .is_some_and(|&index| index as usize >= len)
        {
            self.shared_vectors.retain(|&index| (index as usize) < len);
        }
    }

    /// A fresh, empty `Slabs` whose per-slab `Vec`s carry the **capacity of
    /// `like`'s lengths** — a minor's fresh nursery, a major's fresh old space. A zero-capacity
    /// nursery would re-pay the full Vec-doubling ladder every cycle (each
    /// doubling memmoves everything allocated so far). The previous
    /// nursery's *lengths* are the steady-state high-water mark (each cycle
    /// allocates about as much as the last), so reserving them up front makes
    /// the next cycle's pushes copy-free while releasing the memory of any
    /// one-off spike (capacity follows the last cycle's actual use, not max).
    pub(super) fn with_capacity_like(like: &Slabs) -> Slabs {
        Self::sized_like(like, |len| len)
    }

    /// [`with_capacity_like`](Self::with_capacity_like) with room to spare
    /// ([`with_headroom`]) — a minor's fresh nursery. A cycle never allocates exactly what
    /// the last one did, so a nursery sized to the last one's lengths ran out in about every
    /// second cycle, just before its end: the slab doubled, and one safepoint interval paid
    /// for copying all of it into fresh pages. Past a megabyte those pages come from the OS
    /// each time: 4 ms on top of a 0.8 ms collection, in half of a game's collections, and
    /// in no pause counter (sodium, 2026-12-29).
    pub(super) fn with_room_like(like: &Slabs) -> Slabs {
        Self::sized_like(like, with_headroom)
    }

    fn sized_like(like: &Slabs, room: fn(usize) -> usize) -> Slabs {
        Slabs {
            pairs: Vec::with_capacity(room(like.pairs.len())),
            vectors: Vec::with_capacity(room(like.vectors.len())),
            shared_vectors: Vec::with_capacity(room(like.shared_vectors.len())),
            vec_arena: VecArena::default(),
            maps: Vec::with_capacity(room(like.maps.len())),
            strings: Vec::with_capacity(room(like.strings.len())),
            bigints: LazyVec::with_capacity(room(like.bigints.len())),
            decimals: LazyVec::with_capacity(room(like.decimals.len())),
            ratios: LazyVec::with_capacity(room(like.ratios.len())),
            bytes: Vec::with_capacity(room(like.bytes.len())),
            ropes: LazyVec::with_capacity(room(like.ropes.len())),
            closures: Vec::with_capacity(room(like.closures.len())),
            natives: LazyVec::default(), // never GC'd, never grows here
            envs: Vec::with_capacity(room(like.envs.len())),
        }
    }
}

/// Slab lengths from which a fresh nursery is given room to spare. Below it doubling is cheap,
/// and a machine full of small processes should not hold a quarter more.
const HEADROOM_FROM: usize = 1024;

/// `len` and, for a slab long enough for its doubling to be felt, a quarter more.
fn with_headroom(len: usize) -> usize {
    if len < HEADROOM_FROM {
        len
    } else {
        len + len / 4
    }
}

pub(super) fn slab_live_count(s: &Slabs) -> usize {
    s.pairs.len()
        + s.vectors.len()
        + s.maps.len()
        + s.strings.len()
        + s.bigints.len()
        + s.decimals.len()
        + s.ratios.len()
        + s.bytes.len()
        + s.ropes.len()
        + s.closures.len()
        + s.envs.len()
}

/// How much retained capacity must have accumulated **since the last trim** before
/// [`Heap::trim_parked`] does anything.
///
/// An absolute size threshold is wrong in both directions: a high one makes memory
/// non-monotonic in allocation (a process that allocated less can keep more), and a low
/// one makes a process that parks constantly pay a collection per park.
///
/// Growth-since-last-trim gets both. A responder that parks constantly reaches a steady
/// working set, so after one trim its capacity stops growing and it never trims again — it
/// pays one subtraction per park. A process that actually accumulated something trims once
/// per accumulation, regardless of how large its heap is in absolute terms.
///
/// Counted in [`park_trim_probe`] slots rather than bytes so the gate stays a few loads:
/// 64 slots is roughly a few KiB of pairs.
///
/// **And proportional above that** ([`park_trim_due`]): the growth must also reach half
/// the last trim's high-water. A long-lived process that keeps ACCUMULATING — an editor's
/// UI loop, whose caches, buffers and history grow a little with every edit, and which
/// parks after every event — crossed a fresh 64-slot mark every few turns, and each time
/// paid a whole-heap collection at the park and then the slab regrowth after the shrink:
/// 28 trims in a 20-second session, which made its turns cost twice the CPU they cost
/// with collection off. Proportional, a growing heap trims a logarithmic number of times,
/// and an idle one still gives back everything beyond 1.5× what it last settled at.
pub(super) const PARK_TRIM_GROWTH_SLOTS: usize = 64;

/// Whether a parked process whose slab capacity is now `probe` should trim, having last
/// trimmed at high-water `mark` — grown by at least [`PARK_TRIM_GROWTH_SLOTS`] AND by half
/// of `mark` since.
pub(super) fn park_trim_due(probe: usize, mark: usize) -> bool {
    probe.saturating_sub(mark) >= PARK_TRIM_GROWTH_SLOTS.max(mark / 2)
}

/// Retained *capacity* of a slab set, in bytes — what the process is holding from the
/// allocator, as opposed to [`slab_bytes`]'s live contents. The two diverge sharply for a
/// process that allocated and then dropped: the `Vec`s keep their high-water capacity, and a
/// nursery flip deliberately preserves it (`Slabs::with_capacity_like`) so the next cycle
/// does not re-pay the doubling ladder. That is right for a *running* process and wrong for
/// a parked one, which may hold it for the rest of the program.
pub(super) fn slab_capacity_bytes(s: &Slabs) -> usize {
    use std::mem::size_of;
    s.pairs.capacity() * size_of::<(Value, Value)>()
        + s.vectors.capacity() * size_of::<VecStore>()
        + s.maps.capacity() * size_of::<MapNode>()
        + s.strings.capacity() * size_of::<LocalString>()
        + s.bigints.capacity() * size_of::<num_bigint::BigInt>()
        + s.decimals.capacity() * size_of::<bigdecimal::BigDecimal>()
        + s.ratios.capacity() * size_of::<num_rational::BigRational>()
        + s.bytes.capacity() * size_of::<Arc<SharedBlob>>()
        + s.ropes.capacity() * size_of::<ropey::Rope>()
        + s.closures.capacity() * size_of::<Closure>()
        + s.natives.capacity() * size_of::<NativeFn>()
        + s.envs.capacity() * size_of::<EnvFrame>()
}

/// Where a slab set's buffer-owning slabs end: their lengths at one moment. The
/// collector takes one before a tenure and measures [`buffer_bytes_since`] after it, so
/// counting the bytes a tenure added costs what the tenure copied, never the whole old
/// generation. Every generation is append-only between collections, so the entries past
/// the mark are exactly the ones added since.
#[derive(Clone, Copy, Default)]
pub(super) struct BufferMark {
    vectors: usize,
    strings: usize,
    bytes: usize,
}

pub(super) fn buffer_mark(s: &Slabs) -> BufferMark {
    BufferMark {
        vectors: s.vectors.len(),
        strings: s.strings.len(),
        bytes: s.bytes.len(),
    }
}

/// The bytes owned by the buffers of `s`'s entries past `mark`: spilled vectors, string
/// text and byte blobs, the three kinds whose size one object does not bound. With the
/// default mark it is the whole slab set's. O(entries past the mark).
///
/// A shared blob counts only when this slab set is its one holder ([`owned_blob_bytes`]). The
/// collector sizes a process's budgets from this figure, and a blob read from a global (a
/// game's model: 0.7 GB of shape keys every process reads) counted in full let each reader keep
/// up to 512 MB of dead young buffers and never compact its old generation: nine test
/// processes reading one model went past the runtime's 2 GB, each needing 55 MB of its own
/// (womanblend, 2026-12-21). [`owned_bytes`], which names a process to stop, still counts it.
pub(super) fn buffer_bytes_since(s: &Slabs, mark: BufferMark) -> usize {
    buffer_bytes_noting(s, mark, |_| {})
}

/// [`buffer_bytes_since`] over the old generation: each blob held elsewhere too is noted in
/// `held` (kept sorted by blob address), for [`settle_held_blobs`] to count once this heap is
/// all that holds it. A blob shared when a tenure measured it can be dropped by its other
/// holders later — a sender lets go of what it sent — and then die here: counted 0 and never
/// looked at again, the old generation's dead blobs could grow without bound before the object
/// count called a major. Costs nothing over `buffer_bytes_since` when no blob is shared.
pub(super) fn old_buffer_bytes_since(
    s: &Slabs,
    mark: BufferMark,
    held: &mut Vec<HeldBlob>,
) -> usize {
    let noted = held.len();
    let bytes = buffer_bytes_noting(s, mark, |entry| held.push(entry));
    if held.len() > noted {
        held.sort_unstable_by_key(|entry| entry.address);
    }
    bytes
}

/// The two measures' one walk: an owned blob counts, a blob held elsewhere too goes to
/// `note_held` (an empty one is skipped: there is nothing of it to count).
fn buffer_bytes_noting(s: &Slabs, mark: BufferMark, mut note_held: impl FnMut(HeldBlob)) -> usize {
    let vectors: usize = s.vectors[mark.vectors..]
        .iter()
        .map(VecStore::buffer_bytes)
        .sum();
    let mut strings = 0usize;
    for (index, string) in s.strings.iter().enumerate().skip(mark.strings) {
        match string.shared_blob() {
            None => strings += string.buffer_bytes(),
            Some(blob) => {
                strings += owned_blob_bytes(blob);
                if Arc::strong_count(blob) > 1 && !blob.is_empty() {
                    note_held(HeldBlob::new(blob, HeldSlot::String(index)));
                }
            }
        }
    }
    let mut bytes = 0usize;
    for (index, blob) in s.bytes.iter().enumerate().skip(mark.bytes) {
        bytes += owned_blob_bytes(blob);
        if Arc::strong_count(blob) > 1 && !blob.is_empty() {
            note_held(HeldBlob::new(blob, HeldSlot::Bytes(index)));
        }
    }
    vectors + strings + bytes
}

/// A blob's length when the one holding it is the only holder, else 0: one held elsewhere too
/// (a global, another process, a message) is not this heap's to free.
pub(super) fn owned_blob_bytes(blob: &Arc<SharedBlob>) -> usize {
    if Arc::strong_count(blob) == 1 {
        blob.len()
    } else {
        0
    }
}

/// An old-generation slot holding a blob that something outside the old generation held too
/// when the collector measured it ([`old_buffer_bytes_since`]). The old generation is
/// append-only between majors, so the slot keeps naming the same blob until the next major,
/// which measures afresh; `address` is the blob's, so the slots that share one blob sit
/// together in the sorted list.
#[derive(Clone, Copy, Debug)]
pub(super) struct HeldBlob {
    address: usize,
    slot: HeldSlot,
}

#[derive(Clone, Copy, Debug)]
enum HeldSlot {
    Bytes(usize),
    String(usize),
}

impl HeldBlob {
    fn new(blob: &Arc<SharedBlob>, slot: HeldSlot) -> Self {
        HeldBlob {
            address: Arc::as_ptr(blob) as usize,
            slot,
        }
    }

    fn blob<'slabs>(&self, s: &'slabs Slabs) -> &'slabs Arc<SharedBlob> {
        let blob = match self.slot {
            HeldSlot::Bytes(index) => &s.bytes[index],
            HeldSlot::String(index) => s.strings[index]
                .shared_blob()
                .expect("a noted string slot holds a shared blob until the next major"),
        };
        debug_assert_eq!(
            Arc::as_ptr(blob) as usize,
            self.address,
            "a noted old-generation slot names another blob: the old generation moved without a major"
        );
        blob
    }
}

/// The bytes of the noted blobs ([`HeldBlob`]) that the old generation has become the one
/// holder of, each counted once however many of its slots hold it; those leave `held`, the
/// rest stay noted. A blob also held by the nursery is not settled: it settles at a later
/// tenure, when the young slot has died or been tenured into a slot of its own. O(`held`), one
/// refcount read per blob; the collector skips it when no old blob is noted, which is every
/// process that reads no blob from a global or a message.
pub(super) fn settle_held_blobs(s: &Slabs, held: &mut Vec<HeldBlob>) -> usize {
    let mut settled = 0usize;
    let mut kept = 0usize;
    let mut start = 0usize;
    while start < held.len() {
        let address = held[start].address;
        let holders = held[start..]
            .iter()
            .take_while(|entry| entry.address == address)
            .count();
        let blob = held[start].blob(s);
        if Arc::strong_count(blob) == holders {
            settled = settled.saturating_add(blob.len());
        } else {
            held.copy_within(start..start + holders, kept);
            kept += holders;
        }
        start += holders;
    }
    held.truncate(kept);
    settled
}

/// Everything a slab set holds, in bytes: [`slab_capacity_bytes`] plus what the entries
/// own outside the slabs — spilled vector buffers, map and frame arrays, string text and
/// shared blobs, ropes. A shared blob counts in full in every heap that holds it, since
/// each holder keeps it alive, and **once** in each, however many strings of that heap are it;
/// so does an append buffer (ADR-511), whatever number of vectors look into it. `counted`
/// holds those already in the sum, the heap's other generation's too. (Counted
/// for every string, a process loading modules was said to hold 9,556,421 MiB, and was the one
/// stopped whatever it held.) **O(entries)**, so it is for a rare question — which
/// process to stop under memory pressure ([`crate::process::pressure`]) — never a hot path.
pub(super) fn owned_bytes(s: &Slabs, counted: &mut std::collections::HashSet<*const ()>) -> usize {
    use std::mem::size_of;
    let mut first_of = |buffer: *const ()| counted.insert(buffer);
    let vectors: usize = s
        .vectors
        .iter()
        .map(|vector| match vector {
            VecStore::Shared { buf, .. } if !first_of(Arc::as_ptr(buf).cast()) => 0,
            _ => vector.buffer_bytes(),
        })
        .sum();
    let maps: usize = s
        .maps
        .iter()
        .map(|node| {
            let data = if node.data.spilled() {
                node.data.capacity() * size_of::<(Value, Value)>()
            } else {
                0
            };
            let children = if node.children.spilled() {
                node.children.capacity() * size_of::<MapId>()
            } else {
                0
            };
            data + children
        })
        .sum();
    let mut blob_once = |blob: &Arc<SharedBlob>| {
        if first_of(Arc::as_ptr(blob).cast()) {
            blob.len()
        } else {
            0
        }
    };
    let strings: usize = s
        .strings
        .iter()
        .map(|string| match string.shared_blob() {
            Some(blob) => blob_once(blob),
            None => string.buffer_bytes(),
        })
        .sum();
    let bytes: usize = s.bytes.iter().map(&mut blob_once).sum();
    let ropes: usize = s.ropes.iter().map(|rope| rope.len_bytes()).sum();
    let envs: usize = s
        .envs
        .iter()
        .map(|frame| {
            if frame.vars.spilled() {
                frame.vars.capacity() * size_of::<(Symbol, Value)>()
            } else {
                0
            }
        })
        .sum();
    slab_capacity_bytes(s) + vectors + maps + strings + bytes + ropes + envs
}

/// A **cheap** stand-in for retained capacity, in slab elements, for the park-time gate.
///
/// [`slab_capacity_bytes`] sums eleven `capacity()` fields per generation and multiplies each
/// by a size — ~25 ns, which is nothing once, and everything on a path that runs on every
/// park. `ring` parks a million times: the full sum cost it **+4.6%** while the trims it
/// gated cost nothing measurable. Three element counts from the nursery track growth just as
/// well for a heuristic (pairs, vectors and env frames are what a working set is made of),
/// and the trim itself still measures real bytes.
#[inline]
pub(super) fn park_trim_probe(s: &Slabs) -> usize {
    s.pairs.capacity() + s.vectors.capacity() + s.envs.capacity()
}

/// Hand every slab's unused capacity back to the allocator.
pub(super) fn shrink_slabs(s: &mut Slabs) {
    s.pairs.shrink_to_fit();
    s.vectors.shrink_to_fit();
    s.maps.shrink_to_fit();
    s.strings.shrink_to_fit();
    s.bigints.shrink_to_fit();
    s.decimals.shrink_to_fit();
    s.ratios.shrink_to_fit();
    s.bytes.shrink_to_fit();
    s.ropes.shrink_to_fit();
    s.closures.shrink_to_fit();
    s.natives.shrink_to_fit();
    s.envs.shrink_to_fit();
}

/// Byte-weighted footprint of a [`Slabs`] (`Σ slab.len() * size_of::<elem>`) —
/// the slab arrays themselves, not nested/shared content (inner spilled vectors,
/// string bytes, `Arc`-shared ropes/blobs). A comparative figure, not exact RSS.
/// Counts `natives` too (unlike [`slab_live_count`]). Backs [`Heap::local_bytes`].
///
/// **O(1)** — no per-element walk, because [`Heap::local_bytes`] is republished on
/// every `receive` park. A process with large spilled vectors therefore under-reports
/// `:memory` by their buffer bytes, acceptable for a comparative figure (the hard
/// memory cap uses the global allocator counter, not this).
pub(super) fn slab_bytes(s: &Slabs) -> usize {
    use std::mem::size_of;
    s.pairs.len() * size_of::<(Value, Value)>()
        + s.vectors.len() * size_of::<VecStore>()
        + s.maps.len() * size_of::<MapNode>()
        + s.strings.len() * size_of::<LocalString>()
        + s.bigints.len() * size_of::<num_bigint::BigInt>()
        + s.decimals.len() * size_of::<bigdecimal::BigDecimal>()
        + s.ratios.len() * size_of::<num_rational::BigRational>()
        + s.bytes.len() * size_of::<Arc<SharedBlob>>()
        + s.ropes.len() * size_of::<ropey::Rope>()
        + s.closures.len() * size_of::<Closure>()
        + s.natives.len() * size_of::<NativeFn>()
        + s.envs.len() * size_of::<EnvFrame>()
}

/// What one unit of a shared generation's size stands for, in bytes of data. The trigger's
/// floor and thresholds are counts of closures; at this weight the default floor of 4096
/// is 128 MiB of data. A cycle is not free: it copies what is live and resets every native
/// arm (the code epoch moves), so every process then compiles its hot functions again and
/// waits its turn at the one JIT module. A server whose handler hands 40 KB of its own data
/// to four spawned workers measured, over 20 000 requests (2026-12-29):
///
/// | a unit | cycles | total  | 99th percentile | held    |
/// |--------|--------|--------|-----------------|---------|
/// | 8 KiB  | 82     | 10.3 s | 59 ms           | 94 MiB  |
/// | 32 KiB | 18     | 5.7 s  | 5.1 ms          | 210 MiB |
///
/// and 5.5 s at 3.5 ms with no cycle at all (and 2.3 GB held: KI-474). So data piles up to
/// over a hundred megabytes before it is worth a cycle, until a cycle of data alone stops
/// moving code (ADR-1031). At a kilobyte a unit, an ordinary program's code lists alone
/// crossed the floor and cycles ran where none had (a hot receive loop fell out of native
/// code mid-test).
pub(super) const RT_UNIT_BYTES: usize = 32 * 1024;
/// A cons cell in the shared region: two values.
const RT_PAIR_BYTES: usize = 16;
/// A map node in the shared region, as an estimate: its header and a few entries.
const RT_MAP_NODE_BYTES: usize = 96;

/// Append-only code slabs for the shared RUNTIME region. `boxcar::Vec` gives
/// lock-free reads that return stable references (existing elements never move
/// or free as the vector grows), so process threads read closure bodies without
/// locking while another process `def`s new code.
#[derive(Default)]
pub(super) struct CodeSlabs {
    pub(super) pairs: boxcar::Vec<(Value, Value)>,
    pub(super) vectors: boxcar::Vec<VecStore>,
    /// Bytes this generation holds in data whose size its slab counts do not show: a
    /// vector's items, a string's text, a blob (shared, and kept alive from here). Read by
    /// [`size_units`](Self::size_units). Counted where such a value is pushed.
    pub(super) payload_bytes: std::sync::atomic::AtomicUsize,
    pub(super) maps: boxcar::Vec<MapNode>,
    pub(super) strings: boxcar::Vec<LocalString>,
    /// Bignums `def`'d into a global / baked as a literal into shared RUNTIME
    /// code (mirrors `strings`). Immutable, holds no handles; append-only.
    pub(super) bigints: boxcar::Vec<num_bigint::BigInt>,
    /// Decimals `def`'d into a global / baked as a literal into shared RUNTIME
    /// code (mirrors `bigints`). Immutable, holds no handles; append-only.
    pub(super) decimals: boxcar::Vec<bigdecimal::BigDecimal>,
    /// Rationals `def`'d into a global / baked as a literal into shared RUNTIME
    /// code (mirrors `decimals`). Immutable, holds no handles; append-only.
    pub(super) ratios: boxcar::Vec<num_rational::BigRational>,
    /// Raw bytes `def`'d into a global / captured by a promoted closure (mirrors
    /// `bigints`). Byte-clean `Arc<SharedBlob>`, never read as UTF-8.
    /// Append-only; the Arc is shared, not copied.
    pub(super) bytes: boxcar::Vec<Arc<SharedBlob>>,
    /// Ropes `def`'d into a global (shared read-only across this runtime's
    /// processes). A `ropey::Rope` is `Send + Sync` and immutable-by-construction
    /// here (every edit makes a fresh LOCAL rope), so sharing one by handle is
    /// sound. Append-only like the rest of this region.
    pub(super) ropes: boxcar::Vec<ropey::Rope>,
    /// `OnceLock`-wrapped so `promote` can **reserve a slot, then fill it** — the
    /// append-only `boxcar` can't write-back the way the GC's mutable slabs do, so
    /// a *cyclic* promote (a closure whose captured scope binds the closure itself,
    /// e.g. `(let (g (fn () g)) g)` or mutually-recursive `letrec` closures) would
    /// otherwise recurse forever → SIGSEGV. Reserve-then-fill lets the recursion
    /// resolve the back-edge to the reserved handle. Each cell is set exactly once
    /// before the handle is ever published, so reads (`get().unwrap()`) never race.
    pub(super) closures: boxcar::Vec<OnceLock<Closure>>,
    /// Captured environments of promoted closures. A closure defined *inside a
    /// function call* (not at top level) closes over a local scope; promoting it
    /// for sharing copies that scope here so it resolves in any process. Frozen
    /// once promoted (read-only), so append-only is sound. `OnceLock`-wrapped for
    /// the same reserve-then-fill cycle break as `closures` above.
    pub(super) envs: boxcar::Vec<OnceLock<EnvFrame>>,
    /// Where each `boxcar` bucket of [`Self::vectors`] keeps its `VecStore`s, so native
    /// code can index a RUNTIME vector without the `brood_rt_vector_ref` callback (the
    /// `matmul` lever, `docs/compute-frontier.md` 2026-10-25). Entry `b` is the address the
    /// bucket's first `VecStore` would have, or 0 until the callback has read a vector in
    /// that bucket and noted it ([`Self::note_vector`]). Written once per bucket and never
    /// changed: a bucket never moves, and a generation that is replaced is a fresh
    /// `CodeSlabs` with its own table (every replacement bumps `gen_version`).
    #[cfg(feature = "jit")]
    pub(super) vec_buckets: [std::sync::atomic::AtomicUsize; RT_VEC_BUCKETS],
}

/// Buckets a RUNTIME vector index can fall in: handle indices are below `2^32`, and
/// `⌊log2(2^32 + 32)⌋ − 5` is 27.
#[cfg(feature = "jit")]
pub(crate) const RT_VEC_BUCKETS: usize = 28;

/// `boxcar` 0.2.14's location of index `i` (`buckets.rs`, `SKIPPED_BUCKETS = 5`): bucket
/// `⌊log2(i + 32)⌋ − 5`, at offset `i + 32 − 2^⌊log2(i + 32)⌋`. The JIT computes the same
/// thing inline (`jit_lower/emit.rs`, `shared_vec_slot`). [`rt_vec_entry_stride`] checks
/// it against a real `boxcar::Vec` before native code may rely on it.
#[cfg(feature = "jit")]
#[inline]
pub(crate) fn rt_vec_location(i: usize) -> (usize, usize) {
    let inner = i + 32;
    let log = (usize::BITS - 1 - inner.leading_zeros()) as usize;
    (log - 5, inner - (1 << log))
}

/// The distance between two consecutive `VecStore`s in a `boxcar` bucket, or `None` when
/// [`rt_vec_location`] does not describe this build's `boxcar`, in which case native code
/// keeps the callback for every RUNTIME vector. Asked once per process: the answer is a
/// fact about the binary.
#[cfg(feature = "jit")]
pub(crate) fn rt_vec_entry_stride() -> Option<usize> {
    static STRIDE: OnceLock<Option<usize>> = OnceLock::new();
    *STRIDE.get_or_init(|| {
        // Enough entries to span the first four buckets (32 + 64 + 128 + some of 256).
        const N: usize = 300;
        let probe: boxcar::Vec<VecStore> = boxcar::Vec::new();
        for _ in 0..N {
            probe.push(VecStore::from_vec(Vec::new()));
        }
        let addr = |i: usize| &probe[i] as *const VecStore as usize;
        let stride = addr(1).checked_sub(addr(0))?;
        if stride < std::mem::size_of::<VecStore>() {
            return None;
        }
        // The first index of each bucket, by the same formula, is its base.
        let mut first = [usize::MAX; RT_VEC_BUCKETS];
        for i in 0..N {
            let (b, off) = rt_vec_location(i);
            if off == 0 {
                first[b] = i;
            }
        }
        for i in 0..N {
            let (b, off) = rt_vec_location(i);
            if first[b] == usize::MAX || addr(i) != addr(first[b]) + off * stride {
                return None;
            }
        }
        Some(stride)
    })
}

impl CodeSlabs {
    /// Count `bytes` of data pushed into this generation (see `payload_bytes`).
    #[inline]
    pub(super) fn note_payload(&self, bytes: usize) {
        self.payload_bytes
            .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
    }

    /// The size of this generation, for the collector's trigger: its closures, plus a unit
    /// for each [`RT_UNIT_BYTES`] of data. The trigger counted closures alone, which is
    /// right for code and blind to data: a global rebound to a fresh large value, or a
    /// large value a `spawn` captures (ADR-908), grew the region with no closure, and
    /// nothing ever reclaimed it (KI-474).
    pub(super) fn size_units(&self) -> usize {
        let data = self.pairs.count() * RT_PAIR_BYTES
            + self.maps.count() * RT_MAP_NODE_BYTES
            + self
                .payload_bytes
                .load(std::sync::atomic::Ordering::Relaxed);
        self.closures.count() + data / RT_UNIT_BYTES
    }

    /// Record where vector `i`'s bucket keeps its `VecStore`s, if that is not known yet —
    /// called by the callback after it has read vector `i`, so the next read of any vector
    /// in the same bucket stays in native code.
    #[cfg(feature = "jit")]
    pub(super) fn note_vector(&self, i: usize) {
        use std::sync::atomic::Ordering;
        let Some(stride) = rt_vec_entry_stride() else {
            return;
        };
        let (b, off) = rt_vec_location(i);
        let Some(cell) = self.vec_buckets.get(b) else {
            return;
        };
        if cell.load(Ordering::Relaxed) != 0 {
            return;
        }
        if let Some(store) = self.vectors.get(i) {
            let base = store as *const VecStore as usize - off * stride;
            cell.store(base, Ordering::Release);
        }
    }

    /// True if this generation holds no code — every slab empty. Aging may only
    /// start a new generation in a slot that is empty (its previous generation
    /// fully reclaimed), so a fresh gen's handle indices can't collide with a
    /// stale generation's still-live handles (the 2-versions-max rule, ADR-091).
    pub(super) fn is_empty(&self) -> bool {
        self.pairs.count() == 0
            && self.vectors.count() == 0
            && self.maps.count() == 0
            && self.strings.count() == 0
            && self.bigints.count() == 0
            && self.decimals.count() == 0
            && self.ratios.count() == 0
            && self.bytes.count() == 0
            && self.ropes.count() == 0
            && self.closures.count() == 0
            && self.envs.count() == 0
    }
}

#[cfg(all(test, feature = "jit"))]
mod vecstore_layout_tests {
    use super::*;

    /// Native code finds a RUNTIME vector's `VecStore` by `rt_vec_location` and a bucket
    /// base (`shared_vec_slot`), so the formula must place every index exactly where
    /// `boxcar` does — far past the 300-entry startup probe, across a dozen buckets. A
    /// `boxcar` upgrade that changes its layout fails here and in `rt_vec_entry_stride`,
    /// which then keeps every RUNTIME read on the callback.
    ///
    /// The vector holds `VecStore`s and steps by the stride the startup check measured, as
    /// native code does: a `boxcar` entry carries its own `active` flag beside the value, so
    /// the step is not `size_of` the element — a `u64` vector stepping by 8 failed at index 1,
    /// where the entry is 16 bytes on.
    #[test]
    fn the_shared_vector_location_is_where_boxcar_puts_it() {
        let stride =
            rt_vec_entry_stride().expect("the startup self-check must accept this build's boxcar");
        const N: usize = 100_000;
        let v: boxcar::Vec<VecStore> = boxcar::Vec::new();
        for _ in 0..N {
            v.push(VecStore::from_vec(Vec::new()));
        }
        let addr = |i: usize| &v[i] as *const VecStore as usize;
        let mut first = [usize::MAX; RT_VEC_BUCKETS];
        for i in 0..N {
            let (b, off) = rt_vec_location(i);
            if off == 0 {
                first[b] = i;
            }
        }
        for i in 0..N {
            let (b, off) = rt_vec_location(i);
            assert_eq!(
                addr(i),
                addr(first[b]) + off * stride,
                "index {i} (bucket {b})"
            );
        }
        // The largest handle index lands in the last bucket the table has room for.
        assert_eq!(rt_vec_location(u32::MAX as usize).0, RT_VEC_BUCKETS - 1);
    }
    use crate::core::value::Value;

    /// Pin the byte layout the JIT hardcodes for its inline small-vector read
    /// (`jit_lower.rs`): the `Inline` discriminant is 0, and `len`/`items` sit at
    /// the advertised offsets within a slot. A `#[repr(u8)]` layout drift (e.g.
    /// bumping `INLINE_VEC_CAP` or reordering fields) fails here rather than
    /// silently miscompiling every `nth`.
    #[test]
    fn vecstore_jit_layout() {
        let v = VecStore::Inline {
            len: 2,
            items: [Value::int(7), Value::int(9)],
        };
        let base = &v as *const VecStore as usize;
        // Discriminant byte at offset 0 (repr(u8), RFC 2195).
        // SAFETY: `v` is a live local; under `repr(u8)` its first byte is the initialised
        // discriminant, and only that byte is read.
        let tag = unsafe { *(base as *const u8) };
        assert_eq!(tag as i64, VecStore::JIT_INLINE_TAG, "Inline discriminant");
        if let VecStore::Inline { len, items } = &v {
            assert_eq!(
                len as *const u8 as usize - base,
                VecStore::JIT_LEN_OFF as usize,
                "Inline.len offset"
            );
            assert_eq!(
                items.as_ptr() as usize - base,
                VecStore::JIT_ITEMS_OFF as usize,
                "Inline.items offset"
            );
        }
        assert_eq!(
            std::mem::size_of::<VecStore>() as i64,
            VecStore::JIT_STRIDE,
            "slab stride"
        );
        // The JIT reads a Value element as 3 i64 words; the slab stride between
        // elements is `size_of::<Value>()`.
        assert_eq!(std::mem::size_of::<Value>(), 24, "Value stride");
        // Spill layout: discriminant 1 @0, cached ptr @8, cached len @16 — the
        // JIT's pointer-read path loads exactly these.
        let sp = VecStore::spill(vec![Value::int(1), Value::int(2), Value::int(3)]);
        let sbase = &sp as *const VecStore as usize;
        // SAFETY: as for `tag` — `sp` is a live local whose first byte is the discriminant.
        let stag = unsafe { *(sbase as *const u8) };
        assert_eq!(stag as i64, VecStore::JIT_SPILL_TAG, "Spill discriminant");
        if let VecStore::Spill { ptr, len, vec } = &sp {
            assert_eq!(
                ptr as *const *const Value as usize - sbase,
                VecStore::JIT_SPILL_PTR_OFF as usize,
                "Spill.ptr offset"
            );
            assert_eq!(
                len as *const u64 as usize - sbase,
                VecStore::JIT_SPILL_LEN_OFF as usize,
                "Spill.len offset"
            );
            assert_eq!(*ptr, vec.as_ptr(), "cached ptr matches the buffer");
            assert_eq!(*len as usize, vec.len(), "cached len matches");
        }
        // Shared layout (ADR-511): discriminant 2, and `ptr`/`len` exactly where Spill's are,
        // so the JIT's one pointer-read path serves both.
        let buf = AppendBuf::new(vec![Value::int(1), Value::int(2), Value::int(3)]);
        let sh = VecStore::shared(buf, 3);
        let hbase = &sh as *const VecStore as usize;
        // SAFETY: as for `tag` — `sh` is a live local whose first byte is the discriminant.
        let htag = unsafe { *(hbase as *const u8) };
        assert_eq!(htag as i64, VecStore::JIT_SHARED_TAG, "Shared discriminant");
        if let VecStore::Shared { ptr, len, buf } = &sh {
            assert_eq!(
                ptr as *const *const Value as usize - hbase,
                VecStore::JIT_SPILL_PTR_OFF as usize,
                "Shared.ptr offset"
            );
            assert_eq!(
                len as *const u64 as usize - hbase,
                VecStore::JIT_SPILL_LEN_OFF as usize,
                "Shared.len offset"
            );
            assert_eq!(*ptr, buf.as_ptr(), "cached ptr matches the buffer");
            assert_eq!(*len, 3, "cached len");
        }
    }
}

#[cfg(test)]
mod lazy_vec_tests {
    use super::LazyVec;

    /// One pointer until used, a `Vec` while used, and one pointer again once emptied and
    /// shrunk — the property the per-process floor counts on.
    #[test]
    fn a_lazy_slab_costs_a_pointer_until_used_and_after_it_empties() {
        assert_eq!(std::mem::size_of::<LazyVec<u64>>(), 8);
        let mut v: LazyVec<u64> = LazyVec::default();
        assert!(v.is_empty() && v.0.is_none() && v.capacity() == 0);
        assert!(
            LazyVec::<u64>::with_capacity(0).0.is_none(),
            "no box for a zero reserve"
        );
        v.push(7);
        v.push(8);
        assert_eq!((v.len(), v[1]), (2, 8));
        v[0] = 9;
        assert_eq!(&v[..], &[9, 8]);
        v.truncate(0);
        v.shrink_to_fit();
        assert!(v.0.is_none(), "an emptied slab gives its box back");
    }
}

#[cfg(test)]
mod park_trim_tests {
    use super::*;

    #[test]
    fn a_small_heap_trims_after_the_fixed_minimum() {
        assert!(!park_trim_due(63, 0));
        assert!(park_trim_due(64, 0));
        assert!(park_trim_due(100 + 64, 100));
    }

    #[test]
    fn a_large_growing_heap_trims_only_after_growing_by_half() {
        // the editor's case: 1M slots of capacity, growing a little per turn
        let mark = 1_000_000;
        assert!(!park_trim_due(mark + 64, mark));
        assert!(!park_trim_due(mark + 499_999, mark));
        assert!(park_trim_due(mark + 500_000, mark));
    }

    #[test]
    fn a_steadily_growing_heap_trims_logarithmically_often() {
        // grow by 1000 slots per park from 10K to 10M: count the trims
        let (mut probe, mut mark, mut trims) = (10_000usize, 10_000usize, 0);
        while probe < 10_000_000 {
            probe += 1000;
            if park_trim_due(probe, mark) {
                trims += 1;
                mark = probe;
            }
        }
        assert!(trims < 20, "{trims} trims growing 10K → 10M");
    }
}

#[cfg(test)]
mod room_tests {
    use super::{HEADROOM_FROM, Slabs, with_headroom};
    use crate::core::value::Value;

    /// A nursery that fills a little further than the last one did must not have to double:
    /// that copied the slab in the middle of a program's step. A small one gets no room.
    #[test]
    fn a_fresh_nursery_takes_a_fuller_cycle_without_doubling() {
        let mut last = Slabs::default();
        last.pairs.resize(40_000, (Value::int(1), Value::int(2)));
        let fresh = Slabs::with_room_like(&last);
        assert!(fresh.pairs.capacity() >= 48_000 && fresh.pairs.is_empty());
        assert!(fresh.pairs.capacity() < 2 * last.pairs.len());
        assert_eq!(with_headroom(HEADROOM_FROM - 1), HEADROOM_FROM - 1);
        assert_eq!(with_headroom(0), 0);
    }
}
