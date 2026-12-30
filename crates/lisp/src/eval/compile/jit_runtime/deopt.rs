//! Leaving native code: frame shapes and their sizes, resuming the VM at a checkpoint
//! after a type deopt, and the feedback that latches an arm as `BAILED` when it thrashes
//! or suspends (`BROOD_DEOPT_TRACE`).

use super::*;

/// Tiering entry (ADR-101 1b): on an arm invocation whose frame is already set up at
/// `roots[base..]`, decide whether to run the JIT'd code. Counts the call; once the arm
/// crosses the hotness threshold it is handed to the [background compiler](JIT_COMPILER)
/// **once** (a `null → QUEUED` CAS elects the single thread that enqueues it) and runs on
/// the VM meanwhile. When the native pointer is later installed, subsequent calls run it.
/// Returns `Some(outcome)` if JIT'd code ran (`0` = Done with the result in `roots[base]`,
/// `1` = deopt — an operand wasn't an `Int`, `2` = preempt — the back-edge budget was
/// spent), or `None` to run the arm on the VM (not hot yet, compile in flight, or out of
/// the JIT's subset). **Never blocks on compilation** — that's the whole point.
///
/// **Hot-reload safety (the epoch guard).** A JIT'd arm inlines its arithmetic operators
/// as raw machine ops, so it must be invalidated if a `def` rebinds one. The arm carries
/// the [`global_epoch`](Heap::global_epoch) it was compiled at; a `def` bumps that epoch.
/// Before each native entry we compare the two — on a mismatch the arm is reset to
/// untried, so the next call re-validates its operators ([`chunk_ops_all_native`]) and
/// either recompiles (the rebind was of some *other* global) or bails (the operator
/// itself was redefined, so it stays on the VM forever, dispatching to the new
/// definition). The check is per *activation*, not per loop iteration: a JIT'd arm
/// evaluates no Brood, so no `def` can land mid-run, and the redefinition therefore takes
/// effect at the next arm entry — the standard safepoint granularity for a JIT.
/// Deopt feedback for a watched arm (`deopt_watch`, see the `CompiledArm` field
/// doc): count the **consecutive** type-deopt (each success resets the counter
/// at the call sites) and, once the arm has demonstrably thrashed — 16 deopts
/// in a row — mark it `BAILED` so it stays on the VM. A native attempt that
/// keeps deopting pays entry + deopt + a full VM re-run per call (nbody's
/// `advance-body`: ~100% deopt rate across 248k activations). An arm with only
/// occasional deopts never reaches 16 consecutive and keeps its native code.
/// `BAILED` is sticky for the arm's LIFETIME: `jit_tier` returns on it before the
/// epoch check, so a later `def` does not grant a fresh trial. A new trial comes
/// only with a new arm (the closure recompiled).
/// Could the frame of size `frame_nslots` at this call site belong to `arm`? A deopt may only
/// be resumed when it can: the inline cache might have re-resolved the site to a *different*
/// arm than the one whose native actually ran, and reading a foreign arm's `ckpt_slot` out of
/// this frame yields a garbage resume ip (or an out-of-bounds root read).
///
/// **Deliberately flag-free** (KI-26). The obvious spelling is `arm.frame_size_for_new_entry() ==
/// frame_nslots`, but `frame_size_for_new_entry()` re-reads `inline_installed` — the anti-pattern behind
/// two ADR-210 bugs — and the inline swap in [`jit_tier`] deliberately does *not* bump the
/// global epoch (a bump cascaded under `pfib`; see the comment at the swap) and invalidates
/// only the installing process's fast links. A `share_key` arm is shared across processes, so
/// a peer can hold a link whose recorded `frame_nslots` predates the swap while the flag now
/// reads true. The flag form then declines, and the caller's fallthrough re-runs the arm from
/// ip 0 — repeating whatever effect the native had already journaled.
///
/// Testing both of the arm's possible frame sizes is a strict superset of the flag form
/// (`frame_size_for_new_entry()` returns exactly one of them), so this only ever *admits* more resumes —
/// and resuming is the effect-preserving direction. Every admitted resume is still validated
/// by [`jit_ckpt_resume`], which requires a positive journal and reads only in-bounds slots.
/// A genuinely foreign arm still fails, which is the out-of-bounds protection this exists for.
#[cfg(feature = "jit")]
pub(crate) fn jit_frame_shape_matches(arm: &CompiledArm, frame_nslots: usize) -> bool {
    frame_nslots == arm.nslots || frame_nslots == arm.inline_nslots
}

