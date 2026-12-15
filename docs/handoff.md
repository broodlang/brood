# Handoff — the current state, and where to pick up

**This page is the current picture only, rewritten in place each session — not a log.** The
narrative and the measurements live in [`devlog.md`](devlog.md) (dated entries, newest at the
bottom); decisions in [`decisions.md`](decisions.md); bugs in
[`known-issues.md`](known-issues.md); the plan in [`../ROADMAP.md`](../ROADMAP.md); the perf
option book in [`runtime-frontier.md`](runtime-frontier.md) and
[`compute-frontier.md`](compute-frontier.md), with how to measure in
[`benchmarking.md`](benchmarking.md). The perf threads and DONE sections this page carried up
to 2026-11-06 moved, unedited, to the end of
[`archive/perf-handoff.md`](archive/perf-handoff.md).

## State (2026-12-07)

- **Since 2026-11-26 the work has been b3d's renderer:** ADR-799..902 are almost all the scene
  painter (skin, hair, cloth, shadows, GI, fog, temporal upscaling), driven by womanblend; ROADMAP
  lists them under "3D meshes in a frame". The language-features front ROADMAP's design pass set
  on 2026-10-28 is where it was. Not close to a 1.0 rc: never tag one without being told.
- **Released:** v0.59.0 (2026-11-23, tag on `d91b7c43b`). Nothing released since.
- **Green:** per-push CI was red from `f7477aff6` (it cited ADR-902, never written) until
  `bc23ab1fd` wrote it; read `make green` for the verdict on the newest push. `full.yml` on
  `f487e4670` (run 47642933480, 2026-12-06) failed only `gcstress-all`, on KI-420 (fixed
  2026-12-07); every other job passed, the sanitizers, soaks and the three suite runs included.
  Per-push CI answers in about 13 minutes; dispatch `gh workflow run full.yml` and read it with
  `make green` before the next release.
- **Known issues:** none open. Watching KI-413 (the mur forge's pools stopped running, alive),
  KI-397 (an Interp's parked waiters outlived its drop past 30 s, once) and KI-395 (a debug-only
  JIT fast-link mirror assertion, one run in 59).
- **Tests that CI never runs:** `treesit_module_test`'s grammar-swap describe needs the JSON and
  TOML grammars in `$BROOD_TEST_GRAMMARS` (KI-419 hid there); install them with
  `editor/grammar-install/grammar-install` into a scratch directory to run it.
- **bedit** is pinned by `BEDIT_REF` in `.github/workflows/ci.yml`, which moves often. Smoke with a
  grammar-enabled `nest`, or its mode tests fail on "no grammar", which is not a regression.
- **Before pushing:** `make prepush`, and `git merge --ff-only origin/main` first if it moved.
- **Is the tree green?** `make green`, never by reading the run list.
- **Don't build the debug profile while a suite runs:** `cargo build` relinks
  `target/debug/brood` under the running tests. Release builds are safe.
- **Probes worth keeping:** a program in `unshare -U` with `ulimit -u N` gets an exact thread
  budget (`crates/cli/tests/thread_exhaustion.rs`); `systemd-run --user --scope -p MemoryMax=…`
  gives a real container cap locally.

## The checker's speed (2026-12-07, refreshed 2026-12-09)

`nest check` on b3d went 208.8 G → 123.4 G instructions in a day (devlog 2026-12-07), and `Ty`
from 176 to 128 bytes (its two intervals behind an `Arc`). 2026-12-09, measured sequential with
no result cache (`BROOD_CHECK_SEQUENTIAL=1 BROOD_NO_CHECK_CACHE=1`, which reads 101.6 G where the
parallel default read 122 G): a type's hash no longer clones its terms or runs SipHash (−3.5%),
and `FileFacts`' maps hash with foldhash and the checker borrows spellings (−3.4%): 94.7 G.
Profile now (LBR stacks, `perf record --call-graph lbr`; DWARF unwinding loses most frames here):
`Ty` clone and drop with their `Option<Arc>` slots ~4.5%, memory copies 4.6% (half of them
`list_items`' `SmallVec` and `Option<Sig>` moved by value), allocation ~4%, `Ctx` clone and drop
~2.4%. Inclusive: `branch_union` 32%, `specialize_call` 24% — the larger lever is how often a body
is re-typed, not what one step costs. Grouping `Ty`'s rare slots behind one pointer (~460 field
accesses) would save perhaps half of its ~4.5%.

**Memos are refuted; the lever is structural (2026-12-09, ADR-937).** A memo keyed by the
scope's content (+10.7%) and the specialization memo kept across fixpoint rounds (−0.3%) both
failed: the repeated work is answers that rest on a refusal (the two-deep specialization limit,
a name in flight), which no key can safely reuse. Where the visits go on b3d (14.4 M): 6.5 M
inside specialized bodies, 7.6 M inside callback typing (`lambda_ret`, inclusive), the rest the
walk re-typing each sub-form at every enclosing level. The path, in order:
1. **Image answers kept for the run — DONE (ADR-938).** Signatures, overloads and
   specializations of prelude and loaded functions are worked out once per thread, in a clean
   room, recursion broken by the image's call-graph components: brood's check −32%, b3d's −15%,
   bedit neutral.
2. **Type each form once — begun (ADR-940, 941).** The first cuts were answers nobody reads,
   a return fixpoint re-typing bodies whose inputs stood still, and top-level questions asked
   again in the same scope: b3d −20%, bedit −22%. The profile is flat now (list walking, scope
   clones, allocation); the caller-derived site walk (about 19% of typing on b3d) and the
   `fold` callback seed (14%) remain. Sharing answers without merging the passes measured
   flat (2026-12-10, in the plan).
3. **Next: deriving callers' parameter types.** Timed by phase (2026-12-10, warm, sequential),
   it is 48% of b3d's check, 32% of bedit's and 30% of brood's; the walk is only 20–40%, so the
   merge is capped there and waits. bedit's 39% in loading was one repeated module probe,
   fixed by ADR-942.
The refuted patches were deleted (2026-12-09); their numbers are in ADR-937 and the plan.
The plan, with every measurement, is [`checker-speed-plan.md`](checker-speed-plan.md):
approved 2026-12-09; step 1 built, step 2 begun, the parameter derivation next.

## Next todo: open from the 2026-11-26 b3d session

A day of b3d performance and the bugs it surfaced; what shipped is in `devlog.md` (2026-11-26)
and KI-412, 414, 415 and 416. Left open, most valuable first:

**Check first.** `make green`, and read EVERY failure in a red log (`gh run view <id>
--log-failed | grep -E "panicked|test failed"`) before calling one a flake. Worked through
2026-12-07: ADR-902 written (CI red since `f7477aff6`), KI-419 and KI-420 fixed, ROADMAP caught up
to ADR-902; then ADR-902's depth of field drawn (the GPU gather and the path tracer's lens).

