//! The copy machinery the minor and major collections share: the forwarding tables and
//! the `flush_*` deep copy of the live LOCAL graph into destination slabs. Free functions
//! so the recursion borrows the source and destination `Slabs` without tangling with the
//! `Heap`'s `&mut self`. Cycles (`letrec` env↔closure) terminate via the forwarding table:
//! a placeholder slot is reserved and `source → destination` recorded before recursing, so
//! a second hit returns the placeholder. A copy never reuses a slot index — it relocates
//! and drops — which is what keeps a stale handle detectable.
//!
//! **The source is owned by the collection** (a minor `mem::take`s the nursery, a major
//! takes the old generation) and dropped wholesale after it, so the source is borrowed
//! `&mut` and a survivor that owns a buffer — a string, a bignum, a spilled vector, a
//! closure — is MOVED out of its source slot rather than deep-copied. Sound because the
//! forwarding table is consulted before any source slot is read, so each slot is read
//! exactly once, on its first visit; every later reach of it — from the roots, from
//! `flush_nursery_old_refs`, from the remembered set — answers from the table and never
//! sees the emptied slot. Nothing reads a source slot's contents after the flush
//! (`with_capacity_like` reads capacities, the live counts read the destination).

use super::*;

/// Forwarding table for one slab kind: **source slab index → destination slab index**.
///
/// A dense `Vec`, not a hash map: the keys are slab indices — already dense, bounded by
/// the source slab's length — and hashing them was once the dominant cost of collection.
///
/// `NONE` marks "not yet copied". Sized from the source slab up front (see
/// [`FlushForward::for_source`]) so the common path is a bounds-checked load and a store,
/// with `set` growing defensively only if an index ever lands past the end.
#[derive(Default)]
pub(super) struct ForwardTable {
    to: Vec<u32>,
}

impl ForwardTable {
    /// Sentinel for an entry that has not been copied yet. A real destination index can
    /// never reach `u32::MAX` — the slab would have to hold 4 G objects first.
    const NONE: u32 = u32::MAX;

    /// A table covering `len` source slots, all unset.
    pub(super) fn with_len(len: usize) -> Self {
        Self {
            to: vec![Self::NONE; len],
        }
    }

    /// The destination index `src` was copied to, or `None` if it has not been copied.
    #[inline]
    pub(super) fn lookup(&self, src: u32) -> Option<u32> {
        match self.to.get(src as usize) {
            Some(&d) if d != Self::NONE => Some(d),
            _ => None,
        }
    }

    /// Record that source index `src` now lives at destination index `dst`.
    #[inline]
    pub(super) fn set(&mut self, src: u32, dst: u32) {
        let i = src as usize;
        if i >= self.to.len() {
            // Only reachable if a handle points past the source slab's length, which the
            // region/age guards should already exclude — grow rather than panic, and keep
            // the growth amortized so a run of them can't go quadratic.
            self.to.resize((i + 1).max(self.to.len() * 2), Self::NONE);
        }
        self.to[i] = dst;
    }
}

/// Where a collection sends each object it copies.
#[derive(Clone, Copy, Default)]
pub(super) enum Route {
    /// Into the young destination: a flip, whose survivors stay young.
    #[default]
    Young,
    /// Into the old destination: a major, and a minor that tenures everything it copies.
    Old,
    /// By age: a nursery object that already survived a collection (its index below its
    /// slab's mark, `AgedMarks`) goes to the old generation, one made since stays young.
    Aged(AgedMarks),
}

/// Per slab, how many leading nursery objects were there at the last minor collection: its
/// survivors, which a flip or an aging minor leaves at the front of the fresh nursery
/// (everything made since is appended after them).
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct AgedMarks {
    pub(crate) pairs: usize,
    pub(crate) vectors: usize,
    pub(crate) maps: usize,
    pub(crate) strings: usize,
    pub(crate) bigints: usize,
    pub(crate) decimals: usize,
    pub(crate) ratios: usize,
    pub(crate) bytes: usize,
    pub(crate) ropes: usize,
    pub(crate) closures: usize,
    pub(crate) envs: usize,
}

impl AgedMarks {
    /// Whether any slab has a survivor below its mark.
    pub(crate) fn any(&self) -> bool {
        self.pairs
            + self.vectors
            + self.maps
            + self.strings
            + self.bigints
            + self.decimals
            + self.ratios
            + self.bytes
            + self.ropes
            + self.closures
            + self.envs
            > 0
    }