/// Deopt-resume checkpoint (see `CompiledArm::ckpt_slot`): decode the live frame's
/// journal — `Some((resume_arm, resume_ip, operand_depth))` when a completed non-tail
/// call (or `table-put`) checkpointed this activation, meaning the VM must resume THERE
/// (the side effects before it already happened, exactly once). `None` ⇒ resume from ip 0,
/// which is then effect-free by construction (everything the boxed subset executes
/// besides calls and `table-put` is pure or idempotent).
///
/// **`resume_arm` is the arm whose chunk the journal's ip indexes**, which is not always
/// the arm that was called. A journal is written by whichever engine ran the frame, and
/// each engine has its own bytecode:
///
/// - small native → `arm` itself.
/// - **leaf-spliced** native → the derivation's [`resume`](ir::LeafInline::resume) arm,
///   which carries the spliced chunk and the matching frame layout. Resuming in `arm`
///   here would interpret a *different* chunk from the journalled ip — which is exactly
///   why the inlined engine could not journal at all before, and so could not keep a
///   residual non-tail call.
/// - **self-spliced** native → never journals (`u32::MAX` at lowering), so its frame's
///   slot still reads the entry reset's 0 and this returns `None`.
///
/// `frame_nslots` is **the size the caller built this frame to**, and every caller must pass
/// its own — that is what selects the layout (see [`jit_frame_layout`] for why the
/// `inline_installed` flag cannot be used instead) and what makes the slot read in bounds.
/// Call this at most once per deopt: the decision must be taken before anything resizes the
/// frame, because a second read would come from the resized one.
#[cfg(feature = "jit")]
pub(crate) fn jit_ckpt_resume(
    heap: &Heap,
    arm: &Arc<CompiledArm>,
    base: usize,
    frame_nslots: usize,
) -> Option<(Arc<CompiledArm>, usize, usize)> {
    let layout = jit_frame_layout(arm, frame_nslots);
    // The journal slot of the layout this frame was BUILT to — never the other one's.
    // A layout that writes no journal (`u32::MAX`) yields `None` here, which means
    // "resume from ip 0", and ip-0 re-run is effect-free by construction for exactly
    // the arms that decline to journal (`jit_ckpt_depth`'s `pure_self` exemption).
    //
    // Reading the *small* layout's `ckpt_slot` out of a leaf-spliced frame was a live
    // miscompile: leaf splicing removes the residual `Call`, which makes the derivation
    // `pure_self` and therefore unjournalled (`resume.ckpt_slot == u32::MAX`) even
    // though the small body — which still has the call — journals at a real slot. The
    // old spelling asked "is this frame leaf-spliced *and journalled*?", answered "no"
    // for that pair, and fell back to the small slot, whose meaning in the spliced
    // layout is undefined. In `(defn sum-down (n acc) (if (<= n 0) acc (sum-down (dec n)
    // (+ acc n))))` it held the live loop counter, so a preempt decoded `n` as a journal
    // word: resume ip `n >> 16`, operand depth `n & 0xFFFF`. `(sum-down 200000 0)`
    // returned 6251217600 instead of 20000100000 on the default build, and at 400000 it
    // surfaced as `type error: -: expected number, got nil` blaming `dec`.
    let slot = match layout {
        FrameLayout::LeafSpliced => arm.leaf.as_ref()?.resume.ckpt_slot,
        FrameLayout::Small => arm.ckpt_slot,
        FrameLayout::SelfSpliced => return None,
    };
    if slot == u32::MAX {
        return None;
    }
    let p = match heap.root_at(base + slot as usize) {
        Value::Int(p) if p > 0 => p,
        _ => return None,
    };
    // Continue in whichever layout wrote that journal.
    let resume = match layout {
        FrameLayout::LeafSpliced => arm.leaf.as_ref()?.resume.clone(),
        FrameLayout::Small => arm.clone(),
        FrameLayout::SelfSpliced => return None,
    };
    Some((resume, (p >> 16) as usize, (p & 0xFFFF) as usize))
}

/// Which of the arm's two frame layouts was the frame at `base` built to?
///
/// Selected by the size the caller built it to — **never** by reading `inline_installed`.
/// That flag is flipped by [`jit_tier`] itself, i.e. exactly between the frame being sized
/// and the deopt being handled, so on the activation where the inlined upgrade installs,
/// reading it afterwards claims the inlined layout for a frame built to the small one:
/// `base + <inlined ckpt slot>` then indexes past the root stack, which surfaced as an
/// out-of-bounds `root_at` inside a later GC walk (KI-26 / ADR-210).
#[cfg(feature = "jit")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FrameLayout {
    /// The original small body.
    Small,
    /// A leaf-callee-spliced derivation (ADR-210), whose slot range differs from the
    /// small one's.
    LeafSpliced,
    /// The self-inlined upgrade (two-stage tiering): spliced copies of the arm's own body
    /// in blocks above the first. It journals nothing — a deopt re-runs the small body from
    /// ip 0 — and the small layout's journal slot index lies inside one of its blocks, a
    /// live local there, so nothing may read that slot as a journal out of this frame.
    SelfSpliced,
}

#[cfg(feature = "jit")]
pub(super) fn jit_frame_layout(arm: &CompiledArm, frame_nslots: usize) -> FrameLayout {
    // A leaf derivation's frame is strictly larger than the small one (it splices extra
    // slots and then reserves blocks + journal), so the size tells them apart.
    if arm.inline_nslots > arm.nslots && frame_nslots == arm.inline_nslots {
        if arm.leaf.is_some() {
            FrameLayout::LeafSpliced
        } else {
            FrameLayout::SelfSpliced
        }
    } else {
        FrameLayout::Small
    }
}

