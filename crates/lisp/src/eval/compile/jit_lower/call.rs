//! Call arm bodies for `jit_lower_arm_inner`'s emit loop — the general `Call`
//! (tail / non-tail, with the in-IR epoch-guarded fast link) and the direct
//! `SelfCall` (self-tail loop back-edge). Extracted from the emit loop as part of the
//! `jit_lower_arm_inner` decomposition; jit-only. `Call` returns a [`Flow`] (tail →
//! `Break` the caller's inner loop, non-tail → `Fall` through); `SelfCall` is always a
//! terminator, so the caller `break`s after it. `None` bails the whole arm to the VM.
#![cfg(feature = "jit")]
use super::Op;
use super::OrBail;
use super::emit::{
    DeoptReason, Frame, Funcs, TICK_BATCH, box_scalar, deopt_code, deopt_code_with_constant,
    handle_from_out_slot, read_out_slot, read_words, store_int, store_op,
};
use crate::core::value::Symbol;
use crate::core::value::jit_layout::{PAYLOAD_OFFSET, TAG_BOOL, TAG_FLOAT, TAG_INT};
use cranelift_codegen::ir::BlockArg;
use cranelift_codegen::ir::{
    Block, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, Value, condcodes::IntCC, types,
};
use cranelift_frontend::{FunctionBuilder, Variable};

/// The size of a `Value` in bytes — the frame-slot stride in `roots`.
const STRIDE: i64 = std::mem::size_of::<crate::core::value::Value>() as i64;

/// How the `Call` arm ends: a tail call is a block terminator (the caller must `break`
/// its inner loop); a non-tail call falls through to the next instruction.
pub(super) enum Flow {
    Fall,
    Break,
}

/// §7.5: emit the Brood fast-frame **hit path inline** — the call ceremony
/// `jit_run_fast_link` performs in Rust (field save/restore, frame window, the indirect
/// call) becomes direct CLIF loads/stores, deleting the `brood_rt_fast_frame` →
/// `jit_dispatch_fast_frame` → `jit_run_fast_link` frames from the steady state.
///
/// Emitted only in the **hot re-lowering stage** (`hot = true`): the SAME small body is
/// recompiled with this blob on the deferred queue once the arm's small native is installed
/// and it activates again — so short runs never pay the fatter compile, and long-running
/// arms get the win; the deferred inlined-upgrade bodies carry it too. Emitting it in every
/// first compile costs a large per-run compile constant, which is why it is not done.
/// `BROOD_NO_XCALL=1` disables all of it. Also excluded wherever the callback path carries
/// diagnostics the inline path does not replicate (debug builds' staged-arg validation,
/// `BROOD_JIT_VERIFY`/`_FN`'s scans, `perf-stats`' counters).
pub(super) fn xcall_emit(hot: bool) -> bool {
    hot && crate::diagnostics::debug_flags::inline_fast_frame()
        && !cfg!(debug_assertions)
        && !cfg!(feature = "perf-stats")
        && !crate::eval::compile::inline::jit_verify_active()
}

