//! The RUNTIME code-region collector — the shared, append-only code region's
//! two-generation aging + single-process compaction, node-liveness drain, and
//! live-globals migration (ADR-091). A child of `heap`, split out of `gc.rs`
//! (which keeps the per-process LOCAL nursery/old collector): these methods and
//! free helpers only touch the RUNTIME region and are independent of the LOCAL
//! collector, so they live on their own. Reaches `Heap`'s private items via
//! `use super::*`, exactly like `gc.rs`.
use super::*;
use crate::core::hashing::FastSet;

/// Which slab a RUNTIME cell lives in, for the drain probe's `visited` set: each slab
/// numbers its cells from 0, so a cell is its slab, its generation and its index.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SlabKind {
    Closure,
    Pair,
    /// vectors, and the ranges and seq-views a vector cell backs
    Vector,
    /// the CHAMP store maps, sets, failures and records share
    Map,
}

/// The RUNTIME cells a drain probe has read: `(slab, generation, index)`.
type Visited = FastSet<(SlabKind, usize, usize)>;

impl Heap {
    /// Number of closures in the shared, append-only RUNTIME region. For
    /// introspection / tests of hot-reload growth (Stage 5 dedup): redefining a
    /// global to *unchanged* code must not increase this; it never decreases
    /// (append-only — old versions stay live for in-flight calls, reclaimed only
    /// by the RUNTIME collector, `runtime_collect`).
    pub fn runtime_closure_count(&self) -> usize {
        self.runtime.cur_code().closures.count()
    }

    /// Tell the RUNTIME collector that a **bulk promote just happened and all of it is
    /// live**, so it re-baselines instead of discovering that the expensive way.
    ///
    /// For a startup image (ADR-218) this is a fact, not a hint: every closure the restore
    /// promoted is bound to a global, so a compaction immediately afterwards walks the whole
    /// region and reclaims nothing — yet it would fire at the first safepoint after the
    /// restore, because the closure count shot past a threshold set while the region was
    /// still empty.
    ///
    /// Applies exactly the rule the safepoint applies after a real collection —
    /// `max(floor, live * 2)` — so this skips only the *discovery*, never the policy.
    /// Raising the threshold can only delay a compaction, and the collector is an
    /// optimisation, so this cannot affect correctness.
    ///
    /// A heap that has **opted out** of automatic runtime collection
    /// ([`set_rt_auto_collect`](Self::set_rt_auto_collect) `false`, threshold `usize::MAX`)
    /// stays opted out: for that heap a finite `max(floor, live * 2)` is not a *raise* but
    /// the re-arm of a collector the caller switched off. That is KI-86's actual mechanism —
    /// a test disabled the collector, loaded a module that the stdlib image restored (which
    /// lands here), and the process-wide `BROOD_RT_GC_FLOOR` another test had leaked
    /// re-armed it, so a later safepoint compacted the region the test was counting. The
    /// entry blamed a worker heap; no process ever ran. It only reproduced on a box with a
    /// LIVE stdlib image, which is why it looked load-dependent.
    pub fn rt_gc_rebaseline_all_live(&mut self) {
        if self.rt_gc_threshold == usize::MAX {
            return;
        }
        let count = self.runtime.cur_code().size_units();
        self.runtime.migrated_units.store(count, Ordering::Relaxed);
        self.rt_gc_threshold = self.floor().max(count.saturating_mul(2));
    }

    /// **RUNTIME-collector exploration (read-only, ADR-076 / `docs/runtime-collector-
    /// exploration.md`).** Count RUNTIME closures *reachable* from the live roots —
    /// the global bindings plus this process's operand stack — by marking the shared
    /// code graph transitively. The difference from [`runtime_closure_count`] is the
    /// **reclaimable** set: superseded versions a future compacting collector could
    /// free. Walks immutable RUNTIME code only; moves and frees nothing. Single-
    /// process view: a *spawned* process holding an older version would keep it live,
    /// so for a multi-process runtime this `live` is a lower bound (`reclaimable` an
    /// upper bound) — adequate for a leak estimate, not for an actual collector.
    pub fn runtime_live_closure_count(&self) -> usize {
        let mut visited: FastSet<usize> = FastSet::default();
        let mut work: Vec<Value> = Vec::new();
        // Seed: every global binding value + this process's in-flight operand roots +
        // its delivered-message (L1) slots, which can park a shared RUNTIME closure.
        work.extend(self.runtime.globals_read().values().copied());
        work.extend(self.roots.iter().copied());
        work.extend(self.msg_roots.iter().flat_map(|t| t.slots.iter()).copied());
        work.extend(self.staged_values());
        while let Some(v) = work.pop() {
            match v.unpack() {
                ValueRef::Fn(id) | ValueRef::Macro(id) if id.region() == RUNTIME => {
                    if visited.insert(id.index()) {
                        let cl = self.closure(id);
                        for arm in cl.arms.iter() {
                            work.extend(arm.body.iter().copied());
                            work.extend(arm.optionals.iter().map(|(_, d)| *d));
                        }
                        // Captured env (a closure promoted from inside a call): walk
                        // its RUNTIME frame chain's bound values for nested closures.
                        let mut cur = cl.env;
                        while let Some(e) = cur {
                            if e == EnvId::GLOBAL || e.region() != RUNTIME {
                                break;
                            }
                            let frame = self.env_frame(e);
                            work.extend(frame.vars.iter().map(|(_, val)| *val));
                            cur = frame.parent;
                        }
                    }
                }
                ValueRef::Pair(id) if id.region() == RUNTIME => {
                    let (h, t) = self.pair(id);
                    work.push(h);
                    work.push(t);
                }
                ValueRef::Vector(id) if id.region() == RUNTIME => {
                    work.extend(self.vector(id).iter().copied());
                }
                ValueRef::Map(id)
                | ValueRef::Set(id)
                | ValueRef::Failure(id)
                | ValueRef::Record { fields: id, .. }
                | ValueRef::Opaque { fields: id, .. }
                    if id.region() == RUNTIME =>
                {
                    // `fold_entries` walks the trie in place — no intermediate Vec
                    // (unlike `map_entries`), which matters on this diagnostics walk.
                    // A set shares the trie (values all `true`), so the same walk covers it.
                    self.fold_entries(id, &mut |k, val| {
                        work.push(k);
                        work.push(val);
                    });
                }
                _ => {}
            }
        }
        visited.len()
    }