    /// The marks for `slabs`: every object in it counts as having survived.
    pub(in crate::core::heap) fn all_of(slabs: &Slabs) -> Self {
        Self {
            pairs: slabs.pairs.len(),
            vectors: slabs.vectors.len(),
            maps: slabs.maps.len(),
            strings: slabs.strings.len(),
            bigints: slabs.bigints.len(),
            decimals: slabs.decimals.len(),
            ratios: slabs.ratios.len(),
            bytes: slabs.bytes.len(),
            ropes: slabs.ropes.len(),
            closures: slabs.closures.len(),
            envs: slabs.envs.len(),
        }
    }
}

/// The two places a collection copies into. A flip and a major use one of them; an aging
/// minor both (`Route::Aged`).
pub(super) struct Dests<'a> {
    pub(super) young: &'a mut Slabs,
    pub(super) old: &'a mut Slabs,
}

impl Dests<'_> {
    #[inline]
    pub(super) fn pick(&mut self, old: bool) -> &mut Slabs {
        if old { self.old } else { self.young }
    }
}

#[derive(Default)]
pub(super) struct FlushForward {
    /// The epochs stamped into survivor handles minted into the young and the old
    /// destination. Carried here rather than threaded through every `flush_*` signature.
    pub(super) young_epoch: u32,
    pub(super) old_epoch: u32,
    /// Which generation the *source* objects being copied live in: `false` =
    /// nursery (a minor), `true` = old (a major compaction). A `flush_*` copies a
    /// LOCAL handle only when its age matches; the other generation (and
    /// PRELUDE/RUNTIME) is left untouched.
    pub(super) src_old: bool,
    /// Where each copied object goes (`Route`).
    pub(super) route: Route,
    pub(super) pairs: ForwardTable,
    pub(super) vectors: ForwardTable,
    pub(super) maps: ForwardTable,
    pub(super) strings: ForwardTable,
    pub(super) bigints: ForwardTable,
    pub(super) decimals: ForwardTable,
    pub(super) ratios: ForwardTable,
    pub(super) bytes: ForwardTable,
    pub(super) ropes: ForwardTable,
    pub(super) closures: ForwardTable,
    pub(super) envs: ForwardTable,
}

/// A forwarding entry's top bit: the copy went to the old destination. The rest is its index
/// there; a slab never reaches 2^31 objects. Read through `FlushForward::entry_index` and
/// `FlushForward::entry_is_old`.
const FORWARD_OLD: u32 = 1 << 31;

impl FlushForward {
    /// A forwarding set sized for `src` — the generation this collection copies *out of*.
    ///
    /// Every forwarding key is an index into one of `src`'s slabs, so each table is
    /// allocated at exactly that slab's length and indexed directly. Sizing up front costs
    /// one `memset` per non-empty slab and removes hashing from the copy path entirely.
    pub(super) fn for_source(src: &Slabs) -> Self {
        Self {
            young_epoch: 0,
            old_epoch: 0,
            src_old: false,
            route: Route::Young,
            pairs: ForwardTable::with_len(src.pairs.len()),
            vectors: ForwardTable::with_len(src.vectors.len()),
            maps: ForwardTable::with_len(src.maps.len()),
            strings: ForwardTable::with_len(src.strings.len()),
            bigints: ForwardTable::with_len(src.bigints.len()),
            decimals: ForwardTable::with_len(src.decimals.len()),
            ratios: ForwardTable::with_len(src.ratios.len()),
            bytes: ForwardTable::with_len(src.bytes.len()),
            ropes: ForwardTable::with_len(src.ropes.len()),
            closures: ForwardTable::with_len(src.closures.len()),
            envs: ForwardTable::with_len(src.envs.len()),
        }
    }

    /// Does a `flush_*` copy this LOCAL handle? Only if its generation age matches
    /// the source space being collected; the other generation / shared regions are
    /// left in place.
    #[inline]
    pub(super) fn copies(&self, region: u8, is_old: bool) -> bool {
        region == LOCAL && is_old == self.src_old
    }

    /// Whether the source object at `index` of the slab whose aged mark `mark` picks goes to
    /// the old destination.
    #[inline]
    pub(super) fn to_old(&self, index: usize, mark: fn(&AgedMarks) -> usize) -> bool {
        match &self.route {
            Route::Young => false,
            Route::Old => true,
            Route::Aged(marks) => index < mark(marks),
        }
    }

    /// The forwarding entry for a copy at `index` of the destination `old` names.
    #[inline]
    pub(super) fn entry(index: usize, old: bool) -> u32 {
        index as u32 | if old { FORWARD_OLD } else { 0 }
    }

    /// The index in its destination of the copy a forwarding entry names.
    #[inline]
    pub(super) fn entry_index(entry: u32) -> usize {
        (entry & !FORWARD_OLD) as usize
    }

