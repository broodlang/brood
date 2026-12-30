//! GC: the tracing collector itself — `collect`, the minor and major passes, the heap
//! verifier — with its roots, accounting, flush, stall guard and tuning as child modules
//! (child of heap; every child reaches `Heap`'s private fields via `use super::*`).
use super::*;

mod accounting;
mod census;
mod flush;
mod reclaim;
mod roots;
mod stall;
#[cfg(test)]
mod tests;
mod tuning;

pub(crate) use flush::AgedMarks;
use flush::*;
pub(crate) use stall::{stall_guard, stall_guard_pid, stall_threshold_ms};
pub(in crate::core::heap) use tuning::*;

/// Where a minor collection sends the nursery's survivors (`Heap::minor_collect_as`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Minor {
    /// Tenure those that survived the previous minor, keep the rest young.
    Age,
    /// Tenure every survivor (the unit tests' setting).
    #[cfg_attr(not(test), allow(dead_code))]
    TenureAll,
    /// Keep every survivor young.
    Flip,
}

impl Heap {
    //
    // A generational, moving **copy collector** over the LOCAL heap only
    // (ADR-054; `docs/memory-review.md`). A *minor* collection tenures the
    // nursery's survivors that outlived the previous minor into the old generation
    // and keeps the rest young in a fresh nursery (a premature one keeps them all
    // young); a *major* compacts the old generation when it has doubled. Survivors
    // are relocated into fresh slabs and the source space freed whole, off the pause
    // where it can be (`reclaim`) — no slot is ever reused in place. Roots are:
    // `extra_roots`/`extra_envs` (the caller — usually the eval safepoint —
    // supplies `expr`/`env` here), the explicit root stack [`Self::roots`],
    // the operand-stack env half [`Self::env_roots`], the write-barrier
    // [`Self::remembered`] set (minor only), and the dynamic-binding stack
    // [`Self::dynamics`]. The PRELUDE and RUNTIME regions are never traced
    // into (they hold no LOCAL refs, by the promotion invariant), so the walk
    // stays bounded by *this* process's working set.

    /// Run the collection a builtin called from NATIVE code made due by spending the last of
    /// the byte budget, holding `value` — its fresh, unrooted answer — across it; the value,
    /// relocated. No VM safepoint follows such a call, so without this a native loop over
    /// `str` or `%vector-concat` never ran the byte trigger (KI-411, KI-307's growth back for
    /// native loops): a warm 3 000-step `str` build collected once where the VM collects three
    /// times.
    ///
    /// Acts only on the CROSSING, which the allocator flags (`byte_budget_spent`), so a call
    /// pays one load of that flag and holds nothing across the builtin. Acting clears it, so
    /// a collection that may not run now is not retried on every call. (Asked by reading the
    /// budget around each call, it cost wordcount 6%; by `gc_due` every call, 13%.)
    #[cfg(feature = "jit")]
    #[inline(always)]
    pub(crate) fn collect_if_bytes_spent(&mut self, value: Value) -> Value {
        if !self.byte_budget_spent {
            return value;
        }
        self.byte_budget_spent = false;
        self.collect_holding(value)
    }

    #[cfg(feature = "jit")]
    #[cold]
    #[inline(never)]
    fn collect_holding(&mut self, value: Value) -> Value {
        if crate::process::macro_block_active() || !self.gc_due() {
            return value;
        }
        let mut held = [value];
        self.collect(&mut held, &mut []);
        held[0]
    }

    /// **Stage B — automatic copying collection at the eval safepoint** (ADR-054;
    /// `docs/memory-review.md`). Fired at the eval safepoint when `gc_due()` and no
    /// compile pass is on the stack (ADR-061), so the only live LOCAL handles
    /// are the ones reachable from the roots below — see the safepoint's
    /// rooting-completeness argument. A generational copy: a minor collection
    /// ([`minor_collect_as`](Self::minor_collect_as)) relocates every nursery object
    /// reachable from `extra_roots` (the eval's `expr`), `extra_envs` (its `env`), the
    /// dynamic stack, and the explicit root stack — tenuring those that survived the
    /// previous minor, keeping the rest young in a fresh nursery — and drops the rest; a
    /// [`major_collect`](Self::major_collect) follows when the old generation has
    /// grown enough. Each bumps its generation's epoch, so any handle held across this
    /// without being re-rooted trips the tripwire at its next deref.
    ///
    /// Because it MOVES survivors, the caller **must** use the relocated handles
    /// written back into `extra_roots`/`extra_envs`. Recomputes the adaptive
    /// threshold so the next collection fires when the live set doubles (amortized
    /// O(1) copying per allocation; `BROOD_GC_STRESS=1` ⇒ every safepoint). No-op
    /// while GC is disabled (the builder heap during prelude construction).
    pub fn collect(&mut self, extra_roots: &mut [Value], extra_envs: &mut [EnvId]) {
        // Pause-duration accounting (the observability timing tier): time the
        // whole collection and fold it into the per-process totals `(dev/gc-stats)`
        // reports. Only recorded when a collection actually ran (`gc_runs`
        // moved) — a gated no-op call isn't a pause. Two `Instant` reads per
        // collection: noise against the collection itself.
        // `&mut self`: no RUNTIME borrow can be live, so the generation `Arc`s the cache
        // replaced can go (see `code_gen_ref`).
        self.release_retired_gens();
        let runs_before = self.gc_runs;
        let started = web_time::Instant::now();
        self.collect_inner(extra_roots, extra_envs);
        // A RUNTIME drain this process's data pins: copy it out now, with the collection's
        // roots in hand and the garbage already gone (ADR-720, `rehome_drain_pins`; an atomic
        // load when no drain is open). Inside the timed span, so a slow one shows as
        // collector time where the pause is measured.
        self.rehome_drain_pins(extra_roots, extra_envs);
        if self.gc_runs != runs_before {
            let ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
            let extras = self.extras_mut();
            extras.gc_ns_total = extras.gc_ns_total.saturating_add(ns);
            extras.gc_ns_max = extras.gc_ns_max.max(ns);
            extras.gc_ns_last = ns;
            if self.gc_trace() {
                eprintln!(
                    "[gc] collect: {}us in all pid={}",
                    ns / 1000,
                    crate::process::collecting_pid().unwrap_or(0)
                );
            }
            // System-monitor GC event (the observability event stream). Emitted
            // *after* the collection completes — the heap is consistent and the
            // event build/deliver touches only Rust data, never this heap. The
            // subscriber's own collections are excluded inside emit_gc (its
            // event traffic would otherwise re-trigger itself forever).
            if crate::process::sysmon::armed()
                && let Some(pid) = crate::process::collecting_pid()
            {
                crate::process::sysmon::emit_gc(
                    pid,
                    ns,
                    self.gc_runs,
                    self.local_live_count() as u64,
                );
            }
        }
    }