    /// **RUNTIME collector — Step 2 (aging).** Start a fresh code generation: flip
    /// `current_gen` so subsequent `def`/`promote` land in the *other* slot, while
    /// the previous generation's code stays fully readable via its own handle
    /// `code_gen` bit (no rewrite — the essence of the 2-generation code
    /// model, ADR-091). Returns whether it aged.
    ///
    /// Only ages when the target slot is **empty** — its previous generation fully
    /// reclaimed (the 2-versions-max rule), so a new gen's handle indices can never
    /// collide with a stale generation's still-live handles. A lightweight atomic
    /// flip: it needs no unique ownership (unlike compaction), so it's the
    /// multi-process reclamation primitive. Freeing the *old* generation once no
    /// live process references it is stage 4 (cooperative liveness).
    pub fn age_runtime(&self) -> bool {
        // A globals snapshot (`%isolate`) does not hold this off. The table it saved is
        // its process's own data (`HeapExtras::globals_snapshots`): that process answers
        // the drain as holding it and copies it out like the rest of what it holds, the
        // load journal's values move with the globals (`migrate_live_globals`), and the
        // restore installs nothing of the vacated generation (`restore_globals`).
        // Exclude every in-flight `promote` for the flip: the write lock waits for all
        // promote read-guards to drain, so no promote's slot reservation and fill can
        // straddle the `current_gen` change (ADR-091 — else the fill hits the wrong
        // generation's slab). Held only across the atomic flip; promotion resumes
        // immediately after, now targeting the new generation.
        let _age_guard = self
            .runtime
            .promote_lock
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let other = rt_partner_gen(self.runtime.cur_gen());
        if !self.runtime.gens[other].load().is_empty() {
            return false;
        }
        // The data space ages with the code space when it holds anything (ADR-1031). What
        // it holds may name the code generation this vacates, so that data generation is
        // copied out with it (`RuntimeCode::forward_out_of`) and freed with it
        // (`Heap::cycle_set`); what lands in the data space from here on names current code.
        let data = self.runtime.cur_data_gen();
        let data_held = !self.runtime.gens[data].load().is_empty();
        if data_held && !self.runtime.gens[rt_partner_gen(data)].load().is_empty() {
            return false;
        }
        self.runtime
            .current_gen
            .store(other, std::sync::atomic::Ordering::Relaxed);
        if data_held {
            self.runtime
                .current_data_gen
                .store(rt_partner_gen(data), Ordering::Relaxed);
        }
        self.runtime.aged_count.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// [`age_runtime`](Self::age_runtime) for the data space alone (ADR-1031): plain data
    /// promoted from here on lands in its other generation, and the one it leaves is
    /// migrated, drained and freed as a code generation is, with no code moved. `false`
    /// when the other generation is not free yet.
    pub fn age_runtime_data(&self) -> bool {
        // The promote lock, as in `age_runtime`: no promotion straddles the flip.
        let _age_guard = self
            .runtime
            .promote_lock
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let other = rt_partner_gen(self.runtime.cur_data_gen());
        if !self.runtime.gens[other].load().is_empty() {
            return false;
        }
        self.runtime
            .current_data_gen
            .store(other, Ordering::Relaxed);
        self.runtime.aged_count.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// The generations freed together by the cycle that vacated `generation`: itself, and
    /// with an aged-out code generation the data generation that aged with it. A data
    /// cycle vacates its one generation.
    fn cycle_set(&self, generation: usize) -> GenSet {
        let set = GenSet::one(generation);
        if rt_is_data_gen(generation) || generation == self.runtime.cur_gen() {
            return set;
        }
        set.with(rt_partner_gen(self.runtime.cur_data_gen()))
    }

    /// Is this process inside [`restore_globals`](Self::restore_globals), holding a saved
    /// table the drain probe cannot see?
    pub(crate) fn restoring_globals(&self) -> bool {
        self.extras().is_some_and(|extras| extras.restoring_globals)
    }

    /// How many times this runtime has aged ([`age_runtime`](Self::age_runtime))
    /// — diagnostic, lets a test confirm the multi-generation collector's aging path
    /// fired end-to-end even when a full free is timing-dependent.
    pub fn runtime_aged_count(&self) -> u64 {
        self.runtime.aged_count.load(Ordering::Relaxed)
    }

    /// How many times a process of this runtime copied its data out of a draining
    /// generation ([`rehome_drain_pins`](Self::rehome_drain_pins)) — diagnostic, lets a test
    /// confirm a drain completed BECAUSE a pinning process copied out (KI-388).
    pub fn runtime_rehomed_count(&self) -> u64 {
        self.runtime.rehomed_count.load(Ordering::Relaxed)
    }

    /// How many times what an open module load stages was walked to tell whether a drain
    /// re-home must wait for it: once a load and drain, however often it is asked (KI-479).
    pub fn runtime_stage_walks(&self) -> u64 {
        self.runtime.stage_walks.load(Ordering::Relaxed)
    }

    /// The RUNTIME code region's current generation slot (0 or 1). Diagnostic /
    /// test observation of the [`age_runtime`](Self::age_runtime) flip.
    pub fn runtime_cur_gen(&self) -> usize {
        self.runtime.cur_gen()
    }

    /// **RUNTIME collector — Stage 4 (single-flight aging gate).** Claim the exclusive
    /// right to run an `age + migrate + drain` cycle: a CAS on the shared `aging` flag.
    /// Returns `true` to the one winner; a loser skips this safepoint (the winner's
    /// cycle will reclaim). Paired with [`end_aging`](Self::end_aging).
    pub fn begin_aging(&self) -> bool {
        self.runtime
            .aging
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Release the single-flight aging gate ([`begin_aging`](Self::begin_aging)).
    pub fn end_aging(&self) {
        self.runtime.aging.store(false, Ordering::Release);
    }

    /// **RUNTIME collector — Stage 4 (live-globals migration, ADR-091).** Re-export the
    /// live globals from the just-aged-out generation `old_gen` into the current
    /// generation — the piece that makes whole-generation reclamation actually
    /// *converge*. Returns how many bindings it migrated.
    ///
    /// **Why it's needed.** [`age_runtime`](Self::age_runtime) only flips which slot new
    /// code lands in; it moves no existing binding. Because Brood's `def` is per-global
    /// (not a whole-module reload that replaces *all* of a module's functions as a
    /// unit), a global defined once and never redefined would stay in `old_gen`
    /// forever and pin it — so the generation never drains and can never be freed. This
    /// copies each live global's RUNTIME sub-graph into the current generation and
    /// repoints the shared globals table at the copy, so `old_gen` is left holding only
    /// superseded versions plus whatever in-flight process state still references it —
    /// which drains as those calls finish (old code vs current code).
    ///
    /// **How it stays safe under concurrency** (this runs on `&self` — the runtime is
    /// shared, no unique ownership):
    /// - It copies into the *current* generation's `boxcar` slab, which peer processes'
    ///   `def`/`promote` also append to — lock-free concurrent appends give disjoint
    ///   indices, so there's no collision.
    /// - It does **not** touch any process's private roots (stacks, captured closures);
    ///   those keep their `old_gen` handles, which stay valid because `old_gen` is
    ///   *retained* (not freed) until the Stage-3 drain says it's unreferenced.
    /// - The reconcile installs a migrated handle **only if the global still resides in
    ///   `old_gen`** — a concurrent redefinition moves the binding to the current
    ///   generation, and that newer value wins (its handle isn't in `old_gen`, so the
    ///   migrated copy is skipped and simply becomes unreferenced, reclaimed later).
    ///   This needs no value-equality: after aging, `old_gen` is frozen — the *only*
    ///   way a binding leaves it is a redefinition into the current generation.
    ///
    /// A no-op (returns 0) unless a prior [`age_runtime`](Self::age_runtime) left
    /// `old_gen != cur_gen` and `old_gen` is non-empty.
    /// **RUNTIME collector — Stage 5 soundness (ADR-091).** Re-home a value resident
    /// in a *non-current* RUNTIME generation into the current generation, deep-copying
    /// its code tree (the same flush [`migrate_live_globals`] uses). A value already in
    /// the current generation — or not a RUNTIME handle — is returned unchanged.
    ///
    /// This closes a drain hole a global `def` could otherwise open. `promote` is a
    /// no-op on an already-RUNTIME value, so `(def k v)` with `v` resident in the
    /// *draining* generation would store that stale handle straight into the shared
    /// globals table — an un-walked GC root — *after* migration moved the live globals
    /// off it, re-pinning a generation a process already reported clean for. If that
    /// process then exits, the drain union can go all-clean and free a still-referenced
    /// generation → dangling handle. Re-homing at def time keeps the invariant "no
    /// shared root points at the draining generation" intact, so the drain gate stays
    /// sound; it also stops migration's reconcile from mistaking a concurrent
    /// `(def k old-gen-value)` for a stale binding and clobbering it.
    ///
    /// The same hole one level down is closed by `promote` itself, which calls this on every
    /// already-shared value it meets inside the structure it copies (`(def k (cons x xs))`
    /// with `xs` draining): re-homing only the top-level value missed a fresh cell whose
    /// tail was old, and the generation was freed under the global.
    ///
    /// **The caller must already hold `promote_lock` (read)** — this is called from
    /// [`Heap::promote_rehome_publish`], which holds one guard across the promote, this
    /// re-home *and* the publishing store, and from inside `promote`, under its guard.
    /// Taking (and releasing) the lock here instead was the TOCTOU that helper's doc
    /// comment describes: the generation this validates against could flip before the
    /// caller stored the handle. A no-op on the default
    /// single-generation path (every RUNTIME value is already current, so the fast-path
    /// check returns immediately).
    pub(crate) fn rehome_to_current_locked(&self, v: Value) -> Value {
        self.rehome_locked(v, false)
    }

    /// [`rehome_to_current_locked`](Self::rehome_to_current_locked) for a value a
    /// promotion meets inside the structure it builds. `into_code`: that structure lives
    /// in the code space, which never refers to the data space (ADR-1031), so a value of
    /// the data space comes back as a copy in the code space even when it is current.
    pub(crate) fn rehome_locked(&self, v: Value, into_code: bool) -> Value {
        // Twice at most: a cycle's map takes a value of the aged-out data generation to
        // the current one, and a holder in the code space then takes that copy in.
        let mut value = v;
        for _hop in 0..2 {
            let moved = runtime_gen_of(value).and_then(|generation| {
                self.copy_out_of_gen_locked(generation, into_code, |old, new, forward| {
                    flush_rt_value(old, new, forward, value)
                })
            });
            match moved {
                Some(copy) => value = copy,
                None => break,
            }
        }
        value
    }

    /// [`rehome_to_current_locked`](Self::rehome_to_current_locked) for an environment
    /// frame: a RUNTIME frame in a non-current generation comes back as its copy in the
    /// current one (through the drain's map, as a value does); any other frame unchanged.
    /// Promotion meets one as the parent of a frame it copies — a closure made inside a
    /// call of an older closure captures that closure's frame.
    pub(crate) fn rehome_env_to_current_locked(&self, env: EnvId) -> EnvId {
        if env == EnvId::GLOBAL || env.region() != RUNTIME {
            return env;
        }
        self.copy_out_of_gen_locked(env.code_gen(), true, |old, new, forward| {
            flush_rt_env(old, new, forward, env)
        })
        .unwrap_or(env)
    }

    /// [`rehome_to_current_locked`](Self::rehome_to_current_locked) for a CHAMP trie
    /// node: a sub-trie a LOCAL map shares with an older RUNTIME map (path copying shares
    /// every untouched branch).
    pub(crate) fn rehome_map_node_locked(&self, node: MapId, into_code: bool) -> MapId {
        if node.region() != RUNTIME {
            return node;
        }
        // Twice at most, as `rehome_locked`.
        let mut node = node;
        for _hop in 0..2 {
            let moved =
                self.copy_out_of_gen_locked(node.code_gen(), into_code, |old, new, forward| {
                    flush_rt_map(old, new, forward, node)
                });
            match moved {
                Some(copy) => node = copy,
                None => break,
            }
        }
        node
    }

    /// Rewrite every value of `table` that lives in RUNTIME generation `generation` to its
    /// copy in the current one. The caller holds `promote_lock` (read).
    pub(crate) fn copy_table_out_of_gen_locked(
        &self,
        generation: usize,
        table: &mut SymbolMap<Value>,
    ) {
        self.copy_out_of_gen_locked(generation, false, |old, new, forward| {
            for value in table.values_mut() {
                *value = flush_rt_value(old, new, forward, *value);
            }
        });
    }

    /// Where a value of RUNTIME generation `generation` must be copied before a new holder
    /// may keep it — the generation whose forwarding map takes it, and the one it lands
    /// in — or `None` when it may stay where it is.
    fn rehome_route(&self, generation: usize, into_code: bool) -> Option<(usize, usize)> {
        let code = self.runtime.cur_gen();
        if !rt_is_data_gen(generation) {
            return (generation != code).then_some((generation, code));
        }
        let data = self.runtime.cur_data_gen();
        if generation == data {
            return into_code.then_some((generation, code));
        }
        // An aged-out data generation. When a code cycle took it along, the cycle's map
        // out of the aged-out code generation takes its values: they may name that code.
        // The copy lands in the current data generation (`RuntimeForward::data_dest`),
        // and a holder in the code space asks again for that copy. Otherwise a data cycle
        // vacated it.
        let code_old = rt_partner_gen(code);
        if !self.runtime.gens[code_old].load().is_empty() {
            return Some((code_old, code));
        }
        Some((generation, if into_code { code } else { data }))
    }

    /// Run `copy` to take a value of RUNTIME generation `generation` to where a new holder
    /// may keep it ([`rehome_route`](Self::rehome_route)), or `None` when it may stay
    /// (nothing to move). `copy` is handed the slabs of the map's own generation, as every
    /// copy is. The caller holds `promote_lock` (read), so the generations cannot flip
    /// under the copy or between it and the caller's store.
    fn copy_out_of_gen_locked<T>(
        &self,
        generation: usize,
        into_code: bool,
        copy: impl FnOnce(&CodeSlabs, &CodeSlabs, &mut RuntimeForward) -> T,
    ) -> Option<T> {
        let (generation, current) = self.rehome_route(generation, into_code)?;
        let old_guard = self.runtime.gens[generation].load();
        let destination_guard = self.runtime.gens[current].load();
        let mut copy = Some(copy);
        let mut run = |forward: &mut RuntimeForward| {
            let copy = copy.take().expect("the copy runs once");
            copy(&old_guard, &destination_guard, forward)
        };
        // Through the drain's map when it is for these generations, so the copy is the one
        // the globals and every re-homed process hold; a fresh map otherwise. Either way
        // the re-homed code's source positions follow it, as aging's migration carries
        // them: without that, a definition published after an aging flip — a module load in
        // flight in another process when the generation turned — kept its code and lost
        // every inner position, and an error inside it reported the CALLER's line (the
        // 2026-10-23 parallel cold load lost them on ~1 module in 25).
        let through_drain = self
            .runtime
            .copy_through_drain_map(generation, current, &mut run);
        Some(through_drain.unwrap_or_else(|| {
            let mut fresh = self.runtime.forward_out_of(generation, current);
            let moved = run(&mut fresh);
            self.runtime.carry_positions(&fresh.pair_log);
            moved
        }))
    }

    /// **RUNTIME collector — a drain this process's data pins, ended by copying.** A process
    /// that still HOLDS a value of the draining generation — a callback kept in its state, a
    /// closure in a memo table, a function in a message it has not read — pins that
    /// generation for as long as it keeps the value, and a long-lived process (an editor's
    /// loop holding its model) keeps it for good: the drain never ends, and every report
    /// meanwhile walks the process's whole heap to find the same answer. So it copies out
    /// instead: every draining-generation handle it holds privately is rewritten to the
    /// value's copy in the current generation, through the drain's own forwarding map
    /// (`RuntimeCode::drain_forward`) — the copy the migrated globals already hold, so `=`
    /// still sees one function — and the process reports clean at its next safepoint.
    ///
    /// Asked for by the drain self-report — the probe found this process dirty in the open
    /// drain ([`rehome_due`](Self::rehome_due)) — and done where the heap may be rewritten:
    /// at the end of this process's own collection (`extra_roots` / `extra_envs` are that
    /// collection's, so nothing it holds is missed) and by the parked-process inspector over
    /// a parked heap. At most once a drain.
    ///
    /// **The compiled arms live on its stack move too**
    /// ([`rewrite_live_arm_handles`](Self::rewrite_live_arm_handles)). A program's top-level
    /// form, or any loop that never returns, stays on the stack for the whole run with its
    /// literals in the generation it was compiled in; left alone, such a process answered
    /// every drain as holding it and the first drain never ended (KI-474). Only a binding
    /// an open module load has staged is waited out
    /// ([`stages_draining_values`](Self::stages_draining_values)).
    ///
    /// Sound for the free: the copy holds only current-generation handles, nothing is
    /// freed here, and the drain still frees only once every live process has reported clean
    /// by the same probe as before — this only makes that report come true. Returns whether
    /// it copied.
    pub(crate) fn rehome_drain_pins(
        &mut self,
        extra_roots: &mut [Value],
        extra_envs: &mut [EnvId],
    ) -> bool {
        let Some((epoch, generation)) = self.rehome_due() else {
            return false;
        };
        let runtime = Arc::clone(&self.runtime);
        // The promote lock, as `rehome_to_current_locked`'s caller holds it: no aging flip
        // while this appends to the current generation.
        let _promote = crate::core::sync::read(&runtime.promote_lock);
        let dest_gen = runtime.current_of(generation);
        let old = runtime.gens[generation].load();
        let new = runtime.gens[dest_gen].load();
        let copied = runtime.copy_through_drain_map(generation, dest_gen, |forward| {
            self.rewrite_private_rt_handles(&old, &new, forward, extra_roots, extra_envs);
            self.rewrite_live_arm_handles(&old, &new, forward);
        });
        // Once a drain, copied or not: with no map for this drain (one armed without a
        // migration) there is nothing to copy through, and the throttled re-walk stands.
        self.extras_mut().rehomed_epoch = Some(epoch);
        if copied.is_none() {
            return false;
        }
        // A local closure keeps its handle while its body moved, and the compiled-code cache
        // is keyed by that handle: what it holds was compiled from the old body. Not after
        // a data cycle (ADR-1031): compiled code holds no handle into the data space — a
        // literal is frozen into the code space when it is lowered (`const_node`) — so what
        // this process compiled stays as it is.
        if !rt_is_data_gen(generation) {
            self.clear_private_code_caches();
        }
        runtime.rehomed_count.fetch_add(1, Ordering::Relaxed);
        // The next report walks again (and finds the process clean), and soon.
        self.p1_dirty_epoch.set(u64::MAX);
        self.p2_dirty_epoch.set(u64::MAX);
        self.drain_report_next_safepoint();
        true
    }

    /// The open drain's `(epoch, generation)` when this process should copy its data out of
    /// it now: the probe last found it dirty in this drain (`p1_dirty_epoch` /
    /// `p2_dirty_epoch` at the drain's epoch — the ask, kept in fields the probe already
    /// has), it has not re-homed for this drain yet, no open module load of it stages a
    /// binding of that generation, and it is not mid-restore of a globals snapshot. Two
    /// field reads and an atomic load for a process that pins nothing.
    fn rehome_due(&self) -> Option<(u64, usize)> {
        if !self.drain_active() {
            return None;
        }
        if self.restoring_globals() {
            return None;
        }
        let (epoch, generation) = self.drain_identity();
        let asked = self.p1_dirty_epoch.get() == epoch || self.p2_dirty_epoch.get() == epoch;
        let rehomed = self.extras().and_then(|extras| extras.rehomed_epoch) == Some(epoch);
        let due =
            asked && !rehomed && !self.stages_draining_values(epoch, self.cycle_set(generation));
        due.then_some((epoch, generation))
    }

    /// Make the next safepoint collect when this process should copy its data out of the
    /// open drain ([`rehome_due`](Self::rehome_due)): the copy-out runs at the end of a
    /// collection, and this is what brings one on.
    pub(crate) fn collect_soon_for_rehome(&mut self) {
        if self.gc_enabled() && self.rehome_due().is_some() {
            self.nursery_budget_left = 0;
        }
    }

    /// Rewrite every RUNTIME handle this process holds PRIVATELY through `forward`, copying
    /// what it names from `old` into `new` on first sight: its roots, the delivered-message
    /// slots, env roots, dynamic bindings, the caught-error payloads and memo stores, the
    /// caller's `extra_roots` / `extra_envs`, and both generations of its LOCAL heap. Not
    /// the shared globals and not its live compiled arms — what compaction adds around this
    /// ([`runtime_collect_with`](Self::runtime_collect_with)) and what a drain re-home must
    /// leave alone ([`rehome_drain_pins`](Self::rehome_drain_pins)).
    fn rewrite_private_rt_handles(
        &mut self,
        old: &CodeSlabs,
        new: &CodeSlabs,
        forward: &mut RuntimeForward,
        extra_roots: &mut [Value],
        extra_envs: &mut [EnvId],
    ) {
        for v in self.roots.iter_mut() {
            *v = flush_rt_value(old, new, forward, *v);
        }
        // Delivered-message slots (L1). A shared RUNTIME closure sent to a parked receiver
        // is handed over BY HANDLE (`copy_cross_heap`'s share-fn path) and parked directly
        // in this slot table — it is not in any LOCAL slab, so the slab rewrite below cannot
        // see it. Without this a queued message's closure is relocated out from under its
        // slot and the `receive` that finally pops it dispatches a stranger (or panics on a
        // dead handle). The LOCAL collector has always treated these as roots.
        for v in self.msg_roots.iter_mut().flat_map(|t| t.slots.iter_mut()) {
            *v = flush_rt_value(old, new, forward, *v);
        }
        for e in self.env_roots.iter_mut() {
            *e = flush_rt_env(old, new, forward, *e);
        }
        for (_, v) in self.dynamics.iter_mut() {
            *v = flush_rt_value(old, new, forward, *v);
        }
        #[cfg(feature = "dev-tools")]
        if let Some(v) = self.extras.as_mut().and_then(|e| e.trace_context.as_mut()) {
            *v = flush_rt_value(old, new, forward, *v);
        }
        if let Some(extras) = self.extras.as_mut() {
            for origin in extras.caught.iter_mut() {
                origin.payload = flush_rt_value(old, new, forward, origin.payload);
            }
            for store in extras.memo_stores.iter_mut() {
                store.entries = flush_rt_value(old, new, forward, store.entries);
            }
            for saved in extras.globals_snapshots.iter_mut() {
                for value in saved.values_mut() {
                    *value = flush_rt_value(old, new, forward, *value);
                }
            }
        }
        // ...and the caller's extra live roots (the auto path's `expr`/`env`).
        for v in extra_roots.iter_mut() {
            *v = flush_rt_value(old, new, forward, *v);
        }
        for e in extra_envs.iter_mut() {
            *e = flush_rt_env(old, new, forward, *e);
        }
        // The LOCAL heap (both generations) — any slot may embed a RUNTIME handle.
        rewrite_local_rt_handles(&mut self.local, old, new, forward);
        if let Some(o) = self.old.as_deref_mut() {
            rewrite_local_rt_handles(o, old, new, forward);
        }
    }

    pub fn migrate_live_globals(&self, old_gen: usize) -> usize {
        let dest_gen = self.runtime.current_of(old_gen);
        // Nothing to move when everything this cycle vacates is empty — the data
        // generation that aged with a code generation counts: its globals move here too.
        if dest_gen == old_gen || self.cycle_set(old_gen).all_empty(&self.runtime) {
            return 0;
        }
        let old_guard = self.runtime.gens[old_gen].load();
        let dst_guard = self.runtime.gens[dest_gen].load();
        let old_slab: &CodeSlabs = &old_guard;
        let dst_slab: &CodeSlabs = &dst_guard;
        let mut forward = self.runtime.forward_out_of(old_gen, dest_gen);

        // (a) Snapshot the shared roots still resident in `old_gen`: globals + the
        // declared `(sig …)` type-exprs. (Read lock — released before the flush.)
        let glob_snap: Vec<(Symbol, Value)> = self
            .runtime
            .globals_read()
            .iter()
            .filter(|(_, v)| value_moves(**v, &forward))
            .map(|(k, v)| (*k, *v))
            .collect();
        let sig_snap: Vec<(Symbol, Value)> = self
            .runtime
            .declared_sigs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, v)| value_moves(**v, &forward))
            .map(|(k, v)| (*k, *v))
            .collect();

        // (b) Trace + copy each into the current generation (off any table lock; the
        // boxcar append is concurrency-safe). Record (symbol, migrated handle).
        let glob_new: Vec<(Symbol, Value)> = glob_snap
            .iter()
            .map(|(k, v)| (*k, flush_rt_value(old_slab, dst_slab, &mut forward, *v)))
            .collect();
        let sig_new: Vec<(Symbol, Value)> = sig_snap
            .iter()
            .map(|(k, v)| (*k, flush_rt_value(old_slab, dst_slab, &mut forward, *v)))
            .collect();

        // (b2) Carry `(form-pos …)` entries for every forwarded pair to its new index,
        // so source positions resolve on the migrated code too. Mirrors compaction.
        self.runtime.carry_positions(&forward.pair_log);

        // (c) Reconcile under the write locks: install a migrated handle only where the
        // binding still points into `old_gen` (a concurrent redefinition wins).
        let mut migrated = 0usize;
        {
            let mut g = self.runtime.globals_write();
            for (k, new_v) in &glob_new {
                if g.get(k).is_some_and(|cur| value_moves(*cur, &forward)) {
                    g.insert(*k, *new_v);
                    migrated += 1;
                }
            }
        }
        {
            let mut s = self
                .runtime
                .declared_sigs
                .write()
                .unwrap_or_else(|e| e.into_inner());
            for (k, new_v) in &sig_new {
                if s.get(k).is_some_and(|cur| value_moves(*cur, &forward)) {
                    s.insert(*k, *new_v);
                }
            }
        }
        // (c2) The load journal's values, replayed by the restore of every open
        // `%isolate`: shared roots like the globals, moved in place under the journal's
        // lock. A definer journals under `promote_lock`, which the flip excluded, so no
        // entry naming the vacated generation can be appended after this.
        {
            let mut journal = self
                .runtime
                .load_journal
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for (_, _, _, write) in journal.entries.iter_mut() {
                match write {
                    LoadWrite::Define { val, .. } => {
                        *val = flush_rt_value(old_slab, dst_slab, &mut forward, *val);
                    }
                    LoadWrite::Registry { path, val, .. } => {
                        for key in path.iter_mut() {
                            *key = flush_rt_value(old_slab, dst_slab, &mut forward, *key);
                        }
                        *val = flush_rt_value(old_slab, dst_slab, &mut forward, *val);
                    }
                    LoadWrite::Undefine { .. } => {}
                }
            }
        }
        // (c3) A cycle of the code space takes the runtime's compiled functions along.
        let carried = if rt_is_data_gen(old_gen) {
            Vec::new()
        } else {
            self.carry_shared_closures(old_slab, dst_slab, &mut forward)
        };
        self.runtime.carry_positions(&forward.pair_log);

        // (d) Keep the map for the drain that follows: whatever still holds an `old_gen`
        // value copies it through THIS map, so it lands on the handle the globals now
        // hold (`=` on functions is handle identity). See `RuntimeCode::drain_forward`.
        *crate::core::sync::lock(&self.runtime.drain_forward) = Some(forward);

        // Bump the version so every process's version-stamped caches (global_ic, the
        // call/global ICs, the shared JIT caches) re-resolve to the migrated handles;
        // clear this process's own caches eagerly (they may hold old_gen handles).
        // The code epoch moves too (ADR-217): migration REWRITES the handles compiled
        // code baked in, so unlike a first-time `def` this must invalidate the JIT.
        self.runtime.version.fetch_add(1, Ordering::Relaxed);
        if rt_is_data_gen(old_gen) {
            // A data cycle moved no code (ADR-1031), and compiled code holds no handle
            // into the data space: the version alone re-reads the globals that moved, and
            // everything compiled stays valid.
            return migrated;
        }
        self.runtime.code_epoch.fetch_add(1, Ordering::Relaxed);
        self.relocated(&carried);
        self.clear_private_code_caches();
        migrated
    }

    /// Count a relocation of shared code, and say of each arm in `right` that its native
    /// code is right after it ([`CompiledArm::vouch`](crate::eval::compile::CompiledArm)).
    /// Every other arm is behind the count from here on and resets when it is next entered.
    fn relocated(&self, right: &[Arc<crate::eval::compile::CompiledArm>]) {
        let before = self.runtime.relocations.fetch_add(1, Ordering::Release);
        #[cfg(feature = "jit")]
        {
            for arm in right {
                arm.vouch(before, before + 1);
            }
            self.jit_suspend_latches_follow(right.iter());
        }
        #[cfg(not(feature = "jit"))]
        let _ = (before, right);
    }

    /// Take the runtime's shared compiled closures through a cycle of the code space, so
    /// what is hot stays compiled (ADR-1031): each closure the cycle's map reached is served
    /// under its new key, and every handle its arms hold is moved in place. Returns the arms
    /// whose native code is right once the relocation is counted.
    ///
    /// A handle lives in three places in an arm, and native code reads the first where it
    /// uses it and compares the other two: the literals (`ConstVal` cells), the closure its
    /// native code is shared under, and the callees a leaf derivation spliced. An arm with a
    /// handle this cannot move is not returned, and an entry no key reaches is left: it goes
    /// when the generation is freed ([`Self::keep_shared_closures`]).
    ///
    /// Safe under running code for the reason [`Self::rewrite_live_arm_handles`] is: a
    /// literal's old handle and its copy both stay valid until the drain frees. Not for a
    /// compaction, whose copies carry the generation they came from: moving a handle twice
    /// would take it for another cell's.
    fn carry_shared_closures(
        &self,
        old: &CodeSlabs,
        new: &CodeSlabs,
        forward: &mut RuntimeForward,
    ) -> Vec<Arc<crate::eval::compile::CompiledArm>> {
        let mut waiting = self.shared_closures_live();
        let mut carried = Vec::new();
        // A nested `(fn …)` is keyed by a cell of its own, which only the literal of the arm
        // that builds it may lead to: go round until a pass reaches nothing new.
        loop {
            let left = waiting.len();
            waiting.retain(|(key, compiled)| {
                let Some(key) = forward.moved_key(*key) else {
                    return true;
                };
                for arm in compiled.compiled_arms() {
                    crate::eval::compile::rewrite_arm_handles(arm, &mut |value| {
                        flush_rt_value(old, new, forward, value)
                    });
                }
                carried.push((key, Arc::clone(compiled)));
                false
            });
            if waiting.len() == left {
                break;
            }
        }
        let moved = |closure| forward.moved_closure(closure);
        let before = self.code_relocations();
        let mut right = Vec::new();
        for arm in carried
            .iter()
            .flat_map(|(_, compiled)| compiled.compiled_arms())
        {
            arm.move_share_key(before, &moved);
            #[cfg(feature = "jit")]
            if arm.move_leaf_callees(&moved) {
                right.push(Arc::clone(arm));
            }
            #[cfg(not(feature = "jit"))]
            right.push(Arc::clone(arm));
        }
        self.shared_closures_rekey(&carried);
        right
    }

    /// Keep the shared compiled closures through the free of `vacated`: those that hold no
    /// handle into it, under a key that is none. Returns their arms. What a process compiled
    /// from the old code after the cycle's map was made is found here and dropped.
    fn keep_shared_closures(&self, vacated: GenSet) -> Vec<Arc<crate::eval::compile::CompiledArm>> {
        let stays = |handle: u64| {
            let closure = ClosureId(handle);
            closure.region() != RUNTIME || !vacated.has(closure.code_gen())
        };
        let kept = self.shared_closures_retain(|key, compiled| {
            let (VmCacheKey::Runtime(handle) | VmCacheKey::Body(handle)) = key;
            stays(handle)
                && compiled.compiled_arms().all(|arm| {
                    let mut clear = true;
                    crate::eval::compile::rewrite_arm_handles(arm, &mut |value| {
                        clear &=
                            !runtime_gen_of(value).is_some_and(|resident| vacated.has(resident));
                        value
                    });
                    clear
                })
        });
        let same = |closure: u64| stays(closure).then_some(closure);
        let before = self.code_relocations();
        kept.iter()
            .flat_map(|compiled| compiled.compiled_arms())
            .filter(|arm| {
                arm.move_share_key(before, &same);
                #[cfg(feature = "jit")]
                return arm.move_leaf_callees(&same);
                #[cfg(not(feature = "jit"))]
                true
            })
            .cloned()
            .collect()
    }

    /// Drop this process's own caches of compiled code and resolved call targets — the
    /// `vm_cache` (keyed on closure handle bits), the global and call-site ICs, the fast
    /// links and the per-arm block registry — after something rewrote the handles they
    /// key on or hold. Peers' caches are version-stamped and clear themselves lazily.
    fn clear_private_code_caches(&self) {
        self.vm_cache.write().clear();
        self.global_ic.borrow_mut().clear();
        self.vm_call_ics.borrow_mut().clear();
        self.vm_fast_links.borrow_mut().clear();
        #[cfg(debug_assertions)]
        self.dbg_site_pos.borrow_mut().clear();
        self.vm_global_ics.borrow_mut().clear();
        // ADR-175 Phase A: the per-arm block registry indexes the tables just cleared,
        // so it clears in lockstep. Live arms re-resolve fresh blocks on their next
        // activation; the currently-executing arm's stale cursors are benign (probes
        // bounds-check → miss, and every entry validates sym+argc+epoch).
        self.arm_ic_blocks.borrow_mut().clear();
        // M2b: base counters reset in lockstep with the registry + tables, so
        // recycled site-id space starts at 0 exactly as it did when bases came
        // from `table.len()` (ADR-096's guards rely on the epoch/sym checks, not
        // on unique ids).
        self.next_ic_base.set(0);
        self.next_gic_base.set(0);
    }

    /// **RUNTIME collector — Stage 4 (free a drained generation).** Reclaim the
    /// aged-out generation `old_gen` — which the Stage-3 union has confirmed no live
    /// process references ([`crate::process::old_gen_drained`]) — by storing a fresh
    /// empty slab into its [`ArcSwap`] slot. The old `Arc<CodeSlabs>` drops once the
    /// last reader guard releases it (there are none, by the drain), reclaiming the
    /// whole superseded generation at once — no per-cell trace, no handle rewrite.
    /// Ends the drain. Returns `false` (a no-op) if `old_gen` is the current
    /// generation or already empty.
    ///
    /// Cross-process cache coherence:
    /// - `version` is bumped, so every process's `global_ic` / call-&-global ICs and
    ///   the shared JIT caches (all `version`/epoch-stamped) miss and re-resolve —
    ///   none can hand back a handle into the freed slab.
    /// - `free_epoch` is bumped, so every process clears its `vm_cache` (keyed on raw
    ///   handle bits, not `version`) on its next lookup — a reused slot's
    ///   bit-identical handle can't hit a stale compiled body.
    ///
    /// This process's own caches are cleared eagerly; the shared JIT caches too.
    ///
    /// SAFETY of the store: the drain guarantees no live process holds a handle into
    /// `old_gen`, so no accessor is (or will be) borrowing into its slab — the old
    /// `Arc` has no live borrow and drops without invalidating a read. (A
    /// concurrent `load()` on the slot is still memory-safe: `ArcSwap` hands out
    /// either the old or new `Arc`, both valid — the drain only rules out a *semantic*
    /// use of an old-gen handle.)
    /// `epoch` is the `drain_epoch` the caller validated the drain at. The free is
    /// **single-flighted through the same gate as aging** and re-validates that epoch
    /// while holding it — see the race this closes, below.
    pub fn free_runtime_gen(&self, old_gen: usize, epoch: u64) -> bool {
        // The destructive store below replaces a whole generation, so it must not run
        // concurrently with an aging cycle (which flips `current_gen` and migrates the live
        // image into the other slot) nor with a second freer.
        //
        // Before this, `free_drained_gen` validated the drain and then read `drain_gen()`
        // *separately*, and the free itself ran outside `begin_aging`'s CAS. Two processes
        // could both pass the validation and both enter; the first frees and ends the drain,
        // a third then ages — flipping `current_gen` to the just-freed slot and migrating
        // every live global into it — and the second, still holding its stale view, stores an
        // empty slab over **the current generation**. Every migrated global's handle then
        // points into an empty `boxcar`: `expect("runtime closure handle")`, or a recycled
        // slot read. The shorter variant needs no double-entry at all, only the split read:
        // validate for gen 0, someone else frees and re-arms a drain of gen 1, then
        // `drain_gen()` returns 1 and this frees a generation that is neither drained nor
        // dead. A milder outcome of the same race — a late `end_gen_drain` clearing a newly
        // armed drain — wedges aging permanently behind the 2-versions-max back-pressure,
        // so the region grows without bound.
        //
        // Reachable by default in any multi-process program once the shared closure count
        // crosses `rt_gc_floor` (4096): a `spawn` fan-out with a capturing thunk promotes one
        // RUNTIME closure per spawn, and every process arrives at this path in the same window.
        if !self.begin_aging() {
            return false; // an aging cycle or another freer owns the region right now
        }
        // Two callers, two liveness proofs. The cooperative drain (`free_drained_gen`)
        // arms one and must own *this* epoch and generation; the single-process path frees
        // after `runtime_gen_referenced` says no, with no drain armed at all. Accept either,
        // and refuse when a drain is armed that this call does not own — that is exactly the
        // stale-view case.
        let drain_armed = self.runtime.drain_active.load(Ordering::Acquire);
        let owns_drain = drain_armed
            && self.runtime.drain_epoch.load(Ordering::Relaxed) == epoch
            && self.runtime.drain_gen.load(Ordering::Relaxed) == old_gen;
        // A queued `Message::FnShared` holds a handle into `old_gen` that is in NO heap and
        // no process's roots, so neither liveness proof above can see it — and the drain's
        // cached clean ack explicitly assumes such a handle cannot exist ("messages
        // deep-copy"). The in-flight pin is that assumption's replacement: refuse while any
        // shared-closure message is outstanding against this generation. Released by
        // `GenPin::drop`, so a discarded message cannot strand the veto.
        // And an outstanding globals snapshot is another off-graph holder (KI-259): it may
        // predate the aging that vacated `old_gen`, so its restore would reinstall handles
        // into the slab this would free.
        let vacated = self.cycle_set(old_gen);
        let ok = (owns_drain || !drain_armed)
            && old_gen != self.runtime.current_of(old_gen)
            // With no drain there is nothing to end, so an empty generation is left alone.
            // An owned drain is always ended: left armed over generations that hold
            // nothing, it would hold every later cycle off for good.
            && (owns_drain || !vacated.all_empty(&self.runtime))
            && vacated.generations().all(|generation| {
                self.runtime.gen_inflight[generation].load(Ordering::Acquire) == 0
            });
        if !ok {
            self.end_aging();
            return false;
        }
        let out = self.free_runtime_gen_locked(old_gen, owns_drain);
        self.end_aging();
        out
    }

    /// The destructive half of [`free_runtime_gen`], run with the aging gate held and the
    /// drain epoch re-validated. Split out so the gate is released on every path.
    fn free_runtime_gen_locked(&self, old_gen: usize, owns_drain: bool) -> bool {
        // Drop the whole generation: store a fresh empty slab; the old `Arc` releases
        // when the last (already none, by the drain) reader guard does.
        // With an aged-out code generation goes the data generation that aged with it.
        let vacated = self.cycle_set(old_gen);
        for generation in vacated.generations() {
            self.runtime.gens[generation].store(Arc::new(CodeSlabs::default()));
        }
        // Replaced `gens[old_gen]`'s `Arc` — bump the pinned-read cache version so every
        // process re-`load_full`s instead of cloning its now-stale cached `Arc` (Release,
        // after the store, so a consumer that sees the new version also sees the new slab).
        self.runtime.gen_version.fetch_add(1, Ordering::Release);
        // A data generation held no code and nothing compiled names it (ADR-1031): the
        // caches of compiled code, the code epoch and the relocation count stay as they are.
        if !rt_is_data_gen(old_gen) {
            // Invalidate the version-stamped caches (global_ic, call/global ICs, JIT)…
            // — including the code epoch (ADR-217): the generation's slabs are gone, so any
            // native code holding a handle into them must be re-tiered, not just re-resolved.
            self.runtime.version.fetch_add(1, Ordering::Relaxed);
            self.runtime.code_epoch.fetch_add(1, Ordering::Relaxed);
            // …and the handle-keyed vm_cache (via free_epoch) across every process.
            // `Release`, paired with the `Acquire` in `free_epoch_now`: a process that
            // observes the bump must also observe the empty-slab store above it, since what
            // this stamp gates is whether a cached arm's RUNTIME handles still address
            // anything.
            self.runtime.free_epoch.fetch_add(1, Ordering::Release);
            // Eagerly clear this process's caches (peers clear lazily on their next use).
            self.clear_private_code_caches();
            self.seen_free_epoch
                .set(self.runtime.free_epoch.load(Ordering::Relaxed));
            // Drop the shared JIT-code caches (the version bump already epoch-invalidated
            // them; clearing reclaims the memory and prevents a recycled id lingering).
            if let Ok(mut c) = self.runtime.jit_code_cache.write() {
                c.clear();
            }
            if let Ok(mut c) = self.runtime.jit_inline_cache.write() {
                c.clear();
            }
            // ...and the runtime-shared compiled closures (ADR-175), for exactly the reason
            // the line above gives: an entry's arms can hold RUNTIME handles into the slab
            // just dropped, and its key is a closure handle whose `(gen, index)` bits a later
            // aging cycle can reproduce bit-identically in the recycled slot. The `free_epoch`
            // stamp is the primary guard (bumped above), but a stamp alone leaves the entries
            // and their `Arc`s in the map forever; taking this write lock reclaims them and
            // gives the lookup a happens-before it can rely on. The closures the cycle
            // carried hold nothing of the generation: they stay, native code and all.
            #[cfg(feature = "jit")]
            self.jit_suspend_latches_clear();
            let kept = self.keep_shared_closures(vacated);
            self.relocated(&kept);
            // Purge the freed generation's `(form-pos …)` entries. They are keyed by
            // `(code_gen, index)`, so a *later* generation minted in this reclaimed slot
            // reuses exactly these keys: without the purge the leftovers alias fresh pairs
            // (a stranger's line in an error message) and, since nothing else ever removes
            // them, accumulate for the life of the runtime.
        }
        {
            let mut p = self
                .runtime
                .positions
                .write()
                .unwrap_or_else(|e| e.into_inner());
            p.retain(|&key, _| !vacated.has((key >> 32) as usize));
        }
        // End the drain only if this call actually owned one. Ending unconditionally was
        // the milder half of the same race: a late free could clear a drain armed by a
        // *newer* cycle, leaving `drain_active` false with the other generation non-empty —
        // which parks aging forever behind the 2-versions-max back-pressure and grows the
        // region without bound.
        if owns_drain {
            self.end_gen_drain();
        }
        true
    }

    /// **RUNTIME collector — Stage 3 (cooperative liveness probe).** Is generation
    /// `gen` still *referenced* by any live code, as seen from this process? Walks
    /// the shared roots (the global bindings + declared `(sig …)` type-exprs) and
    /// this process's own private roots — the operand/env stack, dynamic bindings,
    /// both LOCAL heap generations, and the live VM arms mid-execution — following
    /// RUNTIME handles transitively, and returns `true` the instant it reaches a
    /// live handle in generation `gen`. Read-only: moves and frees nothing.
    ///
    /// This is the per-process half of the Stage 3 union that decides when an
    /// aged-out old generation may be freed (Stage 4): the generation is dead only
    /// when *every* live process (and the shared globals) reports `false`. For a
    /// single-process runtime this heap sees the whole picture, so its answer is
    /// exact. A process holding an old-generation closure in a local variable,
    /// mid-call, or captured in data keeps that generation pinned — old code lives
    /// until no process still runs it.
    ///
    /// The per-process **caches** (`vm_cache`/`global_ic`/…) are deliberately *not*
    /// scanned: they hold RUNTIME handles too, but rebuild lazily, so Stage 4 clears
    /// them when it frees a generation (as [`runtime_collect`] already does) rather
    /// than treating a cached handle as a live pin. Only the live VM arms — which
    /// are mid-execution and can't be cleared — are scanned.
    pub fn runtime_gen_referenced(&self, generation: usize) -> bool {
        self.runtime_gen_referenced_impl(self.cycle_set(generation), true)
    }

    /// The **private-only** reachability probe: like [`runtime_gen_referenced`] but
    /// *without* seeding the shared globals + `(sig …)` roots — it walks only this
    /// process's own roots, local heap, and live VM arms. Used by the drain self-report
    /// ([`Self::report_gen_liveness`]): the drain arms only after `migrate_live_globals`
    /// moved every value off the draining generation, and post-aging no shared root can
    /// come to point at it again, so the shared roots provably never reach it — including
    /// them is O(globals) cost with no effect. The only way a process can genuinely pin
    /// the generation is a handle it captured *privately* before the migration, which
    /// this probe still catches.
    fn runtime_gen_referenced_private(&self, vacated: GenSet) -> bool {
        // An empty generation slot is trivially dead — the common case.
        if vacated.all_empty(&self.runtime) {
            return false;
        }
        let mut visited: Visited = FastSet::default();
        let mut visited_env: FastSet<(usize, usize)> = FastSet::default();
        let mut work: Vec<Value> = Vec::new();
        let mut env_work: Vec<EnvId> = Vec::new();

        // Both phases below are guarded by a stale-dirty throttle. The design assumed
        // Phase 1 was cheap enough to run unconditionally; that holds only while the seed
        // is small, and `roots` — the VM operand/env stack — grows with recursion depth.
        // A process 100 000 frames deep seeds ~1.7 million values per walk (KI-14).
        let epoch = self.runtime.drain_epoch.load(Ordering::Relaxed);

        // **A cached stale-dirty verdict short-circuits the WHOLE probe, Phase 1 included**:
        // the verdict is `true` regardless of what Phase 1 would find, and Phase 1 is not
        // cheap for a deeply recursing process (KI-14). (A re-home asked for and not yet
        // made needs no throttle of its own: a process dirty via Phase 2 has this one, and
        // one dirty via Phase 1 is cheap to re-walk or has the Phase-1 throttle below.)
        if self.p2_dirty_epoch.get() == epoch {
            let t = self.p2_dirty_tick.get().wrapping_add(1);
            self.p2_dirty_tick.set(t);
            if !t.is_multiple_of(P2_REVALIDATE_STRIDE) {
                return true; // stale-dirty: skip both walks this safepoint
            }
        }

        // The Phase-1 throttle proper, for a process dirty *via Phase 1* — deep in
        // draining-generation code, which the hoisted Phase-2 check above does not cover.
        // Gated on seed size so a shallow process is never throttled and keeps reporting
        // its transition to clean on the very next safepoint.
        let p1_seed =
            self.roots.len() + self.env_roots.len() + self.dynamics.len() + self.live_vm_arms.len();
        let p1_large = p1_seed > P1_LARGE_SEED;
        if self.p1_dirty_epoch.get() == epoch {
            let t = self.p1_dirty_tick.get().wrapping_add(1);
            self.p1_dirty_tick.set(t);
            // A large seed re-validates every `P1_REVALIDATE_STRIDE` reports from the first.
            // A small one re-validates at every report for its first `P1_PROMPT_REPORTS`, so a
            // process that stops running draining-generation code still acks at once; one
            // that is STILL dirty after that is running old code it will not return from (a
            // game's or a server's loop, its frames on the stack for the life of the process),
            // and it backs off: at each power of two, then every `P1_BACKOFF_REPORTS`.
            if !p1_revalidation_due(t, p1_large) {
                return true; // stale-dirty: skip the O(depth) re-walk this safepoint
            }
        }
        if self.seed_phase1_and_walk(
            vacated,
            false,
            &mut work,
            &mut env_work,
            &mut visited,
            &mut visited_env,
        ) {
            // Note the epoch the process is dirty in: what throttles a large seed's re-walk
            // (the check above is gated on `p1_large`, so a shallow process still re-walks
            // at once) and what asks for a re-home (`rehome_due`), for every process.
            if self.p1_dirty_epoch.get() != epoch {
                self.p1_dirty_epoch.set(epoch);
                self.p1_dirty_tick.set(0);
            }
            return true;
        }
        // Clean via Phase 1 — disarm so a later re-dirty is caught at once.
        self.p1_dirty_epoch.set(u64::MAX);

        // Phase 2 (expensive: the whole LOCAL heap) is **throttled once it has found this
        // process dirty for the current drain epoch**. A process pinned by a RUNTIME handle
        // embedded in its LOCAL data (e.g. a large live message backlog carrying a
        // closure-as-data) is dirty until that data dies; without throttling it re-walks its
        // entire O(heap) graph on *every* safepoint for the whole epoch — quadratic, and the
        // dominant cost of a `spawn` fan-out under a lingering drain (a ~300× regression:
        // the root, dirty via Phase 2 over a growing 65k-cell heap, re-walked it tens of
        // thousands of times in one epoch). Re-validating only every `P2_REVALIDATE_STRIDE`
        // safepoints bounds that to 1/stride. Sound: a stale-dirty verdict only *delays*
        // drain completion (never fabricates a clean ack), and a process that becomes clean
        // re-validates within a stride. Only Phase-2 dirtiness arms the throttle — a process
        // dirty via Phase 1 (running old-gen code) sets its own, separately-gated throttle,
        // which stays disarmed for a shallow process — so such a process still reports its
        // transition to clean immediately (the drain-completion tests rely on that
        // promptness). The stale-dirty short-circuit itself is hoisted to the TOP of this
        // function; see the comment there for why.
        let dirty = self.seed_phase2_and_walk(
            vacated,
            &mut work,
            &mut env_work,
            &mut visited,
            &mut visited_env,
        );
        if dirty {
            // Arm / keep the re-validation throttle for this epoch (also the re-home's ask,
            // `rehome_due`).
            if self.p2_dirty_epoch.get() != epoch {
                self.p2_dirty_epoch.set(epoch);
                self.p2_dirty_tick.set(0);
            }
        } else {
            // Clean via Phase 2 — disarm so a later re-dirty re-walks at once. (Belt-and-
            // braces: the caller acks a clean process, and the ack `Cell` then short-circuits
            // this whole probe for the rest of the epoch.)
            self.p2_dirty_epoch.set(u64::MAX);
        }
        dirty
    }

    /// The authoritative reachability probe used by the drain-completion / free path
    /// ([`runtime_gen_referenced`]): both phases, seeding the shared globals + `(sig …)`
    /// roots too, and **never throttled** — it decides an actual free, so it always walks.
    fn runtime_gen_referenced_impl(&self, vacated: GenSet, include_shared: bool) -> bool {
        // An empty generation slot is trivially dead — the common case (normal runs
        // never age, so `gens[1]` stays empty and this short-circuits).
        if vacated.all_empty(&self.runtime) {
            return false;
        }
        // `visited` keys on (gen, index): the two generations share one index space,
        // so a bare slab index would conflate gen-0 #5 with gen-1 #5.
        let mut visited: Visited = FastSet::default();
        let mut visited_env: FastSet<(usize, usize)> = FastSet::default();
        let mut work: Vec<Value> = Vec::new();
        let mut env_work: Vec<EnvId> = Vec::new();
        self.seed_phase1_and_walk(
            vacated,
            include_shared,
            &mut work,
            &mut env_work,
            &mut visited,
            &mut visited_env,
        ) || self.seed_phase2_and_walk(
            vacated,
            &mut work,
            &mut env_work,
            &mut visited,
            &mut visited_env,
        )
    }

    /// **Phase 1** of the RUNTIME-generation reachability probe — the CHEAP roots, walked
    /// to fixpoint with an early exit. The private roots and live VM arms are O(process
    /// stack + arm count); the local heap ([`seed_phase2_and_walk`]) is O(heap size). A
    /// drain's overwhelmingly common pin is a process *running* old-gen code — its live arm
    /// sits here — so checking these first lets a pinning process's per-safepoint report
    /// short-circuit without paying the O(heap) seed at all. The two-batch split is
    /// semantics-preserving: same seed set, same transitive rule; the shared `visited` sets
    /// carry across so Phase 2 never re-walks Phase 1's graph.
    fn seed_phase1_and_walk(
        &self,
        vacated: GenSet,
        include_shared: bool,
        work: &mut Vec<Value>,
        env_work: &mut Vec<EnvId>,
        visited: &mut Visited,
        visited_env: &mut FastSet<(usize, usize)>,
    ) -> bool {
        // --- Shared roots: globals + declared `(sig …)` type-exprs. Skipped by the
        // private probe (the drain self-report) — see `runtime_gen_referenced_private`. ---
        // An OPEN module load's staged bindings (ADR-344) are this process's private roots:
        // promoted handles not yet on the shared graph, live until published or discarded.
        work.extend(self.staged_values());
        if include_shared {
            work.extend(self.runtime.globals_read().values().copied());
            work.extend(
                self.runtime
                    .declared_sigs
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .copied(),
            );
        }
        // --- This process's private roots (operand/env stack, dynamics). ---
        work.extend(self.roots.iter().copied());
        env_work.extend(self.env_roots.iter().copied());
        work.extend(self.dynamics.iter().map(|(_, v)| *v));
        // Delivered-message slots (L1). `copy_cross_heap`'s share-fn path hands an
        // already-shared RUNTIME closure to a parked receiver BY HANDLE, and
        // `try_deliver_local` parks that handle here — not in any LOCAL slab, so Phase 2
        // cannot see it. The share-fn soundness argument ("a shared handle retained in
        // `dst`'s LOCAL data is seen by the drain's Phase 2") holds for a handle embedded
        // in copied data, but not for the top-level value sitting in this slot table. A
        // selective `receive` can leave a slot occupied indefinitely, so without seeding
        // it the drain frees a generation still referenced by a queued message.
        work.extend(self.msg_roots.iter().flat_map(|t| t.slots.iter()).copied());
        #[cfg(feature = "dev-tools")]
        work.extend(self.trace_context());
        if let Some(extras) = self.extras() {
            work.extend(extras.caught.iter().map(|o| o.payload));
            // `defmemo` stores (ADR-670) may hold a shared handle, a registry's table say.
            work.extend(extras.memo_stores.iter().map(|store| store.entries));
            // The tables its open `%isolate`s saved: a restore puts them back.
            work.extend(
                extras
                    .globals_snapshots
                    .iter()
                    .flat_map(|saved| saved.values().copied()),
            );
        }
        // --- Live VM arms mid-execution: RUNTIME literals baked into Const/MakeClosure
        // (the one holder off the GC root graph, mirroring compaction's step 3b). Read
        // them via the arm-handle visitor, returning each value unchanged. ---
        //
        // **Visit each DISTINCT arm once.** `live_vm_arms` is a per-frame stack, so a
        // recursive function occupies one entry per *active frame* — a 100 000-deep parse
        // holds 100 000 entries that are all the same `Arc`. An arm's handle set doesn't
        // depend on which frame is running it, so walking it once per distinct arm is
        // equivalent and collapses that to a handful.
        //
        // Without the dedup this walk alone is O(depth × arm size). It is one of three
        // things that made a deep process's probe explode under KI-14; the throttles in
        // `runtime_gen_referenced_private` bound how often the probe runs, while this bounds
        // what a single run costs. (It iterates in place: no `Vec<Arc<_>>` clone, so no
        // atomic increment per active frame.)
        self.push_live_arm_handles(work);
        self.walk_reaches_gen(vacated, work, env_work, visited, visited_env)
    }

    /// Rewrite the RUNTIME literals of every compiled arm live on this process's stack
    /// through `forward`, each distinct arm once. An arm can be shared with other
    /// processes, and they may read a literal while this stores it: each literal is one
    /// atomic cell ([`ConstVal`](crate::eval::compile::ConstVal)) read at its point of
    /// use, both the old handle and its copy stay valid until the drain frees, and a
    /// process that read the old one holds it in a root its own report still finds.
    fn rewrite_live_arm_handles(
        &self,
        old: &CodeSlabs,
        new: &CodeSlabs,
        forward: &mut RuntimeForward,
    ) {
        let mut seen_arms: FastSet<*const crate::eval::compile::CompiledArm> = FastSet::default();
        for arm in self.live_vm_arms.iter() {
            if !seen_arms.insert(Arc::as_ptr(arm.arc())) {
                continue;
            }
            crate::eval::compile::rewrite_arm_handles(arm, &mut |value| {
                flush_rt_value(old, new, forward, value)
            });
        }
    }

    /// Does an open module load of this process stage a binding that reaches the
    /// draining generation? A staged binding is published when its load commits, so a
    /// drain re-home waits the load out.
    ///
    /// A yes is kept with the innermost open frame until that load ends
    /// ([`LoadStage::draining_epoch`]): the walk reads all the load has defined so far, and
    /// it is asked for at every drain report. A module that built large data took minutes
    /// where it needed seconds, nine tenths of them here (KI-479). A yes that has gone stale
    /// only delays the re-home, never frees anything.
    fn stages_draining_values(&self, epoch: u64, vacated: GenSet) -> bool {
        let Some(innermost) = self.cold().and_then(|cold| cold.load_stages.last()) else {
            return false;
        };
        let known = self.cold().is_some_and(|cold| {
            cold.load_stages
                .iter()
                .any(|s| s.draining_epoch.get() == epoch)
        });
        if known {
            return true;
        }
        let mut work: Vec<Value> = self.staged_values().collect();
        if work.is_empty() {
            return false;
        }
        self.runtime.stage_walks.fetch_add(1, Ordering::Relaxed);
        let draining = self.walk_reaches_gen(
            vacated,
            &mut work,
            &mut Vec::new(),
            &mut Visited::default(),
            &mut FastSet::default(),
        );
        if draining {
            innermost.draining_epoch.set(epoch);
        }
        draining
    }

    /// Queue every RUNTIME literal the compiled arms live on this process's stack embed,
    /// each distinct arm once.
    fn push_live_arm_handles(&self, work: &mut Vec<Value>) {
        let mut seen_arms: FastSet<*const crate::eval::compile::CompiledArm> = FastSet::default();
        for arm in self.live_vm_arms.iter() {
            if !seen_arms.insert(Arc::as_ptr(arm.arc())) {
                continue;
            }
            crate::eval::compile::rewrite_arm_handles(arm, &mut |v| {
                work.push(v);
                v
            });
        }
    }

    /// **Phase 2** of the RUNTIME-generation reachability probe — the LOCAL heap (both
    /// generations): immutable data can embed a captured RUNTIME handle, the one place the
    /// shared-root walk can't reach. Only worth running when the cheap roots (Phase 1)
    /// didn't already pin the gen. Every cell is read in place: a LOCAL handle or an atom
    /// is passed over where it lies, a handle in the draining generation answers at once,
    /// and only a RUNTIME handle of another generation is queued, for the walk to follow.
    /// Queuing every value first held the whole heap in one growing vector per probe —
    /// most of what a pinned editor's loop spent its time on.
    fn seed_phase2_and_walk(
        &self,
        vacated: GenSet,
        work: &mut Vec<Value>,
        env_work: &mut Vec<EnvId>,
        visited: &mut Visited,
        visited_env: &mut FastSet<(usize, usize)>,
    ) -> bool {
        // `true` when `v` is in the draining generation; a RUNTIME handle elsewhere queued
        let mut note = |v: Value| match runtime_gen_of(v) {
            Some(resident) if vacated.has(resident) => true,
            Some(_) => {
                work.push(v);
                false
            }
            None => false,
        };
        let mut note_env = |e: EnvId| {
            if e == EnvId::GLOBAL || e.region() != RUNTIME {
                return false;
            }
            if vacated.has(e.code_gen()) {
                return true;
            }
            env_work.push(e);
            false
        };
        for slabs in [Some(&self.local), self.old_opt()].into_iter().flatten() {
            for (a, b) in slabs.pairs.iter() {
                if note(*a) || note(*b) {
                    return true;
                }
            }
            for vec in slabs.vectors.iter() {
                if vec.iter().any(|x| note(*x)) {
                    return true;
                }
            }
            for node in slabs.maps.iter() {
                // Its child nodes too (KI-475): a map changed by `assoc` is LOCAL along the
                // changed path and shares every other branch with the RUNTIME map by handle.
                if node.data.iter().any(|(k, v)| note(*k) || note(*v))
                    || node.children.iter().any(|child| note(Value::Map(*child)))
                {
                    return true;
                }
            }
            for cl in slabs.closures.iter() {
                for arm in cl.arms.iter() {
                    if arm.body.iter().any(|x| note(*x))
                        || arm.optionals.iter().any(|(_, d)| note(*d))
                    {
                        return true;
                    }
                }
                if cl.env.is_some_and(&mut note_env) {
                    return true;
                }
            }
            for fr in slabs.envs.iter() {
                if fr.vars.iter().any(|(_, v)| note(*v)) || fr.parent.is_some_and(&mut note_env) {
                    return true;
                }
            }
        }
        self.walk_reaches_gen(vacated, work, env_work, visited, visited_env)
    }

    /// Drive the transitive reachability walk over the seeded `work`/`env_work` lists to
    /// fixpoint, following every RUNTIME sub-handle; return `true` the instant a handle in
    /// generation `gen` is seen. Shared by both phases of `runtime_gen_referenced_impl`
    /// (the `visited` sets carry across phases so Phase 2 never re-walks Phase 1's graph).
    ///
    /// EVERY kind counts: a string, a bignum, a rope, a range in the draining generation
    /// is freed with it as surely as a closure is, so a process holding one is not clean.
    /// (The walk once matched only closures, pairs, vectors and maps, and passed over the
    /// rest — a constant string read from a global into a process's data did not pin.)
    /// What `visited` records is keyed by the SLAB too: pair 5 and vector 5 are different
    /// cells, and keying by index alone let one stand in for the other and go unread.
    fn walk_reaches_gen(
        &self,
        vacated: GenSet,
        work: &mut Vec<Value>,
        env_work: &mut Vec<EnvId>,
        visited: &mut Visited,
        visited_env: &mut FastSet<(usize, usize)>,
    ) -> bool {
        // --- Transitive walk. Detect generation `gen`; follow every RUNTIME sub-handle
        // (a gen-current closure can embed a gen-`gen` handle in a body/env). ---
        loop {
            while let Some(env) = env_work.pop() {
                if env == EnvId::GLOBAL || env.region() != RUNTIME {
                    continue;
                }
                if vacated.has(env.code_gen()) {
                    return true;
                }
                if visited_env.insert((env.code_gen(), env.index())) {
                    let frame = self.env_frame(env);
                    work.extend(frame.vars.iter().map(|(_, v)| *v));
                    if let Some(p) = frame.parent {
                        env_work.push(p);
                    }
                }
            }
            let Some(v) = work.pop() else { break };
            let Some(handle) = v.heap_handle().filter(|h| h.region() == RUNTIME) else {
                continue;
            };
            if vacated.has(handle.code_gen()) {
                return true;
            }
            // A cell of the other generation: read what it holds, once.
            let mut first_visit =
                |slab: SlabKind| visited.insert((slab, handle.code_gen(), handle.index()));
            match v.unpack() {
                ValueRef::Fn(id) | ValueRef::Macro(id) => {
                    if first_visit(SlabKind::Closure) {
                        let cl = self.closure(id);
                        for arm in cl.arms.iter() {
                            work.extend(arm.body.iter().copied());
                            work.extend(arm.optionals.iter().map(|(_, d)| *d));
                        }
                        if let Some(e) = cl.env {
                            env_work.push(e);
                        }
                    }
                }
                ValueRef::Pair(id) => {
                    if first_visit(SlabKind::Pair) {
                        let (h, t) = self.pair(id);
                        work.push(h);
                        work.push(t);
                    }
                }
                // A range and a seq-view are a vector cell behind a wrapper.
                ValueRef::Vector(id) | ValueRef::Range(id) | ValueRef::SeqView(id) => {
                    if first_visit(SlabKind::Vector) {
                        work.extend(self.vector(id).iter().copied());
                    }
                }
                ValueRef::Map(id)
                | ValueRef::Set(id)
                | ValueRef::Failure(id)
                | ValueRef::Record { fields: id, .. }
                | ValueRef::Opaque { fields: id, .. } => {
                    // Node by node, not `fold_entries`: a child node has a generation of its
                    // own, and reading only the entries below it never asked which (KI-475).
                    if first_visit(SlabKind::Map) {
                        let node = self.map_node(id);
                        work.extend(node.data.iter().flat_map(|(k, val)| [*k, *val]));
                        work.extend(node.children.iter().map(|child| Value::Map(*child)));
                    }
                }
                // A string, number, bytes or rope holds no handle: only its own generation
                // mattered, and that was answered above.
                _ => {}
            }
        }
        false
    }

    /// **RUNTIME collector — Stage 3b (begin a cooperative drain).** Arm a drain of
    /// the aged-out generation `old_gen`: bump the strictly-monotonic drain epoch
    /// (so no ack from a prior drain can count) and clear the ack table, so every
    /// live process must re-report clean before the generation is considered dead.
    /// Returns the new epoch. Shared via the runtime `Arc`, so any process observes
    /// the drain at its next [`report_gen_liveness`](Self::report_gen_liveness).
    ///
    /// Ordered so a concurrent reader sees a consistent drain: `drain_gen` and the
    /// epoch (and the ack clear) are published *before* `drain_active` flips true.
    pub fn begin_gen_drain(&self, old_gen: usize) -> u64 {
        let rt = &self.runtime;
        rt.drain_gen.store(old_gen, Ordering::Relaxed);
        let epoch = rt.drain_epoch.fetch_add(1, Ordering::Relaxed) + 1;
        {
            // Clear the ack table AND reset the O(1) completion counter to 0 under the
            // SAME write lock, so a concurrent `report_gen_liveness` insert+increment
            // (also under this lock) can't interleave between the two and leave a live
            // ack uncounted — an undercount would hold the gate shut and leak the gen.
            let mut acks = rt.drain_acks.write().unwrap_or_else(|e| e.into_inner());
            acks.clear();
            rt.drain_acked.store(0, Ordering::Relaxed);
        }
        rt.drain_active.store(true, Ordering::Release);
        // Arm the arming process's self-report to fire on its very next safepoint (rather than
        // up to a stride later), so a drain it starts completes promptly — the drain-completion
        // path drives progress off this process. Other processes fire within a stride, which is
        // ample for a lingering fan-out.
        self.drain_report_next_safepoint();
        epoch
    }

    /// Make this process's next safepoint run its drain self-report
    /// ([`drain_report_due`](Self::drain_report_due)) instead of waiting out the stride.
    fn drain_report_next_safepoint(&self) {
        // the next tick lands on a stride boundary
        self.drain_report_tick
            .set(DRAIN_REPORT_STRIDE.wrapping_sub(1));
    }

    /// **RUNTIME collector — Stage 3b (end a drain).** Disarm the current drain
    /// (Stage 4 calls this once the generation is freed, or to abandon a drain). The
    /// epoch is left monotonically advanced; the ack table is cleared. After this,
    /// [`report_gen_liveness`](Self::report_gen_liveness) is inert again.
    pub fn end_gen_drain(&self) {
        let rt = &self.runtime;
        rt.drain_active.store(false, Ordering::Release);
        rt.drain_acks
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        // Its forwarding map names handles in a generation about to be freed (or one no
        // drain is reclaiming any more): nothing may copy through it again.
        *crate::core::sync::lock(&rt.drain_forward) = None;
    }

    /// Is a cooperative generation drain currently armed? A single relaxed atomic
    /// load — the cheap gate the eval safepoint checks before reporting (Stage 3c),
    /// so the always-case (no drain) costs almost nothing.
    #[inline]
    pub fn drain_active(&self) -> bool {
        self.runtime.drain_active.load(Ordering::Acquire)
    }

    /// The O(1) drain-completion gate's ack count (see the `drain_acked` field) —
    /// distinct processes that have reported clean for the current drain epoch. The
    /// process layer compares it against the live-process count to skip the
    /// authoritative parked scan while the drain clearly can't be complete. Relaxed:
    /// a racy read only mistimes the scan, never the free.
    #[inline]
    pub fn drain_acked_count(&self) -> u64 {
        self.runtime.drain_acked.load(Ordering::Relaxed)
    }

    /// Acknowledge the open drain for a child this process is spawning, when this process
    /// has itself reported clean for it. A clean process holds nothing of the draining
    /// generation, and a child starts with only what its spawner gives it (its body, whose
    /// code is shared and whose captured values are copied), so it starts clean. Without
    /// this a process that spawns one short-lived child after another, and asks for the
    /// free after each spawn, finds the newest child unreported every time (KI-474).
    pub(crate) fn drain_ack_spawned(&self, child: &Heap, pid: u64) {
        let rt = &self.runtime;
        if !rt.drain_active.load(Ordering::Acquire) {
            return;
        }
        let epoch = rt.drain_epoch.load(Ordering::Relaxed);
        if self.acked_drain_epoch.get() != epoch {
            return;
        }
        let mut acks = rt.drain_acks.write().unwrap_or_else(|e| e.into_inner());
        // Under the table's lock, which `begin_gen_drain` clears it under: still this drain.
        if !rt.drain_active.load(Ordering::Acquire)
            || rt.drain_epoch.load(Ordering::Relaxed) != epoch
        {
            return;
        }
        if acks.insert(pid, epoch) != Some(epoch) {
            rt.drain_acked.fetch_add(1, Ordering::Relaxed);
        }
        child.acked_drain_epoch.set(epoch);
        child.acked_drain_pid.set(pid);
    }

    /// Account a process exit against the O(1) drain-completion gate: if the exiting
    /// process had acked the current epoch, drop its ack so `drain_acked` keeps
    /// meaning "distinct *live* processes that reported clean". Without this the count
    /// would drift above the live set under churn (many short-lived clean processes)
    /// and force the authoritative scan on every check. A no-op when no drain is armed.
    /// Sound regardless: the count only gates *when* the scan runs, never the free.
    pub fn drain_note_exit(&self, pid: u64) {
        let rt = &self.runtime;
        if !rt.drain_active.load(Ordering::Acquire) {
            return;
        }
        let epoch = rt.drain_epoch.load(Ordering::Relaxed);
        let mut acks = rt.drain_acks.write().unwrap_or_else(|e| e.into_inner());
        if acks.remove(&pid) == Some(epoch) {
            rt.drain_acked.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// Has the RUNTIME region grown (a closure minted via `promote_closure`) since
    /// the eval safepoint last ran its `rt_gc_due` probe? A single relaxed load —
    /// the cheap gate that lets a def-free hot loop skip the probe entirely.
    #[inline]
    pub fn rt_dirty(&self) -> bool {
        self.runtime.rt_dirty.load(Ordering::Relaxed)
    }

    /// Clear the RUNTIME-churn dirty bit — called by the safepoint right before it
    /// runs the `rt_gc_due` probe, so the next mint re-arms it. Only ever stored on
    /// the (rare) dirty path, keeping the flag's cache line Shared in steady state.
    #[inline]
    pub fn rt_dirty_clear(&self) {
        self.runtime.rt_dirty.store(false, Ordering::Relaxed);
    }

    /// The generation currently being drained (meaningful only while
    /// [`drain_active`](Self::drain_active)).
    /// The current drain's `(epoch, generation)` read as one snapshot — the identity a
    /// freer must carry from validation through to the destructive store, so it cannot free
    /// a generation a *newer* drain armed. See [`free_runtime_gen`](Self::free_runtime_gen).
    pub fn drain_identity(&self) -> (u64, usize) {
        let rt = &self.runtime;
        let epoch = rt.drain_epoch.load(Ordering::Relaxed);
        let generation = rt.drain_gen.load(Ordering::Relaxed);
        (epoch, generation)
    }

    pub fn drain_gen(&self) -> usize {
        self.runtime.drain_gen.load(Ordering::Relaxed)
    }

    /// **RUNTIME collector — Stage 3b (this process's cooperative report).** If a
    /// drain is armed, probe whether *this* process still references the draining
    /// generation ([`runtime_gen_referenced`](Self::runtime_gen_referenced)) and
    /// record the result under `pid`: a **clean** process acks the current epoch; a
    /// process that still references the generation drops its ack, so it pins the
    /// generation until it reports clean at a later safepoint. A no-op when no drain
    /// is armed. Called at the eval safepoint and just before a process parks
    /// (Stage 3c wires those); safe to call from any of the runtime's processes
    /// (each writes only its own pid's entry, under the shared lock).
    /// Should this safepoint run its drain self-report? Advances the per-heap tick and returns
    /// true once every [`DRAIN_REPORT_STRIDE`] frames — a `Cell` read/write, **no shared
    /// atomic**, so a throttled frame is nearly free. See the const for why every-frame
    /// reporting dominated a lingering-drain fan-out and why throttling is sound. The arming
    /// process resets this tick in [`begin_gen_drain`](Self::begin_gen_drain) so completion
    /// stays prompt. The caller ([`crate::process::report_drain_liveness`]) has already
    /// established a drain is armed.
    #[inline]
    pub fn drain_report_due(&self) -> bool {
        let t = self.drain_report_tick.get().wrapping_add(1);
        self.drain_report_tick.set(t);
        t.is_multiple_of(DRAIN_REPORT_STRIDE)
    }

    pub fn report_gen_liveness(&self, pid: u64) {
        let rt = &self.runtime;
        if !rt.drain_active.load(Ordering::Acquire) {
            return;
        }
        let epoch = rt.drain_epoch.load(Ordering::Relaxed);
        // Already reported clean for this epoch? Skip the re-walk. Sound by the
        // no-new-refs invariant: once a process is clean of the draining generation,
        // it *stays* clean — post-aging all `def`/`promote` land in the current
        // generation, globals were migrated off `old_gen` before the drain armed, and
        // an old-gen handle can never arrive by message (messages deep-copy, promoting
        // closures into the receiver's current generation). So a clean ack needn't be
        // re-earned each safepoint — this bounds a process to one liveness walk per drain.
        //
        // A single **local** `Cell` read, no lock. It subsumes the shared `drain_acks`
        // table: this heap's `Cell` is set on *every* ack of `epoch` — whether by this
        // process's own safepoint OR by the parked-process inspector calling this on the
        // heap's behalf while it was suspended (the inspector runs on the quiescent parked
        // heap and sets the same `Cell`). So `drain_acks[pid] == epoch` ⟺ this `Cell` ==
        // epoch; reading the shared table here would be pure redundant work — and, taken on
        // *every* safepoint of *every* process that pins the draining generation until it
        // exits (a `spawn` worker whose body lives in the drained generation), that
        // per-frame `drain_acks` **read lock** — contended across the whole worker pool —
        // was what dominated a fan-out drain (the multi-process spawn regression). Dropping
        // it leaves only the private probe below, which is O(this process's own state).
        if self.acked_drain_epoch.get() == epoch {
            return;
        }
        // Mid-restore, a saved table is in the restore's hands and not where the probe
        // looks: no answer until it is installed (`restore_globals`).
        if self.restoring_globals() {
            return;
        }
        let generation = rt.drain_gen.load(Ordering::Relaxed);
        // Use the **private** reachability probe (this process's own roots / local heap /
        // live arms only), NOT the full one that also seeds every shared global + `(sig)`.
        // The drain armed only *after* `migrate_live_globals` moved every value off the
        // draining generation, and post-aging no global can come to point at it again
        // (the `gen_drained` soundness note), so the shared roots provably never reach the
        // drained generation — seeding them is pure cost. That cost is O(globals): re-run
        // by *every* still-pinning process on *every* safepoint over a large accumulated
        // global set, it is the whole-registry work that livelocked a many-process drain
        // (the multigen suite hang). The private probe is O(this process's own
        // state), so a pinning process's per-safepoint report is cheap and no throttle is
        // needed — and it still catches the only way a process can actually pin the
        // generation: a handle it captured privately before the migration.
        let clean = !self.runtime_gen_referenced_private(self.cycle_set(generation));
        if clean {
            {
                let mut acks = rt.drain_acks.write().unwrap_or_else(|e| e.into_inner());
                // Count this ack toward the O(1) completion gate exactly once per epoch.
                // Under the write lock so a concurrent self-report / parked-inspector for
                // the same pid can't double-count. `insert` returns the prior value: a new
                // clean ack (prior != this epoch) bumps `drain_acked`.
                if acks.insert(pid, epoch) != Some(epoch) {
                    rt.drain_acked.fetch_add(1, Ordering::Relaxed);
                }
            }
            // Cache the clean ack locally so subsequent frames short-circuit at the
            // `Cell` check above without re-taking the `drain_acks` read lock.
            self.acked_drain_epoch.set(epoch);
            self.acked_drain_pid.set(pid);
        }
        // Dirty → take no write lock. A process reaching here holds no current-epoch ack
        // (the fast path above returns if it did) and `begin_gen_drain` cleared the table
        // at epoch start, so there is nothing to remove — simply not acking already pins
        // the generation. The former `acks.remove(&pid)` here was a no-op that still took
        // the `drain_acks` *write* lock on every safepoint of every still-pinning process:
        // P-way writer serialization (a churny multi-process drain). Sound by clean-stays-clean
        // (ADR-091): post-migrate no process can newly acquire an old-gen handle, so a
        // process that ever acked clean never becomes dirty again and needs no removal; a
        // fresh drain bumps the epoch and clears the table, so no stale ack survives.
    }

    /// **RUNTIME collector — Stage 3b (the union answer).** Is the draining
    /// generation dead — i.e. has *every* currently-live process reported clean for
    /// the current drain epoch? The caller supplies the live-pid set (the process
    /// layer reads it from the scheduler registry; keeping the enumeration out of
    /// `core` preserves the layering). Returns `false` if no drain is armed. Once
    /// this is `true`, Stage 4 may free the generation (after clearing the per-process
    /// caches that hold — but never pin — its handles).
    ///
    /// Soundness: a process acks clean only when its probe (which includes the shared
    /// globals) sees no reference to the generation. After aging, new code only ever
    /// lands in the *current* generation, so a global can never come to point at the
    /// drained one again — a clean ack therefore stays valid, and a process cannot
    /// re-acquire a reference except by spawning a child (which enters the live set
    /// un-acked, keeping the answer `false` until it too reports clean).
    pub fn gen_drained(&self, live_pids: &[u64]) -> bool {
        let rt = &self.runtime;
        if !rt.drain_active.load(Ordering::Acquire) {
            return false;
        }
        let epoch = rt.drain_epoch.load(Ordering::Relaxed);
        let acks = rt.drain_acks.read().unwrap_or_else(|e| e.into_inner());
        live_pids.iter().all(|pid| acks.get(pid) == Some(&epoch))
    }

    /// **RUNTIME collector — Step 2a (out-of-place evacuation).** Trace the live
    /// RUNTIME code reachable from the global bindings + this process's operand roots
    /// and *copy* it into a fresh [`CodeSlabs`], returning `(new_slabs, forwarding)`.
    /// Installs nothing and mutates nothing live — purely an evacuation preview, the
    /// safe foundation for the single-process in-place compaction swap it feeds. (The
    /// *shared*-runtime case is reclaimed by the 2-generation collector instead —
    /// ADR-091 — not by a stop-the-world.) Single-process root view.
    fn runtime_evacuate(&self) -> (CodeSlabs, RuntimeForward) {
        let new = CodeSlabs::default();
        // Same-generation compaction: copy from the current gen back into itself.
        let cg = self.runtime.cur_gen();
        let mut forward = self.runtime.forward_out_of(cg, cg);
        let mut roots: Vec<Value> = self.runtime.globals_read().values().copied().collect();
        roots.extend(self.roots.iter().copied());
        roots.extend(self.staged_values());
        // Delivered-message slots (L1) — a root set here too, so this preview cannot
        // disagree with what `runtime_collect_with` actually evacuates.
        roots.extend(self.msg_roots.iter().flat_map(|t| t.slots.iter()).copied());
        let cur = self.runtime.cur_code();
        for r in roots {
            flush_rt_value(&cur, &new, &mut forward, r);
        }
        (new, forward)
    }

    /// Test/diagnostic hook for Step 2a: `(total RUNTIME closures, live closures in
    /// the evacuated region, evacuated-region verifier passed)`. `live` should equal
    /// [`runtime_live_closure_count`](Self::runtime_live_closure_count) and the
    /// verifier ([`verify_rt_slabs`]) confirms no handle dangles outside the new,
    /// compacted region.
    pub fn runtime_evacuate_check(&self) -> (usize, usize, bool) {
        let total = self.runtime.cur_code().closures.count();
        let (new, _forward) = self.runtime_evacuate();
        let live = new.closures.count();
        let ok = verify_rt_slabs(&new);
        (total, live, ok)
    }

    /// **RUNTIME collector — Step 2b (in-place compaction).** Reclaim superseded
    /// RUNTIME code by compacting the region to its live set and rewriting every
    /// reference to it. Returns `Some((before, after))` closure counts, or `None` if
    /// it couldn't run (see the gate). `docs/runtime-collector-exploration.md`.
    ///
    /// **Safety gate — `Arc::get_mut`.** Runs only when *this* heap uniquely owns the
    /// runtime `Arc` — i.e. no other process/thread can be reading the code region
    /// concurrently. That makes it sound without any stop-the-world; when the runtime is
    /// shared it returns `None` (the 2-generation collector reclaims that case instead —
    /// ADR-091). The eval safepoint calls it automatically once churn
    /// crosses [`rt_gc_threshold`](Self::rt_gc_threshold)
    /// ([`maybe_runtime_collect`](Self::maybe_runtime_collect)); the
    /// `(%)` builtin is the explicit/force form.
    ///
    /// One pass, evacuate-and-rewrite: every RUNTIME handle in the globals, both
    /// LOCAL generations (`local`+`old`), the operand/env roots, and the dynamic-
    /// binding stack is replaced with its evacuated index ([`flush_rt_value`] copies
    /// the sub-graph into a fresh `CodeSlabs` on first sight). The per-process
    /// `vm_cache` (keys + cached bodies are RUNTIME handles) and `global_ic` (cached
    /// RUNTIME values) are *cleared* — both rebuild lazily. A debug `verify_rt_slabs`
    /// asserts the result has no dangling handle.
    pub fn runtime_collect(&mut self) -> Option<(usize, usize)> {
        self.runtime_collect_with(&mut [], &mut [])
    }

    /// As [`runtime_collect`](Self::runtime_collect), but also rewrites RUNTIME
    /// handles in the caller-supplied `extra_roots`/`extra_envs`. The automatic
    /// safepoint path ([`maybe_runtime_collect`](Self::maybe_runtime_collect))
    /// passes the eval loop's live `expr`/`env` — the one pair that, at the
    /// loop-top safepoint, isn't yet on the operand stack (`roots`/`env_roots`),
    /// exactly mirroring how the LOCAL collect relocates `expr`/`env`. With empty
    /// slices it is precisely `runtime_collect`.
    pub(crate) fn runtime_collect_with(
        &mut self,
        extra_roots: &mut [Value],
        extra_envs: &mut [EnvId],
    ) -> Option<(usize, usize)> {
        // Bail while a globals snapshot is outstanding (KI-6): relocating RUNTIME handles
        // now would strand the off-graph snapshot `restore_globals` will reinstall. The
        // single choke point for BOTH the auto safepoint path (via `rt_gc_due`) and a
        // manual `(runtime-collect)`, so an explicit collect inside `%isolate` is safe too.
        if self.rt_collect_block.get() > 0 {
            return None;
        }
        // Single-process compaction only runs in generation 0 (the pre-aging /
        // reclaimed-back-to-0 state). After aging (`current_gen == 1`) the
        // reclamation strategy is whole-generation freeing (the multi-process
        // path), not compaction — and the compactor's `flush_rt_*` mint gen-0
        // handles, which would be wrong for a gen-1 region. Bail (a safe no-op).
        if self.runtime.cur_gen() != 0 {
            return None;
        }
        // Nor while a cycle is still freeing a data generation (ADR-1031): the compaction
        // takes the data space whole and leaves it empty, and that cycle's free would wait
        // for good on a generation emptied under it.
        let aged_data = rt_partner_gen(self.runtime.cur_data_gen());
        if !self.runtime.gens[aged_data].load().is_empty() {
            return None;
        }
        // Bail unless we uniquely own the runtime region (no concurrent readers).
        Arc::get_mut(&mut self.runtime)?;
        // Stall trace (BROOD_STALL_MS): RUNTIME-region compaction is a prime gameplay-lag
        // suspect (it copies the whole live shared-code region). Log if it's slow.
        let _sg = stall_guard("runtime-compact");
        let before = self.runtime.cur_code().closures.count();
        // Compact the *current* generation in place (single-process). Swap it out
        // (owned `Arc`) so we can read it while mutating self's LOCAL slabs without a
        // borrow conflict; the slot holds a fresh empty slab meanwhile. Sound because
        // we uniquely own the runtime (the `Arc::get_mut` gate above), so no other
        // process can be reading the swapped-out slab.
        let cur = self.runtime.cur_gen();
        let old_code = self.runtime.gens[cur].swap(Arc::new(CodeSlabs::default()));
        let new = CodeSlabs::default();
        // In-place compaction copies the current generation back into itself.
        let mut forward = self.runtime.forward_out_of(cur, cur);

        // 1. Globals (the primary roots).
        {
            let rt = Arc::get_mut(&mut self.runtime).unwrap();
            let mut g = rt.globals.write().unwrap_or_else(|e| e.into_inner());
            for v in g.values_mut() {
                *v = flush_rt_value(&old_code, &new, &mut forward, *v);
            }
        }
        // 1b. Declared `(sig …)` type-expressions — also promoted RUNTIME handles held
        // off the graph (a `SymbolMap<Value>` beside `globals`). Without this rewrite a
        // compaction relocates the type-expr out from under the stored handle, so the
        // checker's `sig_of` later reads a garbage form (e.g. `(int -> int)` → `(i 1)`).
        // Evacuated exactly like a global. See [`RuntimeCode::declared_sigs`].
        {
            let rt = Arc::get_mut(&mut self.runtime).unwrap();
            let mut s = rt.declared_sigs.write().unwrap_or_else(|e| e.into_inner());
            for v in s.values_mut() {
                *v = flush_rt_value(&old_code, &new, &mut forward, *v);
            }
        }
        // 2–3. Everything this process holds privately: its roots, the delivered-message
        // slots, env roots, dynamic bindings, the caller's extra roots and its LOCAL heap.
        self.rewrite_private_rt_handles(&old_code, &new, &mut forward, extra_roots, extra_envs);
        // 3b. The LIVE compiled-VM arms on this process's execution stack. Their
        // `Arc`'d node trees are off the GC root graph (and held by `&Node` during
        // execution, so the `Arc` can't be swapped), but they embed promoted RUNTIME
        // handles in their `Const`/`MakeClosure` literals — the one holder the root
        // walk above can't reach. Rewrite them in place with the SAME `forward`, so a
        // literal shared with an already-evacuated global maps to the same new index,
        // and a literal reachable ONLY from a live arm is evacuated here on first
        // sight. The closure borrows only locals (`old_code` was swapped out of `self`), so
        // the registry is walked in place — no `Vec<Arc<_>>` clone, so no atomic increment
        // and decrement per active frame, as the probe walk already does. This is what lets the safepoint
        // compact even while the VM is mid-call (no deferral, region stays bounded).
        //
        // **Visit each DISTINCT arm once** — the same reason the probe walk above dedupes,
        // which this one had been missing. `live_vm_arms` is a per-frame stack, so a deep
        // recursion holds one entry per *active frame* and they are all the same `Arc`: a
        // 100 000-deep walk re-rewrote one arm 100 000 times, i.e. O(frames × arm size) for
        // O(distinct arms) of work. It was never *wrong* — `flush_rt_value` only forwards a
        // handle still resident in the source generation, so the 2nd..Nth visit is a no-op —
        // which is exactly why it went unnoticed: a compaction landing on a deep process just
        // took much longer than it needed to. That is the KI-14 shape, in the sibling walk
        // that never got the fix.
        self.rewrite_live_arm_handles(&old_code, &new, &mut forward);
        // 3c. Remap RUNTIME form-position keys through the same forwarding. `positions`
        // is keyed by raw pair slab index and lives off the graph, so — like
        // `declared_sigs` — a relocation strands its keys on recycled pairs; without this
        // `(form-pos …)` / source-location diagnostics return a stranger's position (or
        // none) after a compaction. `forward.pairs` is fully populated by the walks above.
        // Diagnostics-only, but the same stale-after-relocation class. Entries whose pair
        // didn't survive are dropped.
        {
            let rt = Arc::get_mut(&mut self.runtime).unwrap();
            let mut p = rt.positions.write().unwrap_or_else(|e| e.into_inner());
            let old = std::mem::take(&mut *p);
            // Keys are `(code_gen, index)`; compaction only ever runs on generation
            // `cur` (it bails otherwise), so entries of the *other* generation are not
            // ours to move — they are carried across verbatim.
            for (key, val) in old {
                if !forward.copies_from((key >> 32) as usize) {
                    p.insert(key, val);
                } else if let Some(&new_idx) = forward.pairs.get(&key) {
                    p.insert(rt_pos_key(new_idx as usize, cur), val);
                }
            }
        }
        // 4. Drop the per-process caches that key on / hold RUNTIME handles. (The live
        // arms above are NOT cleared — they're mid-execution; only the lookup cache is.)
        // The call-site IC table resets wholesale (sites are re-allocated when the
        // cleared `vm_cache` recompiles its node trees); a still-live arm's old site
        // id then either falls out of range (ignored) or aliases a fresh site, which
        // the probe's sym+argc+epoch validation makes harmless (ADR-096).
        self.clear_private_code_caches();
        // ...and the RUNTIME-shared compiled closures (ADR-175). The live arms above were
        // rewritten because they are on this process's execution stack; a merely *cached*
        // shared arm is on no stack, so its embedded RUNTIME handles still address the
        // pre-compaction region. Dropping the cache makes every process recompile from the
        // (already rewritten) AST. Safe unconditionally — compaction holds `Arc::get_mut`
        // on the runtime, so this is the only process.
        self.shared_closures_clear();

        debug_assert!(
            verify_rt_slabs(&new),
            "runtime_collect left a dangling RUNTIME handle"
        );

        // 5. Install the compacted region; bump the version so any IC stamp is stale.
        {
            let rt = Arc::get_mut(&mut self.runtime).unwrap();
            rt.gens[cur].store(Arc::new(new));
            // The data space was copied in with the rest (`RuntimeCode::forward_out_of`)
            // and every holder rewritten: it starts empty.
            for generation in crate::core::value::RT_DATA_GEN..RT_GENS {
                rt.gens[generation].store(Arc::new(CodeSlabs::default()));
            }
            // Replaced `gens[cur]`'s `Arc` (compaction) — bump the pinned-read cache version
            // so the next read reloads instead of cloning the stale pre-compaction `Arc`.
            rt.gen_version.fetch_add(1, Ordering::Release);
            rt.version.fetch_add(1, Ordering::Relaxed);
            // Compaction rewrites closure ids and moves code — a code-epoch bump, not
            // merely an IC re-resolve (ADR-217).
            rt.code_epoch.fetch_add(1, Ordering::Relaxed);
            rt.relocations.fetch_add(1, Ordering::Release);
            // Drop the shared JIT-code cache: compaction rewrites closure ids, so its
            // `(id, argc)` keys no longer denote the same closures. The version bump
            // already makes every entry epoch-stale (never installed), but clearing
            // reclaims it and prevents a recycled id from lingering.
            if let Ok(c) = rt.jit_code_cache.get_mut() {
                c.clear();
            }
            // Same for the shared inlined-native cache (companion to the above).
            if let Ok(c) = rt.jit_inline_cache.get_mut() {
                c.clear();
            }
        }
        let after = self.runtime.cur_code().closures.count();
        Some((before, after))
    }

    /// Should the next safepoint attempt a **RUNTIME** compaction? True once the
    /// RUNTIME closure count crosses the adaptive [`rt_gc_threshold`]
    /// (`max(RT_GC_FLOOR, 2 * live)`). Cheap: a `boxcar` length read + a compare.
    /// Gated on [`gc_enabled`] so builder heaps never auto-collect.
    ///
    /// [`rt_gc_threshold`]: Self::rt_gc_threshold
    /// [`gc_enabled`]: Self::gc_enabled
    #[inline]
    pub fn rt_gc_due(&self) -> bool {
        self.gc_enabled && self.rt_collect_block.get() == 0 && {
            let (code, data) = self.shared_units();
            code + data >= self.rt_gc_threshold
        }
    }

    /// The size of each space's current generation ([`CodeSlabs::size_units`]): code,
    /// then data.
    fn shared_units(&self) -> (usize, usize) {
        (
            self.runtime.cur_code().size_units(),
            self.runtime.cur_data().size_units(),
        )
    }

    /// Enter a window in which RUNTIME compaction is suppressed (see
    /// [`rt_collect_block`](Self::rt_collect_block)). Called by [`Self::snapshot_globals`]
    /// so an outstanding globals snapshot can't be relocated out from under it; re-entrant,
    /// paired with [`Self::end_rt_collect_block`] (from [`Self::restore_globals`]).
    /// Start this fresh process's check of the shared region where its spawner's stands,
    /// not at the floor. The threshold is on the size of a region every process shares, so
    /// the spawner's is the child's too. At the floor, a child of a program whose shared
    /// region is past it took the collector's slow path at its first promotion: nothing to
    /// do there when no cycle is due, and with a drain open a try at the free, which
    /// inspects every parked process. A spawner that has the collector switched off leaves
    /// the child as it was.
    pub(crate) fn inherit_rt_gc_threshold(&mut self, spawner: &Heap) {
        if spawner.rt_gc_threshold != usize::MAX && self.rt_gc_threshold != usize::MAX {
            self.rt_gc_threshold = self.rt_gc_threshold.max(spawner.rt_gc_threshold);
        }
    }

    pub(crate) fn begin_rt_collect_block(&self) {
        self.rt_collect_block
            .set(self.rt_collect_block.get().saturating_add(1));
    }

    /// Leave a [`Self::begin_rt_collect_block`] window.
    pub(crate) fn end_rt_collect_block(&self) {
        self.rt_collect_block
            .set(self.rt_collect_block.get().saturating_sub(1));
    }

    /// Test/diagnostic hook: turn the automatic safepoint RUNTIME collection on or
    /// off for this heap. Disabling raises the threshold to `usize::MAX` so churn
    /// accumulates, letting a test exercise the *manual* `runtime_collect` /
    /// evacuation paths in isolation (otherwise, under `BROOD_GC_STRESS`'s low
    /// floor, the auto-trigger would compact the churn away mid-loop).
    pub fn set_rt_auto_collect(&mut self, on: bool) {
        self.rt_gc_threshold = if on { self.floor() } else { usize::MAX };
    }

    /// Reclaim the RUNTIME region at the eval safepoint (the shared-code analog of the
    /// LOCAL [`collect`](Self::collect)). Two complementary reclaimers, chosen by runtime
    /// ownership: when this heap **uniquely owns** the runtime `Arc` (single-process /
    /// quiescent), [`runtime_collect_with`](Self::runtime_collect_with) compacts in place
    /// (sound without stop-the-world); when the runtime is **shared** with live processes
    /// it can't compact, so the 2-generation collector drives instead
    /// ([`advance_runtime_multigen`](Self::advance_runtime_multigen) — age/migrate/drain/
    /// free, ADR-091).
    ///
    /// Either way the adaptive threshold is reset so this isn't re-attempted every
    /// safepoint: after a real compaction, to `max(RT_GC_FLOOR, 2 * live)` (the next runs
    /// once the live set roughly doubles via fresh churn); on the shared path, to
    /// `2 * count` between generational cycles, or `count` (re-enter promptly) while a
    /// drain is in flight and waiting to free. `extra_roots`/`extra_envs` carry the eval
    /// loop's live `expr`/`env` to be rewritten alongside the rooted set.
    pub fn maybe_runtime_collect(&mut self, extra_roots: &mut [Value], extra_envs: &mut [EnvId]) {
        // A multi-generation drain in flight takes priority and must be advanced
        // (freed once every live process reports clean) **regardless of runtime
        // ownership** — a drain armed while the runtime was shared has to still
        // complete if it later goes quiescent (otherwise the aged-out generation would
        // leak, never freed). Compaction can't run on a generation being drained anyway.
        if self.drain_active() {
            // Try the free on EVERY entry. Entries are already rare: the threshold below
            // backs off exponentially, so this branch runs once per doubling of the region,
            // and that is the throttle the whole-registry scan needs. A second throttle
            // here — one free attempt per 64 entries, from when the threshold was pinned
            // low and every safepoint re-entered — compounded with it into "once per 64
            // doublings": the free was never attempted, and a drain armed in a
            // multi-process runtime stayed armed for good, so superseded code was never
            // reclaimed again (120 000 redefinitions kept 116 000 closures).
            self.advance_runtime_multigen();
            // Back off the threshold even while the drain is still armed, rather than
            // pinning it to `count`. Pinning made `rt_gc_due` true every frame, so every
            // safepoint re-entered this branch and paid the `cur_code()` `ArcSwap` loads —
            // for the whole run, whenever a drain lingers because a long-lived process
            // pins the generation (which it does across a churny workload: the
            // local-call code-pinning limitation). With the exponential back-off the
            // collector is re-entered only at region-growth doublings; the O(1) drain
            // self-report still runs every frame (so acks stay current) and the free is
            // attempted at each doubling (no lost wakeup — completion never needs the
            // free, and a completable drain frees at the next doubling).
            if self.drain_active() {
                self.rt_gc_threshold = self.shared_cycle_threshold();
                return;
            }
            // The drain just ended. A space that filled while it was open is due now: go on
            // to begin its cycle, and do not wait for the region to grow by another floor
            // first — that made every cycle two floors long (a rebind loop peaked at four
            // floors of discarded data).
        }
        // Which space is due decides what runs, whatever this process's own threshold
        // says: a new process starts at the floor, so in a program whose live shared data
        // is past the floor each one spawned began a cycle at its first check, over data
        // that was all in use. Each copied the whole live region and reset all native code
        // (40 idle processes: 20 cycles).
        //
        // The data space has a cycle of its own (ADR-1031), which moves no code and so
        // leaves everything compiled valid — in a process that owns the runtime too, where a
        // compaction would take the data along and move the code with it. A code cycle
        // takes the data space with it, so it goes first when both are due.
        let (code, data) = self.shared_units();
        if code >= self.next_cycle_units() {
            if self.runtime_collect_with(extra_roots, extra_envs).is_some() {
                // A compaction leaves the data space empty: what was live in it is in the
                // code generation now.
                let after = self.runtime.cur_code().size_units();
                self.runtime.migrated_units.store(after, Ordering::Relaxed);
                self.runtime.migrated_data_units.store(0, Ordering::Relaxed);
            } else {
                // Single-process compaction couldn't run (the runtime is shared), so
                // advance the multi-generation collector's state machine instead — age +
                // migrate + drain + free the aged-out generation.
                self.advance_runtime_multigen();
            }
        } else if data >= self.next_data_cycle_units() {
            self.advance_runtime_data();
        }
        self.rt_gc_threshold = self.shared_cycle_threshold();
    }

    /// The size at which the shared region is due for a cycle: twice what the last cycle,
    /// compaction or image load found live, the same for every process of the runtime.
    fn next_cycle_units(&self) -> usize {
        let live = self.runtime.migrated_units.load(Ordering::Relaxed);
        self.floor().max(live.saturating_mul(2))
    }

    /// When this process next enters the shared-runtime collector. The next cycle is due
    /// once the current generation is twice what the last cycle found live
    /// ([`RuntimeCode::migrated_units`]). While a cycle cannot start yet (a drain is open,
    /// or the region is already past that size and aging was refused) the process comes
    /// back after one more floor's worth of growth: often enough that a drain frees
    /// soon after its last process reports, and never every safepoint. Doubling from the
    /// region's size at each entry let the region double between attempts, with what it
    /// held being mostly garbage.
    fn shared_cycle_threshold(&self) -> usize {
        let (code, data) = self.shared_units();
        let count = code + data;
        // How far each space is from its own cycle; the threshold is on their sum.
        let code_left = self.next_cycle_units().saturating_sub(code);
        let data_left = self.next_data_cycle_units().saturating_sub(data);
        if self.drain_active() || code_left == 0 || data_left == 0 {
            count.saturating_add(self.floor())
        } else {
            count.saturating_add(code_left.min(data_left))
        }
    }

    /// [`next_cycle_units`](Self::next_cycle_units) for the data space: twice what its last
    /// cycle found live, the floor at least.
    fn next_data_cycle_units(&self) -> usize {
        let live = self.runtime.migrated_data_units.load(Ordering::Relaxed);
        self.floor().max(live.saturating_mul(2))
    }

    /// **RUNTIME collector — Stage 4 (multi-process reclamation state machine, ADR-091).**
    /// One step of whole-generation reclamation, driven at the RUNTIME safepoint when
    /// in-place compaction can't run (the runtime is shared). Idempotent and cheap when
    /// there's nothing to do.
    ///
    /// The state machine (at most one action per call):
    /// - **Drain in flight** → try to free the draining generation. Each live process
    ///   reports clean at its own safepoint (Stage 3c); once the union is clean,
    ///   [`free_drained_gen`](crate::process::free_drained_gen) reclaims the slot and
    ///   ends the drain. Until then, wait.
    /// - **Idle, and the other slot is empty** (its previous generation already freed) →
    ///   start a cycle: [`age_runtime`](Self::age_runtime) flips into it,
    ///   [`migrate_live_globals`](Self::migrate_live_globals) re-exports the live globals
    ///   so the vacated generation holds only superseded + in-flight code, then
    ///   [`begin_gen_drain`](Self::begin_gen_drain) arms its drain. Single-flight via
    ///   [`begin_aging`](Self::begin_aging) — a losing racer simply waits.
    /// - **Idle, but the other slot is still occupied** (its previous generation not yet
    ///   freed) → wait. This is the 2-versions-max back-pressure: at most two live
    ///   generations exist at once.
    ///
    /// Ordering is load-bearing: migrate **before** arming the drain, so by the time any
    /// process reports for the new drain epoch the globals already point into the current
    /// generation (nothing can newly acquire an `old_gen` reference — the invariant the
    /// clean-stays-clean report optimization rests on).
    pub fn advance_runtime_multigen(&self) {
        if self.drain_active() {
            crate::process::free_drained_gen(self);
            return;
        }
        let other = rt_partner_gen(self.runtime.cur_gen());
        if !self.runtime.gens[other].load().is_empty() {
            return; // previous generation not yet freed — 2-versions-max back-pressure
        }
        if !self.begin_aging() {
            return; // another process is running a cycle
        }
        let old = self.runtime.cur_gen();
        if self.age_runtime() {
            self.migrate_live_globals(old);
            let (code, data) = self.shared_units();
            self.runtime.migrated_units.store(code, Ordering::Relaxed);
            self.runtime
                .migrated_data_units
                .store(data, Ordering::Relaxed);
            self.begin_gen_drain(old);
        }
        self.end_aging();
    }

    /// A cycle of the data space alone (ADR-1031): age it, move the globals bound to plain
    /// data into its other generation, and arm the drain that frees the one it left. No
    /// code moves, so the code epoch and the relocation count stay as they are and nothing
    /// compiled is thrown away — what a program that discards shared data all the time (a
    /// state handed to workers every frame, every request) pays for a code cycle.
    pub fn advance_runtime_data(&self) {
        if self.drain_active() {
            crate::process::free_drained_gen(self);
            return;
        }
        let old = self.runtime.cur_data_gen();
        // Two versions at most, in each space: and no data cycle while a code generation
        // waits to be freed, because that cycle owns the data generation that aged with it.
        let waiting = [rt_partner_gen(old), rt_partner_gen(self.runtime.cur_gen())];
        if waiting
            .iter()
            .any(|&generation| !self.runtime.gens[generation].load().is_empty())
        {
            return;
        }
        if !self.begin_aging() {
            return; // another process is running a cycle
        }
        if self.age_runtime_data() {
            self.migrate_live_globals(old);
            self.runtime
                .migrated_data_units
                .store(self.runtime.cur_data().size_units(), Ordering::Relaxed);
            self.begin_gen_drain(old);
        }
        self.end_aging();
    }
}

// ===================== RUNTIME-region compaction (ADR-076 follow-up) =====================
//
// The compacting collector for the shared RUNTIME code region (the one open GC
// item — `docs/runtime-collector-exploration.md`). This is **Step 2a: the
// out-of-place evacuation core** — it traces the live RUNTIME code reachable from a
// root set and *copies* it into a fresh `CodeSlabs`, building an old→new forwarding
// map, exactly mirroring the LOCAL GC's `flush_*` but over `CodeSlabs` (`boxcar`,
// `OnceLock` closures/envs) and RUNTIME handles. It **installs nothing** — it feeds
// the single-process in-place compaction swap. (Reclamation on a *shared* runtime is
// handled by the 2-generation collector — ADR-091 — rather than a stop-the-world.)
// Out-of-place means it cannot corrupt the live region; it's the safe, testable
// algorithmic foundation.

/// Old→new RUNTIME index maps, one per slab kind (the RUNTIME counterpart of
/// [`FlushForward`] — but no generation epoch: RUNTIME handles are region+index).
/// A set of RUNTIME generations: what one cycle vacates and frees together
/// ([`Heap::cycle_set`]).
#[derive(Clone, Copy)]
pub(super) struct GenSet(u8);

impl GenSet {
    fn one(generation: usize) -> Self {
        GenSet(1 << generation)
    }

    fn with(self, generation: usize) -> Self {
        GenSet(self.0 | 1 << generation)
    }

    fn has(self, generation: usize) -> bool {
        self.0 & (1 << generation) != 0
    }

    fn generations(self) -> impl Iterator<Item = usize> {
        (0..RT_GENS).filter(move |&generation| self.has(generation))
    }

    /// Does none of these generations hold anything? Then nothing can name one.
    fn all_empty(self, runtime: &RuntimeCode) -> bool {
        self.generations()
            .all(|generation| runtime.gens[generation].load().is_empty())
    }
}

#[derive(Default)]
pub(super) struct RuntimeForward {
    /// Each map is keyed by the source cell's generation and index ([`rt_pos_key`]): a map
    /// that copies out of more than one generation ([`Self::extra`]) meets the same index
    /// in each.
    pairs: HashMap<u64, u32>,
    /// Every `pairs` entry in the order it was made, so a caller copying more into a
    /// map that is kept (the drain's, `RuntimeCode::drain_forward`) can carry the source
    /// positions of just the pairs its own copy added (`RuntimeCode::carry_positions`).
    /// The second of each is the copy's own key ([`rt_pos_key`]), since a map with a
    /// [`data_dest`](Self::data_dest) lands its pairs in two generations.
    pair_log: Vec<(u64, u64)>,
    vectors: HashMap<u64, u32>,
    maps: HashMap<u64, u32>,
    strings: HashMap<u64, u32>,
    bigints: HashMap<u64, u32>,
    decimals: HashMap<u64, u32>,
    ratios: HashMap<u64, u32>,
    bytes: HashMap<u64, u32>,
    ropes: HashMap<u64, u32>,
    closures: HashMap<u64, u32>,
    envs: HashMap<u64, u32>,
    /// More generations this map copies out of, each with its slabs: the data space's two,
    /// when `old_gen` is a code generation (ADR-1031). Data refers to code and code never to
    /// data, so a collection that moves code must move the shared data that is still held
    /// with it, or that data would be left naming code the collection frees. It lands in
    /// [`Self::data_dest`] when there is one, in `dest_gen` otherwise.
    extra: Vec<(usize, Arc<CodeSlabs>)>,
    /// Where a cell copied out of an [`extra`](Self::extra) generation lands: the current
    /// data generation, for a cycle that vacates a code generation, so that shared data
    /// which outlives the cycle stays where a data cycle can free it. `None` for a
    /// compaction, which rebuilds the code generation alone and takes the data in.
    data_dest: Option<(usize, Arc<CodeSlabs>)>,
    /// The generation the flush copies **from**: only RUNTIME handles tagged with
    /// this generation are forwarded; handles in the *other* generation (and PRELUDE)
    /// pass through untouched. For same-generation compaction `old_gen == dest_gen`;
    /// for ADR-091 **global migration** they differ (copy the live image from the
    /// aged-out generation into the current one). See [`RuntimeForward::for_gens`].
    old_gen: usize,
    /// The generation the copied handles are minted **into** — every new slab index
    /// is tagged with this via `Id::runtime_gen(idx, dest_gen)`, so a cross-generation
    /// migration produces correctly-tagged handles (not gen-0 as the bare
    /// `Id::runtime` constructor would).
    dest_gen: usize,
}

impl RuntimeForward {
    /// A forwarding map that copies RUNTIME handles from generation `old_gen` into
    /// `dest_gen` (equal for in-place compaction; different for global migration).
    fn for_gens(old_gen: usize, dest_gen: usize) -> Self {
        RuntimeForward {
            old_gen,
            dest_gen,
            ..RuntimeForward::default()
        }
    }

    /// Does this map copy from `old_gen` into `dest_gen`?
    fn is_for(&self, old_gen: usize, dest_gen: usize) -> bool {
        self.old_gen == old_gen && self.dest_gen == dest_gen
    }

    /// The same map, copying out of the generations in `extra` as well.
    fn also_from(mut self, extra: Vec<(usize, Arc<CodeSlabs>)>) -> Self {
        self.extra = extra;
        self
    }

    /// Does this map copy cells out of `generation`?
    fn copies_from(&self, generation: usize) -> bool {
        generation == self.old_gen || self.extra.iter().any(|(extra, _)| *extra == generation)
    }

    /// Where the copy of a cell of `generation` is written, and the generation its new
    /// handle is tagged with: `primary`, the slabs of `dest_gen` that every copy is
    /// handed, or the data destination for a cell of the data space.
    fn landing<'a>(&self, primary: &'a CodeSlabs, generation: usize) -> (SourceSlabs<'a>, usize) {
        match &self.data_dest {
            Some((data_gen, slabs)) if generation != self.old_gen => {
                (SourceSlabs::Extra(Arc::clone(slabs)), *data_gen)
            }
            _ => (SourceSlabs::Primary(primary), self.dest_gen),
        }
    }

    /// Where the closure with handle bits `closure` is after this copy: itself when nothing
    /// moves it, its copy's bits when it was copied, `None` when the copy did not reach it.
    fn moved_closure(&self, closure: u64) -> Option<u64> {
        let id = ClosureId(closure);
        if id.region() != RUNTIME || !self.copies_from(id.code_gen()) {
            return Some(closure);
        }
        self.closures
            .get(&rt_pos_key(id.index(), id.code_gen()))
            .map(|&index| ClosureId::runtime_gen(index as usize, self.dest_gen).0)
    }

    /// The same for the key of a compiled closure: the handle of its first body form, or
    /// its own.
    fn moved_key(&self, key: VmCacheKey) -> Option<VmCacheKey> {
        match key {
            VmCacheKey::Runtime(closure) => self.moved_closure(closure).map(VmCacheKey::Runtime),
            VmCacheKey::Body(body) => {
                let id = PairId(body);
                if id.region() != RUNTIME || !self.copies_from(id.code_gen()) {
                    return Some(key);
                }
                self.pairs
                    .get(&rt_pos_key(id.index(), id.code_gen()))
                    .map(|&index| {
                        VmCacheKey::Body(PairId::runtime_gen(index as usize, self.dest_gen).0)
                    })
            }
        }
    }

    /// The slabs a cell of `generation` is read from: `primary`, the slabs of `old_gen`
    /// that every copy is handed, or those of an extra generation.
    fn source<'a>(&self, primary: &'a CodeSlabs, generation: usize) -> SourceSlabs<'a> {
        match self.extra.iter().find(|(extra, _)| *extra == generation) {
            Some((_, slabs)) => SourceSlabs::Extra(Arc::clone(slabs)),
            None => SourceSlabs::Primary(primary),
        }
    }
}