/// Resume a deopted JIT frame at its checkpoint on the VM: push the journaled
/// operand stack (slots `[ckpt_slot+1 ..]`, GC-current) and drive the frame from
/// `rip` via `vm_run_bc`'s resume machinery (a synthetic single-frame
/// continuation — the frame at `roots[base..]` is intact per the deopt
/// contract, exactly the shape of a frame suspended at a `Call`).
#[cfg(feature = "jit")]
pub(crate) fn vm_resume_deopt(
    heap: &mut Heap,
    arm: Arc<CompiledArm>,
    base: usize,
    cenv: EnvId,
    rip: usize,
    depth: usize,
) -> LispResult {
    // Deopt is a cold path, so wrapping the shared arm in its process-local handle
    // (KI-40) here costs one allocation per deopt, not per call.
    let arm = ArmHandle::new(arm);
    let cb = base + arm.ckpt_slot as usize + 1;
    let operand_base = heap.roots_len();
    for k in 0..depth {
        let v = heap.root_at(cb + k);
        heap.push_root(v);
    }
    let env_base = heap.env_roots_len();
    let env_root = heap.root_env(cenv);
    let entry_arms = heap.live_arm_len();
    let arm_slot = if arm.has_runtime_handles {
        heap.live_arm_push(arm.clone())
    } else {
        usize::MAX
    };
    let s = Suspended {
        frames: Vec::new(),
        cur: BcFrame {
            arm: arm.clone(),
            ip: rip,
            base,
            env: env_root,
            env_base,
            arm_slot,
            ic_bases: heap.vm_arm_block(&arm),
            back_edges: 0,
            // Resumed mid-arm: the first `SelfCall` re-checks the binding.
            entry_epoch: u64::MAX,
        },
        entry_roots: base,
        entry_env: env_base,
        entry_arms,
        handler_floor: heap.vm_handlers.len() as u32,
        dyn_floor: heap.dynamics_len() as u32,
        deadline: None,
    };
    // Above the floor just recorded, so this driver's catch takes them (ADR-891).
    push_native_try_handlers(heap, &arm, base, rip, operand_base);
    let genv = heap.global();
    // Nested run: the caller's native frame continues with ITS block after this
    // returns, so restore the cursors like `vm_apply` does.
    let saved_bases = heap.ic_bases();
    let out = vm_run_bc(heap, arm, &[], genv, Some(Box::new(s)), false);
    heap.set_ic_bases(saved_bases);
    match out? {
        VmOutcome::Done(v) => Ok(v),
        // Native-nested receive-suspend: same discipline as `vm_apply`.
        VmOutcome::Suspended(s) => {
            let s = s.into_vm();
            let deadline = s.deadline;
            heap.truncate_roots(s.entry_roots);
            heap.truncate_env_roots(s.entry_env);
            heap.live_arm_truncate(s.entry_arms);
            Err(LispError::suspend(deadline))
        }
        VmOutcome::Preempted(_) | VmOutcome::Killed => {
            unreachable!("a nested deopt-resume run does no loop-top preempt/kill capture")
        }
    }
}

/// Latch `arm` off the native tier because it hosted a parked `receive`. A process
/// suspended at `receive` under a native frame cannot be state-captured — the mailbox's
/// capture path requires a clean all-VM stack ("only a clean top-level receive captures,
/// and can migrate") — so it dirty-blocks its whole OS worker thread instead (§7.4). An
/// arm that hosts a parking receive therefore belongs on the VM: latch it `BAILED` on the
/// FIRST occurrence (one park is proof of shape, unlike a type-deopt, which needs 16 to
/// separate thrash from noise). Arms are shared (ADR-215), so one latch heals every
/// process: the arm Rust entered last as it blocks ([`latch_blocking_host`]), and every arm of
/// a native→native chain, innermost first, as each activation exits
/// ([`blame_enclosing_gateway`]).
///
/// It is the safety net for what [`arm_hosts_receive`] cannot see before the lowering: a
/// computed head (`((get repo :exec) …)`), a callee not compiled yet. Without it such arms
/// cause liveness failures under load.
#[cfg(feature = "jit")]
pub(crate) fn jit_latch_suspend_host(heap: &Heap, arm: &CompiledArm) {
    if crate::diagnostics::debug_flags::jit_bail_trace() {
        let name = arm.dbg_label();
        eprintln!(
            "[jit-bail] arm={name} uid={} reason=suspend-latched",
            arm.uid
        );
    }
    arm.latch_bailed("suspend-latched");
    // And take back what it published: another copy of the same closure's arm, untried or
    // still queued, would adopt that native code from the shared cache and block its worker
    // the same way (KI-309). The code stays alive for a peer still running it. Then latch
    // the function, not just this copy: a copy that already adopted or compiled native
    // code — a recompile after a module load, a peer's own compile — would block the next
    // process's worker in turn (KI-313).
    if let Some(key) = arm.share_key(heap.code_relocations()) {
        heap.jit_shared_retract(key);
        heap.jit_suspend_latch_function(key);
    }
}

/// Latch the native arm a `receive` is about to block its worker under, before it blocks.
///
/// The exits latch too ([`jit_suspend_feedback`]), but an exit comes only once the message has:
/// until then every other process that called the function entered the same native code and
/// blocked a worker of its own (KI-496: 26 clients of a pool, where the up-front refusal could
/// not see the `receive` through a computed head). This names the activation Rust entered last;
/// one that encloses it latches at its exit, or here when it is next the last.
#[cfg(feature = "jit")]
#[cold]
pub(crate) fn latch_blocking_host(heap: &Heap) {
    use std::sync::atomic::Ordering::Acquire;
    if heap.native_host_code == 0 {
        return;
    }
    if let Some(arm) = jit_arm_for_code(heap.native_host_code as *const u8)
        && arm.jit_code.load(Acquire) != crate::jit::BAILED
    {
        jit_latch_suspend_host(heap, &arm);
    }
}

