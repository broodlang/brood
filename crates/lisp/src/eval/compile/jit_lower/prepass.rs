//! Pre-lowering analysis for `jit_lower_arm_inner` — pure, Cranelift-free passes over
//! the arm's bytecode that produce the data the emit loop consumes: data in, data out,
//! no CLIF emitted.
#![cfg(feature = "jit")]
use super::*;

/// Block leaders + the operand-stack depth at each leader, by abstract interp over
/// `code`. A leader is ip 0, every jump target, the inst after a jump/self-call, and
/// the implicit `len` "Done" block. `depth[ip]` is the operand-stack height entering
/// the block at `ip` (`None` = unreachable). All subset stack values are 64-bit; a
/// comparison `I8` is consumed by the `JumpIfFalse` in its own block, so it never
/// crosses a boundary. Returns `(is_leader, depth)`, both length `len + 1`.
pub(crate) fn block_analysis(code: &[Inst], len: usize) -> (Vec<bool>, Vec<Option<i32>>) {
    // Callers here (`max_leader_depth`, sizing a reserve) may hand over a chunk that is
    // NOT in the subset, so an unmodelled opcode is ordinary; only the lowering, which
    // has passed the subset rule, treats one as a bug (`block_analysis_checked`).
    let (leaders, depth, _) = block_analysis_checked(code, len);
    (leaders, depth)
}

/// [`block_analysis`] plus the opcode the depth walk had NO model for, if it met one.
/// Breaking silently there would leave every leader past that instruction at `None` depth
/// (sized as 0 params) while the emit loop arrives with a deeper stack — an opaque Cranelift
/// verifier rejection. The subset rule and this model must agree instruction for
/// instruction; the caller bails by NAME when they do not.
pub(crate) fn block_analysis_checked(
    code: &[Inst],
    len: usize,
) -> (Vec<bool>, Vec<Option<i32>>, Option<&'static str>) {
    let mut unmodelled: Option<&'static str> = None;
    // ---- Block leaders: ip 0, every jump target, the inst after a jump, the `len`
    // "done" block. ----
    let mut is_leader = vec![false; len + 1];
    is_leader[0] = true;
    is_leader[len] = true; // the implicit Done block
    for (ip, inst) in code.iter().enumerate() {
        match inst {
            Inst::Jump(t) | Inst::JumpIfFalse(t) => {
                is_leader[*t] = true;
                if ip < len {
                    is_leader[ip + 1] = true;
                }
            }
            // SelfCall jumps back to the loop header (block 0); the inst after it
            // (if any) starts a new (unreachable) block boundary.
            Inst::SelfCall { .. } => {
                if ip < len {
                    is_leader[ip + 1] = true;
                }
            }
            // A `try` (ADR-891): its entry opens a block, so the operand depth there is known
            // (a frame handed to the VM mid-body rebuilds the handler from it), and its
            // handler is entered from the region's catch block.
            Inst::TryEnter { handler, .. } => {
                is_leader[ip] = true;
                is_leader[*handler] = true;
            }
            _ => {}
        }
    }

    // ---- Operand-stack depth at each leader (abstract interp; all subset stack
    // values are 64-bit-wide, and a comparison `I8` is always consumed by the
    // `JumpIfFalse` in its own block, so it never crosses a boundary). ----
    let mut depth: Vec<Option<i32>> = vec![None; len + 1];
    let mut work = vec![(0usize, 0i32)];
    while let Some((ip, d)) = work.pop() {
        if depth[ip].is_some() {
            continue;
        }
        depth[ip] = Some(d);
        let (mut cur, mut j) = (d, ip);
        loop {
            if j == len {
                break;
            }
            match &code[j] {
                Inst::Jump(t) => {
                    work.push((*t, cur));
                    break;
                }
                Inst::JumpIfFalse(t) => {
                    cur -= 1; // pop the condition
                    work.push((*t, cur));
                    work.push((j + 1, cur));
                    break;
                }
                Inst::SelfCall { argc } => {
                    // Pops argc new args, jumps back to the loop header (block 0).
                    work.push((0, cur - *argc as i32));
                    break;
                }
                Inst::Const(_) | Inst::Local(_) => cur += 1,
                // The handler starts at the height the body started at (ADR-891); the body
                // runs on. Closing a region moves nothing.
                Inst::TryEnter { handler, .. } => work.push((*handler, cur)),
                Inst::TryExit => {}
                // A global read pushes its resolved value.
                Inst::Global(_) | Inst::GlobalIc { .. } => cur += 1,
                // A **tail** call is terminal — control never falls through it (the arm
                // returns via the driver), so end the walk here. Leaving it as a fall-
                // through would propagate a bogus depth into whatever instruction follows
                // (dead code, or a sibling leader), corrupting that block's param count.
                Inst::Call { tail: true, .. } => break,
                // A non-tail call pushes one result and pops its operands.
                // For a free-global head (head=Some) the callee is resolved via the call IC
                // and is NOT staged on the operand stack — only the `argc` args are: net `1-argc`.
                // For a computed head (head=None) the callee IS staged below the args: net `-argc`.
                // So is a STAGED named head (KI-19): its `GlobalIc` pushed the callee ahead of
                // the args, and the emit loop consumes it as a computed callee. Counting it as
                // unstaged put every leader after such a call one deeper than the emit stack,
                // and the arm bailed at the join (`join-depth-mismatch`).
                Inst::Call {
                    argc, head, staged, ..
                } => {
                    cur += if head.is_some() && !*staged {
                        1 - *argc as i32
                    } else {
                        -(*argc as i32)
                    };
                }
                // Fused prims read their operands from frame slots / a literal, not the
                // operand stack: net push of 1 (unlike the generic `Prim2`'s pop-2-push-1).
                Inst::Prim2SlotSlot { .. } | Inst::Prim2SlotInt { .. } => cur += 1,
                Inst::Prim2 { .. } => cur -= 1, // pop 2, push 1
                // `first`/`rest`: pop the list operand, push the car/cdr — net 0.
                Inst::Prim1 { .. } => {}
                // `let`/`do` plumbing: a binder stores the top into a frame slot, a
                // non-final `do` form discards it — both pop one.
                Inst::Pop | Inst::SetLocal(_) => cur -= 1,
                // Pops its staged captures, pushes the closure.
                Inst::MakeClosure { names, .. } => cur += 1 - names.len() as i32,
                // `[a b …]`: pops its `n` elements, pushes the vector.
                Inst::MakeVector(n) => cur += 1 - *n as i32,
                // `{k v …}`: pops its `2n` operands, pushes the map.
                Inst::MakeMap(n) => cur += 1 - 2 * *n as i32,
                // `(table-put t k v)`: pops three, pushes the table handle.
                Inst::Prim3 { .. } => cur -= 2,
                other => {
                    // Not in the subset (the arm was pre-bailed) — or in it and missing
                    // here, which the caller turns into a named bail.
                    unmodelled = Some(crate::eval::compile::jit_plan::codegen::inst_opcode_name(
                        other,
                    ));
                    break;
                }
            }
            j += 1;
            if is_leader[j] {
                work.push((j, cur));
                break;
            }
        }
    }
    (is_leader, depth, unmodelled)
}