/// Where a copy reads one cell from ([`RuntimeForward::source`]) or writes it
/// ([`RuntimeForward::landing`]).
enum SourceSlabs<'a> {
    Primary(&'a CodeSlabs),
    Extra(Arc<CodeSlabs>),
}

impl std::ops::Deref for SourceSlabs<'_> {
    type Target = CodeSlabs;
    fn deref(&self) -> &CodeSlabs {
        match self {
            SourceSlabs::Primary(slabs) => slabs,
            SourceSlabs::Extra(slabs) => slabs,
        }
    }
}

impl RuntimeCode {
    /// A forwarding map out of `old_gen` into `dest_gen`. Out of a code generation it
    /// copies out of the data space too ([`RuntimeForward::extra`]).
    fn forward_out_of(&self, old_gen: usize, dest_gen: usize) -> RuntimeForward {
        let forward = RuntimeForward::for_gens(old_gen, dest_gen);
        if rt_is_data_gen(old_gen) {
            return forward;
        }
        // Out of an aged-out code generation: the data generation that aged with it, not
        // the current one, whose values name current code. A compaction (a generation
        // into itself) owns the whole region and takes the data space whole.
        let current_data = self.cur_data_gen();
        let data: Vec<(usize, Arc<CodeSlabs>)> = (crate::core::value::RT_DATA_GEN..RT_GENS)
            .filter(|&generation| old_gen == dest_gen || generation != current_data)
            .map(|generation| (generation, self.gens[generation].load_full()))
            .filter(|(_, slabs)| !slabs.is_empty())
            .collect();
        let mut forward = forward.also_from(data);
        // What a cycle copies out of the aged-out data generation stays in the data space:
        // in the current data generation, whose values name current code as these copies
        // will. The cycle that vacated it flipped the data space with the code space
        // (`Heap::age_runtime`), and no data cycle begins while it is held, so the current
        // data generation is the same for every map of this cycle.
        if old_gen != dest_gen && !forward.extra.is_empty() {
            forward.data_dest = Some((current_data, self.gens[current_data].load_full()));
        }
        forward
    }

