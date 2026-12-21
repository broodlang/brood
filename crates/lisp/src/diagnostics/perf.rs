//! VM work-attribution counters — the `perf-stats` feature (see
//! `docs/benchmarking.md`).
//!
//! Process-global atomic counters that attribute *where the VM spends work*:
//! dispatch (closure activations, call/global inline-cache hit vs miss), env
//! lookups (calls + total chain hops walked), allocation, inlined-prim hits vs
//! native fallbacks, self-tail-calls, and tree-walker defers. They aggregate
//! across every green process and worker thread (one shared static), which is
//! what you want for whole-workload attribution.
//!
//! **Zero cost when the feature is off.** [`perf_bump!`] expands to nothing, so a
//! normal or release build — and the timing benches — carry no counter overhead.
//! Build `--features perf-stats` to arm them, then read `(%vm-stats)` or run with
//! `BROOD_PERF_STATS=1`.
//!
//! This is a *counting* tool, not a *timing* one: the atomics perturb timing, so
//! read **counts** from a `perf-stats` build and **times** from the counter-free
//! benches (the load-invariant VM/tree-walker ratio — see `docs/benchmarking.md`).
//! The counts answer the bytecode-lowering gate (ADR-096): is the VM
//! dispatch-bound (high calls / IC misses), env-bound (high `env_hops`), or
//! alloc-bound (high `alloc` / collections)?

#[cfg(feature = "perf-stats")]
mod imp {
    use std::sync::atomic::{AtomicU64, Ordering};

