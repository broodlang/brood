//! The suspend-host latch: a JIT-native arm that encloses a PARKING `receive` must latch
//! itself off the native tier.
//!
//! Why: a process suspended at `receive` under a native frame cannot be state-captured —
//! the mailbox's capture path needs a clean all-VM stack — so it dirty-blocks its whole
//! OS worker thread (§7.4) and can never migrate. The `%receive` fence keeps a chunk that
//! calls `%receive` DIRECTLY out of the JIT subset, but an arm whose receive sits one call
//! down (`(fn (x) (+ x (inner)))` where `inner` receives) is in the subset and — as a
//! closure arm — exempt from the profitability gate, so it lowers. That shape is every
//! worker whose helper blocks: found during the §7.1 step 2 experiment, where
//! `live_migration`'s 12-way load harness measured 28/36 liveness failures without the
//! latch and 0/36 with; the latch stays because the closure-exempt class lowers today.
//!
//! The observable is [`process::dirty_receive_block_count`]: a park under a native frame
//! increments it; a captured park does not. Phase 1 drives rounds until one dirty block
//! is seen (proof the arm ran native and the flag path fired); phase 2 asserts the count
//! then stays (near-)flat — the latch put the arm back on the VM, so later parks capture.
//!
//! `host` calls `inner` through a computed head, `((get parts :inner))`: a named callee that
//! receives gets its caller refused before the lowering (`arm_hosts_receive`), and until
//! 2026-12-31 these tests used one, lowered nothing and passed. A run that sees no dirty block
//! fails now, unless native code is off.

use brood::eval::compile::{Tier, tier_ceiling};
use brood::{Interp, process};

/// True when this run can never observe a dirty block, so the phase-1 hunt is pointless.
///
/// A dirty block is a park under a NATIVE frame; with the ceiling below [`Tier::Native`]
/// (`BROOD_TIER=0|1`) no arm ever lowers, so phase 1's forty rounds — a 150 ms sleep plus a
/// 50 000-iteration re-heat each — can only walk to the vacuous exit the long way, which on
/// the tree-walker is the whole 120 s nextest budget. Asks the runtime (`tier_ceiling`)
/// rather than the environment.
fn ceiling_below_native() -> bool {
    if !cfg!(feature = "jit") {
        eprintln!("jit_suspend_latch: built without native code; vacuous");
        return true;
    }
    if tier_ceiling() < Tier::Native {
        eprintln!(
            "jit_suspend_latch: tier ceiling is {:?} — nothing can lower; vacuous",
            tier_ceiling()
        );
        return true;
    }
    false
}

#[test]
fn an_arm_hosting_a_parked_receive_latches_and_later_parks_capture() {
    if ceiling_below_native() {
        return;
    }
    let mut interp = Interp::new();
    let setup = r#"
        (def root (self))
        ;; `inner` receives (its own chunk is fenced off the JIT); `host` reaches it through a
        ;; computed head, which no refusal can follow, so it tiers native.
        ;; NOT a `reduce`/HOF shape: a Rust builtin HOF nests a `vm_apply` driver under
        ;; which a receive can never capture (it dirty-blocks with NO gateway, token 0),
        ;; so that shape would keep the count climbing with the latch working perfectly.
        (defn inner () (receive (v v)))
        (def parts {:inner inner})
        (defn host (x) (+ x ((get parts :inner))))
        (defn hot (i acc) (if (= i 0) acc (hot (- i 1) (+ acc (host 0)))))
        (defn feed (k) (when (> k 0) (do (send (self) 1) (feed (- k 1)))))
        ;; One round: a worker parks inside host's receive (the sleep gives it time to
        ;; reach the park), then is woken. 42 iff the park/resume round-tripped.
        (defn round ()
          (let (w (spawn (send root [:r (host 41)])))
            (do (proc/sleep 150)
                (send w 1)
                (receive ([:r n] n) (after 30000 :timeout)))))
    "#;
    interp.eval_str(setup).expect("setup errored");
    // Tier `host` hot with pre-filled messages, so its receives never park here.
    interp.eval_str("(feed 200000)").expect("feed errored");
    let v = interp.eval_str("(hot 200000 0)").expect("hot errored");
    assert_eq!(interp.print(v), "200000");

    // Phase 1: rounds until one park dirty-blocks — i.e. until the step is native and a
    // worker parks under it. Tiering is backgrounded, so keep the arm hot between tries.
    let mut saw_dirty = false;
    let dirty = process::dirty_receive_block_count();
    for _ in 0..40 {
        let v = interp.eval_str("(round)").expect("round errored");
        assert_eq!(interp.print(v), "42", "a parked worker resumed wrongly");
        if process::dirty_receive_block_count() > dirty {
            saw_dirty = true;
            break;
        }
        interp
            .eval_str("(do (feed 50000) (hot 50000 0))")
            .expect("re-heat errored");
    }
    assert!(
        saw_dirty,
        "no park blocked under `host`, so it never ran native and this proves nothing"
    );
    // Settling: a park under a native→native chain latches ONE arm per occurrence — the
    // innermost-alive gateway's — and converges over successive parks (the spawn thunk
    // and `host` each take a round). Drive the convergence out of the asserted window so
    // phase 2 measures the steady state, not the walk to it.
    for _ in 0..6 {
        let v = interp.eval_str("(round)").expect("settling round errored");
        assert_eq!(interp.print(v), "42", "a parked worker resumed wrongly");
    }
    // Phase 2: the dirty blocks latched every hosting arm onto the VM, so later parks
    // capture. A small tolerance absorbs the self-limiting races (an in-flight background
    // compile or inline upgrade landing over the latch is re-latched by the next park).
    let before = process::dirty_receive_block_count();
    for _ in 0..12 {
        let v = interp.eval_str("(round)").expect("round errored");
        assert_eq!(interp.print(v), "42", "a parked worker resumed wrongly");
    }
    let extra = process::dirty_receive_block_count() - before;
    assert!(
        extra <= 3,
        "the suspend latch is not holding: {extra} of 12 post-latch parks still \
         dirty-blocked their worker (a native frame kept enclosing the receive)"
    );
}