/// The body-weight gate for a self-recursive arm that also makes a tail call. A **tail**
/// call returns to the driver (outcome 4) to dispatch the callee — a native↔driver round
/// trip per hop that a `SelfCall` loop avoids — so the arm must do enough work per
/// activation to amortise it: at least `TAIL_CALL_MIN_WORK` arithmetic/list prims or
/// non-tail calls (a 2-op ping/pong body runs slower native than interpreted). An arm
/// with no tail call has no round trip, and a non-self-recursive one is a pure delegator
/// whose round trip is amortised over all of its callee's work; both pass.
pub(crate) fn tail_call_work_is_enough(code: &[Inst]) -> bool {
    const TAIL_CALL_MIN_WORK: usize = 4;
    let has_tail_call = code
        .iter()
        .any(|i| matches!(i, Inst::Call { tail: true, .. }));
    let has_self_call = code.iter().any(|i| matches!(i, Inst::SelfCall { .. }));
    if !(has_tail_call && has_self_call) {
        return true;
    }
    let work = code
        .iter()
        .filter(|i| {
            matches!(
                i,
                Inst::Prim1 { .. }
                    | Inst::Prim2 { .. }
                    | Inst::Prim2SlotSlot { .. }
                    | Inst::Prim2SlotInt { .. }
                    | Inst::Call { tail: false, .. }
            )
        })
        .count();
    work >= TAIL_CALL_MIN_WORK
}

