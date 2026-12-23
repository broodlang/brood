# Plan — the post-JIT single-threaded compute frontier

> **Removed levers.** The A/B and experiment flags this file's measurements cite —
> `BROOD_XADMIT`, `BROOD_MKCLO`, `BROOD_XCALL`, `BROOD_FLOAT_VETO`, `BROOD_NO_INLINE`,
> `BROOD_NO_LEAF_INLINE`, `BROOD_NO_PARTIAL_LEAF`, `BROOD_NO_FLOAT_GLOBAL`,
> `BROOD_XADMIT_MAX_NSLOTS`, `BROOD_VM`, `BROOD_NO_JIT` and others — were removed 2026-10-09;
> what they defaulted to is now unconditional. The exception is `BROOD_MONO`: ability
> devirtualization, opt-in when this file was written, is now always on (KI-223). The engine
> knob is `BROOD_TIER=0|1|2`; `brood --debug-flags` lists what exists. The measurements stand as the record of what was decided and why.

> **Note on the background docs cited below.** `jit-tier2.md`, `jit-stage1.md`,
> `value-repr.md` and `frame-representation.md` were trimmed in `fdce5400` once the work
> they planned had shipped. Their conclusions are folded into this file, the ADR that
> cites them, or the source; the full text is recoverable from git history
> (`git show fdce5400^:docs/<name>.md`).

> ## Standing at v0.50.0 (2026-11-06) — levers built or dropped since the sections below
>
> The dated sections stay as written. Where one still names an open lever, this is its state:
>
> - **The native call protocol (§7.5, the "X-register convention").** Scoped in
>   [`call-convention.md`](call-convention.md). Rungs A0, A1 and half of A4 landed; A2, A3 and
>   C1 did not, and that file's header says what is true of each.
> - **The receive as an exit point / OSR (§7.3).** OSR was never built. ADR-410 took another
>   route: an arm that receives at its head runs native and parks by a capture at ip 0, so a
>   server loop is no longer `hosts-receive`-refused (`ring` −19.4%, `pingpong` −7.3%). A loop
>   that does work before its `receive` still stays on the VM.
> - **The matcher activation and the per-receive `hof_resolve` (§7.3).** ADR-409 matches simple
>   patterns in the kernel, with no closure and no Brood call per scanned message. A guarded
>   `receive` keeps the closure.
> - **Computed-head calls from native code (the `pipeline` lever below).** ADR-406 memoises the
>   resolve per closure instance and ADR-408 runs a thin wrapper's compiled body. Neither touches
>   the interpreter's `dispatch` computed-head branch, the lever as first named.
> - **Per-`try` closures (`errors-deep`).** The body runs inline in the driver (`Inst::TryEnter`,
>   ADR-400).
> - **Unboxed arrays.** Set aside, measured: see the design note below.

> ## Standing at 2026-12-23 — the gap to .NET is tier-1's code before it is the `Value` (ADR-1008)
>
> Three rows written in C under Brood's own rules (24-byte tagged values, slab handles, every
> check, a fresh vector per body per step, the reduction poll) and compiled with gcc, in
> instructions per unit of work:
>
> | | Brood then | Brood now | Brood's rules, gcc | .NET | C |
> |---|---|---|---|---|---|
> | `loop`, per pass | 29.2 | 15.6 | 7.1 | 5.0 | 2.0 |
> | `matmul`, per inner step | 140.9 | about 118 | 33.3 | 10.1 | 8.1 |
> | `nbody`, per pair | 1265 | about 1070 | 130 | 66 | 36 |
>
> So the representation is 1.4 to 3.3 times of the gap and the code tier-1 emits was 4 to 10
> times. This corrects the 2026-07-01 "near the JIT floor" reading below, which had tested the
> frame stores alone. ADR-1008 lists the nine changes that took the first step and their
> measurements.
>
> **What is left, in the arm that holds half of `nbody` (`newvel`),** by share of the
> instructions it runs: guards 19 % (each float read out of a vector checks its tag, each
> arithmetic operator both operands), spills 17 %, frame stores 14 % (a `let`-bound number is
> written to the frame, three words, so a deopt can see it), heap loads 12 %. No one of them
> is the cost.
>
> **Next, in order of what they are worth:**
>
> 1. *Prove a kind once a run, not once a read*: a vector the run has seen hold floats, an
>    operand already checked. Every float row.
> 2. *Write `let`-bound numbers to the frame on the deopt path*, not the passing one. The
>    riskiest: it changes what the frame holds mid-run.
> 3. *Twins for the other fallbacks* (`first`, `rest`, `empty?`, the table reads), once it is
>    known per arm whether the fallback is rare. Where it runs every pass a twin costs more
>    than it saves, which is why ADR-1008 left them.
> 4. *The same two assembly shims for aarch64.* Until then only x86-64 keeps a loop's values
>    in registers across its poll.
>
> **Open:** `collatz` runs a quarter fewer instructions in the same time (a division each
> pass may be the whole row; not measured). A global rebound from an int to a float costs one
> re-lower, and the loop then runs 1.6 times what it did before ADR-1008, its accumulator
> boxed by the re-profile (KI-436, whose twenty-fold half is fixed). The C programs are in
> brood-benchmarks, `docs/brood-rules-c/`. Reaching .NET on `nbody` still wants one of the two parked bets: packed float
> vectors with reuse in place, or an optimizing tier.

> ## 📐 DESIGN NOTE (2026-10-25) — `matmul`'s gap is shared-region reads, not boxing
>
> The queue item **"Unboxed arrays (`matmul` — boxed 24-byte `Value` array reads)"** below assumed
> the cost was the boxed cell. A `perf` profile of `matmul` at n=175 (1.61G instructions,
> cubic part dominant: n=350 is 6.4×) says otherwise:
>
> | symbol | cycles |
> |---|---|
> | `brood_jit_arm_5` (`dot`, native) | 25.9% |
> | `exec_chunk` | 14.1% |
> | `Heap::vector` | 14.0% |
> | `brood_rt_vector_ref` | 9.2% |
> | `Heap::code_gen_ref` | 8.4% |
>
> **31% is element reads leaving native code.** `a` and `b` are `def`'d globals, so they live in
> the shared RUNTIME region, and `inline_vec_ref` (`jit_lower/emit.rs`) indexes only LOCAL
> vectors: a PRELUDE/RUNTIME handle takes the `brood_rt_vector_ref` FFI, because the shared slabs
> are chunked `boxcar::Vec`s with no single base. Each read then pays the callback, the region
> dispatch in `Heap::vector`, and `code_gen_ref`'s generation-version check. `matmul` is integer
> code, so unboxed float storage would not touch it, and an unboxed element store behind the same
> FFI would save almost nothing.
>
> **Order of work, then:**
>
> 1. ✅ **DONE 2026-10-25 — `matmul` −20.4% (`make ab --floor`), instructions 1.61G → 1.21G;
>    the three callback symbols are gone from its profile.** **Inline shared-region vector reads.** `boxcar`'s bucket for index `i` is computable: in
>    0.2.14 (`SKIPPED_BUCKETS = 5`, `buckets.rs`) it is `⌊log2(i + 32)⌋ − 5`, at offset
>    `i + 32 − 2^⌊log2(i + 32)⌋`, one `lzcnt` and a shift. So native code can
>    index a RUNTIME vector given a per-generation bucket-base table. Publish that table the way
>    `brood_rt_vec_nursery_base` published the LOCAL base (a load from the heap since ADR-1008), re-read after a safepoint, and guard it
>    with the generation version `code_gen_ref` already keeps. Expected: most of the 31%.
>    Measure on `matmul`, `nqueens` and `sieve` (all read `def`'d vectors in hot loops).
> 2. ⏸ **SET ASIDE 2026-10-26, measured — the premise does not hold.** A `Float` is immediate in
>    the 24-byte `Value`, so there is no float box on read; `mandelbrot` reads no vectors;
>    `nbody`'s ~180 element reads a step are L1-resident, where a tag check is ~1% of the step;
>    `matmul`'s strided column read misses L1 at 24 or 8 bytes a cell alike. And every one of
>    ~174 `heap.vector(id)` readers takes a `&[Value]` slice a packed store cannot hand out. What
>    `nbody` did need was `(vector a …)` compiling to `MakeVector` (−10.7%, devlog 2026-10-26).
>    The original item follows. **Then** unboxed element storage, where it still pays: a vector whose elements are all
>    `Int` or all `Float` could keep them as packed 8-byte words, chosen at construction (as V8's
>    elements kinds are) and invisible to Brood. It stays one `Value` kind, fully immutable
>    (ADR-026: a fresh vector per update, no mutable buffer), so the type lattice and
>    `docs/types.md`'s compatibility contract do not move. It pays for memory bandwidth (24 → 8
>    bytes a cell) and for the float box on read, so `nbody`/`mandelbrot`-shaped code is the
>    target, and only once reads are inline.
> 3. Not this: a new user-visible `f64vector` kind. It is a second vector API, a new `Value` tag
>    for every primitive and the checker to learn, for what (2) gives transparently.
>
> Raising the leaf inliner's limits was measured on the same day and buys nothing (every row
> noise at body 48 / 12 blocks), so it is not on this list.

> ## ✅ CLOSED (2026-07-27) — the KI-14 guard cost is recovered; the named suspect was wrong
>
> The regression this block was opened for (**`fib` 57 → 75 ms, `pfib` 165 → 218 ms**, bisected to
> `f11f4cb`) is **fixed**: `fib` 88 → 74 ms and `pfib` 252 → 202 ms on a same-session A/B, which is
> parity with a build that has the guard removed entirely (73 / 199 ms). The guard keeps every bit
> of its teeth — `tests/jit_deep_recursion_test.blsp` passes unchanged, at unchanged wall time.
>
> **The lever named here was the wrong one, and the measurement said so immediately.** The
> hypothesis was that `stamp_stack_limit`'s `stacker::remaining_stack()` probe on every
> `jit_run_fast_link` was the cost. Hoisting it to the outermost native entry (plus a quantum-start
> stamp in `Process::drive`, since worker stack bases differ) measured **exactly zero on `fib`** —
> because `fib` runs on the **i64 register worker**, which recurses natively and never touches a
> fast link. A build with both prologue guards deleted recovered the full 16 ms, which located the
> cost precisely: the **per-frame prologue check**, not the stamp.
>
> Attributing *within* the prologue took three more one-line builds, and none of the obvious
> suspects was it — dropping the frame-address probe saved ~0, dropping the `limit` load saved ~2 ms,
> dropping the redundant `limit != 0` test saved 5. What cost the remaining ~11 ms was simply having
> **two** tests per level instead of one: the byte check ran *alongside* the old frame-count cap
> (`I64_DEPTH_LIMIT`), and `over_count | over_bytes` is a second compare on every level of a 30 M-call
> recursion. Deleting the count cap — which the byte check subsumes, and which was itself the thing
> KI-14 proved wrong — recovers all of it. The wrapper now refuses the register worker outright when
> the limit is `0` (probe unavailable), which is the case the count cap had been covering.
>
> **The stamp hoist was kept anyway**, on its own measurement rather than the one it was proposed
> for: it is worth ~5% on `bintree` (130 → 124 ms, best-of-15), the fast-link-heavy row, and nothing
> anywhere else.
>
> Method note worth keeping: every step here was a separately-built binary and a best-of-N A/B, and
> **the first two hypotheses were both wrong**. The cost of a wrong guess was ~16 s of build each,
> which is why guessing was cheap and reasoning was not.
>
> Still unmeasured, inherited from this block: whether the now-unconditional `stack_headroom_ok()`
> in `jit_dispatch_call` matters. It is on the slow call path, so probably not.
>
> ---