**brood**

1. ~~The checker's widened-union notes in b3d~~ — done 2026-12-07: the 524 notes were 17 distinct
   unions, every one a data table written as a vector literal and iterated (the element view of
   its tuple merging columns past four rows). The element view (`Ty::union_of_slots`) no longer
   counts as a blind widening, and the note counts distinct unions. b3d now reports none; brood's
   own std+tests 15 notes where they were 22; instruction counts of `nest check` unchanged (b3d
   208.8 G both, brood 418 G both). Raising the cap stays refuted (eight: the match compiler's own
   file 0.6 s → past five minutes). KI-416 fixed the OTHER give-up (a cycling return).
2. ~~The model test that fails right after an install~~ — owner, 2026-12-07: it does not run on
   this machine; not ours to chase here.
3. ~~A key typed into a restarted served loop at once lands at the wrong place~~ — fixed
   2026-12-07 in bedit `b4b1a511`: `ed-served-fill-slot` dropped the version `buffer-sync` paired
   with the text, so the first key was rebased over the dead loop's edits to the end of the
   document. `remote_test` types into the restarted loop at once again (43 of 96 red without the
   fix). `BEDIT_REF` moved to it.
4. **Native↔VM crossings** — re-measured 2026-12-12; most of this item was something else. A
   forwarder the `call-mediated-boxed` gate refuses costs ~220 instructions a call more than
   the same function admitted, while its neighbours are on the VM too: since 2026-11-27 the
   gate refuses only arms that do no work of their own. The cliff was a lowering bug: in
   `(f (g x))` the head `f` is read first (KI-19) and sits below `g`'s call, and the spill
   reserve did not count a global read or a non-scalar constant, so such arms bailed
   `call-spill-exhausted` and stayed on the VM (`%reverse-onto`, `%case-check-test`,
   `%defn-check-name`, user code of that shape). Fixed (`pushes_handle`, and
   `handles_below_safepoints` walking what the lowering spills): the shapes −45..−54%
   instructions, `make ab` rows noise. **What is left, and is the real lever:** a forwarder
   still refused, between native neighbours, pays a fresh nested VM driver per crossing
   (~2 000 instructions each way; `vm_run_bc` + `exec_chunk` ~37% of such a loop). Lifting
   the gate outright halves that case (7 389 → 3 599 an iteration) but won no benchmark row
   and has the 11-27 costs (process floor, native frames under `receive`). The structural
   fixes are a cheaper nested VM entry, or a native tail call that does not leave native code;
   and below both, the native→native link itself (`brood_rt_fast_frame` + `jit_run_fast_link`,
   a third of a one-call loop: `docs/call-convention.md`). **The tail call: done 2026-12-14
   (ADR-966)** — a linked callee's tail call by name is made in place (`JitCallCtx::nested_tail`,
   `emit_tail_in_place`): a native loop over a callee ending in a tail call 1 227 → 587
   instructions an iteration (a non-tail call of the same callee is 449). **Still open:** the
   refused forwarder between native neighbours (lever a: 3 549 an iteration, its cost spread over
   `exec_chunk` 23 %, `vm_run_bc` 16 %, `push_frame`, `jit_tier_in_frame`, `stacker`'s probe and
   the IC lookups — no single piece); a tail site's call through the callback rather than the
   inline xcall blob (`xcall_wanted` asks for a non-tail call); and lever (c).