    /// Whether the copy a forwarding entry names went to the old destination.
    #[inline]
    pub(super) fn entry_is_old(entry: u32) -> bool {
        entry & FORWARD_OLD != 0
    }
}

/// Generate a `FlushForward::mint_*` that mints the handle of type `$id` a forwarding entry
/// names: tagged old or young by the entry's top bit and stamped with that destination's
/// epoch. One per handle kind — they differ only in the `Id` type.
macro_rules! mint_fn {
    ($name:ident, $id:ty) => {
        impl FlushForward {
            #[inline]
            pub(super) fn $name(&self, entry: u32) -> $id {
                let index = FlushForward::entry_index(entry);
                if FlushForward::entry_is_old(entry) {
                    <$id>::local_old_gen(index, self.old_epoch)
                } else {
                    <$id>::local_gen(index, self.young_epoch)
                }
            }
        }
    };
}

mint_fn!(mint_pair, PairId);
mint_fn!(mint_vector, VecId);
mint_fn!(mint_map, MapId);
mint_fn!(mint_string, StrId);
mint_fn!(mint_bigint, BigIntId);
mint_fn!(mint_decimal, DecimalId);
mint_fn!(mint_ratio, RatioId);
mint_fn!(mint_bytes, BytesId);
mint_fn!(mint_rope, RopeId);
mint_fn!(mint_closure, ClosureId);
mint_fn!(mint_env, EnvId);

/// Cold diagnostic for the GC copy phase: a LOCAL handle reachable from the GC
/// roots whose `index()` is past the **source** slab it would be copied from.
/// [`FlushForward::copies`] admits a handle by region + generation-age but *not*
/// by slab bound, so a stale (use-after-GC), foreign, or mis-tagged handle that
/// slips into the root set indexes the source slab out of bounds here. Rather
/// than the bare `Vec` slice panic — an opaque `index out of bounds` with no
/// provenance, and `<unknown>` frames in a release backtrace — name the handle
/// directly: kind, region, age, epoch, index, slab length, and which space this
/// pass collects (KI-2).
#[cold]
#[inline(never)]
pub(super) fn flush_oob(
    kind: &str,
    region: u8,
    is_old: bool,
    epoch: u32,
    idx: usize,
    len: usize,
    src_old: bool,
) -> ! {
    panic!(
        "GC flush: {kind} handle indexes the source slab out of bounds — \
         region={region} age={age} epoch={epoch} index={idx} slab_len={len}, \
         collecting {space}. A handle reachable from the GC roots is not a live \
         this-pass object (missed rooting / use-after-GC / foreign handle). \
         Re-run with BROOD_GC_VERIFY=1 to name the cell holding it.",
        age = if is_old { "old" } else { "young" },
        space = if src_old {
            "old-gen (major)"
        } else {
            "nursery (minor)"
        },
    );
}

/// Bounds-check a source-slab index during a flush, returning the index or
/// calling [`flush_oob`] with the handle's full provenance. Used in place of a
/// bare `slab[id.index()]` at every `flush_*` source access (the handle types
/// share `index`/`region`/`is_old`/`generation` but no trait, hence a macro).
macro_rules! flush_bound {
    ($slab:expr, $id:expr, $forward:expr, $kind:literal) => {{
        let idx = $id.index();
        let len = $slab.len();
        if idx >= len {
            flush_oob(
                $kind,
                $id.region(),
                $id.is_old(),
                $id.generation(),
                idx,
                len,
                $forward.src_old,
            );
        }
        idx
    }};
}

#[inline]
pub(super) fn flush_value(
    old: &mut Slabs,
    new: &mut Dests,
    forward: &mut FlushForward,
    v: Value,
) -> Value {
    // An atom (a number, a symbol, `nil`…), or a handle this pass does not collect (the
    // other generation, PRELUDE/RUNTIME), is its own copy: answered here, before the
    // stack-depth check and the call. A vector of floats (a game's skinning palette, a
    // mesh's positions) is almost all atoms, and walking each one through the whole
    // path cost ~8 ns an element: 445k surviving floats were 6 ms of one minor
    // collection's pause, about 1 ms with this (womanblend's course, 2026-12-02).
    // `heap_handle` lists every kind without a `_` arm, so a new handle
    // kind cannot be passed over here unseen; `flush_value_grown` copies exactly the
    // handles this admits.
    match v.heap_handle() {
        Some(handle) if forward.copies(handle.region(), handle.is_old()) => {
            // Deep-car-nesting guard — see `WALKER_RED_ZONE`. The GC copies live values
            // at every collection, so a deep value must survive the walk regardless of
            // how much native stack the collecting thread has left.
            crate::stack::maybe_grow(WALKER_RED_ZONE, WALKER_STACK_CHUNK, || {
                flush_value_grown(old, new, forward, v)
            })
        }
        _ => v,
    }
}