    macro_rules! declare {
        ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {
            /// One `AtomicU64` per attributed event; see [`perf_bump!`].
            pub struct Counters { $($(#[$doc])* pub $name: AtomicU64,)+ }
            /// The process-global counter set (shared across all process heaps).
            pub static C: Counters = Counters { $($name: AtomicU64::new(0),)+ };
            /// `(name, value)` for every counter, in declaration order.
            pub fn snapshot() -> Vec<(&'static str, u64)> {
                vec![ $((stringify!($name), C.$name.load(Ordering::Relaxed)),)+ ]
            }
            /// Zero every counter (for a clean measurement window).
            pub fn reset() { $(C.$name.store(0, Ordering::Relaxed);)+ }
        };
    }

    declare!(
        /// Closure activations run on the VM (`vm_apply`).
        vm_apply,
        /// Calls that fell back to the tree-walker (`eval::apply`) — the deopt
        /// surface; ideally near-zero for hot code.
        tw_defer,
        /// Call-site inline cache: served from the cache (skipped the resolve).
        call_ic_hit,
        /// Call-site inline cache: missed (resolved + installed, or disengaged
        /// for a local-capturing env).
        call_ic_miss,
        /// Global-read inline cache hit.
        global_ic_hit,
        /// Global-read inline cache miss.
        global_ic_miss,
        /// `Node::Prim2` ran the inlined fast path (no dispatch).
        prim2_inline,
        /// `Node::Prim2` fell back to the real native (non-inline operands /
        /// redefined operator).
        prim2_fallback,
        /// `Node::Prim1` (`first`/`rest`) ran inline.
        prim1_inline,
        /// `Node::Prim1` fell back to the native.
        prim1_fallback,
        /// Tail-call trampoline iterations (`Step::Tail` — a tail call into the
        /// same or another arm; the loop body of tail recursion).
        tail_call,
        /// Direct `letrec` self-tail-calls (`Step::SelfTail`).
        self_tail,
        /// `env_get` calls (a name resolution through the env chain).
        env_get,
        /// Total env-chain frames walked across all `env_get`s — the env-lookup
        /// cost signal (high ⇒ env-bound, a lexical-addressing target).
        env_hops,
        /// LOCAL heap allocations (pairs/vectors/maps/strings/closures/…).
        alloc,
        /// A tiered arm ran to completion on native code (jit_tier outcome 0/4) —
        /// the "it tiered and stayed native" signal.
        jit_native,
        /// A tiered arm deopted back to the VM mid-run (an operand wasn't the
        /// expected `Int`, or a `VectorRef` missed) — outcome 1. High vs `jit_native`
        /// for a hot arm means it compiles but keeps falling off the native path.
        jit_deopt,
        /// A tiered arm was preempted by the reduction budget — outcome 2.
        jit_preempt,
        jit_preempt_unwind,
        /// `jit_dispatch_call` linked native→native and the callee returned **Done**
        /// (a leaf — a value in `roots[base]`, not a tail-call). The path under
        /// scrutiny for the bool-leaf miscompile.
        jit_link_done,
        /// `jit_dispatch_call` linked native→native but the callee deopted/preempted/
        /// tail-returned, so it re-ran on the VM via `vm_apply`.
        jit_link_rerun,
        /// The VM's `Inst::Call` linked straight to an already-native callee through the
        /// call-site fast-link mirror and the callee returned **Done** — the VM→native
        /// direct call (compute-frontier §7.12). Read against `vm_apply`: on a call-heavy
        /// row most VM "calls" are entries into native code, and this is how many of them
        /// skipped the driver round trip.
        vm_native_link,
        /// A native arm deopted/preempted but left `roots` **longer than `jit_tier`
        /// found them** — a dirty operand stack that corrupts the `exec_chunk` re-run.
        /// Nonzero ⇒ a real correctness hole.
        jit_deopt_dirty,
        /// Rust-native → JIT fast path in `dispatch`: the callee was JIT-compiled and
        /// returned Done (outcome 0) via `jit_tier` without going through `vm_run_bc`.
        /// Saves the TopLevelGuard thread-local op and frame-vector setup
        /// on each Rust-native callback call (e.g. a `reduce` lambda).
        jit_apply_fast,
        /// JIT fast-path deopt (outcome 1/2/None): fell back to vm_apply with fresh_argv.
        jit_fast_deopt,
        // ---- why `hof_apply_native` DECLINED to link -----------------------
        // `jit_link_done` says whether the HOF fast frame engaged; when it reads 0
        // against N calls, these say which guard turned it away. Added while chasing
        // KI-38's neighbour — the receive matcher, which resolves and is entered on
        // 100% of receives yet never links (handoff §1 item 1). Every decline path in
        // `hof_apply_native` bumps exactly one of these, so they sum to the declines.
        /// Declined: the arm has no installed native code yet (never tiered).
        hof_decline_nocode,
        /// Declined: the arm is `BAILED` — deopt feedback latched it off for the run.
        hof_decline_bailed,
        /// Declined: compilation is queued but not finished.
        hof_decline_queued,
        /// Declined: at/over the native-recursion depth cap, or out of stack headroom.
        hof_decline_depth,
        /// Declined: the arm's `compile_epoch` is stale (a `def` recompiled mid-loop).
        hof_decline_epoch,
        /// The HOF fast frame RAN and deopted (outcome 1). Counted separately from
        /// `jit_deopt`, which only sees `jit_tier`'s outcome-1 and is therefore blind to
        /// every deopt taken on this path — the receive matcher's deopts landed in that
        /// blind spot and read as `jit_deopt 0`. Sixteen consecutive of these latch the
        /// arm `BAILED` (`DEOPT_BAIL_CONSECUTIVE`), after which `hof_decline_bailed`
        /// takes over for the rest of the run.
        hof_native_deopt,
        /// JIT fast-path outcome 4 (staged tail): dispatched the staged call.
        jit_fast_tail4,
        // ---- a function value called from native code (a computed head) ----
        /// `jit_computed_link` linked the call and it finished: the small path.
        computed_link,
        /// A computed head the small path did not take: a builtin or keyword value, a
        /// closure not memoised as linkable, or not native yet. `jit_dispatch_call` took it.
        computed_unlinked,
        /// Of those, a closure whose memo entry was missing: `jit_dispatch_call` resolved
        /// it again (`compiled_arm_for`, `vm_arm_block`) and put it.
        computed_resolve,
        // ---- TIMING counters (nanoseconds), armed by `perf_time!` ----------
        // A counting build perturbs timing, so these are for *attribution between
        // regions within one run*, not for absolute latency: read the shares, then
        // confirm the winner with a counter-free A/B. `ns_quantum` NESTS the others
        // (it is the whole scheduler slice), so shares are of it, not of a sum.
        /// Nanos inside `spawn_impl` — process creation, registry insert, enqueue.
        ns_spawn,
        /// Nanos inside `mailbox::deliver` — target lookup, queue push, wake.
        ns_deliver,
        /// Nanos deep-copying a value INTO a `Message` (`to_message`).
        ns_msg_out,
        /// Nanos deep-copying a `Message` into the receiver's heap (`from_message`).
        ns_msg_in,
        /// Nanos inside `receive_match` — the selective-receive scan and match.
        ns_receive,
        /// Nanos inside `deregister` — process teardown (registry/links/monitors).
        ns_teardown,
        /// Calls to `compile_closure` — a cold bytecode compile of a closure body. Should
        /// be ~one per distinct arm for a whole run; one per PROCESS means the compiled
        /// form is not being shared across processes (ADR-175's gate).
        n_compile,
        /// Nanos inside `compile_closure`.
        ns_compile,
        /// Nanos resolving the receive matcher to its compiled arm (`hof_resolve`).
        ns_match_resolve,
        /// Nanos running the matcher on one candidate — NESTED inside `ns_receive`, and
        /// note it runs the matched clause's BODY too, so it is not pure matching.
        ns_match_run,
        /// Nanos inside one scheduler quantum (`run_one`) — NESTS the above.
        ns_quantum
    );
}

#[cfg(feature = "perf-stats")]
pub use imp::{C, reset};

/// Snapshot of all counters as `(name, value)` pairs, or `None` when the
/// `perf-stats` feature is off. Read by the `(%vm-stats)` builtin.
#[cfg(feature = "perf-stats")]
pub fn snapshot() -> Option<Vec<(&'static str, u64)>> {
    Some(imp::snapshot())
}

/// No-op stub: counters are compiled out without the `perf-stats` feature.
#[cfg(not(feature = "perf-stats"))]
pub fn snapshot() -> Option<Vec<(&'static str, u64)>> {
    None
}

/// Reset is a no-op without the feature.
#[cfg(not(feature = "perf-stats"))]
pub fn reset() {}

/// If `BROOD_PERF_STATS` is set (and not `0`), print the counter snapshot to
/// stderr — the whole-program profiling dump the binaries call after a run. With
/// the feature off it prints a one-line hint so the flag never silently no-ops.
pub fn dump_if_requested() {
    match std::env::var("BROOD_PERF_STATS") {
        Ok(v) if v != "0" && !v.is_empty() => {}
        _ => return,
    }
    match snapshot() {
        Some(counters) => {
            eprintln!("[vm-perf] work-attribution counters (process-global totals):");
            for (name, val) in counters {
                eprintln!("[vm-perf] {:>16}  {}", name, val);
            }
        }
        None => eprintln!(
            "[vm-perf] BROOD_PERF_STATS set, but this binary was built without \
             `--features perf-stats` — counters are compiled out (all zero)."
        ),
    }
}

/// Increment a [`perf`](self) counter — `perf_bump!(name)` by one, or
/// `perf_bump!(name, n)` by `n`. Expands to **nothing** without the `perf-stats`
/// feature, so it is free to sprinkle on the hot path. `name` is a field of
/// [`imp::Counters`].
#[cfg(feature = "perf-stats")]
#[macro_export]
macro_rules! perf_bump {
    ($field:ident) => {
        $crate::diagnostics::perf::C
            .$field
            .fetch_add(1, ::std::sync::atomic::Ordering::Relaxed)
    };
    ($field:ident, $n:expr) => {
        $crate::diagnostics::perf::C
            .$field
            .fetch_add($n as u64, ::std::sync::atomic::Ordering::Relaxed)
    };
}

/// Time a region into an `ns_*` [`perf`](self) counter: `perf_time!(ns_spawn, { … })`
/// evaluates the block and adds its elapsed nanoseconds. Expands to just the block
/// without the `perf-stats` feature, so a normal build pays nothing — and note the
/// clock call itself costs ~20 ns, which is why these attribute *shares between
/// regions* rather than absolute latency.
#[cfg(feature = "perf-stats")]
#[macro_export]
macro_rules! perf_time {
    ($field:ident, $body:block) => {{
        let __perf_t0 = ::std::time::Instant::now();
        let __perf_r = $body;
        $crate::diagnostics::perf::C.$field.fetch_add(
            __perf_t0.elapsed().as_nanos() as u64,
            ::std::sync::atomic::Ordering::Relaxed,
        );
        __perf_r
    }};
}

/// No-op form without the feature — the block runs, nothing is timed.
#[cfg(not(feature = "perf-stats"))]
#[macro_export]
macro_rules! perf_time {
    ($field:ident, $body:block) => {{ $body }};
}

/// No-op form without the feature (drops its arguments unevaluated — callers pass
/// only already-computed cheap values).
#[cfg(not(feature = "perf-stats"))]
#[macro_export]
macro_rules! perf_bump {
    ($field:ident) => {{}};
    ($field:ident, $n:expr) => {{}};
}