/// Hand a dirty block an activation just latched for to the native activation enclosing it
/// — the token the exiting gateway restored into `cur_native_gateway`, or 0 when there is
/// none — so that one latches too when it exits. Every native frame under the blocked
/// `receive` keeps the process uncapturable, and the latch only ever named the innermost: a
/// native walk calling a native reducer latched the reducer, and the walk, still native,
/// blocked its worker again on the next call before it latched in turn (found chasing
/// KI-313). Only an enclosing activation is still live, so a native that runs later is
/// never blamed.
#[cfg(feature = "jit")]
pub(crate) fn blame_enclosing_gateway(heap: &mut Heap) {
    heap.blocked_under_gateway = heap.cur_native_gateway;
}

/// Post-invoke suspend check for a native gateway that has its arm in hand: latch if the
/// mailbox recorded a dirty-block under THIS activation's token (see
/// [`Heap::blocked_under_gateway`] — an exact match, so a native that merely ran later in
/// the same quantum is never blamed), or — belt-and-braces — if a suspend signal crossed
/// this arm on the error channel as outcome 3 (no known flow does this today; the mailbox
/// blocks instead of raising when a native frame is above it).
#[cfg(feature = "jit")]
pub(super) fn jit_suspend_feedback(heap: &mut Heap, arm: &CompiledArm, outcome: i64, gw_seq: u64) {
    let blocked = heap.blocked_under_gateway == gw_seq && gw_seq != 0;
    if blocked {
        blame_enclosing_gateway(heap);
    }
    // A receive loop (ADR-410) parks through exactly that channel on purpose: the driver
    // captures its frame at ip 0 and the wake re-enters it natively, so it is not a host
    // to latch.
    if blocked
        || (outcome == crate::jit::outcome::ERROR
            && !arm.receive_at_head
            && heap
                .jit_pending_error
                .as_ref()
                .is_some_and(|e| e.is_suspend_signal()))
    {
        jit_latch_suspend_host(heap, arm);
    }
}

/// Entry-tag deopts an arm may take before it is re-lowered with the offending slot boxed.
/// Sixteen, like the thrash latch: an arm whose param is polymorphic once in a while keeps
/// its unboxed carry; one deopting per activation flips after sixteen and stops paying a
/// native entry + deopt + full VM re-run per call.
pub(crate) const ENTRY_DEOPT_RELOWER: u32 = 16;

/// Feedback for EVERY type-deopt, watched arm or not (`jit_deopt_feedback` below is the
/// watched arms' consecutive-count latch): count it, and if the reason was the entry tag
/// check of a register-carried param ([`DeoptReason::EntryParamTag`], payload = the slot),
/// record the slot as polymorphic and — once
/// `ENTRY_DEOPT_RELOWER` such deopts have accrued — reset the arm to untried so its next
/// tier-up re-profiles with that slot left on the frame (`profile_slot_tags`). The reset
/// is the one the operator-rebind and depth-cap paths already use: drop the installed
/// code, put the call count at the threshold so it re-tiers promptly, unpublish the
/// shared copy. A `SelfCall` loop is exactly the arm this exists for — it is never
/// deopt-watched, because a loop's deopt normally follows productive native iterations;
/// an entry deopt has had none.
///
/// Every native exit with a deopt passes through here exactly once, whichever path ran it
/// (the driver's frame, `dispatch`'s computed-head call, a fast link, a HOF callback), so
/// this is also where the system monitor hears of it — a per-path emit missed three of
/// the four.
pub(crate) fn jit_any_deopt_feedback(heap: &Heap, arm: &CompiledArm) {
    use std::sync::atomic::Ordering::Relaxed;
    let deopts = arm.jit_deopts_total.fetch_add(1, Relaxed) + 1;
    // Deopts are rare, so the armed() check runs only on this already-cold path.
    if crate::process::sysmon::armed()
        && let Some(pid) = crate::process::current_pid()
    {
        crate::process::sysmon::emit_deopt(pid, arm.dbg_name);
    }
    if deopts >= RESTART_LATCH && deopt_redoes_calls(heap, arm) {
        latch_thrashing_arm(heap, arm, deopts);
        return;
    }
    let slot = match DeoptReason::decode(heap.jit_deopt_reason()) {
        // An integer-path tag guard (payload = the OBSERVED tag, KI-49) that saw a float.
        (Some(DeoptReason::SlotIntGuard | DeoptReason::HandleIntGuard), tag)
            if tag == u32::from(crate::core::value::jit_layout::TAG_FLOAT) =>
        {
            float_deopt_feedback(heap, arm);
            return;
        }
        // A float-path guard that met an int it could not promote.
        (
            Some(
                DeoptReason::SlotFloatGuard
                | DeoptReason::HandleFloatGuard
                | DeoptReason::SlotNumberNotFloat
                | DeoptReason::FloatPairBothInt,
            ),
            _,
        ) => {
            arith_dispatch_feedback(heap, arm);
            return;
        }
        // The inline `count` met a receiver only Brood can count.
        (Some(DeoptReason::CountDeclined), _) => {
            count_calls_feedback(heap, arm);
            return;
        }
        // A global's kind, checked once at entry, is not the kind recorded for the arm.
        (
            Some(DeoptReason::HoistedScalarGlobalNotInt | DeoptReason::HoistedScalarGlobalNotFloat),
            _,
        ) => {
            untyped_globals_feedback(heap, arm);
            return;
        }
        // A register-carried param met another type: at entry, or passed by the loop's own
        // back edge (`SelfCallCarryTag`, KI-410) — either way the slot is polymorphic.
        (Some(DeoptReason::EntryParamTag | DeoptReason::SelfCallCarryTag), slot) => slot,
        _ => return,
    };
    if slot < 32 {
        arm.jit_poly_slots.fetch_or(1 << slot, Relaxed);
    }
    // Every sixteenth, not the sixteenth: an arm with TWO polymorphic params sampled on
    // ints re-lowers with the first boxed and then deopts on the second, and a one-shot
    // trigger would leave it there. Bounded by the arm's carried slots — each firing boxes
    // at least one more, and a boxed slot has no entry check to deopt on.
    let n = arm.jit_entry_deopts.fetch_add(1, Relaxed) + 1;
    if n.is_multiple_of(ENTRY_DEOPT_RELOWER) {
        if crate::diagnostics::debug_flags::jit_bail_trace() {
            eprintln!(
                "[jit-relower] arm={} reason=polymorphic-param slots={:#b}: {n} entry-tag deopts; re-tiering with those slots boxed",
                arm.dbg_label(),
                arm.jit_poly_slots.load(Relaxed)
            );
        }
        reset_arm_untried(heap, arm);
    }
}