pub(super) fn flush_value_grown(
    old: &mut Slabs,
    new: &mut Dests,
    forward: &mut FlushForward,
    v: Value,
) -> Value {
    match v.unpack() {
        ValueRef::Pair(id) if forward.copies(id.region(), id.is_old()) => {
            Value::pair(flush_pair(old, new, forward, id))
        }
        ValueRef::Vector(id) if forward.copies(id.region(), id.is_old()) => {
            Value::vector(flush_vector(old, new, forward, id))
        }
        // A range is backed by a `[lo hi step]` vector — forward it exactly like
        // a vector, keeping the `Range` wrapper.
        ValueRef::Range(id) if forward.copies(id.region(), id.is_old()) => {
            Value::range(flush_vector(old, new, forward, id))
        }
        // A seq-view is backed by a `[source xform]` vector — `flush_vector`
        // recurses into the elements (forwarding the source + transducer), so
        // forward it like a vector and keep the `SeqView` wrapper.
        ValueRef::SeqView(id) if forward.copies(id.region(), id.is_old()) => {
            Value::seqview(flush_vector(old, new, forward, id))
        }
        // Map, set and failure share one CHAMP store — forward the trie once and
        // re-wrap in whichever kind came in (`champ_rewrap`).
        ValueRef::Map(id)
        | ValueRef::Set(id)
        | ValueRef::Failure(id)
        | ValueRef::Record { fields: id, .. }
        | ValueRef::Opaque { fields: id, .. }
            if forward.copies(id.region(), id.is_old()) =>
        {
            crate::core::value::champ_rewrap(v, flush_map(old, new, forward, id))
        }
        ValueRef::Str(id) if forward.copies(id.region(), id.is_old()) => {
            Value::str_(flush_string(old, new, forward, id))
        }
        ValueRef::BigInt(id) if forward.copies(id.region(), id.is_old()) => {
            Value::bigint(flush_bigint(old, new, forward, id))
        }
        ValueRef::Decimal(id) if forward.copies(id.region(), id.is_old()) => {
            Value::decimal(flush_decimal(old, new, forward, id))
        }
        ValueRef::Ratio(id) if forward.copies(id.region(), id.is_old()) => {
            Value::ratio(flush_ratio(old, new, forward, id))
        }
        ValueRef::Bytes(id) if forward.copies(id.region(), id.is_old()) => {
            Value::bytes(flush_bytes(old, new, forward, id))
        }
        ValueRef::Rope(id) if forward.copies(id.region(), id.is_old()) => {
            Value::rope(flush_rope(old, new, forward, id))
        }
        ValueRef::Fn(id) if forward.copies(id.region(), id.is_old()) => {
            Value::func(flush_closure(old, new, forward, id))
        }
        ValueRef::Macro(id) if forward.copies(id.region(), id.is_old()) => {
            Value::macro_(flush_closure(old, new, forward, id))
        }
        // Atoms, shared (PRELUDE/RUNTIME), and LOCAL handles of the *other*
        // generation are left unchanged (no copy this pass).
        _ => v,
    }
}

pub(super) fn flush_pair(
    old: &mut Slabs,
    new: &mut Dests,
    forward: &mut FlushForward,
    id: PairId,
) -> PairId {
    if let Some(new_idx) = forward.pairs.lookup(id.index() as u32) {
        return forward.mint_pair(new_idx);
    }
    // Walk the cdr spine **iteratively** so a long proper list doesn't recurse its
    // length deep (a `(cons …)` chain of 100k would overflow the native stack —
    // the same reason `promote_list` is iterative). Recursion is bounded to
    // element *nesting* via `flush_value` on each car, in phase 2.
    //
    // Phase 1: reserve a fresh slot for every not-yet-copied LOCAL pair along the
    // spine (so cycles/shared tails through any car resolve to the placeholder),
    // and flush the spine's terminal (a non-pair tail, or the handle a shared/
    // already-copied cell joins).
    let mut spine: Vec<(usize, bool, Value)> = Vec::new(); // (new slot, to old, original car)
    let mut cur = Value::pair(id);
    let tail = loop {
        match cur.unpack() {
            ValueRef::Pair(p) if forward.copies(p.region(), p.is_old()) => {
                let key = p.index() as u32;
                if let Some(n) = forward.pairs.lookup(key) {
                    break Value::pair(forward.mint_pair(n));
                }
                let (car, cdr) = old.pairs[flush_bound!(old.pairs, p, forward, "pair")];
                let to_old = forward.to_old(p.index(), |marks| marks.pairs);
                let dest = new.pick(to_old);
                let new_idx = dest.pairs.len();
                dest.pairs.push((Value::nil(), Value::nil()));
                forward.pairs.set(key, FlushForward::entry(new_idx, to_old));
                spine.push((new_idx, to_old, car));
                cur = cdr;
            }
            // Nil / atom / dotted non-pair tail / PRELUDE/RUNTIME pair: flush it
            // (cheap, no spine recursion) and stop.
            other => break flush_value(old, new, forward, other),
        }
    };
    // Phase 2: flush each car and wire the cdrs, walking the spine in reverse so
    // each cell's cdr is the already-built next handle. Car flushes see the full
    // spine in `forward`, so a car cycling back into the list resolves correctly.
    let mut next = tail;
    for &(new_idx, to_old, car) in spine.iter().rev() {
        let new_car = flush_value(old, new, forward, car);
        new.pick(to_old).pairs[new_idx] = (new_car, next);
        next = Value::pair(forward.mint_pair(FlushForward::entry(new_idx, to_old)));
    }
    match next.unpack() {
        ValueRef::Pair(pid) => pid,
        _ => unreachable!("the spine always has at least the head pair"),
    }
}