    /// Run `copy` through the open drain's forwarding map ([`drain_forward`]) when it is
    /// the map for `old_gen → dest_gen`, then carry the source positions of the pairs that
    /// copy added; `None`, with nothing run, when there is no such map. Every copy of an
    /// aged value made during a drain goes through here, so each lands on the one handle
    /// the migrated globals hold.
    ///
    /// The caller holds `promote_lock`, so the generations cannot flip under the copy.
    ///
    /// [`drain_forward`]: RuntimeCode::drain_forward
    fn copy_through_drain_map<R>(
        &self,
        old_gen: usize,
        dest_gen: usize,
        copy: impl FnOnce(&mut RuntimeForward) -> R,
    ) -> Option<R> {
        let mut shared = crate::core::sync::lock(&self.drain_forward);
        let forward = shared
            .as_mut()
            .filter(|forward| forward.is_for(old_gen, dest_gen))?;
        let first_new_pair = forward.pair_log.len();
        let copied = copy(forward);
        self.carry_positions(&forward.pair_log[first_new_pair..]);
        Some(copied)
    }

    /// Copy the `(form-pos …)` entry of every pair in `moved` (`[old key, new key]`: a
    /// forwarding map's `pair_log`, or the part of it one copy added) to its copy's key.
    /// The old entries stay for as long as the generation they name is retained.
    fn carry_positions(&self, moved: &[(u64, u64)]) {
        if moved.is_empty() {
            return;
        }
        let mut positions = crate::core::sync::write(&self.positions);
        for &(old_key, new_key) in moved {
            if let Some(entry) = positions.get(&old_key).cloned() {
                positions.insert(new_key, entry);
            }
        }
    }
}