/// How many spills the lowering makes at the safepoints in `code` — its non-tail calls and
/// closure literals — by walking the operand stack as the lowering does: an entry that holds
/// a handle ([`pushes_handle`]) and lies BELOW a safepoint's operands is spilled there, and is
/// a slot after, never spilled again. An entry carried into a block arrives as a slot or an
/// int (a block argument), so a block starts with nothing left to spill. `None` when the depth
/// model cannot place an instruction (one it does not model; such an arm bails before it
/// lowers), and the caller then keeps its other bound.
///
/// This is what keeps counting reads and constants as handle producers from widening every
/// frame that has them: a handle consumed before the next safepoint never sits below one, and
/// an int or a local below a call is no spill. The straight-line stack effects are
/// [`block_analysis_checked`]'s; were the two to disagree, the count would be short and the arm
/// would bail `call-spill-exhausted` at lowering, never corrupt.
///
/// [`pushes_handle`]: crate::eval::compile::jit_plan::pushes_handle
pub(crate) fn handles_below_safepoints(code: &[Inst]) -> Option<usize> {
    use crate::eval::compile::jit_plan::pushes_handle;
    let len = code.len();
    let (is_leader, depth) = block_analysis(code, len);
    let mut total = 0usize;
    // The operand stack, each entry `true` while it is a handle not yet spilled.
    let mut stack: Option<Vec<bool>> = None;
    // Pop `count` entries; `None` when the stack holds fewer (the depth model disagrees).
    fn pop(stack: &mut Vec<bool>, count: usize) -> Option<()> {
        let keep = stack.len().checked_sub(count)?;
        stack.truncate(keep);
        Some(())
    }
    // A safepoint with `operands` on top: spill every handle below them.
    fn spill_below(stack: &mut [bool], operands: usize) -> Option<usize> {
        let below = stack.len().checked_sub(operands)?;
        let spilled = stack[..below].iter().filter(|handle| **handle).count();
        stack[..below].fill(false);
        Some(spilled)
    }
    for (ip, inst) in code.iter().enumerate() {
        if is_leader[ip] {
            stack = depth[ip].map(|height| vec![false; usize::try_from(height).unwrap_or(0)]);
        }
        let Some(entries) = stack.as_mut() else {
            // Unreachable code (no predecessor reached it): it never runs, so it spills nothing.
            continue;
        };
        let handle = pushes_handle(inst);
        match inst {
            Inst::Jump(_) | Inst::SelfCall { .. } | Inst::Call { tail: true, .. } => {
                stack = None;
                continue;
            }
            Inst::JumpIfFalse(_) | Inst::Pop | Inst::SetLocal(_) => pop(entries, 1)?,
            Inst::Const(_) | Inst::Local(_) | Inst::Global(_) | Inst::GlobalIc { .. } => {}
            Inst::Call {
                argc, head, staged, ..
            } => {
                let operands = if head.is_some() && !*staged {
                    *argc
                } else {
                    *argc + 1
                };
                total += spill_below(entries, operands)?;
                pop(entries, operands)?;
            }
            Inst::Prim2SlotSlot { .. } | Inst::Prim2SlotInt { .. } => {}
            Inst::Prim2 { .. } => pop(entries, 2)?,
            Inst::Prim1 { .. } => pop(entries, 1)?,
            // A closure literal is a safepoint like a call (its callback allocates, ADR-803):
            // what sits beneath its captures is spilled across it.
            Inst::MakeClosure { names, .. } => {
                total += spill_below(entries, names.len())?;
                pop(entries, names.len())?;
            }
            Inst::MakeVector(count) => pop(entries, *count)?,
            Inst::MakeMap(count) => pop(entries, 2 * *count)?,
            Inst::Prim3 { .. } => pop(entries, 3)?,
            // A `try` keeps what sits beneath it for its handler, spilling each entry once
            // there (ADR-891) — counted apart, by `try_entry_depths`. They are slots after.
            Inst::TryEnter { .. } => entries.fill(false),
            Inst::TryExit => {}
            _ => return None,
        }
        // Everything that falls through leaves one result on top (a binder, a discard and a
        // branch's test leave none; a `TryEnter`/`TryExit` moves nothing).
        if !matches!(
            inst,
            Inst::JumpIfFalse(_)
                | Inst::Pop
                | Inst::SetLocal(_)
                | Inst::TryEnter { .. }
                | Inst::TryExit
        ) {
            entries.push(handle);
        }
    }
    Some(total)
}