pub(super) fn flush_vector(
    old: &mut Slabs,
    new: &mut Dests,
    forward: &mut FlushForward,
    id: VecId,
) -> VecId {
    let key = id.index() as u32;
    if let Some(new_idx) = forward.vectors.lookup(key) {
        return forward.mint_vector(new_idx);
    }
    // Reserve the destination slot and record the forwarding *before* flushing
    // elements (so shared/repeated references to this vector resolve to the
    // placeholder). The survivor is moved out of its source slot (see the module doc):
    // a spilled vector rewrites its elements in its own buffer and is re-wrapped
    // (`VecStore::spill` re-derives the cached pointer, which the buffer keeps), so it
    // costs no allocation and no copy; an inline one is rebuilt in place.
    let src_idx = flush_bound!(old.vectors, id, forward, "vector");
    let source = std::mem::replace(
        &mut old.vectors[src_idx],
        VecStore::Inline {
            len: 0,
            items: [Value::nil(); INLINE_VEC_CAP],
        },
    );
    let to_old = forward.to_old(src_idx, |marks| marks.vectors);
    let dest = new.pick(to_old);
    let new_idx = dest.vectors.len();
    dest.vectors.push(VecStore::Inline {
        len: 0,
        items: [Value::nil(); INLINE_VEC_CAP],
    });
    let entry = FlushForward::entry(new_idx, to_old);
    forward.vectors.set(key, entry);
    let store = match source {
        VecStore::Spill { mut vec, .. } => {
            for i in 0..vec.len() {
                let x = vec[i];
                vec[i] = flush_value(old, new, forward, x);
            }
            VecStore::spill(vec)
        }
        // An append buffer (ADR-511). The last vector over it takes it and rewrites its own
        // elements in place, cut to its length (the slots past it were longer vectors', now
        // dead) with the spare capacity kept for its next `conj`. While another vector still
        // holds it, this one copies its elements out, so the buffer that one reads is never
        // rewritten under it — and the newest vector over the buffer, the one a `conj` loop
        // is building, copies into a buffer as roomy as the old, or the garbage versions
        // behind it in the nursery would make every collection cost it its room.
        VecStore::Shared { len, buf, .. } => match AppendBuf::into_unique(buf, len as usize) {
            Ok(mut items) => {
                for i in 0..items.len() {
                    let x = items[i];
                    items[i] = flush_value(old, new, forward, x);
                }
                VecStore::shared(AppendBuf::new(items), len as usize)
            }
            Err(buf) => {
                let newest = buf.claimed() == len as usize;
                let capacity = buf.capacity();
                let shared = VecStore::shared(buf, len as usize);
                let source = shared.as_slice();
                if newest {
                    let mut items = Vec::with_capacity(capacity);
                    for &x in source {
                        items.push(flush_value(old, new, forward, x));
                    }
                    VecStore::shared(AppendBuf::new(items), len as usize)
                } else {
                    VecStore::from_flushed(source.len(), |i| {
                        flush_value(old, new, forward, source[i])
                    })
                }
            }
        },
        // A vector in the source's arena goes into the destination's: its items are copied
        // out of an arena dropped with the source slabs. Room first, then each item flushed
        // into it — the flushes may bump more of the arena, whose chunks never move.
        VecStore::Arena { ptr, len } => {
            let len = len as usize;
            let room = new.pick(to_old).vec_arena.alloc(len);
            for i in 0..len {
                // SAFETY: `ptr` holds `len` written items of the source arena, alive until
                // the source slabs are dropped after the collection; `room` is `len` items
                // of the destination's arena, written once each here.
                unsafe {
                    let x = *ptr.add(i);
                    room.add(i).write(flush_value(old, new, forward, x));
                }
            }
            VecStore::Arena {
                ptr: room,
                len: len as u64,
            }
        }
        inline => {
            let items = inline.as_slice();
            VecStore::from_flushed(items.len(), |i| flush_value(old, new, forward, items[i]))
        }
    };
    let dest = new.pick(to_old);
    dest.vectors[new_idx] = store;
    dest.note_vector(new_idx, to_old);
    forward.mint_vector(entry)
}

