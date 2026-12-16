# Components

The **component map**: what the parts are, what each one owns, the interface
other parts lean on (its *seam*), and what you need to know to work on one
without touching the rest. This is the "who does what / what can be worked on
independently" view; [architecture.md](architecture.md) is the "why it's shaped
this way" view, and [language.md](language.md) / [primitives.md](primitives.md)
are the language surface.

**To scope a work session,** name a component by its file (e.g. "work on
`syntax/reader.rs`") — each card's *work here independently* note is its brief.
Restructuring work that spans a component is collected as numbered, self-contained
items in the [Work backlog](#work-backlog-dispatchable) at the end; point Claude at
one with e.g. *"do backlog item W2 from docs/components.md."*

## The layers

```
                         ┌──────────────────────────── entry points ───────────────────────────┐
                         │  crates/cli (`brood`)  crates/nest (`nest`)   lib.rs (`Interp` API)   │
                         └───────────────────────────────┬──────────────────────────────────────┘
                                                          │ embeds
   POLICY (Brood)  ─────────────────────────────────────▼────────────────────────────────────────
        std/prelude/*.blsp std/tool/test.blsp   std/tool/project*.blsp       ← Brood, reserved (ADR-166)
   ───────────────────────────────────────────────────────────────────────────────────────────────
   MECHANISM (Rust)        language pipeline                          advisory types
        reader → macros → eval → printer                              types  ←  check
                          builtins/ (the primitive kernel, split by domain)
        host/ (gui, net, subprocess, wasm, treesit, audio — feature-gated machine bindings)
        diagnostics/ (coverage, perf, profile, debug_flags)     boot/ (prelude + images)
   ─────────────────────────────────── substrate ───────────────────────────────────────────────
        value (Value, Tag, handles, interner)      heap (regions, env, promotion, equality)
        error      alloc (byte counter)            process (green-process scheduler)
```

On disk the `crates/lisp/src` tree mirrors these layers, so the listing reads as
the architecture: `core/` (value, heap, alloc), `syntax/` (reader, printer),
`eval/` (evaluator + macros), `types/` (lattice + checker), `builtins/` (the
kernel), `host/` (machine bindings), `diagnostics/` (instruments), `boot/` (how the
prelude arrives), with `error.rs`, `process.rs`, `dist.rs`, `jit.rs`, `bundle.rs`,
`introspect.rs`, `cli_support.rs`, `renames.rs` and `lib.rs` at the top level.
`lib.rs`'s module block is the annotated table of contents. A parent module is
`foo.rs` beside its `foo/` directory — never `foo/mod.rs` — and children reach the
parent's private items via `use super::*`.

Two boundaries do most of the structural work:

1. **Mechanism (Rust) vs policy (Brood).** Rust supplies primitives and the
   evaluator; everything that *can* be Brood lives in `std/*.blsp` (ADR-006/008).
   The seam between them is the **primitive kernel** — the set of names
   `builtins::register` installs, catalogued in [primitives.md](primitives.md).
   The std layer is written against those names plus the evaluator's special
   forms; it knows nothing of Rust internals.
2. **The `Heap` + `Value` hub.** Almost every Rust component takes `&mut Heap`
   and speaks in `Value` handles (see next section). That makes `Heap` the one
   shared dependency — convenient, but also the main thing to be aware of when
   reasoning about coupling.

## The central seam: `Value` + `Heap`

`Value` (in `core/value.rs`) is `Copy`: atoms inline, heap objects are small integer
**handles** (`PairId`, `VecId`, …) whose two high bits tag a *region*
(LOCAL / PRELUDE / RUNTIME — see [shared-code.md](shared-code.md)). You never
dereference a handle directly; you ask the `Heap` (`heap.pair(id)`,
`heap.string(id)`, `heap.alloc_pair(a, b)`, …). Consequences worth knowing
before working in any Rust component:

- A function that reads or builds values needs `&Heap` / `&mut Heap`. This is
  why `reader`, `printer`, `eval`, `macros`, `builtins`, `check`, `process` all
  thread it.
- **All heap construction funnels through `Heap`/`core/value.rs` helpers** (invariant,
  ADR-002/016). Don't allocate `Value` structure any other way — it keeps region
  tagging and the future GC contained.
- A `Heap` is `Send` (plain `Vec`s + `Arc`s, no `Rc`), so a process can move
  between scheduler threads. Keep it that way.

## Rust kernel — substrate

### `core/value.rs` — the value model · ~2,100 LOC
- **Owns:** `Value`, the first-class type tag `Tag` + `tag(v)`, the handle types
  and their region encoding, the process-wide symbol interner
  (`intern`/`symbol_name`/`symbol_is`), `Closure`, `Arity`, `NativeFn`, and the
  `sym`/`kw`/`gensym` constructors.
- **Depends on:** `error`, and `heap` only in type signatures (`NativeFnPtr`).
- **Exposes:** the vocabulary every other component is written in.
- **Work here independently:** adding a `Value` kind is the highest-blast-radius
  change in the repo — it needs a matching `Tag` (and a bit in `types.rs`, guarded
  by a test) and touches `printer`, `eval`, `heap`, `process::Message`. Check the
  compatibility contract in [types.md](types.md) first.

### `core/heap.rs` + `core/heap/` — heap, regions, environments (the heaviest)
- **Owns:** the per-process LOCAL data heap (slab `Vec`s); the shared `SharedCode`
  (PRELUDE) and `RuntimeCode` (RUNTIME) regions + their `Arc`s; allocation
  (`alloc_*`, `list`); access (`pair`/`car`/`cdr`/`vector`/`string`/`closure`).
  `heap.rs` is the records, construction and the region-dispatching accessors; each
  further concern is a child module reaching the private fields via `use super::*`:
  `env_globals.rs` (the **environment chain** + the global table), `promote.rs`
  (LOCAL→RUNTIME deep copy on `def`/`spawn`), `equality.rs` (structural **equality**,
  the basis of `=`), `gc.rs` (the tracing collector, with `gc/{roots, accounting,
  flush, stall, tuning}.rs` beneath it) / `gc_runtime.rs` (**memory reclamation**),
  `freeze.rs` (the prelude **freeze**), `positions.rs` (**source metadata** — form
  positions, def sites), `facts.rs`, `map_ops.rs`, `local_string.rs`, `slabs.rs`,
  `runtime_code.rs`, `roots_buf.rs`, and `vm_cache.rs` (below).
- **Depends on:** `value`, `error`, `boxcar` — **and, upward, on `eval::compile`,
  `process` and `dist`.** `vm_cache.rs` stores `CompiledArm`/`CompiledClosure` and calls
  `jit_tier`/`jit_run_fast_link`; `gc.rs`/`gc_runtime.rs`/`env_globals.rs` ask `process`
  for the current pid and drain state; `equality.rs` asks `dist::is_local`. Legal inside
  one crate and partly inherent — the heap is where compiled code physically lives —
  but it means `core` is not a strict substrate: `vm_cache.rs` is the VM's cache
  living in the heap. A stricter cut would move it under `eval/compile/` with the heap
  exposing storage only; not done, because every accessor it needs is a private field
  of `Heap` and the split would expose a dozen of them for no behavioural gain.
- **Exposes:** `Heap`, `SharedCode`, `RuntimeCode`, `LocalCheckpoint`.
- **Work here independently:** the hot-reload / region rules in
  [shared-code.md](shared-code.md) are load-bearing — read it before changing
  promotion or the global table.

### `error.rs` — errors & source positions · ~850 LOC
- **Owns:** `LispError`, `ErrorKind`, `LispResult`, `Pos`, the `wrong_type`
  self-identifying constructor, and the GNU `FILE:LINE:COL:` rendering (`located`).
- **Depends on:** `value`, `printer` (to render the offending value).
- **Work here independently:** fully self-contained; the cleanest module to touch.

### `core/alloc.rs` — process byte counter · ~800 LOC
- **Owns:** the `#[global_allocator]` that tallies live/peak bytes for
  `(dev/mem-bytes)`/`(dev/mem-peak)`.
- **Depends on:** nothing (std only).
- **Work here independently:** isolated; the only coupling is that `lib.rs`
  installs it as the global allocator.

### `process.rs` + `process/` — the green-process scheduler
- **Owns:** `spawn`/`send`/`receive`/`self` and `Message` (the `Send` deep-copy
  that crosses heaps), split across the `process/` subsystem: `scheduler.rs` (the
  work-stealing worker pool, with `scheduler/{pool,lifecycle,guards,quantum}.rs`),
  `mailbox.rs`, `monitor.rs`, `links.rs`, `timer.rs`, `message.rs`, and `sysmon`,
  `pressure`, `cputime`, `io_source` and `receive_spec`. Processes are **state-capture** continuations — plain heap
  data, no coroutines (ADR-100). Counters behind
  `dev/spawn-count`/`dev/peak-threads`.
- **Depends on:** `heap`, `eval`, `value`, `error`.
- **Exposes:** the functions `builtins` wraps, plus `set_max_parallel` (CLI).
- **Work here independently:** well isolated behind those builtins. The receive/
  park handshake is the subtle part — see [scheduler.md](scheduler.md) / ADR-018.

### `dist.rs` + `dist/` — distributed nodes
- **Owns:** node identity, links and routing; `dist/{handshake,heartbeat,session,wire,
  guest}.rs` — the authenticated handshake, node-down detection, the encrypted session
  (ADR-089), the wire codec and guest links (ADR-415). See [distribution.md](distribution.md).
- **Depends on:** `process`, `heap`, `value`. `std/node.blsp` is its policy layer.

### `jit.rs` + `jit/` — the JIT ABI and backend
- **Owns:** the `JitBackend` contract (`jit/backend.rs`, ADR-101/221), the `brood_rt_*`
  callbacks (`jit/rt.rs`, the only heap/GC interface native code has) and the Cranelift
  backend (`jit/cranelift.rs`).
- **Depends on:** `eval::compile` for the lowering decisions, `heap`.

## Rust kernel — language pipeline

### `syntax/reader.rs` — text → `Value` · ~700 LOC
- **Owns:** the recursive-descent parser; records form source positions into the
  heap for tooling.
- **Depends on:** `heap`, `value`, `error`.
- **Exposes:** `read_all`, `read_all_positioned`, `read_one`.
- **Work here independently:** input side only; round-trips with `printer`, so
  changing surface syntax usually means a matching `printer` change.

### `syntax/printer.rs` — `Value` → text · ~465 LOC
- **Owns:** `print` (readable, REPL) and `display` (human, `str`/`print`).
- **Depends on:** `heap`, `value`.
- **Work here independently:** output side only; the inverse contract of `reader`.

### `eval.rs` + `eval/` — the evaluator · ~1,750 LOC + `machine.rs` ~2,400 LOC
- **Owns:** the tree-walker (`eval/machine.rs`, a loop over a heap frame stack, ADR-416),
  the eight **special forms** (`def fn quote quasiquote if do let letrec`), closure
  application, parameter binding (`&optional`/`& rest`), and the native-call arity gate.
  Alongside it sits `eval/compile.rs` + `eval/compile/` (`ir.rs`, `jit_lower.rs`, …) — the
  closure-compiling bytecode VM + JIT, the **default engine** (ADR-076);
  `BROOD_TIER=0|1|2` caps the tier (ADR-222).
- **Depends on:** `heap`, `value`, `macros` (lazy expansion + `fn`/`let` lowering
  fallback), `printer`, `error`.
- **Exposes:** `eval`, `apply`, `apply_closure`, `truthy`.
- **Work here independently:** **proper tail calls are an invariant** — a new
  body-bearing special form must push a continuation for each non-last sub-form and
  hand its last form back to the loop, not recurse (guarded by
  `tail_calls_do_not_overflow`). Keep the
  *core* small (ADR: prefer a prelude macro over a new special form).

### `eval/macros.rs` + `eval/macros/` — expansion & the compile pass · ~1,400 LOC + children
- **Owns:** `quasiquote`, `macroexpand_1`/`macroexpand`, and `macroexpand_all` (the
  compile pass run at each top-level boundary), with `macros/{hygiene,resolve,pipeline,
  linmap,patterns,typed,template_escape}.rs` beneath it. `macros/patterns.rs` is the
  **pattern lowering** that desugars multi-clause / destructuring `fn` and `let`.
- **Depends on:** `heap`, `eval`, `value`, `error`.
- **Exposes:** `macroexpand_all` (called by `lib` and the evaluation builtins),
  `macroexpand`, `macroexpand_1`.
- **Work here independently:** the `eval`↔`macros` pair is mutually recursive
  (eval calls back for the lowering fallback).

### `builtins.rs` + `builtins/` — the primitive kernel (split by domain)
- **Owns:** every Rust-implemented primitive. One file per domain, and **each domain
  file owns its registrations as well as its implementations** — a
  `register(&mut Primitives)` listing every name, arity, signature, arglist and
  docstring it contributes — so adding a primitive is a one-file edit. `builtins.rs`
  is the `Primitives` registrar, the shared `expect!` macro and the roll-call of the
  domains; `signature_types.rs` the `Ty` shorthands signatures are spelled in. The
  domains: `numeric`, `sequences`, `string`, `rope`, `io` (console), `filesystem`,
  `sockets`, `table`, `subprocesses`, `os`, `bytes`, `compress`, `crypto`, `clipboard`,
  `pkg`, `terminal` and `gui` (each one registration table over `native.rs` and a wasm32
  stub `wasm.rs`), `display` (what the two read alike), `source`, `treesit`, `evaluation`, `modules`, `processes`,
  `nodes`, `dynamic`, `build_info`, `diagnostics`, `offload`, `wasm`,
  `selfhost_macros`, `tooling`, `syntax_scan`, `errors`. The four image primitives are
  registered by `boot/image.rs`, which owns that mechanism.
- **Depends on:** nearly everything — `heap`, `eval`, `value`, `printer`,
  `reader`, `macros`, `check`, `process`, `alloc`, `error`.
- **Exposes:** `register(&mut Heap, EnvId)` — the single install point.
- **Work here independently:** a primitive is `fn(&[Value], EnvId, &mut Heap) ->
  LispResult` plus one `def(...)` line with its `Arity`. Before adding one, ask
  whether it can be Brood instead (ADR-006). The annotated list is
  [primitives.md](primitives.md).

## Rust kernel — types (advisory in the live image; `nest check` gates CI on it)

### `types.rs` — the type lattice · ~5,600 LOC
- **Owns:** `Ty` (a set of `Tag`s; union/intersect/negate; subtyping = inclusion)
  and `GradualTy` (`dynamic()` inside the lattice). Pure algebra + its own tests.
- **Depends on:** `value` (for `Tag`).
- **Work here independently:** no runtime path consumes it except `check`. See
  ADR-023/024 and [types.md](types.md).

### `types/check.rs` + `types/check/` — the advisory checker · ~3,300 LOC + children
- **Owns:** a walk over macro-expanded forms that warns on unbound names, arity and
  *provably* wrong types, with occurrence typing, inference, `sig` validation, exhaustiveness
  and the lints under `check/` (`walk`, `sigs`, `infer`, `guards`, `recursion`, …). Never
  gates the live image; `nest check` is the one batch reject (ADR-123..126).
- **Depends on:** `types`, `heap`, `value`, `printer`.
- **Exposes:** `check_file`, `file_signatures`, `arg_ty_at`, behind `reflect/check-file`
  and friends, `nest check` and the LSP.

## Embedding + binary

### `lib.rs` — the module map + the `Interp` embedding API
- **Owns:** the crate's module map (grouped by layer), the counting allocator, and
  `Interp` — seeding a runtime from the shared prelude bundle and the top-level eval
  loop with per-form arena reset. The public face of the whole `brood` library crate.
- **Exposes:** `Interp::{new, eval_str, eval_source, print}`.
- **Work here independently:** this is the contract embedders (and the CLI) use;
  keep it small.

### `boot.rs` + `boot/` — how a runtime comes to hold the prelude
- **Owns:** the shared `SHARED` bundle and the two paths that build it — the prelude
  image (ADR-314) or the full source boot —
  plus `PRELUDE` (the `std/prelude/*.blsp` concatenation, in order), `boot_source()`
  (which path THIS process took) and the cache pruning. `boot/image.rs` is the
  startup-image mechanism (ADR-218): the sectioned stdlib image and the prelude image.
- **Work here independently:** the trap is documented on `boot_source` — the first
  run after any build is a source boot; verify an image change against `:installed`.

### `host.rs` + `host/` — the machine bindings (feature-gated mechanism)
- **Owns:** `net` (non-blocking TCP, ADR-062; `net_wasm.rs` the wasm32 stub),
  `subprocess` (child OS processes, ADR-104), `wasm` (the wasmtime host, ADR-071/145),
  `treesit`, `audio`, `text_width`, and `gui` — `gui.rs` the `Op`/`Key`/`Mouse`
  vocabulary and the feature switch, `gui/disabled.rs` the stub, `gui/backend.rs` the
  winit event loop and window registry with `gui/backend/{input,render,paint}.rs`, and
  `gui/gpu.rs` the wgpu render target (the `gui-gpu` feature).
- **Depends on:** `process` (message delivery) and `core`; nothing depends on `host`
  except the builtins that expose it.

### `diagnostics.rs` + `diagnostics/` — the observability instruments
- **Owns:** `coverage` (ADR-148), `perf` (the `perf-stats` counters), `profile` (the
  sampling profiler), `debug_flags` (the `BROOD_*` catalogue). Off unless a feature or
  flag arms them; nothing here changes what a program computes.

### `crates/cli/src/main.rs` — the `brood` language binary
- **Owns:** arg parsing (`-j`/`--max-parallel`), the file runner, `--test`
  (single-file in-language suite), `--check`, `--version`, booting a release bundle, and
  error rendering with a caret. Language only — no project awareness. The REPL is Brood
  (`std/tool/repl.blsp`, ADR-048).
- **Depends on:** `brood::Interp` and `cli_support`. Cleanly decoupled from kernel
  internals.

### `crates/nest/src/` — the `nest` project-tooling binary
- **Owns:** the `cargo`/`mix` half of the `rustc`/`cargo` split (ADR-028). `brood` runs
  the language; `nest` runs the project. `main.rs` routes every subcommand named in
  `BLSP_SUBCOMMANDS` to `std/tool/nest.blsp` (ADR-322) before clap runs. What stays Rust:
  `stdimage` (it must build where only the prelude is loaded, KI-112), `release.rs`
  (the embedded runtime, byte assembly and boot check) and `mcp.rs` (the documents the
  binary embeds).
- **Depends on:** `brood::Interp` and `cli_support`. It embeds the lib like `brood` does.

### `crates/lsp`, `crates/playground`, `crates/tab` — the other front ends
- **`crates/lsp`:** the `brood-lsp` language server ([lsp.md](lsp.md)).
- **`crates/playground`:** the wasm-bindgen in-browser playground.
- **`crates/tab`:** `brood-tab`, the wasm-bindgen shim that runs a bundled program in a
  browser tab.

## Brood standard library (policy; shipped names are reserved, ADR-166)

### `std/prelude/*.blsp` — the core library · ~9,000 LOC across thirteen files
- **Owns:** `defn`; logic; folding (`fold`/`reduce`/`map`); variadic
  arithmetic & comparison over the 2-arg primitives; control-flow macros
  (`when`/`and`/`or`/`cond`); sequence ops; the threading macro
  (`->`); error handling (`error`, `try`/`catch` over `%try`); the
  **pattern-match compiler** (`%match`/`match`, reused by `let`/`fn`); string &
  path helpers; and the **module system** (`provide`/`require`/`*load-path*`).
- **Baked into the binary** via `include_str!` in `boot.rs`; frozen into PRELUDE.
- **Work here independently:** this is where new language features should go by
  default. Add a test in `tests/suite_test.blsp`; document in `language.md`.

### `std/tool/test.blsp` — the test framework · ~2,000 LOC
- **Owns:** ExUnit-style `describe`/`test`/`deftest`, the assertions, and the
  parallel-by-default runner with `:serial`/`:isolated` (over `spawn`/`%isolate`).
- **Loaded on demand** (a `test/…` reference, or `(:use test)`); embedded through `%builtin-module`.
- **Work here independently:** see [testing.md](testing.md). Depends on the
  process primitives and `%isolate`.

### `std/tool/project*.blsp` — the project tool, split by concern
- **Owns:** `project` — the `project.blsp` manifest and its dependencies, `find-root`,
  source/test discovery, `setup`, the user config (`~/.config/brood/config.blsp`);
  `project-image` — the project startup image (fingerprint, write, materialise);
  `module-index` — the file → modules index (`.brood/module-index`, keyed per file by size
  and mtime, ADR-380) that `package-roots` and `project`'s loader read the module graph
  from, and `project-check` the require graph (ADR-382), so a warm start opens no source
  file to learn which file declares, or requires, which module;
  `project-check` — the `nest check` driver, its result cache, the whole-project lints;
  `project-fix` — `--fix-renames`, `--suggest-sigs` and `--fix-sigs`, which rewrite source; `project-run` — `run-tests` (with
  `--failed`, `--stale`, coverage), `run` and `check-boot`; `project-watch` — waiting for saves, for `nest test --watch` and
  `nest check --watch`; `project-release` — bundle
  collection, artifact naming, the release report and `--brood-build-info`. Bare module
  names (ADR-085), so a call is `project-check/check`, `project-run/run-tests`.
  `nest new` scaffolding is `scaffold`, the dispatch is `nest` (ADR-322).
- **Depends on:** the filesystem primitives + `test` (loaded only when tests run — a lean
  release runtime strips it). The six reference each other only by qualified name, never
  `(:use …)`: a qualified reference loads lazily, so the cycle `project` ⇄ `project-image`
  is fine, where a refer-all into a module still loading is an error. See ADR-020.

### `std/tool/package*.blsp` — the package manager, in layers
- **Owns:** `package` — the dependency kinds (the `Dependency` ability), the resolution walk, the
  lock file, `nest fetch`/`update`/`tree`; `package-solve` — versions for registry packages;
  `package-install` — one package installed at runtime; `package-registry` — the registry client;
  `package-cache` — `_deps/` and downloads; `package-roots` — module ownership and collisions;
  `package-manifest` — `nest add`/`remove`; `package-publish` — `nest publish`/`release`/`search`.
- **Depends on:** `project`, and each other one way only (ADR-975), which `tests/package_test.blsp`
  checks. A project with no dependencies loads `package-roots` alone. See [packages.md](packages.md).

## Tests & benches

- **`crates/lisp/tests/basic.rs`** (~2,000) — Rust end-to-end language tests
  (read→eval→print), plus the `Heap: Send` guard.
- **`crates/lisp/tests/suite.rs`** (~80) — runs the in-language suite via the
  project runner from the repo root.
- **`tests/**/*_test.blsp`** — the in-language suite (pattern matching, modules,
  the main `suite_test.blsp`), discovered by `nest test` / the runner.
- **`crates/lisp/benches/`** (`eval.rs`, `stdlib.rs`, `library.rs`) — `divan`
  microbenchmarks; each run archived to `docs/benchmarks/<UTC-timestamp>.md` by `scripts/bench.sh`.

---

## Separation of concerns — assessment

### What's already well separated (work on these in isolation today)

- **`reader` / `printer` / `error` / `alloc` / `types` / `check` / `process`**
  each have one job and a narrow, documented interface. `process` in particular
  hides a lot of complexity behind a handful of builtins.
- **The CLI** depends only on the `Interp` API — kernel internals can change
  underneath it freely.
- **The mechanism/policy (Rust/Brood) split** is the strongest boundary in the
  repo and is well enforced: the std layer is written purely against registered
  primitive names + special forms.

### Coupling hotspots (ranked)

1. **`core/heap.rs` god-object — resolved.** *(Resolved.)* The ~6 concerns are now
   the `core/heap/` child modules (`env_globals.rs`, `equality.rs`, `promote.rs`,
   `gc.rs`, `freeze.rs`, `positions.rs`, …); `heap.rs` keeps the records and the
   region-dispatching accessors. What remains is the **upward dependency** noted on
   the card: `vm_cache.rs` is the VM's cache living in the heap.

2. **`builtins.rs` monolith — resolved twice.** *(Resolved.)* The old 10-domain
   single file became the `builtins/` directory (W4); then the 4,000-line
   `register()` that still held every primitive's name/sig/docstring in one place
   was split too — each domain file registers its own, and `system.rs` (a 3,900-line
   grab bag of eval/load/processes/dist/dynamic/namespaces/offload/wasm/coverage) is
   eleven domain files.

3. **`docs/architecture.md` — now current.** *(Resolved.)* Its layout/component
   map matches the `core`/`syntax`/`eval`/`types` tree (no more `env.rs`), the
   relaxed-dependency note (`boxcar`/`rustyline`/`divan`), the `Send`
   handle-heap memory model, and the `nest` + `lsp` crates.

4. **`nest` ↔ Brood string coupling — resolved.** *(Resolved.)* The subcommands are
   Brood (`std/tool/nest.blsp`, ADR-322); `crates/nest` routes to them.

## Work backlog (dispatchable)

Each item is self-contained: hand Claude the item ID plus this file and it has
everything it needs. All four are done; the list stays as the record of what was
asked and how it landed.

### W1 — Delete dead primitive functions · ✅ done
- **Was:** delete the never-registered `is_*` predicates and `println` from the
  old `builtins.rs` (the tag predicates are Brood over `type-of`, `println` is
  Brood over `print`).
- **Done** as part of W4 — the dead functions were not carried into `builtins/`.

### W2 — Extract `env.rs` from `core/heap.rs` · ✅ done (as `core/heap/env_globals.rs`)
- **Goal:** give the environment chain its own module.
- **Do:** move `EnvFrame` and the chain ops (`new_env`, `env_get`, `env_define`,
  `env_set`, `env_root`, plus the `EnvId::GLOBAL` → `runtime.globals` routing) into
  `crates/lisp/src/core/heap.rs` (the env-chain section). Frame *storage* stays in the heap slabs
  (`local.envs`, `runtime.code.envs`); the env-chain code operates over the heap via
  accessors (add `pub(crate)` ones as needed). Declare `pub mod env;` in
  `core.rs`; update call sites in `eval.rs` and the builtins.
- **Why:** `core/heap.rs` bundles ~6 concerns; the env chain was historically its own
  module.
- **Verify:** `cargo test` green, incl. `tail_calls_do_not_overflow`; behaviour
  identical.
- **Risk:** medium. **Shares `core/heap.rs` with W3** — do them together or in sequence.

### W3 — Move source metadata out of `Heap` · ✅ done (as `core/heap/positions.rs`)
- **Goal:** decouple editor-tooling state from the allocator.
- **Do:** relocate `form_pos` / `current_file` and their methods (`set_form_pos`,
  `form_pos`, `set_current_file`, `current_file`) out of the `Heap` struct — into a
  small `source.rs` (a `SourceMeta` the reader/`load` carry) or onto the load path.
  Update the `form-pos` / `current-file` builtins and `load` / the reader.
- **Why:** read-time tooling state has no business living in the data heap.
- **Verify:** `form-pos` / `current-file` work; the test framework's per-test
  source-line capture works; `cargo test` green.
- **Risk:** low–medium. **Shares `core/heap.rs` with W2.**

### W4 — Split `builtins.rs` into `builtins/` by domain · ✅ done
- **Was:** convert the single `crates/lisp/src/builtins.rs` into a directory,
  one cohesive file per primitive domain, keeping the full `register` table in
  `mod.rs` so every primitive + arity stays visible in one place.
- **Done:** the split exists on disk as `crates/lisp/src/builtins/`, and since
  2026-09-11 each domain file also owns its registrations (see the card). Includes W1
  (the dead functions were not carried over).