/// `Inst::Call` — a general combination. Spills any live `Handle` below the call's
/// operands into reserved frame slots (GC-visible across the callee's safepoint), stages
/// the operands into a per-site stack slot + `roots`, then either returns via the
/// `tailcall` exit (tail) or dispatches inline through the epoch-guarded fast link with a
/// slow-dispatch fallback (non-tail). Returns `None` to bail the arm.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_call(
    b: &mut FunctionBuilder,
    stack: &mut Vec<Op>,
    spill_next: &mut usize,
    argc: usize,
    tail: bool,
    site: u32,
    head: Option<Symbol>,
    // The local a computed head reads, when it is one (`CompiledArm::local_call_heads`): the
    // name `cannot call non-function` gives the call. Cold — read only on that error.
    local_head: Option<Symbol>,
    // The global-read slot a tail call by name resolves its head through
    // (`CompiledArm::tail_head_gsite`); unused otherwise.
    head_gsite: u32,
    spill_base: usize,
    // How many call-result spill slots lie at `spill_base`: the reserve less the
    // block-argument window above them, which a call spill must never reach.
    call_spill_capacity: usize,
    epoch_ptr: Option<Value>,
    tailcall: Block,
    // This call's ip, when the activation may be rebuilt mid-call: a non-tail call's error
    // path then records the frame as paused at this call (ADR-401) before leaving.
    journal: Option<usize>,
    frame: Frame,
    funcs: Funcs,
) -> Option<Flow> {
    let heap = funcs.heap;
    let out_slot = funcs.out_slot;
    let ptr_ty = funcs.ptr_ty;
    let error = funcs.error;
    let rb_var = frame.rb_var;
    let call_site = site;
    // The call-head symbol, for the call-site inline cache in `jit_dispatch_call` (only
    // meaningful when `site != NO_SITE`, i.e. a free-global head). `u32::MAX` stands in
    // for a computed/local head.
    let call_head = head.unwrap_or(u32::MAX);
    // Operands consumed by the call. A **free-global** head (`head = Some`) isn't staged
    // — the compiler emits no head `Global`, so the operand stack holds only the `argc`
    // args; `jit_dispatch_call` resolves the callee via the call IC. A **computed** head
    // leaves the callee staged below the args (`argc + 1` operands).
    let n_ops = if head.is_some() { argc } else { argc + 1 };
    #[cfg(debug_assertions)]
    {
        let sv = b.ins().iconst(types::I32, call_site as i64);
        b.ins().call(funcs.dbg_staging, &[heap, sv]);
    }
    // The call is a safepoint (the callee runs arbitrary Brood and may GC). A live
    // `Handle` left on the operand stack BELOW the call's own operands would be a heap
    // pointer in a register across the collection → stale. `Slot`/`Int` are safe (a slot
    // lives in `roots`, GC-visible; an int is not a handle). So **spill** each deeper
    // `Handle` into a reserved frame slot (GC-visible, relocated correctly by the
    // callee's safepoint) and replace it with that `Slot` — this is what lets two-call
    // recursion (`(+ (fib …) (fib …))`, bintree `check`) lower instead of bailing. The
    // store writes the handle's three words into the frame *before* the staging
    // `brood_rt_push_room` (which may realloc `roots`), so the read-all-then-stage discipline below is
    // preserved. Out of reserved slots → bail to the VM.
    let below = stack
        .len()
        .checked_sub(n_ops)
        .or_bail("operand-stack-underflow")?;
    for d in 0..below {
        if matches!(stack[d], Op::Handle(..)) {
            if *spill_next >= call_spill_capacity {
                return super::bail("call-spill-exhausted");
            }
            let slot = spill_base + *spill_next;
            *spill_next += 1;
            store_op(b, slot as i64, stack[d], frame);
            stack[d] = Op::Slot(slot);
        }
    }
    // Pop the operands (computed callee deepest, then args), then read each into registers
    // BEFORE staging — `brood_rt_push_room` may reallocate `roots`, so no slot read may run
    // after it (the read-all-then-store discipline, same as `SelfCall`).
    let mut ops: Vec<Op> = Vec::with_capacity(n_ops);
    for _ in 0..n_ops {
        ops.push(stack.pop().or_bail("operand-stack-underflow")?);
    }
    ops.reverse(); // computed callee (if any) first, then args in source order
    let mut worded: Vec<[Value; 3]> = Vec::with_capacity(ops.len());
    for &op in &ops {
        worded.push(read_words(b, op, frame));
    }
    // From here on a slot is read from the frame. The spills above left the registers they
    // stored in hand (`set_slot_flags`), and the in-call journal below reads a spill back after
    // the call but within this same instruction, before the emit loop lets go of them. A
    // collection in the callee has rewritten the slot by then, and the registers name where the
    // value was (KI-442).
    frame.slot_words_cache.borrow_mut().fill(None);
    // ---- Batch staging (argument-register style) ----
    // Operands are written **straight into `roots`**: one `brood_rt_push_room` reserves the
    // block and hands back its address, and the stores land in place. Layout:
    // [callee?][arg0..arg_{argc-1}], 24 bytes each, all three words written (a whole-`Value`
    // copy must carry the third). No intermediate stack slot + block copy: at 24–72 bytes
    // per call that copy is almost entirely `memmove`'s size-class dispatch
    // (docs/compute-frontier.md §2j).
    //
    // The reserved slots are live roots holding uninitialised memory until the stores below
    // complete, so **nothing between here and them may allocate or collect** — they are pure
    // stores, and `Heap::push_roots_room` documents the invariant.
    // A tail call by name from an activation whose entry would follow the staged call
    // nested anyway is made here, in place (ADR-966). A driver's activation falls through to
    // the staged exit below, which reads the words read above.
    if tail
        && let Some(head_symbol) = head
        && stack.is_empty()
        && crate::diagnostics::debug_flags::jit_inline_call()
    {
        let staged_exit = b.create_block();
        emit_tail_in_place(
            b,
            &worded,
            argc,
            call_site,
            head_symbol,
            staged_exit,
            frame,
            funcs,
        );
        b.switch_to_block(staged_exit);
    }
    // For a free-global tail call, jit_dispatch_tail reads [callee, args…] from roots —
    // but the elided head is never staged. Resolve it via the global IC, at the slot the
    // arm reserves for this call site's head, and put it at slot 0, args after.
    // The elided-head resolution below is a CALL, so it must happen before the room is
    // reserved — nothing may run between the reservation and the stores. Its words are held
    // back and stored with the rest.
    let mut staged_callee: Option<[cranelift_codegen::ir::Value; 3]> = None;
    let arg_base: i32 = if tail && head.is_some() {
        let sym_v2 = b.ins().iconst(types::I32, call_head as i64);
        let site_v2 = b.ins().iconst(types::I32, head_gsite as i64);
        let out_a = b.ins().stack_addr(ptr_ty, out_slot, 0);
        let cv = b
            .ins()
            .call(funcs.globic, &[heap, out_a, sym_v2, site_v2, funcs.ctx]);
        let cstatus = b.inst_results(cv)[0];
        let callee_ok = b.create_block();
        super::emit::branch_on_global_status(b, cstatus, error, frame.deopt, callee_ok);
        b.switch_to_block(callee_ok);
        let (cw0, cw1, cw2) = read_out_slot(b, out_slot);
        Some([cw0, cw1, cw2])
    } else {
        None
    }
    .map_or(0i32, |callee_words| {
        staged_callee = Some(callee_words);
        1
    });
    // Reserve the block, then store every operand into it — `[callee?, args…]`, the VM's
    // `Inst::Call` layout that `brood_rt_call_slow` / `jit_dispatch_tail` / the fast frame
    // all read back.
    let stage_n_i = (arg_base as i64) + n_ops as i64;
    let stage_n = b.ins().iconst(types::I64, stage_n_i);
    let prc = b.ins().call(funcs.pushroom, &[heap, stage_n]);
    let stage_ptr = b.inst_results(prc)[0];
    let store_words = |b: &mut FunctionBuilder, slot: i32, w: [cranelift_codegen::ir::Value; 3]| {
        let off = slot * STRIDE as i32;
        b.ins().store(MemFlagsData::trusted(), w[0], stage_ptr, off);
        b.ins().store(
            MemFlagsData::trusted(),
            w[1],
            stage_ptr,
            off + PAYLOAD_OFFSET as i32,
        );
        b.ins().store(
            MemFlagsData::trusted(),
            w[2],
            stage_ptr,
            off + PAYLOAD_OFFSET as i32 + 8,
        );
    };
    if let Some(cw) = staged_callee {
        store_words(b, 0, cw);
    }
    for (i, w) in worded.iter().enumerate() {
        store_words(b, arg_base + i as i32, *w);
    }
    if tail {
        // Tail position: the staged call *is* this arm's result (TCO). It ends the block
        // — nothing may remain on the operand stack below it (a real tail call's stack is
        // exactly `[callee, args]`). Return outcome 4; `vm_run_bc` dispatches the staged
        // call with `tail = true` and reuses this frame, so the native stack never grows.
        if !stack.is_empty() {
            return super::bail("tail-nonempty-stack");
        }
        // The shared exit carries no site, so a local head is left where the dispatcher
        // looks for it (`Heap::jit_tail_local_head`). Only a local-headed call pays the store.
        if head.is_none()
            && let Some(local) = local_head
        {
            let offset = crate::core::heap::jit_ceremony_offsets().jit_tail_local_head as i32;
            let local = b.ins().iconst(types::I32, local as i64);
            b.ins().store(MemFlagsData::trusted(), local, heap, offset);
        }
        // A builtin callee is called HERE and its value returned as the arm's own (ADR-811):
        // the tail exit sent it through the caller's general dispatch, most of a `conj` from
        // native code. One tag compare for every other callee, which exits as before.
        let callee_tag_word = match staged_callee {
            Some(words) => words[0],
            None => worded[0][0],
        };
        let callee_tag = b.ins().band_imm_s(callee_tag_word, 0xff);
        let is_native = b.ins().icmp_imm_s(
            IntCC::Equal,
            callee_tag,
            crate::core::value::jit_layout::TAG_NATIVE as i64,
        );
        let native = b.create_block();
        b.ins().brif(is_native, native, &[], tailcall, &[]);
        b.switch_to_block(native);
        let out_addr = b.ins().stack_addr(ptr_ty, out_slot, 0);
        let argc_v = b.ins().iconst(types::I32, argc as i64);
        let call = b
            .ins()
            .call(funcs.tailnat, &[heap, out_addr, argc_v, funcs.ctx]);
        let status = b.inst_results(call)[0];
        let returned = b.create_block();
        b.ins().brif(status, error, &[], returned, &[]);
        b.switch_to_block(returned);
        let value = handle_from_out_slot(b, out_slot);
        super::emit::store_result(b, value, frame.out_ptr, frame);
        b.ins().jump(frame.done, &[]);
        return Some(Flow::Break);
    }
    // Non-tail: dispatch through the interpreter inline (a safepoint): result →
    // `out_slot`, status in a register.
    //
    // The call's error exit (ADR-401). When this activation may be rebuilt mid-call, it is a
    // block of its own that first records the frame as paused AT this call — the ip after
    // it, and the operands beneath it (every handle among them was spilled to a slot above,
    // so each is a slot or a scalar), copied to the room `brood_rt_in_call_journal` reserves
    // at the top of `roots` — then leaves through the shared error block. A preempt
    // unwinding through this activation needs exactly that to rebuild it as an interpreter
    // frame; for any other error the callback returns null and nothing is stored. Taken
    // only when the call failed: the success path pays nothing.
    let call_error = match journal {
        Some(_) => b.create_block(),
        None => error,
    };
    let below_call: Vec<Op> = stack.clone();
    // Filled once every branch to it is emitted, while the current block is terminated —
    // `FunctionBuilder` cannot leave a half-built block to fill another.
    let fill_call_error = |b: &mut FunctionBuilder| {
        if let Some(ip) = journal {
            b.switch_to_block(call_error);
            b.set_cold_block(call_error);
            // Every slot read before the callback: reserving the room may move `roots`.
            let words: Vec<[Value; 3]> = below_call
                .iter()
                .map(|&op| read_words(b, op, frame))
                .collect();
            let packed = (((ip as i64) + 1) << 16) | below_call.len() as i64;
            let packed = b.ins().iconst(types::I64, packed);
            let c = b.ins().call(funcs.incall, &[heap, packed]);
            let room = b.inst_results(c)[0];
            let fill = b.create_block();
            b.ins().brif(room, fill, &[], error, &[]);
            b.switch_to_block(fill);
            b.set_cold_block(fill);
            for (k, w) in words.iter().enumerate() {
                let off = k as i32 * STRIDE as i32;
                b.ins().store(MemFlagsData::trusted(), w[0], room, off);
                b.ins().store(
                    MemFlagsData::trusted(),
                    w[1],
                    room,
                    off + PAYLOAD_OFFSET as i32,
                );
                b.ins().store(
                    MemFlagsData::trusted(),
                    w[2],
                    room,
                    off + PAYLOAD_OFFSET as i32 + 8,
                );
            }
            b.ins().jump(error, &[]);
        }
    };
    let out_addr = b.ins().stack_addr(ptr_ty, out_slot, 0);
    let argc_v = b.ins().iconst(types::I32, argc as i64);
    let site_v = b.ins().iconst(types::I32, call_site as i64);
    // A computed head has no symbol to resolve, so the slot carries its local's name instead
    // (`u32::MAX` when it is not a local) — what `jit_dispatch_call` names on its error.
    let slow_head = match (head, local_head) {
        (None, Some(local)) => local,
        _ => call_head,
    };
    let head_v = b.ins().iconst(types::I32, slow_head as i64);
    // The shared slow-dispatch tail: call `brood_rt_call_slow`, re-fetch the roots base
    // (the callee may have relocated `roots`), and branch to `error` on a nonzero status
    // or `cont` on success. Used as the only path (icall off / computed head) and as the
    // miss path of the fast-link.
    let emit_call_slow = |b: &mut FunctionBuilder, cont: Block| {
        let c = b.ins().call(
            funcs.callslow,
            &[heap, out_addr, argc_v, site_v, head_v, funcs.ctx],
        );
        let status = b.inst_results(c)[0];
        let rb = super::emit::load_roots_base(b, heap);
        b.def_var(rb_var, rb);
        b.ins().brif(status, call_error, &[], cont, &[]);
    };

    // The in-IR call-site fast link: an epoch-guarded flat-table fast path ahead of the
    // `brood_rt_call_slow` miss path (`BROOD_NO_JIT_ICALL=1` opts out).
    if crate::diagnostics::debug_flags::jit_inline_call() && head.is_some() {
        // ---- Track B / Technique A: in-IR epoch-guarded fast link ----
        // Read the flat-table base + length (re-fetched here, like the roots base, since a
        // cold nested call may have grown + reallocated it).
        use crate::core::heap::FastLink;
        const FL_SIZE: i64 = std::mem::size_of::<FastLink>() as i64;
        let fl_epoch_off = std::mem::offset_of!(FastLink, epoch) as i32;
        let fl_code_off = std::mem::offset_of!(FastLink, code) as i32;
        let fl_nslots_off = std::mem::offset_of!(FastLink, nslots) as i32;
        let fl_sym_off = std::mem::offset_of!(FastLink, sym) as i32;
        let fl_argc_off = std::mem::offset_of!(FastLink, argc) as i32;
        let len_slot =
            b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
        let len_addr = b.ins().stack_addr(ptr_ty, len_slot, 0);
        let fbc = b.ins().call(funcs.flbase, &[heap, len_addr, funcs.ctx]);
        let fl_base = b.inst_results(fbc)[0];
        let fl_len = b.ins().stack_load(types::I64, types::I64, len_slot, 0);
        let site_idx = b.ins().iconst(types::I64, call_site as i64);
        // Bounds: `site < len` (a live arm whose site ids outran a post-collect re-grow
        // misses here and goes slow — the table read would be OOB).
        let in_bounds = b.ins().icmp(IntCC::UnsignedLessThan, site_idx, fl_len);
        let chk_epoch = b.create_block();
        let chk_ident = b.create_block();
        let hit = b.create_block();
        let miss = b.create_block();
        let cont = b.create_block();
        b.ins().brif(in_bounds, chk_epoch, &[], miss, &[]);

        // chk_epoch: this slot's epoch must equal the current global epoch.
        b.switch_to_block(chk_epoch);
        let stride = b.ins().iconst(types::I64, FL_SIZE);
        let off = b.ins().imul(site_idx, stride);
        let slot_ptr = b.ins().iadd(fl_base, off);
        let ep = b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), slot_ptr, fl_epoch_off);
        let ep_ptr = epoch_ptr.expect("epoch_ptr fetched when icall is on");
        let gep = b.ins().load(types::I64, MemFlagsData::trusted(), ep_ptr, 0);
        let ep_ok = b.ins().icmp(IntCC::Equal, ep, gep);
        b.ins().brif(ep_ok, chk_ident, &[], miss, &[]);

        // chk_ident: the slot must link the *same* callee this site calls. A call-site id
        // reused across a `runtime_collect` table clear (ADR-096) can leave a slot
        // populated by a different arm for a different callee; the epoch guard alone
        // wouldn't catch it (same epoch). Match the slot's resolved `sym`/`argc` against
        // this site's baked `head`/`argc` — exactly the validation the IC probe paths do —
        // or fall to the slow path, which re-resolves correctly. Without this the fast
        // path would jump into the wrong native code with the wrong arity (a SIGSEGV in
        // release).
        b.switch_to_block(chk_ident);
        let slot_sym = b
            .ins()
            .load(types::I32, MemFlagsData::trusted(), slot_ptr, fl_sym_off);
        let sym_ok = b.ins().icmp(IntCC::Equal, slot_sym, head_v);
        let slot_argc = b
            .ins()
            .load(types::I32, MemFlagsData::trusted(), slot_ptr, fl_argc_off);
        let argc_ok = b.ins().icmp(IntCC::Equal, slot_argc, argc_v);
        let ident_ok = b.ins().band(sym_ok, argc_ok);
        b.ins().brif(ident_ok, hit, &[], miss, &[]);

        // hit: read (code, nslots, env). `nslots == u32::MAX` marks a NATIVE flat cell (a
        // builtin callee, arity pre-validated at publish): call the fn pointer directly on
        // the staging slot — no frame, no env_get, no dispatch. Otherwise run the Brood
        // fast frame exactly as before.
        b.switch_to_block(hit);
        let code_v = b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), slot_ptr, fl_code_off);
        let nslots_v = b
            .ins()
            .load(types::I32, MemFlagsData::trusted(), slot_ptr, fl_nslots_off);
        let is_native = b.ins().icmp_imm_s(IntCC::Equal, nslots_v, u32::MAX as i64);
        let nat_blk = b.create_block();
        let brood_blk = b.create_block();
        b.ins().brif(is_native, nat_blk, &[], brood_blk, &[]);

        // Native flat cell: one trampoline call; the staged roots copies anchor the args
        // for any GC inside (the trampoline drops them).
        b.switch_to_block(nat_blk);
        let nfc = b.ins().call(
            funcs.natfl,
            &[heap, out_addr, code_v, stage_ptr, argc_v, funcs.ctx],
        );
        let nst = b.inst_results(nfc)[0];
        let rb = super::emit::load_roots_base(b, heap);
        b.def_var(rb_var, rb);
        // (refused: the call's site, for the error block to tag the error with its position
        // — `brood_rt_note_error_site`)
        let refused = b.create_block();
        b.ins().brif(nst, refused, &[], cont, &[]);
        b.switch_to_block(refused);
        let site_value = b.ins().iconst(types::I32, site as i64);
        b.ins().call(funcs.errsite, &[heap, site_value]);
        b.ins().jump(error, &[]);

        b.switch_to_block(brood_blk);
        if funcs.xcall {
            // ---- §7.5: the inline fast-frame hit path ----
            // Preconditions the callback path re-derives are guarded here; ANY failure
            // falls to `ff_blk` (the unchanged callback), which re-checks everything —
            // so a fall-through is only ever slower, never wrong.
            use crate::core::heap::FastLink;
            let offs = crate::core::heap::jit_ceremony_offsets();
            let fl_env_off = std::mem::offset_of!(FastLink, env) as i32;
            let fl_icb_off = std::mem::offset_of!(FastLink, callee_ic_base) as i32;
            let fl_gicb_off = std::mem::offset_of!(FastLink, callee_gic_base) as i32;
            let roots_ptr_off = offs.roots as i32;
            let roots_len_off = offs.roots as i32 + 8;
            let roots_cap_off = offs.roots as i32 + 16;
            let ff_blk = b.create_block();

            // Guard 1: the callee's env is GLOBAL (a named defn capturing the global
            // env — the case with no env rooting and a constant `jit_call_env` value).
            let env_v = b
                .ins()
                .load(types::I64, MemFlagsData::trusted(), slot_ptr, fl_env_off);
            let env_glob = b.ins().icmp_imm_s(IntCC::Equal, env_v, -1);
            let xc_depth = b.create_block();
            b.ins().brif(env_glob, xc_depth, &[], ff_blk, &[]);

            // Guard 2: `depth < 64` — from 64 on, the stacker headroom probe
            // (JIT_HEADROOM_PROBE_FROM) lives on the callback path. Depth 0 is included:
            // the stack-limit stamp is an absolute address laid down when the OUTERMOST
            // native frame is entered (`jit_tier_in_frame`, `hof_apply_native`, the
            // scheduler on resume), and a call from that frame cannot move the line.
            // Excluding it would send every call from a program's top-level loop down the
            // FFI path (§7.12).
            b.switch_to_block(xc_depth);
            // The caller's own depth, from its activation context (rung A1) — the heap
            // field is asserted only by callbacks now, so between two native frames it may
            // describe another activation.
            let depth = b.ins().load(
                types::I64,
                MemFlagsData::trusted(),
                funcs.ctx,
                std::mem::offset_of!(crate::jit::JitCallCtx, depth) as i32,
            );
            let d_ok = b.ins().icmp_imm_s(IntCC::UnsignedLessThan, depth, 64);
            let xc_cap = b.create_block();
            b.ins().brif(d_ok, xc_cap, &[], ff_blk, &[]);

            // Guard 3: the callee frame fits the roots capacity (growth is the
            // callback's job — one call per high-water mark, then never again).
            b.switch_to_block(xc_cap);
            let len = b
                .ins()
                .load(types::I64, MemFlagsData::trusted(), heap, roots_len_off);
            let cap = b
                .ins()
                .load(types::I64, MemFlagsData::trusted(), heap, roots_cap_off);
            let stage_base = b.ins().iadd_imm_s(len, -(argc as i64));
            let nslots64 = b.ins().uextend(types::I64, nslots_v);
            let raw_end = b.ins().iadd(stage_base, nslots64);
            // `umax` guards the nslots < argc degenerate (frame smaller than the staged
            // args): the Rust path's `extend_roots_to_nil` debug-asserts it can't happen,
            // and a raw `len = frame_end` store here would silently drop staged args in
            // release if it ever did. One register op buys the same never-shrink floor.
            let frame_end = b.ins().umax(raw_end, len);
            let fits = b.ins().icmp(IntCC::UnsignedLessThanOrEqual, frame_end, cap);
            let xc_call = b.create_block();
            b.ins().brif(fits, xc_call, &[], ff_blk, &[]);

            // The ceremony + the call, mirroring `jit_run_fast_link` top to bottom.
            b.switch_to_block(xc_call);
            // Frame extent: len = frame_end (the roots must cover the callee frame
            // before its first safepoint). The slots `[len, frame_end)` are NOT nil'd
            // here any more (rung A4): the callee's prologue nils its own locals, unrolled
            // against its static frame, before anything in it can reach a safepoint —
            // the loop that lived here (~8 instructions per slot) was the largest per-call
            // item left after the guards.
            b.ins()
                .store(MemFlagsData::trusted(), frame_end, heap, roots_len_off);
            // Rung A1: no heap-field saves. The callee's activation context is built in a
            // stack slot and passed by pointer; every callback that consults activation
            // state asserts it from there (`JitCallCtx::assert_into`), so no save/restore of
            // env, dbg name, depth, force-VM flag, IC cursors or gateway token runs around
            // the call. What remains per call: the
            // stores that fill the ctx, and the gateway counter bump (the token must be
            // unique among live activations — frame bases repeat across time and Rust
            // gateways use the same counter, so the counter stays; only its
            // `cur_native_gateway` save/restore goes).
            let z64 = b.ins().iconst(types::I64, 0);
            let neg1 = b.ins().iconst(types::I64, -1);
            let d1 = b.ins().iadd_imm_s(depth, 1);
            let cic = b
                .ins()
                .load(types::I32, MemFlagsData::trusted(), slot_ptr, fl_icb_off);
            let cgic = b
                .ins()
                .load(types::I32, MemFlagsData::trusted(), slot_ptr, fl_gicb_off);
            let seq_off = offs.native_gateway_seq as i32;
            let seq = b
                .ins()
                .load(types::I64, MemFlagsData::trusted(), heap, seq_off);
            let gw = b.ins().iadd_imm_s(seq, 1);
            b.ins().store(MemFlagsData::trusted(), gw, heap, seq_off);
            // Shared constants for the cold blocks (created here so they dominate both).
            let site_head_c = b.ins().iconst(
                types::I64,
                ((call_site as i64) << 32) | (call_head as u64 as i64 & 0xffff_ffff),
            );
            let argc_c = b.ins().iconst(types::I64, argc as i64);
            let argc_shifted = b.ins().iconst(types::I64, (argc as i64) << 32);
            // The callee's `JitCallCtx` (rung A0, `docs/call-convention.md`): the same four
            // facts the heap stores above carry — env (Stable(GLOBAL) = (0, u64::MAX) by
            // guard 1), the callee's IC cursors, the depth it runs at — built in a stack
            // slot and passed by pointer. Unread by the callee at A0; the rungs after move
            // its reads here and the heap stores go.
            let ctx_slot = b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                std::mem::size_of::<crate::jit::JitCallCtx>() as u32,
                3,
            ));
            {
                use crate::jit::JitCallCtx;
                let env_o = std::mem::offset_of!(JitCallCtx, env) as i32;
                let ic_o = std::mem::offset_of!(JitCallCtx, ic_base) as i32;
                let gic_o = std::mem::offset_of!(JitCallCtx, gic_base) as i32;
                let depth_o = std::mem::offset_of!(JitCallCtx, depth) as i32;
                let gw_o = std::mem::offset_of!(JitCallCtx, gateway) as i32;
                let dbg_o = std::mem::offset_of!(JitCallCtx, dbg_fn) as i32;
                // `stack_store`'s leading type is the POINTER width (it addresses the slot),
                // not the stored value's — `I32` there fails the verifier with "invalid
                // pointer width", which `make tier-audit` caught on ten rows while the
                // whole suite passed (a refused arm just runs on the VM).
                let pt = funcs.ptr_ty;
                b.ins().stack_store(pt, z64, ctx_slot, env_o);
                b.ins().stack_store(pt, neg1, ctx_slot, env_o + 8);
                b.ins().stack_store(pt, cic, ctx_slot, ic_o);
                b.ins().stack_store(pt, cgic, ctx_slot, gic_o);
                b.ins().stack_store(pt, d1, ctx_slot, depth_o);
                b.ins().stack_store(pt, gw, ctx_slot, gw_o);
                b.ins().stack_store(pt, head_v, ctx_slot, dbg_o);
                // ADR-401: the callee may preempt by unwinding iff this activation may and
                // can be rebuilt mid-call — which is what a journal here says. Its
                // `no_child_unwind` starts at 0; only a self-spliced prologue sets it.
                let unw_o = std::mem::offset_of!(JitCallCtx, unwind) as i32;
                let pin_o = std::mem::offset_of!(JitCallCtx, no_child_unwind) as i32;
                let mine = if journal.is_some() {
                    b.ins()
                        .load(types::I8, MemFlagsData::trusted(), funcs.ctx, unw_o)
                } else {
                    b.ins().iconst(types::I8, 0)
                };
                b.ins().stack_store(pt, mine, ctx_slot, unw_o);
                let z8 = b.ins().iconst(types::I8, 0);
                b.ins().stack_store(pt, z8, ctx_slot, pin_o);
                // This call site finishes a tail call the callee stages nested (the cold
                // outcome below), so the callee may make it in place (ADR-966).
                let nested_o = std::mem::offset_of!(JitCallCtx, nested_tail) as i32;
                let one8 = b.ins().iconst(types::I8, 1);
                b.ins().stack_store(pt, one8, ctx_slot, nested_o);
                // ADR-791: this activation's own context is the callee's parent, so the
                // sampling profiler can name the native callers of a sample taken in it.
                // One store; nothing reads it unless a sample is taken.
                let parent_o = std::mem::offset_of!(JitCallCtx, parent) as i32;
                b.ins().stack_store(pt, funcs.ctx, ctx_slot, parent_o);
            }
            let ctx_addr = b.ins().stack_addr(funcs.ptr_ty, ctx_slot, 0);
            // The call itself — straight into the callee's native code.
            let icall = b.ins().call_indirect(
                funcs.armfn_sig,
                code_v,
                &[heap, stage_base, out_addr, ctx_addr],
            );
            let outcome = b.inst_results(icall)[0];
            // No restores (rung A1): the heap fields the callee's callbacks may have
            // asserted describe the callee; the next callback from THIS frame asserts this
            // frame's ctx before reading any of them.
            // The callee may have grown/moved `roots` — refetch the base inline.
            let rb2 = b
                .ins()
                .load(types::I64, MemFlagsData::trusted(), heap, roots_ptr_off);
            b.def_var(rb_var, rb2);
            // Suspend-host latch: one compare; the resolution is cold (once per arm ever).
            let bl = b.ins().load(
                types::I64,
                MemFlagsData::trusted(),
                heap,
                offs.blocked_under_gateway as i32,
            );
            let latched = b.ins().icmp(IntCC::Equal, bl, gw);
            let xc_latch = b.create_block();
            let xc_out = b.create_block();
            b.ins().brif(latched, xc_latch, &[], xc_out, &[]);
            b.switch_to_block(xc_latch);
            b.ins().call(
                funcs.xlatch,
                &[heap, code_v, site_head_c, argc_c, gep, funcs.ctx],
            );
            b.ins().jump(xc_out, &[]);
            // Outcome dispatch: 0 (the overwhelmingly common case) inline; the rest cold.
            b.switch_to_block(xc_out);
            let ok = b.ins().icmp_imm_s(IntCC::Equal, outcome, 0);
            let xc_done = b.create_block();
            let xc_cold = b.create_block();
            b.ins().brif(ok, xc_done, &[], xc_cold, &[]);
            b.switch_to_block(xc_done);
            // truncate_roots(stage_base): min-guarded, like Vec::truncate.
            let len2 = b
                .ins()
                .load(types::I64, MemFlagsData::trusted(), heap, roots_len_off);
            let trunc = b.ins().umin(len2, stage_base);
            b.ins()
                .store(MemFlagsData::trusted(), trunc, heap, roots_len_off);
            b.ins().jump(cont, &[]);
            b.switch_to_block(xc_cold);
            let an = b.ins().bor(argc_shifted, nslots64);
            let coldc = b.ins().call(
                funcs.xcold,
                &[
                    heap,
                    outcome,
                    code_v,
                    out_addr,
                    site_head_c,
                    an,
                    gep,
                    stage_base,
                    funcs.ctx,
                ],
            );
            let cst = b.inst_results(coldc)[0];
            // The cold arms can allocate/collect — refetch the base again.
            let rb3 = b
                .ins()
                .load(types::I64, MemFlagsData::trusted(), heap, roots_ptr_off);
            b.def_var(rb_var, rb3);
            let cold_err = b.ins().icmp_imm_s(IntCC::Equal, cst, 1);
            let xc_ne = b.create_block();
            b.ins().brif(cold_err, call_error, &[], xc_ne, &[]);
            b.switch_to_block(xc_ne);
            let cold_slow = b.ins().icmp_imm_s(IntCC::Equal, cst, 2);
            b.ins().brif(cold_slow, miss, &[], cont, &[]);

            // Everything below emits the unchanged callback path into `ff_blk`.
            b.switch_to_block(ff_blk);
        }
        // Pass the **slot pointer**, not its unpacked fields. `brood_rt_fast_frame` used to
        // take ten arguments — head/argc/nslots/code/env and the two callee IC bases, all
        // read here and immediately re-pushed on the other side, because SysV only passes
        // six in registers. Four arguments fit in registers, and the callee's reads are free:
        // the guard blocks above have just touched that cache line to check the slot's epoch,
        // sym and argc. See `brood_rt_fast_frame`'s doc.
        let ffc = b.ins().call(
            funcs.fastframe,
            &[heap, out_addr, site_v, slot_ptr, funcs.ctx],
        );
        let fst = b.inst_results(ffc)[0];
        // The callee may have relocated `roots`; re-fetch the base.
        let rb = super::emit::load_roots_base(b, heap);
        b.def_var(rb_var, rb);
        // status: 1 = error → `error`; 2 = could-not-link → `miss`; 0 = `cont`.
        let is_err = b.ins().icmp_imm_s(IntCC::Equal, fst, 1);
        let not_err = b.create_block();
        b.ins().brif(is_err, call_error, &[], not_err, &[]);
        b.switch_to_block(not_err);
        let is_slow = b.ins().icmp_imm_s(IntCC::Equal, fst, 2);
        b.ins().brif(is_slow, miss, &[], cont, &[]);

        // miss: cold / redefined / over-cap / IC-moved → the slow dispatch.
        b.switch_to_block(miss);
        emit_call_slow(b, cont);
        fill_call_error(b);

        b.switch_to_block(cont);
        stack.push(handle_from_out_slot(b, out_slot));
    } else {
        let cont = b.create_block();
        emit_call_slow(b, cont);
        fill_call_error(b);
        b.switch_to_block(cont);
        stack.push(handle_from_out_slot(b, out_slot));
    }
    Some(Flow::Fall)
}