/// Deopts a self-recursive arm with no journal may take on integers past `i64` before it is
/// latched off native code (KI-444). Counted over the arm's life, not in a row: the calls
/// between two such deopts complete, and each completion clears the consecutive count.
const RESTART_LATCH: u32 = 256;

/// Whether the deopt being reported threw away calls the activation had completed, over an
/// integer that left `i64`. A pure self-recursive arm keeps no journal, so it restarts at ip 0
/// and makes its recursive calls again, each of which does the same: the work doubles with
/// every level of the recursion that holds a bignum, and the VM's does not.
fn deopt_redoes_calls(heap: &Heap, arm: &CompiledArm) -> bool {
    let past_i64 = match DeoptReason::decode(heap.jit_deopt_reason()) {
        (Some(DeoptReason::IntArithmeticOverflow), _) => true,
        // A float is `float_deopt_feedback`'s, which re-tiers the arm for it.
        (Some(DeoptReason::SlotIntGuard | DeoptReason::HandleIntGuard), tag) => {
            tag != u32::from(crate::core::value::jit_layout::TAG_FLOAT)
        }
        _ => false,
    };
    past_i64
        && arm.ckpt_slot == u32::MAX
        && arm.chunk.as_ref().is_some_and(|chunk| {
            chunk
                .code
                .iter()
                .any(|inst| matches!(inst, Inst::Call { tail: false, .. }))
        })
}

/// Integer-guard deopts on a `Float` an arm may take before it is re-lowered in float
/// context. Fewer than the thrash latch's sixteen, so the re-tier lands first: four
/// activations that each computed on a float is not a one-off.
const FLOAT_DEOPT_RELOWER: u32 = 4;

/// An integer-path arithmetic guard saw a `Float`: the arm does float arithmetic on values
/// its param profile could not type (they arrive through `nth`/`get`, not as params — a
/// vector library's `(dot a b)`). After `FLOAT_DEOPT_RELOWER` of these, flag the arm
/// float-context and reset it to untried, so its next tier-up routes `Handle` arithmetic
/// through the float path (`has_float_slot`) — the same optimism a profiled `Float` param
/// buys, kept sound by the same `as_f64` guards. Once per arm: a flagged arm that still
/// deopts on a float is genuinely polymorphic, and `arith_dispatch_feedback` takes it.
fn float_deopt_feedback(heap: &Heap, arm: &CompiledArm) {
    use std::sync::atomic::Ordering::Relaxed;
    if arm.jit_float_context.load(Relaxed) {
        // Already float-context and the integer path still meets floats: polymorphic.
        arith_dispatch_feedback(heap, arm);
        return;
    }
    let n = arm.jit_float_deopts.fetch_add(1, Relaxed) + 1;
    if n == FLOAT_DEOPT_RELOWER {
        arm.jit_float_context.store(true, Relaxed);
        if crate::diagnostics::debug_flags::jit_bail_trace() {
            eprintln!(
                "[jit-relower] arm={} reason=float-through-erased-reads: {n} integer-guard deopts on a Float; re-tiering in float context",
                arm.dbg_label()
            );
        }
        reset_arm_untried(heap, arm);
    }
}

/// A hoisted global held another kind of number at entry than the one recorded when the arm
/// was first lowered. The record is made once, so the guess cannot be corrected: flag the arm
/// and reset it to untried, and its next lowering checks no global's kind at entry. On the
/// first such deopt, not the fourth: a global is rebound by a `def`, which is not noise.
fn untyped_globals_feedback(heap: &Heap, arm: &CompiledArm) {
    use std::sync::atomic::Ordering::Relaxed;
    if arm.jit_untyped_globals.swap(true, Relaxed) {
        return;
    }
    if crate::diagnostics::debug_flags::jit_bail_trace() {
        eprintln!(
            "[jit-relower] arm={} reason=global-changed-kind: a global read at entry is no longer the int or float it was; re-tiering with no kind assumed",
            arm.dbg_label()
        );
    }
    reset_arm_untried(heap, arm);
}

/// Polymorphic-arithmetic deopts an arm may take before it is re-lowered with its guessed
/// arithmetic dispatched by tag. Four, like the float context, so the re-tier lands before
/// the thrash latch's sixteen.
const ARITH_DISPATCH_RELOWER: u32 = 4;