/// May a decoded vector storage pointer (`Frame::slot_vec_cache`) stay valid across `inst`?
///
/// The pointer is into storage an allocation can move: a small vector's elements live in its
/// `local.vectors` slab slot, which a push grows, and a collection relocates. So only
/// instructions that provably neither allocate nor call keep it: frame traffic, an inline
/// atom, the fused element read itself (whose fallback, `brood_rt_vector_ref`, only reads),
/// `count` (`Heap::count_inline`, a read), a square root (one instruction, or a deopt), and
/// the arithmetic and comparison operators, which the lowering computes inline and deopts on
/// anything they cannot (an overflow, a ratio, a bignum) rather than allocate. Everything else — a call, a literal that builds,
/// a global read (which may load a module), `cons`, the table and map ops — clears it.
///
/// `count_calls` is the lowering's own (`Frame::count_calls`, ADR-811): an arm that re-tiered
/// with `count` a call runs Brood there, a safepoint like any call, and keeps nothing across it
/// (KI-439).
pub(crate) fn keeps_vector_storage(inst: &Inst, count_calls: bool) -> bool {
    let inline_operator = |op: &PrimOp| {
        matches!(
            op,
            PrimOp::Add
                | PrimOp::Sub
                | PrimOp::Mul
                | PrimOp::Lt
                | PrimOp::Le
                | PrimOp::Rem
                | PrimOp::Div
                | PrimOp::Quot
                | PrimOp::Max
                | PrimOp::Min
                | PrimOp::BitAnd
                | PrimOp::BitOr
                | PrimOp::BitXor
        )
    };
    match inst {
        Inst::Local(_) | Inst::SetLocal(_) | Inst::Pop => true,
        Inst::Const(ConstVal::Atom(_)) => true,
        Inst::Prim1 {
            op: PrimOp1::Count, ..
        } => !count_calls,
        Inst::Prim1 {
            op: PrimOp1::Sqrt | PrimOp1::Abs,
            ..
        } => true,
        Inst::Prim2 {
            op: PrimOp::VectorRef,
            ..
        }
        | Inst::Prim2SlotSlot {
            op: PrimOp::VectorRef,
            ..
        }
        | Inst::Prim2SlotInt {
            op: PrimOp::VectorRef,
            ..
        } => true,
        Inst::Prim2 { op, .. } | Inst::Prim2SlotSlot { op, .. } | Inst::Prim2SlotInt { op, .. } => {
            inline_operator(op)
        }
        _ => false,
    }
}

/// Whether a `SetLocal`'s store into the frame can be left out, because every read of the
/// binding is answered from registers and nothing else will look. See [`binding_stores`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BindingStore {
    /// The frame must hold the value.
    Needed,
    /// Not needed for an unboxed number. Some read pushes the slot as an operand, which for a
    /// number is its register, but for a boxed value would be a reference to the frame.
    NotForNumbers,
    /// Not needed whatever the value: every read is a fused one, made where it stands.
    NotNeeded,
}