/// A tail call by name made in place (ADR-966): when this activation's entry would follow
/// the staged tail call nested anyway (`JitCallCtx::nested_tail`), stage the arguments at
/// this frame's own base (the frame is dead), make the call through `brood_rt_tail_call`,
/// and return its value as this arm's own. A driver's activation jumps to `staged_exit`,
/// where the tail call is staged and returned as before.
///
/// From a nested entry the staged exit cost ~780 instructions over a non-tail call of the
/// same callee: the outcome went back through the caller's cold path
/// (`fast_link_cold_outcome` → `finish_nested`), which re-read the head it had staged and
/// made a general computed-head call (`jit_dispatch_call`) to reach the native code the
/// site could have linked to.
///
/// The probe of the site's fast link is the callback's, not inline: every arm with a named
/// tail call emits this, and an inline guard chain cost more to compile than it saved (the
/// json row's compile thread, +50 %).
///
/// A Brood callee's error leaves through a block of its own that records nothing: the calling
/// frame has tail-called out, so it is not in the error's trace (the staged exit's caller
/// never saw it either), and its call sites tag nothing. A builtin callee's error goes
/// through the arm's error block, which records the frame by name, as the VM does.
#[allow(clippy::too_many_arguments)]
fn emit_tail_in_place(
    b: &mut FunctionBuilder,
    worded: &[[Value; 3]],
    argc: usize,
    site: u32,
    head: Symbol,
    staged_exit: Block,
    frame: Frame,
    funcs: Funcs,
) {
    let heap = funcs.heap;
    let trusted = MemFlagsData::trusted();
    // Only where the entry nests a staged tail call: a driver's activation keeps the staged
    // exit, so the driver runs the callee in this frame's place (a tail-recursive loop at
    // the driver stays flat, preemptible and free to `receive`).
    let nested = b.ins().load(
        types::I8,
        trusted,
        funcs.ctx,
        std::mem::offset_of!(crate::jit::JitCallCtx, nested_tail) as i32,
    );
    let call_block = b.create_block();
    b.ins().brif(nested, call_block, &[], staged_exit, &[]);

    // Stage the arguments where the callee's frame begins and make the call. Nothing between
    // the room's reservation and the stores may allocate (`Heap::push_roots_room`).
    b.switch_to_block(call_block);
    // This frame is dead — the arguments are in registers and nothing after the call reads
    // a slot — so the callee's frame takes its place, as a tail call's does on the VM: the
    // roots stack does not grow along a chain of such calls, and nothing this frame held is
    // kept alive while the callee runs.
    let roots_length_offset = crate::core::heap::jit_ceremony_offsets().roots as i32 + 8;
    b.ins()
        .store(trusted, frame.base, heap, roots_length_offset);
    let count = b.ins().iconst(types::I64, argc as i64);
    let room = b.ins().call(funcs.pushroom, &[heap, count]);
    let room = b.inst_results(room)[0];
    for (index, words) in worded.iter().enumerate() {
        let offset = index as i32 * STRIDE as i32;
        b.ins().store(trusted, words[0], room, offset);
        b.ins()
            .store(trusted, words[1], room, offset + PAYLOAD_OFFSET as i32);
        b.ins()
            .store(trusted, words[2], room, offset + PAYLOAD_OFFSET as i32 + 8);
    }
    let out_address = b.ins().stack_addr(funcs.ptr_ty, funcs.out_slot, 0);
    let site_value = b.ins().iconst(types::I32, site as i64);
    let head_value = b.ins().iconst(types::I32, head as i64);
    let argc_value = b.ins().iconst(types::I32, argc as i64);
    let call = b.ins().call(
        funcs.tailcall,
        &[
            heap,
            out_address,
            site_value,
            head_value,
            argc_value,
            funcs.ctx,
        ],
    );
    let status = b.inst_results(call)[0];
    // The callee may have moved `roots`.
    let roots_base = super::emit::load_roots_base(b, heap);
    b.def_var(frame.rb_var, roots_base);
    let returned = b.create_block();
    let failed = b.create_block();
    b.ins().brif(status, failed, &[], returned, &[]);

    // A Brood callee's error leaves this frame out of the trace (its tail call replaced the
    // frame); a builtin's goes through the arm's error block, which records the frame by name,
    // as the VM does and the staged exit's builtin call did (ADR-811).
    b.switch_to_block(failed);
    b.set_cold_block(failed);
    let replaced = b.create_block();
    b.set_cold_block(replaced);
    let builtin = b.ins().icmp_imm_s(
        IntCC::Equal,
        status,
        crate::jit::rt::status::TAIL_BUILTIN_ERROR,
    );
    b.ins().brif(builtin, funcs.error, &[], replaced, &[]);
    b.switch_to_block(replaced);
    let error = b.ins().iconst(types::I64, crate::jit::outcome::ERROR);
    b.ins().return_(&[error]);

    b.switch_to_block(returned);
    let value = handle_from_out_slot(b, funcs.out_slot);
    super::emit::store_result(b, value, frame.out_ptr, frame);
    b.ins().jump(frame.done, &[]);
}