    fn collect_inner(&mut self, extra_roots: &mut [Value], extra_envs: &mut [EnvId]) {
        // Stall trace (BROOD_STALL_MS=<n>): log if this minor collection takes ≥ n ms — to
        // pinpoint a gameplay lag spike. Works in release; zero cost unless the env is set.
        let _stall = stall_guard("minor-gc");
        // GC trace (BROOD_GC_TRACE=1): log each minor collection's working set.
        #[cfg(debug_assertions)]
        {
            static GC_TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if crate::diagnostics::debug_flags::is_armed(&GC_TRACE, "BROOD_GC_TRACE") {
                eprintln!(
                    "[gc-trace] collect: nursery pairs={} vecs={} strs={} envs={} closures={} | old pairs={} vecs={}",
                    self.local.pairs.len(),
                    self.local.vectors.len(),
                    self.local.strings.len(),
                    self.local.envs.len(),
                    self.local.closures.len(),
                    self.old_opt().map_or(0, |o| o.pairs.len()),
                    self.old_opt().map_or(0, |o| o.vectors.len()),
                );
            }
        }
        if !self.gc_enabled {
            return;
        }
        // DEBUG (bug #2): scan every roots slot for an OOB/garbage handle at each collection —
        // catches WHICH slot holds garbage and WHEN (the collection right after it's written),
        // independent of where it's later deref'd. Gated by BROOD_GC_VERIFY.
        #[cfg(debug_assertions)]
        if Self::gc_verify_enabled() {
            let n = self.roots.len();
            for i in 0..n {
                let v = self.roots[i];
                if let Some((kind, idx, len)) = self.dbg_value_oob(v) {
                    eprintln!(
                        "[roots-garbage] roots[{i}] = OOB {kind} idx={idx} slab_len={len} \
                         (roots_len={n}) jit_native_depth={} arm='{}'",
                        self.jit_native_depth,
                        crate::core::value::symbol_name_opt(self.jit_dbg_fn).unwrap_or("<none>"),
                    );
                }
            }
        }
        // `BROOD_GC_VERIFY=1` (debug only): before flipping, walk the whole
        // reachable LOCAL graph and assert every handle is in-bounds and
        // current-epoch. Catches a *stored* stale handle (a missed root whose
        // value was written into a heap cell) right here — with the root→…→cell
        // path — instead of letting it surface far away as an OOB index or a
        // `promote` stack overflow. See `verify_local_graph`.
        if Self::gc_verify_enabled() {
            self.verify_local_graph(extra_roots, extra_envs);
        }
        // Generational: a *minor* collection either ages the nursery (when it grew
        // past `min_tenure` — real allocation pressure: a survivor that also survived
        // the previous minor is tenured into the old gen, the rest stay young;
        // `Minor::Age`) or does a young semi-space flip (every survivor stays young)
        // when this is a premature collection. The flip is what keeps
        // `BROOD_GC_STRESS` (a minor at every safepoint) from tenuring transient
        // garbage. Either way it reclaims dead nursery objects and never recopies the
        // tenured old gen.
        let tenure = self.local_live_count() >= min_tenure();
        // Where the old generation's buffer slabs end before a tenure appends to them, so
        // the bytes it adds are measured over what it copied, not the whole old generation.
        let old_mark = self.old_opt().map_or_default(buffer_mark);
        let old_before = self.old_live_count();
        let mode = if tenure { Minor::Age } else { Minor::Flip };
        self.minor_collect_as(mode, extra_roots, extra_envs);
        let tenured = self.old_live_count().saturating_sub(old_before);
        // The old generation's buffer bytes, kept in the extras: only a collection touches
        // them, and `collect` boxes the extras for its pause timing anyway.
        let mut old_bytes = self.extras().map_or(0, |extras| extras.old_buffer_bytes);
        // The old slots whose blob was held elsewhere too, uncounted until the old generation
        // holds it alone (`slabs::settle_held_blobs`). Taken out of the extras for the
        // measuring and put back at the end; an empty `Vec` costs no allocation.
        let mut held = self
            .extras
            .as_mut()
            .map(|extras| std::mem::take(&mut extras.held_blobs))
            .unwrap_or_default();
        // The byte budget refills from nothing spent: survivors are paid for, and keeping
        // them in the count would make a collection due at every safepoint over one large
        // live young vector. They size the budget instead, beside the old generation's bytes.
        if tenure {
            old_bytes =
                old_bytes.saturating_add(old_buffer_bytes_since(self.old(), old_mark, &mut held));
            // Re-read the noted blobs' holders at each tenure, not at every minor: one refcount
            // read per blob is a cache miss apiece, which a flip minor of a small nursery felt
            // (1000 noted blobs, 8 -> 23 us), and the old generation grows only by tenures,
            // each of which counts what its dead blobs became since the last.
            if !held.is_empty() {
                old_bytes = old_bytes.saturating_add(settle_held_blobs(self.old(), &mut held));
            }
        }
        let young_bytes = buffer_bytes_since(&self.local, BufferMark::default());
        let retained_bytes = young_bytes.saturating_add(old_bytes);
        // Garbage gets no more than a share of the room under the memory ceiling (ADR-1033).
        let room = crate::core::alloc::room();
        self.byte_budget_spent = false;
        self.nursery_budget_left = budget_units(if gc_stress() {
            // stress: the next fresh buffer collects again, whatever survived
            nursery_byte_floor()
        } else {
            std::cmp::max(
                nursery_byte_floor(),
                (((retained_bytes as f64) * Self::gc_growth()) as usize)
                    .min(NURSERY_BYTE_MAX)
                    .min(room.map_or(usize::MAX, |room| room.to_soft / 4)),
            )
        });
        // Next minor fires when the *young* gen reaches `gc_threshold`. Scale it with
        // the **total** live set (young + old): a tenuring build leaves young ≈ 0, so a
        // young-only scale would collapse to the floor and collect O(n/floor) times
        // while building one large structure; counting old live makes that O(log n).
        // Capped at NURSERY_MAX so a process with a large old gen that churns transient
        // garbage cannot buffer young memory proportional to the old gen.
        let live_total = self.local_live_count() + self.old_live_count();
        self.gc_threshold = std::cmp::max(
            gc_floor(),
            (((live_total as f64) * Self::gc_growth()) as usize)
                .min(NURSERY_MAX)
                .min(room.map_or(usize::MAX, |room| {
                    // The nursery, the headroom it is given, and the next one beside it while
                    // that is copied to: a quarter of the room each way leaves some over.
                    let held = slab_bytes(&self.local) + self.old_opt().map_or(0, slab_bytes);
                    room.to_soft / 4 / (held / live_total.max(1)).max(size_of::<(Value, Value)>())
                })),
        );
        // Escalate to a *major* (compact the old generation) only when it has grown
        // `major_growth()`× since the last major — so majors stay rare while minors keep
        // the nursery bounded. During a large-structure build the old gen is nearly
        // all-live, so a major reclaims little; a larger factor trades retained garbage
        // for copy throughput.
        // Or when the old generation's buffers have grown as much: a few tenured objects can
        // own gigabytes of dead vector, which the object count would wait on indefinitely.
        let major_budget = self.extras().map_or(0, |extras| extras.major_buffer_budget);
        let old_total = old_bytes.saturating_add(self.old_opt().map_or(0, slab_bytes));
        let kept_by_major = self.extras().map_or(0, |extras| extras.kept_by_major);
        let due = self.old_live_count() >= self.major_threshold
            || old_bytes >= std::cmp::max(MAJOR_BYTE_FLOOR, major_budget)
            || room.is_some_and(|room| major_due_near_ceiling(old_total, kept_by_major, room));
        // A major copies what is live before it frees what is not, into slabs as large as those
        // it leaves. One that would not fit under the hard ceiling would abort the runtime where
        // the soft one stops a process. (The buffers move, and are not copied.)
        let fits =
            room.is_none_or(|room| self.old_opt().map_or(0, slab_capacity_bytes) < room.to_hard);
        if due && fits {
            self.major_collect(extra_roots, extra_envs);
            let grown = self.old_live_count().saturating_mul(major_growth());
            self.major_threshold = std::cmp::max(major_floor(), grown);
            self.major_measured |= grown > major_floor();
            // A major copies the whole old generation, so measuring it whole costs the same.
            // Its slots are new, so what was noted names nothing now: noted afresh.
            held.clear();
            old_bytes = self.old_opt().map_or(0, |old| {
                old_buffer_bytes_since(old, BufferMark::default(), &mut held)
                    .saturating_add(settle_held_blobs(old, &mut held))
            });
            let kept_by_major = old_bytes.saturating_add(self.old_opt().map_or(0, slab_bytes));
            let extras = self.extras_mut();
            extras.major_buffer_budget = old_bytes.saturating_mul(major_growth());
            extras.kept_by_major = kept_by_major;
        } else if tenure && !self.major_measured {
            // A fresh process's threshold is the floor, which says nothing of how much it
            // keeps. One whose first load tenures to just under the floor crosses it later in
            // steady work and compacts its whole load there, nearly all of it live (a game's
            // model: 225 000 of 263 000 objects survived, a 15 ms pause 20 s into play). So
            // once the load has settled, the old generation is measured as a major would have
            // measured it, and the next major waits for it to grow `major_growth()`× (ADR-936).
            let old_live = self.old_live_count();
            let grown = old_live.saturating_mul(major_growth());
            if grown > self.major_threshold && tenured.saturating_mul(LOAD_SETTLED_SHARE) < old_live
            {
                self.major_threshold = grown;
                self.major_measured = true;
                if self.gc_trace() {
                    eprintln!(
                        "[gc] load settled: {old_live} old objects ({tenured} tenured by this \
                         minor); next major at {grown}"
                    );
                }
                let budget = old_bytes.saturating_mul(major_growth());
                let extras = self.extras_mut();
                extras.major_buffer_budget = std::cmp::max(extras.major_buffer_budget, budget);
            }
        }
        let extras = self.extras_mut();
        extras.old_buffer_bytes = old_bytes;
        extras.held_blobs = held;
    }