/// For each `SetLocal`, whether the frame has to hold what it binds. (`Needed` at every other
/// instruction.)
///
/// The frame is read by native code, by the VM after a deopt or a preempt, and by the
/// collector. A deopt resumes at ip 0 or just after the last instruction that checkpointed (a
/// call, a `table-put`, a store over an earlier binding: `slot_rewrites`), so the VM makes a
/// binding again before it reads it unless a checkpoint falls between the store and a read.
/// The store is left out when, going forward from it,
///
///   * every read comes in the same straight-line run, before the first instruction that may
///     checkpoint, call or collect (`keeps_registers` is false of it, or it rewrites a slot);
///   * and nothing after the run reads the slot before it is bound again.
///
/// The collector then finds in the slot what was there before: nil, or an older value, which
/// it has kept up to date. A chunk with a `try` stores every binding: its handler is entered
/// from anywhere in the body.
pub(crate) fn binding_stores(
    code: &[Inst],
    is_leader: &[bool],
    slot_rewrites: &[bool],
    keeps_registers: impl Fn(&Inst) -> bool,
) -> Vec<BindingStore> {
    let mut stores = vec![BindingStore::Needed; code.len()];
    if code
        .iter()
        .any(|inst| matches!(inst, Inst::TryEnter { .. }))
    {
        return stores;
    }
    for (start, inst) in code.iter().enumerate() {
        let Inst::SetLocal(slot) = inst else {
            continue;
        };
        if slot_rewrites[start] {
            continue; // the store is itself a checkpoint: a resume there reads the slot
        }
        let mut found = BindingStore::NotNeeded;
        let mut checkpointed = false;
        let mut ip = start + 1;
        stores[start] = loop {
            if ip == code.len() {
                break found;
            }
            // The end of the run, or an instruction that leaves it: what follows must not
            // read the binding.
            let leaves = matches!(
                code[ip],
                Inst::Jump(_)
                    | Inst::JumpIfFalse(_)
                    | Inst::SelfCall { .. }
                    | Inst::Call { tail: true, .. }
            );
            if is_leader[ip] || leaves {
                break if reads_before_binding(code, ip, *slot) {
                    BindingStore::Needed
                } else {
                    found
                };
            }
            if matches!(&code[ip], Inst::SetLocal(bound) if bound == slot) {
                break found;
            }
            let checkpoints_here = !keeps_registers(&code[ip]) || slot_rewrites[ip];
            if reads_slot(&code[ip], *slot) {
                if checkpointed || checkpoints_here {
                    break BindingStore::Needed;
                }
                if matches!(code[ip], Inst::Local(_)) {
                    found = BindingStore::NotForNumbers;
                }
            }
            checkpointed |= checkpoints_here;
            ip += 1;
        };
    }
    stores
}

/// Does `inst` read frame slot `slot`?
fn reads_slot(inst: &Inst, slot: usize) -> bool {
    match inst {
        Inst::Local(read) => *read == slot,
        Inst::Prim2SlotSlot { slot_a, slot_b, .. } => *slot_a == slot || *slot_b == slot,
        Inst::Prim2SlotInt { slot_a, .. } => *slot_a == slot,
        _ => false,
    }
}

/// Can control starting at `from` read `slot` before a `SetLocal` binds it again?
fn reads_before_binding(code: &[Inst], from: usize, slot: usize) -> bool {
    let mut seen = vec![false; code.len()];
    let mut work = vec![from];
    while let Some(start) = work.pop() {
        let mut ip = start;
        while ip < code.len() && !seen[ip] {
            seen[ip] = true;
            if reads_slot(&code[ip], slot) {
                return true;
            }
            match &code[ip] {
                Inst::SetLocal(bound) if *bound == slot => break,
                Inst::Jump(target) => {
                    ip = *target;
                    continue;
                }
                Inst::JumpIfFalse(target) => work.push(*target),
                Inst::SelfCall { .. } => {
                    ip = 0;
                    continue;
                }
                Inst::Call { tail: true, .. } => break,
                _ => {}
            }
            ip += 1;
        }
    }
    false
}

/// For each instruction, whether it is a fused `(nth slot k)` that opens a run reading the
/// same slot's vector again — a destructuring `let`, or `(nth v 0)` … `(nth v 2)` written
/// out — before the run ends (a leader, an instruction [`keeps_vector_storage`] does not
/// vouch for, or a store to the slot). Those reads decode the storage once and the rest of
/// the run reuses it; a lone read keeps its own inline path, so a single `(nth v 0)` costs
/// what it did. Indexed by ip, length `code.len()`.
pub(crate) fn vector_reads_reused(
    code: &[Inst],
    is_leader: &[bool],
    count_calls: bool,
) -> Vec<bool> {
    let read_slot = |inst: &Inst| match inst {
        Inst::Prim2SlotInt {
            op: PrimOp::VectorRef,
            slot_a,
            ..
        } => Some(*slot_a),
        _ => None,
    };
    let mut reused = vec![false; code.len()];
    for (start, inst) in code.iter().enumerate() {
        let Some(slot) = read_slot(inst) else {
            continue;
        };
        for (ip, next) in code.iter().enumerate().skip(start + 1) {
            if is_leader[ip] || !keeps_vector_storage(next, count_calls) {
                break;
            }
            if matches!(next, Inst::SetLocal(target) if *target == slot) {
                break;
            }
            if read_slot(next) == Some(slot) {
                reused[start] = true;
                break;
            }
        }
    }
    reused
}