/// `Inst::SelfCall { argc }` — a direct `letrec` self-tail call (the loop back-edge).
/// Reads the `argc` new args into registers, writes them into frame slots `0..argc`,
/// keeps `carry_vars` in sync, runs the (cons-only) GC safepoint + checkpoint reset, and
/// closes the batched back-edge (reduction poll + hoisted-global epoch guard). Always a
/// terminator — the caller `break`s. Returns `None` to bail the arm.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_self_call(
    b: &mut FunctionBuilder,
    stack: &mut Vec<Op>,
    argc: usize,
    leader_block: &[Option<Block>],
    preempt: Block,
    tick_budget: Variable,
    entry_epoch: Option<Value>,
    epoch_ptr: Option<Value>,
    has_cons: bool,
    ckpt_active: bool,
    ckpt_slot: u32,
    frame: Frame,
    funcs: Funcs,
) -> Option<()> {
    let heap = funcs.heap;
    let deopt = frame.deopt;
    let rb_var = frame.rb_var;
    let base = frame.base;
    let carry_vars = frame.carry_vars;
    // Tail self-call (loop back-edge): pop the argc new args and write them into frame
    // slots `0..argc`. Read every arg's `Value` into registers FIRST, then store — an arg
    // may reference a slot being overwritten (e.g. `(f b a)`), so a read-as-you-store
    // would alias. The reads are safepoint-free, so even a handle's bits are safe in a
    // register here.
    let mut ops = Vec::with_capacity(argc);
    for _ in 0..argc {
        ops.push(stack.pop().or_bail("operand-stack-underflow")?);
    }
    ops.reverse(); // ops[i] = the i-th positional arg → frame slot i
    if !stack.is_empty() {
        return super::bail("staged-args-leftover-operand-stack");
    }
    // A register-carried param is read from its variable with no tag check, so an arg for
    // it must be of the carried type, checked here — before any store, so a deopt leaves
    // the frame as the last checkpoint saw it. An unboxed `Int`/`Float` of the carried
    // kind passes free; a boxed arg (a `Handle`, another slot) is tag-checked; an unboxed
    // value of the other kind, or a bool, always deopts. Without this the back edge took
    // the payload as-is: a float reaching an int-carried slot through a let-bound `nth`
    // was read as its bit pattern (KI-410), and `arith_dispatch`'s boxed answer could
    // carry one there on every iteration.
    for (slot, &op) in ops.iter().enumerate() {
        let Some((_, carried_float)) = carry_vars.get(slot).copied().flatten() else {
            continue;
        };
        let expected_tag = if carried_float { TAG_FLOAT } else { TAG_INT };
        let observed_tag = match op {
            Op::Int(value) if !carried_float && b.func.dfg.value_type(value) == types::I64 => {
                continue;
            }
            Op::Float(_) if carried_float => continue,
            Op::Slot(source)
                if carry_vars
                    .get(source)
                    .copied()
                    .flatten()
                    .map(|(_, float)| float)
                    == Some(carried_float) =>
            {
                continue;
            }
            Op::Handle(w0, ..) => Some(b.ins().band_imm_s(w0, 0xff)),
            Op::Slot(source) => {
                super::emit::note_frame_read(source, frame);
                let roots_base = b.use_var(rb_var);
                let index = b.ins().iadd_imm_s(base, source as i64);
                let offset = b.ins().imul_imm_s(index, STRIDE);
                let address = b.ins().iadd(roots_base, offset);
                let tag = b.ins().load(types::I8, MemFlagsData::trusted(), address, 0);
                Some(b.ins().uextend(types::I64, tag))
            }
            _ => None,
        };
        let deopt_reason = deopt_code_with_constant(b, DeoptReason::SelfCallCarryTag, slot as i64);
        match observed_tag {
            Some(tag) => {
                let matches = b.ins().icmp_imm_s(IntCC::Equal, tag, expected_tag as i64);
                let cont = b.create_block();
                b.ins()
                    .brif(matches, cont, &[], deopt, &[BlockArg::Value(deopt_reason)]);
                b.switch_to_block(cont);
            }
            None => {
                b.ins().jump(deopt, &[BlockArg::Value(deopt_reason)]);
                let dead = b.create_block();
                b.switch_to_block(dead);
            }
        }
    }
    // Each arg becomes a list of (byte-offset, word) stores. An `Int` is boxed (tag at 0,
    // payload at PAYLOAD_OFFSET — the third word is left alone, irrelevant to an Int). A
    // `Slot` copies **every** word of the `Value` (tag/payload/…) so a handle — including
    // a `Pid` whose `id` is the third word at offset 16 — moves intact.
    //
    // A register-carried slot already holds its kind's tag: the entry checked it
    // (`emit_carry_init`) and every back edge since has stored that kind and no other (the
    // check above). So an unboxed arg of the carried kind stores its payload alone, where
    // it stored the tag again on every pass.
    let carried_kind = |slot: usize| {
        carry_vars
            .get(slot)
            .copied()
            .flatten()
            .map(|(_, float)| float)
    };
    let mut vals: Vec<Vec<(i32, Value)>> = Vec::with_capacity(argc);
    for (slot, &op) in ops.iter().enumerate() {
        match op {
            // Passed on unchanged: the slot, and its register if it has one, hold it already.
            Op::Slot(source) if source == slot => vals.push(Vec::new()),
            Op::Int(v)
                if carried_kind(slot) == Some(false) && b.func.dfg.value_type(v) == types::I64 =>
            {
                vals.push(vec![(PAYLOAD_OFFSET as i32, v)]);
            }
            Op::Float(v) if carried_kind(slot) == Some(true) => {
                let bits = b.ins().bitcast(types::I64, MemFlagsData::new(), v);
                vals.push(vec![(PAYLOAD_OFFSET as i32, bits)]);
            }
            Op::Int(v) => {
                // Box as `Int`, or (a comparison `i8`) `Bool` — a loop can carry a
                // boolean arg.
                let (tag_byte, payload) = box_scalar(b, v);
                let tag = b.ins().iconst(types::I64, tag_byte as i64);
                vals.push(vec![(0, tag), (PAYLOAD_OFFSET as i32, payload)]);
            }
            Op::Slot(_) => {
                let [w0, w1, w2] = read_words(b, op, frame);
                vals.push(vec![
                    (0, w0),
                    (PAYLOAD_OFFSET as i32, w1),
                    (PAYLOAD_OFFSET as i32 + 8, w2),
                ]);
            }
            // A freshly-produced handle (cons/car/cdr result): its three words are already
            // in registers — store all three.
            Op::Handle(w0, w1, w2) => {
                vals.push(vec![
                    (0, w0),
                    (PAYLOAD_OFFSET as i32, w1),
                    (PAYLOAD_OFFSET as i32 + 8, w2),
                ]);
            }
            // A hoisted global vector/table passed as a self-call arg — moves its three
            // entry-resolved words verbatim, like a `Handle`.
            Op::HoistedVec { w0, w1, w2, .. } | Op::HoistedTable { w0, w1, w2, .. } => {
                vals.push(vec![
                    (0, w0),
                    (PAYLOAD_OFFSET as i32, w1),
                    (PAYLOAD_OFFSET as i32 + 8, w2),
                ]);
            }
            // A float arg — box as Value::Float (TAG_FLOAT + bits). The next iteration
            // reads it back via `as_f64` (tag-checked).
            Op::Float(v) => {
                let bits = b.ins().bitcast(types::I64, MemFlagsData::new(), v);
                let tag = b.ins().iconst(types::I64, TAG_FLOAT as i64);
                vals.push(vec![(0, tag), (PAYLOAD_OFFSET as i32, bits)]);
            }
            // A crossed-boundary boolean (already `i64` 0/1) → Value::Bool.
            Op::Bool(v) => {
                let tag = b.ins().iconst(types::I64, TAG_BOOL as i64);
                vals.push(vec![(0, tag), (PAYLOAD_OFFSET as i32, v)]);
            }
        }
    }
    let roots_base = b.use_var(rb_var);
    for (i, words) in vals.iter().enumerate() {
        let idx = b.ins().iadd_imm_s(base, i as i64);
        let o = b.ins().imul_imm_s(idx, STRIDE);
        let addr = b.ins().iadd(roots_base, o);
        for &(off, w) in words {
            b.ins().store(MemFlagsData::trusted(), w, addr, off);
        }
    }
    // Register-carry update: keep carry_vars in sync with the new slot values. The `roots`
    // stores above are kept for deopt; this additionally def_var's the unboxed i64/f64 so
    // subsequent load_slot_int/as_f64 skip the tag-check. For Op::Int/Float, use the raw
    // value directly. For any other op (slot passthrough), load from the just-stored roots
    // payload — always correct and avoids parallel-assignment issues with cross-slot
    // references.
    if !carry_vars.is_empty() {
        let rb2 = b.use_var(rb_var);
        for (k, (&op, entry)) in ops.iter().zip(carry_vars.iter()).enumerate() {
            let (var, is_float) = match *entry {
                Some(x) => x,
                None => continue, // handle slot: only the frame store above applies
            };
            if matches!(op, Op::Slot(source) if source == k) {
                continue; // unchanged
            }
            if is_float {
                let f = match op {
                    Op::Float(v) => v,
                    _ => {
                        let idx = b.ins().iadd_imm_s(base, k as i64);
                        let o = b.ins().imul_imm_s(idx, STRIDE);
                        let addr = b.ins().iadd(rb2, o);
                        let bits = b.ins().load(
                            types::I64,
                            MemFlagsData::trusted(),
                            addr,
                            PAYLOAD_OFFSET as i32,
                        );
                        b.ins().bitcast(types::F64, MemFlagsData::new(), bits)
                    }
                };
                b.def_var(var, f);
            } else {
                let raw = match op {
                    Op::Int(v) => {
                        if b.func.dfg.value_type(v) == types::I64 {
                            v
                        } else {
                            b.ins().uextend(types::I64, v)
                        }
                    }
                    _ => {
                        let idx = b.ins().iadd_imm_s(base, k as i64);
                        let o = b.ins().imul_imm_s(idx, STRIDE);
                        let addr = b.ins().iadd(rb2, o);
                        b.ins().load(
                            types::I64,
                            MemFlagsData::trusted(),
                            addr,
                            PAYLOAD_OFFSET as i32,
                        )
                    }
                };
                b.def_var(var, raw);
            }
        }
    }
    // GC safepoint (cons-allocating arms only): bound the nursery over loop iterations.
    // Placed here — args already stored to slots, operand stack empty — so no handle is
    // live in a register across the collection; the collector relocates the frame slots in
    // place, leaving `roots_base` valid. (`car`/`rest` don't allocate, so non-cons arms
    // skip it.)
    if has_cons {
        b.ins().call(funcs.sp, &[heap]);
    }
    // Back-edge checkpoint reset (see `CompiledArm::ckpt_slot`): the frame was just reset
    // to the next iteration's args — a deopt from here on resumes at ip 0 with an empty
    // stack, which re-executes only this fresh iteration's (so-far-nonexistent) work.
    if ckpt_active {
        let zero = b.ins().iconst(types::I64, 0);
        store_int(b, ckpt_slot as i64, zero, frame);
    }
    // Back-edge bookkeeping, BATCHED: decrement the in-register countdown;
    // while nonzero the loop resumes with ONE sub + branch — no FFI, no TLS, no guard
    // load. Every `TICK_BATCH` iterations the poll block settles the reduction account
    // (`brood_rt_tick_n`, preempting exactly like the old per-iteration tick, at the same
    // reduction rate) and runs the hoisted-global epoch guard (a rebind is observed within
    // one batch — the guard's "eventually" contract; the frame slots hold the current
    // iteration's args every iteration, so both deopt and preempt resume exactly).
    let loop_top = leader_block[0].or_bail("jump-target-not-a-leader")?;
    let bv = b.use_var(tick_budget);
    let nv = b.ins().iadd_imm_s(bv, -1);
    b.def_var(tick_budget, nv);
    let poll = b.create_block();
    // One pass in `TICK_BATCH` reaches the poll: cold, so it is laid out after the loop.
    b.set_cold_block(poll);
    b.ins().brif(nv, loop_top, &[], poll, &[]);
    b.switch_to_block(poll);
    {
        let refill = b.ins().iconst(types::I64, TICK_BATCH);
        b.def_var(tick_budget, refill);
    }
    if let Some(entry_ep) = entry_epoch {
        let ep_ptr = epoch_ptr.expect("epoch_ptr fetched when a global is hoisted");
        let now_ep = b.ins().load(types::I64, MemFlagsData::trusted(), ep_ptr, 0);
        let changed = b.ins().icmp(IntCC::NotEqual, now_ep, entry_ep);
        let ck = b.create_block();
        b.set_cold_block(ck);
        let deopt_reason = deopt_code(b, DeoptReason::BackEdgeEpochChanged);
        b.ins()
            .brif(changed, deopt, &[BlockArg::Value(deopt_reason)], ck, &[]);
        b.switch_to_block(ck);
    }
    let batch = b.ins().iconst(types::I64, TICK_BATCH);
    let yld = match funcs.tickn_quiet {
        // The poll that changes no register hands its outcome back through memory.
        Some(tick_quiet) => {
            let outcome_slot =
                b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
            let outcome_address = b.ins().stack_addr(funcs.ptr_ty, outcome_slot, 0);
            b.ins()
                .call(tick_quiet, &[heap, batch, funcs.ctx, outcome_address]);
            b.ins().stack_load(types::I64, types::I64, outcome_slot, 0)
        }
        None => {
            let tc = b.ins().call(funcs.tickn, &[heap, batch, funcs.ctx]);
            b.inst_results(tc)[0]
        }
    };
    // 0 → next iteration; 1 → preempt; 2 → a limit is waiting to be raised, which only
    // the VM can do: deopt at the back-edge (the frame holds the next iteration's args
    // and the checkpoint was just reset, so the VM re-runs exactly this fresh iteration
    // and raises at its own safepoint).
    let go_on = b.create_block();
    b.set_cold_block(go_on);
    // A first body whose arm has a second to come asks, on a poll that would go on, whether
    // that body is ready: a loop entered once never reaches the entry that swaps it in, so it
    // leaves at this back edge for the VM, whose back-edge tiering enters `jit_tier` and swaps.
    // The frame holds the next iteration's arguments and the checkpoint was just reset, as for
    // a pending limit.
    let carry_on = match funcs.upgrade_poll {
        Some(_) => {
            let asks = b.create_block();
            b.set_cold_block(asks);
            asks
        }
        None => loop_top,
    };
    b.ins().brif(yld, go_on, &[], carry_on, &[]);
    if let Some((upgrade_ready, own_function, arm_address)) = funcs.upgrade_poll {
        b.switch_to_block(carry_on);
        let arm_pointer = b.ins().iconst(types::I64, arm_address);
        let own_code = b.ins().func_addr(types::I64, own_function);
        let asked = b.ins().call(upgrade_ready, &[arm_pointer, own_code]);
        let ready = b.inst_results(asked)[0];
        let deopt_reason = deopt_code(b, DeoptReason::BackEdgeUpgradeReady);
        b.ins().brif(
            ready,
            deopt,
            &[BlockArg::Value(deopt_reason)],
            loop_top,
            &[],
        );
    }
    b.switch_to_block(go_on);
    let is_limit = b.ins().icmp_imm_s(IntCC::Equal, yld, 2);
    let deopt_reason = deopt_code(b, DeoptReason::BackEdgeLimitPending);
    b.ins().brif(
        is_limit,
        deopt,
        &[BlockArg::Value(deopt_reason)],
        preempt,
        &[],
    );
    Some(())
}