5. ~~A closure handed to `spawn`/`seq/pmap` copies everything it names~~ — done 2026-12-07
   (ADR-908): a large captured value is promoted once into the RUNTIME region and shared.
6. **3D in the runtime — decided 2026-12-07 by the owner:** 3D code belongs to b3d, written in
   Rust (b3d's native kernels), not in brood's runtime; it moves into Brood only where that is
   measurably faster. So `host/hair.rs` (ADR-821) and `gui/skin-centres` (`host/gui/centres.rs`)
   are to move to b3d's kernels. What has to stay in the stock binary is the painter the VIEWER
   runs (`nest attach --gui`): shading cannot leave it without every viewer needing a custom build.
   **Hair: moved 2026-12-07 (ADR-910)** — b3d's `native/src/hair.rs` + `hair_kernels.rs`, called
   by `b3d-hair-native` through `native/call`'s layouts, the frame within noise of the in-kernel
   one; `%hair-*` and `host/hair.rs` are gone from brood. **Cords: moved 2026-12-08** — b3d's
   `native/src/cords.rs` (with a copy of the mesh's f32 rotation-blending skin) and
   `b3d_cords_solved`, the cords written once by `native/written` and passed as `:bytes`
   (ADR-919). **Skin centres: moved 2026-12-08** — b3d's `native/src/centres.rs`
   (`b3d_skin_centres`, via `native/call-blocking`) and `b3d-native/skin-centres`; there is no
   Brood version, so without the library `b3d-gltf/with-centres` skins without centres (decided
   by the owner); b3d's test holds the kernel to brood's centres pinned as numbers. **Both are
   gone from brood (2026-12-08):** `%cords-*`, `builtins/cords.rs`, `host/cords.rs`,
   `gui/skin-centres` and `host/gui/centres.rs`, once womanblend called b3d's (its change
   537ecd4b73c8, trunk ef33aaa7c7d2). Left: the build baking `_SKIN_CENTRE` into every skinned
   GLB (womanblend's Blender export), so nothing works centres out at run time.
7. **Coverage gaps.** b3d has no CI of its own. CI's `downstream-b3d` job (2026-12-14) runs
   `make smoke-b3d`'s script — its kernels built, `nest check`, the suite with the library and
   under `B3D_NATIVE=0` — on b3d pinned at `B3D_REF`, checked out with the `B3D_TOKEN` secret.
   The secret is in (2026-12-15: a fine-grained token, broodlang/b3d only, Contents: read-only —
   without Contents the checkout answers 403 "Write access to repository not granted"). The
   smoke now puts this tree's `nest` first on PATH, as bedit's does: one b3d test starts a child
   `nest run` by name, which found no `nest` on the runner. The pin moved to b3d
   `2be4877` the same day: `686b717c` failed `nest check` (a local shadowing `ahead`, ADR-956's
   lint). To move it again, `make smoke-b3d` on the new commit first, and read its exit status:
   `nest test` also fails on a documented example that does not hold, with every test passing.
   The GPU painter is tested on no machine but the owner's (CI has no adapter, and
   `gpu_scene.rs` skips its GPU half silently); `serve-shared` and b2d's hub relay no meshes, so a
   shared session shows no scenes. A viewer without the GPU painter says so up front: `:scene` is in
   its attach identity's `:can` only when it draws scenes, and a session sends it none, drawing a
   line where the scene was (ADR-967; done 2026-12-14).
8. ~~GC stress never collects inside a loop running natively~~ — done 2026-12-07: stress keeps
   the byte trigger at one `BUDGET_UNIT`, so native code collects after every fresh buffer;
   `gcstress-all` clean (KI-420).
9. **What an edit costs at scale** — measured 2026-12-12 (`docs/large-project-scaling.md`
   Finding 4, queue item 7). A warm start is fine. Every command run after an edit pays for
   the whole project: at 2 000 modules `nest check` costs +1.15 s per 1 000 modules and `nest
   run` +0.26 s, so ~19 s and ~4.5 s at the 16 300-module target. Made cheaper the same day:
   the reuse-test fingerprints, the require-closure walk, the per-directory listing memo
   (bedit check after an edit 2.2 → 1.56 s). 2026-12-14: the materialise-everything load and
   preload are gone (ADR-968: verdicts the reload cannot have moved are kept unread; rig 2 000
   modules 1.50 → 0.79 s). Next, largest at scale first: the whole-project lints (235 ms at
   2 000), the image rewrite's whole-heap walks (`image-sections`,
   `registrations-by-module`; kept modules could come from the previous record), the
   whole-project lints, and the 7.8 MB text manifest. A resident checker is the O(changed)
   endgame.