/// A guess about an arithmetic operand's type failed the other way from the one the float
/// context fixes: the float path met an `Int` it could not promote (reasons 24/25/46/56 — an
/// int where the profile or the float context guessed a float), or the integer path met a
/// `Float` in an arm the float context has already re-tiered. Either way the operand is
/// sometimes an int and sometimes a float, so no static guess holds: after
/// `ARITH_DISPATCH_RELOWER` of these, flag the arm `jit_arith_dispatch` and reset it to
/// untried, so its next lowering dispatches that arithmetic by tag (`arith_dispatch`,
/// `cmp_dispatch`). Once per arm: dispatched arithmetic deopts only on a non-number.
///
/// Without it, `(defn magnitude (n) (if (< n 0) (- n) n))` with one int caller among float
/// callers lost its native code for every caller — sixteen deopts and the latch — and a
/// self-tail loop of that shape, never deopt-watched, deopted on every activation.
fn arith_dispatch_feedback(heap: &Heap, arm: &CompiledArm) {
    use std::sync::atomic::Ordering::Relaxed;
    if arm.jit_arith_dispatch.load(Relaxed) {
        return;
    }
    let n = arm.jit_arith_deopts.fetch_add(1, Relaxed) + 1;
    if n == ARITH_DISPATCH_RELOWER {
        arm.jit_arith_dispatch.store(true, Relaxed);
        if crate::diagnostics::debug_flags::jit_bail_trace() {
            eprintln!(
                "[jit-relower] arm={} reason=polymorphic-arithmetic: {n} deopts on an int where a float was guessed, or a float where an int was; re-tiering with that arithmetic dispatched by tag",
                arm.dbg_label()
            );
        }
        reset_arm_untried(heap, arm);
    }
}

/// `count-declined` deopts an arm may take before it is re-lowered with `count` a call. Four,
/// like the arithmetic re-tiers, so it lands before the thrash latch's sixteen.
const COUNT_CALLS_RELOWER: u32 = 4;

/// The inline `count` declined a receiver whose count only Brood can give (a record's
/// `Counted`/`Seqable`, a lazy view's realisation): native code cannot run Brood at a primitive,
/// so each decline deopted, and an arm counting such values every call latched off native code
/// (`deopt-thrash-latched:count-declined`). After `COUNT_CALLS_RELOWER` of these, flag the arm
/// and reset it, so its next lowering CALLS the real `count` there — a safepoint like any call,
/// where the inline answers nothing. Once per arm.
fn count_calls_feedback(heap: &Heap, arm: &CompiledArm) {
    use std::sync::atomic::Ordering::Relaxed;
    if arm.jit_count_calls.load(Relaxed) {
        return;
    }
    let n = arm.jit_count_deopts.fetch_add(1, Relaxed) + 1;
    if n == COUNT_CALLS_RELOWER {
        arm.jit_count_calls.store(true, Relaxed);
        if crate::diagnostics::debug_flags::jit_bail_trace() {
            eprintln!(
                "[jit-relower] arm={} reason=count-declined: {n} receivers only Brood can count; re-tiering with `count` a call",
                arm.dbg_label()
            );
        }
        reset_arm_untried(heap, arm);
    }
}

/// Drop an arm's installed code and put it back at the tier threshold so its next call
/// re-profiles and re-lowers — the reset the operator-rebind and depth-cap paths use.
fn reset_arm_untried(heap: &Heap, arm: &CompiledArm) {
    // The published copy IS the code being replaced: retract it, or the reset arm simply
    // adopts it back at its next call. Both caches — the inlined copy
    // too, or a peer re-adopts the very upgrade whose deopts asked for this re-tier.
    if let Some(key) = arm.share_key(heap.code_relocations()) {
        heap.jit_shared_retract(key);
    }
    // (read before the reset nulls them: the links to drop are the links to THIS code)
    let codes = arm_codes(arm);
    reset_native_state(arm);
    // This process's native→native links to the arm still hold the old pointer and never
    // consult `jit_code` (the inline swap's situation exactly): drop them, so the callers
    // re-probe. A peer's links are its own to drop — see the swap's soundness note in
    // `jit_tier`; the old code is valid, only slower.
    unlink_arm(heap, arm, codes);
}

/// Put an arm's native state back to "untried, already proven hot": the ONE reset, shared
/// by the epoch invalidation in `jit_tier` and the deopt-feedback re-lowering above.
///
/// It must clear the inlined upgrade's state as well as `jit_code` (KI-189). Leaving
/// `inline_installed` set sizes the next frame to `inline_nslots` while the recompiled SMALL
/// native runs in it, journalling to the small layout's `ckpt_slot`; a deopt then reads the
/// frame size as the leaf-spliced layout, finds no journal in the leaf slot, and re-runs the
/// arm from ip 0 — repeating every effect before the deopt (`tests/jit_effect_once_test.blsp`
/// case 8). `jit_code` goes first, so a reader that still sees the inlined flags sees a
/// null pointer and interprets.
///
/// A latched arm is left as it is. `BAILED` is final — the suspend-host latch takes an arm
/// off native code on its first dirty park, the thrash latch after sixteen deopts — and a
/// reset is for native code being replaced, which a latched arm no longer has. Without
/// this, a re-lowering that came due in the same exit as a suspend-host latch (the deopt
/// feedback runs after it, in `native_feedback_slow`) put the arm back to untried, and it
/// re-tiered onto the native code the latch had just taken it off (KI-309).
pub(crate) fn reset_native_state(arm: &CompiledArm) {
    use std::sync::atomic::Ordering::{Acquire, Relaxed, Release, SeqCst};
    if arm.jit_code.load(Acquire) == crate::jit::BAILED {
        return;
    }
    // First, so a lowering in flight that re-checks it after its own store sees the reset
    // (the compiler thread's `install`).
    arm.native_resets.fetch_add(1, SeqCst);
    // Null whatever is there — unless it is a latch that landed after the check above.
    if !arm.clear_code_unless_latched() {
        return;
    }
    // Unsettle: the re-tier may adopt this very pointer back from the shared cache, and the
    // upgrade state below is being reset for it.
    arm.settled_code.store(std::ptr::null_mut(), Relaxed);
    arm.restart_hotness(); // re-tier promptly (already proven hot)
    arm.jit_deopts.store(0, Relaxed); // a fresh deopt-feedback trial for the recompile
    arm.shared_published.store(false, Relaxed); // recompiled code must re-publish
    arm.inline_installed.store(false, Release); // re-decide the inline swap
    arm.inline_queued.store(false, Relaxed); // re-enqueue the inlined upgrade if still hot
    // Drop the stale inlined native too: it was lowered for the state being reset (an old
    // epoch's operators, or the profile the deopts disproved), so it must not be re-swapped
    // as-is — nulling forces a clean re-fetch from the shared inline cache (epoch-checked)
    // or a recompile.
    arm.inline_code.store(std::ptr::null_mut(), Release);
}