/// Is `v` a RUNTIME handle in a generation `forward` copies out of? What a migration
/// snapshots, and what its reconcile still takes for the binding it copied: out of a code
/// generation that is the aged-out one and the data space's too.
fn value_moves(v: Value, forward: &RuntimeForward) -> bool {
    runtime_gen_of(v).is_some_and(|generation| forward.copies_from(generation))
}

/// Which RUNTIME generation a value's handle lives in, or `None` if it isn't a
/// RUNTIME handle (a LOCAL/PRELUDE handle, or an immediate). The companion to
/// [`value_moves`] that returns *which* generation rather than testing one — used
/// by [`Heap::rehome_to_current`] to decide whether a value needs re-homing.
fn runtime_gen_of(v: Value) -> Option<usize> {
    v.heap_handle()
        .filter(|handle| handle.region() == RUNTIME)
        .map(|handle| handle.code_gen())
}

/// Copy a value's RUNTIME sub-graph into `new`, returning the value with its RUNTIME
/// handles rewritten to their new indices. Non-RUNTIME values (atoms, LOCAL,
/// PRELUDE) are returned unchanged — only the runtime region moves.
fn flush_rt_value(
    old: &CodeSlabs,
    new: &CodeSlabs,
    forward: &mut RuntimeForward,
    v: Value,
) -> Value {
    // Deep-car-nesting guard — see `WALKER_RED_ZONE`, and the identical guard on the
    // LOCAL twin `gc::flush_value`. The cdr spine below is iterative, but *car* nesting
    // still recurses `flush_rt_value` ⇄ `flush_rt_pair` one native frame per level, and a
    // deeply nested value promoted into RUNTIME (a 100 000-level JSON document under test)
    // ran the thread into its guard page — an abort, not a catchable error. RT compaction
    // fires at auto-safepoints (ADR-091), so the collecting thread's remaining stack is
    // arbitrary; grow into heap-backed segments rather than assume there is room.
    crate::stack::maybe_grow(WALKER_RED_ZONE, WALKER_STACK_CHUNK, || {
        flush_rt_value_grown(old, new, forward, v)
    })
}