9a. ~~**An edit reloads the project, not the edit**~~ — done 2026-12-14 (ADR-964, the owner
   chose Design A): an edit reloads what READ the edited module at load, and what names it only
   when its interface moved. bedit: mean 6.4 modules (median 1), `codefold` 30 where it was 305.
   Left: registry DATA another module wrote is still not an edge (as under ADR-419). Was: (2026-12-12,
   `docs/large-project-scaling.md` Finding 5, queue item 8). Under ADR-419's dependency rule
   (every module prefix in a file's text, transitively) an edit to 263 of bedit's 312 modules
   reloads 251 or more of them; a comment edit to `codefold` cost 1.25 s of a 2.5 s check.
   Design A (count what a load reads: interface edges for resolution, macros and types, value
   edges for load-time calls) would bring the mean from ~260 modules to ≤14. A read-only audit
   says sections carry no compiled state, so it is feasible. It changes ADR-419's soundness
   argument, which is why it waits for the owner. Design B (early cutoff) needs reproducible
   sections first.

**b3d** (`~/src/broodlang/b3d`; no tracker of its own, so listed here)

- Frame costs on a synthetic rig, `B3D_NATIVE=0`, this machine: hair (24 locks × 6) 11.5 → ~3.2 ms,
  springs (24) 1.23 → ~0.95 ms, stance walking 1.42 → ~1.05 ms, FK+palette (176 joints) ~0.6 ms.
  Every change was held byte-identical on a 300-frame run. ADR-821's native hair stepper landed
  after these numbers: re-measure before more hair work.
- Next targets: springs' remaining `mapv`-over-closure loops. The stance's `joint-world` walks
  are no longer one (2026-12-08, `B3D_NATIVE=0`, the stand-in walking 480 frames: ~16 M
  instructions a frame, `profile/run` flat, `mat4-multiply` 1.6%, `joint-world` not in the top
  twenty; `joint-world-from` took the walks to the root): the frame's cost is spread over
  `balanced`, `strode` and `leg-to`, with no single hot spot.
- What works: a small function made only of helper calls stays on the VM; writing it out on
  `nth` (same sums, same order) makes it native and keeps the bits. What does not: rewriting a
  `fold` whose cost is its helper calls (`turned-lock`, the output rebuild: under 1%).
- Measure with instruction counts (`perf stat -e instructions:u`, second runs) or wall-clock
  timers inside the function. `profile/run` over-charges small VM-bound functions several times
  over (it put `math/ceil` at 10% of springs; free, it saved 1%).
- ~~`b3d-gltf`'s widened unions, `nest check --strict`'s warnings, `nest format`~~ — done
  2026-12-08: every file formatted (b3d `a5a4977`), and `nest check --strict` clean (`66b6413`,
  217 → 0: sigs and small sig'd helpers where a parameter reached an int-only call, nil handled
  where it is made; a sig on the hottest, `b3d-groom/hashed`, costs 0.1-0.3% of a grow).
- The hair's `*carried*` setting moves it almost rigidly with her body (session 39 means to
  remove it).