/// The tier-time param profile of the live frame at `base`: each slot's tag, with a slot
/// `jit_any_deopt_feedback` found polymorphic reported as `Nil` — a tag the lowering never
/// specialises on — so it stays boxed on the frame. So is an integer past `i64`: its `Tag` is
/// `Int`, as the type system sees it, and the register an `Int` param is carried in refuses it at
/// every entry.
pub(crate) fn profile_slot_tags(heap: &Heap, arm: &CompiledArm, base: usize) -> Vec<u8> {
    let poly = arm
        .jit_poly_slots
        .load(std::sync::atomic::Ordering::Relaxed);
    (0..arm.nslots)
        .map(|i| {
            let value = heap.root_at(base + i);
            if (i < 32 && poly & (1 << i) != 0) || matches!(value, Value::BigInt(_)) {
                crate::core::value::Tag::Nil as u8
            } else {
                crate::core::value::tag(value) as u8
            }
        })
        .collect()
}

/// The deopt feedback for one native exit that deopted, given the code that RAN (`ran`, null
/// when the exit does not know it): the counting feedback (`jit_any_deopt_feedback`, and the
/// watched arms' thrash latch, `jit_deopt_feedback`) only when `ran` is the arm's code now.
///
/// A deopt from code the arm no longer runs says nothing of the code it runs now. A reset
/// (`reset_arm_untried`: a re-lowering in float context, by tag, with a slot boxed) drops only
/// the resetting process's links to the old code; a PEER keeps entering it through its own
/// links, deopting each call on the very guard the re-lowering removed, and those deopts were
/// counted against the new code's fresh trial: sixteen of them latched the arm onto the VM for
/// good. With several processes on one arm — a scene of several women, each in processes of
/// her own — core float maths (`mat4-from-trs`, `quat-normalize`) latched within seconds, and a
/// crowd ran most of its code on the VM (womanblend, 2026-12-13: four women, `exec_chunk` +
/// `vm_run_bc` 11.5% of samples against 3.5% for one, the latches all
/// `slot-int-guard(tag=Float)` after a float re-lowering). A stale deopt is still counted in
/// `jit_deopts_total` and told to the system monitor, and the links THIS process holds to the
/// old code are dropped, so its next call re-probes and finds the new code.
pub(crate) fn deopt_feedback_for(heap: &Heap, arm: &CompiledArm, ran: *const u8) {
    use std::sync::atomic::Ordering::Relaxed;
    // A loop that left to have its upgrade swapped in (`brood_rt_upgrade_ready`) says
    // nothing about its code's guards: counted, a long loop's one exit would be a deopt
    // toward the thrash latch.
    if DeoptReason::decode(heap.jit_deopt_reason()).0 == Some(DeoptReason::BackEdgeUpgradeReady) {
        return;
    }
    let current = arm_codes(arm);
    let ran = ran as u64;
    if ran != 0 && !current.contains(&ran) {
        arm.jit_deopts_total.fetch_add(1, Relaxed);
        if crate::process::sysmon::armed()
            && let Some(pid) = crate::process::current_pid()
        {
            crate::process::sysmon::emit_deopt(pid, arm.dbg_name);
        }
        heap.invalidate_fast_links_to_code([ran, 0]);
        return;
    }
    jit_any_deopt_feedback(heap, arm);
    if arm.deopt_watch {
        jit_deopt_feedback(heap, arm);
    }
}

pub(crate) fn jit_deopt_feedback(heap: &Heap, arm: &CompiledArm) {
    use std::sync::atomic::Ordering::Relaxed;
    const DEOPT_BAIL_CONSECUTIVE: u32 = 16;
    let d = arm.jit_deopts.fetch_add(1, Relaxed) + 1;
    if d >= DEOPT_BAIL_CONSECUTIVE {
        latch_thrashing_arm(heap, arm, d);
    }
}