fn flush_rt_value_grown(
    old: &CodeSlabs,
    new: &CodeSlabs,
    forward: &mut RuntimeForward,
    v: Value,
) -> Value {
    // Only forward handles resident in the *source* generation; a handle already in
    // the destination generation (or PRELUDE, whose `region() != RUNTIME`) is left
    // untouched — load-bearing for cross-generation migration, where a live global's
    // graph can already straddle both generations.
    match v.unpack() {
        ValueRef::Pair(id) if id.region() == RUNTIME && forward.copies_from(id.code_gen()) => {
            Value::pair(flush_rt_pair(old, new, forward, id))
        }
        ValueRef::Vector(id) if id.region() == RUNTIME && forward.copies_from(id.code_gen()) => {
            Value::vector(flush_rt_vector(old, new, forward, id))
        }
        // A range's backing `[lo hi step]` vector moves like any other vector;
        // keep the `Range` wrapper on the forwarded handle.
        ValueRef::Range(id) if id.region() == RUNTIME && forward.copies_from(id.code_gen()) => {
            Value::range(flush_rt_vector(old, new, forward, id))
        }
        // Like a range, a seq-view's backing vector moves under a runtime
        // compaction; `flush_rt_vector` forwards its elements. Keep the wrapper.
        ValueRef::SeqView(id) if id.region() == RUNTIME && forward.copies_from(id.code_gen()) => {
            Value::seqview(flush_rt_vector(old, new, forward, id))
        }
        // Map, set and failure share one CHAMP store — forward the trie once and
        // re-wrap in the kind that came in. One arm in place of two near-identical ones.
        ValueRef::Map(id)
        | ValueRef::Set(id)
        | ValueRef::Failure(id)
        | ValueRef::Record { fields: id, .. }
        | ValueRef::Opaque { fields: id, .. }
            if id.region() == RUNTIME && forward.copies_from(id.code_gen()) =>
        {
            crate::core::value::champ_rewrap(v, flush_rt_map(old, new, forward, id))
        }
        ValueRef::Str(id) if id.region() == RUNTIME && forward.copies_from(id.code_gen()) => {
            Value::str_(flush_rt_string(old, new, forward, id))
        }
        ValueRef::BigInt(id) if id.region() == RUNTIME && forward.copies_from(id.code_gen()) => {
            Value::bigint(flush_rt_bigint(old, new, forward, id))
        }
        ValueRef::Decimal(id) if id.region() == RUNTIME && forward.copies_from(id.code_gen()) => {
            Value::decimal(flush_rt_decimal(old, new, forward, id))
        }
        ValueRef::Ratio(id) if id.region() == RUNTIME && forward.copies_from(id.code_gen()) => {
            Value::ratio(flush_rt_ratio(old, new, forward, id))
        }
        ValueRef::Bytes(id) if id.region() == RUNTIME && forward.copies_from(id.code_gen()) => {
            Value::bytes(flush_rt_bytes(old, new, forward, id))
        }
        ValueRef::Rope(id) if id.region() == RUNTIME && forward.copies_from(id.code_gen()) => {
            Value::rope(flush_rt_rope(old, new, forward, id))
        }
        ValueRef::Fn(id) if id.region() == RUNTIME && forward.copies_from(id.code_gen()) => {
            Value::func(flush_rt_closure(old, new, forward, id))
        }
        ValueRef::Macro(id) if id.region() == RUNTIME && forward.copies_from(id.code_gen()) => {
            Value::macro_(flush_rt_closure(old, new, forward, id))
        }
        _ => v,
    }
}