/// [`flush_leaf!`]'s `take`: move the leaf out, leaving its default in the source slot.
fn take_leaf<T: Default>(slot: &mut T) -> T {
    std::mem::take(slot)
}

/// [`flush_leaf!`]'s `move`, for a byte blob: the `Arc` itself moved out, the runtime's empty
/// blob left in the slot. A clone would hold the blob twice until the source space is freed
/// (by the reclaimer, later), and the collector, measuring right after, would take a blob this
/// heap alone holds for one held elsewhere (`slabs::buffer_bytes_since` counts only the
/// former).
fn move_blob(
    slot: &mut std::sync::Arc<crate::core::blob::SharedBlob>,
) -> std::sync::Arc<crate::core::blob::SharedBlob> {
    std::mem::replace(slot, crate::core::blob::SharedBlob::empty())
}

/// Flush one LOCAL **leaf** — a value with nothing inside it to forward: move it into the
/// new slab on the first visit, answer from the forwarding map on every later one. The
/// LOCAL twin of `gc_runtime`'s `flush_rt_leaf!`.
///
/// `take` leaves its default in the source slot (see the module doc: the slot is never
/// read again), so a string keeps its buffer, its cached char length and — for a Shared
/// one — its `SharedBlob` identity, and a bigint, decimal or ratio its digits, with no
/// copy. `move` is for a byte blob, which has no default: its `Arc<SharedBlob>` is moved out and
/// the runtime's empty blob left (`move_blob`).
macro_rules! flush_leaf {
    ($name:ident, $slab:ident, $id:ty, $mint:ident, $what:literal, take) => {
        flush_leaf!(@body $name, $slab, $id, $mint, $what, take_leaf);
    };
    ($name:ident, $slab:ident, $id:ty, $mint:ident, $what:literal, move) => {
        flush_leaf!(@body $name, $slab, $id, $mint, $what, move_blob);
    };
    (@body $name:ident, $slab:ident, $id:ty, $mint:ident, $what:literal, $extract:ident) => {
        pub(super) fn $name(
            old: &mut Slabs,
            new: &mut Dests,
            forward: &mut FlushForward,
            id: $id,
        ) -> $id {
            let key = id.index() as u32;
            if let Some(new_idx) = forward.$slab.lookup(key) {
                return forward.$mint(new_idx);
            }
            let source_index = flush_bound!(old.$slab, id, forward, $what);
            let leaf = ($extract)(&mut old.$slab[source_index]);
            let to_old = forward.to_old(source_index, |marks| marks.$slab);
            let dest = new.pick(to_old);
            let new_idx = dest.$slab.len();
            dest.$slab.push(leaf);
            let entry = FlushForward::entry(new_idx, to_old);
            forward.$slab.set(key, entry);
            forward.$mint(entry)
        }
    };
}

flush_leaf!(flush_string, strings, StrId, mint_string, "string", take);
flush_leaf!(flush_bigint, bigints, BigIntId, mint_bigint, "bigint", take);
flush_leaf!(
    flush_decimal,
    decimals,
    DecimalId,
    mint_decimal,
    "decimal",
    take
);
flush_leaf!(flush_ratio, ratios, RatioId, mint_ratio, "ratio", take);
flush_leaf!(flush_bytes, bytes, BytesId, mint_bytes, "bytes", move);
flush_leaf!(flush_rope, ropes, RopeId, mint_rope, "rope", take);