/// The same in ONE long-lived process, the gen-server shape the latch exists for. A fresh
/// process reads `jit_code` at its first dispatch and sees `BAILED`; this one has called the
/// arm natively many times before the first park.
///
/// It does not cover `vm_fast_link_clear_site` in the latch path: without that line it passes
/// (2026-12-31). Only a native caller holds a link, and one that encloses a blocked `receive`
/// is latched as well (`blame_enclosing_gateway`), its links with it.
#[test]
fn a_long_lived_process_stops_blocking_after_the_latch() {
    if ceiling_below_native() {
        return;
    }
    let mut interp = Interp::new();
    let setup = r#"
        (def root (self))
        (defn inner () (receive (v v)))
        (def parts {:inner inner})
        (defn host (x) (+ x ((get parts :inner))))
        (defn hot (i acc) (if (= i 0) acc (hot (- i 1) (+ acc (host 0)))))
        (defn feed (k) (when (> k 0) (do (send (self) 1) (feed (- k 1)))))
        ;; ONE worker serves every round.
        (defn wloop ()
          (receive
            ([:heat k] (do (feed k) (hot k 0) (send root [:heated]) (wloop)))
            ([:go]     (do (send root [:r (host 41)]) (wloop)))
            ([:stop]   :done)))
        (def w (spawn (wloop)))
        (defn round ()
          (do (send w [:go])
              (proc/sleep 150)
              (send w 1)
              (receive ([:r n] n) (after 30000 :timeout))))
    "#;
    interp.eval_str(setup).expect("setup errored");
    // Tier `host` inside the worker itself, with its receives pre-fed so none park.
    interp
        .eval_str("(send w [:heat 200000])")
        .expect("heat send errored");
    let v = interp
        .eval_str("(receive ([:heated] :ok) (after 60000 :timeout))")
        .expect("heat wait errored");
    assert_eq!(interp.print(v), ":ok", "worker never finished heating");

    // Phase 1: rounds until one park dirty-blocks (host native, worker parked under it).
    let mut saw_dirty = false;
    let dirty = process::dirty_receive_block_count();
    for _ in 0..40 {
        let v = interp.eval_str("(round)").expect("round errored");
        assert_eq!(interp.print(v), "42", "the parked worker resumed wrongly");
        if process::dirty_receive_block_count() > dirty {
            saw_dirty = true;
            break;
        }
        interp
            .eval_str("(send w [:heat 50000])")
            .expect("re-heat send errored");
        interp
            .eval_str("(receive ([:heated] :ok) (after 60000 :timeout))")
            .expect("re-heat wait errored");
    }
    assert!(
        saw_dirty,
        "no park blocked under `host`, so it never ran native and this proves nothing"
    );
    // Settling: the latch converges one arm per park; give the chain a few rounds.
    for _ in 0..6 {
        let v = interp.eval_str("(round)").expect("settling round errored");
        assert_eq!(interp.print(v), "42", "the parked worker resumed wrongly");
    }
    // Phase 2: the SAME worker's later parks must capture: nothing re-enters the latched native.
    let before = process::dirty_receive_block_count();
    for _ in 0..12 {
        let v = interp.eval_str("(round)").expect("round errored");
        assert_eq!(interp.print(v), "42", "the parked worker resumed wrongly");
    }
    let extra = process::dirty_receive_block_count() - before;
    interp.eval_str("(send w [:stop])").ok();
    assert!(
        extra <= 3,
        "{extra} dirty blocks in 12 post-latch parks of one long-lived process: it still \
         runs the latched arm natively"
    );
}