    /// Live objects in the **old generation** (`Σ old.slab.len()`). Old is
    /// append-only between major collections, so the slab lengths *are* the
    /// live count. Drives the major-collection threshold.
    pub fn old_live_count(&self) -> usize {
        self.old_opt().map_or(0, slab_live_count)
    }

    /// Relocate every GC root through `forward`, from `source` into `dest`: the caller's
    /// `value_roots`/`env_roots` (the eval frame's `expr`/`env`), this process's
    /// dynamic-binding stack, and the operand stack (`roots` + `env_roots`). The
    /// single place the GC root set is enumerated — minor and major collection
    /// share it so the two can't drift (a divergent root set would be a
    /// use-after-GC bug). `dest` is a *local* `Slabs` (never a `self` field) so the
    /// `&mut self` for the stacks doesn't alias it.
    fn flush_roots(
        &mut self,
        source: &mut Slabs,
        dest: &mut Dests,
        forward: &mut FlushForward,
        value_roots: &mut [Value],
        env_roots: &mut [EnvId],
    ) {
        for v in value_roots.iter_mut() {
            *v = flush_value(source, dest, forward, *v);
        }
        for e in env_roots.iter_mut() {
            *e = flush_env(source, dest, forward, *e);
        }
        for (_, v) in self.dynamics.iter_mut() {
            *v = flush_value(source, dest, forward, *v);
        }
        #[cfg(feature = "dev-tools")]
        if let Some(v) = self.extras.as_mut().and_then(|e| e.trace_context.as_mut()) {
            *v = flush_value(source, dest, forward, *v);
        }
        if let Some(extras) = self.extras.as_mut() {
            for origin in extras.caught.iter_mut() {
                origin.payload = flush_value(source, dest, forward, origin.payload);
            }
            // `defmemo` stores (ADR-670): held uncopied in this heap, so they relocate here.
            for store in extras.memo_stores.iter_mut() {
                store.entries = flush_value(source, dest, forward, store.entries);
            }
        }
        for v in self.roots.iter_mut() {
            *v = flush_value(source, dest, forward, *v);
        }
        // Delivered-message slots (L1): a message copied straight into this heap by a
        // sender can sit queued through any number of collections before a selective
        // `receive` reaches it, so the slots relocate in place like the operand stack.
        for v in self
            .msg_roots
            .iter_mut()
            .flat_map(|slots| slots.slots.iter_mut())
        {
            *v = flush_value(source, dest, forward, *v);
        }
        // The env half of the operand stack (ADR-061).
        let mut operand_envs = std::mem::take(&mut self.env_roots);
        for e in operand_envs.iter_mut() {
            *e = flush_env(source, dest, forward, *e);
        }
        self.env_roots = operand_envs;
    }