pub(super) fn flush_map(
    old: &mut Slabs,
    new: &mut Dests,
    forward: &mut FlushForward,
    id: MapId,
) -> MapId {
    let key = id.index() as u32;
    if let Some(new_idx) = forward.maps.lookup(key) {
        return forward.mint_map(new_idx);
    }
    // Snapshot just the scalar/copy fields + arrays we need to walk.
    let (size, data_map, node_map, is_collision, data_snapshot, children_snapshot): (
        u32,
        u16,
        u16,
        bool,
        SmallVec<[(Value, Value); 4]>,
        SmallVec<[MapId; 4]>,
    ) = {
        let node = &old.maps[flush_bound!(old.maps, id, forward, "map")];
        (
            node.size,
            node.data_map,
            node.node_map,
            node.is_collision,
            node.data.iter().copied().collect(),
            node.children.iter().copied().collect(),
        )
    };
    let to_old = forward.to_old(id.index(), |marks| marks.maps);
    let dest = new.pick(to_old);
    let new_idx = dest.maps.len();
    dest.maps.push(MapNode::default());
    let entry = FlushForward::entry(new_idx, to_old);
    forward.maps.set(key, entry);
    let new_children: SmallVec<[MapId; 4]> = children_snapshot
        .iter()
        .map(|&c| {
            // Age-aware, like every other flush edge: a CHAMP trie built
            // incrementally shares child nodes across a tenure boundary, so a
            // child can be in the *other* generation than the node being copied.
            // Only recurse into a child of the generation this pass is collecting;
            // a child of the other age (or PRELUDE/RUNTIME) is left as-is.
            if forward.copies(c.region(), c.is_old()) {
                flush_map(old, new, forward, c)
            } else {
                c
            }
        })
        .collect();
    let new_data: SmallVec<[(Value, Value); 4]> = data_snapshot
        .iter()
        .map(|&(k, v)| {
            (
                flush_value(old, new, forward, k),
                flush_value(old, new, forward, v),
            )
        })
        .collect();
    new.pick(to_old).maps[new_idx] = MapNode {
        size,
        data_map,
        node_map,
        is_collision,
        data: new_data,
        children: new_children,
    };
    forward.mint_map(entry)
}

pub(super) fn flush_closure(
    old: &mut Slabs,
    new: &mut Dests,
    forward: &mut FlushForward,
    id: ClosureId,
) -> ClosureId {
    let key = id.index() as u32;
    if let Some(new_idx) = forward.closures.lookup(key) {
        return forward.mint_closure(new_idx);
    }
    // Moved out of its source slot (see the module doc), so its name, docstring and arms
    // come along without a clone.
    let source_index = flush_bound!(old.closures, id, forward, "closure");
    let mut cl = std::mem::take(&mut old.closures[source_index]);
    let to_old = forward.to_old(source_index, |marks| marks.closures);
    let dest = new.pick(to_old);
    let new_idx = dest.closures.len();
    dest.closures.push(Closure::default());
    let entry = FlushForward::entry(new_idx, to_old);
    forward.closures.set(key, entry);
    // A uniquely held arms list is rewritten in place. A shared one (the template cache's)
    // is rebuilt into a fresh list, exactly as every closure's was before.
    if let Some(arms) = std::sync::Arc::get_mut(&mut cl.arms) {
        for arm in arms.iter_mut() {
            for (_, default) in arm.optionals.iter_mut() {
                *default = flush_value(old, new, forward, *default);
            }
            for form in arm.body.iter_mut() {
                *form = flush_value(old, new, forward, *form);
            }
        }
    } else {
        cl.arms = cl
            .arms
            .iter()
            .map(|arm| ClosureArm {
                params: arm.params.clone(),
                optionals: arm
                    .optionals
                    .iter()
                    .map(|&(s, d)| (s, flush_value(old, new, forward, d)))
                    .collect(),
                rest: arm.rest,
                body: arm
                    .body
                    .iter()
                    .map(|&f| flush_value(old, new, forward, f))
                    .collect(),
                // Region-independent (symbol head + index map) — carry it verbatim.
                passthrough: arm.passthrough.clone(),
            })
            .collect();
    }
    let arms = cl.arms;
    let env = cl.env.map(|e| flush_env(old, new, forward, e));
    new.pick(to_old).closures[new_idx] = Closure {
        name: cl.name,
        arms,
        doc: cl.doc,
        env,
        module: cl.module,
        // A move, not a creation: the hash of a map key must not change under it.
        identity: cl.identity,
    };
    forward.mint_closure(entry)
}

pub(super) fn flush_env(
    old: &mut Slabs,
    new: &mut Dests,
    forward: &mut FlushForward,
    env: EnvId,
) -> EnvId {
    if env == EnvId::GLOBAL || !forward.copies(env.region(), env.is_old()) {
        return env;
    }
    let key = env.index() as u32;
    if let Some(new_idx) = forward.envs.lookup(key) {
        return forward.mint_env(new_idx);
    }
    let (parent_snapshot, vars_snapshot): (Option<EnvId>, EnvVars) = {
        let frame = &old.envs[flush_bound!(old.envs, env, forward, "env")];
        (frame.parent, frame.vars.iter().copied().collect())
    };
    let to_old = forward.to_old(env.index(), |marks| marks.envs);
    let dest = new.pick(to_old);
    let new_idx = dest.envs.len();
    dest.envs.push(EnvFrame {
        vars: SmallVec::new(),
        parent: None,
    });
    let entry = FlushForward::entry(new_idx, to_old);
    forward.envs.set(key, entry);
    let parent = parent_snapshot.map(|p| flush_env(old, new, forward, p));
    let vars: EnvVars = vars_snapshot
        .iter()
        .map(|&(s, v)| (s, flush_value(old, new, forward, v)))
        .collect();
    new.pick(to_old).envs[new_idx] = EnvFrame { vars, parent };
    forward.mint_env(entry)
}