## Done: the language design pass (2026-10-28 .. 2026-11-06)

ROADMAP's sections A–D are finished (commit `7252319a`, merged as `490a3641`). A doctest engine
that runs markdown too (ADR-498), hygiene at every binding site (ADR-500), one shape for an
error and `catch` taking a pattern (ADR-501), quasiquote levels (ADR-503), a bare namespace
that is the language and nothing else (ADR-506), callback last (ADR-507), every parameter list
a list (ADR-512), `cond`'s `else` (ADR-518), `reduce` raising on empty (ADR-521), no `memoize`
(ADR-522), ability or `defmulti` (ADR-523), records as their own value kind (ADR-542), fields
on `failure` (ADR-617), macro errors at the call or the named sub-form (ADR-618), one grammar
for every `fn` head with in-order clauses (ADR-619), and `()` staying `nil` with a
`:list-truthiness` lint (ADR-620).

Left from that session:
- **ADR numbers collide between parallel rounds.** `git fetch` and read the newest ADR on
  `origin/main` before numbering a new one.
- **Moving the prelude's hand-rolled macro checks onto pattern clauses:** most check a list's
  contents, which a clause head cannot say. Move them as they are touched.
- **pfib at tier 1 moving in `make ab-vm` is not a regression**: it is non-code content baked
  into the binary (the numbers are in the perf archive).

## Toward 1.0 (2026-11-09)

The owner opened the 1.0 work. The plan is [`road-to-1.0.md`](road-to-1.0.md); the promise is
ADR-673 (accepted 2026-11-10; the deprecation window's minimum time set 2026-11-17: one minor
that warns, six months to the removing major); the positioning it starts from is
[`brood-among-lisps.md`](brood-among-lisps.md). Thread 6 below was the one that had to be settled
before 1.0, because it removes forms: ADR-674 deprecated `dotimes`, `dolist`, `unless` and `match*`
(stage 1, 2026-11-10) and removed them (stage 2, 2026-11-11; the rename ledger names each
replacement). The other threads are additive.

## Open threads: language features, in value order

From the audit of ROADMAP's open items on 2026-11-06; nothing here is scheduled until the owner
picks it. ROADMAP's "Language features — candidates" section is the bar each has to clear, and
ADR-170's refusals (`lazy-seq`, `&key`, `loop`/`recur`, metadata, a character type) stay refused.

1. ~~**Warning suppression at project and file level.**~~ — done by ADR-698 (2026-11-11):
   `project.blsp`'s `:check` key and a `(:check-allow …)` header clause.
2. **A stability policy and the road to 1.0** (`general-purpose-gaps.md`, gap 1).
3. ~~**Regex named groups.**~~ — done by ADR-732 (2026-11-17). Lookaround and backreferences
   stay out: the engine is linear by design (ADR-389).
4. ~~**`std/url`: resolving against a base URL.**~~ — done by ADR-733 (2026-11-17), RFC 3986 §5
   strict. WHATWG stays out.
5. ~~**A declared shadow for root functions.**~~ — done by ADR-735 and ADR-750 (2026-11-17), then simplified by ADR-784 (2026-11-23: a definition shadows undeclared, an import is named in `:only`):
   a module defining a root name, or using an import spelled like one bare, declares it with
   `(:shadow name)` or fails compilation. No warning is left.
6. ~~**"Reduce before adding"**~~ — decided by ADR-674; both stages landed (2026-11-11).
7. ~~**The non-tail lint**~~ — deleted by ADR-751 (2026-11-17): a call stack is as deep as
   memory allows, so non-tail recursion is not a hazard to lint. `GcBlockGuard` has no reader:
   audited 2026-11-17 — the five macro-pass sites also hold `MacroBlockGuard`, which does
   suppress collection; the checker's `check_forms` held only it, and its compile-error branch
   read a form from the `forms` slice after a load could collect (now the rooted copy). The
   guard was removed 2026-11-18, with `BROOD_TRACE_GCBLOCK`. A deprecated name used in its
   own file is now never reported to that file, on either path (KI-400).