    /// A **minor collection** that tenures every survivor (`true`) or flips them all
    /// young (`false`): `minor_collect_as` with `Minor::TenureAll` / `Minor::Flip`.
    #[cfg(test)]
    fn minor_collect(&mut self, tenure: bool, value_roots: &mut [Value], env_roots: &mut [EnvId]) {
        let mode = if tenure {
            Minor::TenureAll
        } else {
            Minor::Flip
        };
        self.minor_collect_as(mode, value_roots, env_roots);
    }

    /// A **minor collection**. `mode` says where the nursery's survivors go:
    /// - `Minor::Age` (allocation pressure crossed `min_tenure`): a survivor that had
    ///   already survived the previous minor is tenured into the **old** generation, one
    ///   made since stays young in a fresh nursery. A young object is tenured only once
    ///   it has lived across two collections, so the state a program rebuilds every step
    ///   (a game's frame) dies young instead of filling the old generation and its majors.
    /// - `Minor::TenureAll`: every survivor is tenured (the unit tests' fixed setting).
    /// - `Minor::Flip` (a premature/stress collection): every survivor stays young.
    ///
    /// Either way the dead nursery objects are reclaimed by freeing the source nursery
    /// whole (off the pause where it can be, `reclaim::release`), and the nursery epoch
    /// is bumped (stale young handles trip the tripwire).
    /// Roots, dynamics, the operand stack, and the write-barrier remembered set are
    /// relocated/rewritten in place.
    fn minor_collect_as(
        &mut self,
        mode: Minor,
        value_roots: &mut [Value],
        env_roots: &mut [EnvId],
    ) {
        let t_start = web_time::Instant::now();
        let before_young = self.local_live_count();
        let old_before = self.old_live_count();
        self.local_epoch = self.local_epoch.wrapping_add(1);
        // A collection re-mints handles: a LOCAL key of the capture memo no longer names
        // what it did (ADR-908).
        if let Some(shares) = self.capture_shares.get_mut() {
            shares.shared.clear();
        }
        // Every nursery handle is about to name something else (ADR-480).
        self.type_verdicts_forget_nursery();
        let mut young = std::mem::take(&mut self.local);
        // The old generation is taken out as the old destination (copies are appended to
        // it, old objects stay where they are); the survivors that stay young go to a
        // fresh nursery seeded with the outgoing one's capacity, so neither the copy nor
        // the next cycle's allocations re-pay the Vec-doubling ladder
        // (`Slabs::with_room_like`).
        let mut old_dest = self.old.take().map_or_default(|boxed| *boxed);
        let old_envs_before = old_dest.envs.len();
        // where what this minor tenures will begin, for the tenure census (ADR-965)
        let census_from = census::census_on().then(|| census::OldLengths::of(&old_dest));
        let mut young_dest = match mode {
            // Nothing stays young: the nursery restarts empty, and reserving the outgoing
            // nursery's length would hold a peak-sized allocation the next cycle may never
            // touch.
            Minor::TenureAll => Slabs::default(),
            Minor::Age | Minor::Flip => Slabs::with_room_like(&young),
        };
        let mut forward = FlushForward::for_source(&young);
        forward.young_epoch = self.local_epoch;
        forward.old_epoch = self.old_epoch;
        forward.src_old = false; // copy nursery objects
        forward.route = match mode {
            Minor::TenureAll => Route::Old,
            Minor::Flip => Route::Young,
            Minor::Age => Route::Aged(self.extras().map_or_default(|extras| extras.aged_marks)),
        };
        let mut dest = Dests {
            young: &mut young_dest,
            old: &mut old_dest,
        };
        self.flush_roots(&mut young, &mut dest, &mut forward, value_roots, env_roots);
        let t_roots = web_time::Instant::now();
        // Write barrier: an old frame that gained a young binding (`env_define` after a
        // mid-bind tenure) holds an OLD->YOUNG edge not reachable from the normal roots.
        // Its frame is in the old destination (the old generation, taken out above).
        // Flush each such var and write it back.
        let remembered = std::mem::take(&mut self.remembered);
        for &frame_id in &remembered {
            let frame_index = frame_id.index();
            for var in 0..dest.old.envs[frame_index].vars.len() {
                let (name, value) = dest.old.envs[frame_index].vars[var];
                let flushed = flush_value(&mut young, &mut dest, &mut forward, value);
                dest.old.envs[frame_index].vars[var] = (name, flushed);
            }
        }
        // Which old frames now hold a young binding: the remembered ones whose bindings
        // stayed young, and the frames this collection tenured that are bound to an
        // object it kept young (an aging minor tenures a frame older than a binding it
        // gained — the one old->young edge immutable data can make). A tenure-everything
        // minor leaves no young object, a flip tenures nothing.
        let young_binding = |frame: &EnvFrame| {
            frame.vars.iter().any(|(_, value)| {
                value
                    .heap_handle()
                    .is_some_and(|handle| handle.region() == LOCAL && !handle.is_old())
            })
        };
        if !matches!(mode, Minor::TenureAll) {
            let tenured = (old_envs_before..dest.old.envs.len())
                .map(|index| EnvId::local_old_gen(index, self.old_epoch));
            self.remembered = remembered
                .into_iter()
                .chain(tenured)
                .filter(|frame_id| young_binding(&dest.old.envs[frame_id.index()]))
                .collect();
        }
        // form_pos re-key: a surviving nursery pair moves to its new slot with the age bit
        // of the generation it went to; dead nursery entries drop; existing OLD entries are
        // untouched (old didn't move in a minor).
        let t_remembered = web_time::Instant::now();
        let positions = self.cold.as_ref().map_or(0, |c| c.form_pos.len());
        if self.cold.is_some() {
            // An OLD entry keeps its exact key — old doesn't move in a minor — so only the
            // young survivors need re-keying. Taking the whole map and reinserting every
            // entry re-hashed and re-allocated the tenured ones on *every* collection,
            // which is O(all positions recorded so far) per minor rather than O(nursery).
            // Retain in place, and reinsert only the entries whose slab index moved.
            let mut moved: Vec<(u64, crate::core::heap::FormPos)> = Vec::new();
            let cold = self.cold_mut();
            cold.form_pos.retain(|&key, pos| {
                if (key >> 32) & 1 == 1 {
                    true
                } else if let Some(entry) = forward.pairs.lookup(key as u32) {
                    let index = FlushForward::entry_index(entry) as u64;
                    let age_bit: u64 = if FlushForward::entry_is_old(entry) {
                        1 << 32
                    } else {
                        0
                    };
                    moved.push((index | age_bit, pos.clone()));
                    false
                } else {
                    false
                }
            });
            for (key, pos) in moved {
                cold.form_pos.insert(key, pos);
            }
            // `retain` above drops dead entries but never releases their slots, and
            // `HashMap` never shrinks itself — so without this the map keeps its
            // high-water capacity for the whole process life.
            //
            // Shrinking has to stay RARE, because rebuilding this map is exactly the
            // O(all positions recorded so far) cost the retain-in-place above exists to
            // avoid. Hence hysteresis: only when capacity exceeds `SHRINK_RATIO x` the
            // live count, and only down to `HEADROOM x` it — so after a shrink the map
            // must grow by `SHRINK_RATIO / HEADROOM` again before another can trigger,
            // and a steady-state heap never shrinks twice for the same entries.
            const SHRINK_FLOOR: usize = 1024;
            const SHRINK_RATIO: usize = 3;
            const HEADROOM: usize = 2;
            let (len, cap) = (cold.form_pos.len(), cold.form_pos.capacity());
            if cap > SHRINK_FLOOR && cap > SHRINK_RATIO.saturating_mul(len.max(1)) {
                cold.form_pos
                    .shrink_to(len.saturating_mul(HEADROOM).max(SHRINK_FLOOR));
            }
        }
        let t_positions = web_time::Instant::now();
        // Install the relocated spaces.
        self.old = Some(Box::new(old_dest));
        self.local = young_dest;
        // Everything young now has survived this collection: the next aging minor tenures
        // it if it is still alive then.
        let marks = AgedMarks::all_of(&self.local);
        if self.extras.is_some() || marks.any() {
            self.extras_mut().aged_marks = marks;
        }
        let tenured = self.old_live_count().saturating_sub(old_before);
        if let (Some(before), Some(old)) = (census_from, self.old.as_deref())
            && tenured > 0
        {
            eprintln!(
                "[gc-census] {} minor pid={}: {}",
                match mode {
                    Minor::Age => "aging",
                    Minor::TenureAll => "tenuring",
                    Minor::Flip => "flipping",
                },
                crate::process::current_pid().unwrap_or(0),
                census::tenured(old, &before),
            );
        }
        let kept_young = self.local_live_count();
        let survivors = tenured.saturating_add(kept_young);
        self.gc_runs = self.gc_runs.saturating_add(1);
        let extras = self.extras_mut();
        extras.gc_copied = extras.gc_copied.saturating_add(survivors as u64);
        extras.gc_reclaimed = extras
            .gc_reclaimed
            .saturating_add(before_young.saturating_sub(survivors) as u64);
        self.note_proc_limit();
        // Freeing the source nursery reclaims every object that didn't survive, each dead
        // vector's, string's and map's own buffer one by one: the reclaimer's work where it
        // can take it (`reclaim::release`), else part of the pause. Timed apart either way.
        let t_install = web_time::Instant::now();
        let handed = reclaim::release(young);
        if self.gc_trace() {
            let us = |a: web_time::Instant, b: web_time::Instant| b.duration_since(a).as_micros();
            eprintln!(
                "[gc] minor {}: {} nursery objects, {} tenured, {} kept young, {} reclaimed | \
                 {}us: roots={}us remembered={}us positions={}us ({} entries) install={}us \
                 drop={}us ({}) pid={}",
                match mode {
                    Minor::Age => "age",
                    Minor::TenureAll => "tenure",
                    Minor::Flip => "flip",
                },
                before_young,
                tenured,
                kept_young,
                before_young.saturating_sub(survivors),
                t_start.elapsed().as_micros(),
                us(t_start, t_roots),
                us(t_roots, t_remembered),
                us(t_remembered, t_positions),
                positions,
                us(t_positions, t_install),
                t_install.elapsed().as_micros(),
                if handed { "reclaimer" } else { "inline" },
                crate::process::collecting_pid().unwrap_or(0),
            );
        }
    }