/// During a **major collect**, rewrite the OLD handles that live *inside* nursery
/// objects.  `flush_roots` already updated every handle stored directly in
/// `Heap::roots` / `Heap::env_roots`, but any handle that was *inside* a nursery
/// object was silently skipped — `flush_value` and `flush_env` gate on
/// `forward.copies(region, is_old)` and a nursery object doesn't qualify.
///
/// When the minor that preceded the major was a *flip* (not a tenure) the nursery
/// is non-empty, so those skipped handles are real: a nursery closure's `env`
/// field, a nursery env-frame's vars, a nursery map's data entries or child
/// sub-nodes can all point into the pre-compaction old slab, which is now gone.
///
/// This pass walks every nursery slab slot in-place and rewrites OLD handles
/// through `forward`.  If an OLD handle wasn't reached by `flush_roots` (it was only
/// referenced from a dead nursery object) it is copied to `dest` here —
/// conservative but correct: the minor that follows will discard the dead nursery
/// referrer, and the next major will then reclaim the briefly-retained old object.
pub(super) fn flush_nursery_old_refs(
    nursery: &mut Slabs,
    old_src: &mut Slabs,
    dest: &mut Dests,
    forward: &mut FlushForward,
) {
    // EnvFrames: vars and parent chain.
    for i in 0..nursery.envs.len() {
        let n = nursery.envs[i].vars.len();
        for j in 0..n {
            let v = nursery.envs[i].vars[j].1;
            nursery.envs[i].vars[j].1 = flush_value(old_src, dest, forward, v);
        }
        if let Some(parent) = nursery.envs[i].parent
            && forward.copies(parent.region(), parent.is_old())
        {
            nursery.envs[i].parent = Some(flush_env(old_src, dest, forward, parent));
        }
    }
    // Closures: captured env, per-arm optional defaults, per-arm body literals.
    for i in 0..nursery.closures.len() {
        if let Some(env) = nursery.closures[i].env
            && forward.copies(env.region(), env.is_old())
        {
            nursery.closures[i].env = Some(flush_env(old_src, dest, forward, env));
        }
        // A *shared* arms comes only from the RUNTIME-keyed template cache, so every
        // handle it holds is RUNTIME — which a minor collection never relocates. So
        // there is nothing to flush and `get_mut` correctly skips it (no un-sharing
        // clone on the hot minor-GC path). Only a *unique* arms can hold LOCAL
        // handles that this collection moved, and those we rewrite in place.
        if let Some(arms) = std::sync::Arc::get_mut(&mut nursery.closures[i].arms) {
            for arm in arms.iter_mut() {
                for (_, d) in arm.optionals.iter_mut() {
                    *d = flush_value(old_src, dest, forward, *d);
                }
                for f in arm.body.iter_mut() {
                    *f = flush_value(old_src, dest, forward, *f);
                }
            }
        }
    }
    // MapNodes: inline key/value data entries and child sub-node handles.
    for i in 0..nursery.maps.len() {
        let n = nursery.maps[i].data.len();
        for j in 0..n {
            let (k, v) = nursery.maps[i].data[j];
            nursery.maps[i].data[j] = (
                flush_value(old_src, dest, forward, k),
                flush_value(old_src, dest, forward, v),
            );
        }
        let m = nursery.maps[i].children.len();
        for j in 0..m {
            let c = nursery.maps[i].children[j];
            if forward.copies(c.region(), c.is_old()) {
                nursery.maps[i].children[j] = flush_map(old_src, dest, forward, c);
            }
        }
    }
    // Cons pairs.
    for i in 0..nursery.pairs.len() {
        let (car, cdr) = nursery.pairs[i];
        nursery.pairs[i] = (
            flush_value(old_src, dest, forward, car),
            flush_value(old_src, dest, forward, cdr),
        );
    }
    // Vectors (also backing store for `Value::Range` and `Value::SeqView`).
    for i in 0..nursery.vectors.len() {
        let n = nursery.vectors[i].len();
        for j in 0..n {
            let v = nursery.vectors[i][j];
            nursery.vectors[i][j] = flush_value(old_src, dest, forward, v);
        }
    }
}