/// Deopt thrash: the arm went native and kept falling out, `deopts` times, and stays on the VM
/// from here.
fn latch_thrashing_arm(heap: &Heap, arm: &CompiledArm, deopts: u32) {
    // Traced because the *consequence* (permanently interpreted code) is far
    // more visible than the cause, and `BROOD_DEOPT_TRACE` needs `perf-stats` while this
    // does not.
    if crate::diagnostics::debug_flags::jit_bail_trace() {
        let name = arm.dbg_label();
        eprintln!(
            "[jit-bail] arm={name} reason=deopt-thrash-latched nslots={} deopts={deopts} \
             last-deopt={} inline_installed={} ops=[{}]",
            arm.nslots,
            DeoptReason::describe(heap.jit_deopt_reason()),
            arm.inline_installed
                .load(std::sync::atomic::Ordering::Acquire),
            arm.dbg_opcodes()
        );
    }
    let codes = arm_codes(arm);
    arm.latch_bailed(&format!(
        "deopt-thrash-latched:{}",
        DeoptReason::describe(heap.jit_deopt_reason())
    ));
    // The callers' fast-link mirror never re-reads `jit_code` (see
    // `vm_fast_link_clear_site`), so a JIT'd caller holding a link would keep
    // entering the latched native — and deopting — on every call. Clear them, as the
    // untried reset does; the callers re-probe and find BAILED.
    unlink_arm(heap, arm, codes);
}

/// Whether `arm`, running `code`, has tier work left that only an entry through
/// [`super::jit_tier_in_frame`] does: an inlined or re-lowered upgrade not queued yet (or no
/// slow entry at all since the arm last tiered, so it never settled), or an upgrade compiled
/// and waiting to be swapped in. While an upgrade compiles the answer is `false`: nothing is
/// left for an entry to do until it lands.
///
/// A native-to-native link — the IR's `FastLink` mirror,
/// `jit_dispatch_call`'s native path, a higher-order callback's native entry — enters the
/// code without that entry, so linking such an arm leaves its upgrade undone for as long as
/// every call it gets comes from native code: a callee re-tiered after a reset and then
/// reached only through its callers' links never queued its inlined body at all, and one
/// whose upgrade landed after it was linked never swapped it in (rr, 2026-11-10). Every
/// linker asks this first and sends the call through the driver instead, which does the
/// work and settles the arm; [`INLINE_LANDED`] clears the links a landing finds in place.
#[cfg(feature = "jit")]
#[inline]
pub(crate) fn needs_tier_entry(arm: &CompiledArm, code: *mut u8) -> bool {
    use std::sync::atomic::Ordering::{Acquire, Relaxed};
    if code == arm.settled_code.load(Relaxed) {
        return false;
    }
    if !arm.inline_queued.load(Relaxed) {
        return true;
    }
    let ic = arm.inline_code.load(Acquire);
    !ic.is_null() && ic != crate::jit::BAILED && ic != crate::jit::QUEUED
}

/// Bumped each time an upgrade lands in some arm's `inline_code` (the compiler thread's
/// install, or an adopt from the shared inline cache). A process whose
/// `Heap::inline_landed_seen` is behind it clears the fast links to arms that now
/// [need a tier entry](needs_tier_entry) on its next driver entry
/// (`Heap::unlink_arms_needing_tier_entry`), so a callee that callers linked while its upgrade
/// compiled gets the entry that swaps it in.
#[cfg(feature = "jit")]
pub(crate) static INLINE_LANDED: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// The frame size the code pointer `code` runs against — the **non-racy** counterpart of
/// [`CompiledArm::frame_size_for_new_entry`]. It keys on the pointer the caller is about to
/// call rather than re-reading `inline_installed`, so the size and the code cannot disagree.
///
/// Prefer this wherever the code pointer is already in hand: `frame_size_for_new_entry()`
/// answers "what does the *currently installed* version want", which is a different question
/// from "what does *this* pointer want" the moment a peer process swaps the inlined upgrade
/// in (`CompiledArm` is shared across a runtime's processes since ADR-215).
#[cfg(feature = "jit")]
pub(crate) fn frame_size_for_code(arm: &CompiledArm, code: *mut u8) -> usize {
    let ic = arm.inline_code.load(std::sync::atomic::Ordering::Acquire);
    if !ic.is_null() && ic == code {
        arm.inline_nslots
    } else {
        arm.nslots
    }
}

/// The native code `arm` holds now: its own and its inlined upgrade's, as the addresses a
/// [fast link](crate::core::heap::FastLink) to either would carry.
fn arm_codes(arm: &CompiledArm) -> [u64; 2] {
    use std::sync::atomic::Ordering::Acquire;
    [
        arm.jit_code.load(Acquire) as u64,
        arm.inline_code.load(Acquire) as u64,
    ]
}

/// Drop this process's native-to-native links to `arm`, whose code was `codes` until it was
/// reset or latched: by the name the arm was defined under, and by the code itself.
///
/// The name alone missed every caller that reaches the function by ANOTHER name — a link
/// records the symbol its call site spells, and a module-qualified alias or an imported bare
/// name is not the symbol the definition carries (`b3d-math/mat4-multiply` at the call,
/// `b3d/b3d-math/mat4-multiply` on the arm). Such a caller kept entering the code that had
/// just been taken away: a re-tier's fresh trial counted the OLD code's deopts and latched
/// before the new code was in, and after the latch every call still entered the latched
/// native, deopted, and re-ran on the VM (5.5 µs a call where the function takes 0.3).
fn unlink_arm(heap: &Heap, arm: &CompiledArm, codes: [u64; 2]) {
    if let Some(sym) = arm.dbg_name {
        heap.invalidate_fast_links_for(sym);
    }
    heap.invalidate_fast_links_to_code(codes);
}