fn flush_rt_pair(
    old: &CodeSlabs,
    new: &CodeSlabs,
    forward: &mut RuntimeForward,
    id: PairId,
) -> PairId {
    let src_gen = id.code_gen();
    let (landing, dest) = forward.landing(new, src_gen);
    if let Some(&n) = forward.pairs.get(&rt_pos_key(id.index(), src_gen)) {
        return PairId::runtime_gen(n as usize, dest);
    }
    // The spine below stays within the head's generation, so one source serves it.
    let own = forward.source(old, src_gen);
    // `boxcar` is append-only (no write-back), so we can't reserve-then-fill. RUNTIME
    // code lists are **immutable and acyclic** — no cons cycle is constructible — so
    // flush the car/cdr *first*, then push the finished cell once. Sharing (a DAG)
    // is handled by the `forward` check on revisit; a true cycle would only arise
    // through a closure, and `flush_rt_closure` breaks that with `OnceLock`.
    //
    // Walk the cdr spine **iteratively** (mirroring the LOCAL `flush_pair`): a
    // pathological 100k-element quoted literal promoted to RUNTIME would otherwise
    // recurse its length deep and blow the native stack at `runtime_collect` —
    // now reachable since RT compaction runs at auto-safepoints (ADR-091).
    // Recursion stays bounded to element *nesting* via `flush_rt_value` on each
    // car. Append-only means we can't pre-reserve a slot, so we record (key, car)
    // along the spine and push the finished cells in reverse, wiring each cdr to
    // the already-built next handle.
    let mut spine: Vec<(u64, Value)> = Vec::new(); // (forward-map key, original car)
    let mut cur_id = id;
    let tail = loop {
        let (h, t) = *own.pairs.get(cur_id.index()).expect("rt pair");
        spine.push((rt_pos_key(cur_id.index(), src_gen), h));
        match t.unpack() {
            // Another not-yet-copied RUNTIME pair: continue the spine. A
            // shared/already-copied cell resolves via the `forward` check below
            // (handled by `flush_rt_value` on the terminal), so we only extend
            // the spine for fresh cells.
            ValueRef::Pair(p)
                if p.region() == RUNTIME
                    && p.code_gen() == src_gen
                    && !forward.pairs.contains_key(&rt_pos_key(p.index(), src_gen)) =>
            {
                cur_id = p;
            }
            // Nil / atom / dotted tail / other-generation or shared-or-copied RUNTIME
            // pair: flush it (cheap, no spine recursion) and stop.
            other => break flush_rt_value(old, new, forward, other),
        }
    };
    // Build the cells in reverse so each cdr is the already-pushed next handle.
    // Car flushes run after the whole spine is known; sharing through a car
    // resolves via `forward` once that car's cell is pushed.
    let mut next = tail;
    for (key, car) in spine.into_iter().rev() {
        let new_car = flush_rt_value(old, new, forward, car);
        let new_idx = landing.pairs.push((new_car, next));
        forward.pairs.insert(key, new_idx as u32);
        forward.pair_log.push((key, rt_pos_key(new_idx, dest)));
        next = Value::pair(PairId::runtime_gen(new_idx, dest));
    }
    match next.unpack() {
        ValueRef::Pair(pid) => pid,
        _ => unreachable!("the spine always has at least the head pair"),
    }
}

fn flush_rt_vector(
    old: &CodeSlabs,
    new: &CodeSlabs,
    forward: &mut RuntimeForward,
    id: VecId,
) -> VecId {
    let key = rt_pos_key(id.index(), id.code_gen());
    let (landing, dest) = forward.landing(new, id.code_gen());
    if let Some(&n) = forward.vectors.get(&key) {
        return VecId::runtime_gen(n as usize, dest);
    }
    let own = forward.source(old, id.code_gen());
    let src = own.vectors.get(id.index()).expect("rt vector");
    let n = src.len();
    // Build in place — no temp `Vec` for the inline case. RUNTIME vectors are
    // acyclic, so recording the forwarding after the build (as the pair path
    // here also does) is safe. `src` and `flush_rt_value` share `old`'s
    // immutable borrow; `new` is append-only via interior mutability.
    let store = VecStore::from_flushed(n, |i| flush_rt_value(old, new, forward, src[i]));
    landing.note_payload(n * std::mem::size_of::<Value>());
    let new_idx = landing.vectors.push(store);
    forward.vectors.insert(key, new_idx as u32);
    VecId::runtime_gen(new_idx, dest)
}

/// Generate a `flush_rt_*` for a LEAF kind during a runtime-region compaction: clone the
/// value into the new region (a blob or rope clone is an `Arc` bump, not a byte copy) and
/// record the forwarding. The kinds differ only in their slab field and handle type.
macro_rules! flush_rt_leaf {
    ($name:ident, $field:ident, $id:ty, $what:literal) => {
        flush_rt_leaf!($name, $field, $id, $what, |_leaf| 0);
    };
    // `$bytes` is what the leaf adds to the generation's `payload_bytes`.
    ($name:ident, $field:ident, $id:ty, $what:literal, |$leaf:ident| $bytes:expr) => {
        fn $name(old: &CodeSlabs, new: &CodeSlabs, forward: &mut RuntimeForward, id: $id) -> $id {
            let key = rt_pos_key(id.index(), id.code_gen());
            let (landing, dest) = forward.landing(new, id.code_gen());
            if let Some(&index) = forward.$field.get(&key) {
                return <$id>::runtime_gen(index as usize, dest);
            }
            let own = forward.source(old, id.code_gen());
            let leaf = own.$field.get(id.index()).expect($what).clone();
            landing.note_payload({
                let $leaf = &leaf;
                $bytes
            });
            let new_index = landing.$field.push(leaf);
            forward.$field.insert(key, new_index as u32);
            <$id>::runtime_gen(new_index, dest)
        }
    };
}

flush_rt_leaf!(flush_rt_string, strings, StrId, "rt string", |text| text
    .as_str()
    .len());
flush_rt_leaf!(flush_rt_bigint, bigints, BigIntId, "rt bigint");
flush_rt_leaf!(flush_rt_decimal, decimals, DecimalId, "rt decimal");
flush_rt_leaf!(flush_rt_ratio, ratios, RatioId, "rt ratio");
flush_rt_leaf!(flush_rt_bytes, bytes, BytesId, "rt bytes", |blob| blob
    .len());
flush_rt_leaf!(flush_rt_rope, ropes, RopeId, "rt rope");

fn flush_rt_map(
    old: &CodeSlabs,
    new: &CodeSlabs,
    forward: &mut RuntimeForward,
    id: MapId,
) -> MapId {
    let key = rt_pos_key(id.index(), id.code_gen());
    let (landing, dest) = forward.landing(new, id.code_gen());
    if let Some(&n) = forward.maps.get(&key) {
        return MapId::runtime_gen(n as usize, dest);
    }
    let own = forward.source(old, id.code_gen());
    let node = own.maps.get(id.index()).expect("rt map");
    let (size, data_map, node_map, is_collision) =
        (node.size, node.data_map, node.node_map, node.is_collision);
    let data_snapshot: SmallVec<[(Value, Value); 4]> = node.data.iter().copied().collect();
    let children_snapshot: SmallVec<[MapId; 4]> = node.children.iter().copied().collect();
    // CHAMP nodes form a trie (acyclic): flush children + data first, push once.
    let new_children: SmallVec<[MapId; 4]> = children_snapshot
        .iter()
        .map(|&c| {
            if c.region() == RUNTIME && forward.copies_from(c.code_gen()) {
                flush_rt_map(old, new, forward, c)
            } else {
                c
            }
        })
        .collect();
    let new_data: SmallVec<[(Value, Value); 4]> = data_snapshot
        .iter()
        .map(|&(k, v)| {
            (
                flush_rt_value(old, new, forward, k),
                flush_rt_value(old, new, forward, v),
            )
        })
        .collect();
    let new_idx = landing.maps.push(MapNode {
        size,
        data_map,
        node_map,
        is_collision,
        data: new_data,
        children: new_children,
    });
    forward.maps.insert(key, new_idx as u32);
    MapId::runtime_gen(new_idx, dest)
}

fn flush_rt_closure(
    old: &CodeSlabs,
    new: &CodeSlabs,
    forward: &mut RuntimeForward,
    id: ClosureId,
) -> ClosureId {
    let (key, dest) = (rt_pos_key(id.index(), id.code_gen()), forward.dest_gen);
    if let Some(&n) = forward.closures.get(&key) {
        return ClosureId::runtime_gen(n as usize, dest);
    }
    let cl = forward
        .source(old, id.code_gen())
        .closures
        .get(id.index())
        .expect("rt closure slot")
        .get()
        .expect("rt closure set")
        .clone();
    // Reserve-then-fill (OnceLock) breaks cyclic closures (a closure whose captured
    // env binds the closure itself), exactly as `promote_closure` does.
    let new_idx = new.closures.push(OnceLock::new());
    forward.closures.insert(key, new_idx as u32);
    let arms = cl
        .arms
        .iter()
        .map(|arm| ClosureArm {
            params: arm.params.clone(),
            optionals: arm
                .optionals
                .iter()
                .map(|&(s, d)| (s, flush_rt_value(old, new, forward, d)))
                .collect(),
            rest: arm.rest,
            body: arm
                .body
                .iter()
                .map(|&f| flush_rt_value(old, new, forward, f))
                .collect(),
            passthrough: arm.passthrough.clone(),
        })
        .collect();
    let env = cl.env.map(|e| flush_rt_env(old, new, forward, e));
    let _ = new.closures.get(new_idx).unwrap().set(Closure {
        name: cl.name,
        arms,
        doc: cl.doc,
        env,
        module: cl.module,
        identity: cl.identity,
    });
    ClosureId::runtime_gen(new_idx, dest)
}

fn flush_rt_env(
    old: &CodeSlabs,
    new: &CodeSlabs,
    forward: &mut RuntimeForward,
    env: EnvId,
) -> EnvId {
    // Leave the global env, PRELUDE frames, and frames already in the destination
    // generation untouched — only source-generation frames are copied.
    if env == EnvId::GLOBAL || env.region() != RUNTIME || !forward.copies_from(env.code_gen()) {
        return env;
    }
    let (key, dest) = (rt_pos_key(env.index(), env.code_gen()), forward.dest_gen);
    if let Some(&n) = forward.envs.get(&key) {
        return EnvId::runtime_gen(n as usize, dest);
    }
    let (parent, vars_snapshot): (Option<EnvId>, EnvVars) = {
        let own = forward.source(old, env.code_gen());
        let frame = own
            .envs
            .get(env.index())
            .expect("rt env slot")
            .get()
            .expect("rt env set");
        (frame.parent, frame.vars.iter().copied().collect())
    };
    let new_idx = new.envs.push(OnceLock::new());
    forward.envs.insert(key, new_idx as u32);
    let new_parent = parent.map(|p| flush_rt_env(old, new, forward, p));
    let vars: EnvVars = vars_snapshot
        .iter()
        .map(|&(s, v)| (s, flush_rt_value(old, new, forward, v)))
        .collect();
    let _ = new.envs.get(new_idx).unwrap().set(EnvFrame {
        vars,
        parent: new_parent,
    });
    EnvId::runtime_gen(new_idx, dest)
}

/// Verify an evacuated `CodeSlabs`: every RUNTIME handle it contains must point
/// *within* the new region (`index < that slab's len`). A handle still pointing at
/// an old index (≥ the new, smaller length) means the evacuation missed a rewrite —
/// the exact failure mode a moving collector must never ship. (In-bounds is a
/// necessary soundness check; the redef test additionally pins the live *count*.)
fn verify_rt_slabs(s: &CodeSlabs) -> bool {
    let (np, nv, nm, ns, nb, nd, nra, nby, nr, nc, ne) = (
        s.pairs.count(),
        s.vectors.count(),
        s.maps.count(),
        s.strings.count(),
        s.bigints.count(),
        s.decimals.count(),
        s.ratios.count(),
        s.bytes.count(),
        s.ropes.count(),
        s.closures.count(),
        s.envs.count(),
    );
    let ok = |v: Value| -> bool {
        match v.unpack() {
            ValueRef::Pair(id) if id.region() == RUNTIME => id.index() < np,
            ValueRef::Vector(id) | ValueRef::Range(id) | ValueRef::SeqView(id)
                if id.region() == RUNTIME =>
            {
                id.index() < nv
            }
            ValueRef::Map(id) | ValueRef::Set(id) if id.region() == RUNTIME => id.index() < nm,
            ValueRef::Str(id) if id.region() == RUNTIME => id.index() < ns,
            ValueRef::BigInt(id) if id.region() == RUNTIME => id.index() < nb,
            ValueRef::Decimal(id) if id.region() == RUNTIME => id.index() < nd,
            ValueRef::Ratio(id) if id.region() == RUNTIME => id.index() < nra,
            ValueRef::Bytes(id) if id.region() == RUNTIME => id.index() < nby,
            ValueRef::Rope(id) if id.region() == RUNTIME => id.index() < nr,
            ValueRef::Fn(id) | ValueRef::Macro(id) if id.region() == RUNTIME => id.index() < nc,
            _ => true,
        }
    };
    let env_ok = |e: EnvId| e == EnvId::GLOBAL || e.region() != RUNTIME || e.index() < ne;
    for i in 0..np {
        let (h, t) = *s.pairs.get(i).unwrap();
        if !ok(h) || !ok(t) {
            return false;
        }
    }
    for i in 0..nv {
        if !s.vectors.get(i).unwrap().iter().all(|&x| ok(x)) {
            return false;
        }
    }
    for i in 0..nm {
        let node = s.maps.get(i).unwrap();
        if !node.data.iter().all(|&(k, v)| ok(k) && ok(v)) {
            return false;
        }
        if !node
            .children
            .iter()
            .all(|c| c.region() != RUNTIME || c.index() < nm)
        {
            return false;
        }
    }
    for i in 0..nc {
        if let Some(cl) = s.closures.get(i).unwrap().get() {
            for arm in cl.arms.iter() {
                if !arm.body.iter().all(|&f| ok(f)) || !arm.optionals.iter().all(|&(_, d)| ok(d)) {
                    return false;
                }
            }
            if let Some(e) = cl.env
                && !env_ok(e)
            {
                return false;
            }
        }
    }
    for i in 0..ne {
        if let Some(fr) = s.envs.get(i).unwrap().get() {
            if !fr.vars.iter().all(|&(_, v)| ok(v)) {
                return false;
            }
            if let Some(p) = fr.parent
                && !env_ok(p)
            {
                return false;
            }
        }
    }
    true
}

/// Rewrite every RUNTIME handle held in a LOCAL [`Slabs`] (one generation) to its
/// evacuated index, evacuating it from `old` into `new` on first sight (`forward`
/// memoizes). Used by [`Heap::runtime_collect`] for both `local` and `old`. Visiting
/// every slot directly is what makes the one-pass evacuate-and-rewrite correct: any
/// RUNTIME handle anywhere is reached without graph-walking LOCAL structure (LOCAL
/// handles are left as-is — only the RUNTIME handles *inside* each slot move).
/// Strings/ropes/natives hold no handles; LOCAL map children are LOCAL (same-region
/// CHAMP), never RUNTIME, so only map *data* is rewritten.
fn rewrite_local_rt_handles(
    s: &mut Slabs,
    old: &CodeSlabs,
    new: &CodeSlabs,
    forward: &mut RuntimeForward,
) {
    for (a, b) in s.pairs.iter_mut() {
        *a = flush_rt_value(old, new, forward, *a);
        *b = flush_rt_value(old, new, forward, *b);
    }
    for vec in s.vectors.iter_mut() {
        for x in vec.iter_mut() {
            *x = flush_rt_value(old, new, forward, *x);
        }
    }
    for node in s.maps.iter_mut() {
        for (k, v) in node.data.iter_mut() {
            *k = flush_rt_value(old, new, forward, *k);
            *v = flush_rt_value(old, new, forward, *v);
        }
        // The branches a changed map still shares with the RUNTIME map it was made from.
        for child in node.children.iter_mut() {
            if child.region() == RUNTIME && forward.copies_from(child.code_gen()) {
                *child = flush_rt_map(old, new, forward, *child);
            }
        }
    }
    for cl in s.closures.iter_mut() {
        // Compaction relocates RUNTIME code, so a closure's arm handles — which point
        // *into* RUNTIME whenever they're shared (the template cache) — must be
        // rewritten. `make_mut` rewrites a unique arms in place and clones a shared one
        // (un-sharing that closure). Unlike the minor-flush hot path this is fine: a
        // RUNTIME compaction is rare (def-churn only), and the template cache is
        // invalidated by the same `gen_version` bump, so fresh closures re-share after.
        for arm in std::sync::Arc::make_mut(&mut cl.arms).iter_mut() {
            for f in arm.body.iter_mut() {
                *f = flush_rt_value(old, new, forward, *f);
            }
            for (_, d) in arm.optionals.iter_mut() {
                *d = flush_rt_value(old, new, forward, *d);
            }
        }
        if let Some(e) = cl.env {
            cl.env = Some(flush_rt_env(old, new, forward, e));
        }
    }
    for fr in s.envs.iter_mut() {
        for (_, v) in fr.vars.iter_mut() {
            *v = flush_rt_value(old, new, forward, *v);
        }
        if let Some(p) = fr.parent {
            fr.parent = Some(flush_rt_env(old, new, forward, p));
        }
    }
}

#[cfg(test)]
mod data_space_tests {
    use super::*;
    use crate::Interp;
    use crate::core::value::RT_DATA_GEN;

    /// Bind the global `name` to `value`, as it is: no promotion, so the test chooses
    /// the generation the value lives in.
    fn bind(interp: &Interp, name: &str, value: Value) {
        interp
            .heap
            .runtime
            .globals_write()
            .insert(crate::core::value::intern(name), value);
    }