/// `Inst::MakeClosure` — a `(fn …)` literal (ADR-803). The callback runs the VM's own
/// `MakeClosure` arm, so this only has to put the world in the shape that arm expects: the `ncap` capture values staged on top of `roots` (where the VM's operand
/// stack leaves them), then one `brood_rt_make_closure(heap, out, inst)` call, then the fresh
/// closure read back from `out` as a `Handle`.
///
/// The callback allocates, and a capture-free literal's eighth sighting promotes it, so it is
/// treated as a safepoint with a non-tail call's two disciplines: every live `Handle` deeper
/// on the operand stack is spilled to a reserved frame slot first (`jit_spill_reserve` counts
/// `MakeClosure` as a producer, so the room exists), and the roots base is re-fetched after
/// the call (the staging `push_room` may have moved `roots`).
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_make_closure(
    b: &mut FunctionBuilder,
    stack: &mut Vec<Op>,
    spill_next: &mut usize,
    ncap: usize,
    inst: *const crate::eval::compile::Inst,
    spill_base: usize,
    call_spill_capacity: usize,
    frame: Frame,
    funcs: Funcs,
) -> Option<()> {
    let heap = funcs.heap;
    let below = stack
        .len()
        .checked_sub(ncap)
        .or_bail("operand-stack-underflow")?;
    for depth in 0..below {
        if matches!(stack[depth], Op::Handle(..)) {
            if *spill_next >= call_spill_capacity {
                return super::bail("mkclo-spill-exhausted");
            }
            let slot = spill_base + *spill_next;
            *spill_next += 1;
            store_op(b, slot as i64, stack[depth], frame);
            stack[depth] = Op::Slot(slot);
        }
    }
    // Pop the captures (the last in source order on top) and read every word BEFORE the
    // staging push: `push_room` may reallocate `roots`, so no slot read may follow it.
    let mut captures: Vec<Op> = Vec::with_capacity(ncap);
    for _ in 0..ncap {
        captures.push(stack.pop().or_bail("operand-stack-underflow")?);
    }
    captures.reverse(); // back to `names` order, the order the VM's arm reads them in
    let worded: Vec<[Value; 3]> = captures
        .iter()
        .map(|&capture| read_words(b, capture, frame))
        .collect();
    if ncap > 0 {
        let stage_n = b.ins().iconst(types::I64, ncap as i64);
        let room = b.ins().call(funcs.pushroom, &[heap, stage_n]);
        let stage_ptr = b.inst_results(room)[0];
        for (index, words) in worded.iter().enumerate() {
            let offset = (index * STRIDE as usize) as i32;
            b.ins()
                .store(MemFlagsData::trusted(), words[0], stage_ptr, offset);
            b.ins().store(
                MemFlagsData::trusted(),
                words[1],
                stage_ptr,
                offset + PAYLOAD_OFFSET as i32,
            );
            b.ins().store(
                MemFlagsData::trusted(),
                words[2],
                stage_ptr,
                offset + PAYLOAD_OFFSET as i32 + 8,
            );
        }
    }
    let out_addr = b.ins().stack_addr(funcs.ptr_ty, funcs.out_slot, 0);
    let inst_v = b.ins().iconst(funcs.ptr_ty, inst as i64);
    let call = b.ins().call(funcs.mkclo, &[heap, out_addr, inst_v]);
    let status = b.inst_results(call)[0];
    let roots_base = super::emit::load_roots_base(b, heap);
    b.def_var(frame.rb_var, roots_base);
    let cont = b.create_block();
    b.ins().brif(status, funcs.error, &[], cont, &[]);
    b.switch_to_block(cont);
    stack.push(handle_from_out_slot(b, funcs.out_slot));
    Some(())
}