    /// A **major collection**: compact the old generation (a semi-space copy of
    /// `old` into fresh `old` slabs, dropping dead tenured objects). Only a
    /// tenure-everything minor empties the nursery, so it is usually non-empty;
    /// `flush_nursery_old_refs` handles the resulting nursery→old edges. Bumps the
    /// old epoch.
    fn major_collect(&mut self, value_roots: &mut [Value], env_roots: &mut [EnvId]) {
        let before_old = self.old_live_count();
        self.old_epoch = self.old_epoch.wrapping_add(1);
        if let Some(shares) = self.capture_shares.get_mut() {
            shares.shared.clear();
        }
        // The noted old slots (`slabs::HeldBlob`) are about to name nothing; `collect` notes
        // the new old generation's afresh.
        if let Some(extras) = self.extras.as_mut() {
            extras.held_blobs.clear();
        }
        // Every old-generation handle is about to name something else (ADR-480).
        self.type_verdicts_forget_local();
        let mut old_src = self.old.take().map_or_default(|boxed| *boxed);
        // Room for as much as the old generation held before this compaction: the tenures
        // that follow fill it back towards that before the next major is due. Fresh empty
        // slabs re-walked the whole doubling ladder after every major, and each doubling
        // copied the slab inside some later minor collection's pause: 2-14 ms collections
        // in a 60 fps game, recurring for the life of the process (womanblend's course,
        // 2026-12-02).
        let mut dest = Slabs::with_capacity_like(&old_src);
        let mut forward = FlushForward::for_source(&old_src);
        forward.old_epoch = self.old_epoch;
        forward.src_old = true; // copy old-gen objects
        forward.route = Route::Old; // into the fresh old space
        // A major copies nothing young; the young destination stays empty.
        let mut unused_young = Slabs::default();
        let mut dests = Dests {
            young: &mut unused_young,
            old: &mut dest,
        };
        self.flush_roots(
            &mut old_src,
            &mut dests,
            &mut forward,
            value_roots,
            env_roots,
        );
        // Unless the preceding minor tenured everything, the nursery is
        // non-empty.  `flush_roots` updated handles in `self.roots` and
        // `self.env_roots`, but OLD handles *inside* nursery objects were
        // silently skipped by `flush_value`/`flush_env` (they gate on
        // `forward.copies`, which is false for nursery objects during a major).
        // Rewrite those stale OLD handles in-place now, while `old_src` is
        // still live.
        flush_nursery_old_refs(&mut self.local, &mut old_src, &mut dests, &mut forward);
        // Write barrier across a major. After a tenure-everything minor `remembered`
        // is empty (the minor cleared it). But `collect()` runs a major right after an
        // aging or a flip minor, and those leave `remembered` holding old EnvIds for
        // frames bound to a young object, pointing into the pre-compaction old gen
        // (the old->young edges persist; see `minor_collect_as`). This major just
        // relocated those frames into fresh slabs and bumped `old_epoch`, so every
        // retained entry is now a stale index *and* a stale epoch. Rewrite each
        // through the env forwarding table (`forward.envs`, populated by `flush_roots`)
        // and drop any whose frame wasn't copied — it was unreachable, so the major
        // reclaimed it. The next minor indexes the old gen's `envs[frame_id.index()]`
        // with no bounds/epoch check, so a stale entry would be a silent use-after-GC.
        if !self.remembered.is_empty() {
            let remembered = std::mem::take(&mut self.remembered);
            self.remembered = remembered
                .into_iter()
                .filter_map(|frame_id| {
                    forward
                        .envs
                        .lookup(frame_id.index() as u32)
                        .map(|entry| forward.mint_env(entry))
                })
                .collect();
        }
        // form_pos re-key across a major: only the OLD generation moved, so an old entry
        // is re-keyed through the forwarding table (dropped if its pair died) and a
        // NURSERY entry — a live form a major does not move — is kept exactly as it is.
        // Retained in place like `minor_collect_as`, not rebuilt.
        if self.cold.is_some() {
            let mut moved: Vec<(u64, crate::core::heap::FormPos)> = Vec::new();
            let cold = self.cold_mut();
            cold.form_pos.retain(|&key, pos| {
                if (key >> 32) & 1 == 0 {
                    true // a nursery entry — a major leaves the nursery in place
                } else if let Some(entry) = forward.pairs.lookup(key as u32) {
                    // (the entry's own old bit is the forwarding table's, not the key's)
                    let index = FlushForward::entry_index(entry) as u64;
                    moved.push((index | (1 << 32), pos.clone()));
                    false
                } else {
                    false // the tenured pair was reclaimed by this major
                }
            });
            for (key, pos) in moved {
                cold.form_pos.insert(key, pos);
            }
        }
        self.old = Some(Box::new(dest));
        let survivors = self.old_live_count();
        self.gc_runs = self.gc_runs.saturating_add(1);
        let extras = self.extras_mut();
        extras.gc_copied = extras.gc_copied.saturating_add(survivors as u64);
        extras.gc_reclaimed = extras
            .gc_reclaimed
            .saturating_add(before_old.saturating_sub(survivors) as u64);
        if self.gc_trace() {
            eprintln!(
                "[gc] major: {} old objects, {} survived, {} reclaimed",
                before_old,
                survivors,
                before_old.saturating_sub(survivors),
            );
        }
        // The pre-compaction old slabs, freed off the pause (`reclaim`).
        let _ = reclaim::release(old_src);
    }

