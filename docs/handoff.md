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

## Next todo: open from the 2026-11-26 b3d session

A day of b3d performance and the bugs it surfaced; what shipped is in `devlog.md` (2026-11-26)
and KI-412, 414, 415 and 416. Left open, most valuable first:

**Check first.** `make green`, and read EVERY failure in a red log (`gh run view <id>
--log-failed | grep -E "panicked|test failed"`) before calling one a flake. Worked through
2026-12-07: ADR-902 written (CI red since `f7477aff6`), KI-419 and KI-420 fixed, ROADMAP caught up
to ADR-902; then ADR-902's depth of field drawn (the GPU gather and the path tracer's lens).

**brood**

1. **The checker widens unions past 4 alternatives** (`MAX_TY_TERMS`). Measured 2026-12-07 on
   b3d @ `54e9a17`: `b3d-gltf` reports 324, `b3d-dummy` 175, `b3d_dummy_test` 25 — but only 17
   distinct unions, each counted again at every re-typing, and every one is a DATA TABLE written as
   a vector literal: rows keyed by distinct literals (`[:positions :POSITION] [:normals :NORMAL]
   …`, `b3d-gltf.blsp` ~line 300; bone-name pairs with float triples, `b3d-rig.blsp:27`). Each row's
   first-slot keyword or string reads as a tag, so the fifth row is a "blind" merge. Not records
   with optional keys, as first guessed. Raising the cap is refuted (eight took the match
   compiler's own file from 0.6 s to past five minutes, `union_of_terms.rs`). Open decision:
   count distinct widened unions rather than re-typings, and/or let a collection literal's element
   type widen its rows to their shape (`(tuple keyword keyword)`) without calling that blind.
   KI-416 fixed the OTHER give-up (a cycling return); `b3d-mass` and `b3d-hair` check fully.
2. **The model test that fails right after an install, then passes** (reported from womanblend,
   b8). Not reproduced here: needs womanblend and its GLB. Suspect a project image stale across an
   install (the image is keyed by build id: `nest::image_slots`).
3. **A key typed into a restarted served loop at once lands at the wrong place** (bedit, found
   2026-12-07 fixing its served-session flake). After a loop dies and `serve` restarts it, a key
   sent the moment the restarted loop's first frame shows was inserted at the END of the document
   instead of at the restored point in 81 of 192 runs (24 at a time) of bedit's "the unsaved text
   is auto-saved…" test; sent after 300 ms of quiet, it lands right. The text itself survives.
   Not yet traced: whether the point is restored after the first frame (`ed-served-restore`,
   `frames-adopt-registry`) or the snapshot (`ed-served-retain-step` → `serve-retain`) lags the
   loop's death. The flake itself (`remote_test` timing out about 1 run in 10) was a 300 ms drain
   read as "the session has drawn": fixed in bedit `47585e90`, `BEDIT_REF` moved to it.
4. **Native↔VM crossings cost ~1 µs**, around every named function the `call-mediated-boxed`
   gate keeps on the VM. Measured again this session and the gate's verdict stands: admitting the
   refused arms made b3d's FK 20% and springs 12% slower (compute-frontier §7.1). `BROOD_PERF_MAP=1`
   + `perf` shows only ~11% of a b3d hair frame in JIT code; the rest is `exec_chunk`, call
   dispatch and allocation. "The JIT refuses a function holding a `fn` literal" is OUT OF DATE
   (ADR-803 lowers them); the refusals in b3d are this gate.
5. **A closure handed to `spawn`/`seq/pmap` copies everything it names.** b3d-hair's worker named
   `state` and copied the whole hair state into 24 workers a frame (2.3× the frame). Fixed there
   by hoisting; the trap itself wants a design answer, not a lint.
6. **3D in the runtime.** The owner asked that brood not carry 3D-specific code where b3d can
   hold it without a speed cost. Investigated: the painter runs in the VIEWER's binary
   (`nest attach --gui`), so shading cannot leave the stock binary without every viewer needing a
   custom build, and hosting the character features from outside needs ~11 kinds of hook (a
   render-graph API). The workable step is an in-repo split behind a `gui-character` feature.
   `gui/skin-centres` (`host/gui/centres.rs`) is program-side and can move to b3d's kernels as it
   is. ADR-821 since added `host/hair.rs` (b3d-hair's sub-steps in Rust), the opposite direction:
   confirm that is wanted.
7. **Coverage gaps.** b3d has no CI and brood's CI does not build it (a downstream smoke like
   bedit's would); the GPU painter is tested on no machine but the owner's (CI has no adapter, and
   `gpu_scene.rs` skips its GPU half silently); `serve-shared` and b2d's hub relay no meshes, so a
   shared session shows no scenes, and a viewer lacking a feature draws nothing without a word
   (the attach identity's `:can` is where a `:scene` capability would go).
8. **GC stress never collects inside a loop running natively** (found by KI-420). A pinned floor
   (`BROOD_GC_STRESS`) turns the byte trigger off by design, and native code has no VM
   safepoint, so `collect_if_bytes_spent`'s collection after a builtin is never stress-tested.
   Decide whether stress keeps a small byte floor (every buffer allocation collecting), which
   would stress that path and may surface real bugs in it.

**b3d** (`~/src/broodlang/b3d`; no tracker of its own, so listed here)

- Frame costs on a synthetic rig, `B3D_NATIVE=0`, this machine: hair (24 locks × 6) 11.5 → ~3.2 ms,
  springs (24) 1.23 → ~0.95 ms, stance walking 1.42 → ~1.05 ms, FK+palette (176 joints) ~0.6 ms.
  Every change was held byte-identical on a 300-frame run. ADR-821's native hair stepper landed
  after these numbers: re-measure before more hair work.
- Next targets: the stance's repeated `joint-world` walks to the root on one pose (16% of a
  walking frame in `mat4-multiply`), and springs' remaining `mapv`-over-closure loops.
- What works: a small function made only of helper calls stays on the VM; writing it out on
  `nth` (same sums, same order) makes it native and keeps the bits. What does not: rewriting a
  `fold` whose cost is its helper calls (`turned-lock`, the output rebuild: under 1%).
- Measure with instruction counts (`perf stat -e instructions:u`, second runs) or wall-clock
  timers inside the function. `profile/run` over-charges small VM-bound functions several times
  over (it put `math/ceil` at 10% of springs; free, it saved 1%).
- `b3d-gltf`'s 156 widened unions (item 1 above); `nest check --strict` reports ~89 more, mostly
  `nth`-may-be-nil and `/`-may-be-ratio; every file fails `nest format --check` (never formatted).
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