8. **View patterns** (low to medium value). **Re-assessed 2026-11-19: still deferred, now for
   a measured reason.** No code needs one. A search of std/, tests/ and ten downstream repos
   for the shape a view pattern replaces (a `:when` guard computes `(f x)` and the body
   computes it again) found one hit, a `for` filter in bedit, not a `match`. `(match (f x) …)`,
   a `:when` guard and `with` already say it. A view pattern also hides the value from
   exhaustiveness, since the checker cannot see through `f`. What made it expensive is fixed:
   the Rust side reads patterns through one module now (ADR-755), so a new form costs a
   `ListForm` variant, a corpus entry in `crates/lisp/tests/pattern_grammar.rs`, a compile
   clause in `match.blsp`, and whatever the compiler then points at. A re-run of the search over
   17 repos (128 guards) found six candidates, all `for` filters or incidental repeats.
   **Trigger:** a real `match`, `receive` or `fn` clause that converts a *nested* value in both
   its guard and its body — the one case `(match (f x) …)` cannot say. **If it fires, the form
   is Racket's and `pcase`'s `(app f pat)`**: `f` evaluated with earlier binders in scope (as
   `&optional` defaults, ADR-619), the clause failing only when `pat` fails (no `nil` or
   `failure` special case), the checker counting it as covering nothing, and **refused in
   `receive`**, which re-scans the mailbox and so re-runs it O(k) per scan — the same reason a
   guard must stay a pure decision. User-defined pattern heads
   (`define-match-expander`, `defpattern`, active patterns) stay out: they make a list
   pattern's meaning depend on a run-time registry, undoing ADR-755's one static reading.
   **The parsing case is answered by string patterns (ADR-770, 2026-11-19)**: `(str "GET " path)`,
   a fixed pure form that is safe in `receive` and gives a compile error for a dead clause,
   instead of a call inside a pattern.
9. **Parametric abilities** (low).
10. ~~**Lexically shadowable operators.**~~ — done by ADR-734 (2026-11-17): a local shadows a
    macro; binding one of the eight evaluator forms fails compilation.
11. **Function modifiers** (wrap, failure-strict calls). **Re-assessed 2026-11-19: still
    deferred.** `docs/deferred.md` §11 names the triggers. One was spent by ADR-316; neither
    other one has fired: no complaint about `number | failure` in hovers (the owner wants
    `failure` to stay in the return type), and no new wrapper. `debug/trace-fn` is arguably a
    third ad-hoc wrapper beside contracts and coverage, but the three work at different levels
    (binding time in the kernel, redefinition with a registry, source instrumentation), so a
    shared `wrap` layer would add a concept without removing much code.

## Flake hunting

A one-in-N race passes N-1 runs; repetition is the evidence. The tools:

- `make gcstress` — the concurrency/mailbox files under `BROOD_GC_STRESS=1 BROOD_GC_VERIFY=1`
  on the debug build (`full.yml` runs it).
- `make test-both` — the suite at the default ceiling and on the tree-walker (`BROOD_TIER=0`).
- `scripts/fuzz/run.sh <generator> [count] [seed]` — the engine differential (tree-walker, VM,
  JIT, GC-stress) over generated programs; `make stress` for the program fuzzer, the reader
  fuzzer and the property/race corpus (`full.yml` runs it).
- `make runtime-soak [SOAK_SECONDS=600]` — boots `stress/runtime_soak.blsp` fresh round after
  round (first module loads raced across a 240-process fan, warm spawn bursts, link churn,
  large copies), cycling tiers, one worker and the GC verifier; stops at the first lost
  process, hang or watchdog line. The hunt for KI-88 and KI-127, whose causes were never
  found; `full.yml` runs it for 30 minutes and keeps every round's record.
- The weekly workflow (`.github/workflows/full.yml`) runs the suite three times, the tree-walker
  differential, the stress suite, ASAN, TSAN + loom, and a `perf-stats` build; `soak.yml` runs the
  node soak for five hours under GC stress.
- A flake hunt keeps its logs on success too: a loop that deletes them when green cannot be
  believed afterwards.
- CI and `full.yml` run the suite through `scripts/nextest-no-flakes.sh`, so a test that
  passes only on nextest's retry fails the job and is named. Before it, `FLAKY 2/2` was green
  and unread (`dns_test` failed its first try in four of six runs before anyone looked).
- Several runtimes in one process is a real configuration (embedders, `cargo test` threads,
  the sanitizer jobs): state that belongs to a runtime lives on `RuntimeCode`, never
  in a `static` (KI-224, KI-226). `crates/lisp/tests/process_wide_statics.rs` makes every
  lock-holding `static` in `crates/lisp/src` state why it is process-wide.
- A test that times out names what it was stuck on: the runner reads the hung worker and the
  processes it spawned before the kill (running / waiting with N unmatched messages / waiting
  with nothing queued).