    /// A vector put straight into data generation `generation`, bound to the global `name`.
    fn bind_data_vector(interp: &Interp, generation: usize, name: &str, items: Vec<Value>) {
        let index = interp.heap.runtime.gens[generation]
            .load()
            .vectors
            .push(VecStore::from_vec(items));
        bind(
            interp,
            name,
            Value::vector(VecId::runtime_gen(index, generation)),
        );
    }

    /// Does any cell of `slabs` hold a handle into the data space?
    fn names_data(slabs: &CodeSlabs) -> bool {
        let data = |value: Value| runtime_gen_of(value).is_some_and(rt_is_data_gen);
        let data_env = |env: EnvId| {
            env != EnvId::GLOBAL && env.region() == RUNTIME && rt_is_data_gen(env.code_gen())
        };
        let pairs = (0..slabs.pairs.count()).any(|index| {
            let (head, tail) = *slabs.pairs.get(index).unwrap();
            data(head) || data(tail)
        });
        let vectors = (0..slabs.vectors.count()).any(|index| {
            slabs
                .vectors
                .get(index)
                .unwrap()
                .iter()
                .any(|&item| data(item))
        });
        let maps = (0..slabs.maps.count()).any(|index| {
            let node = slabs.maps.get(index).unwrap();
            node.data
                .iter()
                .any(|&(key, value)| data(key) || data(value))
                || node.children.iter().any(|&child| data(Value::Map(child)))
        });
        let closures = (0..slabs.closures.count()).any(|index| {
            slabs
                .closures
                .get(index)
                .unwrap()
                .get()
                .is_some_and(|closure| {
                    closure.env.is_some_and(data_env)
                        || closure.arms.iter().any(|arm| {
                            arm.body.iter().any(|&form| data(form))
                                || arm.optionals.iter().any(|&(_, default)| data(default))
                        })
                })
        });
        let envs = (0..slabs.envs.count()).any(|index| {
            slabs.envs.get(index).unwrap().get().is_some_and(|frame| {
                frame.vars.iter().any(|&(_, value)| data(value))
                    || frame.parent.is_some_and(data_env)
            })
        });
        pairs || vectors || maps || closures || envs
    }

    fn generation_of(interp: &mut Interp, source: &str) -> Option<usize> {
        runtime_gen_of(interp.eval_str(source).expect("the expression evaluates"))
    }

    /// What a program binds as it runs is plain data or it is code, and each goes to its
    /// own space: a value that holds a closure anywhere is code.
    #[test]
    fn plain_data_lands_in_the_data_space_and_anything_holding_a_closure_in_the_code_space() {
        let mut interp = Interp::new();
        interp.heap.set_rt_auto_collect(false);
        let code = interp.heap.runtime_cur_gen();
        interp
            .eval_str(
                "(do (def plain [1.5 \"text\" {:deep [2 3]} (list 4 5)])
                     (def callable (fn (item) (+ item 1)))
                     (def holder {:name \"held\" :each [(fn (item) (* item 2))]}))",
            )
            .expect("the definitions");
        assert_eq!(generation_of(&mut interp, "plain"), Some(RT_DATA_GEN));
        assert_eq!(
            generation_of(&mut interp, "(nth plain 2)"),
            Some(RT_DATA_GEN)
        );
        assert_eq!(generation_of(&mut interp, "callable"), Some(code));
        assert_eq!(generation_of(&mut interp, "holder"), Some(code));
        assert_eq!(generation_of(&mut interp, "(get holder :each)"), Some(code));
        let reads = interp
            .eval_str("(= [(callable 1) ((first (get holder :each)) 4) (count plain)] [2 8 4])")
            .expect("they read");
        assert!(matches!(reads, Value::Bool(true)));
    }

    /// Code never refers to data: a closure promoted into the code space takes a copy of the
    /// data-space value it captures, and of the one a literal in its body names. That is
    /// what lets a data cycle move data under running code. Without the copy
    /// (`rehome_route`'s `into_code`) the scan below finds the handle.
    #[test]
    fn code_promoted_over_shared_data_takes_a_copy_of_it() {
        let mut interp = Interp::new();
        interp.heap.set_rt_auto_collect(false);
        interp
            .eval_str(
                "(do (def table [10 20 30 {:more [40]}])
                     (def reader (let (captured table) (fn (index) (nth captured index))))
                     (def keeper {:table table :reader reader}))",
            )
            .expect("the definitions");
        assert_eq!(generation_of(&mut interp, "table"), Some(RT_DATA_GEN));
        for generation in 0..RT_DATA_GEN {
            assert!(
                !names_data(&interp.heap.runtime.gens[generation].load()),
                "code generation {generation} names the data space"
            );
        }
        let reads = interp
            .eval_str("(= [(reader 1) (nth (get keeper :table) 2)] [20 30])")
            .expect("they read");
        assert!(matches!(reads, Value::Bool(true)));
    }

    /// A cycle of the data space moves the data and nothing else: the global bound to plain
    /// data reads from the other data generation, the one it left is freed, and the code
    /// generation, the relocation count and the code epoch are what they were — so nothing
    /// compiled is thrown away. With the data cycle bumping what a code cycle bumps
    /// (`migrate_live_globals`, `free_runtime_gen_locked`) the counts below move.
    #[test]
    fn a_data_cycle_moves_the_data_and_no_code() {
        let mut interp = Interp::new();
        interp.heap.set_rt_auto_collect(false);
        interp
            .eval_str(
                "(do (def kept [1.5 \"text\" {:deep [2 3]}])
                     (defn deep () (count (get (nth kept 2) :deep))))",
            )
            .expect("the definitions");
        // A second process of the same runtime: the one whose safepoint runs the cycle.
        let other = Heap::with_regions(interp.heap.prelude_arc(), interp.heap.runtime_arc());
        let code = interp.heap.runtime_cur_gen();
        let moved = interp.heap.code_relocations();
        let epoch_of_code = interp.heap.runtime.code_epoch.load(Ordering::Relaxed);
        assert_eq!(generation_of(&mut interp, "kept"), Some(RT_DATA_GEN));

        other.advance_runtime_data();
        assert!(other.drain_active(), "the cycle armed its drain");
        let (epoch, generation) = other.drain_identity();
        assert_eq!(
            generation, RT_DATA_GEN,
            "the drain is of the data generation"
        );
        assert_eq!(generation_of(&mut interp, "kept"), Some(RT_DATA_GEN + 1));
        assert_eq!(
            generation_of(&mut interp, "(nth kept 2)"),
            Some(RT_DATA_GEN + 1)
        );
        assert!(
            other.free_runtime_gen(generation, epoch),
            "the old data frees"
        );
        assert!(interp.heap.runtime.gens[RT_DATA_GEN].load().is_empty());

        assert_eq!(
            interp.heap.runtime_cur_gen(),
            code,
            "the code space did not age"
        );
        assert_eq!(interp.heap.code_relocations(), moved, "no code moved");
        assert_eq!(
            interp.heap.runtime.code_epoch.load(Ordering::Relaxed),
            epoch_of_code,
            "nothing compiled was invalidated"
        );
        let reads = interp
            .eval_str("(= [(deep) kept] [2 [1.5 \"text\" {:deep [2 3]}]])")
            .expect("the data reads");
        assert!(matches!(reads, Value::Bool(true)));
    }

    /// A cycle is not held off by a global that was bound to data before it and is rebound
    /// during it: the rebind lands in the data space's new generation and the drain ends.
    #[test]
    fn data_published_during_a_data_cycle_lands_in_the_new_generation() {
        let mut interp = Interp::new();
        interp.heap.set_rt_auto_collect(false);
        // Built as the program runs: a literal of atoms is a constant of the code that
        // holds it, and lives in the code space.
        interp
            .eval_str("(def kept (vec (range 1 4)))")
            .expect("the definition");
        let other = Heap::with_regions(interp.heap.prelude_arc(), interp.heap.runtime_arc());
        other.advance_runtime_data();
        let (epoch, generation) = other.drain_identity();
        // A value built over the migrated one, and one built fresh.
        interp
            .eval_str("(do (def grown (conj kept 4)) (def fresh (vec (range 7 10))))")
            .expect("the definitions");
        for name in ["kept", "grown", "fresh"] {
            assert_eq!(
                generation_of(&mut interp, name),
                Some(RT_DATA_GEN + 1),
                "{name}"
            );
        }
        assert!(
            !other.runtime_gen_referenced(generation),
            "no shared root names the vacated data generation"
        );
        assert!(other.free_runtime_gen(generation, epoch));
        let reads = interp
            .eval_str("(= [kept grown fresh] [[1 2 3] [1 2 3 4] [7 8 9]])")
            .expect("the data reads");
        assert!(matches!(reads, Value::Bool(true)));
    }

    /// Data refers to code, so a cycle that frees a code generation must take the shared
    /// data that names it along (ADR-1031): here a data-space vector, bound to a global,
    /// that holds a string of the code generation about to age out. Without the data
    /// space among the map's sources (`RuntimeCode::forward_out_of`) the vector keeps its
    /// handle into the aged-out generation and the probe below finds it.
    #[test]
    fn a_code_cycle_takes_the_shared_data_that_names_its_code() {
        let mut interp = Interp::new();
        interp.heap.set_rt_auto_collect(false);
        let local = interp.eval_str("(str \"he\" \"ld\")").expect("a string");
        let label = interp.heap.promote(local);
        bind(&interp, "label", label);
        let old = interp.heap.runtime_cur_gen();
        assert_eq!(runtime_gen_of(label), Some(old), "the string is code-space");
        for item in [2, 3] {
            bind_data_vector(
                &interp,
                RT_DATA_GEN,
                &format!("held-{item}"),
                vec![label, Value::int(item)],
            );
        }
        assert!(interp.heap.age_runtime(), "age the code space");
        assert_eq!(
            interp.heap.runtime.cur_data_gen(),
            RT_DATA_GEN + 1,
            "the data space aged with it"
        );
        interp.heap.migrate_live_globals(old);
        assert!(
            !interp.heap.runtime_gen_referenced(old),
            "no shared root names the aged-out code generation"
        );
        let same = interp
            .eval_str("(= [held-2 held-3 (first held-2)] [[\"held\" 2] [\"held\" 3] label])")
            .expect("the globals read");
        assert!(
            matches!(same, Value::Bool(true)),
            "the data reads as it did"
        );
    }

    /// Shared data that outlives a cycle of the code space stays in the data space, where
    /// a data cycle can free it later: the cycle's map lands what it copies out of the
    /// aged-out data generation in the current one (`RuntimeForward::data_dest`), and only
    /// the code it names in the code space. With everything landing in the code space, as
    /// before, the first assertion fails.
    #[test]
    fn a_code_cycle_leaves_the_shared_data_in_the_data_space() {
        let mut interp = Interp::new();
        interp.heap.set_rt_auto_collect(false);
        let local = interp.eval_str("(str \"he\" \"ld\")").expect("a string");
        let label = interp.heap.promote(local);
        bind(&interp, "label", label);
        let old = interp.heap.runtime_cur_gen();
        interp
            .eval_str("(def nested {:rows [[1 2] [3 4]] :name \"plain\" :big 123456789012345678901234567890})")
            .expect("plain data");
        assert_eq!(generation_of(&mut interp, "nested"), Some(RT_DATA_GEN));
        bind_data_vector(&interp, RT_DATA_GEN, "held", vec![label, Value::int(2)]);
        assert!(interp.heap.age_runtime(), "age the code space");
        interp.heap.migrate_live_globals(old);
        let current_data = interp.heap.runtime.cur_data_gen();
        assert_eq!(current_data, RT_DATA_GEN + 1);
        for name in ["nested", "held"] {
            assert_eq!(
                generation_of(&mut interp, name),
                Some(current_data),
                "`{name}` is still shared data"
            );
        }
        let current = interp.heap.runtime_cur_gen();
        let first = interp.eval_str("(first held)").expect("the string");
        assert_eq!(
            runtime_gen_of(first),
            Some(current),
            "the code-space string the data names moved with the code"
        );
        for generation in 0..RT_DATA_GEN {
            assert!(
                !names_data(&interp.heap.runtime.gens[generation].load()),
                "code generation {generation} names the data space"
            );
        }
        let same = interp
            .eval_str(
                "(= [held nested]
                    [[\"held\" 2]
                     {:rows [[1 2] [3 4]] :name \"plain\" :big 123456789012345678901234567890}])",
            )
            .expect("the globals read");
        assert!(
            matches!(same, Value::Bool(true)),
            "the data reads as it did"
        );
    }

    /// A holder in the code space still gets a copy in the code space of a value the cycle
    /// left in the data space, and a holder in the data space gets the one copy the
    /// globals hold. The first takes two copies: through the cycle's map into the current
    /// data generation, then out of it (`Heap::rehome_locked`). With one, the code-space
    /// holder is handed a handle into the data space.
    #[test]
    fn a_value_aged_out_with_the_code_is_rehomed_for_either_holder() {
        let mut interp = Interp::new();
        interp.heap.set_rt_auto_collect(false);
        let old = interp.heap.runtime_cur_gen();
        // Something in the code generation, as every program has: an empty one is not
        // taken for a cycle of the code space (`rehome_route`).
        let local = interp.eval_str("(str \"la\" \"bel\")").expect("a string");
        let label = interp.heap.promote(local);
        bind(&interp, "label", label);
        bind_data_vector(&interp, RT_DATA_GEN, "held", vec![label, Value::int(2)]);
        let stale = interp.eval_str("held").expect("the vector");
        assert_eq!(runtime_gen_of(stale), Some(RT_DATA_GEN));
        assert!(interp.heap.age_runtime(), "age the code space");
        interp.heap.migrate_live_globals(old);
        let moved = interp.eval_str("held").expect("the vector");
        let (for_data, for_code) = {
            let _promote = crate::core::sync::read(&interp.heap.runtime.promote_lock);
            (
                interp.heap.rehome_locked(stale, false),
                interp.heap.rehome_locked(stale, true),
            )
        };
        assert_eq!(
            for_data
                .heap_handle()
                .map(|handle| (handle.code_gen(), handle.index())),
            moved
                .heap_handle()
                .map(|handle| (handle.code_gen(), handle.index())),
            "a data-space holder gets the copy the global holds"
        );
        assert_eq!(
            runtime_gen_of(for_code),
            Some(interp.heap.runtime_cur_gen()),
            "a code-space holder gets a copy in the code space"
        );
    }

    /// A cycle of the code space takes the runtime's compiled functions along: the same arm
    /// is served for the moved closure, and the key its native code is shared under is that
    /// closure's. Left behind, the key would name whatever function fills the slot next, and
    /// the arm would adopt that one's native code. An entry published from the old code after
    /// the move goes with the generation.
    #[test]
    fn a_code_cycle_carries_the_shared_compiled_functions() {
        let mut interp = Interp::new();
        interp.heap.set_rt_auto_collect(false);
        interp
            .eval_str("(do (defn carried (x) (list x \"text\" 1.5M)) (carried 1))")
            .expect("the function runs");
        let closure = |interp: &mut Interp| match interp.eval_str("carried").unwrap().unpack() {
            ValueRef::Fn(id) => id,
            other => panic!("a function, not {other:?}"),
        };
        let first = closure(&mut interp);
        let old = interp.heap.runtime_cur_gen();
        assert_eq!((first.region(), first.code_gen()), (RUNTIME, old));
        let key = crate::eval::compile::cache_key(&interp.heap, first).expect("a key");
        let compiled = interp.heap.shared_closure_lookup(key).expect("compiled");
        let arm = Arc::clone(compiled.arm_for(1).expect("its arm"));
        assert_eq!(
            arm.share_key(interp.heap.code_relocations()),
            Some((first.0, 1))
        );

        assert!(interp.heap.age_runtime(), "age the code space");
        interp.heap.migrate_live_globals(old);
        let second = closure(&mut interp);
        assert_ne!(second.0, first.0, "the function moved");
        assert_eq!(
            arm.share_key(interp.heap.code_relocations()),
            Some((second.0, 1))
        );
        let moved_key = crate::eval::compile::cache_key(&interp.heap, second).expect("a key");
        assert!(moved_key != key);
        let served = interp
            .heap
            .shared_closure_lookup(moved_key)
            .expect("carried");
        assert!(Arc::ptr_eq(served.arm_for(1).unwrap(), &arm));
        crate::eval::compile::rewrite_arm_handles(&arm, &mut |value| {
            assert_ne!(
                runtime_gen_of(value),
                Some(old),
                "a literal was left behind"
            );
            value
        });

        // Published late, from the old code.
        interp
            .heap
            .shared_closure_publish(key, interp.heap.free_epoch_now(), compiled);
        let epoch = interp.heap.runtime.drain_epoch.load(Ordering::Relaxed);
        assert!(interp.heap.free_runtime_gen(old, epoch), "free it");
        assert!(interp.heap.shared_closure_lookup(key).is_none());
        let kept = interp.heap.shared_closure_lookup(moved_key).expect("kept");
        assert!(Arc::ptr_eq(kept.arm_for(1).unwrap(), &arm));
        assert_eq!(
            arm.share_key(interp.heap.code_relocations()),
            Some((second.0, 1))
        );
        let reads = interp
            .eval_str("(= (carried 2) (list 2 \"text\" 1.5M))")
            .expect("it runs");
        assert!(matches!(reads, Value::Bool(true)));
    }

    /// An arm that a relocation passes by shares no native code from there on: its number is
    /// another function's in time (KI-487). A compaction passes them all by, and hands the
    /// numbers out again at once; a cycle those it does not find in the shared map, as the
    /// copy of one of two processes that compiled a function at once.
    #[test]
    fn a_function_the_collector_passed_by_shares_nothing() {
        let running = |interp: &mut Interp| {
            let Value::Bool(true) = interp
                .eval_str(
                    "(do (defn running (compact? x) (if compact? (do (%runtime-collect) x) x))
                         (= 1 (running false 1)))",
                )
                .expect("the function runs")
            else {
                panic!("it answers what it was given")
            };
            let id = match interp.eval_str("running").unwrap().unpack() {
                ValueRef::Fn(id) => id,
                other => panic!("a function, not {other:?}"),
            };
            let key = crate::eval::compile::cache_key(&interp.heap, id).expect("a key");
            let compiled = interp.heap.shared_closure_lookup(key).expect("compiled");
            let arm = Arc::clone(compiled.arm_for(2).expect("its arm"));
            let relocations = interp.heap.code_relocations();
            assert_eq!(arm.share_key(relocations), Some((id.0, 2)));
            (arm, relocations)
        };

        let mut interp = Interp::new();
        interp.heap.set_rt_auto_collect(false);
        for step in 0..40 {
            interp
                .eval_str(&format!("(defn redefined (x) (+ x {step}))"))
                .expect("garbage ahead of the function");
        }
        let (arm, before) = running(&mut interp);
        interp
            .eval_str("(running true 1)")
            .expect("it compacts under itself");
        assert_eq!(interp.heap.code_relocations(), before + 1, "it ran");
        assert_eq!(arm.share_key(before + 1), None);

        let (arm, before) = running(&mut interp);
        interp.heap.shared_closures_clear();
        let old = interp.heap.runtime_cur_gen();
        assert!(interp.heap.age_runtime(), "age the code space");
        interp.heap.migrate_live_globals(old);
        assert_eq!(interp.heap.code_relocations(), before + 1, "it ran");
        assert_eq!(arm.share_key(before + 1), None);
        // Nor does a later one take it up again.
        assert_eq!(arm.share_key(before + 2), None);
    }

    /// A spawner remembers the shared copy of a value its children capture, and forgets it
    /// when a cycle begins. After two cycles a data generation has its number back: a copy
    /// remembered from before them names a slot of the generation that was freed, and says it
    /// is current (KI-474).
    #[test]
    fn a_remembered_capture_does_not_outlive_two_cycles() {
        let mut interp = Interp::new();
        interp.heap.set_rt_auto_collect(false);
        let items = (0..64)
            .map(|index| Value::Float(index as f64 * 1.5))
            .collect();
        let captured = interp.heap.alloc_vector(items);
        let first = interp.heap.promote_capture(captured);
        assert_eq!(runtime_gen_of(first), Some(RT_DATA_GEN));
        let raw = |value: Value| value.heap_handle().map(|handle| handle.raw());
        assert_eq!(raw(first), raw(interp.heap.promote_capture(captured)));
        for _ in 0..2 {
            interp.heap.advance_runtime_data();
            let (epoch, generation) = interp.heap.drain_identity();
            assert!(interp.heap.free_runtime_gen(generation, epoch));
        }
        assert_eq!(interp.heap.runtime.cur_data_gen(), RT_DATA_GEN);
        // Whatever fills the slots next: the stale copy would now be this.
        let other = interp.heap.alloc_vector(vec![Value::Float(-1.0); 64]);
        interp.heap.promote_capture(other);
        let again = interp.heap.promote_capture(captured);
        assert!(
            interp.heap.equal(again, captured),
            "the capture reads as itself"
        );
    }
}