> ## ⏯ RESUME HERE (2026-07-24) — allocation frontier re-profiled; premise corrected
>
> Picking up the "allocation / GC frontier" item (`bintree` + `nqueens`, the two worst compute
> rows). **The stale framing was wrong and is now fixed:** the ROADMAP said these "run
> interpreted (~39×/187× behind the fastest)". They do **not** — both are cleanly JIT'd (`jit_deopt=0`),
> and the real gap is ~9.5×. `Cons` and small `MakeVector` are admitted to the JIT subset
> (`chunk_in_jit_subset`, `jit_plan.rs` — it moved out of `jit_lower.rs` in ADR-221), so
> structure-building arms lower and win.
>
> **Verified current numbers** (fresh `--bin brood` build; `make`-installed harness N):
>
> | bench | tree-walker | VM (no JIT) | VM+JIT | vs fastest (last archived run) |
> |---|---|---|---|---|
> | `bintree` N=200 | 8508 ms | 422 ms | **~119 ms** | 9.8× behind the fastest (10.4 ms), 6/7 |
> | `nqueens` N=10 | 3866 ms | 286 ms | **~100 ms** | 9.5× behind the two fastest (8.7/9.0 ms), 5/7 |
>
> JIT gives ~3.5× / ~2.9× over the plain VM. **`BROOD_GC_FLOOR` sweep: raising the nursery floor
> makes both *slightly slower* (bintree 118→138 ms), never faster** — so this is NOT
> GC-frequency-bound; it's allocation *volume* + dispatch. Nursery tuning is a dead end here.
>
> **Measured hotspots (`--features perf-stats`, `BROOD_PERF_STATS=1`). The spike's verdict is a
> NEGATIVE result — both rows already run at/near their JIT ceiling; there is no sound quick win:**
> - **`bintree` — 100% native, pure escaping allocation.** `vm_apply=48` (≈zero VM),
>   `jit_link_done=3.24M`, `jit_deopt=0`. `alloc=876,789` — ≈819K are the `[left right]`
>   `MakeVector(2)` per internal node (2^12−1 × 200; ~39 MB churned/run). The nodes are **returned
>   from `make` and walked later by `check`** → they **escape** → JIT escape analysis / scalar
>   replacement is **inapplicable**. Floored by the boxed 24-byte `Value` (48 B/node). The only
>   lever is a **narrower cell representation** — invariant-risky (a new `Value` kind, brushes the
>   NaN-boxing line §2 explicitly rejects) — or accepting the cap.
> - **`nqueens` — the step lambda already runs NATIVE; no stuck slow path.** The `reduce` step
>   lambda (`arm 12 <closure>`, confirmed in the `BROOD_JIT_DUMP_IR` dump at N=10) DOES JIT-compile
>   and runs native via the HOF fast-frame. Proof: `BROOD_NO_HOF=1` (force it off the HOF path) makes
>   `jit_apply_fast` jump **62 → 341,801** (it just moves to the dispatch fast-frame) and is *slower*
>   (119 vs 102 ms) — the fast paths are engaged and helping. The `vm_apply=42,617` is a **minority**
>   (native completions are in the hundreds of thousands: `jit_link_done=681,893`), `jit_deopt=0`.
>   Residual gap is allocation + inherent per-element overhead, not a dispatch bug.
>   **(Correction: an earlier draft of this block claimed nqueens was "capturing-closure dispatch
>   bound, stuck on the slow trampoline" and proposed a `!capture_names` fast-link fix. That was
>   wrong — the lambda is not stuck; it runs native. Disregard that lever for nqueens.)**
>
> **Conclusion for this push — do NOT sink effort here as a quick win.** Both rows are already
> JIT-native on their hot paths (bintree entirely; nqueens' lambda + safe?/solve). The ~9.5× gap is
> the boxed-24-byte-`Value` allocation floor + GC churn — the "foundational, multi-session bet with
> capped payoff, will not reach .NET/Node on raw numeric throughput" §4 always described. The only
> real lever is:
> 1. **`bintree` narrower-repr** — spends a core invariant (new `Value` kind / representation), for a
>    capped payoff. **Defer** — needs an explicit decision to spend an invariant; not a quick win.
> 2. **Escape analysis** — deprioritized: bintree's cells escape; nqueens has no stuck allocation.
>
> Better ROI lives elsewhere (JIT Stage-4 RUNTIME-compaction survival; closure-arm inlining) — see
> `ROADMAP.md` VM & JIT. Reprioritize unless the narrower-repr invariant spend is explicitly wanted.
>
> `perf record` was unavailable when this block was written (`perf_event_paranoid=4`), so the
> `BROOD_PERF_STATS` counters above were the substrate. **That changed on 2026-08-14:**
> `kernel.perf_event_paranoid=1`, and `perf record` works — see the 2026-08-14 profile in the
> `pipeline` entry of the benchmark repo's `FRONTIER.md`. Note `release-fast` sets `strip = true`,
> so a profiling build needs `CARGO_PROFILE_RELEASE_FAST_STRIP=false
> CARGO_PROFILE_RELEASE_FAST_DEBUG=line-tables-only make release-brood` (same codegen, symbols
> kept). Kernel frames stay unresolved (restricted kallsyms); user space is what matters.

> ## ⏯ RESUME HERE (2026-07-02) — unboxed-register JIT + HOF fast path shipped
>
> The big lever since 2026-06-20 (full play-by-play in `docs/devlog.md`, 2026-07-02): an
> **unboxed-register JIT calling convention** for int-/float-only recursive arms. A `fib`-class arm
> lowers to a compact worker `fn(a0..aN: i64|f64, depth, ovf) -> …` (`jit_lower_i64_arm` in
> `eval/compile/jit_lower.rs`) that recurses with args/results in **registers** — no boxing /
> roots-staging / fast-link dispatch at the recursive call boundary (the Increment-0 profile showed
> that protocol is ~55% of `fib`). Overflow-checked int → deopt to BigInt; float has no overflow
> (IEEE inf/NaN valid); covers multi-arg, `let`/`do`, rem/quot/bitwise (int) and `+ - * /` (float); a
> native-depth cap deopts deep recursion to the boxed path. Always on (its opt-out flag was removed 2026-12-13).
> Fuzz-hardened: ~1600 chaotic int+float differential programs + boundary torture + concurrency/
> GC_STRESS, **0 bugs**; regression guard `tests/unbox_torture_test.blsp`.
> - **`fib` 227→~52 ms (5th→2nd, beats Node and the actor runtime); `pfib` N=31 847→~152 ms (5th→2nd, 1.3× off .NET).**
> Also shipped: a **HOF closure-call fast path** (`range_reduce` caches the step closure's arm once →
> `nqueens` ~9%; `BROOD_NO_HOF`), and **`let*` removed** (Brood's `let` is already sequential).
>
> - **Standings** (single-thread aggregate compute vs fastest): .NET 1.0× · Node 2.6× ·
>   **Brood 3.0× (3rd of 7)** · actor runtime 3.7× · Clojure ~8× · Ruby 11.7× · Python 26.9×.
>   Up from **6.0× / 4th** at 2026-06-20. Also fixed the `pfib` parallel-scaling cascade (per-process
>   fast-link invalidation + shared inlined native) — green scheduling now ~93% of the machine ceiling.
>
> - **Next levers** (profiled; the detail lived in the since-retired `todo.md` — see git
>   history before 2026-10-15):
>   1. ~~**Capturing-closure fast-link / lean HOF call**~~ — **KILLED for `pipeline` by profiling,
>      2026-07-03. Do not re-attempt on this evidence.** The lever as written ("`eduction`'s
>      transducer step closures capture → `vm_call_ic_fast_link` bails on
>      `!capture_names.is_empty()` → dispatch fallthrough; drop the bail") named the wrong path.
>      That bail is on the **elided free-global in-IR fast-link**, and `perf` measured that path at
>      **0% of pipeline**: a transducer step is a **computed head** (a captured `rf`/`f`), so it
>      never reaches the elided fast-link at all. The "Increment-0 confirmed GO" note was a
>      *ceiling* measurement (how much the row could theoretically give), not a confirmation that
>      the proposed mechanism was on the row's hot path — it was wrong about the mechanism.
>      Separately, both JIT fast frames now **fill** capture slots from the captured env rather
>      than refusing a capturing arm (`jit_runtime.rs`'s native→native link and `hof_apply_native`
>      in `compile.rs` — verified present 2026-08-14), so there is no bail left to drop.
>      **What shipped instead** was `hof_apply_native` (jump the step arm's installed native
>      directly, skipping `vm_apply`→`vm_run_bc`): **`nqueens` ~18%**, and **`pipeline` flat** —
>      which is the datum that redirected this lever. Pure computed-head arm-caching was killed in
>      the same pass (~1–6%: `vm_cache` is already FxHash-keyed, so the residue is the `arm_for`
>      scan + an `Arc` clone, and `push_frame` does the same slot+capture work a fast frame would).
>      **The open lever for `pipeline`** is therefore the **VM `dispatch` computed-head branch**
>      (19.7% self at N=10M) + **`push_frame` (11.5%)** — give that path its own fast frame, as
>      `jit_dispatch_call` already has. Riskier core-dispatch change; profile before building.
>   2. **Unboxed arrays** (`matmul` — boxed 24-byte `Value` array reads; profile: `vector_ref` ~14%).
>      The "monomorphic → unboxed" theme applied to *storage*.
>   3. Interpreter/dispatch cost still bounds every un-JIT'd row.

> ## ⏯ RESUME HERE (2026-06-20, historical) — current perf state + 5-item work queue
>
> The newest work is the **JIT call-dispatch + loop-overhead** round (full play-by-play in
> `docs/devlog.md`, entries 2026-06-18/19). Status:
>
> - **SHIPPED + default-on:** the **in-IR call fast-link** (Technique A increment 1 — a JIT'd
>   non-tail free-global call epoch-guards a flat `#[repr(C)]` mirror of the call IC in IR and
>   calls `brood_rt_fast_frame`, skipping the IC probe + `RefCell` borrow; **fib ~20%**), gated by
>   `BROOD_JIT_ICALL` (now **default-on**, `BROOD_NO_JIT_ICALL=1` opts out). Plus two back-edge FFI
>   eliminations on self-tail loops: raw-load the global epoch (`brood_rt_global_epoch_ptr`) and
>   skip the `brood_rt_tick` preemption poll in non-capture mode (`brood_rt_in_capture`, read once at
>   entry — capture-mode path unchanged). **`loop` 0.14→0.09 s (~36%).** All gated: jit.rs 28/28,
>   differential, nest 2161, preemption/reductions/work-stealing, GC-stress+verify.
> - **NO-GO — do NOT re-attempt:** Technique A **increment 2** (full in-IR frame setup —
>   `#[repr(C)] RootStack` + in-IR `len`/nil-fill/depth/`call_indirect`). Implemented + correct but
>   ~5% SLOWER than the `brood_rt_fast_frame` FFI. **The FFI boundary is not the bottleneck** — LLVM
>   compiles the frame work better than hand-emitted Cranelift IR. Reverted. The dispatch lever is
>   mined out at increment 1.
> - **Standings (full 7-language `brood-benchmarks` run, single-thread aggregate compute vs the
>   fastest):** .NET 1.0× · Node 2.7× · actor runtime 3.5× · **Brood 6.0× (4th of 7)** · Ruby 11.9× ·
>   Clojure 18.2× · Python 27.3×. Brood wins `strings` + `http`; ~18 MB base RSS; ~26 ms startup.
> - **SHIPPED 2026-06-19 — `%map-int-add` + JIT GC safepoint:** `wordcount` 810→**470 ms** (~42%).
>   `(%map-int-add m k delta)` fuses `(assoc m k (+ (get m k 0) delta))` into one CHAMP trie walk.
>   Added GC safepoint in `jit_dispatch_call`'s slow-path `Ok(v)` arm — roots `v` before
>   `heap.collect`, fixing the 1770 MB RSS regression that plagued the JIT path for native callees.
>   wordcount gap: ~31× → ~13× off the fastest.
> - **SHIPPED 2026-06-19 — `nil?`/`pair?`/`empty?` as native builtins + PrimOp1::IsNil/IsPair:**
>   bintree 383→230 ms (−40%), nqueens 504→320 ms (−36%). These predicates were Brood closures;
>   every call pushed a BcFrame (~100–150 ns). As native builtins `dispatch()` returns `Step::Done`
>   inline — no BcFrame. `nil?`/`pair?` also compile to `Prim1::IsNil`/`IsPair` (single tag-check),
>   eliminating all dispatch overhead for compiled arms. `chunk_walks_structure` updated to only gate
>   on `First`/`Rest` (heap deref), not `IsNil`/`IsPair` (tag-only). **7.7× → 7.0×** overall.
> - **SHIPPED 2026-06-19 — lift `chunk_walks_structure` gate + fix Prim2SlotInt VectorRef:**
>   bintree 241→**116 ms** (−52%, 2.3× speedup). The gate was correct pre-fast-link (JIT `check`'s
>   recursive calls cost same as VM's BcFrame then), but now fast-link makes JIT→JIT calls ~35–40 ns
>   vs ~150 ns BcFrame — so two-call structure-walking arms gain. Also fixed: `Prim2SlotInt { VectorRef }`
>   (constant-index `nth`) was bailing with `return None`; now materialises the integer index as a
>   Value word-triple and calls `vector_ref`. Deleted `chunk_walks_structure` (dead code). **7.0× → 6.1×**
>   (sum aggregate). nqueens flat (safe? was already JIT-compiled, no VectorRef).
> - **SHIPPED 2026-06-19 — `PrimOp1::IsEmpty`:** nqueens 321→**166 ms** (−48%, 12.5× → 7.4× behind
>   .NET). `empty?` was a native builtin (no BcFrame), but JIT arms still emitted `brood_rt_call_slow`
>   (~150 ns/call). `safe?` calls `empty?` once per list iteration → O(n²) FFI calls in the inner
>   loop. `IsEmpty` emits: read tag byte; `is_nil = (tag == 0)`; `is_pair = (tag == TAG_PAIR)`;
>   `brif(is_nil|is_pair, cont, deopt)` — deopt for Vec/Str/Map (need heap length); push
>   `Op::Int(is_nil)`. Also VM inline paths (single-eval + bytecode-compiled). **6.1× → 6.0×**
>   aggregate (nqueens is 1 of 15 compute benchmarks; geomean barely moves).
> - **SHIPPED 2026-06-19 — register-carry for loop-carried Int params:** loop 60→**38 ms** (−37%),
>   collatz 359→**320 ms** (−11%). Pure-arithmetic self-tail loops carried all loop state through
>   `roots` slots — every read of a loop-carried integer emitted a tag-check + 2 memory loads.
>   Fix: declare Cranelift `Variable`s for slots `0..carry_argc` (phi-node SSA), `def_var` once at
>   entry and at each SelfCall back-edge, `use_var` in `load_slot_int`. Zero memory ops, zero
>   branches per carry slot. Eligibility: `int_carry_eligible` (SelfCall, no non-tail Calls, no
>   Cons/MakeVector/First/Rest) + all carry slots profiled as `TAG_INT` (critical — `!= TAG_FLOAT`
>   was a latent bug that would deopt vector-param functions on every call). Aggregate: **6.0×
>   (unchanged)** — dominated by wordcount/fib; per-benchmark improvements are real.
> - **SHIPPED 2026-06-20 — float register-carry + F64 SSA value cache:** mandelbrot 224→**204 ms**
>   (−9%), 3rd of 7. Float carry extends `carry_vars` to `Vec<(Variable, is_float)>` — slots
>   profiled TAG_FLOAT get an F64 Cranelift Variable (entry: tag-check + bitcast i64→f64; back-edge:
>   `def_var` with new F64; reads: `use_var` — no memory ops). F64 SSA cache
>   (`slot_f64_cache: RefCell<Vec<Option<Value>>>`) covers let-bound floats not in carry params:
>   `store_op(Op::Float(v))` stashes `v`; `as_f64(Op::Slot(k))` returns it directly. Eliminated
>   4 full tag-check+load+bitcast sequences per inner iteration for `nx²`/`ny²`. Key safety note:
>   `slot_float[k]` is NOT safe to skip tag-checks (single-pass, cross-branch contamination caused
>   a real test failure); only the cache (populated on the actual store path) is safe.
>   Aggregate: **6.0× (unchanged)** — mandelbrot is one of 15 compute rows.
> - **SHIPPED 2026-06-20 — 2-level Brood-level self-recursive body inlining:** fib 532ms (no-inline)
>   → **277 ms** (−48% vs baseline, best of 3). `inline_self_calls` is run twice in both
>   `self_inline_probe` and `rederive_inlined_body` (probe and rederive must be identical). Level-1
>   inlines the 2 non-tail self-calls from the original fib body; level-2 inlines the 4 external
>   calls left over — each using the original body as template and a continuing `next_block` counter
>   so slot ranges are disjoint. Guard: after level-1 `node_count(body) > SELF_INLINE_MAX_BODY`
>   prevents level-2 for already-large bodies. `node_touches_heap` keeps bintree/sort-walk at
>   level-1 (no regression). Debug: `BROOD_INLINE_DBG=1` → `new_max=7 inline_nslots=14` for fib(35).
> - **SHIPPED 2026-06-20 — `bit/and`/`bit/or`/`bit/xor` as PrimOp2:** sort 238→**209 ms** (−12%).
>   sort's `gen` function used `bit/and` in a self-tail loop; that emitted `brood_rt_call_slow`
>   (~150 ns/call) AND blocked int register-carry for gen's loop variables. Making them PrimOps
>   eliminates the Call, re-enables carry, and removes ~56 ms per sort run (N=375K). Same 7-location
>   PrimOp pipeline: enum, `from_native_name`, `prim2_int_fast`, `prim_apply`, `prim_apply_float`
>   (explicit float defer), `chunk_in_jit_subset`, `emit_arith` (CLIF `band`/`bor`/`bxor`).
> - **SHIPPED 2026-06-20 — max/min as PrimOp2 native + cranelift `select`:** collatz 323→**111 ms**
>   (−66%), 4th→4th of 7. Replaced the prelude's `(defn max (x & xs) (fold (fn …) x xs))` with a
>   native builtin (`prim_max`/`prim_min`: Int fast-path → BigInt exact → float coerce,
>   `Arity::at_least(1)`) and a JIT-inlined `icmp(SGE/SLE)` + `select` pair. The old definition
>   allocated ~2 heap cells per 2-arg call (one cons for the `xs` rest arg, one closure for the
>   fold lambda); collatz's inner `(math/max best (steps k 0))` ran 250K times = ~500K allocs/run.
>   `PrimOp::Max`/`Min` added to the full PrimOp pipeline: `from_native_name`, `prim2_int_fast`,
>   `prim_apply`, `prim_apply_float`, `chunk_in_jit_subset`, `emit_arith`. No overflow guard needed
>   (max/min are branchless). Aggregate: **5.9× → ~5.8×** (collatz now comparable to Node's 182ms).
>
> **Work queue (5 items, see §3e–§3i for details):**
>
> 1. ~~**car/cdr inline in JIT** (§3e)~~ **SHIPPED 2026-06-20** — nqueens 163→**137 ms** (−16%).
>    3-file change: `heap.rs` exposes `local_pair_nursery_base`/`local_pair_old_base`; `jit/rt.rs`
>    exports them via `builder.symbol()` (critical: without this the JIT linker can't resolve the
>    symbols even though they're `#[no_mangle]`); `compile/jit_lower.rs` hoists both pointers at arm entry
>    (`pair_bases: Option<(nursery, old)>`) when the arm has First/Rest AND no Cons, then emits
>    `ushr(w1,62)==0` region guard → `ushr(w1,61)!=0` age select → `base+idx*48+{0,24}` loads.
>    bintree flat (uses vectors not pairs). sort: ~215ms now (pair reads were not the bottleneck).
> 2. ~~**range-fold JIT bypass** (§3f)~~ **SHIPPED 2026-06-20** — reduce 139→**28 ms** (−80%).
>    The previous fast path (already in place) used `prim_apply_step(op, Value::int(acc), Value::int(i))`
>    per element — but `Value` is 24 bytes (> 16), so SysV ABI passes it by pointer: 72 bytes of
>    stack traffic + a non-inlined call per iteration = ~24ns/elem despite the prim detection.
>    Fix: `prim_apply_int_step(op: PrimOp, a: i64, b: i64) -> Option<i64>` takes/returns raw i64
>    with `#[inline]`, so the compiler emits a tight 2-instruction loop (add + overflow branch
>    never-taken). When init is `Int` and prim resolves, the tight path runs; overflow or
>    non-Int init falls through to `range_reduce_slow` (the old root_scope path). Result:
>    5M iters in ~3ms (~0.6ns/iter, 2 CPU cycles), down from ~112ms. Startup dominates (25ms).
> 3. ~~**sort list-walk** (§3g)~~ **PARTIALLY ADDRESSED 2026-06-20** — `bit/and` PrimOp removes
>    ~12% overhead from gen's loop; residual cost is `list_with_tail` O(n) pair allocs (structural,
>    needs mutable-sort or `sort-vec` variant). **209 ms** on N=375K.
> 4. ~~**fib call inlining** (§3h)~~ **SHIPPED 2026-06-20** via Brood-level 2-level inline —
>    **277 ms** (best of 3), down from 532ms no-inline / ~320ms level-1. True CLIF inlining would
>    eliminate the remaining 8 `brood_rt_fast_frame` calls per arm activation; marked long-horizon.
>
> - **Build/bench discipline:** perf bins via `cargo build --release --features jit --bin brood`
>   (NEVER `-p brood` — stale-lib trap); `make install` before benchmarking (`cp target/release/brood
>   ~/.local/bin/brood` — the harness runs the *installed* `brood`, not `target/`); GC-debug build
>   = `RUSTFLAGS="-C debug-assertions=on"`.
>
> ---
>
> **Status: in progress (2026-06-15). Lever 1 (matmul LICM) shipped — local AND global
> hoist** — see the devlog entries "JIT matmul LICM" + "the global lever". Both invariant
> `nth`s inlined (the local `rowa`; the global `b` via a back-edge `global_epoch` guard):
> matmul **~241 → ~171 ms compute / ~30× gap** (was ~45×), now beating both interpreters;
> isolated invariant read ~7.8→~1.2 ns. Lever 2 (zero-copy messages) is next. The JIT and
> easy codegen-shaped wins are landed (geomean **19.5× → 13.5×** off the fastest runtime
> across the single-threaded suite). This note scopes what's *left* and — importantly —
> records that the remaining gaps are **data-structure-specific**, not the `Value`-width
> question (which `value-repr.md` already settled).

See also: `value-repr.md` (the `Value`-enum-width decision — **keep the 24-byte enum**,
§5), `jit-tier2.md` / `jit-float.md` / `jit-stage1.md` (the JIT as built),
`benchmarking.md`, the `brood-benchmarks` repo.

## 1. Where we are (what shipped)

Codegen-shaped JIT wins this round (all landed + benchmarked):

| fix | benchmark effect |
|---|---|
| bool literals into the JIT subset + `Value::Bool` truthiness mask | `primes` 351→56 ms, `nqueens` 933→523 ms |
| left-fold n-ary `+`/`*` into native 2-ary ops | `bintree` 1123→452 ms |
| top-level-lambda promotion (freeze an inline `(fn …)` body into RUNTIME) | `pipeline` 552→122 ms (~4.5×), `matmul` 542→241 ms (~2.2×) |
| lower `and`/`or` (zero-extend an `i8` comparison crossing a block boundary) | `mandelbrot` 1326→250 ms (**~5.3×**, the biggest single win) |

These were all "the JIT couldn't *express* this shape" gaps. **That well is now dry.**
A profiling sweep of every remaining weak row (2026-06-14) confirms the rest are
**not** codegen-expressibility gaps.

## 2. The `Value`-width question is NOT the lever (already settled)

`value-repr.md` §4 measured it directly: padding the operand slot 16→32 bytes made **zero**
difference on the compute loops (they're CPU/dispatch-bound and stay L1-resident). So a
single-word/NaN-boxed `Value` buys ~zero at tier-1; its only upside is tier-2
register-passing, deferred. **Nothing this round changes that** — do not reach for
NaN-boxing to close the rows below. (Tracked there; not re-opened here.)

## 2b. A variadic call in a loop cost ~36% — FIXED 2026-08-28 (`collatz` −38.2%)

Found by publishing a benchmark run. `collatz` read 95 → 185 ms against the previous published
run with no runtime regression: the port had to migrate off the bare `rem`/`quot`/`max` the
namespacing waves retired, and one of the three names it moved to is **variadic**.

Isolated on one binary, same program shape:

| variant | time |
|---|---|
| `math/rem`, `math/quot`, `math/max` all qualified | 223 ms |
| the same, but `%max` called directly | **142 ms** |
| all three primitives directly | **142 ms** |

The middle row equals the bottom row, so `math/rem` and `math/quot` are **free** and the whole
delta is `math/max`, called once per `sweep` iteration.

**Why, from the JIT dump.** `steps` lowers to native with **no `Call` instruction at all**:

```
arm: 17 (steps)  insts: Prim2SlotInt JumpIfFalse Local Jump Prim2SlotInt Const Prim2
                        JumpIfFalse Prim2SlotInt Prim2SlotInt SelfCall Jump …
```

A fixed-arity body that is one primitive call is **inlined into its caller and disappears** — so
`math/rem`/`math/quot` never appear as lowered arms *and* never appear in `BROOD_JIT_BAIL_TRACE`.
That absence is easy to misread as "they never lower, so the loop pays a VM round-trip per op";
it means the opposite, and the isolation table is what settles which. `math/max` by contrast
lowers to `GlobalIc Local Call` — it is `(apply %max xs)` over `& xs`, so it allocates an argument
list per call and cannot be inlined.

**So the lever is variadic dispatch, not wrappers.** This is the case CLAUDE.md's dogfooding
section already uses as its worked example ("variadic `+`/`-`/`=` … ~40× a direct call") with the
prescribed fix: efficient **multi-arity dispatch in the evaluator**, which keeps the functions in
Brood and makes *every* multi-arity call faster rather than two. `math/max` and `math/min` are the
`math` entries in that shape; `collatz` and `latency` are the rows that call them in a loop.

**Fixed, in Brood, using capability the language already had.** `max` and `min` were
single-clause `(& xs)` over `(apply %max xs)`. They now carry a **two-argument arm**, which is
exactly how the prelude keeps its own variadic arithmetic fast — `<=` spells its 2-arg body
`(%le a b)` and its comment says why: "so the ADR-069 thin-wrapper elision reaches it". Nothing
in the kernel changed; no multi-arity dispatch had to be built, because
[`docs/language.md`](language.md) already guarantees an arity arm "binds its params *directly*
(no rest-list), so it's as cheap as a single-clause fn".

```lisp
(defn max "…"
  ((a b) (%max a b))
  ((& xs) (apply %max xs)))
```

Measured, `make ab` against the parent commit, best-of-11 with `--floor`:

| row | base | new | delta | floor | verdict |
|---|---|---|---|---|---|
| `collatz` | 228 ms | 141 ms | **−38.2%** | 0.4% | improved |
| `latency` | 4743 ms | 4589 ms | −3.2% | 2.4% | noise (same direction; the other `math/min` row) |
| `loop`, `fib`, `primes`, `sort`, `json` | | | ±1.4% | | flat — no regression |

The qualified call is now indistinguishable from calling the primitive: 139 ms against the
`%max`-direct control at 141 ms and the all-primitives lower bound at 140 ms, where it had been
223 ms. `math/max` no longer appears as a lowered arm at all — it is elided into its caller like
`math/rem`.

**Guarded** by `tests/math_test.blsp`'s "the two-argument arm agrees with the variadic path" —
equal args, negatives, mixed int/float, and 2-arg-vs-variadic agreement. Sabotage-verified: the
suite goes red naming the assertion (5151 in-language tests, 1 failed). The point of pinning the
2-arg case separately is that a wrong arm would leave every existing many-arg test green while
silently changing the answer at the arity everyone uses.

**Not done, deliberately:** `bytes/append` and `hash-map` are the only other single-clause
`(& rest)` wrappers over an `apply` in `std/`. Neither is shown to be hot, and adding arms on
speculation is how a codebase accumulates changes nobody can point at a measurement for. They are
candidates if a row ever implicates them.

**Two side results worth keeping.** Qualification is free — `math/rem` referred bare via
`(:use math)` measured 204 ms against 205 ms qualified — so the module system costs nothing at a
call site. And the leaf/one-prim inlining is already doing its job, which is a better starting
position than the earlier framing implied: there is no missing inliner to build here, only the
variadic shape it cannot reach.

## 2c. Re-profiled 2026-08-28, before starting the call-convention work

`perf` is unusable on this box (`perf_event_paranoid: 4`), so this is brood's own counters via
`(perf/measure …)` — **scoped**, because process-global totals are dominated by boot. That is not
a theoretical caveat: at whole-process scope `pipeline` reported `alloc` and both call-IC counters
*identical* between a 1× and a 10× run while `env-get` scaled 8×, i.e. the interesting counters
were all boot's.

The method that works: run the same program at two sizes and keep only the counters whose ratio
tracks the work. Everything else is fixed cost and cannot be what you are chasing.

### `pipeline` — the "allocation churn" claim does not hold

| counter | N=100k | N=1M | ratio | per element |
|---|---|---|---|---|
| `env-get` | 140,182 | 1,400,182 | **10.0×** | 1.40 |
| `jit-link-done` | 101,623 | 1,482,098 | **14.6×** | 1.48 |
| `jit-fast-tail4` | 30,043 | 450,869 | **15.0×** | 0.45 |
| `alloc` | 15 | 15 | 1.0× | **~0** |
| `vm-apply`, `prim2-inline`, `tail-call`, `call-ic-*`, `hof-decline-queued`, `n-compile` | | | 1.0× | fixed |

**`alloc` is 15 and flat.** `alloc_slot!` is the single macro behind `alloc_pair`/`alloc_vector`/
`alloc_map`/`alloc_closure` and the rest, so that is all LOCAL heap allocation — the lazy
`lfilter`/`lmap` form genuinely streams without allocating per element, which is what it is for.
So FRONTIER's "allocation churn dominates" for this row is **wrong on this tree**; the per-element
cost is ~1.5 fast-linked calls plus ~1.4 environment lookups. The "~50% call plumbing" half of
that entry stands; the allocation half does not.

Also worth recording: `hof-decline-queued` is ~33k and **fixed**, not per-element. Read at
process scope it looks like "the HOF fast path is declined on 96% of activations"; scoped and
size-swept it is a one-off warm-up cost.

### `bintree` — FRONTIER's characterisation is confirmed

| counter | n=100 | n=200 | ratio | per iteration |
|---|---|---|---|---|
| `alloc` | 409,501 | 819,001 | **2.0×** | **4,095** |
| `jit-link-done` | 1,519,372 | 3,154,494 | **2.1×** | **15,772** |
| `jit-native` | 196 | 397 | 2.0× | 2 |
| `vm-apply`, `env-get`, `prim2-inline`, `call-ic-hit` | | | 1.0× | fixed (the arm is native, so its iterations stop being counted — see the `:alloc-bound` caveat) |

4,095 allocations per iteration is exactly 2¹²−1, one per node, and 15,772 links per iteration is
**3.85 per node** — an independent confirmation of the entry's "~77 ns per node over four non-tail
calls" from a counter rather than a stopwatch. So `bintree` really is one allocation and ~four
calls per node, and the call-convention work is aimed at the right row.

## 2d. `perf` profiles, 2026-08-28 — the call protocol confirmed, and the boot trap that nearly hid it

First real per-symbol profiles (see [benchmarking.md](benchmarking.md) for the two blockers:
`perf_event_paranoid` and `strip = true`). Frame-pointer call graphs — `--call-graph dwarf`
produced no usable chains; `-C force-frame-pointers=yes` does.

**Read the size caveat first.** Boot is **~47 ms** on this tree. `bintree` at its benchmark size
(n=200) runs 160 ms, so **29% of that profile is boot** — and boot is macro-expansion-heavy, so it
shows up as `Heap::env_get` (14.4%) and `eval_tail_loop` (4.25%), which reads exactly like "the row
is partly interpreted". It is not: at n=2000 both symbols **vanish entirely**. The tree-walked form
count is identical at n=3 and n=6 (13,253 both), i.e. fixed startup work, zero per-node. Profile
below ~1 s and you are largely profiling boot.

### `bintree`, n=2000 (boot ~4%)

| % | symbol | group |
|---|---|---|
| **24.03** | `jit_runtime::jit_run_fast_link` | call |
| 12.73 + 12.37 | `brood_jit_arm_53` / `_54` | **the real work — 25.1%** |
| 11.38 | `__memmove_evex_unaligned_erms` | copying |
| **10.67** | `brood_rt_fast_frame` | call |
| 5.66 | `brood_rt_make_vector2` | alloc |
| 3.95 / 2.78 / 2.15 | `brood_rt_push_n` / `fastlink_base` / `roots_base` | call |
| 2.15 / 1.97 | `drop_glue::<Slabs>` / `__memset` | alloc |

**Call protocol ≈ 44%, real work 25%, allocation ≈ 21%.** So the entry's "~77 ns per node over
four non-tail calls" is right, and the counters agreed independently (3.85 links/node).

### `pipeline`, N=10M (boot <2%)

`dispatch` 13.48 · `jit_dispatch_call` 7.90 · `vm_cache_arm_handle` 5.74 · `passthrough_arm` 5.35 ·
**SmallVec staging 5.22 + 2.80 + 1.92 = 9.94** · `Heap::closure` 4.89 · `push_frame` 4.29 ·
`apply_value` 3.02 · `code_gen_pinned` 2.87 · `capture_value` 2.67 · `compiled_arm_for` 2.60 ·
`hof_apply_step` 2.44 · `select_arm`'s `max_by_key` fold 2.01.

**~50% call plumbing**, matching the older profile, with argument staging ~10%.

### Ranked, and two of my own wrong answers on the way

1. **`jit_run_fast_link` 24% + `brood_rt_fast_frame` 10.7% of `bintree`** — 35% between them, and
   `jit_run_fast_link` alone costs as much as all the native compute. Plus 11% `memmove` that is
   very likely the same frame/roots copying. **Start here.**
2. `dispatch` 13.5% of `pipeline` — the interpreted-side call path.
3. Argument staging ~10% of `pipeline`. Real, but a third the size of (1).

**Withdrawn on the way here, both from reasoning instead of measuring:** that argument staging
must be cheap because `SmallVec<[Value; 4]>` keeps ≤4 args inline (true, and irrelevant — the cost
is the *copy*, 9.9%); and that `env_get` was the top cost and the row was partly interpreted (a
boot artifact, gone at n=2000). Neither survived a profile. The rule that keeps surviving:
**measure at two sizes and keep only what scales.**

## 3. The remaining gaps are data-structure-specific (measured 2026-06-14)

Profiled with `--features perf-stats` (`BROOD_PERF_STATS=1`) + `BROOD_JIT_DUMP_IR`.

### 3a. `matmul` (~30× — the largest gap; LICM local+global shipped 2026-06-15) — **inline VectorRef via hoisted immutable base**

- The hot `dot` loop **already runs native** (it lowers, `define_function` succeeds, it's
  dispatched native; the high `prim2_fallback` is the one-time matrix *construction*, not
  the loop). Confirmed: **not a deopt, not a missing-codegen path** — the old devlog note
  ("data-dependent deopt") was wrong.
- The cost is the **per-element `VectorRef`**. Microbenchmark: a 30 M-iteration loop with
  one `nth` per step costs 0.33 s vs 0.11 s without — **~7.3 ns per `VectorRef`**. For
  `matmul` N=175 (~16 M inner reads × the calls in `dot`) that's roughly **half** the
  241 ms.
- Why it's a call, not an inline read: `nth` lowers to `brood_rt_vector_ref` (a real call:
  marshal 6 words in, return a 24-byte `Value` via the out-pointer ABI, plus a
  **`boxcar::Vec` segment lookup** + bounds check). RUNTIME vectors are `boxcar` (segmented,
  append-only) so the index→(segment,offset) math can't be cheaply reproduced in CLIF.
- **The lever (revised 2026-06-14 — immutability makes this tractable, not a flat-storage
  rewrite):** a vector built with `(into [] …)` is **immutable**, so its `(data-ptr, len)`
  never change. The JIT can therefore **hoist a loop-invariant vector's base out of the loop
  once** (one `brood_rt_vector_base`-style helper call returning the inner `&Vec<Value>`'s
  ptr+len) and **inline `ptr + idx*stride` reads** for the rest of the loop — turning the
  per-element call into a ~1 ns load. The usual blocker for hoisting a load (alias analysis:
  proving no write invalidates it) **does not apply** — immutability guarantees no write
  exists — so even this *template* JIT can do the LICM **soundly**. In `dot`, `rowa` is
  loop-invariant (hoistable → inline); `(nth b k)` / `(nth (nth b k) j)` vary with `k` (still
  a per-`k` base fetch, since `boxcar`'s segmentation resists a pure-CLIF arbitrary-index
  read). What it still can't beat without unboxing: .NET reads a register `long`, Brood a
  24-byte boxed `Value` — so this **narrows substantially** but doesn't fully close matmul.
  See §6 for why this is sound.
- Entry points: `eval/compile/` — `let vector_ref =` (the JIT helper in `jit_lower.rs`, currently
  emits the call), `chunk_in_jit_subset`/`resolve_prim` (`nth` → `PrimOp::VectorRef`),
  `jit/rt.rs::brood_rt_vector_ref` (the runtime helper); `core/heap.rs` `vector()` + the
  `CodeSlabs.vectors` boxcar (the storage to flatten).

### 3b. `bintree` (~?×) — **car/cdr FFI per tree step (§3e is the lever)**

After `chunk_walks_structure` removal (2026-06-19), bintree ~116→~127ms (local noise). It now
JIT-compiles `check` correctly but every `first`/`rest` call still emits a `brood_rt_car`/`cdr`
FFI (marshal 3 words in, write 3 words to an out-ptr stack slot, region-dispatch inside). The
`check` walk touches every node twice per tree — 200 trees × 8190 nodes × 2 = ~3.3M FFI calls
per run. See §3e for the inline approach.

### 3c. `strings` / `pipeline` — **lazy sequence combinators** — *shipped (pipeline)*

`strings` (~19×) and `pipeline` (the eager part) materialize a full cons list per stage
(`(map str (range n))`) which the copying GC then relocates — `strings` is also
the memory outlier (~180 MB). The lever is a **lazy/streaming, fusing pipeline** so a
chain folds instead of building intermediate lists.

**Shipped** (ADR lazy-seq-view): a `Value::SeqView(VecId)` kernel kind mirroring
`Value::Range` (a distinct tag over the vector slab, backing `[source xform]`, `tag = Pair`).
`fold` fuses over it — `(fold (xform rf) init source)` — so the pipeline walks the source
once with no intermediate lists; `seq`/`first`/`count`/… realise on demand.

**Design choice — fusion is opt-in, `map`/`filter` stay eager.** Making `map`/`filter`
lazy *by default* breaks Brood's entrenched "iterate for side effects" idiom — the module
loader (`(map require-one …)`) and the test runner (`(map run-test …)`) rely on eager
evaluation, and a lazy view silently drops those effects (immutability covers *data*, not
*I/O*). So the eager combinators are unchanged and the fusing views are explicit:
`lmap`/`lfilter`/`lkeep`/`lremove`, threaded with `->` (ADR-308 later deleted `->>`, so the
measured snippets in this section and the next are written in the spelling of their date;
the `%x*` stages were published as `seq/xmap` … by ADR-161). Measured `pipeline` (n = 1e6): eager
`(->> … (filter …) (map …) (reduce +))` ≈ 2.0 s / 173 MB → fused
`(->> (range n) (lfilter …) (lmap …) (reduce + 0))` ≈ 0.63 s / 13 MB
(~3.3× faster, ~13× less memory).

**`strings` — partly fused, residual deferred (measured 2026-07-09).** `join` over a
view realises the *fused* view to a single strings list (`(seq view)`), then the native
`%string-join` walks it. This already **beats eager** because the stages fuse — no
per-stage intermediate list: measured n = 1e6, `(join "," (lmap str (range n)))`
≈ 0.51 s vs eager `(join "," (map str (range n)))` ≈ 0.81 s (~1.6×); the
two-stage `->>` view ≈ 0.37 s vs eager ≈ 0.61 s. The *only* residue is the final strings
list (the transformed elements, which the Brood transform closures must produce anyway) plus
its list→Vec pass. Eliminating that would need a **string-builder reducer folding straight
into one buffer** — i.e. a mutable-buffer accumulator driven per-element from inside
`%string-join` (via the `apply` callback). That is a single-call-site win of ~1.3× at best
(the per-element closure call dominates — cf. the closure-free range fast path at ~25 ms),
it fights ADR-026 (the acc would be observably mutable unless hidden behind the `%map-into`
GC-quiet discipline), and driving the transducer's `rf` protocol from Rust is reentrancy-
fragile under the green scheduler. Verdict: **deferred as low-ROI** — it doesn't clear the
"optimize only to build a *broad* primitive" bar (`~/CLAUDE.md`); the view path already fuses
the stages, which was the real win. Entry if revisited: `%string-join` in
`builtins/sequences.rs` + the `apply` callback helper in `builtins.rs`.

A second, immutability-enabled lever for the memory side (and for `spawn`/`pfib`'s
message cost): **zero-copy message passing.** Today `to_message` *deep-copies* a value
across a process boundary because LOCAL heaps are isolated. But an **immutable** value can
be **shared by handle** (an `Arc` bump, no copy) once it lives in a shared region — exactly
what `Message::StrShared` already does for large strings. Extending that to whole immutable
structures (lists/vectors/maps) would cut both the copy cost and the peak RSS. Sound *only*
because the value can't be mutated out from under a sharer. Entry: `process/message.rs`
(`to_message`/`StrShared`), `core/heap.rs` (the shared RUNTIME region + `promote`). See §6.

### 3d. `wordcount` (~13×) — **persistent map build; `%map-int-add` shipped**

**SHIPPED 2026-06-19:** `%map-int-add` (single-pass CHAMP fused get+add+assoc) + JIT GC
safepoint in `jit_dispatch_call`. wordcount 810 → **422 ms** compute; gap vs fastest
(Node ~33ms) **~31× → ~13×**; gap vs the actor runtime **4.5× → 2.5×**.

Residual gap is algorithmic: CHAMP path-copy allocates O(log₁₆ N) nodes per update vs a
mutable `Dictionary`. A transient-map build path exists (`5a7b8bb`); wiring
`into`/`reduce`-into-a-map through it is the only realistic remaining lever short of
abandoning persistence. Lowest priority — most inherent to Brood's identity.

### 3e. `bintree`/`nqueens`/`sort` — **inline `first`/`rest` slab reads in the JIT**

**Root cause.** `PrimOp1::First` and `PrimOp1::Rest` in the JIT currently tag-check for
`Pair` (deopt otherwise), then call `brood_rt_car`/`brood_rt_cdr`. Each call marshals 5 args
(heap ptr, out ptr, w0/w1/w2) and inside: reconstructs the `Value` from 3 words, matches on
`Pair(id)`, dispatches on `id.region()`, indexes into the right slab, and writes 3 words to
`*out`. Cost: ~20–30 ns per `first`/`rest`. bintree has ~3.3M such calls/run; nqueens has
similar list-walk density; `sort`'s `seq_items` and `hash--acc` also pay it.

**Layout facts (load-bearing for the inline).** A `Value::Pair(PairId)` under `#[repr(C, u8)]`
is exactly 3 i64 words:
- `w0` — tag byte (low 8 bits = `TAG_PAIR = 9`), upper bits 0
- `w1` — `PairId` u64: bits 0..31 = index; bits 32..60 = gen epoch; bit 61 = age
  (0=nursery, 1=old); bits 62..63 = region (LOCAL=0, PRELUDE=1, RUNTIME=2)
- `w2` — 0 (padding)

The pair slab entry is `(Value, Value)` = 48 bytes. Car at offset 0, cdr at offset 24. For
LOCAL pairs (region=0), the slabs are plain `Vec<(Value, Value)>` — flat arrays, so
`base_ptr + index * 48 + {0,24}` is a valid inline load. PRELUDE pairs never move (stable
pointer for the process lifetime). RUNTIME pairs are `boxcar::Vec` (segmented) — complex to
inline; fall back to FFI.

**Proposed approach.**
1. Add `brood_rt_pair_bases(heap, out_nursery: *mut *const u8, out_old: *mut *const u8)` to
   `jit/rt.rs` — writes the nursery `pairs.as_ptr()` and old-gen `pairs.as_ptr()` as raw
   byte pointers. Call once at JIT function entry (like `brood_rt_roots_base`).
2. In `jit_lower_arm`'s `Inst::Prim1 { First | Rest }` arm: after the existing `TAG_PAIR`
   tag-check, extract `region = (w1 >> 62) & 3` and `age = (w1 >> 61) & 1` and `idx = w1 &
   0xFFFF_FFFF`. Emit a branch: LOCAL (region==0) → use nursery or old base (via age bit) +
   `idx * 48 + {0,24}`; non-LOCAL → fall back to `call_handle(car_ref/cdr_ref, [w0,w1,w2])`.
3. Safety: LOCAL pair slabs can grow only via `cons` (nursery push). For arms that don't
   call `cons` (`bintree`/`nqueens` structure-walks, `sort`'s `seq_items`/`hash--acc`), the
   base pointer is stable for the arm's duration. Arms that DO call `cons` must use the FFI
   path (can gate: if the arm contains `Cons`, skip the inline). The epoch guard covers GC
   relocations. PRELUDE is immutable; can add `brood_rt_prelude_pair_base` later for that
   region.
4. `chunk_in_jit_subset` already admits `First`/`Rest`; no gate change needed.

**Expected gain.** Eliminating the FFI boundary + 3-word marshal + out-ptr copy per
`first`/`rest`: ~20–30 ns → ~2–3 ns (3 loads + arithmetic). bintree: ~127ms → ~90ms;
nqueens: ~163ms → ~120ms. `sort`'s `hash--acc` walk gains proportionally.

**Entry points:** `jit/rt.rs` (add `brood_rt_pair_bases`), `eval/compile/jit_lower.rs`
`jit_lower_arm` (the `Inst::Prim1` arm), `jit_lower_arm` function entry (add the
one-shot `brood_rt_pair_bases` call + store base SSA values for later use by First/Rest arms).

---

### 3f. `reduce` — **range-fold JIT bypass**

**Root cause.** `(reduce + 0 (range n))` routes through the prelude's `fold`, which detects a
range and calls `%range-reduce` (the Rust native in `builtins/`). Inside `%range-reduce`, the
accumulator function `f` is called per element via `heap.eval_apply(f, &[acc, elem])` — the
full function-dispatch path: IC probe, `RefCell` borrow, dispatch match. Even though `+` is a
native (`prim_add`), `eval_apply` still goes through `dispatch()`. Cost: ~22 ns/element × 5M
elements = ~109ms. The JIT never sees this loop — `%range-reduce` is Rust.

**Proposed approach.** In `%range-reduce` (or a fast-path variant), detect whether `f` resolves
to a single PrimOp-eligible function at call time:
1. Resolve `f`'s native name via the interpreter's IC cache (or check `f.native_fn()`).
2. If it matches a PrimOp (`+`/`-`/`max`/`min`/etc.), run a tight Rust loop:
   ```rust
   let mut acc = init;
   for elem in range_iter {
       acc = prim_apply(op, acc, elem)?.unwrap_or_else(|| eval_apply(f, acc, elem));
   }
   ```
   where `prim_apply` is the same inline function already used in `prim2_inline_exec` —
   `(Int, Int)` case returns directly, overflow/float defers to `eval_apply`.
3. A global-epoch guard around the loop deopts to the fallback if `+` gets rebound.

This keeps `%range-reduce` Rust-native (no JIT compile of the loop), but replaces the per-step
`eval_apply` (~22 ns) with `prim_apply` (~2–3 ns) for the common `(reduce + 0 (range n))` shape.

**Expected gain.** reduce: 109ms → ~20ms (matching `loop`'s profile at ~44ms for 30M iters, or
~1.4× worse due to the `prim_apply` overhead vs pure SSA arithmetic).

**Entry points:** `builtins/` (`range_reduce` function), `eval/compile/` (`prim_apply`
export or inline copy), `core/value.rs` (`PrimOp` — may need to be accessible from builtins).

---

### 3g. `sort` — **list-walk and rebuild cost**

**Root cause.** `(sort lst)` (N=375k integers) has three phases:
1. `seq_items` — O(n) cons-spine walk to collect into `Vec<Value>`: each step calls `h.pair(id)`
   (a region-dispatch slab read). ~375K pair reads = ~7.5ms at 20 ns each.
2. `Vec::sort_by` — pure Rust timsort with no function dispatch; fast (~10ms for 375K ints).
3. `list_with_tail` — O(n) `alloc_pair` calls to rebuild the list: ~375K nursery allocations.
   Each `alloc_pair` bumps the nursery; this also triggers periodic minor GCs.
4. `hash--acc` — O(n) JIT-compiled list walk via `first`/`rest` FFI calls: ~375K car/cdr pairs.

Phase 2 is already fast. Phases 1 and 4 are directly fixed by §3e (car/cdr inline). Phase 3
(alloc_pair) is structural: rebuilding an immutable sorted list requires allocating n new pairs.

**Residual after §3e.** seq_items drops ~7ms; hash--acc drops ~7ms; the alloc cost (phase 3)
remains. Estimate: ~172ms → ~130ms after §3e; further narrowing requires either a mutable sort
(in-place pair update — unsafe, only valid for nursery pairs not aliased elsewhere) or returning
a sorted vector instead of a list (`sort-vec` variant).

**Entry points:** `builtins/` (`sort_asc`, `seq_items`, `list_with_tail`). Phase 3 is in
`core/heap.rs` (`alloc_pair`/`list_with_tail`). The `hash--acc` gain is from §3e.

---

### 3h. `fib` — **function call inlining (long horizon)**

**Root cause.** `fib(35)` makes ~18M recursive calls. With fast-link (`brood_rt_fast_frame`),
each non-tail JIT→JIT call costs ~15 ns. 18M × 15 ns = 270ms — matches the observed ~280ms.
This is the floor of the fast-link approach. The call overhead IS the benchmark.

**What would help.** True CLIF inlining: detect that the callee's body is small and pure,
emit it at the call site, eliminating the frame entirely. For `fib`, the two recursive calls
become inline additions — no frame setup, no `brood_rt_fast_frame`, no result ABI. Estimated
gain: 280ms → ~80ms (pure arithmetic loop over the call tree).

**Why it's deferred.** Requires: (a) detecting that `(fib (- m 1))` and `(fib (- m 2))` are
calls to the same function being compiled, (b) emitting the callee body inline (two levels deep
for fib), (c) handling the base case (`if (< m 2) m`) as a CLIF conditional inside the inlined
body. Cranelift supports this — it's a normal CLIF subgraph — but the compiler machinery to
detect, bound, and emit self-recursive inlines doesn't exist yet. Likely a 2–3 day change.

**Entry points:** `eval/compile/jit_lower.rs` `jit_lower_arm` — would detect `Node::Call` to the
function being compiled and recurse into `emit_body` with a depth limit.

## 4. Recommendation & priority

> **Partially superseded by §7 (2026-08-29)** — the standing list below predates the §2b–§2k
> call-path work; §7 is the current measured priority order. This section is kept for the
> per-item design notes (§3a–§3h), which §7 references.

These are **foundational, multi-session bets with capped payoff** (Brood's boxed/immutable/
lightweight design means none will reach .NET/Node on raw numeric throughput). Brood's
actual standouts — **memory** (~14 MB base, lightest in `pfib` at ~16 MB), **concurrency**
(`http` 2nd of six, `pfib` ahead of Ruby/Python), **startup** (~28 ms) — are already strong
and are where the language's identity lives.

Priority if/when this is picked up:

1. **`matmul` — hoist the immutable vector base + inline `VectorRef`** (§3a, §6) —
   **SHIPPED 2026-06-15, local AND global** (see the "JIT matmul LICM" + "the global lever"
   devlog entries). Inlined the invariant-local read (`(nth rowa k)`) *and* the global
   (`(nth b k)`) — the global is hoisted with a back-edge `global_epoch` guard that deopts
   on a concurrent rebind, so it stays bit-identical to the VM's late binding (the earlier
   "parity-unsound" worry is solved by the guard). Isolated read ~7.8 → ~1.2 ns; `matmul`
   compute ~241 → ~171 ms, now beating both interpreters. The one residual read is the
   **per-`k` row** (varies — not hoistable), so the gap stays the suite's largest (~30×,
   noise-sensitive denominator) — bounded ultimately by the boxed 24-byte `Value`.
2. **zero-copy message passing** (§3c, §6) — share immutable structures by handle instead of
   deep-copying across processes; attacks the `strings` ~180 MB outlier and `spawn`/`pfib`
   message cost. Also opens **lazy combinators** as the eager-list fix. **Partly shipped:**
   large strings cross by `Arc` (ADR-041), a send to a parked receiver is one copy (ADR-178,
   `runtime-frontier.md` L1), and a closure already in RUNTIME crosses by handle.
3. **`bintree` allocation** — GC/nursery tuning; diffuse. **Measured a dead end 2026-07-24**
   (the "RESUME HERE" block at the top of this file).
4. **`wordcount`** — **SHIPPED 2026-06-19** (`%map-int-add` + JIT GC safepoint, 810→422ms,
   gap ~31×→~13×). Residual: transient-map `into` for the final 13× → ~4× if wanted.
5. **inline `first`/`rest`** (§3e) — **SHIPPED 2026-06-20.** `brood_rt_pair_bases` + CLIF
   inline loads for LOCAL pairs; bintree/nqueens/sort-walk.
6. **range-fold JIT bypass** (§3f) — **SHIPPED 2026-06-20**: reduce 139 → 28 ms.
7. **fib call inlining** (§3h) — **SHIPPED 2026-06-20** at the Brood level (2-level
   self-inlining); CLIF-level inlining stays long-horizon.

NaN-boxing / `Value`-width is **not** on this list (§2).

## 5. How to pick it up

On the test machine, not the development desktop.

1. Re-baseline: `cd brood-benchmarks && python3 bench/harness.py --runs 5 --startup-runs 15`
   (needs `make install` of a `--features jit` binary first) — confirm the numbers above
   haven't drifted.
2. Profile the target with a counter-armed build (`make perf-brood`):
   `BROOD_PERF_STATS=1 BENCH_N=<small> target/release-perf/brood bench/brood/<t>.blsp` — read
   `jit_native` / `jit_deopt` / `prim2_fallback` / `alloc`. Dump lowered arms with
   `BROOD_JIT_DUMP_IR=1`.
3. For matmul specifically: the microbenchmark in §3a (a tight `nth` loop) isolates the
   `VectorRef` cost cleanly — use it to validate any helper/storage change before touching
   the benchmark.
4. **Guardrails (this area bites — three regressions this round came from JIT/compile
   changes):** run the full in-language suite under `--features jit` (the
   `format`-tiering-corruption canary lives there), keep per-benchmark JIT==tree-walker
   checksum parity, and run `BROOD_GC_STRESS=1 BROOD_GC_VERIFY=1` for any
   allocation/storage change. The `value.rs` accessor discipline (ADR-002) is what keeps a
   storage change containable.

## 6. Immutability shortcuts (why these gaps are more tractable than they look)

Brood is immutable (ADR-026), and that's not just a semantics choice — it **removes the
analysis that makes these optimizations hard in a mutable language**, so several "capped /
foundational" rows above have a sound, contained path:

- **Loop-invariant hoisting is sound with no alias analysis.** Hoisting a load out of a
  loop normally requires proving no write through any aliasing pointer can invalidate it —
  the expensive part of an optimizing compiler. In Brood *no such write can exist*, so the
  JIT can hoist an immutable vector's `(ptr, len)` out of `dot` and inline the element reads
  with zero alias analysis. This is the `matmul` lever (§3a, priority 1) and generalizes to
  every indexed-array loop over an immutable vector.
- **Zero-copy sharing across processes.** An immutable value can be shared by `Arc` handle
  instead of deep-copied (already done for big strings via `StrShared`); the copy is *only*
  needed because LOCAL heaps are isolated, not because the value could change. Extending it
  to whole immutable structures cuts message-copy cost and peak RSS (§3c, priority 2).
- **Hash-consing + O(1) equality.** Immutable values can be interned/deduplicated, making
  `=` on shared structure a pointer compare instead of a structural walk.
- **CSE / memoization / free reordering.** Referential transparency lets the compiler
  common-subexpression-eliminate repeated pure reads (`(nth v i)` with immutable `v`/`i`),
  memoize pure functions, and reorder without a happens-before worry.
- **No write barriers.** The frozen RUNTIME region needs none (already banked); more
  generally, immutability is why the tracing collector and cross-process sharing stay simple.

The throughline: where I earlier called a row "representation-bound" or "foundational with
capped payoff," immutability often supplies a *contained* path (hoist-and-inline, share-by-
handle) a mutable language would need a full optimizing pass to justify. The hard residual
is the boxed 24-byte `Value` itself (§2) — which immutability does *not* fix.

## 2e. `jit_run_fast_link` outlined — `bintree` −4.0% (2026-08-28)

The first change taken off §2d's ranking. `perf` put `jit_run_fast_link` at **24% of `bintree`**,
as much as all of that row's native compute, and instruction-level annotation showed why: the cost
was **spread thin across the prologue and epilogue** — register saves (`pushq %r15`/`%rbx`), spills
at `-0x158`/`-0x160(%rbp)` — with no single hot operation. That is the signature of a large
function on a hot path, not of expensive work.

It was **201 lines**. Outcome 0 — return the value — is **6** of them; the deopt, preempt,
tail-chain and error arms are the other ~120, and they need several `SmallVec`s and many live
values. So the compiler sized a ~350-byte frame and saved the registers for arms that almost never
run, on **every** call.

Outcome 0 is now handled inline and the rest moved to a `#[cold] #[inline(never)]`
`jit_fast_link_cold_outcome`. **Pure code layout — the cold code is the same code, same order,
same comments.**

| measurement | base | new | delta | floor |
|---|---|---|---|---|
| `make ab`, best-of-11 | 157 ms | 150 ms | −4.5% | 0.0% |
| interleaved, min-of-13, n=200 | 155 ms | 150 ms | **−3.2%** | 1.3% |
| interleaved, min-of-7, **n=2000** | 1021 ms | 980 ms | **−4.0%** | **0.2%** |

Measured at two sizes deliberately (§2d's rule): the win is *larger* at n=2000, because boot is 29%
of the n=200 run and dilutes it. 20× the floor at the long size.

`fib` −0.9%, `nqueens` −0.7%, `ackermann` −0.5%, `collatz` −1.4%, `pipeline`/`loop`/`sort` flat —
no row regressed.

**Verified beyond the suite**, because this function owns the deopt/preempt/tail paths where a
mistake is a *silently repeated side effect* rather than a crash: `--test jit` 40/40, the
deopt/tier/fast_link/inline/preempt selection 33/33, `tests/jit_effect_once_test.blsp` 6/6 (the
KI-18 duplicated-effect guard), and `--test jit` again under
`BROOD_GC_STRESS=1 BROOD_GC_VERIFY=1` 40/40 — the frame this function builds is GC-visible.

**What is left on this row**, from the same profile: `brood_rt_fast_frame` 10.7% (the next call-path
item) and ~21% allocation, of which the 11.4% `__memmove` is **not** the call protocol —
frame-pointer chains put it at `Vec<VecStore>::push` → `RawVecInner::finish_grow`, i.e. the value
slab reallocating as the row allocates 8.19M node vectors. That is the allocation frontier and a
separate lever: a segmented slab would never move existing elements. Handles are indices, so
nothing in the language observes the difference.

## 2f. The tenure reservation, re-measured — 1.3%, and its justifying numbers are stale

§2d's `bintree` profile put **11.4% in `__memmove`**, and frame-pointer chains put that at
`brood_rt_make_vector2` → `Vec<VecStore>::push` → `RawVecInner::finish_grow` — the value slab
reallocating. The obvious suspect was the tenure path in `minor_collect`, which installs
`Slabs::default()` (zero capacity) for the new nursery while the flip path beside it uses
`Slabs::with_capacity_like`. That asymmetry is **deliberate and documented**: reserving there
"holds a peak-sized allocation the next cycle may never touch", and the comment cites `sort`
peaking at 191 MB against .NET's 30 MB as the reason. (`BROOD_GC_TENURE_RESERVE=1` A/B'd it; the flag was removed 2026-12-13.)

**Measured, both arms, this tree:**

| row | reserve OFF (default) | reserve ON | |
|---|---|---|---|
| `bintree` n=200 | 149 ms · 115.8 MB | 149 ms · **107.9 MB** | time equal, memory *better* with reserve |
| `bintree` n=2000 | 987 ms | **974 ms** | **−1.3%** |
| `sort` | 134 ms · 252.4 MB | 134 ms · 252.1 MB | indistinguishable |

Three things follow, and the first two are corrections to the comment rather than to the code:

1. **`sort` is 252 MB on this tree, not 191 MB**, and it measures the same with the reservation
   on or off. Whatever made the reservation expensive for `sort` no longer does — so the memory
   argument that decided this trade-off no longer reproduces as written. **Do not re-cite the
   191 MB figure without re-measuring it.**
2. **The prize is ~1.3%, not 11.4%.** The tenure ladder is a small part of that memmove; most of
   it is elsewhere (the `major_collect` path still uses `Slabs::default()`, and first-time growth
   is genuine). My hypothesis was mostly wrong and the measurement is the only reason it is not
   recorded as a win.
3. **The default was NOT flipped.** On these two rows `ON` is equal-or-better on both time and
   memory, which looks like a free win — but that is two rows, the original decision rested on
   evidence this measurement cannot reconstruct, and a GC memory policy is the wrong thing to
   change on a narrow sample. Worth revisiting with the full row set and a peak-RSS sweep;
   that experiment now needs the seeding put back in `gc.rs` (its flag was removed 2026-12-13).

The remaining call-path item from §2d is `brood_rt_fast_frame` (10.7%) — same family as §2e's
win, and a better next target than this at 1.3%.

## 2g. Re-profiled after §2e, and the call convention now has a price tag on one instruction

Re-profiled deliberately rather than continuing against §2d's numbers — §2e changed the very
function that was 24%, so the ranking had moved.

**`bintree` n=2000, after the outlining:**

| % | symbol | vs §2d |
|---|---|---|
| **22.17** | `jit_run_fast_link` | 24.03 → 22.17 |
| 12.56 + 12.47 | `brood_jit_arm_43`/`_44` (the real work) | ~unchanged at 25% |
| 10.16 | `__memmove` | 11.38 → 10.16 |
| **9.12** | `brood_rt_fast_frame` | 10.67 → 9.12 |
| 5.02 / 4.75 | `make_vector2` / `push_n` | |
| 2.73 | `env_get` | boot residue at this size |

The ~2-point drop in `jit_run_fast_link` matches §2e's −4% wall-clock. It is **still the top item**,
so the next question is what remains inside it.

### One instruction is 23.5% of the function

Instruction-level annotation is unambiguous this time — where §2d found cost *spread thin* across
the prologue (which is what outlining fixed), what is left is concentrated:

```
23.50 :  movups (%rax,%rcx,8), %xmm0
 3.28 :  movq   0x170(%r15), %rax        # the roots pointer
```

A 16-byte load from the roots stack (scale 8 with the index pre-multiplied by 3 = 24-byte
`Value` stride). 23.5% of a function that is 22.17% of the row is **~5.2% of `bintree` on a single
load**, and it sits shortly after the `callq *%rdx` that runs the callee's native code.

**The mechanism, stated with the confidence the evidence supports:** the callee writes its result
into `roots[base]` and the caller loads it straight back out — a store-to-load round trip through
memory across the native call boundary. A load that close behind a call, at that share, is a
store-forwarding/latency stall rather than expensive work. (Perf skid means the exact source line
is not certain; the *instruction* and its cost are.)

**So the X-register call convention now has a measured price tag and a first concrete step**:
return the callee's result **in a register** instead of through the roots slot. That is worth ~5%
of `bintree` on its own, it is the narrowest possible slice of the convention change, and it is
testable in isolation.

> **Done — see §2h (2026-08-29).** It landed as an out-pointer rather than a register (a
> `Value` is 24 bytes and cannot come back in the two SysV return registers), and it was worth
> **more** than the ~5% estimated here, because the load was only one of *three* copies on the
> path. The stall mechanism guessed below — store forwarding — was measured and is **wrong**.

**Not attempted here, deliberately.** That is an ABI change spanning `jit_lower.rs`'s Cranelift
lowering, the `brood_rt_*` callback contract and the VM's expectations of a frame — the
multi-session redesign FRONTIER describes. Starting it at the end of a long session risks leaving
a half-migrated ABI, which is the one state worse than not starting. The finding is the valuable
part: it turns "redesign the call convention" into "make the return value come back in a register,
and expect ~5% on `bintree`."

**Also still open on this row:** `brood_rt_fast_frame` 9.12% (whose inlined work is
`jit_dispatch_fast_frame`'s per-call cap and `jit_native_headroom_ok` checks — worth reading before
assuming they are free), and ~19% allocation of which §2f showed the tenure reservation is only
1.3%.

## 2h. The result no longer returns through memory — `bintree` −7.5%, `collatz` −5.8% (2026-08-29)

§2g's first step, taken. The arm ABI gained a third parameter — `out: *mut Value` — and the
Done exits write the result **through it** instead of into `roots[base]`.

**What §2g got right and what it got wrong.** Right: that `movups` really is the cost. Under
`cycles:pp` (precise events, so *not* skid from the `callq` 115 bytes earlier) it was **16.4%
of `jit_run_fast_link`**. Wrong: the mechanism. The obvious explanation — a 16-byte load
straddling `store_int`'s 1-byte tag + 8-byte payload cannot store-forward — predicts exactly
this symptom, and it was tested: widening the callee's Done store to a single 16-byte vector
store while still going through `roots[base]` left the instruction at **16.4%** and bought
1.3% of the row against a 1.0% floor. (Note `iconcat` + `store.i128` is *not* that test —
Cranelift's x64 backend keeps an `i128` in a GPR pair, so it legalizes back into two 8-byte
`mov`s. That version measured no change, correctly.) The cost is the memory round trip, not
the width mismatch.

**Why the win is bigger than §2g's ~5% estimate.** The load was only the visible third of it.
The value was copied **three times** between the callee producing it and the JIT'd caller
consuming it:

1. the callee stored it into `roots[base]`;
2. `jit_run_fast_link` loaded it back (the `movups`) and returned `FastLinkOutcome::Done(Value)`
   — a 32-byte enum, so returned through a hidden pointer (`sret`), i.e. stored again;
3. `brood_rt_fast_frame` matched on it and did `*out = v` into the caller's slot — stored again.

Handing `out` down to the callee collapses all three: it is written once, into the slot the
consumer already owns. `FastLinkOutcome::Done` is now payload-free, which is what removes the
`sret`.

**Measured** (`ab-bench --floor`, base `7acd6a09`):

| row | delta | floor | |
|---|---|---|---|
| `bintree` | **−6.5%** | 1.3% | improved |
| `collatz` | **−5.8%** | 2.2% | improved |
| the other 28 rows | — | — | noise |

Solo, interleaved base/new/base/new: `bintree` **−8.5%** at n=200 (floor 0.0%) and **−7.5%**
at n=2000 (floor 0.7%); flat at n=20, where the row is boot. Tier ceiling 1 (`ab-bench --tier 1`,
the VM's own call path, which this also touches): six rows, all noise. `latency` read +5.2% in
the pinned sweep and is **not** a regression — unpinned interleaved runs give 2.56 s on both
binaries with p50 20 vs 20 µs, p99 90 vs 89 µs and identical sustained rps; it is a fixed-schedule
open-loop row, so its wall time under core pinning is queueing, not throughput.

**The profile after**, same command as §2g (`cycles:pp`, n=800): `jit_run_fast_link` 14.9% →
**13.1%**, and inside it **no instruction above 6.4%** — the 16.4% load is gone rather than
cheaper. The native arms are now the top entries.

**The trap this change is built around.** Every caller reaches an arm through
`mem::transmute` of a raw code pointer, so **an ABI change here is not type-checked**: a caller
left at the old arity reads `out` from a register nobody set and stores a `Value` through it.
Two mitigations, both load-bearing:

- `crate::jit::JitArmFn` is now a **named type** used at every transmute, so the arity is a
  single-site fact rather than nine independent restatements.
- `out_ptr` lives on `emit::Frame`, not as a parameter to the exit helpers — because there are
  **two** Done exits (`exit_done` in `jit_lower.rs` and the `t == len` arm of
  `control::emit_jump`), and the first migration missed the second. Every `if`/loop arm then
  returned `nil` while the straight-line arms were fine: five unit tests caught it, but a
  parameter that must be threaded to a site you have not found is exactly the shape that gets
  missed. On `Frame` the type system asks the question.

**GC:** `out` is not a root, so nothing may allocate between the callee's store and the
consumer taking the value. The outcome-0 path does none (`set_ic_bases` and the two
`truncate_*` are `Cell` writes and `Vec::truncate`), and the cold outcomes — which *do* re-enter
the evaluator — write `out` only after all their allocation. This is the discipline the
`brood_rt_{cons,car,cdr}` out-pointer ABI has always run under. Verified: full suite 1231/1231
under both engines (`make test-both`), `make gcstress`, `BROOD_GC_STRESS=1 BROOD_GC_VERIFY=1`
on the effect-once torture cases, `BROOD_JIT_VERIFY=1`, all 21 `tests/jit_*_test.blsp`, and the
fuzz differential across **all 11 generators × 4 engine configs** (tree-walker / VM-no-JIT /
VM+JIT / GC-stress) — 0 divergences, 0 crashes. Lowering is unchanged (86 vs 85 `[jit-ir]` arms,
46 vs 46 bails).

**Still open on this row**, and now the ranking to work from: `__memmove` **10.4%** (the frame
and staging copies — the next-largest single item and the one this change did *not* touch),
`brood_rt_fast_frame` **8.2%**, and ~19% allocation.

## 2i. `brood_rt_fast_frame` takes four arguments, not ten — and that was not the cost (2026-08-29)

§2h left `brood_rt_fast_frame` at 8.2% as the next item, with the note that its inlined work
was worth reading before assuming it was free. Annotated (`cycles:pp`), its self time is
**entirely prologue, epilogue and argument shuffling** — `pushq %r13`, `subq $0x18,%rsp`,
`pushq 0x70(%rsp)` / `pushq 0x10(%rsp)`, `popq`, `retq`, none above 10% of the function, no
operation anywhere. It took **ten** parameters (`site`, `head`, `argc`, `nslots`, `code`,
`env` and the two callee IC bases), SysV passes six in registers, so four spilled to the
stack and were re-pushed for the inner call.

All ten were fields of the `FastLink` slot the IR had *just* validated, so it now passes the
**slot pointer** and the callee reads them: four arguments, all register-passed, three fewer
loads in the IR. Sound because the guard has already proved `site < len`,
`slot.epoch == global_epoch` and `slot.sym`/`slot.argc` against the site's baked head/arity —
the reads are the same single-threaded data one call earlier, off a line the guard just
touched.

**Measured: neutral.** `bintree` −1.3% against a 0.7% floor, `collatz` −0.7%, `fib`/`nqueens`/
`mandelbrot` noise. `brood_rt_fast_frame` itself went 8.2% → **8.9%** — i.e. unchanged. The
argument marshalling was not the cost.

**That is the second mechanism guess on this path to be wrong** (§2h's was store forwarding),
and the pattern is worth stating: on these small, extremely hot callbacks, *self time is not
decomposable into the named operations you can see in the annotation*. Both times the visible
instructions were a plausible, specific, testable story, and both times removing them left the
number where it was. What actually moved `bintree` (§2h, −7.5%) was deleting work rather than
making it cheaper — three copies that stopped happening. Prefer that shape of change here.

The commit is kept as a **simplification** on those grounds: ten unpacked fields to one
pointer is a smaller contract for the hottest callback in the runtime, and it is directionally
positive on the two rows it should touch.

**So the ranking on this row is now:** `__memmove` 10.6% and `brood_rt_make_vector2` 5.4% —
both allocation, which `ROADMAP`/FRONTIER already call the multi-session item — then
`jit_run_fast_link` 12.0% and `brood_rt_fast_frame` 8.9%, which two sessions of instruction-level
work have now failed to decompose. The allocation frontier is where the remaining `bintree` time
is, and it will not yield to another argument-shuffling change.

## 2j. Argument staging writes in place — `bintree` −15% warm (2026-08-29)

LBR attribution (`perf record --call-graph=lbr`; **fp does not work here** — unwinding through
JIT frames produces garbage chains, and reported `set_ic_bases` as calling `memmove`) put
**4.4% of `bintree` in `copy_nonoverlapping<Value>` inside `push_roots_n`**: the JIT's
per-call argument staging. Each call wrote every operand's three words into a per-site
Cranelift stack slot, then copied the block onto `roots` with one `brood_rt_push_n`.

**Two attempts, and only the second one is a win — the same lesson as §2i.**

1. *Make the copy cheaper.* At an arity's worth of bytes (24–72) libc's
   `__memmove_evex_unaligned_erms` is almost entirely its own size-class dispatch, so
   `push_roots_n` got a `match` on the arity emitting fixed-size moves. `__memmove` fell
   **10.6% → 3.8%** and `brood_rt_push_n` rose **4.5% → 10.3%** — the work *moved*, ~1% net,
   inside the floor. The bytes still had to move.
2. *Delete the copy.* `brood_rt_push_room(heap, n) -> *mut Value` reserves the block on
   `roots` and hands back its address; the same stores now land in place. The stack slot and
   the block copy both stop existing.

**Measured, image `:live` on both arms with the same id, JIT warm (86 vs 85 arms lowered):**

| | base | new | delta | floor |
|---|---|---|---|---|
| `bintree` n=200 | 156 ms | 138 ms | **−9.8%** | 2.0% |
| `bintree` n=2000 | 1008 ms | 853 ms | **−14.9%** | 0.6% |
| `bintree` n=6000 | 2934 ms | 2445 ms | **−15.8%** | 1.1% |

The full 31-row `ab-bench` sweep (pinned, default sizes) reads `bintree` **−5.5%** and every
other row noise. Both numbers are real and the gap is the point: the sweep pins to one core,
where the background compiler competes, and runs the *short* size. The win **grows with the
work** — which is what a per-call saving should do, and the reason to sweep sizes rather than
quote one.

**The regression this nearly shipped with, and how it was found.** The native flat-cell path
(`brood_rt_call_native_fl`) gets an args pointer and hands the native a `&[Value]`. That
pointer now points into `roots`, and a native may push roots — reallocating the buffer and
dangling the slice mid-call — so the args must be copied. Copying them with
`SmallVec::from(slice)` cost **`wordcount` +14%**: `copy_from_slice` → libc `memcpy`, i.e.
exactly the size-class overhead attempt 1 had just measured, reintroduced one call site over.
A `match` on the arity fixed it (`wordcount` +1.1% against a 1.1% floor). It was caught only
because the sweep covered a builtin-heavy row; the default 11-row set does not include one.

**GC invariant.** `push_roots_room` returns slots that are **live roots holding uninitialised
memory** until the caller's stores complete. Nothing may allocate or collect in that window —
the JIT emits pure stores there, and the elided-head resolution (a call) is deliberately
sequenced *before* the reservation. Under `debug_assertions` the slots are nil-filled first,
so a missing store surfaces as a `nil` argument (a wrong answer the tests catch) rather than
as garbage with a valid-looking tag. Verified: suite 1236/1236, `make gcstress`,
GC_STRESS+GC_VERIFY, all 21 `jit_*_test.blsp`, and the fuzz differential over the five
highest-value generators × 4 engine configs — 0 divergences, 0 crashes.

> **A gate gap worth knowing.** The first build of this change forgot to register
> `brood_rt_push_room` in the Cranelift symbol table. The background compiler thread panicked,
> the JIT **turned itself off for the whole process**, and every benchmark still printed the
> right answer — `bintree` included. Correctness gates cannot see this; only the
> `[jit-bail] … CODEGEN-PANICKED` line on stderr and `.brood_crash_dump` can. **Grep a
> benchmark run's stderr for `CODEGEN-PANICKED` before believing any number**, or you are
> timing the interpreter.

## 2k. A correction to §2j, and `MakeVector(2)` builds in place (2026-08-29)

### The correction first: §2j's "−15% warm" was baseline drift

§2j reported the in-place staging change at **−14.9% / −15.8%** (n=2000 / 6000), measured
against a saved baseline binary. Re-measured today with **all three binaries interleaved in
one session** — pre-staging (`b277db14`), staging (`d2bade17`), and the working tree — the
staging change is **−8.5%** at n=2000 and **−9.1%** at n=6000.

The error is exactly the one this repo documents and I quoted while making it: *the same
baseline binary read 1008 ms in the earlier session and 913 ms today* — ~10% of drift between
whole invocations, and the "confirmation" at a second size measured that drift twice. A saved
binary is not a fixed measurement. **Interleave every arm you are comparing inside one
command**, and prefer three-way (before / middle / after) when there is a chain of changes:
it is the only form where a bad number is visible as an inconsistency rather than as a result.

The pinned 31-row sweep figure in §2j (**−5.5%**, everything else noise) was interleaved and
stands. So the honest range for §2j is **−5.5% pinned/short to −9% warm/large**, which is
still the largest single win on this row — just not what was written.

### `MakeVector(2)` writes its elements into the slab

`brood_rt_make_vector2` took the two elements as **six `i64` words**. SysV has six argument
registers and `heap`/`out` take two, so four words spilled to the arm's outgoing-args area and
the callee loaded them straight back: `movaps 0x60(%rsp)` and `movups 0x8(%rsp)` were **34.6%
and 31.6% of that function**, itself 7.9% of `bintree` at n=4000.

`brood_rt_vec2_room(heap, out) -> *mut Value` bump-allocates the slot, writes the handle to
`*out`, and returns the slot's `items` — two register arguments, and the arm's stores land in
the slab. `INLINE_VEC_CAP` is 2, so a 2-element vector is exactly one `VecStore::Inline`.

**Measured (three-way interleaved, best-of-7, image `:live`):** `bintree` **−1% to −2%** —
−1.7% and −1.4% at n=2000 across two sessions, −1.0% at n=6000, −2.1% on the pinned sweep;
every other row noise. Depending on the round that is one to three times the base-vs-base
spread, so: **small, and the honest verdict is "probably ~1.5%"** rather than a figure worth
quoting to a decimal. It is a third of what the annotation's 66% implied, which is now the
**third** time on this path that removing the visibly-expensive instructions returned a
fraction of their share (§2i's arguments, §2j's first attempt, this). Kept as much for the
simplification: two register arguments instead of eight with four spilled, `brood_rt_make_vector2`
deleted rather than shimmed, and the slot written once instead of copied twice.

The elements are left `Nil` rather than uninitialised, unlike `push_roots_room`: this slot is
**reachable from the returned handle**, so a missed store must degrade to a wrong value the
tests can catch, never to a garbage word the collector would trace as a handle.

### Where that leaves `bintree`

Allocation is still ~15% (`make_vector2`/`vec2_room`, `__memset`, `drop_glue::<Slabs>`, part
of `__memmove`), and the remaining call-path items — `jit_run_fast_link` ~20% and
`brood_rt_fast_frame` ~13% at n=4000 — have now resisted four instruction-level attempts.
`env_get` at 6.7% is **boot residue and not a target**: it disappears entirely at n=4000,
confirming §2d.

## 7. The standing list, re-derived 2026-08-29 — measured, priority-ordered

Written after the §2h–§2k session. Every item below was profiled (`cycles:pp`, default row
sizes; **LBR for call graphs** — fp unwinding through JIT frames produces garbage and once
reported `set_ic_bases` calling `memmove`), not inferred from an older table.

### 7.1 The `call-mediated-boxed` bail class — CLOSED 2026-08-31: correctly rejected, three ways

> **Amended 2026-11-27:** an arm that holds a primitive of its own (arithmetic, a comparison, a
> map or vector read) is admitted with its calls; an arm that only forwards calls is still
> refused. The eleven default rows did not move in CI's `ab` and a 3D game's tick is 5%
> lighter. See the devlog of that day for what had made the earlier trials read as losses.
>
> **Amended 2026-12-16 (ADR-978):** a forwarder that native code has entered a thousand times is
> admitted too. The verdict below is about arms the VM calls.

> **Verdict: the gate's cost model is right, and this section is no longer a lead.** Three
> independent experiments admitted these arms to native and every one lost: (1) step 2's
> full-blob admission (below — every row regressed); (2) hot ADMISSION (`BROOD_XADMIT=1`):
> gate-refused arms compiled at the deferred stage with the §7.5 inline call blob and the
> frame cap — nqueens +5.6%/+7.6% instr/cycles, pipeline +7.4%/+7.6%, the two intended
> winners; while (3) the hot RE-LOWERING of gate-PASSING arms (§7.5 increment 3) won
> bintree −13%. The discriminator is the gate itself: a call-dominated boxed arm is better
> interpreted even on the cheapest native call path built so far. Re-test (one env var,
> `BROOD_XADMIT=1`) when §7.5 increment 4 — the X-register convention — changes what a
> native call costs; until then, partial lowering for this class is a dead end and is not
> planned.

**The original entry (kept for the record):** a row's own hot arm interpreted forever

`nqueens`' `solve` bails with `call-mediated-boxed`
(`Local Local MakeClosure Const GlobalIc Call Call` — it builds a closure and hands it to a
HOF), so the benchmark's driver never lowers: **10.9% `exec_chunk` + 7.2% `hof_apply_step`**
on that row. `pipeline` is the same class (§2c: ~50% call plumbing). The profitability gate
is all-or-nothing, so one un-lowerable op keeps the whole surrounding loop on the VM.

*Check first:* `BROOD_JIT_BAIL_TRACE=1` per row; count hot arms whose ops contain
`MakeClosure`. *The design question:* partial lowering — lower the loop, exit to the VM at
the un-lowerable op the way the leaf-splice deopt checkpoints already do (ADR-210 is the
precedent that a lowered region can carry its own resume point). Largest single class left.

**Scoped 2026-08-29 (read before starting).** Two independent pieces, and the gate's history
constrains both:

1. **`MakeClosure` is not in the JIT subset at all** — `nqueens`' `solve` shows BOTH
   `lowering-returned-none` (subset) and `call-mediated-boxed` (gate), so fixing either alone
   changes nothing. The tractable shape for the subset half is the `vec2room` pattern: a
   `brood_rt_make_closure(heap, out, arm_const, env)` callback — `build_closure` is an arm
   clone + env attach, and the closure alloc is a slab push (never collects), so it runs
   under the same out-pointer discipline as `cons`/`vec2_room`. One callback per
   `MakeClosure`, no new GC rules.
2. **The profitability gate** (`plan_general_lowering`) bails any *named* defn with ≥1
   non-tail call and no vector op / non-float self-loop. Its two recorded regressions are
   the constraint: `nbody` −15–20% (boxed f64 through calls — native entry + FFI per op the
   VM doesn't pay) and `spawn` 0.08 → 0.3–1.3 s erratic (per-process compile + shared-install
   contention under 10k-process fan-out; pre-ADR-215, so the sharing may have changed this).
   The gate's own comment says closures are exempt *because deopt feedback self-heals them* —
   and as of `8fa9f2f7` the watch covers **every** non-loop arm, so the dynamic mechanism the
   exemption relied on now covers named defns too. The experiment writes itself: admit named
   defns, let feedback demote, and re-measure exactly `nbody`, `spawn`, `spawn-live`,
   `pingpong` (the recorded victims) plus `nqueens`/`pipeline` (the expected winners) — warm
   and cold, pinned and unpinned, image `:live` both arms.
**Step 1 LANDED 2026-08-29 (`686f480c` + the opt-in follow-up), and it taught two things:**

- **The `%receive` fence.** Every `receive` emits its matcher as a `(fn (msg) …)` literal,
  so receive-bearing chunks were kept off the JIT *accidentally* by MakeClosure's absence
  from the subset. Admitting it made `local_send_race`'s collector lower, park inside the
  native boundary, and die on the nested-run machinery's `Control::Suspend` read as an
  empty-message error. The fence is now explicit (a `%receive` call excludes the chunk,
  guarded by `receive_bearing_chunks_stay_out_of_the_jit_subset`) — and §7.3's "receive as a
  native exit" design must lift it deliberately, not by predicate accident.
- **Step 1 alone is all cost, so admission is `BROOD_MKCLO=1` opt-in (the BROOD_MONO
  pattern).** Default-on tiered ~47 extra boot-path closure arms (fib: 83 → 130 compiles)
  for a measured +11 ms CONSTANT per run (BENCH_N-invariant = pure fixed cost) plus
  pinned-sweep noise — while the intended winners still bail on the gate. Flip the default
  with step 2, re-measuring `startup`/`spawn` beside `nqueens`/`pipeline`.

3. **Order matters:** land the `MakeClosure` callback first (subset-only, gate untouched —
   measurable on closure-heavy rows via the HOF path), then the gate experiment. Doing both
   at once makes a regression unattributable.

**Step 2 ATTEMPTED AND REJECTED 2026-08-29 — the gate stays; partial lowering is the only
path left for this class.** The experiment: remove the static bail entirely, flip
`BROOD_MKCLO` default-on, widen the spill reserve to ≥1-call arms (single-call arms holding
a handle bailed silently at `call-spill-exhausted`), and let deopt feedback demote bad
admissions. Measured pinned (`make ab --floor`) AND unpinned (interleaved best-of-7, the
protocol for compile-volume changes): **every row lost, winners included** —

| row | pinned | unpinned |
|---|---|---|
| nqueens | +44.5% | +20.2% |
| pipeline | +17.2% | +18.3% |
| nbody | +27.4% | +12.6% |
| spawn | +75.6% | +71.8% |
| pingpong | +8.0% | +9.6% |

JIT healthy throughout (no `CODEGEN-PANICKED`; `fib` normal; nqueens compiles 99 → 262).

> **Caveat found after the fact (2026-08-30): the stdimage discipline was violated in the
> table above, and the magnitudes carry it.** The experiment side's image id (the tree had
> a `std/timer.blsp` comment edit) was not built until 23:50, so its rows paid a stale-boot
> penalty of up to ~10 ms/run that the base may not have paid symmetrically (image mtimes
> straddle the runs; exact state unreconstructable). Subtracting the full penalty from the
> experiment side still rejects step 2 — spawn ≈+59%, nqueens ≈+11%, nbody ≈+8% unpinned —
> but `pipeline`'s +18% may have been largely image. The verdict stands on the surviving
> rows; the per-row numbers above are upper bounds. Every measurement after this caveat was
> taken with `(stdimage/status)` read `:live` on both arms, per the discipline section.
**Why feedback cannot replace the gate:** an admitted call-mediated arm compiles
*correctly* and never type-deopts, so `deopt_watch` has no signal — the gate encodes a
COST model, and no correctness-triggered mechanism can learn one. The spill-reserve
widening was also independently measured: `spawn` +8.6% against a 1.2% floor on its own
(bigger frames on every lowerable arm — blanket-reserving's known cost), so it was
reverted too; it belongs with partial lowering, which changes which arms want slots.

> **Re-measured 2026-10-25, alone, and landed.** The spill-reserve half on its own (the
> `< 2 → 0` rule to `< 1 → 0`; gate and `MakeClosure` untouched): `make ab --floor` on 20 rows
> all noise, `spawn` −4.7% then +0.0% at 15 reps, `nqueens` flat, `pipeline` +1.0% and `nbody`
> +0.2% instructions; `make ab-vm` noise; per-process RSS slope unchanged; `stdimage :live` on
> both arms. The 2026-08-29 `spawn` +8.6% does not reproduce on today's tree. It unlocks
> `map`'s own loop: `(into [] (map (range n) f))` 570M → 406M instructions.

**What the experiment left behind (kept, measured flat vs HEAD across all seven rows):**
the **suspend-host latch** (`jit_latch_suspend_host` + per-heap gateway tokens + the
`dirty_receive_block_count` observable + `tests/jit_suspend_latch.rs`) — an arm hosting a
parking `receive` dirty-blocks its OS worker and can never migrate; the gate-EXEMPT
closure class lowers such arms today (`(fn (x) (+ x (inner)))` where `inner` receives —
the `%receive` fence only catches a direct call), and `live_migration`'s 12-way harness
measured 28/36 liveness failures without the latch once those arms lowered. Plus mid-emit
refusal tracing (`call-spill-exhausted`/`mkclo-spill-exhausted`/`tail-nonempty-stack`
lines under `BROOD_JIT_BAIL_TRACE`, previously silent `None`s) and a
`dirty-receive-block gateway-token=` trace line — `token=0` names the UNLATCHABLE class
(a Rust builtin HOF's nested `vm_apply` driver under the receive), which no JIT-side
mechanism can heal and which reads identically to a latch failure without the line.

**Two follow-ons (2026-08-30).** (1) The latch is LATENT on the shipped tree — the shapes
that would host a receive natively are fenced by the gate (a `def`-named closure carries
`dbg_name`) or by the spill rule (a 1-call anonymous closure gets no slots), so both latch
tests self-report vacuous and re-arm under any future admission. (2) ~~One refusal is still
UNNAMED~~ **RESOLVED 2026-08-30**: the "unnamed" refusal on `(+ (nth v 0) (inner))` (ops
`Prim2SlotInt Call Prim2`) was `call-spill-exhausted` all along — the mid-emit trace
printed it, but on its own `[jit-bail] (mid-emit) reason=…` line with **no `arm=`**, and
both investigations read the trace by grepping `arm=`, so the reason line was filtered out
and the arm-named line said only `lowering-returned-none`. Not a missing trace; a
line-shape gap. Fixed: `trace_call_bail` now records the reason in a thread-local that
`trace_lower_declined` consumes, so the arm-named line itself carries the specific reason
(`arm=host reason=call-spill-exhausted …`). The refusal itself is the documented
profitability rule (`jit_spill_reserve`'s `< 2 → 0`, measured twice — see `jit_plan.rs`),
not a bug: the vecref result is a `Handle` live below the one non-tail call, and a
single-call arm reserves no spill slot.


### 7.2 Cranelift's CLIF verifier runs on every release compile — ATTEMPTED AND REJECTED 2026-08-29; LANDED 2026-10-14 on 0.135.1

> **Re-attempted on cranelift 0.135.1 (2026-10-14) and landed:** the verifier is off in
> release and stays on under `debug_assertions`. The re-check this section prescribes, with
> one correction: the fuzz differential must run against a RELEASE binary
> (`BROOD=target/release-fast/brood scripts/fuzz/run.sh …`) — the armed build keeps the
> verifier on, and a codegen panic switches the JIT off with CORRECT output, so a
> differential cannot see it anyway; stderr is the evidence. No `CODEGEN-PANICKED` in every
> benchmark row (output identical to HEAD's), in the whole Brood suite on a release `nest`
> (6 767 tests), or in 1 800 fuzz programs over nine generators. `make ab --floor` pinned:
> `base64` −10.8%, `json` −11.4%; unpinned `base64` −4.5%, `json` −3.6%, `regex` −2.3%.


> **Do not retry on this Cranelift.** `("enable_verifier", "false")` made cranelift-codegen
> 0.133.1's own `remove_constant_phis` pass fail its internal `assert_eq!` on one of `json`'s
> arms — CLIF that verifies clean — and the tiering layer answered the caught panic by
> switching the JIT off for the whole process. Verifier back on, same tree: no panic. The
> optimize pipeline is only exercised-and-sound *with* the verifier in the loop, so the 3.5%
> is buying behaviour we depend on. Bonus finding from the same session: the panic's
> `RUST_BACKTRACE=1` print costs ~6% of the run in DWARF symbolication (`miniz_oxide` +
> `gimli` + `addr2line` on the compile thread) — which is what made the panic visible in a
> profile at all. Re-attempt only on a Cranelift upgrade, with the fuzz differential plus
> every row's stderr grepped for `CODEGEN-PANICKED`. The comment in `CraneliftBackend::new`
> carries the same warning at the flag site.

**The original finding (kept for the record):**

`enable_verifier` defaults **true** (cranelift-codegen 0.133.1 `settings.rs:502`), and
`CraneliftBackend::new` sets only `opt_level` — so every arm ever compiled, in every release
binary, is verified. Measured at **3.5% of the `json` run's cycles** on the compile thread.
Pure compile-latency waste: warmup, and core competition on every pinned row.

*Fix:* `("enable_verifier", "false")` beside `opt_level` in release; keep it armed under
`debug_assertions` (it is a real miscompile net — KI-64's class). *Measure:* warm boot, a
compile-heavy row pinned and unpinned — this is exactly the class `make ab`'s single-core
pinning exaggerates (CLAUDE.md's ADR-175 note).

### 7.3 Message rows are 15–17% interpreter, and their arms are NOT in the bail trace

> **Overtaken 2026-10-16.** ADR-409 and ADR-410 changed the shape this section measures: see the
> standing list at the top of this file. The profiles below are of the older receive path.

> **2026-08-30: the biggest single cost in this family is CLOSED — pingpong −19.7%, ring
> −17.6%** (the unconditional per-delivery `notify_all` futex syscall `473f8290`'s wake fix
> introduced; now conditional on a lock-protected `cv_waiters` count, same invariant — see
> the devlog). What remains of these rows, measured while closing it: a ~83 M-instruction
> per-RUN constant — load-time macro expansion of `receive`/match forms through tree-walked
> prelude expander helpers (`macroexpand` was 17% of the row's cycles pre-fix) — smeared in
> across the 0.13→0.15 type-system window. That is a LOAD cost every match-heavy program
> pays at startup, not a message cost. **First slice landed 2026-08-30**: the static
> quasiquote rewrite now descends VECTOR literals (a qq inside one was invisible, so
> `%receive-split`'s whole arm deferred — and a deferred arm tree-walks everything below
> it, since `apply_closure` never re-enters the VM). −39 M instructions, pingpong wall
> −4.0%. `BROOD_DEFER_DBG=1` now names each deferring closure. The REMAINING constant is
> the autogensym-template class: `receive`/`match`-style expanders defer by design (fresh
> gensyms per invocation), and compiling them means builder code that calls gensym at
> runtime — the next slice, its own session.

`pingpong` 15.0% / `ring` 17.2% `exec_chunk`, and the receive loops never appear in
`BROOD_JIT_BAIL_TRACE` — a `receive` suspends, so the arm is *structurally* outside the
subset, not refused. Same partial-lowering family as §7.1 (the receive as an exit point).
Beside it on those rows: `receive_match` 8–9%, `pool::run_one` 5–8% — the per-message fixed
cost `runtime-frontier.md` names, whose next concrete step was then taken to be **M2 shared
IC tables** — superseded by the 2026-09-20 profile directly below, which found M2 is NOT a
lever for these rows (the handoff says so too); read that subsection, not this sentence.

#### 7.3, the receive exit BUILT and measured (2026-09-25) — it loses; the lever is OSR

The design two paragraphs below was implemented behind a flag: `%receive` joins the subset in
a receive-bearing chunk (with its `MakeClosure` matcher), the lowering journals the operand
stack at the call and deopts with a planned-exit reason that feeds no deopt counter, the VM
resumes AT the call and parks cleanly, and the driver re-tiers at the next back edge. It is
correct and **slower** — `pingpong` +8.6%, `ring` +10.2%, `supervisor` +4.6%, `spawn-live`
+2.8% — because these loops do almost nothing before the receive, so every iteration pays a
native entry, a journal and a deopt to run a comparison and a `send` natively. What would pay
is resuming INTO native code after the receive (a per-receive second entry point: OSR at the
continuation, the journal re-read into the callee's typed stack). Not attempted; devlog
2026-09-25 (later) has the pieces the attempt needed.

#### 7.3, profiled again 2026-09-20 (`perf record` on an unstripped release-fast, `BROOD_PERF_STATS` for the per-message arithmetic) — no single lever; the floor is the design, and here is what it is made of

`pingpong` (200k messages, ~850 ns per message all-in) and `ring` (1M messages, ~790 ns)
agree to the percentage point on where a message's time goes, self time:

| share | symbol | per message | what it is |
|---|---|---|---|
| 21–25% | `exec_chunk` (+ `dispatch` 2.5, `vm_run_bc` 2) | ~180 ns | the receive loop's body, INTERPRETED — `ping`/`responder`/`node` are refused (`hosts-receive`, a direct `%receive`), so every iteration is VM |
| 11–12% | `receive_match` (self) | ~95 ns | the scan: lock, pop the head optimistically, `msg_root_peek`, the tag pre-filter, the `Ok(None)` bookkeeping |
| 8% | `ns_match_run` | 80–110 ns | one native matcher activation (`hof_apply_step`, the `(fn (msg) …)` literal) |
| 4–5% | `ns_match_resolve` | 40–46 ns | `hof_resolve` per `receive` CALL — the matcher is a fresh closure each time, so `compiled_arm_for` + `vm_arm_block` probe twice per receive |
| ~17% | `run_one` 7, `enqueue` 3.5, `Ctx` drop/save/install ~5, `worker_loop` 1.4, `drive` 1.2 | ~150 ns | the park/wake round trip — every receive on these rows finds an empty mailbox and parks |
| 3.5% | `mailbox::send` | ~30 ns | |
| 2.5% | `Registry::get` | ~20 ns | pid → process handle, per send |
| ~4% | `memmove` + `alloc` + `copy_cross_heap` | ~35 ns | the message copy |
| 1.8% | `code_gen_pinned` | | per-quantum pin |

`ns_receive` (the whole `receive_match` including the matcher) is 310–350 ns of it; the
rest is the loop body and the scheduler.

**What that means.** Nothing here is a 20% item, and the two biggest are structural:
(1) the loop body interprets because the arm hosts a `receive` — making the receive a
native *deopt point* (lower `%receive` as an unconditional deopt whose checkpoint resumes
AT the call, so the VM runs the receive and parks cleanly, and the back-edge re-tiers the
next iteration) would move the ~180 ns to native, but these loop bodies are almost nothing
BUT the receive and a send, so the row-level gain is well under the 21% and the design is
§7.3's original "receive as an exit point" — a session, not a tweak; (2) the park/wake
round trip is the scheduler's contract (direct handoff already took 1.9× here) and ~150 ns
is close to what a futex-free handoff costs. The one cheap candidate is the per-receive
`hof_resolve` (4–5%): a one-slot memo keyed on the matcher's AST identity — but a memo
across receives must be invalidated by ADR-366's stale mark and by hot reload, and the
arm's own `compile_epoch` guard only covers the second; declined for now as 3–5% against
a staleness class this repo has paid for three times. Recorded so the next reading starts
here rather than at "profile it".

#### 7.3, the message path's fixed costs trimmed (2026-10-23) — not measured, needs the message rows A/B'd on the test machine

- `Ctx` drop/save/install: the capture stack moves into and out of `CURRENT` instead of being cloned both ways; `(self)`/`(ref)`/receive borrow the ctx instead of cloning it (`4f583761`).
- `Registry::get` + mailbox lock on a send to a busy receiver: looked up once, not twice; L1 skips its lock unless the receiver reads `ST_WAITING` (`66e964c4`).
- park/wake round trip: a parking receive takes two mailbox locks, not three; the per-receive status swap is skipped when already running (`a6177c0d`).
- process exit: the name sweep is O(names of the pid) under a read lock for an unnamed pid, and `NODE_MONITORS` is write-locked only when the pid watches a node (`7120d5c8`).
- remote frames: one copy out (sealed in place, writes batched) and one in (decrypted in place, buffered reads); guest filters skipped with no guest connected (`33e3333e`, `b4bd46dc`).
- `from_message` checks the stack every 32 levels, the list copy builds one `Vec`, the exit/down keywords are interned once (`636f9b9d`, `3e7f17c3`).
- the message copy (L1 and `Message` alike) reads a map's, failure's or set's entries off the trie instead of collecting them first (`c166e42d`); a parking process trims with its mailbox lock released (`866728ff`) — see §7.8 items 5 and 6.

What §7.3 still lists is not a trim: the receive as an OSR re-entry point (a session), and the per-receive `hof_resolve` memo, declined above for its staleness class — neither re-opened here.

### 7.4 `sort` is a GC row and the kernel is 5.6% of it — the cheap question is ANSWERED (2026-08-29)

> **The page-fault theory is dead; don't re-chase it.** `perf stat -e page-faults` on the
> whole `sort` row counts **~920 faults total**, identical under `MIMALLOC_PURGE_DELAY` of
> default / 1000 / 100000, with wall time flat — so pages are NOT being purged and re-faulted
> per GC cycle; mimalloc holds and reuses them as its defaults promise. The
> `kernel_init_pages` 5.6% is first-touch on a 130 ms row (mostly startup), a fixed cost that
> vanishes at scale. What remains is the real thing: `flush_value_grown` 9.1% +
> `promote_in_grown` 6.6% + `Heap::pair` 5.0% are the collector's actual copy work — the
> multi-session allocation frontier, with no cheap prefix.

**The original entry (kept for the record):**

`flush_value_grown` 9.1% + `promote_in_grown` 6.6% + `Heap::pair` 5.0% +
`kernel_init_pages` **5.6%** — that last one is the kernel zeroing freshly faulted pages,
i.e. slab growth re-faulting memory. *Cheap first question:* are slabs regrown from scratch
each collection where they could be reused? (`MIMALLOC_PURGE_DELAY`'s "hold freed pages"
behaviour in CLAUDE.md is the adjacent fact.) `bintree`'s residual ~15% allocation is the
same family. This is the multi-session allocation frontier; start with the question, not a
design.

### 7.5 `bintree`'s call-path residue is structural

> **Taken further 2026-09-16/17** in [`call-convention.md`](call-convention.md) §7 (rungs A0, A1,
> half of A4).

`jit_run_fast_link` ~20% + `brood_rt_fast_frame` ~13% at n=4000, after four instruction-level
attempts (§2h–§2k) whose lesson is recorded in §2i: on these callbacks, self time does not
decompose into the visible instructions, and only *deleting work* has moved the row. The next
lever is deleting the trampoline itself: **emit the native→native call inline in CLIF** behind
the existing epoch/identity guard — the full X-register convention. Multi-session. §2h's ABI
groundwork (`JitArmFn`, the `out` pointer, `Frame::out_ptr`) is the first third; what remains
is the env/IC-bases install and depth/limit bookkeeping moving into emitted code.

**Scoped 2026-08-30 — and re-ordered AHEAD of §7.1's partial lowering.** The step-2
rejection is evidence about §7.1's thesis, not just its experiment: a fully-lowered
call-mediated arm lost on every row *because the native call boundary costs more than VM
dispatch* — and partial lowering crosses the same boundary per iteration. The nqueens flat
profile confirms the asymmetry: with the VM driving and native leaves below
(`brood_jit_arm_50` 11.2%), the VM→native boundary (`jit_run_fast_link`) is 1.1% — while
`bintree`, where natives call natives, pays ~20% + 13% in the same pair. So the boundary,
not the lowering coverage, is the frontier: **fix §7.5 first, then re-measure whether
§7.1's class is even still a class.**

The per-call ceremony (read `jit_run_fast_link` top to bottom) is ~30–40 instructions of
field save/restore (jit_call_env, jit_dbg_fn, jit_native_depth, jit_force_vm, the two IC
bases, the gateway seq, the latch compare) plus two Vec len adjustments and 2–3 Rust
frames. Checked for cheap deletions 2026-08-30: none left — `root_env` already inlines the
GLOBAL/PRELUDE case (no push for a named defn's env), the IC bases cannot be baked into
the native code (shared arms, per-process IC blocks — ADR-215), and §2i already showed the
cost does not decompose. Only wholesale inlining deletes it, and inlining the frame-extent
management needs the roots length at a fixed offset — a `Vec<Value>`'s (ptr,len,cap) has
no stable layout.

The increment ladder:
1. **`RootsBuf` groundwork** (no behavior change): replace `Heap.roots`' `Vec<Value>`
   with a `#[repr(C)]` buffer — Box-owned storage, a (ptr,len,cap) header at fixed
   offsets — so emitted code can read/write the frame extent directly. Contained: ~33
   direct `.roots` touches, all but two in `gc.rs`, which already manipulates the buffer
   raw (`set_len`/`as_mut_ptr`/`write_bytes`). Validate under `BROOD_GC_STRESS` +
   `BROOD_GC_VERIFY` + the full suite; measure flat (it must be).
2. **Inline the Brood fast-frame hit path** — LANDED 2026-08-30 (opt-in `BROOD_XCALL=1`
   first, then default-on via step 3's re-lowering): in `emit_call`'s `brood_blk`, guard
   `FastLink.env == GLOBAL` (the named-defn case; other envs keep the callback) and
   `1 <= depth < 64` (one unsigned compare covers the stamp and the stacker probe),
   then emit the ceremony as direct stores at `Heap` field offsets, the frame window
   (nil-fill + len stores) against the RootsBuf header (growth falls back), the
   `call_indirect` into the callee, restores, the latch compare, and a min-guarded
   truncate. Cold outcomes funnel through `brood_rt_xcall_cold` into the shared
   `jit_fast_link_cold_outcome`. Emitted in every body it deleted the trampoline pair
   from the profile and won bintree −11.4% wall — but cost a ~115M-instruction per-run
   compile CONSTANT (fib +6%/+2% at N=35/38 — fixed, not per-call) and spawn +19% via
   contention, so all-bodies stays the `BROOD_XCALL=1` experiment lever.
3. **The hot re-lowering stage — LANDED 2026-08-30, default ON** (`BROOD_NO_XCALL=1`
   opts out): an installed arm with no inline derivation whose chunk has a non-tail
   named call re-lowers its OWN body (same chunk/frame/checkpoint) with the inline
   emission, on the deferred queue — the swap is a plain `jit_code` pointer store +
   `invalidate_fast_links_for` (no `inline_installed` flip: both codes want `nslots`,
   so every stale snapshot stays self-consistent, and `inline_nslots` is floored to
   `nslots` so even a racing `frame_size_for_code` mid-swap sizes right). The deferred
   inlined-upgrade bodies carry the emission too. Ship gate (`ab --floor`, 10 rows):
   **bintree −10.6% improved, all else noise**; long-run bintree (N=6000) **−19.1%**;
   fib/spawn/startup instruction-flat. Two refinements were tried and rejected on the
   way — gating to the upgrade body alone is winless (upgrade bodies are call-poor:
   their callees are spliced, and `check-node` never derives one), and the first
   "gated win" measurement was boot-cache contamination (see the trap in
   `jit_lower/call.rs::xcall_emit`'s doc: the first `perf stat -r N` batch after any
   rebuild pays the boot-cache rebuild).
4. **Register args** for cross-arm calls — extend the i64 worker's convention
   (args/results in registers, no roots staging) to non-self calls behind the same
   epoch/identity guard. **Groundwork measured 2026-08-31, and it reshapes this step:**
   a tier-time survey of every generally-lowered arm's param tags (bintree, nqueens,
   pipeline, sort, wordcount, json) found only ~10–14% int-only-param arms, and most of
   those are zero-arg shells — the hot cross-arm callees take HANDLES (bintree's
   `check-node` a vector, sort/json/wordcount likewise). A handle argument must be
   GC-rooted in the callee frame across the callee's safepoints, so "no roots staging"
   is not available for the dominant class — at best the stores move from caller to
   callee prologue. The scalar form of this step is therefore thin, and the real design
   space is a handle-aware convention (register-carried words + callee-prologue rooting,
   or arity-specialized entry stubs) — a design session, not a mechanical extension of
   the worker. Do not start it as "increment 4 of this ladder"; it is its own project
   with this paragraph as its opening question.

### 7.6 Cheap curiosity: `grow_one<TraceFrame>` at ~3% of `bintree` — ANSWERED 2026-08-30: a folded symbol, not an error trace

> **The name was a lie told by the linker.** Identical-code-folding merges same-layout
> generic instantiations, and `nm` shows THREE `grow_one`s at one address in the release
> binary: `RawVec<TraceFrame>`, `RawVec<VecStore>`, and `RawVec<Inst>` — perf displays an
> arbitrary survivor. On `bintree` the actual grower is **`VecStore`** — the heap's vector
> slab, growing under the row's `[a b]` construction (`brood_rt_vec2_room` sits beside it
> at ~4.4% self) — i.e. §7.4's allocation frontier, already on record, nothing new. No
> error is raised, no trace is built.
>
> Method note for every future profile read: **before chasing a generic symbol
> (`grow_one<T>`, `drop_in_place<T>`, `clone<T>`), check `nm <bin> | grep <addr>` for
> address-mates** — a folded name can point at a type the row never touches. This entry
> burned an investigation round exactly that way.

**The original entry (kept for the record):** an error-trace `Vec` growing on a row that
never errors (LBR leaf, so trustworthy even where the fp chain above it was not). If it is
the two load-time checker warnings, it is boot residue that closes itself at scale.

### 7.7 Crossed off — do not revisit without new evidence

- **`ackermann`**: 92.9% inside the scalar-register i64 worker. Already optimal shape; the
  cost is the algorithm.
- **`env_get`** (6.7% of `bintree` at n=800): boot residue — gone entirely at n=4000,
  confirming §2d.
- **`latency` under the pinned sweep**: queueing artifact of a fixed-schedule open-loop row.
  Judge it unpinned, via its own p50/p99/rps metrics.

### 7.8 Audit findings 2026-08-31 — code-confirmed candidates, NOT yet measured

A source-level audit (not a profile) of the VM hot path, heap/GC, and message paths.
Every item below was confirmed by reading the cited code; **none has an A/B number yet**,
so each owes the full protocol (`make ab` + `ab-vm`, floors, image `:live`, JIT engaged)
before it ships. Ranked by expected value.

1. ~~**The i64/inline-upgrade eligibility verdict is recomputed per activation, behind a
   global `Mutex`.**~~ ❌ **MEASURED AND RULED OUT 2026-09-01 — the premise is wrong; do not
   re-attempt.** It is *not* called per activation. The gate reads
   `if (arm.inline_name.is_some() || xcall_relower) && !arm.inline_installed.load(Acquire)
   && !ActiveBackend::declines_inline_upgrade(arm)`, and the `&&` chain **short-circuits**:
   the verdict is only reached for an arm that has an inline derivation or wants xcall
   re-lowering. Counted directly with a probe, over whole runs:

   | row | `declines_inline_upgrade` calls |
   |---|---|
   | `fib` | **21** |
   | `bintree` | 394 |
   | `ackermann` | 457 |
   | `pfib` | 2 176 |

   Against billions of activations, that is not a hot path at all. The fix was nevertheless
   built and measured — the static half of `arm_scalar_kind` memoized in a per-arm
   `OnceLock` (the two dynamic inputs, `i64_too_deep` and `self_global_ok`, left live), plus
   an `AtomicBool` fast path so the empty `I64_TOO_DEEP` set costs no lock. `make ab
   --floor` at N=9: `fib` +2.5% (floor 1.6%), `pfib` −1.9% (0.4%), `ackermann` +0.2% (1.2%),
   `bintree` +2.2% (2.2%) — **every row noise**. Reverted rather than shipped: it added a
   field to a hot struct for no measurable gain.

   **The lesson for the rest of this list:** this item was "confirmed by reading the cited
   code", and the reading was correct about what the function does and wrong about how often
   it runs. A `&&` chain above the call was all it took. Before building any remaining item
   here, *count the calls* — a five-line probe settles in one run what a careful read cannot.

   Original text, for the record: it calls `jit_runtime.rs`'s upgrade check calls
   `declines_inline_upgrade(arm)` on every entry while `inline_installed` is false — and
   for the scalar-register class (`fib`/`ack`) it stays false *forever*, so every
   activation pays `I64_TOO_DEEP.lock()` (a real `std::sync::Mutex` in
   `jit_lower/i64.rs`, despite its "lock-free-ish" doc) plus two full body walks with a
   per-`LetBind` scope clone. The memoization pattern sits one condition above:
   `xcall_wanted.get_or_init`. Cache the verdict per arm the same way; `pfib` (cross-
   worker lock contention) is the row to watch.
2. **Per-self-tail-iteration probes that could ride the reduction tick**
   (`exec_chunk.rs` self-tail paths): `take_current_mailbox_overflow()` is an
   unconditional `swap` — a full fence on x86 — on the shared `Arc<Mailbox>` cache line
   senders write, once per back edge, plus a second TLS borrow for
   `capture_hard_kill_pending`. The non-capture kill probe was already deliberately
   deferred to budget rollover (`scheduler.rs` `tick_reporting_hard_kill`); these
   weren't. A relaxed load-before-swap alone removes the fence from the ~always-zero
   case. Rows: `loop`/`collatz`/`sieve` at ceiling 1, `pingpong`/`ring`.

   > **2026-10-23: already CLOSED on reading — nothing to build.** Both probes left the
   > back edge in `73dc23cf` (2026-09-24): `loop_safepoint` reads only the heap limit and
   > the deadline per iteration, and the mailbox bound and the hard-kill probe run in
   > `quantum_checks`, once per quantum at the reduction rollover. The probe itself is no
   > longer a `swap` either: `take_overflow_hit` loads first and compare-exchanges only a
   > breach (KI-103, `6e75388f`). The premise was true when written and is not on this
   > branch.
3. ~~**`gc_due()` sums eleven slab `len()`s, 2–3× per call.**~~ ❌ **MEASURED AND RULED OUT
   2026-09-02 — small, and the reading is wrong twice.** Counted with a probe on `gc_due`
   itself, whole runs, warm:

   | row | `gc_due` calls | upper-bound share |
   |---|---|---|
   | `json` | 950 313 | ~2.6% |
   | `pingpong` | 819 611 | ~1.5% |
   | `sort` | 382 945 | ~1.2% |
   | `fib` | 225 039 | ~0.9% |
   | (empty program) | 4 998 | — |

   Two corrections to the audit text. **It is not 2–3× per call**: `slab_live_count` has
   exactly one caller (`local_live_count`), which `gc_due` calls once — one sum per
   `gc_due`, not two or three. And it is **not per activation**: `fib` makes 225 k calls
   against billions of activations, so this rides safepoints, not the call path.

   The share column is a generous UPPER bound (22 ops/call at 0.5 cycles/op); the real
   figure is smaller, because `gc_due`, `local_live_count` and `slab_live_count` do not
   appear **anywhere** in a warm `perf` profile of `json` — they inline and fall below the
   report's floor. Against that, the proposed fix puts a counter on every alloc and free
   site, which is the hottest code in the kernel and where a missed decrement silently
   corrupts the GC threshold rather than crashing. Not worth it.

   **Third item on this list whose premise did not survive counting** (see item 1, and the
   `env_get` note below). The pattern is now unmistakable: a source audit is evidence about
   what code *does* and none at all about how often it runs.

   > **Related, same session:** a warm profile of `json` was taken because `env_get` showed
   > at **9.95%** on a first profiling run and looked like a new finding. It is not: that
   > run booted a freshly built binary with a cold prelude cache, so the sample was
   > dominated by prelude *evaluation*. Warm, `env_get` does not appear in the profile at
   > all. Warm the boot cache for the exact binary you are profiling before reading a
   > startup-adjacent symbol — three separate wrong conclusions in this repo now trace to
   > cold-vs-warm.
4. **The interpreter's call-IC hit clones an `Arc` it only pointer-compares**
   (`vm_cache.rs` `vm_call_ic_hit` → `exec_chunk.rs` self-tail check). The JIT-side
   mirror already returns `Copy` data for exactly this reason (its doc prices the RMW at
   "~30M times" on `fib`); the interpreter path needs the same probe-by-pointer variant,
   cloning only when a real `Step` is handed out. `make ab-vm` territory.
   > **Shipped 2026-10-23 (`0210c242`), not measured — needs `make ab-vm` on the test
   > machine.** The unstaged self-tail already used `vm_call_ic_self`; the staged one now asks
   > it first too (identity-checked against the staged callee), falling back to the probe.
5. **Cheap allocation deletions, all confirmed in source**: `value_cmp` allocates two
   `String`s per symbol/keyword comparison (`symbol_name` where `symbol_name_ref`'s own
   doc says compare with it; `equality.rs`) and `to_vec()`s both vectors per vector
   comparison — every `sort` over keyword keys pays O(n log n) mallocs;
   `dispatch_identity` re-interns `"__id__"` per dispatch call *including from JIT guard
   code* (`vm_cache.rs`, `jit/rt.rs`); hashed-`table` ops rebuild every candidate key
   into the caller's heap per lookup and clone-then-drop the key on every overwrite
   (`table.rs` `find_idx`); `copy_cross_heap` materialises vector elements into a temp
   `Vec` **inside the mailbox lock** (`message.rs` — the window the L1 budget bounds);
   `MakeMap` mallocs a throwaway `Vec` per literal (`exec_chunk.rs`);
   `reset_frame_keep_captures` nil-fills the argument slots it overwrites on the next
   line; `dispatch` string-compares `name == "apply"` for every native callee;
   `promote_list` re-acquires the arc-swap guard per cons cell while `cur_gen` above it
   was deliberately hoisted (`heap.rs`); RUNTIME compaction still clones the whole
   `live_vm_arms` stack and take-and-reinserts the entire positions table — both
   patterns the LOCAL collector already removed, with the reasoning written beside them
   (`gc_runtime.rs` vs `gc.rs`).

   > **Status 2026-10-23 — shipped, none measured; each needs `make ab` / `make ab-vm` on the
   > test machine:**
   > - `value_cmp` borrows spellings and vector slices — `d42b0b62`.
   > - `dispatch_identity` / `map_get_inline` read a once-interned `__id__` — `8af3243a`.
   > - `table` string keys compare in place; `put` copies the key only to insert — `9d5922c4`.
   > - `MakeMap` (and `brood_rt_make_map_n`) builds without a throwaway `Vec` — `4c077028`.
   > - `reset_frame_keep_captures` replaced by a reset straight from the operands — `4306567e`.
   > - `dispatch`'s `name == "apply"` is a `NativeFn::is_apply` flag; a native callee goes
   >   straight to `call_native` — `0e84f2ec`.
   > - `promote_list` loads the code generation once; RUNTIME compaction walks
   >   `live_vm_arms` in place — `7a78d3d0`.
   > - `copy_cross_heap`'s temp `Vec`: the premise is half stale. The VECTOR arm it names
   >   already read its items straight off the slab (`93b7440d`, 2026-09-21), and the
   >   output `Vec` is not a temp — `alloc_vector` takes it as the vector's storage. What
   >   was still copied was a MAP's, a failure's and a SET's source entries
   >   (`map_entries` / `set_elems`) into a `Vec` walked once with `?`; the walker now reads
   >   them off the trie through `Heap::try_fold_entries`, same order, same charges —
   >   `c166e42d`. Shared by both copy targets, so every send's `Message` serialisation
   >   loses the same allocation.
   > - The RUNTIME positions-table take-and-reinsert: ❌ **rejected on reading — the
   >   LOCAL analogy does not hold.** The LOCAL collector retains in place because a minor
   >   moves only the nursery, so rebuilding re-hashed every *unmoved* old entry per minor —
   >   O(all positions) for O(nursery) of work. A RUNTIME compaction moves the whole
   >   current generation (`RuntimeForward::for_gens(cur, cur)`, and it bails unless
   >   `cur == 0`), so every entry it owns is re-keyed either way; retain-plus-reinsert
   >   would re-hash the same entries and add a `Vec` for the moved ones. The only entries
   >   it could leave alone are another generation's, carried verbatim. And it runs once
   >   per compaction, behind an adaptive `2 × live` threshold, beside a walk of the whole
   >   region that already costs at least as much.
6. **Message-path latency (scheduler side)**: `dirty_block()` — a whole-worker-queue
   drain that can spawn an OS thread — runs *before* the `wake_pending` early-out in
   `wait_for_message`, under the mailbox state lock; and `trim_on_park` (a full
   collection + slab shrink) runs while holding that same lock (`pool.rs` — the comment
   justifies correctness, not hold time; every sender and the kill latch stall behind
   it). Note while touching it: the trim→sysmon deadlock is prevented only by `save_ctx`
   incidentally clearing `CURRENT` first — worth an assert. Rows: `latency`, judged
   unpinned via its own p50/p99.

   > **2026-10-23: the `dirty_block()` half is CLOSED** — it now runs after the
   > `wake_pending` early-out (`b7abdcd7`). Not measured — needs the message rows A/B'd on
   > the test machine. `trim_on_park` under the lock is still open.
   >
   > **2026-10-23 (later): the `trim_on_park` half is CLOSED too** (`866728ff`), not
   > measured. Counted by reading, not a probe: the gate (three loads) runs on every park,
   > the trim itself only when capacity grew by half since the last one — so this is a
   > tail-latency item, not a throughput one. `park_on_receive` now asks the gate
   > (`Heap::park_trim_due`) under the lock and, when it is due, lets go, trims, and runs
   > its re-checks again (at most one trim per park). Letting go reopens only the
   > suspend → park window those re-checks already close: a message, a kill or an elapsed
   > deadline arriving meanwhile re-queues or retires the process. The deadlock note is
   > moot with it — no mailbox lock is held across the collection, so a `:gc` event it
   > emits has nothing to deadlock on. Judge it on `latency` unpinned (p99), plus the
   > message rows for the extra lock round trip on a trimming park.

The same audit's correctness findings are KI-91–97; the mailbox slot-table scan (item of
the same family as 5) was already fixed with KI-92 (`MsgRoots.free`).

#### The 2026-10-23 perf work, A/B'd — INDICATIVE, a GitHub runner (2026-10-23)

**Indicative only.** One shared `ubuntu-latest` runner (4 vCPU), not a benchmark box
(benchmarking.md §1); one session, so `--floor` bounds the noise within it and nothing
across runs (benchmarking.md §7). It answers "did the batch regress anything large" and nothing smaller.

`make ab BASE=32e71066 ARGS="--floor"` and `make ab-vm BASE=32e71066` — `32e71066` is the
commit just before the batch (`54ce653c` … `977a1e64`, the `perf(…)` commits above and in
§7.3's 2026-10-23 list), HEAD is `7ed008cf`. best-of-7, compute rows pinned to cpu2,
stdimage `:live` on both arms. The **control** is the same two sweeps with `32e71066`
rebuilt in a worktree of its own against the baseline binary (`ab-bench.sh -a <base>
--allow-same`, same Makefile and harness), run right after in the same job, so the runner's
own noise is on the page. Run [39950556262](https://github.com/broodlang/brood/actions/runs/39950556262),
artifact `ab-reports`.

| row (default tier) | base | HEAD | delta | floor | control (base vs base) |
|---|---|---|---|---|---|
| fib | 113 ms | 113 ms | +0.0% | 0.9% | −0.9% |
| pfib | 586 | 590 | +0.7% | 0.7% | +0.3% |
| bintree | 127 | 126 | −0.8% | 1.6% | +0.8% |
| nqueens | 130 | 129 | −0.8% | 0.0% | +1.5% |
| nbody | 266 | 251 | −5.6% | 4.9% | −3.1% |
| sieve | 74 | 73 | −1.4% | 0.0% | −2.7% |
| loop | 94 | 94 | +0.0% | 1.1% | +3.2% |
| collatz | 142 | 130 | −8.5% | 9.2% | +1.6% |
| primes | 86 | 88 | +2.3% | 1.2% | +0.0% |
| json | 149 | 146 | −2.0% | 0.0% | −1.4% |
| sort | 143 | 139 | −2.8% | 0.7% | −0.7% |

| row (tier 1, `make ab-vm`) | base | HEAD | delta | floor | control |
|---|---|---|---|---|---|
| pfib | 19259 ms | 19087 ms | −0.9% | 0.0% | −0.3% |
| spawn-live | 2235 | 2199 | −1.6% | 0.4% | +0.4% |
| fib | 3754 | 3893 | **+3.7%** | 1.5% | +0.8% |
| collatz | 4379 | 3926 | **−10.3%** | 0.0% | −1.6% |

Read: every default-tier row is inside the verdict's `max(5%, 2 × floor)` and the control's
own ±3% spread — no regression, and no win this rig can claim (`nbody` −5.6% and `collatz`
−8.5% sit on floors of 4.9% and 9.2%). At tier 1, `collatz` −10.3% is the one delta clear of
both its floor and the control (the script's verdict: improved); `fib` +3.7% is under the 5%
line but more than twice its floor and four times the control's +0.8% — the one row to
re-measure on a quiet box (a kept baseline binary, `taskset`-pinned best-of-15 base, base,
new at `BROOD_TIER=1` — benchmarking.md §6) before calling the VM call path flat.

**`fib` at tier 1, re-measured 2026-10-24 — five runners, and the sign follows the CPU.**
`scripts/ab-bench.sh --tier 1 --floor -b 32e71066 -n 21 fib` on five fresh GitHub runners
(`11f48010` against `32e71066`, nothing else in between), plus the same at the default tier:

| runner | tier-1 base | tier-1 delta | floor | verdict | default-tier delta |
|---|---|---|---|---|---|
| 1 | 2417 ms | +3.3% | 0.2% | noise | +0.0% |
| 2 | 4197 ms | −7.3% | 0.3% | improved | −0.9% |
| 3 | 4138 ms | −6.2% | 0.1% | improved | −0.9% |
| 4 | 2874 ms | +5.6% | 0.0% | regressed | +0.0% |
| 5 | 3809 ms | +2.8% | 1.3% | noise | +0.0% |

The base time itself spans 2.4–4.2 s, so these are different CPU models, and each runner's own
floor is tiny — the spread is between machines, not within a run. The two slow machines got
~7% faster and two of the three fast ones 3–6% slower; the default tier is flat on all five.
Not a regression to bisect — a few-percent effect whose sign depends on the microarchitecture
cannot be bisected on runners that differ by CPU. If the VM call path needs a verdict, it is a
pinned best-of-15 on ONE known machine (benchmarking.md §6), and the candidates are the
VM-call commits of the batch: the staged self-tail probe (`vm_call_ic_self`), the single
`vm_direct_eligible` read, and natives skipping `dispatch` (`NativeFn::is_apply`).

### 7.9 `row-sum`'s `call-mediated-boxed` bail — CLOSED 2026-09-20: the float-slot clause is removed

> **Measured and decided 2026-09-20.** The clause was lifted behind a lever and A/B'd
> against a fixed baseline binary (`make ab --floor`, best-of-7, both images live): every
> row inside its floor — `mandelbrot` −2.2%, `nbody` −1.1%, `reduce` −4.8%, `pipeline`,
> `spawn`, `collatz`, `matmul`, `fib`, `json`, `supervisor` 0 to −1%. At `BENCH_N=1400`
> (`perf stat`, `taskset -c 2`, three reps, ±0.24%): `mandelbrot` **−4.3% instructions,
> −4.7% cycles, −4.2% wall**; L1-icache misses 2.77M → 3.25M (+17%) against 4.5G cycles —
> the price this entry asked to be read, and it is nothing. Across the corpus the clause
> vetoed exactly ONE arm (`row-sum`; `nbody`'s four refusals fail the self-loop test, not
> this one), so it protected nothing it was written for and cost the one row it reached.
> Removed rather than narrowed (ADR-011 — a dynamic "are the float callees native"
> condition would be machinery with no measured case); `BROOD_FLOAT_VETO=1` restores it for
> a bisect. Guard: `tests/jit_eq_join_test.blsp` §6 (sabotage under the lever: `:bailed`).
> Lever 3's "arm with an inline variant" question below is moot for `row-sum` — it lowers
> through the ordinary gate now, inline swap and all. The original entry follows.

KI-109 closed without needing this: `mandelbrot` came back to the 0.19.1 column when lead 1
stopped `->float` deopt-thrashing. That entry hands this on as an improvement candidate and
says to bring numbers. Here is everything short of numbers.



**Which clause rejects `row-sum`, by experiment.** `plan_general_lowering` bails a named
defn when all four hold: `dbg_name.is_some()`, `non_tail_call_count >= 1`, `!has_inline_vec`,
and `(!has_self_loop || has_float_slot)`. On a mandelbrot-shaped reproduction (the prelude's
`->float`, a recursive float `esc`, a per-row accumulator), `row-sum`'s own op list ends in
`SelfCall` — so `has_self_loop` is TRUE and the fourth clause can only be satisfied by
`has_float_slot`.

Isolated by changing one thing. Two programs identical but for the accumulator's type —
same callees, same non-tail calls, same self-tail loop:

| accumulator | `row-sum` |
|---|---|
| `0.0` (float) | `[jit-bail] arm=row-sum reason=call-mediated-boxed` |
| `0` (int) | `[jit-ir] arm=row-sum inline-swap-installed` — **lowers** |

So the float-slot carve-out is the whole reason, and nothing else in the gate is implicated.

**Why that carve-out may now be stale.** Its stated premise is a self-tail loop is admitted
"UNLESS the profile shows a `Float` slot (a recursive `f64` accumulator like `newvel`, whose
floats still arrive **boxed from calls** — no win)". That was priced when a float-context arm
applied to an int deopted; lead 1 (`83c984fc`) changed exactly that. On the same
reproduction, before and after, same program:

- at `95ecfad3`: `[jit-bail] arm=->float reason=deopt-thrash-latched deopts=16` — interpreted
  forever, so every float `row-sum` received did arrive boxed, from the VM;
- at `d234b944`: `->float` lowers, no latch.

The condition the carve-out prices — floats arriving boxed from a call — is the condition
lead 1 removed for this shape. Whether that is enough to make admitting `row-sum` pay is a
measurement, not an inference; what is established here is only that the premise changed and
the clause has not been re-priced since.

**The candidate, and how to price it.** Narrow the veto, do not remove it: §7.1 already
measured removing the whole gate (nqueens +20.2%, spawn +71.8%) and the entry above records
why feedback cannot learn a cost model. The narrowing to try is to make "floats arrive boxed"
a *tested* condition rather than an assumed one — veto only when the arm's float-producing
non-tail callees are themselves not native at tier time.

Price it on **icache misses, not wall time**, as this entry's own instruction says:
`perf stat -e instructions,cycles,L1-icache-load-misses,iTLB-load-misses`, `taskset -c 2`,
`BENCH_N=1400`, three reps a side. Then `make ab --floor` interleaved. **The rows that must
not regress are the ones the carve-out was written for**: `nbody` (`newvel` is the named
example), and the non-float self-tail loops the comment says it preserves —
`fold--loop`, hence `reduce` and `pipeline`. `spawn` is the gate's other measured victim and
is worth a look for the same reason, though it turns on named defns generally rather than on
this clause.

**Caveat, stated plainly: none of the above is a performance claim.** This session could not
run benchmarks on its machine, so what is recorded here is a bail-trace and IR-dump
diagnosis — which clause fires, and that its premise changed — and not evidence that
admitting `row-sum` is faster. Anyone taking it forward starts by measuring, not by
implementing.
**Lever 3 never tested this arm — the record is wrong, and now it says so.** KI-109 prices
"`BROOD_XADMIT=1` (admit `row-sum` at the hot stage): **noise** — 583/601 and 580/565 ms
interleaved", and KI-100 recorded the same. Hot admission cannot reach `row-sum` at all. Asked
directly (`BROOD_XADMIT=1 BROOD_JIT_BAIL_TRACE=1`, this session):

```
[jit-xadmit] arm=row-sum nslots=14 cap=8  declined: has an inline variant
[jit-xadmit] arm=row-sum nslots=14 cap=16 declined: has an inline variant
```

Two independent conditions exclude it — `arm.inline_name.is_some()`, and the frame cap, which
is **8** against this arm's **nslots=14**. Both arms of that A/B ran identical code, so the
measurement is a control-vs-control: "no difference" for the one reason indistinguishable from
"no effect". The same shape as a gate that passes because it scanned nothing.

**What was added so this cannot recur.** A lever with no signal is unfalsifiable, and that is
the actual defect here — bigger than the clause it was hiding:

- `BROOD_JIT_BAIL_TRACE=1` now also reports what hot admission did with a refused arm
  (`[jit-xadmit] arm=… nslots=… cap=… admitted` / `declined: <which condition>`). One line
  answers what cost this session an hour of inference.
- `BROOD_XADMIT_MAX_NSLOTS=N` overrides the frame cap (default 8, unchanged), so the
  experiment can reach a wider arm once the inline-variant condition is dealt with.

Default behaviour is untouched: with neither variable set the run lowers the same 106 arms and
prints nothing. Gates green — 28 JIT Rust cases, `jit_effect_once_test`, `tw_reentry_test`, the
float-promotion guard, and both flag-catalogue directions.

**So the state of lead 2 is: still unmeasured, but now measurable.** Anyone taking it forward
starts by deciding whether an arm with an inline variant should be admissible at all — that
condition, not the float-slot clause, is what stops `row-sum` today — and prices it on icache
misses with `nbody`'s `newvel` and the non-float self-tail loops as the rows to protect.

**Why this is worth keeping even though KI-109 closed.** The finding is about the GATE, not
about `mandelbrot`: any named self-tail defn that accumulates a float and calls out is
rejected on a premise that was measured under a runtime where the callee could not stay
native. That class is wider than one benchmark row, and nothing else records which clause
fires or that its premise moved.

### 7.10 Every JIT give-up path names itself — and what the names say (2026-09-12)

**The finding that motivated it.** `BROOD_JIT_BAIL_TRACE=1` on the string-heavy rows read
`lowering-returned-none` as the #1 bail reason: **42 arms on `json`, 25 on `regex`, 13 on
`base64`**. That label is the printer's *fallback* — it means the lowering answered `None` and
nothing said why. You cannot unblock what is not named, and these rows are the ones furthest
behind every other runtime (`json` 33× the actor runtime), so the "unexplained" bucket sat exactly where
the work was.

**Three sources, none of them a missing trace.** (1) The `Option`-returning lowering has ~80
`?` sites and ~10 leaf `return None`s, and only three sites ever recorded a reason. (2) The
three internal printers — `trace_lower_bail`, `trace_lower_bail_inst`, `jit_plan::trace_bail` —
*printed* an arm line but never *recorded*, so `trace_lower_declined` followed each with a
second line for the same arm reading `returned-none`: most "unexplained" bails were the
explanation's own echo. (3) `plan_general_lowering`'s `Err(BailReason)` was dropped by `.ok()?`.

**The model now: every internal site records, one printer prints.** `bail(reason)` and
`Option::or_bail(reason)` in `jit_lower.rs`; the recorder carries an optional detail
(`emit-unsupported-inst:MakeVector`); `trace_lower_declined` is the only `eprintln!`. Wrapping
rule, because the recorder is last-writer-wins: name **originators** (`stack.pop()`, a Cranelift
`Result`, an unset field), never a call to a helper that names its own refusal.

| row | before: lines / `returned-none` | after: lines / `returned-none` |
|---|---|---|
| `json` | 86 / 42 | **85 / 0** |
| `regex` | 46 / 25 | **55 / 0** |
| `base64` | 31 / 13 | **74 / 0** |

(`regex`/`base64` lines rise because refusals that used to be one unexplained line are now one
explained line each; `json` falls because its duplicates outnumbered its hidden ones.)
Sabotage-verified: removing the plan gate's record alone brings back 40+ `returned-none` on
`json`.

**What the names say — the leads this earns, in priority order:**

1. **Cranelift rejects the generated code for five `json` arms** — `json/num-end`,
   `%match-parse-clause`, `%match-splice-fail-in`, `%pattern-vars`, one `<closure>` —
   `reason=cranelift-define-function`. These reach codegen and fail *inside* Cranelift, then
   run on the VM at ~27× the native cost. Unknown before today. Next: log the `Err` text
   under the flag; it is a verifier or legalizer message that names the bad instruction.
2. **`operand-stack-underflow`** in `%register-impl` and `%require-notify-each`: the lowering
   pops what the chunk never pushed. Both carry `MakeVector`/`Pop`. A stack-model divergence —
   either an unmodelled opcode or a real lowering bug that the deopt path has been hiding.
3. **`tail-nonempty-stack`** in `%match-compile-clause`.
4. **`call-mediated-boxed` is 40 of `json`'s 85** — the §7.1 profitability gate, correctly
   rejecting (closed there). But the arms it rejects are prelude generics (`seq`, `nth`, `get`,
   `map`, `filter`, `reverse`), called from everywhere, so the gate's *cost* is wide even where
   its *decision* is right. That is the argument for a **baseline tier** — a no-speculation
   lowering that removes dispatch overhead without type guards, so a rejected arm runs at
   ~3-5× native rather than the VM's ~27× — not for loosening the gate. Not yet an entry in
   this file's option list; recorded here as the shape the names point at.

### 7.11 Pre-compilation, counted — the bytecode idea is dead, the JIT's cost is elsewhere (2026-09-12)

**The plan this measured.** After ADR-329, "persist compiled chunks in the stdlib image" was
the next item. Count the calls first: a throwaway probe (three `Instant` accumulators, dumped
at `run_program` exit, restored from backups) split the compile side of `json` at default N,
warm boot, 140 ms wall, three runs each:

| stage | time | count | thread |
|---|---|---|---|
| macro expansion (`macros::compile`) | 0.2 ms | 5 forms | program |
| `compile_arm` (Node → bytecode) | 2.5 ms | 243 arms | program |
| Cranelift lowering (`lower_arm*`) | **92–118 ms** | 206 arms | `brood-jit` |

`regex` 71–82 ms / 177–193 arms, `bintree` 36 / 100, `sort` 38 / 118; expansion + bytecode
under 3 ms on every row. **Persisting bytecode saves ~10 µs per arm** — against a
serialised-IR format for a `Chunk` that is not self-contained (IC atomics, `NodePtr`s,
`ConstVal::Handle`) and that the JIT does not even lower from (it reads `arm.body`). Struck.

**Where the Cranelift time goes** (`make perf-brood` + `BROOD_TRACE_LOWER=1`, then named `BROOD_COMPILE_TRACE`; `json`): 128
compiles, 79 ms, **97% initial tier** (2 deferred compiles landed before exit). Median 275 µs,
p90 1.4 ms, max 7.6 ms (`json/object-acc`); top 10 arms = 48% of the time, top 25 = 71%. Arms
that also carry a bail line account for **9.5 ms** — so "persist the tiering decisions and skip
the bails" caps at 12% of the compile thread. Struck. On the thread itself (symbolized perf)
regalloc2 is ~20%, the verifier ~7% (§7.2 says why it stays), egraph ~3%.

**Single-pass regalloc, tried and rejected.** Cranelift 0.134 has `regalloc_algorithm =
single_pass`. One flag: the compile thread's share of `json` fell 36% → 28% of task-clock
(≈ −25% compile CPU) and `json N=500` −8.9% unpinned — but **`fib` +48%, `nbody` +47%,
`mandelbrot` +35%, `bintree` +26%** (best-of-5, same for pinned). Rejected as a global setting.
As a *baseline* tier it would need the hot re-lowering to replace it on every arm that matters,
and `fib`'s scalar-register worker declines its upgrade by design — the first compile IS the
final code. A real fast/opt split is a tiering redesign for ~20 ms of *background* CPU per run.
Not now.

**The compile thread is not the main thread's cost.** `perf stat`: `json N=500` JIT 116 ms
task-clock (main 52, `brood-jit` 60) vs `BROOD_TIER=1` 54 ms; N=2000: main 125 vs VM 147.
So the main thread's CPU under the JIT is **equal to the VM's at N=500 and −15% at N=2000**,
and native arms are 0.6–1.9% of samples. `json` barely runs native code: 114 of its 142 tiering
attempts are `call-mediated-boxed` (§7.1, correctly), and the §7.1 hot-admission path hands a
refused arm to the *deferred* queue, which drains only once the primary is empty — never, in a
140 ms run. Pinned (`make ab`'s compute rows), the compile thread is paid in full: `json
N=2000` 130 → 204 ms. Unpinned on 12 cores, the wall gap (70 vs 50 ms at N=500) is not CPU and
not a futex (`strace -f`: the executing thread never waits); the JIT run has 25 MB more RSS
and `kernel_init_pages` at the top of the kernel share. Left there.

**Deopts are not the cost either.** `BROOD_DEOPT_TRACE`: **17 560 deopts** on `json N=2000`
(`any?` 5 207, `json/skip-ws` 4 330, `json/emit` 5 288, `object-acc` 1 749) — polymorphic arms
oscillating below the 16-*consecutive* latch. Symbolized profile: `deopt|ckpt|resume` is
**0.2–0.3%** of samples. The latch is fine; leave it.

**A trap that cost an hour: the first run after a rebuild is a COLD boot.** A fresh
`release-fast` binary's first run source-boots the prelude and writes the image, so a profile
taken on that run puts `Heap::env_get` at 13.5% and `eval_tail_loop` at 5% (the tree-walker
expanding 544 prelude forms), and `BROOD_DEFER_DBG` reads 1 435 deferrals (`cond` 317, `and`
216 …) where the warm run reads 45. Run once, then measure — the same rule as the stdlib image,
one artifact over.

**What is left standing, in order** (revised the same day — see the strike-through):

1. ~~**The gate-refused arms never reach the hot stage** — the deferred queue starves behind
   the primary.~~ **Measured, and wrong.** A probe on the enqueue and compile sites (ten rows,
   default N): deferred queued = deferred compiled on every row (0–3 items — the xcall/inlined
   upgrade qualifies few arms), the compiler thread goes **idle 42–72 ms into every run**, and
   the primary compiles everything queued. Hot admission is also `BROOD_XADMIT=1` opt-in and
   closed on cost grounds in §7.1. What the same probe DID show: **`startup` alone queues 139
   arms in 18 ms** — at a threshold of 8 the boot path tiers itself, and a row's hot arm waits
   in the FIFO behind it. → **ADR-333: `TIER_THRESHOLD` 8 → 128 with a back-edge weight** —
   `spawn` −31%, `fib` −18%, `bintree` −14%, `collatz` −14%, `pipeline` −11%, unpinned
   interleaved with a same-binary control. A hotness-ordered queue is the follow-on lever if a
   row ever shows an arm waiting behind genuinely hot work; with boot out of the queue none does.
2. **Duplicate compiles.** The bytecode half is closed: the 44 repeats of a `Body` key on
   `json` are `probe_arm_for`'s documented throwaway copies for the JIT leaf probe (one cold
   compile per caller→callee edge, ~0.6 ms). The Cranelift half is open: `map?` ×6, `set?` ×5,
   `not` ×5 lowered in one process (~8 ms of compile thread) despite the `published` dedupe;
   either six distinct arms carry that name or the dedupe misses. **Re-counted at 128
   (`BROOD_JIT_DUMP_IR` headers, `json`): 41 arms lowered, 14 of them a name already lowered
   (`not` ×4, `vector?`/`string?`/`map?`/`int?` ×3) — ~4 ms of background thread.** The
   likely mechanism is the same throwaway: `probe_arm_for`'s uncached copy is handed to the
   leaf inliner, and if the residual call of a partial splice dispatches through THAT arm
   object, each caller→callee edge tiers its own `map?`. Unverified; not worth 4 ms until a
   pinned row says otherwise.
3. **Per-activation cost of a not-yet-native arm**: `i64_too_deep` + `jit_shared_lookup`
   (a hash probe) run on every activation while `jit_code` is null/QUEUED — ~3% of `json`'s
   main thread at a threshold of 8; at 128 an arm spends 16× longer in that state. **Tried
   and NOT landed (2026-09-12):** probing on the first activation and every 16th after, with
   the `Mutex` behind `may_adopt_shared_code` taken only on a probe, measured **noise on all
   ten rows** under `make ab --floor` — `collatz` −3.8% (floor 0.8%), `sort` −2.2%, `json`
   −1.4%, the rest ±1% — nothing clears `max(5%, 2×floor)`. The path is 16× longer-lived at
   128 and still does not show; §7.8's rule applies (implemented, measured noise, reverted).
4. **A persistent native-code cache** is the only pre-compilation with a prize left, and the
   prize is *latency to native* on short runs plus the whole compile thread when cores are
   scarce. It needs relocation of the `brood_rt_*` absolute addresses (PIE), the `ConstVal`
   handles baked as immediates, tag-snapshot keying and epoch validity — a multi-day project
   whose failure mode is wrong code. Not until 2–3 are done and a row still wants it.

### 7.12 After the threshold: where the call-heavy rows' time is, counted (2026-09-12, evening)

The four items from the post-ADR-333 plan, each taken to its measurement. Everything here is
at `TIER_THRESHOLD` 128 on `d7a36979`.

**1. The gate-refused class IS the hot core of every call-heavy row.** A throwaway counter
on the BAILED branch of `jit_tier_in_frame` (activations of arms the gate refused, per run):

| row | refused arms | activations | the top of the list |
|---|---|---|---|
| json | 24 | **107 952** | `seq` 12.8k, `reverse` 11.3k, `json/json-value` 9.7k, `->string`/`%identity-of` 8.2k, `json/needs-escape?`/`enc-string`/`enc-escapes` 7.8k |
| nqueens | 14 | **108 702** | `solve` 34.8k, `range` 34.1k, `reduce` 34.1k |
| regex | 20 | 74 718 | `count` 19.3k, `regex/regex-compile` 18.9k, `regex/regex-exit` 18.4k |
| matmul | 14 | 69 814 | one `<closure>` 62.4k (`chunk-outside-jit-subset`) |
| nbody | 12 | 56 132 | `advance` 49.1k (five calls in a row, no loop) |
| wordcount / sort / pipeline | 11–12 | 5.5–8.6k | `seq`, `reverse`, `%match-count-sym`, `%match-splice-fail-in` |

Symbolized `perf` of the main thread, warm run, grouped: **dispatch (`exec_chunk`,
`vm_run_bc`, `dispatch`, `push_frame`, `jit_tier`) is 43% of json, 50% of regex, 33% of
nqueens, 30% of pipeline**; native arms are 4% of json. So the interpreter's dispatch of
these refused arms is the single largest cost on the rows that are 5–8× behind the field.

**Leaf admission — built, traced, NOT landed.** The idea: the gate counts `int?`/`vector?`/
`not` as calls, but the leaf inliner would splice exactly those, so gate the *spliced* body
and admit a refused arm through its derivation when no Brood→Brood call survives (a Rust
builtin is one FFI, not the ceremony the gate's cost model measured). Implemented on the
BAILED branch with the inlined-upgrade's swap; measured on json/regex/nqueens with the new
decline traces (kept — `BROOD_INLINE_DBG` now names why a leaf probe declines):

- `seq` (74 nodes) and `get` (77) have **no derivation**: the leaf probe reuses the
  self-inliner's caller bound `SELF_INLINE_MAX_BODY = 64`. Raisable.
- The heavy refused arms **keep real Brood calls after splicing**: `%identity-of` 1
  (→ `get`), `json/enc-key` 3, `json/json-object` 2, `record?` 1; `reverse`, `count`,
  `regex-compile`, `solve`, `range`, `reduce`, `advance` have no leaf callee at all.
- A derivation is **stale after any `def`** (`%match-bind-sym?` on regex: `leaf-derivation-stale`).
- The one arm admitted on json, `json/num-end`, fails in Cranelift's `define_function` —
  the same five-arm failure §7.10 lead 1 named, now blocking a second path.

Net: one arm on json, zero installed. The mechanism is correct and reaches ~a fifth of the
refused activations at best (`seq`/`get`/`nth`, after the bound and the staleness); the
other four fifths are arms whose cost is the **native→native call**. That is the lever,
and it is not a gate tweak: a call convention cheap enough that admitting a call-mediated
arm wins (§7.5 increment 4's X-register convention), or equivalently a baseline tier whose
calls do not pay `jit_run_fast_link`'s field save/restores and frame window. Days, not
hours; the numbers above are its case.

**2. The float/array rows.** `nbody`'s `advance` (49k activations) is refused for being
five calls with no loop; `matmul`'s hot `<closure>` (62k) is `chunk-outside-jit-subset`; its
def'd rows are RUNTIME-region vectors, which `vector_ref` sends to the `brood_rt_vector_ref`
FFI (the inline slab read is LOCAL-only). Typed float vectors are not the first move: the
first two are the same call-cost problem as item 1, the third is extending the inline read
to the RUNTIME region.

**3. The process rows** (`BROOD_PERF_STATS`, shares of `ns_quantum`): receive + matcher is
**40% of `supervisor`** (`ns_receive` 305 ms + `ns_match_run` 218 ms of 1.31 s), **55% of
`ring`** (400 + 145 + 61 of 1 027), **35% of `spawn-live`** (1.82 s + 1.26 s of 8.9 s, plus
`ns_spawn` 1.07 s and `ns_teardown` 0.32 s). And `spawn-live`'s inline caches miss as often
as they hit — `call_ic` 921k/921k, `global_ic` 900k/905k — because every spawned process
starts with cold per-process caches (ADR-215 shares the compiled arm, not its ICs). Two
leads: receive/matcher cost (§7.3's receive-as-native-exit) and a warm IC seed for a
spawned copy of a shared arm.

**The call itself, counted (later that evening).** A 5M-iteration native loop with one
native call read 640 instructions per call — and 40% of that was KI-133 (a preempted loop
resumed on the interpreter through its callee's frame). Fixed, the loop read **~390
instructions / ~95 cycles per native→native call** against ~1 400 for the VM's — and the
post-fix profile said where: **40% of the loop's samples were the Rust-side call path**
(`jit_run_fast_link` 20%, `brood_rt_fast_frame` 8%, `stacker::remaining_stack` + `psm` 6%,
`brood_rt_push_room`, `brood_rt_fastlink_base`, `brood_rt_roots_base`) with the §7.5 inline
xcall blob installed on the caller and idle. The blob's guard excluded native depth 0 —
"it would need the stack-limit stamp" — but the stamp is an absolute stack address laid down
when the outermost native frame is entered, and a call from that frame cannot move it; the
exclusion sent every call from a program's top-level loop down the FFI path, which then
re-stamped through `stacker` per call. Guard changed to `depth < 64` and the per-call
re-stamp in `jit_run_fast_link` removed: the loop reads **1.68 G instructions, ~234 per
call** (from 390; from 640 at the day's start), cycles 0.72 → 0.54 G. The rows read noise
under both protocols — their hot loops are gate-refused or interpreted, so nothing on the
corpus makes native calls from a depth-0 native loop; user code with a main loop calling
helpers does. Then the callee's entry: every native arm fetched its `roots` base pointer through the
`brood_rt_roots_base` FFI at entry and again after every call — a `call`/`ret` and a
callback for one pointer load the blob was already doing directly (`RootsBuf`'s header is
pinned at +0/+8/+16). Six sites → one `load`: **1.68 → 1.59 G, ~218 per call**; the
call-free loop and the spliced one move ~1.5% the same way. What remains of the 218 is the
blob itself (frame nil-fill, ~14 heap-field saves/restores, the gateway sequence), the
callee's stack-limit check and tick init, and `read_out` — the next number for the
convention work to beat. On the rows: `make ab --floor` pinned `pfib` −5.3%
(improved), fib/bintree/nqueens/nbody/mandelbrot −1…−3% under their floors; unpinned
interleaved bintree −2.8%, nqueens −3.2%, json −2.1%, collatz −2.2%, nbody −2.0%, base64
−2.0%, nothing the other way.

**Hot admission, re-tested at 218 instructions per call — §7.1's verdict holds.** The
gate's cost model was measured when a native call cost 640 instructions plus KI-133's
preemption churn; with both gone the question deserved one env var: `BROOD_XADMIT=1`
(9 arms admitted on `json`, 4 installed) reads **+1–5% instructions** on json/regex/nqueens/
pipeline, and with the frame cap lifted (`BROOD_XADMIT_MAX_NSLOTS=32`) **+8–23% instructions,
+7–15% wall** on wordcount, sort, base64 and spawn; fib/bintree/nbody flat. A call-mediated
boxed arm's native code — boxed values, tag guards, the deferred compile of a big body —
costs more than the interpreter it replaces, whatever the call costs. Admission is closed;
the number that is left for these rows is the VM's own call, ~1 400 instructions
(`BROOD_TIER=1` on the same loop: 11.0 G vs 4.0 G call-free), paid by every refused
activation — 108k of them on `json`.

**A VM→native DIRECT call — the biggest lever, ATTEMPTED and REVERTED 2026-09-13 (a runaway).**
The counts say it plainly: on the corpus the VM does not make many *VM-level* applies, it makes
**VM→native entries** — `json` 193k `jit_native` against 42k `vm_apply` per run, `nbody` 250k,
`nqueens` 35k with 721k native→native links beside them. Each of those 193k is a chunked
non-tail `Call` whose callee is already native, and today it exits `exec_chunk` to the driver
(frame save, `push_frame`, the loop-top safepoints, the tier check, re-entry — the VM's own
call is ~1 400 instructions: `BROOD_TIER=1` on the 5M-call loop reads 11.2 G vs 4.1 G call-free)
only to run code that is native. Taking `jit_run_fast_link` straight from the VM Call site — the
same link a native caller takes — should replace ~1 400 with ~220. The wiring (exec_chunk's
non-tail `Call`, site present, global env, depth/headroom ok → `vm_call_ic_fast_link` →
`jit_run_fast_link`) built and compiled, but `json` aborted on a **103 GB allocation**
(`103079218656 ≈ 2^32 × sizeof(Value)`): a roots-index underflow **now root-caused by reading** (`exec_chunk.rs`, the non-tail `Call`
arm): at a **staged** call the callee VALUE is on the operand stack, so `drop_base = n - argc
- 1` and the args are `[drop_base+1, drop_base+1+argc)` — but I passed `drop_base` as
`jit_run_fast_link`'s `stage_base`, and the link stages args from `[stage_base,
stage_base+argc)`, so it read the callee-value slot as arg 0, dropped the real last arg, and
the native body computed a garbage allocation size. **The fix is one line: `stage_base = n -
argc`** (the true arg start, whether or not the head is staged), and on `Done` `truncate_roots(drop_base)`
then `push_root(ret)` so a staged call's callee slot is dropped too — the VM's normal
"result replaces the whole call frame" convention; `jit_run_fast_link`'s own Done/cold paths
truncate to *its* `stage_base` (= `n-argc`), leaving `roots[drop_base]` for the caller to drop.
The non-staged `head: Some(sym)` branch already has `drop_base = n - argc`, so it was correct;
only the staged branch underflowed. Reverted rather than shipped because a JIT correctness
path must clear the fuzz-differential + repeated suite first, and the box was memory-bound this
session (every build-heavy task OOM-killed — `/tmp` is a 16 GB tmpfs and the suite spikes free
memory below the guard; see the disk-cleanup memory note). **Next session: apply the one-line
`stage_base` fix, checksum every row against the pre-change binary, `scripts/fuzz/run.sh`, then
land.** This is the lever — a fifth of `json`/`nbody`'s instructions.

**4. A hotness-ordered compile queue — not needed.** The queue probe (§7.11) showed the
compiler idle from 42–72 ms into every row once boot stopped feeding it; what remains
arrives one arm at a time. Ordering a queue that is rarely deeper than one changes nothing
measurable. Closed on the count.

### 7.13 The VM→native direct call LANDED — as the frame path with the round trip cut out (2026-09-13)

§7.12's lever, taken to a landing, and two things it found on the way in.

**What shipped.** `exec_chunk`'s non-tail `Inst::Call`, once the call IC has resolved the
callee to an arm with native code INSTALLED (`vm_direct_eligible`: a real pointer, exactly
`argc` required params, no optionals/rest/captures), lays the callee's frame out itself at
`drop_base` — params, then nil to `frame_size_for_new_entry()`, which is what `push_frame`
would have built — installs the callee's IC block cursors, roots its env, and enters the
SAME `jit_tier_in_frame` the driver enters after a `ChunkExit::Call`
(`vm_call_native_direct`, `jit_runtime.rs`). So the hot-reload epoch guard, the frame-size
agreement, shared-code adoption, the inline/xcall swaps, the suspend latch and deopt
feedback are the frame path's, by construction. Only the outcome's *route* changes:

| outcome | frame path | direct call |
|---|---|---|
| 0 value | frame pop, `push_root` in the caller | `push_root` at the call site |
| 3 error | `Some(3)` arm, callers attached | parked error → `Err` from `exec_chunk`, same trace |
| 4 staged tail | `jit_dispatch_tail` → `ChunkExit::Tail` (frame reuse) | the same `dispatch` → `ChunkExit::Call` — same base, same depth |
| 1/2/None | settle in the frame, resume/`Preempt`/`exec_chunk` | `ChunkExit::CallResume`: the driver adopts the in-place frame and runs **the same settle routine** (`settle_native_frame`, factored out of the frame path so the two cannot drift) |

Nothing runs nested. That is the whole design, and it is there because the first cut did
not have it.

**Found on the way in, #1 — the native→native fast link's outcome-4 handling is nested, and
that is a scheduler hole when a VM frame reaches it.** The first cut called
`jit_run_fast_link` from the VM (the native caller's own link). Its `4 =>` arm follows the
staged tail call with a nested `apply_value` — fine for a native caller, whose whole
activation is already under a gateway — but from a VM frame it put every `fill` →
`start-child` (native, one tail call) → `gen/call` → `receive` chain under a native gateway,
where a park cannot be captured. **19 820 dirty worker parks on the `supervisor` row against
0 for the frame path.** The row still read −16.8% — dirty parks are not slow, they are
*unfair and unmigratable* — which is why a timing-only gate would have shipped it.
`crates/cli/tests/vm_direct_call.rs` pins the count at 0 for exactly that shape, refusing to
be vacuous (it asserts the wrapper lowered).

**Found on the way in, #2 — `vm_call_ic_fast_link` handed back NATIVE flat cells as Brood
links.** `vm_fast_link_publish_native` marks a builtin's cell with `nslots == u32::MAX`; the
IR branches on the marker before it ever reaches the probe, so both JIT callers were safe by
their pre-check, not by the function. The VM has no pre-check: `%table-incr`'s fn pointer
ran as an arm with a 4-billion-slot frame — `memory allocation of 103079218656 bytes`
(2³² × 24) on `json`, `regex`, `wordcount`, `supervisor`. This is the "runaway" §7.12
attributed to a `stage_base` slip; that diagnosis was wrong. The probe now refuses the
marker (unit test `fast_link_tests`, sabotage-verified), so every caller is safe by
construction.

**And one more, in the second cut: the callee ran without its IC block cursors.**
`jit_tier_in_frame` does not install them — the driver does, on frame push — so the callee's
publishes landed in the caller's block at the callee's site indices (KI-20's shape: never a
wrong answer, both arms cache-cold). `nbody` read **+24.5%** with 329k IC hits turned into
304k misses; `set_ic_bases(callee_bases)` around the call and it is −2.4%. The counters
found it in one run; the timing alone would have said "regressed" and nothing else.

**Measured** (`make ab --floor` against `e566483d`, 15 rows, box idle): **`mandelbrot`
−12.0%**, **`supervisor` −5.4%**, `nbody` −2.4%, and every other row inside its floor —
`json` −1.5%, `regex` −1.6%, `nqueens` 0.0%, `bintree` +2.4% (0.0% floor; the sweep
before read +4.9% and the one before that +1.6% — code-layout noise between binaries, the
class §2k documents). Smaller than the nested cut's numbers (−24% / −17% / −9%), and the
difference is the price of honouring outcomes at frame level; `json`'s 31k deopts per run
resume at their checkpoints in the frame again rather than as nested `vm_apply`s, which is
why it stopped losing. The `vm_native_link` counter (perf-stats) says how many calls took the
path: 252k on `nbody`, 162k on `json`, 650k on `supervisor`.

**What this leaves.** The VM's own call — `~1 400` instructions for a VM→VM `Call` — is
untouched; this only removes the round trip for a callee that is already native. The
gate-refused arms themselves (`advance`, `solve`, `seq`, `reverse`) still interpret, and
their calls to each other still pay the full protocol. `json`'s 31k per-run deopts are a
lead of their own: an arm deopting on every activation without latching (only
`deopt_watch` arms feed `jit_deopt_feedback`).

### The measurement discipline (each of these burned someone this week)

Image `:live` on **both** arms, verified per run (`(stdimage/status)` — any commit
invalidates every image). JIT warm and engaged on both, and the lever under test seen to act on
the side that claims it: `BROOD_LEVERS=1` prints what every lever did (rewrites applied, native
arms installed, a code-generator panic that switches the JIT off and leaves every answer right),
and `ab-bench` reads it on both sides, aborting on a panic and printing the rewrite levers that
differ (KI-435). A switch that changes expansion keys every cache of
expanded code, so neither side is served the other's (`%expansion-modes`); A/B one with
`ab-bench --switch VAR=VAL`. **Interleave every arm in one command, three-way when there is a chain** — §2k exists
because a saved baseline binary drifted 10% between sessions. Floors measured; a delta under
~2× floor is noise. **And a same-binary floor cannot see cross-binary noise**: on a
concurrency row (unpinned, all cores), scheduler wake-latency variance plus per-binary code
layout put wall-clock deltas of ±8% between binaries whose `perf stat` instructions/cycles
are flat — a phantom "spawn +7.5% from upstream" was retracted this way (2026-08-30).
Confirm any cross-binary regression on a concurrency row with
`perf stat -e instructions,cycles` before reporting it. (The stdimage check in the first
line is now enforced by `ab-bench` itself — footgun 6 in the script.)