    /// Is the `BROOD_GC_VERIFY` heap-verifier armed? Read once. Available in release too
    /// (gated by the env flag) so a stored-stale-handle (bug #2 class) can be caught in a
    /// normal `--release` binary without a debug-assertions rebuild — O(live) per collection
    /// only when the flag is set.
    fn gc_verify_enabled() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        crate::diagnostics::debug_flags::is_set(&ON, "BROOD_GC_VERIFY")
    }

    /// Debug heap verifier (`BROOD_GC_VERIFY`). Walk every LOCAL handle reachable
    /// from the supplied roots + the explicit root / env-root / dynamic stacks and
    /// assert each is (a) in-bounds for its slab and (b) stamped with the current
    /// epoch of its generation. Between collections every *live* LOCAL handle must be
    /// current-epoch (survivors are re-minted at the current epoch, new allocations
    /// use it), so a reachable handle from an older epoch was held across an earlier
    /// collection without being re-rooted and then **stored into the live graph** —
    /// the use-after-GC class the per-deref tripwire misses because the bad handle is
    /// written, not dereferenced. Panics naming the bad handle and the raw handle of
    /// the cell that holds it (`0` = a root), which with the offending op pinpoints the
    /// missed rooting site. O(live nursery); only runs under the env flag, in release
    /// too (see `gc_verify_enabled`).
    ///
    /// The walk descends into NURSERY objects only: old objects are immutable after
    /// tenuring, so their handles are checked where they are reached but their
    /// contents are not re-walked every collection (that made it O(old) and timed out
    /// the large-structure tests). The one mutable old object is a `remembered` frame,
    /// whose bindings are seeded as roots. It does *not* assert no-old→young: the
    /// `remembered` set legitimately carries such edges until the next minor.
    fn verify_local_graph(&self, extra_roots: &[Value], extra_envs: &[EnvId]) {
        // The worklist carries Copy handles plus the raw handle of the containing
        // cell — no per-node paths, since this runs at every safepoint under
        // GC_STRESS and must not itself churn the heap.
        enum Pending {
            Value(Value, u64),
            Env(EnvId, u64),
        }
        fn first_visit(seen: &mut [bool], index: usize) -> bool {
            !std::mem::replace(&mut seen[index], true)
        }
        // Truncated like `check_epoch_aged` — see `epoch_in_gen_width`.
        let young_epoch = Self::epoch_in_gen_width(self.local_epoch);
        let old_epoch = Self::epoch_in_gen_width(self.old_epoch);
        let young = &self.local;
        let slabs_for = |is_old: bool| if is_old { self.old_opt() } else { Some(young) };
        // Visited marks for the nursery kinds the walk descends into.
        let mut seen_pairs = vec![false; young.pairs.len()];
        let mut seen_vectors = vec![false; young.vectors.len()];
        let mut seen_maps = vec![false; young.maps.len()];
        let mut seen_closures = vec![false; young.closures.len()];
        let mut seen_envs = vec![false; young.envs.len()];

        let mut work: Vec<Pending> = Vec::new();
        work.extend(extra_roots.iter().map(|&v| Pending::Value(v, 0)));
        work.extend(extra_envs.iter().map(|&e| Pending::Env(e, 0)));
        // Delivered-message slots (L1) are a root set too — a stale handle parked in
        // one would otherwise surface far away, at the `receive` that finally pops it.
        work.extend(
            self.msg_roots
                .iter()
                .flat_map(|slots| slots.slots.iter())
                .map(|&v| Pending::Value(v, 0)),
        );
        work.extend(self.roots.iter().map(|&v| Pending::Value(v, 0)));
        work.extend(self.env_roots.iter().map(|&e| Pending::Env(e, 0)));
        work.extend(self.dynamics.iter().map(|&(_, v)| Pending::Value(v, 0)));
        #[cfg(feature = "dev-tools")]
        if let Some(v) = self.trace_context() {
            work.push(Pending::Value(v, 0));
        }
        if let Some(extras) = self.extras() {
            work.extend(extras.caught.iter().map(|o| Pending::Value(o.payload, 0)));
            work.extend(
                extras
                    .memo_stores
                    .iter()
                    .map(|store| Pending::Value(store.entries, 0)),
            );
        }
        for &frame_id in &self.remembered {
            if frame_id.is_old()
                && let Some(frame) = self.old_opt().and_then(|o| o.envs.get(frame_id.index()))
            {
                work.extend(
                    frame
                        .vars
                        .iter()
                        .map(|&(_, v)| Pending::Value(v, frame_id.0)),
                );
            }
        }

        let check = |kind: &str,
                     is_old: bool,
                     generation: u32,
                     index: usize,
                     length: usize,
                     parent: u64,
                     raw: u64| {
            let (epoch, space) = if is_old {
                (old_epoch, "OLD")
            } else {
                (young_epoch, "nursery")
            };
            assert!(
                index < length,
                "GC-VERIFY: stored stale {kind} handle OUT OF BOUNDS ({space} slot {index} \
                 ≥ slab len {length}); handle {raw:#x} held in container {parent:#x}. \
                 A handle was kept across a collection without re-rooting, then \
                 written into the live graph — use-after-GC.",
            );
            assert!(
                generation == epoch,
                "GC-VERIFY: stored stale {kind} handle from epoch {generation}, {space} \
                 generation is now epoch {epoch} (slot {index}, handle {raw:#x}); held in \
                 container {parent:#x}. That cell holds a handle kept across a collection \
                 without re-rooting — use-after-GC at the op that built it.",
            );
        };

        while let Some(item) = work.pop() {
            let (value, parent) = match item {
                Pending::Env(env, parent) => {
                    if env == EnvId::GLOBAL || env.region() != LOCAL {
                        continue;
                    }
                    let Some(slabs) = slabs_for(env.is_old()) else {
                        continue;
                    };
                    check(
                        "env",
                        env.is_old(),
                        env.generation(),
                        env.index(),
                        slabs.envs.len(),
                        parent,
                        env.0,
                    );
                    if !env.is_old() && first_visit(&mut seen_envs, env.index()) {
                        let frame = &young.envs[env.index()];
                        if let Some(enclosing) = frame.parent {
                            work.push(Pending::Env(enclosing, env.0));
                        }
                        work.extend(frame.vars.iter().map(|&(_, v)| Pending::Value(v, env.0)));
                    }
                    continue;
                }
                Pending::Value(value, parent) => (value, parent),
            };
            // Every LOCAL heap kind: (kind name, age, epoch, index, raw handle, its slab).
            type SlabLength = fn(&Slabs) -> usize;
            let (kind, is_old, generation, index, raw, slab_length): (
                &str,
                bool,
                u32,
                usize,
                u64,
                SlabLength,
            ) = match value.unpack() {
                ValueRef::Pair(id) if id.region() == LOCAL => (
                    "pair",
                    id.is_old(),
                    id.generation(),
                    id.index(),
                    id.0,
                    |s| s.pairs.len(),
                ),
                ValueRef::Vector(id) if id.region() == LOCAL => (
                    "vector",
                    id.is_old(),
                    id.generation(),
                    id.index(),
                    id.0,
                    |s| s.vectors.len(),
                ),
                ValueRef::Range(id) if id.region() == LOCAL => (
                    "range",
                    id.is_old(),
                    id.generation(),
                    id.index(),
                    id.0,
                    |s| s.vectors.len(),
                ),
                ValueRef::SeqView(id) if id.region() == LOCAL => (
                    "seq-view",
                    id.is_old(),
                    id.generation(),
                    id.index(),
                    id.0,
                    |s| s.vectors.len(),
                ),
                ValueRef::Map(id)
                | ValueRef::Set(id)
                | ValueRef::Failure(id)
                | ValueRef::Record { fields: id, .. }
                | ValueRef::Opaque { fields: id, .. }
                    if id.region() == LOCAL =>
                {
                    ("map", id.is_old(), id.generation(), id.index(), id.0, |s| {
                        s.maps.len()
                    })
                }
                ValueRef::Str(id) if id.region() == LOCAL => (
                    "string",
                    id.is_old(),
                    id.generation(),
                    id.index(),
                    id.0,
                    |s| s.strings.len(),
                ),
                ValueRef::BigInt(id) if id.region() == LOCAL => (
                    "bigint",
                    id.is_old(),
                    id.generation(),
                    id.index(),
                    id.0,
                    |s| s.bigints.len(),
                ),
                ValueRef::Decimal(id) if id.region() == LOCAL => (
                    "decimal",
                    id.is_old(),
                    id.generation(),
                    id.index(),
                    id.0,
                    |s| s.decimals.len(),
                ),
                ValueRef::Ratio(id) if id.region() == LOCAL => (
                    "ratio",
                    id.is_old(),
                    id.generation(),
                    id.index(),
                    id.0,
                    |s| s.ratios.len(),
                ),
                ValueRef::Bytes(id) if id.region() == LOCAL => (
                    "bytes",
                    id.is_old(),
                    id.generation(),
                    id.index(),
                    id.0,
                    |s| s.bytes.len(),
                ),
                ValueRef::Rope(id) if id.region() == LOCAL => (
                    "rope",
                    id.is_old(),
                    id.generation(),
                    id.index(),
                    id.0,
                    |s| s.ropes.len(),
                ),
                ValueRef::Fn(id) | ValueRef::Macro(id) if id.region() == LOCAL => (
                    "closure",
                    id.is_old(),
                    id.generation(),
                    id.index(),
                    id.0,
                    |s| s.closures.len(),
                ),
                _ => continue,
            };
            let Some(slabs) = slabs_for(is_old) else {
                continue;
            };
            check(
                kind,
                is_old,
                generation,
                index,
                slab_length(slabs),
                parent,
                raw,
            );
            if is_old {
                continue;
            }
            // Descend into the nursery kinds that hold heap values. A range's backing
            // vector holds only ints; a seq-view's `[source xform]` shares the vectors
            // slab and its marks.
            match value.unpack() {
                ValueRef::Pair(_) if first_visit(&mut seen_pairs, index) => {
                    let (car, cdr) = young.pairs[index];
                    work.push(Pending::Value(car, raw));
                    work.push(Pending::Value(cdr, raw));
                }
                ValueRef::Vector(_) | ValueRef::SeqView(_)
                    if first_visit(&mut seen_vectors, index) =>
                {
                    work.extend(young.vectors[index].iter().map(|&v| Pending::Value(v, raw)));
                }
                ValueRef::Map(_)
                | ValueRef::Set(_)
                | ValueRef::Failure(_)
                | ValueRef::Record { .. }
                | ValueRef::Opaque { .. }
                    if first_visit(&mut seen_maps, index) =>
                {
                    let node = &young.maps[index];
                    for &(key, entry) in &node.data {
                        work.push(Pending::Value(key, raw));
                        work.push(Pending::Value(entry, raw));
                    }
                    work.extend(
                        node.children
                            .iter()
                            .map(|&child| Pending::Value(Value::map(child), raw)),
                    );
                }
                ValueRef::Fn(_) | ValueRef::Macro(_) if first_visit(&mut seen_closures, index) => {
                    let closure = &young.closures[index];
                    for arm in closure.arms.iter() {
                        work.extend(arm.body.iter().map(|&form| Pending::Value(form, raw)));
                        work.extend(
                            arm.optionals
                                .iter()
                                .map(|&(_, default)| Pending::Value(default, raw)),
                        );
                    }
                    if let Some(env) = closure.env {
                        work.push(Pending::Env(env, raw));
                    }
                }
                _ => {}
            }
        }
    }

    /// The relocated handle of the `i`th explicit root (see [`push_root`]). Read
    /// back by the form-loops in `Interp::eval_str`/`eval_source` after each form:
    /// a collection during form `i` relocates the LOCAL forms `i+1..` that those
    /// loops pushed as roots, so their own `Vec` copies are stale — this returns
    /// the current handle from the (relocated) root stack instead.
    ///
    /// [`push_root`]: Self::push_root
    pub fn root_at(&self, i: usize) -> Value {
        self.roots[i]
    }

    /// The operand-stack slots `start..end`, read in place — a call's arguments where they
    /// lie, for a check that must not copy them (a contract's vouching, ADR-773).
    pub(crate) fn roots_slice(&self, start: usize, end: usize) -> &[Value] {
        &self.roots[start..end]
    }

    /// Overwrite the operand-stack slot at `i` (the VM uses this to write a
    /// computed `let` binding into its frame slot — ADR-076 Stage 2). The slot is
    /// already a tracked root, so the value is relocated by every collection like any
    /// other; writing it is a plain `Vec` store.
    pub fn set_root_at(&mut self, i: usize, v: Value) {
        self.roots[i] = v;
    }
}
