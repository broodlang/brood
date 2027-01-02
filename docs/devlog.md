# Dev log

Chronological record of work sessions. Newest at the bottom.

## How to navigate

The session history is split so this file stays loadable:
- **This file** = the digest (one line per session, by date) plus the **most recent days
  in full** at the bottom, where new entries get appended. The load-bearing *why* of any
  change lives in its `## ADR-NNN` ([decisions.md](decisions.md)) or topic doc, not in a
  blow-by-blow session log.
- **Older full entries are in [`devlog/`](devlog/), one file per month** —
  [`2026-08`](devlog/2026-08.md), [`2026-09`](devlog/2026-09.md),
  [`2026-10`](devlog/2026-10.md), [`2026-11`](devlog/2026-11.md) — oldest first, each opening with a list of its entries. They
  were moved there unedited on 2026-10-15; the digest below stops short of many of them, so
  for August onward a month file's list is the complete timeline.
- The full verbatim text of the **early** sessions (through 2026-05) lived in
  `docs/archive/devlog-archive.md`, deleted 2026-10-09; git history keeps it.

You rarely read this top to bottom. For the *current* state of something, prefer
the topic doc (see [../README.md](../README.md) § Documentation) or the relevant `## ADR-NNN` in
[decisions.md](decisions.md). Use the digest to place a change in time.

Entries are historical and are not rewritten, so a few older ones link to design
docs since deleted (`concurrency-v2.md`, `supervision.md`, `incremental-check.md` —
mostly trimmed in `fdce540` once their features shipped). Recover from git if needed.

**Maintenance:** keep this lean. Append a new session as a **full entry** under
"Recent"; once it's older than a day or two, give it its **one-line digest entry** and
move the full text to its month's file in `devlog/` (unedited, appended in date order, with
a line in that file's entry list). Prune anything that won't help future work — the ADRs
and topic docs carry the durable rationale.

**The digest is the invariant**: every session gets its one line, even when the full entry
stays in "Recent" — the digest is what the rest of the file promises.

**Major threads** (grep these to follow an arc end to end):
- **GC / memory** — `GC`, `safepoint`, `use-after-GC`, `generational`, `promote`,
  `hibernate`, `tracing`, `copying` (ADR-016/035/043/054/055/058/061/072)
- **Execution engine / VM** — `VM`, `bytecode`, `closure-compiling`, `dispatch`,
  `lexical addressing` (ADR-047/057/069/076)
- **Scheduler / processes** — `scheduler`, `spawn`, `receive`, `preemption`,
  `links`, `trap_exit`, `exit pid` (ADR-018/027/059/063/067)
- **Distribution / nodes** — `node`, `distributed`, `dual-listen`, `node-connect`,
  `cookie`, `HMAC` (ADR-034/068/073/074/081)
- **Supervision** — `supervisor`, `hatch`, `monitor` (ADR-039 reverted/044/067)
- **Types / checker** — `types`, `checker`, `sig`, `structured`, `arrow`
  (ADR-023/024/078/082)
- **Namespaces / modules** — `namespace`, `defmodule`, `require`, `:use`
  (ADR-019/065/070/085)
- **Maps / data** — `CHAMP`, `maps`, `blob`, `transients`, `set` (ADR-030/040/041/060)
- **Packages / release** — `package manager`, `:git deps`, `nest release`,
  `bundling` (ADR-037/038)
- **Editor (M2/M3) / GUI** — `rope`, `buffer`, `display`, `observe`, `GUI`,
  `mouse`, `face`, `pane`, `keymap` (ADR-045/046/052/056/075/077/079/080)
- **Tooling (LSP/MCP/REPL)** — `LSP`, `MCP`, `REPL`, `format`, `nest`
  (ADR-025/028/036/048/052)

---

## Session digest (complete timeline)

Sessions to 2026-09-23, oldest first. From there on, the entry list that opens each month's
file in `devlog/` is the timeline; the latest days are in "Recent" below.

- **2026-05-27** — Project bootstrap and v0.1 language core
- **2026-05-27** — Pattern matching + a macroexpand-all compile pass
- **2026-05-27** — Pattern matching: review fixes (eval fallback + `%eq` hygiene)
- **2026-05-27** — Rust simplification pass (shrink the core)
- **2026-05-27** — Split the CLI: `brood` (language) + `nest` (project tool)
- **2026-05-27** — Module docstrings + `nest doc` extraction
- **2026-05-27** — Immutability cleanup: lighter env frames + dedup
- **2026-05-27** — `brood-lsp`: the language server, Tier 0
- **2026-05-27** — Maps (immutable `{ }`)
- **2026-05-27** — String library
- **2026-05-27** — Maps: thorough review + concurrency tests
- **2026-05-27** — `(ref)` unique tokens + synchronous call/reply
- **2026-05-27** — Math + sequence libraries
- **2026-05-27** — Process monitors (supervision M0)
- **2026-05-27** — brood-lsp Tier 1: completion, hover, document symbols, goto-definition
- **2026-05-27** — `hatch`: a gen_server in Brood (supervision M1)
- **2026-05-27** — Kernel audit: drive Rust to the absolute minimum
- **2026-05-27** — brood-lsp: signature help completes Tier 1
- **2026-05-27** — `map-pairs`: one map enumerator; reduce-kv; docstring-on-pattern fix
- **2026-05-27** — Design: cross-file xref via the image, not a static index (ADR-031)
- **2026-05-27** — Dynamic variables (`defdyn` / `binding`)
- **2026-05-27** — source-location primitive + hover documentation (stdlib & primitives)
- **2026-05-28** — `(spawn expr)` and sendable closures (ADR-033)
- **2026-05-28** — Distributed nodes, slice 1: connect two runtimes (ADR-034)
- **2026-05-28** — receive loops are now TCO'd (coroutine-stack overflow fix)
- **2026-05-28** — Distributed nodes, slice 2: connection lifecycle + liveness
- **2026-05-28** — Per-process tracing GC (ADR-035)
- **2026-05-28** — Types Step 3: sigs on `NativeFn`; one-step closure inference
- **2026-05-28** — Types Step 4: guard narrowing + let-binding tracking
- **2026-05-28** — Types Step 4: arity + unbound-symbol diagnostics
- **2026-05-28** — Tier 2 ergonomics: letrec, symbol/keyword tools, dotimes/dolist
- **2026-05-28** — `nest run` and a two-module `nest new` skeleton
- **2026-05-28** — `nest format`: a Brood-driven code formatter
- **2026-05-28** — Source locations in errors + auto-running the checker
- **2026-05-28** — Auto-checker polish: macroexpand walk, scope fixes, sig fixes
- **2026-05-28** — Cross-node closure shipping (ADR-033 wire codec)
- **2026-05-28** — Distribution slice 3: finish the deferred list
- **2026-05-28** — Style: lists for code, vectors for data
- **2026-05-28** — MCP server design + introspect layer extracted
- **2026-05-28** — Types Step 4 finish: match pattern narrowing
- **2026-05-28** — MCP step 1b: widened `brood::introspect`
- **2026-05-28** — `file-mtime` + hot-reload example
- **2026-05-28** — Code review pass: monitor race fixes + doc tidy
- **2026-05-28** — Hot-reload: ergonomic surface (`std/reload`, `nest run --watch`)
- **2026-05-28** — MCP step 2: `nest mcp` dispatcher
- **2026-05-28** — Security/hardening review pass (Rust review + audit fixes)
- **2026-05-28** — MCP step 3: `std/mcp.blsp` lights up the dispatcher
- **2026-05-28** — MCP steps 4, 1c-{a,b,d}, 5: full v0 surface live
- **2026-05-28** — Package-manager design (ADR-037); bundler deferred (ADR-038)
- **2026-05-28** (continued) — Module splits: dist, types::check, process
- **2026-05-28** — LLM-native bundle: incarnations + new MCP resources + externalized prompt
- **2026-05-28** — Review pass + structured errors with codes (§4)
- **2026-05-29** — `brood` / `nest` CLI cleanup + clap + arity-change reload diagnostic
- **2026-05-29** — `nest repl` proper: new `crates/repl/` crate
- **2026-05-28** — Supervised-by-default processes (ADR-039); `defonce` removed
- **2026-05-28** — Polish round: `nest new .`, E0040 div-by-zero code, scheduler-race hint
- **2026-05-28** — `nest new` overwrites; `brood <nest-cmd>` points at nest
- **2026-05-28** — Specific runtime error codes (E0041–E0070) + a few more hints
- **2026-05-28** — Stdlib gap-fill: map + sequence ops; std/examples style sweep
- **2026-05-28** — LSP: cross-file & standard-library goto-definition
- **2026-05-28** — Supervised processes step 2: runtime supervisor + mode gate
- **2026-05-28** (cont.) — LSP Tier 2: references, rename, semantic tokens, polish
- **2026-05-28** (cont.) — MCP server: fix the stdio transport (was unusable by real clients)
- **2026-05-28** (cont.) — Supervisor follow-up: hot-reload + GC roots
- **2026-05-28** (cont.) — Cross-file references & rename (LSP) + the MCP `callers` tool
- **2026-05-28** — Std style review, codified conventions, `writing-brood` skill
- **2026-05-28** (cont.) — Review pass on the LSP + MCP code (shared core, bug fixes)
- **2026-05-28** (cont.) — Demo-friendliness: stdlib + docs gaps from `archive/claude-demo-findings.md`
- **2026-05-29** — Maps: CHAMP trie (ADR-040)
- **2026-05-29** (cont.) — MCP DX feedback: the two trust-breakers
- **2026-05-29** — Test runner fails fast on a dead worker (KI-2 part 2)
- **2026-05-29** — Macro-hygiene lint (check-time capture warning)
- **2026-05-29** — `(format …)` printf-style helper (demo-DX item #5)
- **2026-05-29** — Kernel supervisor stripped (ADR-039 reverted)
- **2026-05-29** — Phase-1 bump-only allocator (race goes silent)
- **2026-05-29** (afternoon) — Race fully closed; suite-test segfault bisected
- **2026-05-29** (evening) — Phase 2: explicit `(hibernate)` primitive
- **2026-05-29** — Stdlib ergonomics (Game-of-Life feedback pass)
- **2026-05-29** (later) — MCP worker-panic isolation
- **2026-05-29** (late) — Shared blob heap (ADR-041): zero-copy send of large strings
- **2026-05-29** (later still) — Runaway-resource backstops (ADR-043) + live-editing hardening (ADR-042)
- **2026-05-29** (re-confirmation) — KI-1 scheduler race verified fixed; docs reconciled
- **2026-05-29** (concurrency-v2 track) — userland supervisor library (ADR-044)
- **2026-05-29** — M2 Phase 0: the text rope substrate (`Value::Rope`, ADR-045)
- **2026-05-29** — M2 Phase 1: the buffer framework (`std/buffer.blsp`)
- **2026-05-29** (concurrency-v2 track) — spawn-time load balancing; work-stealing ruled out
- **2026-05-29** — M3 Phase 0: the display/input seam + `nest observe` (ADR-046)
- **2026-05-29** — Runaway-resource safety (real this time) + native multi-arity dispatch (ADR-047)
- **2026-05-29** — Three language fixes surfaced by dogfooding the editor seam
- **2026-05-29** — std library review: `sleep` mailbox bug + dedup of clobbered globals
- **2026-05-29** — Self-hosted REPL: the read-eval-print loop moves into Brood (ADR-048/049)
- **2026-05-29** — Memory review + Stage A: hibernate the test runner
- **2026-05-29** — Game-of-Life feedback: bitwise ops, a standard PRNG, discovery tools
- **2026-05-29** — Richer process introspection: `(process-info pid)` + observer (ADR-051)
- **2026-05-29** — Interactive REPL editor: highlighting, brackets, hints, completion (ADR-052)
- **2026-05-29** — Remote attach: observe a running runtime over the node link (ADR-053)
- **2026-05-29** — Tooling round 2: check-on-load, scaffold templates, non-tail lint, property tests
- **2026-05-29** — process-info completed: `:status` enum + `:memory`, and an observer process-tree
- **2026-05-29** — Generational handles: a use-after-GC tripwire (ADR-054)
- **2026-05-29** — Game-of-Life retro round 2: kill the primitive-probing path
- **2026-05-29** — REPL editor cleanups: `(special-forms)`, persistent history, C-r (ADR-052)
- **2026-05-29** — std-library review: `let*` formatting fix + dedup simplification
- **2026-05-29** — Stage B: automatic copying GC at the eval safepoint (ADR-055)
- **2026-05-29** — GUI frontend: finish the observer's input (mouse, back-tab, docs) (ADR-056)
- **2026-05-29** — Observer: multiple GUI windows, `(require 'observer)`, GUI-only `(observe)` (ADR-056)
- **2026-05-29** — GC observability + the entry-depth memory leak (the "user must not care" fix)
- **2026-05-29** — Package manager, Slice 0: manifest `:dependencies` + the `project` macro (ADR-037)
- **2026-05-29** — Evaluator-dispatch campaign: Steps 0 + 1
- **2026-05-29** — Package manager, Slice 1: `:path` deps end-to-end (ADR-037)
- **2026-05-29** — Eval-dispatch Step 2 designed, measured, and rejected as scoped
- **2026-05-29** — Core memory guarantee: bound every entry path, remove `(hibernate)` (ADR-058)
- **2026-05-29** — Does lexical addressing help code safety? Audit of unbound-ref coverage
- **2026-05-29** — GUI input via the mailbox: blocking work never pins a worker (ADR-059)
- **2026-05-30** — Sets as a library over maps (ADR-060)
- **2026-05-30** — GC collects at any eval depth (ADR-061)
- **2026-05-30** — TCP sockets on a reusable blocking-IO seam (ADR-062)
- **2026-05-30** — `(exit pid reason)`: Erlang-style process termination (ADR-063)
- **2026-05-30** — `for` comprehension: fused-fold lowering (~3× faster)
- **2026-05-30** — Close out collect-at-any-depth: GC-safety sweep + debug tooling
- **2026-05-30** — TLS + an HTTP client: calling GitHub over `https` (ADR-062)
- **2026-05-30** — Shrink the GC-rooting surface: `macroexpand`→Brood + single-shot rule (ADR-064)
- **2026-05-30** — MCP tool watchdog + terminal-output isolation
- **2026-05-30** — Observer hot-reload: where `def` lands, and a live `:bg` theme (design note, not yet built)
- **2026-05-30** — Full kernel GC/memory-safety audit (review only)
- **2026-05-30** — Namespaces: design decided (substrate), implementation deferred
- **2026-05-30** — GC: region-check before rooting (collect-at-any-depth perf recovery)
- **2026-05-30** — `contains?` is O(1), not O(n)
- **2026-05-30** — LSP developer-ergonomics pass (formatting, workspace symbol, code actions, folding, inlay hints)
- **2026-05-30** — Auto-gensym (`x#`): macro binding hygiene, ahead of namespaces
- **2026-05-30** — Shared abstractions across the LSP and MCP servers
- **2026-05-30** — GC: promote cycle guard + memory-cap cleanup (v1 GC close-out)
- **2026-05-30** — Supervisor: `:one-for-all` + `:rest-for-one` (and no more orphans)
- **2026-05-30** — Namespaces: increment 1 (the resolution substrate)
- **2026-05-30** — Supervisor: `:shutdown` policy + nested-tree teardown cascade
- **2026-05-30** — Supervisor: OTP-parity quick wins (reverse-order shutdown + managed `:name`)
- **2026-05-30** — Namespaces increment 2: `(:use …)` imports + auto-require
- **2026-05-30** — Process links + `trap_exit` (ADR-067); supervisor crash no longer orphans
- **2026-05-30** — Supervisor: runtime child API (DynamicSupervisor), on top of links
- **2026-05-30** — Namespaces: import-aware checker + first std module migrated
- **2026-05-30** — Namespaces: the big-bang (unify `defmodule` = namespace, migrate everything, α)
- **2026-05-30** — Merge: links/trap_exit + DynamicSupervisor onto the namespaces+generational-GC trunk
- **2026-05-30** — Checker: operand-position unbound symbols + one unified `nest check` path
- **2026-05-30** — Distributed links + cross-node supervision; named/reload-stable supervisors
- **2026-05-30** — Namespaces finished: LSP ns-awareness (§6) + collision policy (ADR-070)
- **2026-05-30** — Namespace migration: `nest` tooling + imported-macro expansion
- **2026-05-30** — Generational GC, operator-call elision, reductions in the observer
- **2026-05-30** — Package manager Slices 2 & 3: `:git` deps + the `nest` verbs
- **2026-05-30** — Node-connect ergonomics (ADR-068)
- **2026-05-30** — Evaluator dispatch: cache the passthrough analysis + global inline cache (ADR-069)
- **2026-05-30** — Namespaces fully complete: ns-aware symbols/tokens + ns-sound shadow detection
- **2026-05-30** — Fix: eval deadline escaped the ADR-069 passthrough loop (MCP watchdog hang)
- **2026-05-30** — GC Tier-1 finish: `gc-collect`/`gc-trace`, tunable thresholds, doc reconciliation
- **2026-05-30** — Package namespace-collision check (ADR-070); rooting deferred
- **2026-05-30** — Node names `name@host` (ADR-073) + synchronous `remote-spawn`
- **2026-05-30** — The M2 editor app: a super-minimal GUI text editor
- **2026-05-30** — Robustness: a print never panics, an erroring TUI never wedges the shell
- **2026-05-30** — Dual-listen: one node, several transports (ADR-074)
- **2026-05-30** — `with-out-str`: output capture surfaced to Brood (editor step 1/3)
- **2026-05-30** — `with-out-str`: output capture surfaced to Brood (editor step 1/3)
- **2026-05-30** — `read-all` + `std/eval-command`: eval-the-Lisp-I'm-editing (editor step 2/3)
- **2026-05-30** — prefix-keymap (chord) support in `std/keymap` (editor step 3/3)
- **2026-05-30** — Buffer framework: undo/redo, region bounds, word motion (M2 enablers)
- **2026-05-30** — `%le` comparison fast-path, benchmark-safe builds, and the VM plan
- **2026-05-30** — Errors that teach (LLM-native, first two)
- **2026-05-30** — Bytecode VM Stage 0–1: built behind `BROOD_VM`, ~2× on fib/loop
- **2026-05-30** — Foreign-construct hints + a central `kw` keyword module
- **2026-05-30** — Bytecode VM Stage 2a/2b: `let`/`letrec` + multi-arity
- **2026-05-30** — `std/regex`: a small regex engine in Brood
- **2026-05-30** — GUI close button: a dedicated `:close` event
- **2026-05-30** — Mouse `:drag` + `:release` (ADR-077): the drag gesture the editor needs
- **2026-05-31** — std/window.blsp: the tiled-window layout toolkit (ADR-077, Part 1b)
- **2026-05-31** — Formatter: two comment-handling bugs (shared by nest format + the LSP)
- **2026-05-31** — Bytecode VM Stage 2c: local-capturing closures
- **2026-05-30** — Structured types, slice 1: function arrows (ADR-078)
- **2026-05-31** — Structured types, slice 2: vector/list element types (ADR-078)
- **2026-05-31** — VM source positions + `make install` ships the VM
- **2026-05-31** — Per-op font scale on the GUI `Face` (per-buffer fonts)
- **2026-05-31** — Cursor zones: resize pointer over window dividers (ADR-080)
- **2026-05-31** — VM is the default engine (ADR-076 Stage 3 cutover)
- **2026-05-31** — Mouse events carry held modifiers (Ctrl+wheel zoom)
- **2026-05-31** — VM differential harness + variadic-arm coverage
- **2026-05-31** — Parametric HOF results: element types flow through map/filter (ADR-078)
- **2026-05-31** — `register`/`whereis` sigs accept keyword names; editor per-pane zoom
- **2026-05-31** — Parametric results slice 2: reduce/fold (ADR-078)
- **2026-05-31** — `check-string-structured`: the checker over a source *string*
- **2026-05-31** — `std/window` → `std/pane` rename; myedit line-number gutter
- **2026-05-31** — Magic-string sweep: finish `kw`, add `process/keywords` (`pk`)
- **2026-05-31** — VM: defer unexpanded macro heads + compile prelude closures
- **2026-05-31** — `eval-command` moved out of std → the myedit project
- **2026-05-31** — Scope the scheduler-race hint to *bare* unbound names
- **2026-05-31** — RUNTIME collector: automatic safepoint trigger (2b-auto)
- **2026-05-31** — GC slab-OOB panic re-report: confirmed already-fixed + hardened
- **2026-05-31** — Scope the scheduler-race hint to *bare* unbound names
- **2026-05-31** — connect-test feedback triage: `substring` 2-arg + doc gaps
- **2026-05-31** — clean-disconnect `nodedown`: resolved (stale observation) + regression tests
- **2026-05-31** — `(disconnect name)`: deliberate node-link teardown
- **2026-05-31** — Language gaps surfaced by the myedit editor (vector indexing, error accessor, `task`)
- **2026-05-31** — Internal transients: fast bulk map building (Phase 1)
- **2026-05-31** — use-after-GC for string literals in compiled top-level forms (+ fallout fixes)
- **2026-05-31** — Security review of the language; pre-auth dist hardening
- **2026-05-31** — Type system: review vs the Elixir paper, soundness oracles, opt-in `(sig …)`/`(sig! …)` contracts
- **2026-05-31** — Close-out: closure-capturing-closure promote/send (GC's last hole) + http spawn-per-connection
- **2026-05-31** — `nest release`: ship a Brood app as one binary (ADR-038)
- **2026-05-31** (cont.) — lean release runtime + install-build fix
- **2026-05-31** — Output ports + an async, safe logger (ADR-083)
- **2026-05-31** (cont.) — `nest release` with no Rust + GUI in releases
- **2026-05-31** — Quasiquote → a compile/eval-time code transform (ADR-084); two-engine bench
- **2026-05-31** — Runtime visibility: MCP runtime tools, observer reductions/sec, LSP unused-require fix
- **2026-05-31** — VM coverage: real-default `&optional` (#6) + match/pattern-fns via quote + literals (#5)
- **2026-05-31** — Confirmed the `nest mcp` GC `flush_oob` was a stale binary + added a guardrail
- **2026-05-31** — HTTP streaming responses + SSE server framing (the push seam)
- **2026-05-31** — `std/highlight`: the shared span→runs fontify tiler
- **2026-05-31** — Decision: `std/` is the basic-language core; frameworks become packages (ADR-085)
- **2026-05-31** — std performance pass (sequence/map hot paths)
- **2026-06-01** — Hierarchical module names (ADR-085 Move 3)
- **2026-06-01** — std/ reorganization: frameworks namespaced, toolchain grouped-but-bare (ADR-085 Move 1)
- **2026-06-01** — ADR-085 Move 2 (clean slice): brood-net + brood-supervisor packages
- **2026-06-01** — Nodes form a transitive cluster mesh (ADR-088)
- **2026-06-01** — Resilient `ui-run`: let-it-crash at the render loop (M3)
- **2026-06-01** — Node-link channel encryption: a Noise-style session (ADR-089, M4)
- **2026-06-01** — M4 daemon/serving layer: serve a ui-run app to remote frontends (ADR-090)
- **2026-06-01** — RUNTIME-region GC, Stage 1: solidify the single-process collector (ADR-091)
- **2026-06-01** — `nest grammar`: editor grammars generated from the language (ADR-092) + a VS Code extension
- **2026-06-01** — tree-sitter-brood: a real parser grammar (+ `nest grammar tree-sitter`)
- **2026-06-02** — GUI key fix: Shift survives Alt/Ctrl punctuation chords
- **2026-06-02** — GUI window titles: `gui-open` title arg + `gui-title!`
- **2026-06-03** — gui-open: optional initial window size
- **2026-06-03** — gui: release a held mouse button on cursor-leave / focus-loss
- **2026-06-03** — gui: gui-icon! sets a window's taskbar / title-bar icon
- **2026-06-03** — nest release: functional, repeatable `--target` via a local runtime cache
- **2026-06-03** — gc: harden reset_local_to against a collection inside the bracket
- **2026-06-04** — gc: rewrite the `remembered` write-barrier set across a major collection
- **2026-06-04** — vm: register the tail-call arm before push_frame (RUNTIME use-after-GC)
- **2026-06-04** — builtins: guard `span-runs` against an i64-overflow host panic
- **2026-06-04** — dist: bound the per-link writer queue (remote-controlled OOM)
- **2026-06-04** — wire: cap `prealloc` against element-size amplification
- **2026-06-04** — builtins: cap `to-fixed` decimal count
- **2026-06-04** — heap: delete the dead mark-sweep collector
- **2026-06-04** — scheduler: assign_worker indexes by WORKERS.len()
- **2026-06-04** — gc: de-dup the write-barrier remembered set
- **2026-06-04** — lsp: resolve_in_source stops interning transient identifiers
- **2026-06-04** — kernel-audit hardening batch (the low-impact tail)
- **2026-06-04** — review pass over the kernel-audit series
- **2026-06-06** — whole-kernel review sweep: review everything, fix everything
- **2026-06-06** — std/ review sweep: the Brood-language counterpart
- **2026-06-06** — reducible lazy range (Value::Range)
- **2026-06-06** — ADR-096: VM perf round as the JIT runway (plan)
- **2026-06-06** — ADR-096 round 1 shipped: ICs, wider prims, rooting skip, exec split
- **2026-06-07** — ADR-096 round 2 (item 6): direct letrec self-recursion on the VM
- **2026-06-07** — ADR-098: shrink the core (drop `lambda`/`let*`; `defmacro` → macro)
- **2026-06-07** — ADR-099: `proc/gen` becomes a real gen_server
- **2026-06-07** — scheduler: sticky `:kill` + busy-aware spawn placement
- **2026-06-07** — fix: flaky `unbound` under load was test-isolation, not a core race
- **2026-06-07** — VM bench harness, perf-stats pass, apply-unfolding in dispatch
- **2026-06-07** — scheduler: fresh-only work-stealing + the full-migration design (ADR-100)
- **2026-06-07** — bytecode stepping engine, Stage 1 (the §7 endgame begins)
- **2026-06-07** — bytecode engine Stages 2–4: calls, closures, and the explicit frame stack
- **2026-06-07** — bytecode Stage 5: call-site IC + bytecode is now the default engine
- **2026-06-08** — corosensei removal §8.4 step 1: state-capture machinery (flag-gated)
- **2026-06-08** — corosensei removal §8.4 step 2: dual-mode run_one + live process migration
- **2026-06-08** — corosensei removal §8.4 steps 3-flip + 4: corosensei is gone
- **2026-06-08** — stdlib expansion — path, system, crypto, agent, enum extras
- **2026-06-08** — HMAC primitives: ~200x speedup for hmac-sha256/sha1/sha512
- **2026-06-08** — JIT Stage 1 landed (tier-1 template JIT via Cranelift, ADR-101)
- **2026-06-08** — JIT: compile on a background thread (scheduler-starvation fix)
- **2026-06-09** — JIT Stage 1.5/2: fire on real fused code, + 4 correctness fixes
- **2026-06-09** — JIT tier-2 foundation: hybrid operand model (handles in roots)
- **2026-06-09** — JIT: cons / car / cdr land (the JIT fires on list code)
- **2026-06-10** — Kernel review: two bugs fixed (timer wakeup, prim2 de-opt) + cleanup
- **2026-06-10** — JIT tier-2: Brood→Brood calls (non-tail + tail-call TCO)
- **2026-06-13** — Persistent child processes: `proc-spawn`/`proc-send`/`proc-close` (ADR-104)
- **2026-06-14** — JIT: two small codegen wins from a cross-language benchmark audit
- **2026-06-14** — JIT: top-level-lambda promotion (pipeline ~4.1×, matmul ~2.2×)
- **2026-06-14** — `proc-spawn` options map: `:cwd` + `:env` (ADR-104 update)
- **2026-06-14** — LSP: hover + goto on `defmodule` `:use`/`:alias`/`:implements` clauses
- **2026-06-14** — LSP document links + variadic-callback arity check; verified defdyn isn't statically pinned
- **2026-06-14** — JIT: lower `and`/`or` (mandelbrot ~5.3×) + fix two promotion-exposed regressions
- **2026-06-14** — LSP: selection range, context-aware module completion, two more code actions (+ a doc-link bug fix)
- **2026-06-14** — fix two cross-node regressions from the inline-lambda JIT promotion (dfa4f67)
- **2026-06-14** — atomic spawn-link: a real supervisor bug behind a flaky test
- **2026-06-14** — telemetry: an Erlang-shaped `:telemetry`, inline dispatch (ADR-106)
- **2026-06-14** — `table`: an in-memory shared store (Brood's ETS, ADR-107)
- **2026-06-14** — telemetry: reverse to a listener process so a handler can never crash the emitter (ADR-106)
- **2026-06-14** — `lambda`/`let*` are real synonyms; three checker false-positives fixed
- **2026-06-14** — JIT matmul LICM: hoist an invariant vector's element base out of the loop
- **2026-06-14** — Checker false-positive sweep (bucket A): transient args, unexpandable macros, dynamic-namespace refs
- **2026-06-14** — Structured types, fifth slice: element flow through the rest of the sequence library
- **2026-06-15** — scheduler: floor the worker pool at 2 (a single worker can't drain a dirty-block)
- **2026-06-15** — scheduler: on-demand dirty-scheduler growth (the complete native-nested-receive fix)
- **2026-06-15** — GradualTy gets its first consumer: gradual-assignment checking of `(def x …)` vs `(sig x T)`
- **2026-06-15** — Gradual typing, slice 2: return-type checking + declared globals in value position
- **2026-06-15** — JIT LICM, the global lever: hoist an invariant *global* vector's base + epoch-guard the back-edge
- **2026-06-15** — Gradual typing, slice 3: precise sig-param returns (the first non-disjoint catch)
- **2026-06-15** — Session close: type-checker hardening + gradual typing, and what we learned
- **2026-06-15** — Lazy seq-views: fusing map/filter pipelines, opt-in (compute-frontier lever 3c)
- **2026-06-15** — Remove user-facing transients: Brood data is immutable, full stop (only Table is mutable)
- **2026-06-15** — mimalloc backend: spend memory for speed (Brood is for long-running apps)
- **2026-06-16** — Call-path + escape-analysis perf round (BEAM-grounded), and what didn't work
- **2026-06-16** — JIT: liveness-driven multi-slot handle spill (the inlining prerequisite)
- **2026-06-17** — JIT Phase B: recursive self-inlining (the fib lever) — ~1.7× on fib
- **2026-06-17** — Self-inliner shelved default-OFF; it's net-negative globally (the lesson)
- **2026-06-17** — Allocation levers measured NEUTRAL; the lever is frame representation
- **2026-06-17** — Frame-rep prototype: per-call protocol cost is NOT the frame ops (measured)
- **2026-06-17** — Operand-stack-in-registers measured NEUTRAL; the interpreter micro-opt approach is exhausted
- **2026-06-17** — Weakness-hunt: isolated CHAMP `assoc` (~2.2µs) as the map-perf target; lever is FBIP reuse
- **2026-06-17** — Native inline `nth` measured NEUTRAL; 8 experiments converge: per-call dispatch is THE cost, inlining is the only lever
- **2026-06-17** — BREAKTHROUGH: inlining confirmed (fib 1.55×, pfib 1.6×); per-engine frame sizing is the last blocker
- **2026-06-17** — Per-engine frame sizing WORKS (fib 1.61×, bintree/nqueens flat); spawn-tiering-contention is the corrected last blocker
- **2026-06-17** — JIT recursive self-inliner ships DEFAULT-ON via two-stage tiering (fib 1.7×, spawn flat) — the campaign's first real perf win
- **2026-06-17** — Correction: inliner must skip heap-touching recursion (fixes a bintree ~15× regression in the shipped inliner)
- **2026-06-18** — 8-byte Value rep: Stage 0 complete (accessor-first migration)
- **2026-06-18** — 8-byte Value rep: prototyped and REJECTED (NO-GO)
- **2026-06-18** — Track B kickoff: kill the per-call JIT dispatch protocol (Technique A)
- **2026-06-18** — Track B / Technique A increment 1: in-IR epoch-guarded call fast-link (shipped, ~20% on fib)
- **2026-06-19** — Track B / Technique A increment 2: in-IR frame setup — implemented, REGRESSED, reverted (NO-GO)
- **2026-06-19** — JIT: raw-load the global epoch instead of a per-iteration FFI (~21% on `loop`)
- **2026-06-19** — `map-int-add` + JIT GC safepoint: `wordcount` 810 → 470 ms
- **2026-06-19** — nil?/pair?/empty? as native builtins: bintree −37%, nqueens −41%
- **2026-06-19** — JIT: lift the chunk_walks_structure gate; fix Prim2SlotInt VectorRef: bintree −50%
- **2026-06-19** — JIT: PrimOp1::IsEmpty — nqueens −48%
- **2026-06-19** — JIT: register-carry for loop-carried Int params — loop −37%, collatz −11%
- **2026-06-20** — JIT: float register-carry + F64 SSA value cache; mandelbrot −9%
- **2026-06-20** — max/min as PrimOp2 native + cranelift `select`; collatz −66%
- **2026-06-20** — JIT: inline `first`/`rest` slab reads; nqueens −16%
- **2026-06-20** — %range-reduce tight i64 loop; reduce −80%
- **2026-06-22** — REPL: C-j accepts the line (typed-ahead `\n` at startup didn't submit)
- **2026-06-24** — JIT fast path: stale LOCAL handle after GC in `dispatch`'s `_ =>` arm
- **2026-06-28** — GC cost study + ADR-114: keep the moving collector, fix stale handles with JIT stack maps (not mark-sweep)
- **2026-06-28** — Raw-byte crypto/encoding + binary I/O (`proc-set-binary`/`slurp-bytes`/binary `http-read-request`); fixed the `remote-spawn` spawn-footgun sibling; test hardening (no flaky timeouts / skips / ignores) + devlog/ADR compaction
- **2026-06-28** — `make install` now uses a new `release-fast` profile (stripped, no LTO) instead of fat-LTO `release-lean` — builds in a fraction of the time (bigger binary, ~36 MB vs ~10 MB, is the trade-off; thin LTO measured to give no size win here so it's not used). `release-lean` stays for `nest release`'s shippable runtime. Also fixed `make help` (was printing "Makefile" for every name once `config.mk` existed)
- **2026-06-28** — Dependency refresh to latest stable (rustls/rcgen/lsp-server/rodio/glow + cranelift 0.133's `MemFlagsData`) + a docs-driven crate audit (smallvec `union`, `MemFlagsData::trusted()`, ropey borrow-not-clone, rcgen→aws_lc_rs dropping `ring`, dead `glutin-winit` gone); exact bignum-vs-float compare via `BigDecimal`
- **2026-06-28** — Exact Decimal/Float ordering (BigDecimal, no `to_f64` loss); tree-sitter incremental reparse (`Tree::edit` + prefix/suffix diff, keyed by buffer id); damage-only softbuffer GUI present (default; `BROOD_GUI_DAMAGE=0` opts out)
- **2026-06-28** — Tech-debt sweep: boxed `LispError` so `LispResult` went 144→24 B; clippy 582→0 warnings with a fatal `-D warnings` gate (design-intentional lints documented as crate allows)
- **2026-06-28** — Checker: unused `let`-binding lint (conservative scan, `_`-exempt, position-gated); goals reframe — gate what's provably local/static, advisory at reload boundaries
- **2026-06-28** — Checker: +25 `CURATED_SIGS` (equality, string conv/predicate/transform, `format`, search→int) for stdlib fns `infer_sig` can't walk
- **2026-06-28** — GUI less-TUI polish (`gui-bg!`, `LINE_HEIGHT`, centred sub-cell remainder — vertical later re-anchored to the top; slim scrollbar) + a cooler REPL (highlighted results, `,`-meta-commands) + a true multi-line line editor (`std/editor/lineedit.blsp`)
- **2026-06-28** — Minimize the builtin surface (ADR-006): crypto 21 prims → 2 keyword-dispatched (`%digest`/`%hmac`); tree-sitter grammars out of the default kernel (opt-in `treesit-<lang>`); removed `Value::Bitset` entirely (~287 builtins, was 320); `log2`/`log10` kept for libm exactness. KI-4 now moot.
- **2026-06-29** — GUI: `frect` sub-cell rounded-rect op (fractional cells, AA, alpha) → a macOS-style fade-in overlay scrollbar in brood-edit
- **2026-06-29** — Checker: fixed the `:use` / private-defn lint false positives — count unqualified + qualified refs; the private-defn check moved to a whole-project Brood pass (supersedes the 06-28 per-file Rust version)
- **2026-06-29** — Stability hunt: 4 correctness bugs fixed (float `=` JIT miscompile, `(apply f seq-view)` use-after-GC, `inf`/`nan` reader round-trip, `max`/`min` NaN/int-float divergence) + a 700-program × 4-engine differential fuzzer, 0 divergences
- **2026-06-29** — JIT use-after-free: an inlined arm's spliced `Chunk` dropped, dangling its baked `ConstVal` pointers on a throw-from-inlined-recursion — fixed with a process-lifetime `JIT_INLINE_CHUNK_KEEPALIVE`
- **2026-06-29** — Formatter: idempotence fix (recursive `had-author-newlines?`) + a pre-existing comment-drop bug; 208 `.blsp` files now idempotent + meaning-preserving
- **2026-06-29** — Checker: a user `(sig …)` is now authoritative for callers cross-module (persisted on the heap keyed by the qualified global symbol, via `%register-sig`)

- **2026-06-30** — Checker: precise body inference (merely-wider returns) + int-closed arithmetic
- **2026-07-01** — CLI polish + repo hygiene: colored diagnostics, rustfmt gate, CI
- **2026-07-01** — Vectors: inline small-vector storage (closes the `bintree` heap gap)
- **2026-07-01** — JIT back-edge store-elision for carry loops — prototyped, REJECTED
- **2026-07-01** — GC: scale the nursery threshold by *total* live (young+old); rarer majors
- **2026-07-02** — pfib parallel-scaling: kill the inline-upgrade epoch-bump cascade
- **2026-07-02** — unboxed-i64 register calling convention for int-only recursion (SHIPPED)
- **2026-07-02** — remove `let*` (breaking): Brood's `let` is already sequential
- **2026-07-02** — `spit-bytes`: the byte-faithful file write (write side of `slurp-bytes`)
- **2026-07-02** — `image-thumb`: decode + downscale an image to RGBA (inline previews)
- **2026-07-02** — unboxed register worker: f64 sibling (float recursion)
- **2026-07-02** — HOF closure-call fast path in `range_reduce` (modest, and a redirect)
- **2026-07-02** — `todo.md` triage: int `Div` shipped for the unboxed-i64 worker; two items were already done
- **2026-07-03** — HOF native fast-frame: `hof_apply_step` jumps the step arm's native code (nqueens ~18%)
- **2026-07-03** — `%isolate` made RUNTIME-compaction-safe (silent global-misdispatch bug)
- **2026-07-03** — Test-runner memory leak fixed: run each file in its own rolled-back scope
- **2026-07-03** — Audit: two more "off-graph RUNTIME handle across compaction" bugs (declared_sigs, positions)
- **2026-07-03** — Complete the test-runner leak fix: the `nest mcp` structured path too
- **2026-07-03** — Harden the KI-6 fix: compaction-safety moves into snapshot/restore itself
- **2026-07-03** — Harden snapshot/restore against unpaired calls (KI-6 follow-up)
- **2026-07-03** — Scale-test the test runner (100K+ files): two more O(n²) fixes
- **2026-07-03** — Root-caused the scoped-runner quadratic: it was two O(N²) bugs (both fixed)
- **2026-07-03** — check-project O(n²): root-caused, NOT fixed (investigation record)
- **2026-07-03** — Record/shape types: `(record :k T …)` slice 1 (ADR-115)
- **2026-07-03** — Record/shape types: full `fields` refinement (ADR-115, slice 2)
- **2026-07-03** — check-project O(n²): FIXED via header-import redesign (26s → 5.8s @ 4000 files)
- **2026-07-03** — check-project fully LINEAR: the residual was more O(n²) `append`-in-fold sites
- **2026-07-05** — Type-system review (no bugs found) + intersection of arrows (ADR-116)
- **2026-07-05** — Intersection of arrows: cross-module resolution was missing (ADR-116 follow-up)
- **2026-07-05** — Int-literal types: `5` as a type, first slice of ADR-105's deferral (ADR-117)
- **2026-07-05** — `nest check` parallelised across the worker pool (3–4× on huge projects)
- **2026-07-05** — Match exhaustiveness over literal-enum types (ADR-118)
- **2026-07-05** — Bool/string literals, generalized exhaustiveness, match redundancy (ADR-120/121/122)
- **2026-07-05** — Revised direction: pursue full Elixir-parity soundness (ADR-123, design only)
- **2026-07-05** — ADR-123 slice 1: cross-module value-type sigs (ADR-124)
- **2026-07-05** — Merge fallout: ADR-124's new heap read bypassed Phase 2's recorder
- **2026-07-05** — ADR-123's Step 2 turned out to already exist
- **2026-07-05** — ADR-125: `nest run --watch` re-checks on reload
- **2026-07-05** — ADR-126: fixed the defmodule arrow-sig seeding gap
- **2026-07-05** — `nest check --strict` was already built
- **2026-07-05** — ADR-127: `&optional` in `(sig …)` arrow grammar
- **2026-07-05** — ADR-128: tuple / positional product types
- **2026-07-05** — ADR-129: fixed the check-cache staleness bug for real
- **2026-07-06** — checker false-positive sweep (bytes seqable, gensym lint exemption, proc-send)
- **2026-07-06** — Checker: float-contagion arithmetic (the last precise-body-inference slice)
- **2026-07-06** — `nest check` to zero: checker false-positive sweep + `check-allow` directive
- **2026-07-06** — Arrow-intersection argument check (ADR-116 completion)
- **2026-07-06** — Path narrowing: occurrence typing through `(get base :key)`
- **2026-07-06** — Path narrowing, general form: nested keyword-`get` chains
- **2026-07-06** — Path narrowing flows into calls: base record refinement + record disjointness
- **2026-07-07** — Path narrowing: index paths (`nth`/`first`/`second`/`third`)
- **2026-07-07** — Local type inference: the sound (return-only) half
- **2026-07-07** — Gating design + the B0 prerequisite (prototyped, reverted to sound)
- **2026-07-07** — Gating Gap A: undeclared globals get a current-image type
- **2026-07-07** — Gating B0: int/bool/string literal-singleton precision
- **2026-07-07** — Gating B1: argument check through the full gradual relation (Gap B complete)
- **2026-07-07** — Cross-file Gap A (and a dynamic-var soundness fix)
- **2026-07-07** — Fix: stack overflow in Tier-2 return inference (deep bodies) + gate cleanup
- **2026-07-07** — Multi-process RUNTIME GC: Erlang-style 2-generation model (Stages 1a/1b/2)
- **2026-07-08** — Multi-process RUNTIME GC: Stage 3a (the per-process liveness probe)
- **2026-07-08** — Multi-process RUNTIME GC: Stage 3b (the cross-process drain union)
- **2026-07-08** — Multi-process RUNTIME GC: Stage 3c (drain union wired into the scheduler)
- **2026-07-08** — Multi-process RUNTIME GC: Stage 4 (the free mechanism — ArcSwap generations)
- **2026-07-08** — Multi-process RUNTIME GC: Stage 4 auto-arming (live-globals migration + safepoint state machine)
- **2026-07-09** — Sequence API: shrink the lazy surface to `l*` + `->>`, drop transducers/`eduction`
- **2026-07-09** — Multigen RUNTIME GC: diagnosed the suite hang (pre-existing), fix attempts reverted
- **2026-07-09** — Multigen RUNTIME GC: fixed the drain livelock/hang (private self-report walk)
- **2026-07-09** — Multigen RUNTIME GC: closed the throughput gap (two-phase self-report walk) — suite at parity
- **2026-07-09** — JIT is now a default cargo feature (on for everything)
- **2026-07-09** — Remove dead complexity: the inert PoisonBits tripwire + two stdlib dups
- **2026-07-09** — Multigen RUNTIME GC is now unconditional (ADR-091) — flag + dual paths deleted
- **2026-07-09** — brood-life feedback triage: shipped the accepted cluster + ADR-130
- **2026-07-10** — `defrecord` implemented (ADR-130) — pure prelude sugar over maps, zero new core
- **2026-07-10** — Checker now flags a wrong-type `sig` argument at the call site
- **2026-07-10** — Type-checker gating: reconciled docs to the shipped state + reload-aware invariant
- **2026-07-10** — Dead-clause lint broadens to precise surface `let`-locals (ADR-131)
- **2026-07-10** — JIT native-IC increment 2: re-confirmed NO-GO; pivot to leaf inlining
- **2026-07-10** — House-cleaning sweep: seven bugs fixed, one scheduler liveness bug found (deferred)
- **2026-07-10** — House-cleaning, part 2: the deferred bug + all three design calls fixed
- **2026-07-10** — CI back to green + text-mode UTF-8 read-boundary carry (byte-faithful I/O closed)
- **2026-07-10** — Multigen RUNTIME GC: fix the ~300× spawn-scaling regression
- **2026-07-11** — Closure creation caches its parsed template (ping-pong ~7.5%)
- **2026-07-11** — The buffer-process protocol grows up (myedit's actor endgame, both halves)
- **2026-07-12** — The top-level program is a green process (ADR-135): ping-pong 6.5 → 3.3 µs/RT
- **2026-07-12** — Kill an O(n²) landmine in `string->list` (and the `(str acc …)` / `char-at`-scan family)
- **2026-07-13** — Share closure arms behind an `Arc` (`ring` 2.02 → 1.50 s, ping-pong ~18%)
- **2026-07-13** — Unboxed-i64 worker covers tail self-calls: `ackermann` 4.0 → 0.36 s (7/7 → 3/7)
- **2026-07-14** — nbody 6.65 → 1.67 s (~4×): bodies list→vector + variadic MakeVector JIT + selective float carry
- **2026-07-14** — nbody 1.25 → 0.82 s (JIT now earns its keep): fix vector-read + float-handle deopts
- **2026-07-14** — Regex compiles to a lazy DFA (`regex` 1.03 → 0.69 s; catastrophic patterns now linear)
- **2026-07-15** — Table throughput: lock-free registry + fast scalar hash (and why `sieve` stays 7/7)
- **2026-07-15** — Register worker learns `throw`: `errors-deep` 0.28 → 0.07 s (~4×, 5/7 → ~2/7)
- **2026-07-15** — `persistent-map` off 7/7 by transcription; two JIT hypotheses tested and refuted
- **2026-07-15** — Dense Table storage + table-op prims: `sieve` 0.88 → 0.15 s (~6×, at Clojure's heels)
- **2026-07-15** — Regex compiles harder (re:compile discipline) + the JIT learns keyword `=`
- **2026-07-15** — The big one, increment 1: native→builtin calls get an IC fast path
- **2026-07-15** — The big one, rungs 2–4: batch staging, native flat cell, memset frames
- **2026-07-15** — `sqrt` inlines as `fsqrt`: nbody 0.74 → 0.54 s (kills the last coin-flip 7/7)
- **2026-07-15** — `std/json`: the parser goes int-codes, the encoder goes emit-list (0.39 → 0.30 s)
- **2026-07-15** — BEAM-style reduction batching on the JIT loop back-edge (collatz −35%)
- **2026-07-15** — Two profiled cuts: non-exact int `/` inlines (mandelbrot −17%); spilled vectors read through a cached pointer (nbody −9%)
- **2026-07-15** — Refuted: deferred frame stores for register-carried JIT loops (≤2%, reverted)
- **2026-07-15** — Regex's dead `(:use editor/buffer)`: 578 → ~301 ms wall, RSS 182 → 65 MB (one line)
- **2026-07-16** — match/receive lowering was EXPONENTIAL in arm count (editor/buffer load 297 → 7 ms); require's stale in-flight marker (5 s stall on a failed load)
- **2026-07-16** — JIT: closure arms through the call-profitability gate + deopt feedback (nqueens −31%, nbody −28%, pipeline −14%)
- **2026-07-16** — sieve deep-dive: lock-free dense Table + resume-tier fix (sieve −33%, loop −75%)
- **2026-07-16** — JIT inlines dense table ops (sieve 0.10 → 0.06 s, 4/7 → 3/7)
- **2026-07-16** — the stress suite (`make stress`) + KNOWN BUG: JIT deopt re-run duplicates side effects
- **2026-07-16** — FIXED: JIT deopts resume at effect-safe checkpoints (the deopt-rerun bug)
- **2026-07-16** — stress suite grows external-style batteries (R7RS- and Clojure-inspired)
- **2026-07-16** — conj lands; the stress kit gains a program fuzzer + chaos preemption
- **2026-07-16** — BROOD_VM=0 honored again at top level; the fuzzer gets its third oracle
- **2026-07-16** — float printing goes shortest-round-trip; a reader/printer round-trip battery; an honest false alarm
- **2026-07-16** — stress kit round 3: concurrency fuzzing, formatter properties, checker soundness
- **2026-07-16** — TSAN clean, loom model-check, fuzzer auto-shrink
- **2026-07-16** — Auto-shrink pays off: JIT sibling-`let` slot-reuse miscompile
- **2026-07-16** — Coverage-guided fuzzing finds a second bug: VM error-format divergence
- **2026-07-16** — ASAN pass: kernel is memory-clean; i64-path fuzz edges
- **2026-07-16** — Reader/evaluator robustness fuzzer (adversarial input)
- **2026-07-17** — Chasing mod.rs coverage: two optimization passes now fuzzed
- **2026-07-17** — The targeted pass happened anyway: HOF driver + deopt/effect shapes
- **2026-07-17** — Checker: a file's own defn now supersedes a builtin's signature
- **2026-07-17** — string->codepoints: the missing text-access primitive
- **2026-07-17** — spawn regression root-caused: the shared-arm compile flood
- **2026-07-17** — Inlined-upgrade queue gets the same flood dedupe
- **2026-07-17** — regex leaves 7/7: cache split, vector hot-object, and a deopt storm
- **2026-07-18** — bintree: the checkpoint tax measured honestly, and a purity exemption
- **2026-07-18** — Docs brought back to 100%: the full staleness sweep
- **2026-07-18** — Stack traces in error values (BEAM/.NET gap #1 closed)
- **2026-07-18** — Per-process heap limits: `(process-flag :max-heap n)` (survey gap #2, lever 1)
- **2026-07-18** — Death reasons carry the structured error (trace follow-up)
- **2026-07-18** — Link propagation carries the originating reason (survey housekeeping)
- **2026-07-18** — Dirty-CPU accounting: long natives charge reductions + named stalls
- **2026-07-18** — Dist self-healing: net/reconnect + opt-in :send-errors (survey gap #5)
- **2026-07-18** — Review pass over the day's work: ensure-link consolidation + fixes
- **2026-07-18** — Benchmark regression sweep over the day's work
- **2026-07-18** — Feature-parity push: Erlang timers land; two "missing" OTP items were already shipped
- **2026-07-18** — Observability timing tier, slice 1: GC pauses, sched counters, a sampling profiler
- **2026-07-19** — Observability slice 2: the kernel event stream (`system-monitor` → telemetry)
- **2026-07-19** — Cold-start measured: it's macro expansion (27 of 31 ms), not eval
- **2026-07-19** — Fix: tree-walked frames are native for capture purposes (TreeWalkGuard)
- **2026-07-19** — Boot cache shipped: ~38 ms → ~6.5 ms cold start (ADR-138)
- **2026-07-19** — Leaf-callee inlining behind BROOD_JIT_LEAF_INLINE (~30% on helper-loop shape)
- **2026-07-19** — Mailbox receive: one lock per matched message (was three)
- **2026-07-19** — `type-of` as `PrimOp1::TypeOf`; a type-mixed-join JIT miscompile found and fixed
- **2026-07-19** — The no-JIT build compiles again (and CI now keeps it honest)
- **2026-07-19** — Leaf-callee inlining flipped to default ON (`BROOD_NO_LEAF_INLINE` opts out)
- **2026-07-19** — Iolists at the write boundary (ADR-139)
- **2026-07-19** — Iolists follow-up: the deep-nesting test found a real kernel limit
- **2026-07-19** — std/net/http on iolists; a real Content-Length bug fixed
- **2026-07-20** — Deep-value stack safety: segmented growth in the recursive heap walkers
- **2026-07-22** — Bit syntax: typed integer segments in the bytes pattern (ADR-140)
- **2026-07-22** — The parser port: std/net bytes-native, carrier strings deleted (ADR-141)
- **2026-07-22** — Identity: general-purpose language; README/CLAUDE.md/ROADMAP reframed
- **2026-07-22** — Tier 1 items 2+3: no read-buffer transient (ADR-142); the socket reactor (ADR-143)
- **2026-07-22** — Tier 1 item 4: the dirty-native offload pool (ADR-144) — Tier 1 complete
- **2026-07-22** — The freeze wart fixed: reachability-aware dangling-env check
- **2026-07-22** — Validation pass over the day's kernel changes
- **2026-07-22** — WASM component interop, slice 1 (ADR-145): sandboxed native extensions
- **2026-07-23** — Finish-the-partials batch 1: embedded teardown, checker hardening, fuzz targets, and a repo-wide build bug
- **2026-07-23** — Clojure/Scheme teaching hints (reader-level)
- **2026-07-23** — Validation pass, round 2: a remotely-triggerable server crash + 3 more
- **2026-07-23** — Adversarial validation pass over the day's work: 7 real fixes
- **2026-07-23** — MCP streaming/progress tier
- **2026-07-23** — LLM-native MCP tools: explain-error + find-pattern
- **2026-07-23** — Finer type/arity finding spans (LSP/`nest check`)
- **2026-07-23** — Symlink-escape-proof MCP write sandbox (`canonicalize`)
- **2026-07-23** — `nest format --changed`
- **2026-07-23** — "Private should be private": module privacy enforced (ADR-146)
- **2026-07-24** — Validation pass, round 3: nested-let hint gap + client-side net leaks
- **2026-07-24** — Reactor reap hardening: TLS handshake timeout + opt-in idle timeout
- **2026-07-24** — First-class set kernel (`#{…}`, ADR-060)
- **2026-07-24** — WASM interop slice 2: bytes marshalling (`list<u8>` ↔ `bytes`)
- **2026-07-24** — LSP tier-3: incremental document sync
- **2026-07-24** — Telemetry metric aggregators + sampling (Elixir Telemetry.Metrics, in Brood)
- **2026-07-24** — LLM-native / MCP polish: watch-runtime trace tool + cookbook entries
- **2026-07-24** — Finish-the-partials: reader hints (`#_`/`#"…"`/`\c`) + telemetry histogram + node-liveness stream
- **2026-07-24** — Package manager v2: tarball deps + a git-backed registry (ADR-147)
- **2026-07-24** — File-organization pass: split the giants, no behavior change
- **2026-07-24** — Structural cleanup Tier 3 (quick wins) + a broken-build fix
- **2026-07-24** — `:format-plugins` now resolves any dep kind, not just `:path`
- **2026-07-24** — Structural cleanup Tier 2 (dedup)
- **2026-07-24** — Structural cleanup Tier 1 item 4: PRIMITIVE_DOCS drift guard
- **2026-07-24** — `nest test` selection: `mix test` parity
- **2026-07-24** — review pass on `nest test` selection: four defects fixed
- **2026-07-24** — Structural cleanup Tier 1 item 2 (partial): scheduler guards split
- **2026-07-24** — `nest test --cover`: function coverage with zero kernel support (ADR-148)
- **2026-07-24** — Structural cleanup Tier 1 item 1 (partial): extract jit_lower/i64.rs
- **2026-07-24** — hardening pass over the whole `nest` surface
- **2026-07-24** — Tier 1 item 2 continued: extract scheduler/lifecycle.rs
- **2026-07-24** — Tier 1 item 2 complete: extract scheduler/pool.rs
- **2026-07-24** — Tier 1 item 1 cont.: start jit_lower_arm_inner decomposition (prepass)
- **2026-07-24** — adversarial pass over `nest`: five real bugs, two of them serious
- **2026-07-24** — Tier 1 item 1 cont.: Op → module scope + extract jit_lower/emit.rs
- **2026-07-24** — Tier 1 item 1 cont.: extract scalar slot helpers (Frame context)
- **2026-07-24** — Tier 1 item 1 cont.: extract slot-kind tracking helpers
- **2026-07-25** — jit_lower decomposition: roadmap the remainder + a heavier test pass
- **2026-07-24** — `nest completions`: project-aware TAB completion
- **2026-07-25** — a warning-free test run, and the flaky test I introduced
- **2026-07-25** — `nest new` produced projects that failed their own toolchain
- **2026-07-25** — sweep of the remaining `nest` commands
- **2026-07-25** — completion follow-ups: two wrong-value bugs, and real latency numbers
- **2026-07-25** — a missing-file inconsistency, and the suite's one un-retried flake
- **2026-07-25** — two more leaked-internals fixes, and the last untested commands
- **2026-07-25** — CLAUDE.md drift audit
- **2026-07-25** — concurrency probe: manifest edits are not safe, and saying so honestly
- **2026-07-25** — Tier 4 io.rs split + jit_lower Batch 5 / Funcs / big helpers
- **2026-07-25** — fixed the manifest race (`%file-swap`)
- **2026-07-25** — jit_lower emit-loop decomposition: the per-`Inst` arm bodies (COMPLETE)
- **2026-07-25** — types: sound parameter inference from unconditional demands
- **2026-07-25** — framed reads: the input-side twin of iolists (tcp-read-until / -n)
- **2026-07-25** — `nest test` output: dots by default, an informative coloured trace, and `:skip`
- **2026-07-25** — making a `nest test` failure readable
- **2026-07-25** — clearing the known-issues list: three fixed, one reframed, one honestly deferred
- **2026-07-25** — line coverage, third attempt: the denominator was the whole problem
- **2026-07-25** — KI-10 (the `receive` 13-arm cliff) no longer reproduces
- **2026-07-25** — the sibling projects: two fully broken, both fixed; one left to decide
- **2026-07-25** — external conformance corpora, suite 1: `parse-number-fxx`
- **2026-07-25** — conformance corpora, suite 2: `dectest` finds two real decimal bugs
- **2026-07-25** — conformance corpora, suite 3: JSONTestSuite finds an RFC bug and KI-11
- **2026-07-25** — syntax finalisation: seven places the surface reinterpreted instead of rejecting
- **2026-07-25** — conformance corpora, suite 4: UCD, and two new Unicode primitives
- **2026-07-25** — conformance corpora, suite 5: csv-spectrum, and three suites ruled out
- **2026-07-26** — KI-11 fixed, and three more corpora (one found a `pow` bug)
- **2026-07-26** — `sig` adoption (the pilot that broke four things), and the alias trims
- **2026-07-26** — KI-12: the prelude froze a RUNTIME handle as PRELUDE (and `:conformance` now buys budget)
- **2026-07-26** — the syntax finalization, from downstream: three brood defects it exposed
- **2026-07-26** — ergonomics & conciseness pass (ADR-154): add the sugar, cut the surface
- **2026-07-26** — conformance corpora, suite 13: the Gabriel benchmarks, and a hole in the engine gate
- **2026-07-26** — the ADR-154 rename, from downstream: what a mechanical rename gets wrong
- **2026-07-26** — the message rows: `receive` clause bodies move into the calling function (ADR-155)
- **2026-07-26** — syntax review, part 2: the collection protocol, and two patterns that lied (ADR-156)
- **2026-07-26** — `:else` cost 12×, and the fix is a constant-test fold (ADR-157)
- **2026-07-26** — the hint table was lying in five places
- **2026-07-26** — the syntax review's remainder: protocols, graphemes, patterns, transducers (ADR-158…163)
- **2026-07-27** — documentation run: `ability` reaches the docs, and validation found four real bugs
- **2026-07-27** — KI-14 root-caused and fixed: `make test` goes green
- **2026-07-27** — published benchmark run: KI-14's stack guard costs a call
- **2026-07-27** — reader reservations (ADR-169): the last pre-freeze language decision
- **2026-07-27** — type-checker gate cleanup (93 → 8 gating) + ADR-170 freeze list
- **2026-07-28** — tree-walker use-after-GC on `(runtime-collect)` in an `&optional` default
- **2026-07-28** — the GC's forwarding tables were hash maps; `sort` −17.6%
- **2026-07-28** — REPL completion: list the candidates when Tab can't extend
- **2026-07-28** — REPL: bounded printing, result history, rc file, auto-indent + M-q
- **2026-07-28** — per-process compiled code is the per-process memory cost
- **2026-07-29** — ADR-175 Phases A+B land: shared compiled code, spawn-live −37%
- **2026-07-29** — `std/` adopts abilities across the tree (ADR-177)
- **2026-07-30** — sealed-match exhaustiveness (ADR-187 part 2)
- **2026-07-30** — occurrence typing: inferred params check callers (ADR-190)
- **2026-07-31** — the overnight soak, and why nine hours does not fit
- **2026-07-31** — soak result: 12.7M iterations clean, and an 8× throughput decay a restart cures
- **2026-07-31** — the CI type-checker gate reaches zero: 60 warnings fixed or justified
- **2026-08-01** — std/ scale sweep: `write-lines` was O(total²), and so was `nest doc`
- **2026-08-01** — KI-24: `eval` lost forward references (a regression in the eval-on-the-VM change)
- **2026-08-02** — thread 6: both cheap mitigations ruled out at code level, with a fresh baseline
- **2026-08-02** — scale sweep: `template/render` was a real quadratic (318 ms → 24 ms)
- **2026-08-02** — reverse string search was quadratic on an editor hot path (540 ms → 1 ms)
- **2026-08-02** — `strip-ansi` was two stacked quadratics (1583 ms → 109 ms)
- **2026-08-02** — `stream-lines` was quadratic inside a chunk (303 ms → 39 ms), and the prediction held
- **2026-08-02** — Namespacing hardening (audit follow-up)
- **2026-08-02** — correcting myself: `format-source` WAS superlinear (3.6 s → 2.0 s)
- **2026-08-02** — the last quadratic row: a cached char count, and `expect_string`'s hidden copy
- **2026-08-02** — every string builtin cost O(argument length), whatever work it did
- **2026-08-02** — correcting the claims the measurements contradicted
- **2026-08-02** — thread 2 profiled: the 27 µs is spawn PLACEMENT, not per-message cost
- **2026-08-02** — option (b): wake an idle peer to steal a fresh child, with first refusal
- **2026-08-02** — recovering the `supervisor` 11%: tell the two spawner shapes apart by history
- **2026-08-02** — published the cross-language run, and the regression that wasn't
- **2026-08-03** — soak on the scheduler change: 3.18M iterations, zero violations
- **2026-08-03** — verification pass on the reformatted tree (and a full disk)
- **2026-08-03** — thread 6 fixed: a shared closure crosses a serialised send by handle
- **2026-08-03** — thread 6 validated, and where its win does *not* show
- **2026-08-03** — thread 6b closed by thread 6, not deferred
- **2026-08-03** — the per-process floor, attributed (it was "roughly half unattributed")
- **2026-08-04** — three loose ends from ADR-210, and why the flake fix is not a retry
- **2026-08-04** — resolver: full multi-requirer derivations + pre-release ordering (ADR-209)
- **2026-08-05** — `spawn-live` again: the lever was `fold` over a vector, and my §1 premise was wrong
- **2026-08-05** — privacy moves off the name onto the def form: `defn-`/`def-` (ADR-146 step 2)
- **2026-08-06** — the receive matcher never reaches the native fast frame
- **2026-08-06** — release 0.3.0, and a `CHANGELOG.md`
- **2026-08-06** — semver ranges over `:git` tags: the resolver's last deferred item
- **2026-08-06** — bug hunt: a version range from another ecosystem resolved wide
- **2026-08-06** — what LFE has to teach us: a guard-purity lint + two doc corrections
- **2026-08-06** — Stage 6: a userland `code_change` for `gen` servers
- **2026-08-06** — REPL package-rooting: the interactive `%in-ns` + the checker to match
- **2026-08-06** — Module-load scaling: `*features*` was O(n²); where the other two walls are
- **2026-08-06** — the JIT re-tiered every arm on every `def` (ADR-217)
- **2026-08-06** — source positions: an allocation bug, a GC re-key, and what's actually left
- **2026-08-06** — what it would take to start a 10×-moneyclub project: measured against Elixir
- **2026-08-06** — the startup image ships (ADR-218): 30.6 s → 8.1 s on a 16 300-file project
- **2026-08-06** — image follow-up: a lost sig, my own quadratic, and 4 s of pointless compaction
- **2026-08-06** — the image goes lazy: 16 300 modules start in 1.3 s and 219 MB
- **2026-08-07** — `nest run` on 16 300 files: 127 s → 1.2 s
- **2026-08-07** — KI-33: fully consuming a stream leaked its producer process
- **2026-08-07** — image audit: seven missing registries, and a cache that never pruned
- **2026-08-07** — the startup image was never read from, and nothing failed
- **2026-08-07** — `tool/sexp`'s forward window scan goes native (`scan-form-end`), the last interpreted loop in a keystroke motion
- **2026-08-07** — the image build wipes a pre-build runtime rebinding (a wipe, not a leak) — contract, no fix
- **2026-08-07** — dependencies get imaged too, once their files are in the staleness key
- **2026-08-07** — a builtin and a byte literal can be imaged; a std module's cache table is not imaged at all
- **2026-08-07** — `nest run`'s cold pre-flight was quadratic: 26.5 GB → ~2 GB
- **2026-08-07** — KI-37: an imaged start never followed a module's require edges
- **2026-08-07** — `nest run`'s cold pre-flight checks the entry closure, not everything loaded
- **2026-08-07** — three gaps hatch found: table globals vs the image, unbounded framed reads, `nest format`'s scope
- **2026-08-08** — an optional compression level for the zlib encoders
- **2026-08-08** — brotli compression (`Content-Encoding: br`)
- **2026-08-11** — standard-library module names are reserved package names (ADR-220)
- **2026-08-11** — the backend seam: a `JitBackend` contract, and the decisions hoisted above it
- **2026-08-12** — the forward-ref pre-scan was not module-boundary-aware
- **2026-08-12** — multiple modules per file: the region model (ADR-223 Phase 1)
- **2026-08-13** — ADR-223 Phase 2 (MVP): cross-file require-by-name for a co-located module
- **2026-08-13** — closing out: the whole-tree format, and KI-39's local avenue exhausted
- **2026-08-13** — `nest check` (and `brood`) no longer SIGABRT on a broken pipe
- **2026-08-13** — the VM's call path was contending on one cache line (ADR-224), and the gates that should have caught it
- **2026-08-13** — `reduce-while`: the early-terminating fold (roadmap: Elixir-loved ergonomics)
- **2026-08-13** — require-by-name for a co-located module in a nameless project / bare run (ADR-223 Phase 2b)
- **2026-08-13** — Function-head guards: `:when` on defn/fn clause heads (ADR-226)
- **2026-08-13** — `tap` / `then`: the single-function pipe helpers (Elixir Kernel parity)
- **2026-08-13** — Stdlib namespacing, stage 1: the `enum` sequence-helper module (ADR-227)
- **2026-08-14** — Stdlib namespacing, stage 2: the `map` transformation-helper module (ADR-227)
- **2026-08-14** — Stdlib namespacing, stage 3: the `math` library module (ADR-227)
- **2026-08-14** — Auto-derived imports go live + stdlib namespacing stage 4: `json` (ADR-227 follow-up)
- **2026-08-14** — The computed-head call pays no allocation: the arm handle is memoized (ADR-228)
- **2026-08-14** — Remove the user-facing `require` form; loading is inference + an internal `require-one`
- **2026-08-17** — The stale-bare-name sweep: a curated sig masking the unbound lint, two dead benchmark rows, and one GC walk
- **2026-08-17** — `nest release` bundle rooting: dev/release parity for package-rooted deps (ADR-070)
- **2026-08-17** — Close the last two open issues: the `sqrt` call-site inline (KI-44) and the stale `examples/editor` (KI-45)
- **2026-08-18** — KI-39 was never a flake: a coloured log, an uncovered TIMEOUT, and a keypress that loaded 2967 lines
- **2026-08-18** — Stdlib namespacing, stage 5: the `string` library module (ADR-230)
- **2026-08-18** — Stdlib namespacing, stage 6: the `file` library module (ADR-231)
- **2026-08-19** — Bump to 0.4.0: the stdlib-namespacing renames are a compatibility boundary
- **2026-08-19** — The dependency resolver is now brood-version aware (ADR-209)
- **2026-08-19** — Release bundles: root a dependency module only when its name collides
- **2026-08-19** — KI-36 reproduced and fixed: the deadline analysis was aimed at the wrong branch
- **2026-08-19** — Stdlib namespacing, stage 7: flat names for `proc/*` and `net/*` (ADR-233)
- **2026-08-19** — Stdlib placement review: path/file/hash/crypto homes + enum→seq (ADR-234)
- **2026-08-19** — `(:use …)` clashes resolve lazily; the maintained overlap list is gone (ADR-235)
- **2026-08-19** — Stdlib prefix cleanup, exemplar: `queue`/`pq` (ADR-236)
- **2026-08-19** — Prelude split into std/prelude/*.blsp (organizational)
- **2026-08-19** — Prefix rollout, long tail: io/task/reload/protocol/gen/hash/format/package/telemetry/explain (ADR-236)
- **2026-08-19** — Forced through the collision keeps: stats, fuzzy, tcp, sse (ADR-236)
- **2026-08-19** — Going-live namespace policy recorded (ADR-237)
- **2026-08-19** — Release 0.5.0: the stdlib-naming compatibility boundary
- **2026-08-19** — Green the tree after the ADR-236 sweep: fixture damage, a prelude-split guard, a pq bench
- **2026-08-20** — A direct git/path pin overrides a transitive registry dep (ADR-238)
- **2026-08-20** — The rename-sweep gap, closed: a gate for `stress/` + `scripts/fuzz/stress/`
- **2026-08-20** — KI-47's memory question, answered: legitimate growth, and the mechanism was wrong
- **2026-08-20** — The source-position tables are not the memory target: 7.1%, not 18% (a negative result)
- **2026-08-20** — One conversion-naming convention: arrow `->` everywhere (ADR-239)
- **2026-08-20** — Kernel primitives stay flat (dash); a `/` is module-member syntax only
- **2026-08-20** — Refreshing the perf standing: the menu was being ordered off a superseded table
- **2026-08-20** — The "no default features" CI gate has never worked (and my own break proved it)
- **2026-08-24** — a primitive's name gets one definition site; CST-backed `nest rename` (ADR-240)
- **2026-08-24** — a library name may shadow core only when used qualified (ADR-241)
- **2026-08-24** — the bare core: 613 published names down to 337 (ADR-242)
- **2026-08-24** — the namespace waves: 337 bare core names down to 291
- **2026-08-25** — `brood --check` resolved `(:use M)` against the namespace, not the module
- **2026-08-25** — KI-55: a shipped closure now brings its modules with it
- **2026-08-25** — ADR-243: a framework's client API is a module, not ten bare names
- **2026-08-25** — ADR-244: a late reply now dies at the door, not in the mailbox
- **2026-08-25** — KI-56: bounding the L1 copy, and why counting nodes was not a bound
- **2026-08-25** — the overflow check that overflowed, and 17 guards CI never ran
- **2026-08-25** — KI-56's second site: the fix that turned out not to be a trade-off
- **2026-08-25** — KI-57: the suite was 1061/1061 green with a use-after-GC in it
- **2026-08-25** — the first cross-language run on 0.11.0, and the inline a rename had retired
- **2026-08-25** — KI-59: the CI-friendly run mode reported failure for programs that worked
- **2026-08-25** — the gate KI-58 prompted found a second dead inline on its first run
- **2026-08-25** — the stdlib had lost stderr, and only a checker test noticed
- **2026-08-25** — the same one-line fix, arrived at twice
- **2026-08-25** — the startup image did not work on the build that ships
- **2026-08-25** — the benchmark "regressions" were mostly measurement, and one of them was real
- **2026-08-25** — correcting KI-63, and the measurement method that manufactured a threshold
- **2026-08-25** — KI-63 retracted: three methods, three confident numbers, no effect
- **2026-08-25** — the stdimage boot-install premise, re-measured rather than inherited
- **2026-08-25** — why every probe said the image was fine while the suite said 150 failures
- **2026-08-26** — KI-61 fixed: the prelude autoloads instead of force-loading; boot 22.8 -> 11.6 ms (ADR-246/247)
- **2026-08-26** — KI-64 fixed: a JIT block-argument spill was landing on the deopt journal (ADR-248)
- **2026-08-26** — the codecs: `json` parse 1.8x (row -20.8%) and `base64` decode 1.8x (row -9.5%) (ADR-249)
- **2026-08-26** — every package's `:brood` floor was a lie; the ecosystem release train that fixed it
- **2026-08-27** — migrating the ecosystem across the waves; two outages, both from verifying the wrong artifact (KI-66/67)
- **2026-08-27** — stdlib cleanup: `name` folds into `->string` (ADR-258); the seq orphans go home; `last-index-of` moves to `string/`
- **2026-08-28** — the capture hazard behind that rename: prelude templates, and finishing the `/name` root escape (KI-73)
- **2026-08-27** — the type system, audited then rebuilt: `sig` fails closed and the definition owns the arity (ADR-259), the walk's totality is gated and found the quasiquote gap (ADR-260), a parameter's type is its domain (ADR-261), a union keeps its terms (ADR-262), `(not T)` (ADR-263)
- **2026-08-28** — a record is closed, and openness is the type of the keys it doesn't declare (ADR-264) — which is what makes ADR-262's tagged union usable rather than merely representable
- **2026-08-29** — arrow decomposition (ADR-292)
- **2026-08-29** — `BROOD_MONO` had never been run: Tier 1 was miscompiling, and now proves the identity rather than the impl (ADR-294)
- **2026-08-29** — ability-op runtime contracts (ADR-293), and the discovery that `BROOD_CONTRACTS=1` had been unusable on every cold boot cache — three defects, no end-to-end test (KI-81): an intersection of arrows satisfies what no single arm does, checked against a brute-force model of what an arrow denotes rather than against more property laws
- **2026-08-29** — KI-87: the inference cycle guard released the symbol it refused (`bool::then_some` builds its argument eagerly, so a refused `InferGuard` was built, dropped, and un-marked the in-flight inference) — `nest run` at 54 GB, three 19 GB test processes; one-line fix, sabotage-verified guards, `ulimit -v` in front of every inference test run
- **2026-08-30** — strict over std 336 → 0 and a CI gate for it: ~350 sigs declared by reading bodies, every nil source made honest (one real bug), and FOURTEEN checker gaps closed generally on the way (extremum/get/nth defaults, short-circuit-exact `or`, branch narrowing in inferred returns, record names carrying field types, optional defaults, destructuring, dead branches, exclusion-known negations, fold fixpoint, prelude sigs surviving the freeze, sigs inside `check-allow`)
- **2026-08-30** — type-guard signatures (ADR-301): `(sig datetime? (any -> (is datetime)))` narrows like a built-in predicate, bare-local or path, cross-module; the prelude's six record predicates declared
- **2026-08-30** — mailbox bounds (ADR-308): `(proc/flag :max-mailbox n)` — senders check at enqueue but are never blocked and drop nothing; the flooded process raises catchable E0046 at its next safepoint or receive (the `:max-heap` protocol on the queue axis)
- **2026-08-30** — `try … finally` (ADR-306), a prelude macro clause over two `%try`s; and `throw` of a caught error map rebuilds the error, so a rethrow (and everything escaping a `finally`) renders as the original, not as a map dump
- **2026-08-30** — crash reports by default (ADR-305): `proc/system-monitor` becomes one subscription per pid with an `:exit-abnormal` selector; `std/proc/crash-report.blsp` prints each crash site once with the trace; armed by `brood file`/`nest run`/bundle/REPL, never `nest test`; the kernel's `process N died` one-liner yields to it
- **2026-08-30** — Lisp survey: Brood vs Clojure/CL/Racket and vs OTP; two backlogs recorded in ROADMAP ("Lisp survey + OTP-gap backlog") — seven OTP-gap items (crash reports by default, `defapp`, `finally`, `defstatem`, registry/`pg`, mailbox bounds, soak) and ten Lisp borrowings (regex captures, `iterate` as a seqview, sorted map/set, `reduced`, macro grammars, `next-impl`, `for :into`, small helpers, contract blame); the `terminate/2`-on-kill item reassessed as by-design
- **2026-08-31** — `gui/font`'s one-arg form never worked (&optional nil-padding)
- **2026-08-31** — `scan-form-start` tracks bracket depth, not column 0
- **2026-08-31** — the block cursor gets a rim
- **2026-08-31** — the stability/perf audit: four silent bugs fixed, the rest filed
- **2026-08-31** — the attach seed could clobber a first keystroke (collab)
- **2026-08-31** — `spawn-monitor`, and the two gates that let a release ship unbuildable
- **2026-08-31** — a bare `(fn)` panicked the recursion analyzer
- **2026-08-31** — the checker learns the shape of the migration's bugs
- **2026-08-31** — inline pattern-clause callbacks stop reading as `any`
- **2026-08-31** — ADR-310: a known failure is a value, not a raise
- **2026-09-01** — the benchmark refresh found a regression the whole gate stack was blind to
- **2026-09-01** — a failure is truthy: the migration that cost nothing was the tell
- **2026-09-02** — the type said `any` because the program was wrong
- **2026-09-02** — a CI flake that was a real bug: `tcp/set-binary` could not make a server binary
- **2026-09-03** — (types) the standard library was telling the checker to forget
- **2026-09-03** — (correction) there was no flake; I read a cancelled run's log
- **2026-09-03** — (stability) a watchdog for the process that never ran, and a rule for the env var that leaked twice
- **2026-09-03** — (runtime) `read-line` parks a process, not a worker: ADR-059 Phase 2, and KI-97 closes
- **2026-09-03** — (CI) the strict gate was red all day, and the downstream smoke told two other stories
- **2026-09-03** — (stability) the non-reproducible entries, one by one: two mechanisms were wrong, one was three bugs, one stays dormant
- **2026-09-04** — the tree-walker→VM router is default-on (ADR-318); KI-88 archived as dormant
- **2026-09-05** — KI-109 measured: where the 3% lives, three levers priced, two leads
- **2026-09-06** — the two loose ends: a deprecation the editor could not show, and a scaffold that warned on its first command
- **2026-09-07** — heap.rs split, second move: the env chain and the global table
- **2026-09-07** — KI-114: a float-profiled arm applied to an int published a float
- **2026-09-08** — KI-117: a JIT'd error has no `:trace`, found as a one-in-N flake
- **2026-09-09** — two sessions split `heap.rs` in parallel; reconciling it, and `RuntimeCode` moves out
- **2026-09-09** — an idle runtime burned 6-8% of a core: every parked worker woke 100x/s forever
- **2026-09-09** — a gate for ADR-323's third spelling; the `nest` arms item was already done
- **2026-09-09** — KI-121 fixed without waiting for it to recur: the test, not the reporter, was racy
- **2026-09-09** — queue items 2/3/4 closed by verification; a doc slice, and why its sabotage lied
- **2026-09-09** — the wasm cooperative scheduler was compiled on every CI run and executed on none
- **2026-09-09** — the bare namespace gets a gate: 264 names recorded, a new one fails by name
- **2026-09-09** — KI-122: the KI-120 tripwire was crying wolf on bedit, on a false claim
- **2026-09-12** — `filter` joins its complement in `seq/`; `remove` becomes `reject` (ADR-330), and docstring `[[links]]` finally render (ADR-331)
- **2026-09-12** — pre-compilation, counted: bytecode is 2.5 ms of `json`, Cranelift is 60–80 ms, and both persistence ideas are dead (compute-frontier §7.11)
- **2026-09-12** — the tier threshold is a call threshold and it is 128 (ADR-333): boot stopped queueing 139 compiles ahead of the hot arm — `spawn` −31%, `fib` −18%, `bintree` −14%
- **2026-09-12** — the refused arms are the hot core (108k activations on json, dispatch 43% of its main thread); leaf admission built and not landed; the lever is the native→native call (compute-frontier §7.12)
- **2026-09-12** — KI-133: a preempted native loop resumed on the interpreter via its callee's frame — 5M-call loop 3.86 → 2.53 G instructions, the leaf-spliced one −72%
- **2026-09-12** — the inline xcall blob was refused at native depth 0 (the frame every main loop lives in); allowed, and the per-call stack re-stamp dropped — 234 instructions per native→native call, from 640
- **2026-09-12** — every native arm fetched its roots base through an FFI at entry and after each call; now one load — 218 instructions per native→native call
- **2026-09-12** — the GUI retains its frame and repaints by cell row (ADR-332): a keystroke paints 0.3 ms instead of 4–13; whole-pixel ppem, subpixel text at 1× (`gui-text-aa!`), snapped hairlines, `gui-line-height!`
- **2026-09-12** — `0xFF` reads: radix literals, the second ADR-169 reservation to pay out (ADR-334)
- **2026-09-12** — a qualified reference loads its module on first use (ADR-335): `nest complete` 72 → 20 ms, five modules instead of 62
- **2026-09-12** — the lazy-load wave's two artifact divergences: `REGISTRIES` closed (`bd88a386`), `FACTS`/`GLOBALS` shown to be the lazy-load win and normalised in the gate
- **2026-09-12** — KI-131: lazy loading met `%isolate`; the runner declares its closure with a new `(:load …)` header clause
- **2026-09-13** — the VM→native direct call lands as the frame path minus the round trip (`mandelbrot` −12%, `supervisor` −5.4%); on the way in: the fast-link probe handed back native flat cells as Brood links (the §7.12 "runaway"), and a nested tail chain put 19 820 dirty parks on `supervisor`
- **2026-09-13** — the timer thread is woken only for a new earliest deadline: a parked `(receive … (after ms …))` no longer costs a futex wake per park (2.5 → 2.0 µs on the timed round trip)
- **2026-09-13** — KI-134 FIXED (ADR-339), two mechanisms: the isolate rollback (journalled loads, replayed atomically; `%isolate-discard-loads` for the image builder) and — traced, not the rollback — the image branch binding a module before its impls, reached through a lazy global hit (publication order fixed). The source-path residue is KI-135
- **2026-09-14** — `nest check` is order-independent (KI-137 FIXED as a gate): every module the listed files require or name in a body is loaded, sorted, then materialised to a fixpoint, BEFORE the first check (`project-preload!`, `%check-materialise-referenced!`); a verdict is a function of the list. Verified with the `max`/`min` declarations removed — four list orders that split 0/1 now agree — and guarded by `tests/check_preload_test.blsp` (two fixture modules record at load whether the other is provided; listed in reverse, the sorted order still shows; sabotage-verified). A file's own module is not loaded unless its body names it, so checking a test file still runs none of its top level
- **2026-09-13** — the afternoon's reds, cleaned: `buffer-registry` replied to a caller BEFORE notifying the watchers, so a caller that was also a watcher could `drain` a notice that had not arrived (the test's "round-trips are barriers" premise; now notify, then reply), and its kill-then-reshare test raced `exit`'s next-tick delivery (it now waits for the death, bounded — the registry's `[:down]` may still be queued, which is the case under test); the seven `editor/configs` / `editor/lexer` span functions carry executed examples (audit ratchet back at 1138); `editor/lexer` `(:load editor/highlight)`s — from source every `:syntax/*` face resolved to nil (`configs_test` 2/10) and only the image's over-attributed `*faces*` replay made it pass, filed as KI-136. The `math/clamp` strict red seen twice (merged tree, and a clean origin build) then not in seven runs turned out to depend on whether `datetime` was LOADED when `math.blsp` was checked (`%max`'s number-or-comparable-record contract; the record half is inhabited only after a module registers comparable records) — a verdict that varies with `nest check`'s parallel load order, filed as KI-137; `math/max` and `math/min` declare `(& ?A -> ?A)`, sound once the checker lets a module's own qualified definition read its by-name rule and a type variable absorb an untyped argument (881552a6, 6367ac6e)
- **2026-09-13** — the checker's 6.7× slowdown (ADR-340/341) attributed and mostly recovered: `reflect/check-file` over all of `std/` went 15.6 s → 104.6 s at `e64b65f8`, and `std_check_test` sat at 105 s against the 120 s per-unit cap. Not the fixpoints' arithmetic — a `perf` profile read 70% in `Vec<Ty>::clone`, `RawTable<(Symbol, Sig)>::clone`, `Ty::drop` and the allocator: every `Ctx::clone` (each `bind`/`narrow`/branch, thousands per walk) deep-copied the ~20 FILE-level maps, and the two nested fixpoints turned one walk of the file into up to a few dozen. `Ctx` is now a per-scope half plus an `Arc<FileFacts>` shared by reference (`Arc::make_mut` for the between-pass mutators — value semantics unchanged): 104.6 → 31.4 s. The live set is walked once per file instead of once per joint round, and a joint round whose returns did not move reuses its derivation instead of re-walking the file to reproduce it: → 28.2 s. `std_check_test` is one unit per std file (parallel, own cap, fails by file name): 105 → 18.5 s wall. Checker output identical: `nest check` std+tests+examples and strict std at zero both before and after
- **2026-09-13** — the pre-push hook grows the fast half of CI (`make prepush`): the `BROOD_*` flag catalogue as a grep, and with a `.blsp` involved the tests naming the changed modules, the surface audit and the executed doc examples — the three reds that landed on `main` this afternoon (`BROOD_GUI_BLIT` uncatalogued, nine public functions without a `form → result` example, `sig_adoption_test` reading ADR-341's old tuple spelling) each fail it in seconds; all three fixed, sabotage-verified both ways
- **2026-09-13** — KI-135 FIXED (ADR-344): a module publishes whole — every load stages its defines and registry OPERATIONS in a per-load frame the loader reads before the table, and installs them under one write of the globals table when it completes (discarded when it throws). The whole-map `%swap-registry!` write-back cannot be staged (an outer frame's copy published over a nested load's additions and cost the image builder 10 of 35 require-edge records); it writes live unless the registry was born in the same load. Guard: a 300 ms-wide fixture window, 0 sightings vs 58 bypassed
- **2026-09-12** — memoised view fragments (ADR-336): `ui-memo`, the frame carries its cache back; `=` is O(1) on the same cell, `append` shares its last list; `BROOD_UI_TRACE`; KI-132 filed
- **2026-09-12** — text contrast is a setting (ADR-337): `gui/text-contrast` lifts light-on-dark stems under the linear-light blend; bedit ships 1.4
- **2026-09-12** — `editor/shell`: shell-script highlighting, and a script typed by its `#!` line (`register-interpreter-type`, Emacs `interpreter-mode-alist`)
- **2026-09-12** — `\b` / `\B` in the regex engine: the Pike VM answers them, and a boundary pattern's `match?`/`matches?` route there too
- **2026-09-13** — Caller-derived parameter types for EVERY single-arm function a file defines (ADR-341, second cut): the derived type is a fact about the file's calls, not about privacy — a body warning says "every call in this file would fail here", the sharpened return is read by this file's callers only. Two general rules it needed: `check_let`'s per-binding scope is one function (`let_bind_scope`) both walkers call, so an `and` temporary's guard narrows at a call site; a falsy `or` refutes every biconditional disjunct in the else branch (`or_disjunct_guards`), each on its own variable
- **2026-09-14** — two types:: reds behind `(sig max (& ?A -> ?A))` (0fcbdee5), attributed and fixed: a type variable unified against an argument the checker cannot type now absorbs `any` (`(math/min 3 x)` read exactly `3`), and the curated `math/min`/`math/max` entries are gone — the declaration is the contract, and beside it they only tripped the widening gate
- **2026-09-14** — Recursive types (ADR-349): `(rec X …)` in the lattice — a μ binder and a self-reference, every relation unrolls it coinductively, the inference fixpoints fold an ascent that nests itself into one and confirm the fold on the next round; a JSON-shaped decoder reads `(rec X 1 | nil | vector<X>)` where the depth cut read `vector<… | vector<any>>`
- **2026-09-15** — `:pure` and `:total` on a `sig` (ADR-351): `(sig f (int -> int) :pure :total)`, or `(sig f :total)` alone, registered beside the type. `:pure` walks the body for an effectful head through the functions it calls (a deny-list); `:total` asks every self-call for a structural decrease read in its branch scope (a shorter non-empty list, a smaller bounded-below int, a larger int under a literal or a count bound) and the walk reports a `match` failure it cannot prove unreachable. `ui-memo`'s thunk is checked with no declaration — and found `tests/ui_test.blsp`'s deliberate one. `path/join` and the regex DFA loops carry the first declarations; a count relation between two PARAMETERS is now derived from the callers (ADR-350), which retired `std/regex`'s last two `check-allow :type-mismatch`; a `& rest` binder is `nil | list<rest>`
- **2026-09-14** — Lengths and indices (ADR-350): an interval on `int` and a length on every countable, hulled on union, met on intersection, widened to infinity in every fixpoint; `count` reads it, the builders move it, `empty?`/a comparison/`(= (nth a k) lit)` narrow it — `(nth words 1)` under `(>= n 4)` is a string, and a `[:ok x] | [:error msg]` dispatch types the whole value. `(list E)` is now `nil | list<E>`. On the way: a sealed op's domain only on the op itself (`tempo/->iso`), a recursive specialization typing its self-calls in their `if` branch (`path/join`), the byte encoders' octet contract in their sigs. std 0/0, tests plain 0
- **2026-09-14** — A list has a positional shape (ADR-348): `(list a b)`, a quoted list, `cons`/`rest` and a `& rest` binder carry `(list T U)`, read by `first`/`nth`/`count`/destructuring/the contract — the `pair | map` at `(first (list m …))` is gone; over the node cap a shape degrades to its element union, not bare tags
- **2026-09-13** — A module's own qualified definition of a name the by-name rules describe IS that function: `(math/max lo (math/min hi x))` inside `std/math.blsp` reads the extremum rule (its operands' union) ahead of `max`'s inferred return — which was the registry-derived `ordered` cover, so `clamp` was strict-clean checked alone and red with the project loaded (the pre-push hook's `math/clamp`)
- **2026-09-13** — A handover is a site (ADR-341, third cut): a candidate handed to `map`/`fold`/a callee with an arrow derives its parameters from what the callee promises to call it with, through the one `callback_seed` the walk seeds a `fn` literal from; only a promise-less use (`apply`, a value in a map) still escapes. And an arrow in HEAD position describes the call (ADR-347): `((cur 1) "x")` types as the arrow's result, exact arity, arguments checked by the one per-argument rule
- **2026-09-13** — Caller-derived parameter types for private functions (ADR-341): a `defn-`'s parameters are the union of what its file's call sites pass, a least fixpoint jointly with the private returns; `std/json.blsp` is strict-zero with no signature on its ten-level parser chain; a call with an uninhabited argument is ⊥; tuples merge by position; `Ty::widened_below` for the round a recursive value shape would nest forever
- **2026-09-13** — Declare at the leaf, derive from the call (ADR-340): a self-recursive function is specialized at its call by a joint fixpoint (`(sum-to 10 0)` is `int`, not `any`); the loaded-closure "Tier 1" that lost nested demands cross-module is gone; the checker materialises what a loaded body names so `text/char->line`'s leaf sig reaches `buffer-current-line`; a `let`-bound lambda checks its calls; a private constant has its value; `nil | list<3>` ∪ `list<int>` is one term; a dynamic union is read term by term
- **2026-09-13** — `:on-move` is a layer facet (ADR-338): a follower runs only when point or the text moved (`buffer-moved?`), never on every event like a `:post-key` guard; `string/width->index`, the inverse of `display-width`, for a click on a wide glyph
- **2026-09-13** — the checker types a `def-` literal like a `def` one: Gap A reads `top_level_defs`, so a private `(def- k 10)` is an `int`, not `dynamic()` — bedit's strict count 13 → 0
- **2026-09-13** — `--version` says `-dirty`: a binary whose `crates/`/`std/` differed from its commit is no longer indistinguishable from a clean build of the same sha; `make doctor` names it; build.rs re-runs from a worktree too
- **2026-09-13** — tabs are a column-dependent cluster (ADR-342): `display-width` / `width->index` take `start-col` + `tab-width`, `string/expand-tabs` is the third leg, the GUI paints a raw tab to the screen stop; the scroll blit (ADR-343): a dirty strip that is a translation of old canvas rows is copied, not drawn — a 1080p scroll paints in 2.3 ms, not 10; `ui-coalesce-motion` collapses a `:move` flood like a `:drag` one; `:close-is-input?` lets an app ask before the X button quits; `buffer-file-changed?` — a buffer stamps its file's mtime at read/save
- **2026-09-13** — `editor/buffer-registry` (ADR-345): a named directory of buffer processes — share-once, enumeration, membership notifications — the seam a second frame (a process with its own window) joins the same buffers through
- **2026-09-13** — `editor/lexer` (ADR-346): a lexical language mode is a table — structured rules, word classes, line rules — and `editor/configs` is JSON / YAML / TOML / Makefile / INI / commit-message as tables over it
- **2026-09-15** — the four open known issues closed: `apply` binds a callee's type variable (KI-140); the dense table region is chunked, 6.4 GB → 52 MB reserved on `regex_test` (KI-142, ADR-354); registry writes are attributed to the module whose load made them and the image differential compares per-module registrations (KI-136)
- **2026-09-16** — v0.29.0 (the open issues closed) and v0.29.1 (KI-147: a refer-all mistook another process's finishing load for a cycle, so `nest release` refused every hive bundle since v0.28.0); every project at `:brood ">= 0.29.0"`; hive deployed on v0.29.1
- **2026-09-15** — ADR-355: a `let`-bound `fn` literal's parameters are derived from its callers (the ADR-341 rule scoped to the binding; sites under callback literals and nested `let`s type), and a `sig` naming the required positions seeds a `defn` with undeclared `&optional`s. bedit strict 58 → 48 with no bedit change; downstream sweep of 16 projects green (hive's reds = version skew)
- **2026-09-16** — v0.29.2 (ADR-356: `markdown/->html` a core module — hive's lean bundle could not find `docs`); hive's tests render the running version's reference seeds; then bedit strict 48 → 0 through three checker rules (`get-in` over a literal path reads the declared shape, `%map-pairs` walks a `map<K, V>` as its entries, the site collector walks a `let`-bound lambda under its derived parameters) and bedit's own leaves; then three more derivation gaps (an `&optional` function.s collected parameters, a let-bound lambda.s self-call folding to ⊥, a fold accumulator.s fields through the ascent) and the four workaround `sig`s deleted; then 323 redundant `sig`s removed from std (`scripts/redundant-sigs.blsp`), five kept because a neighbour or a caller read through them; KI-149 fixed (the whole-project lints ran only in the bare `nest check` and never counted — both forms run and count them now)
- **2026-09-16** — ADR-360: the linear-map rewrite recognises the tally a user writes (`(assoc m k (+ (get m k 0) e))`) — `wordcount` 857 → 66 ms, `persistent-map` 535 → 79 on the idiomatic ports; `%table-add` is the fused op and `%map-int-add` is now exactly the same `+` (KI-151); a linmap fuzzer with the oracle in the program.
- **2026-09-17** — KI-152: the linear-map rewrite was observable on its seed (a rope in the input map raised on one arm, returned on the other); `%table-from-map` declines and the split keeps the loop as written behind the seed check, under a new `(check-allow :generated …)` the checker skips — measured free. Go column published in brood-benchmarks (1.8× C, between C and .NET).
- **2026-09-17** — KI-153: a function whose only sites were its own self-calls derived ⊥ for every parameter and was checked as dead code (no lint in its body at all); a self-call no longer makes a function live. The rewrite's forms keep their source positions.
- **2026-09-17** — `inc`, `dec` and `(- (get m k 0) e)` fuse like `+` (ADR-360 §5, `%table-sub`); the fuzzer draws the four spellings and an i64::MIN seed.
- **2026-09-17** — ADR-360 §6: the tally through a `fold`/`reduce` LITERAL builds in place too (957 → 98 ms on 750k keys), and `seq/frequencies` is written as that idiom (523 → 96 ms); a shadowed name anywhere in the form declines the rewrite; the fuzzer gained a fold arm against a named-function reference.
- **2026-09-17** — call convention rung A4, first half: the callee nils its own locals (unrolled, before the stack guard) and the inline call's fill loop is gone — 380 → 321 instructions per call on a six-local callee, `bintree` −4.5%, everything else inside its floor.
- **2026-09-17** — KI-156: no `letrec` loop in the language had its `SelfCall` — the self-name's own capture slot read as a shadowing local — 300 → 4–13 ms on a 3M-iteration local loop; every named local loop, `defseq`'s, and the `for` macro's pipeline were running through a full dispatch per iteration.
- **2026-09-17** — KI-157: a native loop never saw a pending memory limit (E0043, the process heap limit, a mailbox overflow are VM-safepoint checks) — the back-edge poll now reports one and the loop deopts to raise it; found the moment letrec loops went native.
- **2026-09-17** — ADR-360 §7: `seq/l*` pipelines fuse into one literal, a fold over a range is a counted letrec loop, a passthrough reducer takes the HOF fast path — `pipeline` −49% (3 735 → 460 instructions per element), `(fold (range …) 0 (fn …))` 410 → 21 ms; the checker reads the author's code, never the rewrites.
- **2026-09-17** — `tests/` to zero strict and a gate (from 32): `math/pow` had declared nothing for nineteen days (its `sig` sat inside its docstring — `sig_placement.rs` now reads every docstring); a declared overload's matching arms MEET (ADR-116 addendum); an assertion's `(pr-str (quote …))` is not an escape, so functions under test are derived; `record?` is a one-sided guard; `range`/`into`/`map` keep their lengths, `bit/and` a mask's bound, `nth` a computed index's interval; `:or` lowers to `(get m k default)`.
- **2026-09-17** — the checker's site walk is memoised per form across the derivation's rounds (`sigs::SiteCache`: 73% of walks reused, `nest check` over `std/` 11.0 → 8.8 s, verdicts identical by the new `derivation_cache_differential` gate) — and that gate found KI-158: the joint fixpoint was never a function of the file (a specialization memo outliving its round, returns re-read in hash order), the same file inferring `(int 0 2)` five runs out of six.
- **2026-09-17** — ADR-361: return-type dispatch declined, not deferred (a receiver-less op chosen by the context's type can only be a checker-driven rewrite; generic code names its target as a value; a designator-keyed multimethod is the door left open); tier-2 monomorphization queued as `perf-handoff.md` Task 5. The type-system list has no open item.
- **2026-09-17** — B8: every hash-collection iteration under `types/` audited (≈60); five reached a verdict or its order — the dead-clause lint's choice of binding (now the guarded symbol, then binding order), three ability/protocol finding loops and a `deftype` shape warning (sorted), the checker's discovered module loads (name order). New gate `crates/nest/tests/check_order_differential.rs`: `tests/` checked in two processes and in reverse order must agree per file, in sequence — and it found what the read could not: the `*methods*` registry is process state, so `<`'s domain (`number` + every `compare-to` record) grew with whatever earlier files had loaded (`count-up` derived `number` forward, `ordered` in reverse). A registration now counts only when its namespace (`*method-from*`) is in the file's require closure, closed through std.
- **2026-09-17** — B7: `nest check` and `brood --check` REFUSE (exit 2, reason and fix named) from a binary whose baked-in `std/` is older than the checkout it runs in — a checker verdict from the wrong std is wrong in both directions and reads like a right one; `nest test` keeps its warning, the two policies pinned apart (`crates/nest/tests/stale_binary_refuses_to_check.rs`). The pre-push hook and `make green` show the refusal line.
- **2026-09-17** — B6: a cap the checker hits is reported — one `checker gave up: …` note per file (`note:`, advisory, never gating) for a fixpoint that did not settle, a derivation declined over a same-file macro, the specialization fuel, the depth cap. Writing it exposed that Pass 2.8 never widened: 34 std/tests returns "still moving" after 16 rounds, each reading `any` at every caller silently; with the joint loop's widening/fold there, none. `check/tests/caps.rs`, sabotage-verified.
- **2026-09-17** — sound first (type-system list A1/A2/A4/A5): the runtime contract checks intervals, lengths and recursive types; a declared overload is checked against its body per arm (which found `(math/pow 2.0 0)` answering the int `1` — fixed in the code); strict reports a declared return the checker cannot verify as *trusted, not verified*, 43 std sites read one by one (32 fixed at the leaf, 11 acknowledged `(check-allow :trusted …)`); four never-seeded fixpoint holes and the `(int and (not 0))` exclusion misread closed on the way.
- **2026-09-17** — perf-handoff Task 5 (tier-2 monomorphization) ANSWERED and closed: ability dispatch costs ~370 ns per call and Tier 1 recovers ~260 of it, but no benchmark row and no real program has a site (0 devirtualizations on every row, 4 in bedit's whole suite) — no channel. KI-161 found taking the number: the KI-90 rebind guard never guarded (dead in modules, permissive without one); structural now.
- **2026-09-17** — a `cursor-zone` inside a region is hit-tested again (ADR-080 amendment, with ADR-363): the frame's zone collector read top-level ops only, so `cell-region`/`scroll-region` swallowed every zone inside them — a zoomed pane's links lost their hand cursor the moment `cell-region` shipped. The walk recurses with the paint's own coordinate math, stores zones as grid-relative PIXEL rects (a region's cell is not the window's), and tests the pointer per pixel, not per cell.
- **2026-09-17** — ADR-362: the `supervisor` row **0.88 → 0.66 s (−25%)** with no edit to the supervisor — the `receive` matcher chains clauses as an `or` (no fail thunks: five closures per message and a call per failing clause, gone), the type predicates are a prim (`vector?` 168 → 67 ns on the VM, 1 ns native), `%vector-ref`/`%vector-length` inline (the `VectorRef` entry had named the native by its pre-`seq/` spelling since the rename), and `MapGet` is default-on with a plain map's miss answered inline (hit 322 → 66 ns, miss 519 → 123).
- **2026-09-17** — C9 closed (ADR-364): the last two joint-coverage holes ADR-262 documented, both false positives at a call. A **record is a product** over its declared keys (`record_covered_by` on ADR-289's subset rule, so `{a: int|string}` ⊆ `{a: int} | {a: string}`) with the undeclared remainder deliberately not a position — it stands for unboundedly many independent keys, so it must fit one candidate's rest, the vector argument — and a **bounded interval of ≤64 values is the literal set it denotes** (`enumerated_int_range`, int-literal rule only), so `(int 1 2)` ⊆ `1 | 2`. The neighbours that must stay false (`map<K, A|B>` vs split maps, the 2-field componentwise case) are pinned beside each; both mechanisms sabotage-verified to red their own pins alone. 585/585 types, strict 0 + the 8 advisory notes, both checker differentials agree.
- **2026-09-17** — CI's last two reds closed (the checker's whole-tree differentials timed out in BOTH jobs — tier pin + `image_matches_source`'s budget, `669c580c`; bedit's ratchet, `03e955c6`) and the benchmark column refreshed on request at `a406f9a6` (brood-benchmarks `d2646f4`): FLAT, except `pipeline` +7.3% which is the pre-flight type check growing 131M → 144M instructions per file (the run +0.8%) — KI-150 reopened by the trigger its mitigation named. Found beside it, unexplained: `BROOD_NO_CHECK=1` runs `pipeline` at 2.8× the instructions.
- **2026-09-18** — C15's display half: the checker's purity walk graded a `:pure` DECLARATION and showed nothing anywhere; it is a question now (`properties::effect_of` → `%function-effect`) and `nest docs` prints an *Effects:* line — `(io/puts …)`, or `calls f, which performs an effect: …` through a call. The constraint that shapes it: `effectful_head` is a DENY-LIST, so the walk is sound for REPORTING an effect and not for certifying purity — the line appears only when there is an effect, and no page says "pure", because the absence is not a claim. An effectful PRIMITIVE is named directly (`proc/send` has no Brood body, which the first cut answered nil for). Totality across calls stays open: a call graph with a measure per edge is a different problem from the per-function `:total`. Also C17 swept and left waiting — no designator-dispatch need exists in std/ or bedit, which is the trigger ADR-361 named; and perf Task 2 half-answered from the bail trace (zero `deopt-thrash-latched` arms across all five in-tree float programs, so no NEW one can exist here whatever the pre-KI-114 binary had). Found on the way: the doc catalogue's `*fuzzy-scorer*` entry had been red — no `fuzzy/…` key existed, so the test's prefix loop never loaded the module that defines it.
- **2026-09-18** — C16, probed hole by hole: of the three the sweep noted, ONE was real, one was already closed, and one was wrong as written. Real: a **closed record's `count`** is its field count now (`[required, declared]`; an open shape declines) where it read `int[0..]`. The instructive part is where it must NOT live — putting the count in the type's `len` slot, the obvious one-line change, broke the gradual relation, because a length there is a refinement every RELATION reads and a bare `map` (the unknown shape, which must fit any shape) stopped being a consistent subtype of a closed record: `[0,∞)` does not fit `[2,2]`. Two existing tests caught it; it is read at the `count` CALL instead, and the pin asserts the relation is unchanged. Already closed: a computed `nth` index bounded by a guard — C12's offset bound did it. Wrong as written: "a string source gives `into` no length" — `into` does not take a string at all (`(into [] "abc")` RAISES), so the checker's `expects seqable, got string` is correct rather than a hole.
- **2026-09-18** — KI-165 fixed the same day it was filed: a `deftype` alias is enforced at RUNTIME now. `type-matches?` resolves the name through the new `%type-alias` (keyed — `%type-aliases` walks every declared sig, which a per-value contract cannot afford) and matches the type it names. Termination has two halves and the split is the whole subtlety: a recursion that CONSUMES VALUE always ends (a Brood value is finite and acyclic), so element/field/position calls start with a fresh `seen`, while the same-value ones (`or`/`and`/`not`/`len`/`rec`, the expansion) thread it — the first cut threaded everywhere and swallowed a bad leaf at depth 2, mistaking `tree`'s own `:l` descent for a cycle. Resolution ends with the checker's unique-suffix rule, because a contract runs where the VALUE is: a `test` body's green process does not resolve the bare name to the module that declared it. Found on the way and fixed with it: **`(rec X (or nil X))` crashed the checker** — a non-contractive μ (the reference unguarded at the body's top level) diverges on unroll, and one call site was a stack overflow; writable from any sig since ADR-349, and the alias spelling would have added three more shapes of it. Both go through `mu_if_contractive` now and answer `any`. Sabotage: the lookup disabled reds two tests; the cycle guard removed HANGS the file.
- **2026-09-18** — C14 (ADR-369): a self-referential `deftype` is a μ type now, so the two spellings of a recursive shape agree. `(rec X …)` was always exact at any depth; a bare self-referential alias was unrolled once and read `any` below that, so the author's choice of spelling decided how deep the checker saw — `(:v (:l t))` typed, `(:v (:l (:l t)))` not. `alias_ty` pushes the alias's own name onto the same `REC_BOUND` stack and wraps in `Ty::mu`. **One binder only** (`Ty` has a `mu` flag and a boolean `rec_ref`, no de Bruijn index — a reference inside two binders cannot say which it means), so the binding happens at the outermost expansion and only over a body with no `(rec …)` of its own: the exclusion the item reserved, and a representation limit rather than an oversight. Free with it: mutual recursion collapses to one binder by substitution when each name occurs once, exact at any depth. Three pins, sabotage-verified; the test that pinned the old bound is replaced. Found on the way and FILED as KI-165: no `deftype` alias is enforced at runtime at all — `type-matches?` has no alias case, so `sig!` over any alias accepts any value, every alias since ADR-327.
- **2026-09-17** — C13 (a float interval) DECLINED, not deferred (ADR-367), and the reason is soundness rather than effort: **floats here are not totally ordered and NaN is reachable** — `(* 1.0e200 1.0e200)` is `inf` with no raise, `(- inf inf)`/`(* inf 0.0)`/`(/ inf inf)` are `nan` (while `sqrt -1`, `0.0/0.0` and `asin 2.0` all raise), and `(< nan 1.0)` and `(>= nan 1.0)` are BOTH false. The int interval's ~117 call sites assume `¬(L < R) ⟹ L ≥ R`, which is exactly what a float breaks, so the "cheap on the int machinery" premise was wrong. The corpora ask for four prose-documented ranges and the one that matters (`stats/percentile`) already validates at runtime. What keeps today sound is that floats do NOT participate — `int_guard_ty` narrows to "an int in range, or not an int" — now pinned, sabotage-verified, so a future attempt meets the ADR instead of the shortcut.
- **2026-09-17** — C12, and its own advice followed: the corpora were surveyed before anything was built, and they show ONE shape — a computed index `(+ i k)`/`(inc i)` guarded by exactly that expression (`json` ×4, `ansi` ×2, `url`); `i < j` between two locals appears nowhere as an index guard, so no relational domain was built. `index_bounds` is now `i → {xs → k}` (`i + k < count xs`), a proved offset covering every smaller one — which reads json's `\uXXXX` scan, guarded at `+10` and reading `+4`/`+5`. Before it, a guard over `(+ i 1)` produced **no facts at all**: the comparison was discarded whole, so it narrowed nothing either. Found underneath: a `let` is bound in THREE places — the walk, inference, and the return check's `gradual_of_compound` — and only the walk recorded the count alias, so `(let (n (count words)) (if (>= n 4) (nth words 3) ""))` was clean as an argument and warned as a RETURN; one shared helper now, and the pre-existing alias test passes with the fix removed, which is why it survived.
- **2026-09-17** — C11 (ADR-365): `(seqable T)` — a sequence of `T` whichever shape carries it (`nil | list<T> | vector<T> | set<T>`), which is exactly the union `stats/median` and `stats/percentile` were spelling out by hand. The four members merge into ONE term, so no element machinery is new — a body checks the moment the spelling exists, and `stats/min`/`max` lose their `(check-allow :trusted …)`. `map` and `bytes` are deliberately out (their elements come from the kind, and six terms would overflow `MAX_TY_TERMS` and silently widen the element type away), so `(seqable T) ⊆ seqable`. Writing the runtime contract for it found `(set T)` had **no `type-matches?` arm at all** — a declared `(set int)` contract had been checking nothing since element types shipped — and that `set` was missing from `TYPE_HEADS`, so `(set)` read as an unknown constructor rather than an arity mistake. Five pins, sabotage-verified five ways.
- **2026-09-17** — KI-163 / ADR-366: a body compiled before its module lazily loaded kept its pre-load shape (generic call where the eager compile inlines `PrimOp::Rem`) for the whole process, and the JIT leaf upgrade read stale forever — the `BROOD_NO_CHECK=1` 2.8× oddity of the afternoon. The load that a miss triggers now marks the arm; the cache lookups evict and recompile it, and a running `SelfCall` loop adopts it through the hot-reload guard. `pipeline` no-check 591M → 184M instructions (eager 183M); the loop 302M → 163M. Two new dev probes, `%vm-arm-ops` / `%vm-arm-stale?`; two guards, sabotage-verified.
- **2026-09-17** — KI-150 measured, not guessed: the checker's Rust is ~3% of a `brood --check`; the cost is eager MATERIALISATION — `(seq/lmap …)`, a prelude binding, loaded `seq` + `map`/`math`/`reflect`/`string` (138M vs 75M). The eager drain now skips a module whose recorded names are all bound (138 → 82M; verdicts unchanged, both directions guarded). What remains (`math/rem`'s module pulling four more in, ~70M of `pipeline`'s 145M check) is the structural option: inferred std signatures carried in the image. Also: KI-162 was already closed by `3fd89869`; B7's std-tree hash costs ~10% of a check run INSIDE the checkout.
- **2026-09-17** — ADR-368: `(get m k default)` and `(assoc m k v)` on a map are instructions (`PrimOp3::MapGet3`/`MapAssoc`, VM arm + one JIT callback each): a loop of two reads 1124 → 172 ms per 2M (281 → 43 ns a read), an `assoc` loop 921 → 590 ms (460 → 295 ns). Differential over every branch at every tier + a settle-to-native check; `BROOD_NO_MAPASSOC` is the allocating op's own lever. Found on the way: a map literal inside a hot arm bails the arm (`MakeMap` is not in the JIT subset).
- **2026-09-18** — benchmark column refreshed at `04958398` (brood-benchmarks): `supervisor` 614 → 584 ms (−4.9%), the ADR-368 primitives' reading; 2.3× → 2.2× Elixir; every other row inside its spread.
- **2026-09-18** — KI-164 fixed: a declared `(is T)` guard never narrowed because `predicate_guard_ty` treated the file's own `defn` as a shadowing local (`is_local` includes file globals); `is_local && !is_file_global` now. Four guards with controls; the redundant-sig sweep exempts guard sigs, which it rendered as `bool` and would have stripped.
- **2026-09-18** — `MakeMap` joins the JIT subset: a `{…}` literal in a hot arm no longer bails the whole arm to the interpreter (it did, for good — found writing ADR-368's native check). Lowered as the variadic `MakeVector` is, one `brood_rt_make_map_n` callback over `map_from_pairs`, so both engines build the identical map; capped at 32 values. Guard `tests/jit_makemap_test.blsp` (value + tier, sabotage-verified).
- **2026-09-18** — the multi-pair `(assoc coll k1 v1 k2 v2 …)` is unrolled at compile time into nested single-pair `assoc`s, each a `MapAssoc` instruction (handoff item 2): no rest list, no `%assoc-map-pairs` loop; wrapper semantics kept (map, vector, last-wins, source-order evaluation), guarded by `tests/assoc_unroll_test.blsp` incl. the compiled shape. A three-pair `assoc` loop, 1M iterations, release-fast: **1285 → 531 ms** (1.28 → 0.53 µs per iteration), 612 ms at the VM ceiling; `make ab --floor` against `fac63929`: **`supervisor` −5.8%** (floor 0.3%), every other row inside its floor.
- **2026-09-18** — benchmark column refreshed at `a6a0d934` (brood-benchmarks): `supervisor` 584 → 553 ms (−5.3%), the unroll; 2.1× Elixir. Short rows +3–4% = the checker's per-file cost growing 4–7M with today's checker work, plus `os/which`'s `path` reference now materialising `path`+`file` under every checked `os/`-naming program (~18M) — KI-150, two more data points.
- **2026-09-18** — KI-150's coverage half: `&optional` was missing from `std_index::every_symbol_is_a_type_word`, so 14 declarations spelled entirely in the type grammar declined to ride in the image footer for a reason the grammar does not have (`string/pad-left`, `string/fields`, `reflect/type-aliases`, …) — both markers of `annot::arrow_of`, neither a name to resolve. Its gate asserts on the SOURCE SCAN first, because a footer-only assertion passes vacuously against an image built before the fix (which is how it first went green under sabotage). Then the gap was made readable rather than probed one name per run: `untyped_names_that_force_a_module_load` (an `#[ignore]`d triage test) reads the embedded sources and ranks, per module, the names other std modules reference and the index has no type for. Five `path` and eleven `string` signatures declared off that list — `string` is referenced by 32 std modules — and both modules drop out of the transitive scan: the `os/env` one-liner's pre-flight went 3 materialisations → **0**, the index 124 → 150 authoritative types. **And the saving is below the floor**: 107.23–107.27M instructions against a base of 107.25–107.36M, interleaved. Materialising from the image is cheap on this box, so what coverage buys is the smaller heap and a verdict that no longer depends on what else happened to load — not a faster check. (A first reading of +63% on the SOURCE path did not reproduce — the same invocation read 226M/336M/367M. The rig, not the code.)
- **2026-09-19** — KI-150's named next item, done and scoped: `cli_support::stdlib_tree_hash` — the staleness guard that re-hashes every `std/**/*.blsp` to tell you your binary predates your edits — cost **15.0M instructions, 16% of a release `brood --check`** on a one-line file. The 14% on record was a *debug* profile; callgrind on RELEASE agrees, and the A/B is clean because the guard is skipped outside a checkout, so one binary measures both arms (inside 93.88M → 80.61M, outside 78.92M → 78.43M as the control (the 0.5M baseline shift is build-to-build codegen, which is why the guard is read as the WITHIN-binary difference)). The cause was the loop and not the I/O: FNV-1a a byte at a time over 3.0 MB is 4.4 instructions per byte on a serial dependency that cannot vectorise. Same function over 8-byte WORDS with a byte tail and the chunk length mixed in first (`mix_chunk`, mirrored in `build.rs` and `cli_support.rs`): **2.2M, 6.8×**, and the symbol left the profile's top entirely (`Heap::env_get` is the new head at 12.3%). A `stat`-keyed cache would take the rest and was REFUSED — this guard exists because a stale verdict "reads exactly like a right one" (B7), and an mtime cache reintroduces that in the dangerous direction; the word loop is the same function computed faster, with no such risk. Both guards sabotage-verified (a line appended to `std/uuid.blsp` reds `brood --check` *and* `nest check` at exit 2; one `^ 1` of drift reds the agreement gate). **Scope stated in the entry: `brood file.blsp` does not call this, so the `base64` row KI-150 opened on is untouched** — the win is every checker and test invocation. Note for bisects: `BROOD_STDLIB_HASH` moves, so every cached stdlib image is re-keyed once.
- **2026-09-19** — KI-166 filed and its gate fixed: `cli::mapprim3_differential` failed one full-suite run with *"a prim changed an ANSWER"* and no answer had changed — the two arms printed the same map in different ORDERS. Reproduced deterministically: a map is a CHAMP trie, iteration order follows the keys' hashes, a keyword's hash follows its interned id, and an image boot interns in a different order from a source boot, so `(assoc {:a 1 :b nil} :c 3)` prints `{:a 1, :c 3, :b nil}` warm and `{:c 3, :b nil, :a 1}` under `BROOD_NO_PRELUDE_IMAGE=1` — same binary, same program. Delete `~/.cache/brood/prelude-expanded-*.img` and run twice to see it with no flag at all. The differential compared RENDERINGS across two processes; it compares by `=` now (content-exact, order-free, and it separates a stored nil from an absent key) with an `assoc-map true true true` pin so a wrong map in BOTH arms reds — strictly stronger than before, since the rendering was never pinned against an expected value. Sabotage-verified. Checked rather than assumed: `mapget_differential` renders only scalars, and the doctests compare parsed values, so the eight docstring examples pinning a multi-key map's rendering are safe (`doc_examples` 3/3 and `doctest` 13/13 under BOTH boot paths). Left open in the entry: whether the prelude image should restore the interner so ids match a source boot — unspecified order is a weaker promise than people assume, but it is the ADR-314 class that has bitten twice. **The transferable lesson: a differential must compare the ANSWER, not a rendering of it** — a rendering carries incidental state (order, float formatting, a pid, a timestamp), and when that drifts the failure accuses the feature under test by name.
- **2026-09-20** — KI-166 FIXED, and the fix was not where the entry expected: a symbol hashes its **spelling** now (`value::symbol_hash`), not its interned id. An id is an index into an append-only table — a record of *when* a name was first seen in this process — so hashing it made a map's iteration order a property of the process, differing between an image boot and a source boot. Hashing the spelling makes it a property of the program, which is what everyone already assumed. `NAME_HASHES` (FNV-1a per name) is pushed in lockstep with `NAMES`, and BOTH hash paths use it — the scalar fast path and the compound one, or a keyword nested in a vector would still carry intern order. **The part worth remembering: reading that table directly cost +15.8M instructions on boot (63.4M vs 47.6M with the lookup stubbed out), because `boxcar::Vec` is segmented — a bucket computation and an atomic load, right for the cold intern path it was chosen for and wrong for something every map and env op pays.** Reading through a per-thread `Vec` — the same shape, and the same reason, as the interner's existing name→id cache — brought boot to 46.90M against a 46.44M baseline (+1.0%, the interning FNV), with a map-heavy loop at ~1.20G against 1414.6M (−15%) since a keyword now skips `DefaultHasher` entirely. Callgrind, from outside a checkout so the staleness guard is skipped on both arms; **no wall-clock, because no benchmark work happens on this box** — queued in `perf-handoff.md`. Gated by the boot differential KI-166 itself named (`…render_a_map_the_same_way`: four rendered maps, keywords/symbols/strings, image arm against source arm), sabotage-verified by returning the hash to the id. Nothing else moved: no docstring example changed, because the doctest harness compares parsed values.
- **2026-09-20** — a "make sure everything is green" pass that found three reds, none of them in the runtime. (1) **`main` was red**: `stale_loop_handoff` failed CI's tree-walker job, because the property it pins is the VM's `SelfCall` → `ChunkExit::Tail` transition and at `BROOD_VM=0` there is no chunk, no guard and no transition — pinned to `BROOD_TIER=2`, the same fix and the same comment `mapprim3_differential` and `prelude_image_matches_source` already carry for that job. (The other half of that red was fixed in parallel by the machine owner: `math/max`'s call head loads at EXPANSION under a source boot, so the lazy path was never exercised; the program uses a load-path module now. Two independent causes, one symptom.) (2) **KI-83 recurred** — the mono differential failed over a **blank line**, where 2026-08-29's sighting was a duration line: the "Slow tests" block appears in whichever arm crosses a second, and that fix stripped the block's lines while leaving the empty line before it. `without_timings` drops blank lines now, which is the general form rather than a third instance-by-instance patch. (3) **The stranded-work watchdog's test asserted the machine's speed** — exactly one report, which is really "the 4.5 s program took 4.5 s"; the latch re-arms whenever anything runs, so one report per starvation EPISODE is the contract, and a run starved to 19.6 s reported twice, correctly. Bounded by `T/3 + 1` episodes now; with the latch removed the same run reports **4146** against a ceiling of 2. **The common shape, third time this week after KI-166: a gate that compares a RENDERING or a wall-clock accuses the feature under test when the incidental thing moves.** Verified on the merged tree: ten full-suite runs (1657/1657), `gcstress` clean, the tree-walker path 8/8, wasm 10/10, bedit smoke green, zero warnings from build, clippy `--all-features`, `nest check`/`--strict`/`format`, and the corpus/examples/imaged gates.
- **2026-09-20** — §7.9 closed: the float-slot veto in `plan_general_lowering` (a named self-tail arm with non-tail calls refused the general lowering when its profile showed a `Float` param) vetoed exactly ONE arm in the corpus — `mandelbrot`'s `row-sum` — and protected none (`nbody`'s refusals fail the self-loop test). Lifted behind a lever and A/B'd against a fixed baseline: every row inside its floor, and at `BENCH_N=1400` `mandelbrot` −4.3% instructions / −4.7% cycles (±0.24%) for +0.5M icache misses against 4.5G cycles. Removed, not narrowed (no measured case for a dynamic condition); `BROOD_FLOAT_VETO=1` restores it for a bisect; guard `jit_eq_join_test` §6 reads `:bailed` under the lever. Found on the way: `make tier-audit` is red on `supervisor` (`bench-supervisor/fill suspend-latched`) and was at `5fa10170` already — attributed in the handoff, not fixed.
- **2026-09-20** — the message path profiled (`perf record` + the timing counters, `pingpong` and `ring`): a message costs ~850 ns spread over ten items none above 25% — the interpreted receive-loop body (~180 ns; the arm hosts the receive so it is refused), the scan (~95), one matcher activation (~110), a per-receive `hof_resolve` (~45), the park/wake round trip (~150), the copy and the send (~85). Two levers, neither taken tonight: the receive as a native deopt point (§7.3's exit-point design — the loop bodies here are almost nothing but the receive, so the row gain is bounded well under the 21%) and a one-slot matcher-resolution memo (3–5%, declined over the ADR-366 staleness question). Written into `compute-frontier.md` §7.3 so the next session starts from the table.
- **2026-09-20** — **v0.31.0**, and the two gates KI-170's frame broke on landing: a directly loaded test file's defs leaked past its own isolate (the journal replayed them; direct entries are now scoped to the loading isolate — replayed for a bystander, discarded by their own) and a staged registry op did not bump `code_epoch`, so a `GlobalIc` served the first `defmulti`'s map to every later `defmethod` (deterministic on `multimethod_test` through the scoped runner; latent for any required module of that shape). Guard `nest::direct_load_frame`, sabotage-verified both ways. Release from a tree with `make test` ×2, the tree-walker differential, gcstress, seven fuzzers, breakage, every corpus gate, tier-audit, wasm and the pinned bedit smoke green.
- **2026-09-20** — the stability review of the day's work, and what it turned up. CI's `differential (tree-walker)` job was red on three commits: the day's two new Rust guards asserted a VM-compiler observable under `BROOD_VM=0` (the owner fixed `stale_loop_handoff`; `run_check_cache`'s replay probe pinned to `BROOD_TIER=2` the same way). The full battery on the final tree: `make gcstress` clean, GC_STRESS+VERIFY over the eleven JIT/lazy-load/handoff files clean, seven fuzz generators (metamorphic, arithmetic — whose unary set includes `-` — numeric, tier_transition, pipeline, linmap, match) 0 divergences / 0 crashes / 0 stale, `make breakagetests` clean, the tree-walker half of `test-both` 1664/1664 with CI's env, `make test` ×2. One flake, and it was a test race: **KI-172** — `spawn` then `monitor` on a child that dies at once reads `:noproc`; five tests moved to `spawn-monitor`. One review finding in ADR-372: the relower fired only on the sixteenth entry deopt, so an arm with TWO polymorphic params would box the first and deopt on the second forever — every sixteenth now, guarded by a two-slot case.
- **2026-09-20** — `nqueens` −28.5% wall (1 507M → 1 111M instructions) from one compiler rewrite: unary `(- x)` / `(/ x)` lower to `Prim2(Sub|Div)` over the identity — exactly the prelude's one-argument arms — instead of a generic `Call` to the variadic wrapper. `perf record` (usable here now) put 16% of the row in `brood_rt_car`/`_cdr`: `safe?` walked `placed` through callbacks because the `(- dist)` beside its reads was a NON-tail call, a GC safepoint that forbids hoisting the pair-slab bases. Every other row flat (`bintree`/`mandelbrot`/`nbody`/`fib` ±0.2% instructions). Guard `tests/unary_minus_test.blsp` (values on every number kind, the overflow promotion, the wrapper's errors, and the shape through `%vm-arm-ops`), sabotage-verified. Also settled: the `ring`/`pingpong` movement in the `1b9befd0` column is the release-fast codegen class (VM counters identical, icache misses +11%), and `target/ab` had filled the root filesystem — `make ab-clean`.
- **2026-09-20** — the column refresh, and two records closed by it. `brood-benchmarks` at `1b9befd0` (min of three interleaved brood-only invocations): `reduce` −21%, `spawn` −22%, `strings` −17%, `nbody` −14%, `pipeline` −14%, `supervisor` −10%, like-for-like 8.90 → 7.75. The first column at `4fb3e1cd` read base RSS 42.6 → 49.3 MB and that was ADR-371's: a hit skipped the walk's eager loads, the run loaded `io` lazily, and the top-level form recompiled stale (ADR-366) — a hit replays the walk's loads now (entry v2; the key hashes an explicit list of walk-changing flags, because hashing every `BROOD_*` made hits unobservable under a trace flag), 45.1 MB published. **KI-150 CLOSED** on the refresh's short rows. **Task 6 ANSWERED** by an isolated A/B of the symbol-hash change (`2fc5e13e` → `65598226`, fixed binaries, base-vs-base floors): neutral on every row; the map micro's win survives at the native tier (−17% instructions, −8% wall).
- **2026-09-20** — "fix any found issues", three: **KI-168** — `make tier-audit` was red on `supervisor` (`bench-supervisor/fill suspend-latched`, predating the day): `fill` lowered, hosted a `receive` three named hops down, dirty-parked once and was latched; `compile::arm_hosts_receive` now follows an arm's NON-tail call sites through named, already-compiled callees at tier-up and refuses by name (`hosts-receive`) before any compile — tail sites deliberately not followed (`via` still lowers), the latch stays the net for what the walk cannot see; 29 rows clean, guard `hosts_receive_fence.rs`. **KI-169** — found by fixing the `lazy_load_test` image guard (it matched `install: nil sections`): on a warm prelude image `BROOD_NO_STDIMAGE=1` reported `:installed 120` while reading source, because `%std-image-reinstall!` reset every snapshot registry except `*std-image-installed*`; one line, guard `stdimage_reporting.rs` case 4 (a prelude image written over a live stdlib image, then the opted-out warm boot). And `stale_loop_handoff.rs` had an image-dependent vacuity guard of its own — a std call head loads at expansion under a source boot (ADR-335), so its lazy load is a load-path module referenced as a value now, checked under image / no image / no prelude image. The lean build's three dead-code warnings gated `dev-tools`.
- **2026-09-20** — "try all three" perf leads, and each turned into a bug with a number: (1) **KI-167** — ADR-366's stale-loop handoff ran the recompiled body NESTED for the loop's whole life: `collatz` +6.5% / `sort` +5.7% instructions under lazy loading (a native preempt with no driver to yield to interprets up to 256 iterations), and a server loop whose first iteration lazily loaded a module parked 20 000/20 000 receives dirty; now a `ChunkExit::Tail`, guarded by `stale_loop_handoff.rs`. (2) The inline `empty?` deopted for anything but nil/pair, so every `(cond (empty? coll) … (rest coll))` prelude loop handed a vector/string/set deopted AT ENTRY per activation — `json`'s `needs-escape?` 7 910 per run, never latched (a `SelfCall` arm has no feedback); `brood_rt_is_empty` is the fallback, ADR-353's shape. (3) **ADR-371** — `brood file` replays its pre-flight verdict for unchanged text (content + build-id + stdlib-id + mode keyed; declines when a load-path module was loaded; `--check` never reads it): the walk was 18.7% of `pipeline`'s instructions. (4) **ADR-372** — found by the new `reason#` on `BROOD_DEOPT_TRACE`: `json/emit`'s param profiled Int on one activation deopted on every map, 4 819 per run; every deopt now feeds `jit_any_deopt_feedback`, and sixteen entry-tag deopts re-lower the arm with that slot boxed (three caches had to stop handing the old code back). `%jit-arm-state` gains `:deopts-total` because `:deopts` read 0 for exactly these arms. `make ab --floor`: `pipeline` −10.7%, `reduce` −8.3%, `supervisor` −7.6%, `strings`/`errors-deep` −6.5%, `json` −5.0%, nothing red. Note: `perf` IS usable on this box now (`perf_event_paranoid` = 1) and `valgrind` is not — `perf-handoff.md` says the reverse.
- **2026-09-17** — the pre-push hook has been INERT on this machine: a global `core.hooksPath` *replaces* `.git/hooks`, so `make hooks` installs a gate git never consults — and the override directory holds a deliberate `commit-msg` (which chains to a repo-local one for exactly this reason) and no `pre-push`. Found when an unformatted commit reached `main` through a gate that reported "installed". `make hooks` now WARNS with the path, `scripts/git-hooks/global-pre-push` is the chaining fix, and CLAUDE.md records the second half of it: `make prepush | tail` reports the PIPE's exit status, not the gate's.
- **2026-09-17** — C10 answered by probe and closed with no checker change: ADR-350's intervals and the int-closed/float-contagion rules had already taken the merely-wider residue, and the answer is a **mode split** neither mode shows alone — a *precise* mismatch (float contagion, exact division, an interval arithmetic cannot fit) is named in both modes; an *over-approximated* one (a call's result) is named under `--strict` and deferred in plain, the gradual valve. The residue itself lands there: `(sig f (number -> int))` over `(+ x 1)` IS reported under strict, because the declaration is part of the claim — a parameter admitting floats makes the promise false with no analysis of the body. Fourteen provable shapes silent in both modes, so the false positive it was left silent for does not occur. Three pins, sabotage-verified three ways (strict never/always applies reds the split in opposite directions; the return check disabled reds both warning pins).
- **2026-09-17** — KI-162: `nest check --fix-sigs` wrote every `sig` ABOVE its `defn`, the one placement `sig_placement.rs` forbids tree-wide. The locator reads the CST now (`sig-defn-sites`: root children, each node's newlines counted for the extent), so the sig lands one past the form's last line, a head laid out across lines is located instead of skipped, and "top level" is *root child* rather than *column 0* — a `check-allow`-wrapped `defn` still declines. Recorded beside the fix: the load failure the rule exists for **did not reproduce** (forward sigs over `defn`, `defn-` and a wrapped pair all loaded under contracts and enforced the contract), so the rule is what is verified, not the breakage.
- **2026-09-17** — and the two differentials split along the claim each already made (process vs order; `std/` vs `tests/`), since nextest's cap is per case and each was doing three or four whole-tree checks in one: 21–29 s per case under the tree-walker job's own environment, from 42–51 s, sabotage-verified (a per-call marker in `check()`'s output reds all four). The tier pin's 1.6× and the ~17% measured on the release binary are the same comparison against different binaries — a ratio is read with its profile.
- **2026-09-20** — "what is left to do?", answered by reading the queue and finding `main` RED: CI's `differential (tree-walker)` job at `d35cbdde` — where the defect ENTERED is `1b9befd0` two commits earlier, and the two runs between were cancelled by the next push, so a later commit wore the red (`make green`'s founding trap, live), one test — `cli::run_check_cache a_hit_replays_the_loads_the_walk_made`, ADR-371's own guard, failing on its **control** rather than its claim. The control waits for `[compile] stale-bindings` (a form compiled before `io` loaded, ADR-366) and the tree-walker compiles no chunk, so at `BROOD_VM=0` the line cannot appear for any of the three runs; the setup assertion fails and the test panics before testing anything. Pinned to `BROOD_TIER=2`, the sandbox's stdlib image built on the same engine, sabotage-verified **under `BROOD_VM=0` as well as the default** (replay stubbed → red both ways), which is the check that says the pin removed the vacuity without making the gate vacuous in the job that runs it. **Fourth sighting of the week's shape and the variant worth its own name: a gate must not assert an artifact of an ENGINE it is not about** — KI-166 was a rendering, the stranded-work watchdog was the clock, `stale_loop_handoff` was this one, same CI job. Then three things the handoff had recorded as impossible here turned out not to be. **`make tier-audit` ran, and it is green — 29 rows, every hot arm native.** What blocked it was never benchmark-row work: the corpus IS checked out, as `../brood-benchmark` (SINGULAR), while `ab-bench.sh`, `tier-audit.sh`, `jit-lower-witness.sh` and the Makefile all hard-coded `../brood-benchmarks`, the upstream repository's name. `scripts/bench-dir.sh` resolves either now. **The failure mode is the lesson: all three tools treat a missing checkout as a skip, not a failure — by design — so a directory name silently deleted a whole gate and the skip line was read as a fact about the machine.** A tool allowed to skip has to be sure what it is skipping. With the corpus reachable, **perf-handoff Task 2 is ANSWERED** (it never needed wall-clock, only the bail trace): zero `deopt-thrash-latched` arms on `nbody`/`mandelbrot`/`matmul`/`sort`/`primes`, only the by-design `call-mediated-boxed`/`call-spill-exhausted`/`chunk-outside-jit-subset` — and with zero on the current binary there can be no NEW one against any older one, so the KI-114 comparison closes by construction. Also settled, because it is a rig fact that costs an hour in whichever direction it is wrong: **`perf_event_paranoid` MOVES on this box** — the same day's `ring`/`pingpong` bisect was taken with `perf stat` at paranoid **1**, and measured later (ordinary user, outside any sandbox) it reads **4** and `perf stat -e instructions true` refuses, with no reboot in between (uptime from 2026-08-29), so something in userspace sets it and `sudo sysctl -w kernel.perf_event_paranoid=1` is the lever that does not stay. `valgrind` and `callgrind_annotate` ARE installed, whatever an earlier `command not found` reported — so callgrind is the instrument always available here and perf the one to CHECK for, never remember: `cat /proc/sys/kernel/perf_event_paranoid; perf stat -e instructions true; command -v valgrind`, and a number quoted from this box should name which took it. Three of the previous handoff section's four "not done / cannot be done here" claims had gone stale within the same day (the ratchet at `4d962e75`, KI-150 and Task 6 at `8710f4a0`) — the cost of a handoff written about work still in flight.
- **2026-09-20** — **KI-170**, the third mechanism behind the KI-119/KI-120 end state (`[refer] (:use set) imported NOTHING`, `unbound symbol: set` in a spawned child, `sexp`/`sse` alike, one loaded suite run): a module file reached by a DIRECT `reflect/load` — every test file the runner loads, every `load` from a tool — had `defmodule` `provide` its key at the top of the file and then ran in neither the ADR-344 staging frame nor the ADR-339 journal, so a concurrent `%isolate` snapshot between the provide and the definitions kept the provide and the restore lost the defs, and `require-one` short-circuits on `*features*`, so the one path that could repair it declines to. `require-one` was hardened three times against this window; the direct load kept "the immediate provide it always had" each time, documented as harmless because no *requirer* raced it — the racer was the isolate. `load` now wraps a `defmodule` file in the frame `require-one` uses: one publish, journalled; a plain script is untouched. Guard `crates/cli/tests/load_provide_window.rs` (a 700 ms gap between provide and def, an isolate across it, a `require-one` control in the same test), sabotage-verified: `features=true bound=false` with the frame removed. Every load/module/isolate file green, the `nest test` scoped runner green on four files, clippy clean.
- **2026-09-20** — KI-174 diagnosed in parallel with the fix that landed (`d7600bea`): twelve clean local runs; the first hypothesis (ADR-372's relower nulling a shared arm's code under peers' mirrors) was implemented and dropped — a stale mirror and a stale entry AGREE on the old code, so that shape can never answer `None`; bumping the epoch counter inside `jit_dispatch_fast_frame` reproduced CI's message byte for byte on the first run, which is the construction that named the TOCTOU. The landed fix (compare at the mirror's epoch, against the fat entry, with two deterministic unit tests) supersedes the one written here (hand `fl.epoch` down), which was dropped in the merge. Also answered in-session: the `reduce` benchmark row is 4 ms against Elixir's 31 ms because `%range-reduce` resolves the prelude `+` to a raw `i64` loop with no callback (5 ms at `BROOD_TIER=1` too — Rust, not the JIT); the row's C port documents that as the row's contract. What it hides: a reducer that must be CALLED costs ~33 ns/element (`defn` reducer 165 ms, 5.5× the BEAM), and `reduce` with a literal lambda is 130–139 ms where `fold` with the same lambda is 32 ms — ADR-360's fusion sees `fold` and not `reduce`, whose `& more` hides the literal. Both recorded for the owner's call.
- **2026-09-21** — "processes must be super cheap to spin up, hold and kill": measured first (200k processes, release): spawn+exit **1.66 µs** issue / 2.06 µs to dead, hold **4.4–4.6 KB RSS** per parked process, kill 0.7 µs unmonitored — and **1.2 ms MONITORED** (KI-176: every death walked the whole monitor table; a watcher-side index makes it 1.27 µs). Then a ~180 B/killed-process "leak" that was the default crash reporter's mailbox (KI-177: `:exit-abnormal` filtered only `:normal`, so every supervisor kill fed the reporter a message it discarded at 14 µs each and it fell behind without bound; the kernel now filters the reporter's own non-crash table). On the way: `main` was red twice — `d7600bea`'s strengthened mirror cross-check fired on a BAILED arm's mirror (`type_mixed_join_edges_stay_exact`, deterministic) and on a peer's earlier `(code, nslots)` snapshot of a swapped shared arm (twice per full suite) — both by-design states, both now tolerated by construction (a demoted entry; a debug ledger of every published pair), and twenty new public names were uncatalogued. Then the hold floor by histogram: every block of a parked process NAMED (`runtime-frontier.md` §B, refreshed) — and the first name was a two-month regression: `spawn` allocated a 328 B `ColdHeap` on every child to record an EMPTY package context (`spawn-live` peak RSS 1.73 → 1.62 GB, −6.6%, from a three-line guard), now ratcheted by `process_floor.rs`. Then the two structural items the histogram named: the four per-process maps became `SmallMap`s (one entry costs one entry, not hashbrown's four buckets — −388 B) and the root stack grows by four below sixteen slots (a parked receive's transient ninth root no longer doubles it — −96 B). **Parked process 4 690 → 3 868 B counted (−17.5%), `spawn-live` peak 1.73 → 1.52 GB**, every row within its floor (instructions flat on the two that read a few percent of wall). Still to do on this thread: spawn (1.66 µs vs ~1), the `Process` struct's 168 B of growth since July, and the reporter's own 14 µs/message. Then the day's last question — 100k files × 3k lines — measured on a 1 000 × 3k rig and written up in `docs/large-project-scaling.md`: warm `nest run` 3.0 s is O(source bytes) (the module index `read-all`s every file, twice — 2 000 opens on a warm run), whole-project `nest check` 161 s / 3.8 GB on one thread; running is fine at any size, the whole-project check is not; six-item queue, the module-index cache first.
- **2026-09-21** — the game engine's day, and what it asked of the runtime. `b2d-physics` (private) went from 176 to 24 ms a step at 500 bodies, and every gain but one was the language's: **ADR-378** — an arm computing on floats it reads out of vectors (`(dot a b)`) never went native, because the float context came from the param profile alone; deopt feedback re-tiers it after four integer-guard deopts on a `Float`, and on the way the thrash latch turned out never to clear callers' fast links (a latched arm entered natively forever), the compile cache handed re-lowers their old code, and comparisons sat outside the float context (they dispatch by tag now, a bool either way). `dot` 410 → 89 ns. Then the prelude: `conj` on a vector cost **7.7 µs** (`into` → `append` → two reverses → `apply vector`; `%vector-concat` copies once, 1.2 µs), `seq` 586 ns to return a vector itself (answers first now, as `fold` does), `reverse` reduces a vector natively; and the table: `get` rebuilds under the lock instead of cloning first, scalar keys compare as they are (six floats 204 → 144 ns). **ADR-374 addendum 4**: pong from an installed `nest` showed its score and nothing else — the CPU painter skipped `[:quad]`/`[:sprite]` silently; it draws them in software now, the same picture, and `b2d/run` says when there is no GPU target. "A trail behind the ball" was an `Immediate` present tearing; games default `:vsync true`. Downstream: `b2d/serve-shared` (one match for every window and tab, input stamped per player) and `pong2` (private) — physics court, three-level AI, online PvP, a disc sprite ball, 35 tests. Not measured on the rows: the three runtime commits (`perf-handoff.md` Task 7).
- **2026-09-21** — large-project scaling, item 1 (ADR-380): the module graph is a per-file cache on disk. A warm `nest run` re-parsed every source file WHOLE to find its `defmodule` header — twice (rooting, package identity), three times cold — which at 3 000-line files was the entire warm start (3.0 s at 1 000 files, 2 000 `openat`, the reader in `perf`). `std/tool/module-index.blsp` keeps `.brood/module-index` (one `("path" size mtime (mods))` line per file, atomic write, format-versioned, NOT build-id-keyed — it is a fact about source text) and `package`/`project` read the graph through it. Same rig, release: **warm run 3.0 → 0.15 s**, RSS 282 → 145 MB, source opens 2 000 → 0, cold 45.8 → 39.2 s. Gates: `nest::module_index` (the `[index] … 0 parsed` trace on a second run; an edit re-parses exactly its files) and `tests/module_index_test.blsp` (the answers), both sabotage-verified both ways. Found on the way: `scripts/bench/image-scale.sh` had driven ADR-325's OLD names for a month — fixed, plus `FNS=` for the 3k shape and warm columns. Next in the queue: incremental `nest check`.
- **2026-09-21** — ROADMAP 10 + 11, **ADR-381**: runtime contracts are BINDING-time policy. The kernel offers a binding to `%contract-wrap` at a `def`, at a `%register-sig` on a bound name, and in the sweep at `provide` (source and image alike; the prelude's root names at boot) — so `sig` is a declaration in every mode, placement is free (the tree-wide gate is gone), the stdlib image path is contracted, and a reload re-wraps; errors carry `:blame :caller | :callee`; `nest run`/`nest test` arm it (`0` opts out, a bundle never arms, `stdimage/build` refuses armed). Measuring it: every check ran TREE-WALKED (the machinery sat above its own macros in core.blsp — 600 µs a contracted call; now 3.5), `%type-alias` scanned every sig per non-base symbol (eleven base names were not interpreted; memoised), and **KI-178** — the JIT's inline `pair?` false on a range/seq-view since it was written. Prelude exempt under plain `1` (`nth` ×10 otherwise), `all` includes it. Residual `format_test` ×35 (`char-at` per char); module-boundary contracts recorded as the follow-up.

- **2026-09-21** — large-project scaling, item 2 (ADR-382, KI-179): `nest check` incremental for real. Measuring the doc's "unchanged re-check 16 s" from a cleared cache showed the ADR-119 cache hit only image → image — a user global's fingerprint fact is its DEF SITE, and a module from the project image had none (`F` vs `D<file>@<mtime>`), so the check after a cold build re-checked everything (154 s of 186 s) and so did the check after any edit (188 s). Three moves: the image carries def sites (`KIND_DEF_SITE`, the privacy-entry shape — also relights `source-location` / LSP go-to-def for imaged modules); an unchanged project REPLAYS its recorded lines without loading (keyed on the ADR-380 fingerprint + mode + `WALK_FLAGS`, now shared with ADR-371 through `%check-walk-flags`, + the listed files); the require graph and the lints' inputs no longer parse unchanged files (`%module-direct-requires` answers `:modules`, the index entry is v2). Also: `nest check FILE…` had never reused a verdict — relative keys against absolute ones. Rig, release: unchanged `nest check` **154 s / 15 s → 0.12 s, 118 MB** (a replay); one-function edit **188 s → 40 s**, of which 33 s is the image rebuild and 2.7 s the check (1 file re-checked); `nest check` over three listed files 9.3 s with 0 re-checked (4 s materialise + 4.6 s lints — the lints still scan every file); the require-graph parse 2.9 s → 0.04 s. Gate `nest::check_incremental`, sabotage-verified both ways. Left for the edit loop: the whole-image rebuild an edit still pays (30 s at 1 000 × 3k) — Finding 3.
- **2026-09-21** — "make 1000% sure we have stable ground": the merged tree's ARMED suite had four reds, and CI had been red for three commits. **KI-180**: `gui`'s handle registries were lazily `def`'d on first use — a check-then-define race that orphaned handles when two processes allocated at once (both `ui_test` reds; full suite only). Created at load; a 40-process guard. **KI-181**: an error raised in a contract shim's positionless code was reported at the CATCH site; `attach_vm_trace` now gives an untagged error the innermost positioned call site (non-tail: the caller's form; tail: the caller's caller). `vm_prim_error_pos_test` measured the thin-wrapper elision rather than the fused prim arm it guards — it calls `%table-has?` now, plus a `sig!`-forced shim case; `lazy_load_test`'s ADR-366 child runs unarmed. **CI**: `isolate_tests_run_alone` reads only the per-test `:isolated (test` spelling; the module-index test had it on the describe. Every guard sabotage-verified.
- **2026-09-23** — a checker false positive: hatch's `(when (web/audit/dev?) …)` warned "this test is always true" in every dev checkout. `dev?` returns `(def- *dev?* (web/env/dev?))`, read once at load; cross-file Gap A (`infer::global_value_ty`) typed the global by the literal it held in the CHECKER's process (`true` — `HATCH_ENV` unset), `dev?`'s inferred return became `true`, and the constant-condition lint proved the branch constant. The observation was a literal singleton, which is exactly the run-specific part. An observed value now contributes its KIND (`bool`, `int`, `string`), and an observed nil contributes nothing (the placeholder case — an unset env var reads nil too, whatever the name; before, only an earmuffed name escaped it). Messages read `got int` where they read `got 5`. Not done, on purpose: `is_earmuffed` reads the whole qualified spelling, so a module's `*global*` referenced cross-module (`mod/*x*`) is still typed — making it dynamic as well put ~10 `number`-vs-`int` strict findings into bedit (`(dec *width*)` and friends) for no soundness gain once nil is unknown. Gates in `check/tests/lints.rs` + `gradual_checks.rs` + `closure_inference.rs`, sabotage-verified. Residual, deliberately left: a truthy-kind global computed from the environment (a string set at check time, nil in production) can still prove a test constant.
---


## Recent — full entries

2026-11-05 (KI-313 fixed). Reproduced on CI at last, and the trigger was the cache, not the load:
once a full suite run has left its stdlib image in `~/.cache/brood`, the native-walk case alone
fails in 86% of runs; on a cache the suite never touched it passes every time, which is every
isolated loop anyone ran. The bail trace named two arms of `%vector-fold-walk`: the waiter
latched its copy, and a second copy the root had compiled, which had adopted the walk's native
code before the latch, blocked `late`'s worker. The latch is now the function's: each copy is
admitted before it can go native (adopting, or queueing its compile), and a latch takes every
admitted copy and refuses later ones (`RuntimeCode::suspend_latches`). The test also waits for
`late` before spawning `woken`, since a latch lands on exit and the two walks overlapped (48 of
15 548 failures). Guard `a_suspend_latch_reaches_every_copy_of_the_function`, red on CI with
the sweep removed; with the fix, 0 of 172 921 primed runs failed (two Diagnose runs, the
second on the final commits with no trace and four green full suites). Checked here: fmt, clippy, the
`a_suspend_latch` unit tests, `doc_refs`, `process_wide_statics`; the loops ran on CI only.

2026-11-05 (design pass item C). The "Coming from Clojure" table in `docs/language.md` has rows
for collection-first order and the single `->` pipe (no `->>`, ADR-308), `condp`'s subject-first
order, `else` (ADR-518), truthy failures (ADR-310), lexical `let` and per-process dynamic
bindings, keywords as the only callable data (ADR-165), and `()` being `nil`. Each row is written
as Brood's own design, with its reason, not as a gap with Clojure; the table's introduction now
says Brood is its own language. Then the two rough edges the rows exposed: `condp` written in the
other order now names the swap (a literal in the predicate slot is refused when the form expands;
any other non-function raises before the first test, instead of `cannot call non-function` with a
hint about `f(x)` syntax), and `->>`/`some->>`/`cond->>` carry a hint naming `->`, `$` and `cond->`.

2026-11-06 (ADR-617). A failure carries fields: `(failure/with {:status 404} "not found: " p)`,
read back with `fields` (already the way into a record). The kernel change is one optional
argument on `%failure` and a `%failure-fields` accessor; storage, printing, equality, messages
and the wire format already took any number of fields. On top of it the last two non-failure
encodings went: the HTTP clients (`request`, `fetch`, `post`, `request-on`) answer a transport
failure with a `failure` instead of a `{:status 0 :error …}` response — `failure-encoding-
cleanup.md` said `request-on` already did; it did not — and `registry-get-json` answers the
object or a failure carrying `:status`. `nest check --strict` then found 18 test reads and one
`package.blsp` read of a response that never asked whether there was one.

2026-11-06 (ADR-618). A macro's error is placed at the call. ADR-434 said it already was; it was
at the enclosing TOP-LEVEL form, because the compile pass expands the whole form first and the
expander's error had no position. `macroexpand` now roots the call and places an unpositioned
error there, which also covers an expansion the macro built (`match` → `match*`). `(reflect/
error-at form & parts)` places it at a sub-form, through an `:at` entry `%raise` strips; the
prelude's binding/clause checks use it, and `dotimes`/`dolist` moved onto pattern clauses. A
first cut also defaulted the position inside `macroexpand_1`; sabotaging it left every test
green (the loop already covered it), so it came out.

2026-11-06 (ADR-315, finished). A fold stops on a failed accumulator whatever it folds. Only
the list walk had the guard: a vector or range fold returned the failure but ran every step
after it, side effects included. The vector and range walks carry it now, and so do the counted
loops `range_fold_rewrite` writes for a `fold` with a literal `fn` — which is why the first test
still printed `1234` for a range after the walks were fixed. Guard: `failure_mechanisms_test`
"no step runs after the failure", with a literal and a named reducer over a list, a vector and
both directions of range (each guard sabotaged red).

2026-11-06 (ADR-619). One grammar for every `fn` head, one dispatch rule. Clauses run in
order, first match wins, arity and pattern clauses alike (`select_arm_by` is a `find` now, not
ADR-047's most-specific `max_by_key`), and a clause an earlier one shadows is refused — checked
in `lower_fn` and where arity arms are built, because a `fn` from a macro expanded inside its
own defining form never meets the compile pass (the first test of that site used `reflect/eval`,
which does, and passed with the check sabotaged). Every head takes `&optional` slots (`name`,
`(name default)`, `(pattern default)`), a pattern rest and a `:when` guard; `match`'s list
patterns take `&optional` too, a default computed once as a value rather than by duplicating
the success branch. Before flipping the rule a temporary audit compared both choices for every
arity-only `fn` in std, tests, examples and bedit: none differed. Found on the way: hygiene
renamed the names inside an `&optional` default in a macro template as if they were binders
(`` `(fn (a &optional (b (+ a 10))) …) `` raised `unbound symbol: +__733`, before this change
too), and resolution left a default's module-private call unqualified. And a single clause's
`:when` had never been a guard at runtime — the keyword and the guard ran as body forms — though
the checker read it as one; it now wraps the native body, so the checker keeps the parameters
(the first cut lowered it to `match*`, and `domains::a_clause_guard_constrains_the_argument`
caught the lost domain).

2026-11-06 (ADR-620). `()` stays `nil`. The checker flags a truthiness test whose type admits a
possibly-empty list beside a vector, map, set or string — the only place the asymmetry answers
differently by kind. No finding across std, tests, examples or bedit.

2026-11-06 (docs). Every doc read against the code at `e30b1cc6`, by reading and grep; `nest
doctest` over the 75 markdown files then found one failure, an ADR-617 example naming a `path`
it never defined. Thirteen finished notes moved to `archive/` (the two MCP serves keep their
URIs), with the as-built half of `node-connect.md` now in `distribution.md`. The handoff is the current picture again, 333 lines to 108, with its state notes and
perf threads moved unedited to `archive/perf-handoff.md`. The devlog's "Recent" had grown to 4 200
lines against its own rule: 241 entries through 2026-11-04 moved to the month files, no line lost
(`2026-11.md` is new). ROADMAP's design pass is marked done and its open items checked against
the code. `primitives.md` gained 233 unlisted primitives. Found on the way: `full.yml` had not completed a run since it replaced the Nightly on 2026-11-05.

2026-11-06 (KI-371, KI-372). The docs audit's one real bug: `brood-lsp`'s project file list called
a moved name and an empty default hid it, so cross-file references answered from open buffers. A
sweep of every Brood name embedded in Rust found no other. Then CI failed that push on a
retry-passed mesh test: one node's two links to a peer, registered in opposite orders by the two
ends, each closing the one the other kept. The first fix ordered such links by nonce; the first
`full.yml` showed it evicted live links, against a test that says in so many words they must not
be, and five looped runs had hidden it behind nextest's retries. The fix now is to not
make the second dial: gossip waits while a program's dial is under way. KI-373, the other reds in
that run, was a race in `http_keepalive_test`'s own server.

2026-11-06 (ADR-630). The editor toolkit and the frontends split along their seams, reviewed by
reading calls rather than `:use` clauses. `editor/buffer` is pure: the process is
`editor/buffer-server`, the disk `editor/buffer-file`, and spans of data over text
`editor/span-properties`. A thin client loads neither the daemon nor the loop (`editor/attach`,
`editor/serve-protocol`, `editor/frontend`), `editor/lexer` no longer loads the Brood highlighter
(`editor/line-cache`, and the `:syntax/*` faces in `editor/face`), and `editor/treesit` touches no
git or compiler (`editor/grammar-install`). In Rust, `builtins/gui` leaves `terminal/native.rs`
over a shared `builtins/display`, which is one reading of a face where there were three, and
`host/treesit` and the renderer split by what each part knows. Every public name that moved is in
the ledger. Found by reading on the way: three CSI scanners disagreed, and `ansi/render` took
letters only, so `ESC[3~` ate the text behind it; all of them now ask `ansi/csi-scan`.

2026-11-07 (KI-374, KI-375, KI-376). Getting the tree back to green. The per-push CI had been red
since `crash-report` landed unformatted, which also stopped the examples job before its corpora and
stress gates; those were clean. The `editor_web_test` flake, passed by retry on `d105a615`, was a
real race: `tabs` made its table on first use, so two first users could each make one, and a fresh
runtime under load lost an entry 19 times in 300. Reading `telemetry` for the same shape found a
second bug: `reset-metrics` swapped the table out from under the handlers holding it. `full.yml`'s
ASan failure was budget, not memory: the differential had passed at 1111 s of 1200 s the run before.

2026-11-07 (KI-377..380). A review of everything since v0.50.0, by area, each finding reproduced
before it was fixed. The editor split and the Rust moves came back clean, which was the expected
risk ruled out. The new features did not: `redact` knew one spelling of a secret, and `nest move`
rewrote locals and could lose the definition it moved. Fixing the second put the pattern grammar
into `scope.rs` at last, so the LSP gains it as well; the fix's own test then found a third way to
lose the definition, through an absolute path. KI-372's fix was half of one: the hold covered gossip
arriving during a dial, not a dial already under way. `.brood_crash_dump` is bounded now too, after
reaching 183 MB in this checkout.

2026-11-08. Two playground reports, each read as a family. `(reduce strings string/->number)` said
`string/->number: expected int, got string ("1")`, which reads as if parsing "1" wanted an int: the
`expect_*` readers know the primitive and the value but not the parameter. A wrong-type error now
carries the rejected tag, and `call_native` names the one argument of that tag its registered `Sig`
rejects (`radix (argument 2) expected int, …`); a one-argument call, an ambiguous pair, or an error
raised under another name is left as it was. The unused-parameter lint fired on
`(fn ((acc x) acc))` and never on `(fn (acc x) acc)`, the same function; both spellings now go
through one check. Reading for the same shape found three more: a typed parameter was checked under
its spelling (`position:int`, never readable), a parameter read by a later `&optional` default
counted as unused, and a `fn` inside a map or set literal was never linted. Then the rest of the
binding forms: only a plain symbol in `let`/`letrec` had ever been reported, because a destructured
`let`, `match`, `receive`, `catch`, the loop forms and the `if-let` family all lower to synthetic
lets the main lint exempts. A surface pass now reads each as written, by the one pattern grammar
(pins, quotes, `or`/`and`/`bytes`/`record`, map `:or` defaults; a repeated name is a read). Its
first finds included `fold-for` accumulators the body never read. Roughly 1300 binders across brood
and bedit took the `_` prefix.

2026-11-08. What a new project tells its agent. `nest new`'s `CLAUDE.md` named the MCP tools
`reflect/eval` and `reflect/load`, which a rename wave had made of the tools `eval` and `load`;
`mcp.blsp`'s own docs had the same rewrite in a dozen places. The `brood-task` prompt named nine of
the server's twenty-four tools and told a project's agent to read and append to `incarnations.md`,
a note about developing Brood that the project does not have; the server also served that note and
two archived ones. The prompt and the `writing-brood` skill now name every tool, and a test in
`crates/nest/tests/mcp.rs` fails when a listed tool is missing from either. It caught the prompt
missing `abilities` on its first run.

2026-11-08 (ADR-638). A playground report about reverse Polish: `(((x y & rest) "+") …)` raised
`cannot call non-function: nil` at the guard. The pattern compiler walks the argument list with
`first`/`rest`, inside the binders the user's pattern names, so a variable called `rest` captured
the walk; `first`, `pair?`, `nil?`, `vector?`, `get` and `contains?` did the same, in `match`,
pattern `fn`, destructuring `let` and `receive`. `/name` now means the root binding under any
local: the compile pass renames a local that would capture an escape, and lazily expanded code
reads the escape from the global table. Reading for the same shape found eight more prelude code
builders emitting bare root names, outside a gate that scanned only `defmacro`; the gate now
scans every prelude function. The error itself named only the value, so a local callee is now
named on every tier, JIT included, with a hint when it shadows a root function. Generated
pattern code is located at its pattern, and the playground shows where in the form an error was
raised and its hint.
A review of the same shape afterwards found eight more capture sites (gen's `defserver`,
`string/interp`, `next-impl`, `defability`, and the Rust fold and linmap rewrites, where a
module's own `type-of` leaked the live in-place table), position loss in the static-quasiquote
pass and five rebuilding macros, and `seq`'s collection check throwing a bare string. All fixed;
what remains is listed in `todo.md`.
The follow-ups the review left, same day: the fold rewrites step aside in a module that
defines `fold`/`get`/`+`/…; an expansion that is the user's own form keeps its position; an
unbound name in argument position reports at its call; an error inside std reports at the
program's call and names the library function; `sort`/`take`/`assoc`/`apply`/`string/join`
name themselves; library code calling a non-function gets an argument-order hint; a pattern
function names itself and calls an arity mismatch one; eight thrown strings became located
error maps; and the `check` builtin reads resolved code, so a `/vector?` guard narrows.

2026-11-08 (ADR-633). A bare type name in a `sig` means its own module's type. hatch's
`(sig parse-body (conn -> conn))` over its record `conn` failed its contract under `nest test`:
`%type-alias` looked `conn` up as an alias across every module first and found `store-postgres`'s
`(deftype conn …)`. A declaration is now scoped where it is stored (`builtins/type_scope.rs`):
names its module declares, or the one module it `:use`s, are written qualified, a name declared
later in the module rescopes it, and a changed `sig` rebuilds its shim. The checker resolves in
the same order (`annot::scoped_ty`). `%declared-sig` shows the declaration as written. Checked
here: `tests/type_scope_test`, `contract`, `contract_memo`, `record`, `introspection`, `docs`,
`modules`, the checker's `types::` unit tests; the full suite on CI.

2026-11-08. `string/break-opportunities`: where a line may break, by UAX #14, over
`unicode-linebreak` (already in the tree under cosmic-text). bedit's word wrap broke after an
ASCII space or else anywhere, so CJK was cut mid-run and a `」` could start a line (its audit's
row 20). A Rust builtin because the line-break class table is Unicode data, as the grapheme and
normalisation tables are. Checked here: `tests/strings_test`, `doc_examples`.

2026-11-08 (ADR-587 addendum). `editor/frontend/display-available?` is false in an ssh login on
every Unix, as it was on macOS: bedit run over ssh with X forwarded tried to open a window and
died when the forwarding failed. The rule moved into `session-display?`, pure over the OS and an
environment function. Checked here: `tests/term_display_test`.

2026-11-08 (ADR-635). A runtime that dies on SIGSEGV, SIGBUS, SIGILL, SIGFPE or SIGABRT writes
a record under `$XDG_STATE_HOME/brood/crashes/` from its signal handler, prepared at startup so
the handler only formats integers and calls `open`/`write`; `crash-report/previous-crashes`
reads it at the next start (bedit's report-bug, row 27 of its audit). The panic hook now keeps
the last panic's message for it, so an abort after a panic is named. Checked here:
`tests/crash_report_test` (a child killed with SIGSEGV, a second child reading the record), by
hand with SIGABRT; the unit test of the literal escaping.

2026-11-08 (ADR-636). A display fallback reaches the app as `[:display-degraded {:what :reason}]`:
the GPU target not starting (CPU painter), a font not installed or not readable, grey text, vsync
that cannot be turned off. Fonts are registered before the first window, so one reported with no
window open waits for the next one opened. bedit can now say why its text looks wrong. Checked
here: `tests/gui_display_degraded_test` under the offscreen painter, `gui_display_lost_test`.

2026-11-08 (ADR-637). Regex escapes now read as other engines read them: `\n \t \r \f \v`, and the
hex forms `\xHH`, `\x{…}`, `\uHHHH`, `\u{…}`. The old reading, where an escaped letter was the
letter, was documented and consistent, and it still broke two patterns in the tree, each carried
over from another dialect: `std/tool/grammar.blsp`'s `[ \t]*` and bedit's `[^…\n]`. It had also
broken a redaction rule written during KI-377. The set parser reads an escaped character as one
character now, so it can end a range (`[\x00-\x7F]`, `[\--/]`). Before, an escaped range end was
dropped, or became the range's backslash. Four Fowler cases moved off the divergence list, and the
list's both-ways check proves they now agree.

2026-11-08 (ADR-299 refinement). A checker verdict no longer depends on which modules happen to be
loaded through the `ordered` cover. A same-file function whose inferred return is a registry
cover (`ordered`, `numeric`) is now re-typed under each call's arguments, as one returning `number`
already was. `(< i n)` makes a returned index `ordered`, and once `datetime` is in scope that cover
also holds its records. So when the function also escaped as a value, an int caller's
`(+ acc (digits xs 0 9))` warned. `test` loading `datetime` reddened `count_nth_inline_test`, and
its `check-allow` is gone. Checked here: `declared_vs_curated::a_cover_return_is_specialized_under_the_call_like_a_number_return`
(red with the fix disabled), the `types::` unit tests, CI's two checker gates, `sig_adoption` and
`checker_pass_agreement`.

2026-11-08 (ADR-335 addendum). A boot with no stdlib image now loads the same modules as an
imaged boot. With no image, the runtime reads an embedded std module's macros from its baked-in
source (its top-level `defmacro` forms, `derive::index_embedded_kinds`), so a function head into
`file`, `path`, `datetime` and the rest is deferred to first use, as the image's kind index already
allowed. `defrecord`'s generated docstring joins with `%string-join`, so expanding a record no
longer loads `string`. `(io/puts …)` now leaves `(io)` loaded on both boots, where a source boot
loaded eight modules. `STATE_DUMP`'s hand-kept preload list is gone. Checked here:
`std_macro_kinds_match_the_loaded_modules` (red with the scan broken), `artifact_matrix` in all
four cells, `make test` (2319 passed), `nest test` imaged and with no image (8227 each), the
contracts suite from source, both checker gates and clippy. `make smoke-bedit` reds one test in
bedit's suite, and the same flake reds on the c03d6a4e binary too (`userkeys_test.blsp:122`,
order-dependent).

2026-11-09 (ADR-633 addendum). An imaged start now reads a declared sig back as written.
`(sig cmd (model any -> model))` is stored with `model` scoped to the module that declares it
(`bedit/model/model`), and `reflect/declared-signature` makes the name bare again through the
declaring module's `(:use …)` list. Only evaluating the module header recorded that list, and a
startup image never evaluates it, so a module that was materialised, or whose sigs came from the
root section before it loaded, answered the scoped spelling. bedit's M-x showed
`bedit/model/model any → bedit/model/model` beside every command. Its marginalia test
(`minibuffer_commands_test.blsp:558`) failed 8 of 8 on its own, and in the full suite whenever no
earlier test had loaded `commands` from source. The image now carries each module's uses as a
`KIND_USES` entry, on the same rule as the sigs (every module's in the root section, a named
section's own), and restores them as `%refer` records them. Image format v9, prelude image v6.
Checked here: `startup_image::an_imaged_start_reads_a_declared_sig_back_as_written` (red with the
restore disabled), and bedit's minibuffer test 6 of 6.

2026-11-09. `responsive_process_test`'s FIFO case no longer depends on when the reading process
starts. The shell slept 100 ms and then opened the FIFO, so the read was held only if the reader
was already waiting by then. A process started late under load read instantly and was not
reported. The shell now opens the FIFO first (`exec 3>`, which waits for the reader), then holds
the write end for 100 ms before writing. With a 300 ms delay injected before the reader, the old
form fails (`facts` = `[]`) and the new one passes. An empty read (`text` = `""`) seen once on
2026-11-08 did not reproduce on current binaries in about 250 runs, idle, 8-way parallel, beside
a full suite and with every core busy.

2026-11-09 (KI-380). `nest check` now flags an `&optional` default that names a later parameter.
`(defn f (a &optional (b later) (later 1)) b)` raised `unbound symbol: later` at `(f 1)`, and the
checker walked the default in the body's scope, where every parameter is bound. Each default is
now walked in the enclosing scope plus the parameters before it, with their body types
(`check_param_defaults`). A global that a later parameter shadows stays visible, as at runtime.
Only a `(name default)` form after `&optional` counts as a default, so a destructuring clause head
is no longer read as one. CI's two checker gates stay at zero. Guard:
`scope_and_guards::an_optional_default_sees_only_the_parameters_before_it` (red with the body's
scope put back). KI-370 is still on watch: its warning is strict mode's own, so the sighting ran
strict or read `(nth pids k)` as precise. The check cache does not carry it across modes.

2026-11-09. Opened the road to 1.0. `docs/brood-among-lisps.md` places Brood among Common Lisp,
Scheme/Racket, Clojure, Janet, Fennel, LFE and Emacs Lisp, and lists what a Lisper will look for
and not find, with the ADR behind each absence. ADR-673 (proposed) drafts the compatibility
promise: what it covers, the surfaces that are versioned, the deprecation rule and "a new lint is
not a break", with four decisions left to the owner. `docs/road-to-1.0.md` is the checklist:
the promise, the mechanism it needs (a lock-file version, structured warning severities, a
versioned handshake, deprecating CLI flags), a docs truth pass, platforms, evidence, and spending
the remaining breaks in 0.5x. One finding from applying the freeze test: open thread 6 ("reduce
before adding") removes forms, so it must be decided before 1.0, not after.

2026-11-10. ADR-673 is accepted. Distributed nodes link within one `major.minor`; this is the
narrow promise, and widening it later is a relaxation. A project opts into new lints through a
`project.blsp` key. Nothing is carved out as `:beta`: everything public is covered at 1.0, and
the release candidates (`rc.0` onward) are where the surface settles. The minimum time for a
deprecation is deferred until closer to 1.0.

2026-11-10 (ADR-674). Reduce before adding, stage 1. `doseq` now walks `for`'s bindings as
`fold-for` does, with a nil accumulator, instead of building `for`'s list and discarding it:
368 ms against 560 at tier 2 (3M iterations over a table put), 951 against 1333 at tier 1;
`dotimes` is 328 and 716, a gap left to the range fold. `dotimes`, `dolist`, `unless` and
`match*` are deprecated: each still works, and `nest check` warns at each use. A macro's
deprecation had warned nowhere, because the checker reads expanded code, so
`types/check/deprecated_macros.rs` walks the unexpanded forms for it. `nest format --migrate`
(`std/tool/migrate.blsp`, over the lossless CST) rewrites the four forms. It migrated 69 files
in std and the tests; the Rust tests' embedded Brood was rewritten by hand. One trap on the way:
the first run of the migration also renamed the `match*` alias's own `defmacro` head, so
`%match` was defined as a macro expanding to itself, and the source boot hit the expansion cap
in `try`. The migration now rewrites only a call. `match*` became `%match`, the engine's internal
name; the compile pass emits `/%match`. Guard: `tests/reduce_forms_test.blsp`, whose warning test
goes red with the new pass disabled.

2026-11-10 (ADR-685). Property testing shrinks. `check-property` stopped at its first
counterexample and printed it whole. The new DEV module `property` (`std/tool/property.blsp`)
has generators (`int`, `bool`, `elements`, `one-of`, `frequency`, `tuple`, `vector-of`,
`map-of`, `character`, `string`, `string-of`, `fmap`, `bind`, `such-that`, `from-rng`) that draw
every random decision as one integer of a recorded choice sequence, and a shrinker that
deletes, zeroes and lowers those integers and replays the generator, keeping a candidate that
still fails and consumed a shortlex-smaller sequence (Hypothesis's design). `check-property`
takes a generator now and fails with the shrunk value, the original draw and the failing
trial's seed, which `{:seed S}` or `nest test --seed S` replays as trial 1; the start seed is
`--seed`'s when given, else 1. `tests/prng_test.blsp` moved to `property/from-rng`. Guards:
`tests/property_test.blsp`, 23 executed docstring examples. bedit's first users are its undo
and save round-trip properties.

2026-11-10. `diff/unified` prints a real unified diff. It took edit ops and a context count it
ignored, and printed the ops with no headers, so bedit's package review hand-printed hunks from
`line-hunks`. It now takes two texts and `{:context :from-label :to-label}` and returns what
`diff -u` prints: `---`/`+++`, `@@ -a,b +c,d @@` hunks with `:context` lines (3 by default),
hunks whose context would meet merged, an empty side counted `-0,0` from the line before it, and
`\ No newline at end of file` after a last line without one (a newline added or removed at the
end is a change, which `line-hunks` alone does not report). `diff/apply-unified` applies one
file's diff to a text. Guard: `tests/diff_test.blsp`, with two properties over the `property`
module (ADR-685): `apply-unified a (unified a b)` is `b`, and every hunk header counts its body.

2026-11-10 (ADR-686). A picture is a display op. `(editor/display/image row col w h source
opts)` → `[:image …]`: PNG / JPEG bytes (or an `image-thumb` map) in a cell block, painted at the
window's full pixel resolution by the CPU, GPU and offscreen painters, and in half-block cells by
the terminal, so an app emits one op for both. `:fit` takes CSS's `object-fit` words, `:align`
`:center` or `:top-left`. The decode is cached by content (`host/picture.rs`, BLAKE3 of the bytes,
256 MB), so a frame repainting the same page hashes and decodes nothing; each window keeps the
picture resampled per drawn size, and the GPU target uploads it once per size and draws it texel
for pixel. The bounded decoder moved from `builtins/image.rs` to `host/picture.rs`, which both
share. Prompted by bedit's PDF doc-view, whose half-block pages were unreadable. Guards: the
offscreen test that one-pixel stripes survive (red with the arm disabled), the terminal's
half-block test, and `tests/gui_test.blsp` through `gui/render-frame`.
2026-11-10 (ADR-695). The picture op's follow-ups. A terminal that speaks the kitty graphics
protocol (asked at `term-enter`: a graphics query then DA1; `BROOD_TERM_GRAPHICS=kitty|cells`
decides without asking) shows an `[:image …]` at its pixels: resampled to the cells' pixels,
cropped, sent once as PNG under an image id and placed per frame, deleted and re-placed as the
frame changes, freed on leave; cells stay the fallback. A window resamples a new size on a worker
thread and paints a nearest-neighbour stand-in until it lands (`PicturesLanded`), so a resize no
longer resamples on the GUI thread; the offscreen painter stays synchronous. A bytes value of
16 KiB or more crosses a node link whole once and by its digest after — mirrored LRU ledgers in
the link's writer and reader, so a thin client's frames carry a page's bytes once (protocol v13; a
v12 node no longer links). `SharedBlob` keeps its BLAKE3 digest, so a repainted picture value is
not rehashed. Sixel left out (no ids: re-sent whenever a cell under it changes). Guards: the
graphics, shared-bytes and picture unit tests, the decoder's APC case, and a two-node
`distribution` test sending one large value four times.
2026-11-10. The tree-walker differential (`BROOD_TIER=0`) had two reds on `main`; the weekly run's
other reds from 2026-11-08 no longer reproduce (`make gcstress-all` clean, 352 files). (1) A
macro's error fell inside the macro's own definition at tier 0. ADR-618 places an expander's
error at the call unless `reflect/error-at` names a sub-form, but the tree-walker runs the
expander as frames of its own, and the error picked up the position of the expander body's tail
(`needs-pair`'s `if`, line 22 of the test file) on the way out; the compiled tiers attach none.
`%raise` now marks a position that came from `:at` (`LispError::pos_from_at`), and both expander
boundaries (the compile pass's `macroexpand` and the tree-walker's `Expand` frame, for a macro
expanded when a function defined before it runs) replace any other position with the call's.
Guard: `macro_error_position_test`'s run-time-expansion case, red at tier 0 with the frame's half
removed (`[2 28]`, inside the macro). It was red on the commit before ADR-674 as well. (2)
`memory_pressure`'s fast-allocating loop asserted the soft-limit message's exact prefix; at tier
0 the error names the Brood function that was allocating first. The loop stopped at the soft
limit in both; the assertion now reads the limit's error wherever it lands.

2026-11-10 (ADR-685 addendum). Property generators lean on edges. One random choice in 8 is
drawn from its bound's edges (0, 1, the bound, bound − 1, and `character`'s NUL, U+D7FF, U+E000,
U+10FFFF), one collection flag in 8 stops the collection, and sizes grow from small to full by
the halfway trial. Only the random half of a draw changes, so shrinking and replay are as they
were; a failure now reports its `:size` with its seed. `x ≠ 0` over ±1,000,000 used to pass 100
trials; it now fails within them on every seed tried. Guard: `tests/property_test.blsp`.

2026-11-10 (ADR-687). The three largest std files split along layers the rest does not call back
into. `package.blsp` 2 316 → 1 688 lines, with `package-manifest` (`nest add` / `remove`) and
`package-publish` (`search`, `publish`, `release`, `key-gen`, `bump-version`) over it;
`test.blsp` 1 991 → 1 770, with `test-select` (selector parsing, filtering, sharding, ordering,
`label`); `buffer.blsp` 2 334 → 2 106, with `editor/undo-region` (`undo-in-region`). Every moved
line was checked to land in exactly one file. Moved public names keep their spelling under the new
module and are in the rename ledger; bedit's one caller of `undo-in-region` moved with it. Found on
the way and fixed: the checker read `(:use-internals m :only […])` as a refer-all of `m`'s publics
(the runtime refers just the names, privates included), so a private named there was "unbound"
and `:only []` referred everything; the grant now goes ahead of an `:only` refer, as the runtime
emits it. Guard: `use_internals_only_refers_exactly_the_names_privates_included`, red with the
`:only` arm off.
Same day: KI-381 fixed (an equal-connector duplicate link keeps the one each end opened first, so
both ends agree), and the Nightly's AddressSanitizer reds (a leaked box in a `fatal_signal` test;
ASan turning a vetted grammar's SIGSEGV into "exited 1"). KI-382 filed: under ASan a dozen JIT tier
assertions fail the suite's first try and pass its retry.
2026-11-10 (ADR-696, ADR-588 addendum). **`os/pipeline` and `os/spawn-pipeline`**: children joined
by OS pipes, each stage's stdout the next one's stdin, the bytes never entering the runtime. A stage
is an argument vector or `{:argv :cwd :env :raw-args}`; the answer is `os/cmd`'s plus `:stages`, its
`:exit` bash's `pipefail`. `os/cmd` is now a pipeline of one: one runner (`run_stages` over
`host::subprocess::spawn_chain`) carries the timeout, the caller-killed kill (ADR-514), the
dirty-blocked wait and the responsive report (ADR-517). The spawned form is one subprocess handle
whose upstream stages ride the last stage's registry slot, so close / signal / owner death / reap
reach them all. Prompted by bedit's `/ssh:` copy between machines, which had to run `sh -c "ssh A
cat X | ssh B sh R"` and could not see a failing `cat`. **`sudo` drops `-p ""`**: sudo-rs before
0.2.5 (Ubuntu 24.04's 0.2.2) refuses `-p`, so a local `/sudo::` needing a password failed there;
the empty prompt now goes through `SUDO_PROMPT`, and the `[sudo: authenticate] Password:` an old
sudo-rs prints regardless is stripped from what a failure reports. Guards:
`tests/os_pipeline_test.blsp`, `tests/sudo_test.blsp`'s old-sudo-rs stand-in.
2026-11-10. The weekly run's ASan reds. (1) Sixteen JIT cases bailed with
`deopt-thrash-latched:native-depth-exceeded` on CI's runner only: the native prologue's stack
guard compares this frame's address against `Heap::jit_stack_limit`, an absolute address stamped
where the native nest began, so a frame on another stack (a `stacker` segment a walker grew into,
which the ASan build's 1 MiB red zone makes common; a stamp a fast entry did not refresh) tripped
it with megabytes to spare, deopted, and latched off native after sixteen. Not reproduced here;
fixed by construction. A trip now calls `brood_rt_stack_recheck`, which re-stamps for the stack the
frame is on and deopts only on a real shortage; the stamp reads the stack pointer (`psm`) instead
of a local's address, which ASan may move off the stack. Guards: two unit tests in
`jit_runtime::support` (a stale limit is re-stamped and runs on; a stack inside the margin still
has no room), each red under its sabotage; `make tier-audit` clean. (2) `grammar_vet`'s crashing
grammar exited 1 under ASan, whose own SIGSEGV handler caught the crash, so the vetting read a
refusal: the vetting child runs with ASan's signal handlers off. (3) A real `reload` bug the ASan
harness surfaced: `on-change` read the watched file's baseline mtime inside the spawned watcher,
whenever it got a worker, so an edit saved in between became the baseline and was never reloaded.
It is read before the spawn now; the test dates the file 2020 and edits at once (red 10 of 10 with
the old spawn). The JIT failures did not reproduce under ASan here, through `nest test` or the
harness, so CI's next weekly run is the confirmation.

2026-11-10. Four more tools for the kernel (docs/testing.md has the table): `make shuttle` — a
Shuttle model of the scheduler's park/spawn handshake and steal ownership, each property with a
kept sabotage test that Shuttle must fail; `make miri` over the kernel modules whose `unsafe` Miri
can run (value, alloc, map_champ, table, slabs, roots_buf, small_map: clean; `table` runs its
portable page release under Miri, which does not model `MADV_DONTNEED`); `make mutants` for
cargo-mutants on one file; `make rr-hunt` to record a test under rr chaos mode until it fails.
`full.yml` runs shuttle beside loom and Miri as its own job. rr is not installed on the desktop.

2026-11-10 (ADR-697). **`file/read-link`, `file/symlink`, `file/chmod`.** `file/stat` reported
`:symlink?` and `:mode` and nothing could change them or read a link's target, so bedit's dired
could not show `-> target` and its writable dired could not redirect a link or edit permissions;
an installer could not set `:exec?`. `read-link` answers the stored target or nil (missing, not a
link); `symlink` and `chmod` answer nil or a failure saying why (a taken name, a missing file,
Windows' missing symlink privilege), and `{:replace true}` replaces atomically through a temp link
renamed over (a real directory refused). Windows: `symlink_dir` / `symlink_file` by the target's
type, Developer Mode named in the failure; `chmod` sets or clears the read-only attribute from the
owner-write bit. All three report under the responsive flag (ADR-517). Guards: `file_test`'s new
block (sabotaged red: replace as plain create, chmod as a no-op), `platform_test`'s portable cases
for CI's Windows job, `filesystem.rs` unit tests.

2026-11-10. **ASan's suite-exit leak was the grammar marks a re-load orphaned.** With the JIT
bails gone, the weekly ASan job's last red was `brood_suite_passes` exiting non-zero on
LeakSanitizer (~1.1 KB in 11 allocations, the same in the run before it, hidden behind those 16
failures). Symbolized locally: every allocation was a grammar's `ForeignCode` mark from
`vet::build_mark`. A mark is leaked on purpose (a parse on another thread may still hold it), but
one a re-load replaced in `GRAMMAR_MARKS`, or one built for a load that then failed, had nothing
pointing at it, and LeakSanitizer reports exactly that. `GRAMMAR_MARKS` now also keeps every mark
built, so each stays reachable for the process's life, as the libraries do. Reproduced in seconds
on the ASan `brood`: `tests/tree_sitter_test.blsp` passed 8/8 and exited 1 with 1137 bytes
leaked; with the fix it exits 0 with no report.

2026-11-11 (ADR-698, road-to-1.0 §B3). Every checker warning carries a category (30, the names
`check-allow` takes where it had one), and `nest check` decides what gates from the category,
not from the message text. Advisory by default: `:non-tail-recursion`, `:gave-up`,
`:deprecated`, `:beta`. A project moves categories with `:check {:advisory […] :gating […]
:allow […]}` in `project.blsp`, and a module silences one for its file with a `(:check-allow …)`
header clause. Each printed warning ends with its category. Breaking: the structured check maps
gain `:category` and `:text`, `check-file-deps` returns maps, and the check cache is v5.

2026-11-11 (ADR-699, road-to-1.0 §B4). The dist handshake opens with the Brood `major.minor`
after the magic (wire v14), and a node of another minor is refused at both ends naming both
versions, before any key. The v10 fallback (ADR-492) went with it: v10 runtimes are older
minors, which ADR-673 §3 refuses. Breaking: a v13 node does not link with a v14 one, and
`BROOD_DIST_V10` is now `BROOD_DIST_VERSION`.

2026-11-11 (road-to-1.0 §B1, §B2). The lock writer already stamped `:version 1`, but the reader
ignored it, and a lock it could not make sense of read as absent, so `nest fetch` would
re-resolve and overwrite a newer Brood's lock. Now a newer format is refused naming both, an
unversioned lock reads as format 1, and a file that is not a `(lock …)` form is refused. An
unknown `project.blsp` key was silently ignored; it now warns once per command (one command
sets the project up twice) and the project still loads. `docs/packages.md`'s lock example
showed a `:brood-version` the writer never wrote; removed.

2026-11-11 (ADR-674 stage 2, road-to-1.0 §F). `dotimes`, `dolist`, `unless` and `match*` are
removed, with every special case of their names in the kernel (the keyword table and so the
editor grammars and LSP, the hygiene and template-escape binder shapes, the checker's
exhaustiveness, guard-effect, unused-binder and syntactic-keyword lists, the param-domain and
`when`-typing branches) and in std (the formatter's header table, the spy walker's form set).
Each is in the rename ledger, so the runtime's and the checker's unbound message name the
replacement. `dolist` → `doseq` is a true rename, so `nest check --fix-renames` applies it; the
other three change shape and are ledgered as call shapes (a target with a space), which
`--fix-renames` already names and leaves to a human (ADR-433), so it cannot turn `(unless t x)`
into `(when t x)`. A Rust test pins that the three stay call shapes. The migration went with
the forms: `std/tool/migrate.blsp`, `format/project-migrate` and `nest format --migrate` are
deleted, and the deprecated-macro pass no longer appends a pointer to it; the pass itself stays
(it is generic), and `tests/reduce_forms_test.blsp` now drives it with a deprecated macro the
test defines. Brood itself needed no migration beyond that test file (stage 1 had done it).
`docs/bare-names.md` drops to 188.

2026-11-11 (road-to-1.0 §B5, §B7). A `nest` flag can be retired gently: `{:deprecated
"0.52.0" :use "--new"}` in the command table keeps the old spelling working, prints
"'--old' is deprecated since 0.52.0 — use '--new'" on stderr, hands the command its value under
the new name, marks it in `--help` and leaves it out of completion. And a code keeps its
`:kind`: `error_codes::KINDS` declares each code's, and `crates/lisp/tests/error_code_kinds.rs`
freezes the shipped rows, checks `docs/error-codes.md` against them and checks real raises.
Also: `cpu_time_test` read a worker's CPU time before the quantum that did the work was booked
(CI, run 42981945904); it now waits for the figure under a deadline.

2026-11-11 (road-to-1.0 §A, §B6). ADR-713 restates ADR-170's freeze list as it stands at 1.0,
each row checked by evaluating the refused form: ratios and multiple dispatch dropped (shipped),
"nominal types" restated after ADR-542, continuations added. Two refusals raised from an
internal and now name the function called: `(contains? [1 2] 1)` said `%map-get: …`, and
`(map "ab" f)` said `first: …` (`%defseq` now walks `%fold-source`, as `fold` does). No name in
`std/` is `:beta` any more; the editor now shows a beta mark in hover and completion, and hover
shows a deprecation, which only completion and `nest doc` did.

2026-11-11 (ADR-714, road-to-1.0 §D). A release builds six targets through one script
(`scripts/ci/release-build.sh`, since the Windows runner has no `make`), adding Windows x86_64
and static musl x86_64, and publishes beside each toolchain the lean runtime its `nest` embeds,
every file with a `.sha256`. `nest release --target T` downloads the runtime it lacks from the
release matching its version (`project-release/fetch-runtime`, over the package manager's
`fetch-bytes`, now public), refuses one whose digest differs, and keeps it under
`runtimes/v<version>/T/`. `install.sh` now refuses an unchecked download (a missing sidecar
used to install anyway) and picks the musl build where there is no glibc; `install.ps1` is the
Windows one-liner; `nest update-brood` asks the binary what it is (`system/target`, new)
rather than `uname`. `release.yml` gained a dry run, and a manual run for a tag builds the tag
(it built main's head). hive serves `/install.ps1` once deployed.

2026-11-12. **A callee reached only through native links never took its inlined upgrade.** The
two-stage tiering queues an arm's inlined (or re-lowered) body and swaps it in from
`jit_tier_in_frame`'s slow path, but native-to-native calls (the IR's `FastLink` mirror,
`jit_dispatch_call`'s native path, a higher-order callback's native entry) enter the code
without it. An arm re-tiered after a reset and then called only from a native caller was
linked at once and never queued its upgrade; one whose upgrade landed after it was linked
never swapped it in. rr chaos runs caught both states in
`an_unrelated_def_does_not_cost_a_leaf_derivation_its_inlined_body`, the once-only timeout
watch item. Every linker now asks `needs_tier_entry` first (an upgrade not queued yet, or
waiting to be swapped in) and leaves such a call to the driver, which does the work and
settles the arm. While an upgrade compiles, linking stays allowed, so a spawn storm keeps its
links. A landing bumps `INLINE_LANDED`, and each process clears its links to arms waiting for
the swap on its next driver entry. `a_callee_reached_only_through_native_links_still_gets_its_inlined_upgrade`
forces the reset and fails in each of rr's two states with the matching half of the fix
sabotaged.
The bug was live on a benchmark row: `json`'s `num-end`, `int-end` and `frac-end` never
swapped in their inlined bodies, and now do. `make ab` reads `json` +5% because it pins every
row to one CPU, where the background compiler now builds those three upgrades. The worker
thread runs about 3% fewer instructions, and unpinned the row is 0.4% faster. `make ab-vm` is
flat.
2026-11-12 (ADR-716, road-to-1.0 §F). The surface pass's first batch: about 40 public names that
broke a rule an earlier ADR set are renamed or removed, each one ledgered. Breaks: conversions
take the arrow (`text/string->`, `path/->file-uri`), bangs go from names that do not raise
(`registry/put`), aliases go (`agent/start-link` for `{:link true}`, `delete-buffer`,
`io/fn-port`, `seq/but-last`, `nest --jobs`, `nest test --doc`), and pairs are spelled alike
(`trim-left`, `free-texture`, `stop-debugger`, `table/contains?`, `stream/each`, `--out`,
`:format-width`, `ansi/color`). Two bugs surfaced on the way: `eval-server` and bedit called
the private `test/r-ms` by its qualified name (now the public `test/result-ms`), and the new
`agent/start` option read `(get options :link)` inside a module where `get` is `agent/get`,
which sent a message to the options map. agent_test caught it, and the `:link` test fails with
the option ignored.

2026-11-12 (ADR-717, ADR-718, road-to-1.0 §F). `regex` and `fuzzy` take the subject first, with
every call in brood and bedit read by hand, since a swapped pattern and subject raise nothing.
The audit now counts `pattern`/`query`/`rules` as subjects, and `audit_test` names
`regex/split` when its old order is restored. Then the duplicates: `bytes/length`,
`text/length` and `table/count` give way to `count`; `decimal/number->` gives way to
`decimal/of`, which settles a real disagreement on floats; `concat` becomes `append` in
`bytes` and `stream`; and 47 settings drop their doubled prefix, 31 of them going private.
That rename found `eval-server` binding its own `*test-formatter*`, which the test runner
never read.

2026-11-12 (ADR-718, KI-383, KI-384). The rest of the surface pass. `string/length` goes for
`count`: about 1,100 sites in brood and 700 in bedit, and the primitive is `%string-length`
internally. 19 private settings lose their doubled prefix. `(seq/drop-last xs 1)` gets
`seq/but-last`'s checker precision back. `refer_excluded_all` again excludes every `fuzzy`
public. CI's bedit smoke found the cost of shortening: bedit's unqualified
`(defdyn *indent-width* nil)` declares a root name, which then took over lineedit's private
`*indent-width*` whenever std loaded from source (in the checker: `nil` not assignable to
`int`). That collision and coverage's `*targets*` are renamed out of reach. The general hazard
is KI-383, whose fix (an unqualified `defdyn` in a module is module-scoped) waits on a
decision. Moving to `count` widened what the checker infers for parameters that only
`string/length` had pinned to string, in `package-git-tag-version` and the dectest
helpers; those leaves now declare `string`. KI-384 records a contracts-only checker
difference in bedit's terminal.blsp.

2026-11-12. **The checker now honours a typed parameter in a private helper passed as a value.**
The same `string/length` → `count` rename was done twice in parallel; the merge kept the
upstream one whole. What it left: the parameters that only `string/length` had pinned to string
widened because the return inference for a private helper with no caller-derived types
(one passed as a value: `(map xs helper)`) bound each parameter to its body's demand alone and
ignored a declared type, so declaring `w:string` did not help. It now meets each parameter with
its declaration as well as with the caller-derived type. The loaded-function path a
cross-module caller reads (`infer_sig`) had the same gap and gets the same meet; hatch's
`trim-if-needed` was the live case. Guards:
`a_typed_parameter_bounds_the_return_of_a_private_helper_used_as_a_value` and
`a_loaded_typed_function_returns_within_its_declared_parameter`, each red with its meet
removed. Also filed KI-385: `nest check --fix-renames` is not scope-aware and rewrote hatch's
local `name` bindings to `node/name`.

2026-11-12. **The unused-binder lint reads a binder list as data.** Bringing the downstream
projects up to date turned up `unused pattern binding: if` in pong2: since parameter and
binding lists are lists (ADR-512), the lint's walk read `(let (match (get m :a) match (if …))
…)`'s binding list as a `match` form, and would read `(fn (catch e) …)`'s parameters as a
`catch`. A form's binding or parameter list is now walked only for the expressions in it.
Guard: `unused_let_binding_lint`'s binder-list cases, red with the skip disabled; the `catch`
case warns on the binary from before the fix.

2026-11-12 (KI-385, KI-386, KI-387). `nest check --fix-renames` rewrites only the places the
checker reported (`codemod/cst-rename-at-text`), not every symbol spelled like the stale name,
so a parameter, `let` binder or pattern variable of that spelling is left alone. The checker
reports an unbound reference at the innermost form holding it, after expansion, and never
reports a local: in a reported form the direct children spelled the name are renamed, a
macro-moved reference is renamed when it is the only one below, and anything else is printed
`by hand:`. A form headed by a name still unbound after the renames is left for a human, since
the checker reads an unresolved macro's binders as references (hatch's `defhtml` in a test that
does not import it). Replaying hatch's ADR-716/718 migration from `5eb6cd5` now reproduces the
hand-fixed result.

The replay also found four stale `bytes/concat` calls in hatch's `websocket.blsp` that no check
had reported, and two checker bugs behind them. KI-386: the caller-derived pass seeds only live
candidates, but each round derived every function with a site, so a public function called only
by itself took its parameter's type from its own self-call, `(if y … (f y))` typing `y`
nil|false and leaving the then branch dead and unchecked. KI-387: `check_if` skipped a branch it
judged dead, and "dead" rests on inferred types, so every unbound name behind such a branch went
unreported. A dead branch is now walked for its unbound names only. Guards:
`fix_renames_leaves_a_local_spelled_like_the_renamed_name_alone`,
`a_self_call_does_not_make_the_branch_beside_it_dead` and
`an_unbound_name_in_a_branch_typed_dead_is_still_reported`, each red with its fix removed.
std/, tests/, examples/ and every downstream repo still check clean.

2026-11-12 (the 0.43 → 0.51 slowdown). The refreshed Brood column read most rows 3–8% slower
than at 0.43 and `regex` 34%. Instruction counts (images verified `:live` on both arms: a
bisect's image builds evict the baseline's, which then boots from source at five times the
cost) put it at a fixed per-run cost plus a per-call one, and three causes accounted for most
of it. (1) The run pre-flight replays the modules its walk loaded. Since `os/user-name` began
calling `seq/find`, any program reading `os/env` replayed `seq`, `map` and `table` (~15M
instructions), and a program spelling a prelude name such as `seq/lmap` replayed `seq` (~10M).
A hit now replays only the modules the program would load itself
(`cli_support::run_check_referenced_modules`). (2) A keyword call `(:k m)` took the generic
call path, which the JIT refuses (`call-mediated-boxed`), at ~2000 instructions a call over
`(get m :k)`; `regex-opts-pattern` reads `(:fold? opts)` on every match. It now compiles to
`get`'s `MapGet` probe with `%keyword-get` (the keyword's own rule) as the fallback, and
`apply_keyword` no longer prints the keyword on every call. (3) Every `&optional` arm took
`push_frame`; a frame whose omitted optionals all default to nil is just the args then nil,
which every fast frame builds, so those calls now take them (`frame_is_args_then_nil`). The
JIT's inline fast frame nils nothing and leaves the optionals to the caller, so the fast-link
mirror admits only a call that supplies every optional to an arm with no flag slot
(`frame_is_exactly_args`); the first cut gated it on the broader rule and thirteen std modules
failed to load at tier 2 in release, which every test missed because the test profile compiles
that path out and every whole-library load swallows a failing module.
`scripts/load-every-module.blsp` now runs in CI's release job, and `every_module_loads.rs` on the
test build. `regex`'s `opts` default to nil, and `MapGet` answers a nil receiver inline (a nil
`opts` otherwise deopted until its arm latched off the JIT). Measured against 0.43 after:
`pipeline` +5.1% (was +22%), `regex` +18% (was +32%), `strings` +6% (was +15%), `reduce` +10.7%
(was +19%), most of the remaining rows within the startup growth, which is +11.7M instructions
(8660 std bindings against 6859). `json` (+13%) and `base64` (+15%) are not yet explained.
Guards: `a_hit_replays_only_the_modules_the_program_names`, the keyword-call semantics check at
every tier, `an_optional_arm_takes_a_fast_frame_only_when_nothing_omitted_needs_a_default`,
`optional_defaults_test`'s hot-call case and the load-every-module gate, each red with its
change undone where it can be.

2026-11-12 (KI-388, KI-389, ADR-720). **A drain a process's data pinned never ended, and the
process walked its whole heap while it waited.** bedit was slow to type into, and its slow-turn
log blamed functions that do nothing. perf on a build with symbols placed it: 33% of the
performance cores' samples in the drain's Phase-2 probe (`seed_phase2_and_walk`) and 25% in
`memmove` under the `realloc` of the `Vec` that probe filled with every value in the heap. The
editor's loop holds its model for the session, the model held closures and strings from
before an aging, and so the drain stayed open and the loop re-walked the heap every 64
reports. Now a dirty process copies its pins out at its next collection (a parked one, from
the inspector) through one forwarding map per drain, so a copy is the handle the migrated
global holds and `=` still sees one function. The probe reads cells in place. Reading the
walk turned up KI-389: it passed over strings, numbers, ropes and ranges of the draining
generation, and keyed the cells it had read by index alone, across slabs that each count from
0. Either could ack a process clean that still held the generation about to be freed. `dev/gc-stats` now
reports `:runtime-aged` and `:runtime-draining`. Written on the desktop. The guards are
**not yet run or sabotage-verified**: that is for CI and the test machine, before KI-388/389
close.

2026-11-13 (KI-383, ADR-722). **A module's `defdyn` is the module's own; no name is ambient.**
An unqualified `defdyn` in any module used to declare a ROOT name, so a downstream module's
`(defdyn *indent-width* …)` took over lineedit's private setting. Now `defdyn` qualifies its
head like `def` (`%def-name`, which `defonce` already used), `binding` resolves the names it
quotes at expansion time (`%resolve-name`), and `/name` heads define root names (the REPL's
`/*1`…`/*e`, eval-server's `/*spy-sink*`). `is_ambient` is gone from the resolver, pre-scan,
import table and template escape. A bare definition head naming a root or imported dynamic
variable is refused with the fix in the message, because it used to set that variable and
would otherwise quietly define a new one. The unused-`let` lint's shadow exemption learned the
module-qualified globals. bedit's migration (44 `:only` imports, `/*spy-sink*`, and cape's
cross-module write, which the checker then flagged as a lost-update race and which now goes
through `complete-add-auto-trigger!`), brood-life's and mur-forge's tests. Guards in
`syntax_finalization_test` and `modules_test`, each red with its half undone.

2026-11-13 (KI-390). **A one-file `nest test` on hatch, 220 ms → 100 ms.** Asked whether startup
needs a compiler: measured first, and nothing in the cycle was slow code. The bare binary boots in
10 ms; the rest was work the run did not need. (1) **KI-390**: the project image never carried a
dependency module the app names by its short name. A uniquely-named dep module loads at root by
basename (`(:alias repo)` binds `repo/…`), while `project-module-carried?` asked only
`*module-files*`, whose keys are rooted (`store/repo`), so the `repo` section was dropped at write
time and every imaged run loaded `store`'s five modules from source (~100 ms). The existing
dependency case spelled the module rooted, which is why it never saw it. (2) `nest test FILE`
installed the image the tooling way, materialising every section; it installs it lazily now, as
`nest run` does, so a file pays for the modules it reaches (hatch's 70-module image: 88 → 38 ms
for the project load, peak 42 → 29 MB). (3) The check cache's week-old sweep ran on every process
that touched it: 2 067 entries on this machine, 18 ms of every run, more than the file's tests
took. It runs once a day now, from a stamp file's mtime. What remains, one file on hatch: ~20 ms to
reach `nest/main`, ~25 ms materialising the tool modules (`package`, `project-image`, `test`) from
the std image, 23 ms of tests, ~10 ms for config and the image install. Old and new binaries give
identical results naming every test file of hatch, mur-forge, mail, store, s3, observe, pong and
brood-life. Guards: `startup_image::a_dependency_module_named_by_its_short_name_is_imaged`,
`startup_image::a_named_test_file_materialises_only_what_it_reaches`,
`check_cache_prune::the_check_cache_is_swept_once_a_day_not_on_every_run` (both directions), each
red with its change undone.

2026-11-13 (ADR-724). **`nest test --watch`.** After the startup fixes above a one-file run is
~100 ms and the tests ~25, and the remainder is fixed cost a fresh process pays: reaching
`nest/main`, the tool modules, the project's setup. Not slow code, so a compiler would not touch it.
The watch pays it once. One loop polls the source and test files' mtimes; a change
re-evaluates the changed sources (`reload/reload-file`, now public and shared with the
per-file reloader) and reruns the named files, or the test files whose require-closure reaches
the change. A changed macro re-evaluates the files that expanded it, since late binding does not
reach an expansion. The kernel's "re-eval them" note is silenced for exactly that reload. A broken save is reported
and runs nothing, and a cycle that raises is reported without ending the watch. A rerun on the test's
projects takes 1–2 ms. Guard `nest::test_watch`, driving a live session: a breaking edit reads
red and runs the one affected file, the fix reads green, a macro edit reaches its caller, and
a broken save is survived. Four sabotages went red: no reload, every test file rerun, no
macro dependents, a broken save escaping the loop.

2026-11-13 (KI-384). **`nest check` read a contracted function's result from its shim.** With
contracts armed a `sig`'d global holds the checking shim, and the checker inferred results,
arms and arity from that, so `os/shell-spawn-pty` returned `any`; bedit's terminal narrowed it
with `vector?`, threaded it through a precisely typed state map, and `os/write` saw `(not (nil
| vector | false))`. The checker now reads the original under the uncontracted alias
(`deps::obs_function`). Guard `check_contracts_agree`, red with the shim read back.

2026-11-13 (KI-391). **A `sig` deleted from a project module kept applying.** The project
image's root section carried every declared sig, so the partial rebuild, which reloads an
edited module from source but always restores the root, brought the deleted `sig` back and
wrote it into the new image. The root now leaves each named section's sigs and uses to that
section. Found when bedit kept warning about a `sig` that was no longer in its source. Guard
in `check_incremental`, red with the old root.

2026-11-13 (KI-392). `file_lock_test` failed in every full-suite CI job and passed alone.
`file/unlock` released by dropping the `File`, but a `flock` lock lives on the open file
description, which a child mid-spawn shares from fork to exec, so the lock outlived the close
whenever another test was starting a program. `file/locked?`'s shared probe had the same window
and could refuse the next `file/lock`. Both release with `LOCK_UN` now. Reproduced at 315 of
3000 cycles with four spawners, then 0 of 9000. The guard runs 1500 cycles beside spawners and
went red 3/3 with each release removed on its own.

2026-11-13 (KI-393). The bedit smoke's doctest gate was the last red. A docstring example ran
`(binding (vcsproc/*vcs-entry-output-max-lines* 2) …)` at root inside bedit, and `binding`'s
expansion-time `%resolve-name` (ADR-722) did not root the short qualifier the way every other
reference at root does: the same example's call spelled `vcsproc/…` worked. `%resolve-name`
roots at root now. bedit's example was also qualified (`de751fd`), which a project's doctest
needs either way since a docstring is evaluated outside its module. Guard: `nest eval` in a
project, red with the rooting removed.

2026-11-14 (KI-394). **`bound?` answers for an imaged module not yet materialised.** Since a
named `nest test FILE` installs the project image lazily, a module the file never reaches stays
on disk, and `bound?` (an `env_get`) called its names unbound while every reference found them:
bedit's menu and Ctrl+wheel zoom tests failed on each warm run and passed after an edit, since
that run rebuilt from source. `bound?` now roots a short project spelling and materialises the
module's image section when the installed image carries one; a module the image does not carry
is still not loaded. Guard in `startup_image`, red on the warm run with the old `bound?`.

2026-11-14 (review of the day's work). Three independent reviews of ADR-722, KI-384/391/394
and bedit's changes. Fixed: a template's `binding` names are pinned to a root binding like a
call head (a root macro's `*print-length*` rebound a caller's own `m/*print-length*`);
`defonce` computes its name at expansion; an ambiguously imported dynamic is refused as a
bare head and is an import clash in `binding`; `binding` of a non-symbol says so; KI-391's
named sections take sigs by exact module, not prefix (`web` carried `web/admin`'s);
`obs_function` reads `shim_original`, so root and `sig!` names count, and specialisation and
the purity walk use it; `bound?` never raises and does not wait on another process's load;
`pane-leaf-paths` ends on a tree with a hole (it ran a process out of memory). Stale
"ambient" wording removed from std comments, scaffold's project notes and docs. Each new
guard red with its change undone.

2026-11-14 (dependencies and Rust 1.100). `cargo update` (51 compatible updates) on the new
stable 1.100, and `rust-version` raised 1.97 → 1.100 deliberately, to adopt what 1.98-1.100
stabilised across the kernel and the Rust tests: `from_utf8_lossy_owned` at 88 sites,
`trim_prefix`/`trim_suffix`/`strip_circumfix` 21, `LocalKey::update` 16, `map_or_default` 44,
`Vec::from_fn` 9, `Path::is_empty` 5, a `DropGuard` for the VM's top-level guard,
`fs::set_times` for `file/set-mtime` (three per-platform versions and an `unsafe` libc block
gone) and `format_into` in the signal-safe crash writer. Cargo's new `unused_dependencies`
lint caught mimalloc unused under `--all-features`: `system-alloc` was a feature, and features
only add; it is `--cfg brood_system_alloc` now, which also drops mimalloc's C build from the
sanitizer runs. `num-bigint` held at 0.4 (its consumers have not moved). Downstream: sqlite's
component on rusqlite 0.42 / wit-bindgen 0.63 (SQLite 3.54.1), mur's lock updated,
zubr-relay on wasm-bindgen 0.2.130. Windows-only edits compile first on CI.

2026-11-14 (ADR-725). **Inference read off function types, both ways.** Read Elixir's type
series (to v1.21's "inference, narrowing and reverse arrows") against the checker; probed
fifteen shapes and closed every gap the probe named. A user predicate is now an inferred type
guard — `Sig` gained `guard_else`, so a predicate states what a truthy and what a falsy result
prove (`(and (int? x) (pos? x))`: `int` and nothing), read off its body tail's branch scopes,
settled after the return fixpoint so a predicate built on a later one narrows; a declared
`(is T)` is checked against it. Reverse arrows in the domain walk: `(math/rem (negate x) 2)`
over `(and (int -> int) (float -> float))` types `x : int` — part of the signature, so a caller
in another module sees it. A parameter whose uses conflict is reported at the definition. A
`let`-bound test of any shape carries its facts (`Ctx::cond_facts`), `(not X)` swaps X's
branches, and an `if` used as a test proves what both paths agree on. A guard on `(get m :k)`
narrows a name bound from it; a false `contains?` over a known map reads `nil`; `(= (count x)
n)` false drops the length-`n` alternatives. `match` clauses are unreachable by type, not only
by duplicate literal. The If-T narrowing benchmark is ported (`check/tests/if_t_benchmark.rs`):
13/13 accepts silent, 11/13 rejects reported (two strict-only), two silent by the gradual
reading of an unannotated value (pinned). One design choice made in the run: the never-true lint
judges stated guards only, after two `refute` tests read as dead code. An independent review of
the diff found five false positives (an `or` over a one-sided guard, an `or` pattern past the
widening cap, `refute` through an alias, downstream `Num` impls, a raising first form) plus one
pre-existing (a hand-written chain's binder); all fixed and pinned. A before/after `nest check`
of twelve downstream projects surfaced a pre-existing index false positive the sharper
narrowing exposed twice (`(nth xs (- n 2))` under `(>= n 3)`), fixed in the `nth` rule.
Nineteen sabotages, each red. `nest check` over `std/` + `tests/` + `examples/` zero in both
modes, no slower.

2026-11-16 (a live form's type, derived where it ran). bedit's live buffer showed `calc :
(any -> any)` for `(defn calc (exp) (to-number exp))` under a `to-number` typed `(string ->
number)`. The hint was derived in the editor's process, which never ran the earlier form, so
the callee was an unknown global. `eval-server`'s reply now carries `:type`
(`eval-server/derived-type`), derived in the session after the form runs; bedit's
`liveeval/value-hint` prefers it. Inside a module it was still `any`:
`reflect/source-signatures` read its text as a root file, so a bare call to the module's own
function missed `mod/to-number`. It now reads under the current compile context, as
`check-string-here` does (`types::check::source_signatures_here`). The same lookup broke the
LSP's effective-type inlay hints and its declare-sig action in every module file: the capture
names a definition `mod/f` and both matched the def site's token `f` whole. They match the last
segment too. Guards: `tests/eval_server_test.blsp` § "a reply's :type is derived in the
session" (both cases red before), the LSP's `a_defn_inside_a_module_gets_its_type_too` and
`declares_the_signature_of_a_defn_inside_a_module`, and bedit's playground test.

2026-11-16 (types read as they are written). The fix above left bedit showing `calc :
(string -> number)` beside `: int[0..]`: definitions came from `source-signatures` in the type
grammar, expressions from `expr-type` in the checker's display form, which no source can hold.
Both `expr-type`'s and `type-signature`'s docstrings already promised the grammar. Decided with
the owner: what a person reads must paste. `Ty`/`Sig::to_source_or_display` is the grammar,
falling back to the display form only for a type with no spelling (a macro or native member);
`signature_string` (so `type-signature`, hover, `nest doc`, MCP `lookup`), `%expr-type`, the
inlay hints and completion's field detail go through it. Diagnostics keep the display form.
`audit/sig-params` parsed the display string by hand (a paren matcher, a comma splitter aware of
`<…>` and `{…}`, a marker stripper); it now reads the signature with the reader, three helpers
gone.

2026-11-16 (checker). **A manifest or config file is data, not a program with an unbound
head.** `~/.config/brood/config.blsp`, `project.blsp`, the lockfiles and bedit's init config are
one `(head :key value …)` form each, read as data (`settings/read-form`, the manifest reader);
opened in an editor, the checker read them as code and reported `unbound symbol: config` on a
correct file. A whole file whose one form is a call to an unbound name over keyword/value pairs
is now not checked: evaluated, it would fail on its first symbol, so no program means it. A REPL
line of the same shape is still checked (it is evaluated), and so is a call that is not pairs
(`(prnt "hi")`) or a second form. Also: the missing-token error of `nest publish` named a setting
that does not exist (`:package/registry-token`; it is `:registry-token`). Guards in
`check/tests/lints.rs`, the data-file one red with the rule off.

2026-11-16 (settings, ADR-428 addendum). **A config file's mistakes are said while it is open.**
The checker now passes over a config file, so nothing flagged `:package/registry-token` in
nest's config until nest next loaded it. A settings group declares its file
(`settings/declare-file`), and `settings/file-diagnostics` places each unknown key, bad value
or unreadable text at its line; nest's user config and bedit's init.blsp declare theirs, and
bedit checks a declared buffer that way. Guards: `std_settings_test` "declare-file,
file-diagnostics" (red with `file-claim` matching nothing) and bedit's modes_test "the init
file is checked against bedit's settings" (red without its declaration).

2026-11-16 (checker, ADR-725 follow-up). **The `nth` special case became a bound on the index's
base; the `and`/`or` unification was measured and not kept.** (1) A count alias is
`n - 1 < (count xs)`, an index reads as base + offset (negative too), and a `let` of an offset
carries its base's bounds — so `(let (last (dec n)) (nth xs last))`, `(+ n -1)` and an offset
of an offset read as elements; `count_less_step` is gone. Sabotage-verified (the let case red
without offset propagation, the inline case red without the count alias's own bound).
+0.9% instructions on the strict corpus check. (2) Reading every `and`/`or` as "a one-binding
`let` used as a test" in place of the shape readers worked — eleven tests pinned it — but cost
+22% instructions on the strict corpus check, +9% after a fast path for the chain shape: a
`branch_scopes` per link where the readers read one guard. Not worth it for a cleanup with no
bug behind it; reverted. Kept from it: a regression test for an `or` whose scope arrives dead
(a binding at the fixpoint's `never`), which the attempt broke at a caller-derived site in
mur-forge.

2026-11-16 (ADR-726). **A window that keeps the display's time and the desktop's look.** From a
study of bedit beside Ptyxis on GNOME 50 (one 144 Hz panel, two 60 Hz): the coast and the
particles step once a refresh of the window's monitor instead of every 12 / 16 ms (judder on
60 Hz, a cap of 83 on 144); paints are paced by the compositor (`pre_present_notify`), at once
when idle and once a refresh in a burst; `[:resize]` goes only for a new grid; a GPU frame
skipped on a swapchain timeout is painted again; the installed fonts are scanned in the
background after the first frame, not in the paint that first needs a fallback glyph.
`gui/desktop-preferences` reads GNOME (one `gsettings` run) or KDE for the colour scheme,
reduced motion, the text rendering (`automatic` read as GTK 4 draws it: grayscale, slight,
sRGB) and the caret blink. `proc/priority-pending?`, a display's `:input-pending?` and
`editor/ui/ui-input-pending?` let work inside a turn stop for a key. Not run on the desktop:
every test of this lands on CI.

2026-11-16 (KI-396). **`editor/face`'s registry survives its own load.** bedit's Org headings
lost their faces 5 runs in 6 under `BROOD_NO_STDIMAGE=1`: the project image restores every
registry, the faces bedit registered among them, and with std from source `editor/face` loaded
after that, its `(defdyn *faces* {})` resetting the table. `defonce` now, as `editor/layers`
was (ADR-218), and `tests/registry_declare_test.blsp` checks every std module declares the
registries it writes through a registry op that way.

2026-11-16 (ADR-727). **A process collects as it parks when its next collection is near.** The
live typing probe showed bedit's young collections (6–23 ms) landing inside keys: 5 per two
rounds, the whole p99. A parking process now collects when the young generation is past three
quarters of its trigger, in the gap between keys: collections inside a turn 5 → 0, p99 30 → 20 ms.

2026-11-16 (ADR-728). **`[:translate drow dcol ops]` moves a rendered piece by rows.** A memo
fragment was pinned to its screen row, so a scroll missed every row's. The GUI resolves the
block while it parses (a moved fragment shifted natively, an unmoved one last frame's), the
harvest resolves it for a flattened frame, and `ui-memo-at` lets a row be keyed by its line.

2026-11-16 (ADR-729). **`reflect/scan-bracket-partner`.** The show-paren's char-at walks cost
1.7–2 ms on every key next to a bracket; the partner is now read natively by the reader's lexer
from the bracket's top-level form (0.06–0.23 ms).

2026-11-16 (ADR-730). **Text hinted as GNOME hints it.** The window's glyphs were FreeType's
unhinted ones row for row (cosmic-text turns swash's hinting off); `gui/text-hinting` (`:auto`:
slight at 1×, none on HiDPI) now draws outlines through skrifa's light autohinter, which matches
FreeType's hintslight to the byte. `gui/follow-text-rendering` makes any app's text the desktop's.

2026-11-16 (ADR-731). **`editor/span-tree`.** Ascending spans as a persistent balanced tree of
relative items: carried through an edit in O(log n) (an insert before 10,000 spans 5.2 → 0.13
ms), clipped to a range in O(log n + k), tested against the vector code on random edit runs.

2026-11-16 (ADR-731 addendum). **A buffer's text properties are span trees.** Stored maps hold
trees, data maps (wire, splice log, `buffer-property-map`) vectors; a key at the top of 10,000
property spans 5.3 → 0.23 ms. `buffer-property-store` + `properties-in` read a range in
O(log n + k).

2026-11-17 (ADR-732). **Named regex groups.** `(?<name>…)` / `(?P<name>…)` capture as a numbered
group does and show up under a match's `:named` by keyword; a name used twice is the leftmost
group of that name that took part; `replace` templates read `${name}` and `${n}`. The engine is
untouched (it sees a plain `(`), and a pattern with no `(?<` in its text pays nothing.
Backreferences and lookaround stay out: neither has a linear engine.

2026-11-17 (ADR-420 follow-up). **An anonymous `fn`'s typed parameters are checked; types
shown as written.** A bug hunt over 0.53's checker found typed parameters on `fn` checked by
nothing (stripped, with a code comment saying so, against language.md): a typed lambda now
expands to `(%typed-fn 'SIG (fn …))`, which the checker reads as the lambda's declaration and
the compiler drops, so a typed `letrec` loop keeps its direct self-recursion (wrapped, it would
have fallen to the tree-walker). The same hunt fixed `type-signature` erasing a declaration's
type variables (`math/clamp` read `(any any any -> any)`) and `expr-type` binding `x:int` as a
variable named `x:int`. No new warning across the 21 downstream projects.

2026-11-17 (ADR-673 addendum). **The deprecation window's minimum time.** A deprecated name is
removed only at a major at least six months after the first release that warns about it, and
after at least one released minor that carries the warning. `full.yml` and `soak.yml` dispatched
on `583092b7b` as the release-candidate gate's first read.

2026-11-17 (ADR-733). **`url/resolve`.** A reference resolved against a base by RFC 3986 §5.2,
strict, over the RFC's own five-component split (`parse`'s map loses an empty authority and a
scheme without `//`). Every §5.4 example is a test; a relative base raises.

2026-11-17 (ADR-734). **A local shadows a macro.** The compile pass expanded every head naming a
macro, so `(let (when f) (when x))` ran the macro and dropped the local without a word. The
expander now keeps the lexical scope it walks (let, letrec, fn and defmacro parameters; a
macro's binders arrive because it expands first) and leaves a locally bound head a call; an
expander body runs with no locals. Binding `def do fn if let letrec quote quasiquote` fails
compilation. `nest check --strict` over std, tests and examples reads identically with the
scope on and off.

2026-11-17 (ADR-735). **A module that owns a root name says so.** A module's `(defn get …)`
silently changed every bare `get` in the file, and only a macro's name earned a warning a reader
never saw. Now it fails compilation unless the header declares `(:shadow get)`, for functions and
macros alike, through the resolve pass's existing error channel; private prelude names are
exempt (unreachable, so nothing is shadowed). std declares 47 shadows in 24 modules; tests that
built such modules in strings declare theirs, including the ones whose "no warning" assertions
would otherwise have passed vacuously on a compile error.

2026-11-17 (stress fuzzer hang). **A generated program's answer no longer depends on the clock.**
Full run 44054940405 sat silent for 95 minutes in `stress/fuzz_programs.blsp`. The generated
fan-in received with `(after 10000 -1)`: on a loaded runner the tree-walker missed the deadline,
counted −1 for one worker (seed 4 printed exactly 15·v − 1 against 16·v) and diverged. The
shrinker then re-ran five configs of up to 120 s each for up to 250 attempts. Generated
`receive`s carry no `after` now, since a lost message still fails through the per-program
`:timeout-ms`, and a shrink stops at ten minutes of wall clock. Before the fix, 4 lanes × 5
rounds flagged seed 4 in 15 of 20 runs and timed out a whole round; after it, 6 lanes × 5 rounds
agreed on all 25 seeds 30 times out of 30.

2026-11-17 (ADR-750). **An import spelled like a language name, used bare, is declared.** The
last shadow that only warned: `(:use version)` and a bare `(compare …)` called the import with a
stderr line. Now the bare use fails compilation unless the header says `(:shadow compare)`,
through ADR-735's clause and error channel, checked at the use like an import clash so an
unused import costs nothing. All 147 std modules load; three test headers declare theirs; the
downstream projects check clean apart from those still on a store release without ADR-735's
`(:shadow fields)` (hatch, mur-forge, store-postgres, sqlite's tests). sqlite's `quote` local,
refused since ADR-734, is `open-quote`.

2026-11-17 (error location). **A loaded module's compile error is located in the module.** A
qualified call head loads its module while the calling form expands (`require_qualified_head`),
and the expander boundary sends every position an expansion picks up to the call (ADR-618), so
a `let` binding `if` in `lazylib.blsp` was reported at the caller's `(lazylib/ok 1)`. A load
error that already has a file and line is now pinned (`pos_from_at` became `pos_pinned`, which
also covers `reflect/error-at`), and the checker's compile-error finding stays at the
referencing form, since a finding is a place in the checked file, with the module's
`file:line:col` in its message. Guard `crates/cli/tests/loaded_module_error_location.rs`, red
with either half removed. A `(:use …)` load was already right: it runs outside any expansion.

2026-11-17 (packages). **store 0.9.6 and store-postgres 0.10.3 published**, carrying the
`(:shadow …)` headers ADR-735 requires; hatch, mur-forge and sqlite moved to them, and sqlite's
`quote` local, refused since ADR-734, is `open-quote`. Moving sqlite's dev `store` found that
`nest fetch`/`update`/`tree` read `:dependencies` alone while setup locks the dev ones too:
a dev-only project locked nothing, and `update` dropped dev entries from a mixed lock. They
now read both (`package-locked-deps`); guard `crates/nest/tests/dev_dependencies_lock.rs`, red
with the helper back to production dependencies only.

2026-11-17 (ADR-751). **A call stack is as deep as memory allows; the non-tail lint is gone.**
Owner's thread 7, by design rather than by lint. The VM's 2^20 and the tree-walker's 2^19 frame
caps became a check every 4096 frames of the frames' bytes (plus grown native stack) against
the process's call-stack ceiling, a quarter of the memory the runtime may use or its
`:max-heap`. The three native re-entry points (`vm_apply`, the tree-walker's `eval` and
`apply_closure`) run through `crate::stack::reenter`, which continues on an 8 MiB heap-backed
segment inside the last 512 KiB instead of refusing, restoring the JIT's stack-limit stamp on
the way out. Without a memory limit the tree-walker's runaway (several KB of heap a level) hit
the address-space cap and aborted, so a runtime with no limit now takes a soft one from its
machine (3/4 of 3/4 of physical memory, at most half an address-space limit). Release build,
3 000 000 levels: plain 596 ms, through `try` 405 ms, through `&optional` 483 ms on the VM, all
three on the tree-walker; `map`/`fold` callback recursion stops cleanly at the 2 GB ceiling a
16 GB address-space cap gives (it carries native stack per level). The byte-budget guard
(`stack_budget`, `STACK_BASE`, `BROOD_STACK_BUDGET`) and the native headroom refusal are
deleted, as are the `:non-tail-recursion` lint, its category and 151 wrappers (a codemod that
removes the wrapper's open and matching close; audited that none held several forms outside
the top level). Guards: `tail_positions.rs` (a 64 MB `:max-heap` makes a non-tail loop fail
at the depth a tail loop passes; red with the ceiling check disabled), `tree_walker_frames.rs`,
`jit_deep_recursion_test.blsp` (2 000 000 levels complete in a spawned process).

2026-11-17 (ADR-751 follow-up). **The soft-limit probe reads the snapshot far from the
ceiling.** With every runtime now holding a soft limit, `make ab`'s `loop` read +3.1%, and
instruction counts named it: 1 188M against 1 152M with `BROOD_MEM_SOFT_LIMIT=0`. A native
loop's tick (`brood_rt_tick_n`) called `soft_limit_state`, which summed every allocator shard
each time. It now answers Clear from `APPROX_LIVE` below 7/8 of the ceiling, as the hard limit's
`hard_verdict` does, and a large allocation (which already summed the shards) leaves its exact
figure in the snapshot, so a heap growing by slab doublings is not judged stale (the two
`mem_limit.rs` soft-limit tests failed until it did). `loop` is back to 1 157M against the
base's 1 153M; `make ab-vm` read noise on every row. Also: the 8 GiB unknown-memory fallback
overflowed `usize` on wasm32 (the playground build; fixed upstream the same hour, 45486fcb3,
which saturates it); and `BEDIT_REF` moves to
bedit `8ad277e`, which dropped its `:non-tail-recursion` wrappers (the pinned bedit's strict
ratchet counted them as unknown categories) — `smoke-bedit` green, 5491 tests.


2026-11-17. **An error in a module that loads on first use names that module's line.** Compiling
`(other/thing 1)` asks whether the head is a macro, which loads `other` inside the expansion
boundary, and that boundary moves an expander's errors to the call (ADR-618): a type error on line
5 of `other.blsp` read `caller.blsp:3:3`. A load's error is now pinned (`pos_from_at` generalised
to `pos_pinned`), and the checker reports the calling form with the broken module's
`file:line:col` in the message (`crates/cli/tests/load_error_position.rs`). Same family: a std
module loaded from source in the middle of a namespace-less file credited its `defmodule` doc to
that file — `eval_string_inner` kept a hand-written copy of `NsLoadScope` that missed the registry
writer, which made `registry_retract_test` fail whenever std loaded from source. It uses
`NsLoadScope` now. The macOS build's `pipe2` (the terminal's resize wake pipe) is `pipe` + `fcntl`.
A review of the two days' work then fixed: in `vt`, a carriage return goes to the left margin
(a pane right of column 0 never scrolled on `\r\n`) and origin mode homes to the margins'
corner; a result check finished in place no longer skips the checks still owed under it
(`vm_run_bc`); `reflect/bound-value`'s default is rooted across the load; the resize signal
handler keeps `errno`; dead code (the resolve pass's warning queue, an unreachable arm, a
discarded `expect_int` error, a one-caller alias), stale docs and short names; and a regex test
that never reached the code it named, and contract tests that asserted only values, now assert
what their names say.
`std/settings` gains a `:retired` spec key: a setting that is gone tells a config that still sets
it what replaced it, is never applied, and is left out of `specs` and the default file — bedit's
`:welcome` is the first.

2026-11-17 (ADR-752, ADR-753). **`nest deps` and `defdelegate`**, for cutting a project into
contexts by name (`display` and its details `display/*`): the report lists references into
another context's detail and the contexts that reach each other; `defdelegate` writes a context's
API over its details in one line each.

2026-11-17. **A used module that does not load is the checker's finding, not a cascade of
`unbound symbol`.** bedit's live diagnostics run in a long-lived child; under an older runtime one
module stopped loading (it used a newer prelude macro), and every file using it reported each call
into it as unbound, an arity from whatever had loaded, nothing about the cause. `ensure_loaded`
discarded the load's error. A `(:use mod)` whose module is there but fails to load now reports
`(:use mod): mod does not load — file:line:col: message` at the clause, and that file's unbound
findings are dropped as the guesses they are (`tests/check_load_failure_test.blsp`).

2026-11-18 (KI-398, KI-399, KI-400). **The open follow-ups closed.** KI-399: every function a
module defined on the VM recorded no module (`Closure::module`, ADR-383) — `compile::run` and the
file runner's program thunk never set it, and every VM reader fell back to the qualified name —
so the startup image carried no module for any std function, and the tree-walker took the
contract module's helpers for user code. Both entries now credit the module being loaded, as the
tree-walker does; a shim's own tail call no longer replaces the user's call its frame remembers;
`contract_dispatch_test`'s counts name their engine. KI-400: a module's use of a name it
deprecated itself is never reported to it (the cached and fresh checks disagreed, since only one
loads the file). KI-398 was the test (its SIGCONT wait matched the screen from before, so one
correct whole repaint after both read as missing); found on the way, a resize taken while a draw
held the screen dropped its invalidation, now said on an atomic the draw takes. `GcBlockGuard`,
`GC_BLOCK` and `BROOD_TRACE_GCBLOCK` are removed: nothing read the depth since ADR-751.

2026-11-18. **A cold `nest check` loads each project module once.** Every package CI run of
`store` printed `[reload] macro store/query/from redefined`: the check's pre-flight
(`project-preload!`) required each module its files' headers name as the header spells it
(`query`), while the project's own load had registered it rooted (`store/query`, ADR-070), so
the short name was "not loaded" and the whole module loaded a second time — wasted work on every
cold check, and the hot-reload notice for each `defmacro`. The pre-flight now roots each name
with `%root-module-name`, as the header clauses do. Guard: `crates/nest/tests/check_cold_single_load.rs`.

2026-11-18. **A module from an image keeps its `(meta …)` facts.** The cold-check fix above
turned `check_warning_policy` red on CI: a deprecated call stopped being reported once the
project image existed. Materialising a section evaluates nothing, so the `%register-meta` a
`(meta …)` form emits never ran, and the image had no entry for what it records — privacy, the
def site and the uses had each been given one for the same reason, stability metadata had not.
The second, from-source load the pre-flight used to do re-ran the form and hid it. The image
now writes a `KIND_META` entry per name (`brood-image-v10`, `brood-prelude-image-v7`), and the
deferred second define pass keeps a name's meta as it keeps its privacy. Guard:
`crates/nest/tests/check_warning_policy.rs` (red with the write switched off). No std module
outside the prelude has a `(meta …)` today, so the image differential cannot see this yet.

2026-11-18. **Messages printed with `io/puts` carry one space, not two.** `io/puts` joins its
arguments with a space; the package, workspace and codemod messages were written as if it
concatenated (`"changed: " file` printed two spaces, `"bumped to v" version` printed
`v 0.9.7`). Guard: `blsp_dispatch`'s rename-module case reads the lines.

2026-11-18. **A module image section carries every side fact by construction.** The `meta` loss
above was the sixth bug of one shape: a fact that evaluating a definition records (privacy, def
site, `meta`, …) was not written by a section, so a module from an image came back without it.
The prelude image had been made complete by construction in ADR-320 (`FactKind::ALL` and
exhaustive matches); module sections still hand-wrote one entry kind per fact. Now a section
writes one `KIND_FACT` entry per fact `Heap::facts_about` reports, encoded by the prelude
journal's own payload codec, and replays it with `replay_fact`; the deferred define pass puts
back every fact a name carried, not just privacy and `meta`. A new fact kind fails to compile
until it is encoded, and module sections then carry it with nothing else to write
(`brood-image-v11`, `brood-prelude-image-v8`). Guard: `boot::image::section_fact_tests` gives one
name a fact of every kind and round-trips it; it also fails when a kind is added and not given
to the name. Sabotage: a section that drops `meta` reds it and `check_warning_policy`.

2026-11-18. **Two tree-walker timeouts waiting to happen, taken off the clock.** A sweep of the
test machine (every suite, fuzz, stress and soak gate, all clean) found two cases in `make
test-both`'s tree-walker run within 30 s of the 120 s default: `contracts_default` (87-97 s
side by side, 26-29 s solo) and `project_image_registries`' cold case (93.5 s, 31.5 s solo). Both
paid a stdlib image build at the tree-walker's speed (26.3 s against 10.0 s on the VM). Four
`contracts_default` cases now build their image on the VM, since they ask how a run enforces
contracts and the run keeps the ambient tier (8-19 s solo). The children case and the cold case
cannot: the image their run builds is what each guards, so each has a 240 s override in
`.config/nextest.toml` with the measurements.


2026-11-19. **A literal whose own space doubles `io/puts`'s separator is a `:suspicious`
finding.** `io/puts` and `io/write` join their arguments with one space, and 63 of 77
multi-argument calls rely on it, so the API stays. But the other shape kept coming back: 18
std messages fixed on 11-18, five more in `codemod`/`workspace` the lint found the next day,
the node examples, `language.md`, `brood-for-claude.md` and `io/puts`'s own docstring
(`(io/puts "count = " n)`). The checker now flags a string literal ending in exactly one space
before another argument, or starting with one after another; two or more spaces are layout and
an all-space literal is a separator, so neither fires. The docs, examples and the
writing-brood skill now say the writers space-join. Guard:
`scope_and_guards::a_literal_whose_own_space_doubles_the_writers_separator_is_flagged`, red with
the lint off. Every package, bedit, hive and mur-forge check clean under it.

2026-11-19. **`require-one` keeps taking the registered name.** The todo asked whether it should
root its own argument, since two bugs (KI-390, the cold check's double load) were a caller that
forgot `%root-module-name`. It should not: the toolchain requires std's `test`, `reload`,
`doctest` and `package-publish` while the project is the active package, and rooting there
would load a project's module of that name instead. Its docstring now says which name it takes
and why it does not root it.

2026-11-19. **The tree-walker runs on every push, on a sample.** The whole suite through
`BROOD_TIER=0` is full.yml's (~25 minutes), so KI-399 passed per-push CI and surfaced days later
in `make test-both`. `scripts/tree-walker-smoke.sh` runs fifteen files (the ones tree-walker-only
failures have shown up in, plus the core forms) in the contracts job, and first checks that
`BROOD_TIER=0` really selects the tree-walker (`%tree-walker?`), so it cannot quietly become a
second VM run.

2026-11-19. **Three checker false positives the demo apps' strict cleanup found, fixed.** Clearing
325 strict warnings across eleven apps left a residue the agents could not clear without
bending the code, and three of its causes were the checker's:
- **`(get m :k)` typed a parameter `countable`.** `get`'s own sig set the demand, where
  `(:k m)` sets none, so a function that hands its parameter back on one branch returned a
  positive `countable` and every `assoc` on its result was a strict finding (zubr, zubr-relay,
  brood-chat, swarm). A literal keyword key now demands what the keyword call does; a wrong
  receiver is still reported, since the walk re-checks the body at each call.
- **A field guard inside `and` narrowed nothing.** `layer_compound_facts` applied each
  conjunct's variable guard, never its path guard, so `(and (int? (get loop :began)) (int?
  now))` left the field a `number`. Each conjunct's path guard now narrows the then-branch.
  That exposed a fourth: a bare truthiness test of a field the checker cannot type narrowed it
  to "anything but nil or false", a positive type, and `error-message`'s `(and (map? e) (get e
  :message))` clause made that its return — bedit's `(first report)` after a `try` became a
  plain finding. Such a test now leaves an unknown subject unknown (`path_then_type`).
- **A caller-derived parameter's union reached every caller.** A private helper's flat return
  is typed under the union of all its callers' arguments, so `(env-or "A" nil)` made `(env-or
  "B" "b")` read `string | nil`. A call to a LEAF (no file global in its body, so no cycle)
  is re-typed under its own arguments; specialization has no fixpoint for mutual recursion,
  and re-typing a recursive decoder cut its `(rec X …)` to a fixed depth — the existing rec
  test caught that and is why the leaf rule exists.
Two reported cases were not false positives: `(nth lines i)` after `(>= i (count lines))` is
`nil` for a negative `i`, and `(+ unknown 1)` is a `number` by ADR-298's design. Guards, each
sabotage-verified: `a_parameter_read_by_get_with_a_keyword_types_as_a_keyword_read_does`,
`an_and_narrows_a_field_path_in_its_then_branch`,
`a_truthiness_test_of_an_unknown_field_leaves_it_unknown`,
`a_caller_derived_leaf_is_typed_under_each_calls_own_arguments`. Every package, bedit, hive,
mur-forge and app is plain-clean under the new checker.

2026-11-19. **The pattern grammar has one Rust reading, and four false positives went with
the old ones (ADR-755, ADR-756; KI-402..404).** Started from the open-threads audit: view
patterns (thread 8) would have had to be taught to about ten separate readers of pattern
syntax, and those readers had already drifted. `syntax/pattern.rs` is now the one Rust reading: `ListForm` for
the readers that rebuild or walk the CST, matched with no catch-all, and `Pattern` for the
checker. `crates/lisp/tests/pattern_grammar.rs` checks that `match.blsp`'s heads equal
`ListForm::NAMED` and that Rust's binders equal `%pattern-vars` over a corpus covering every
form. The drift was real: a clause-style `defn` reported "no clause accepts" for a record
passed to a map pattern, for `nil` passed to `(& r)`, and for bytes passed to a `(bytes …)`
pattern, all calls that run. The scope analysis bound an `&optional` default and a segment's
size, and the binding reader took `&optional` for a binder. A fourth false positive was not
the readers' fault: `(defn kx ((:a) 1) ((n) :when (int? n) n))` reported `int?: this can never
be true — n is :a`. The match compiler copies a short fall-through into each failure point,
and in one copy `n` really is `:a`. A "never" verdict is now judged over every copy
(`walk/every_copy.rs`). The compiler also refuses `&optional` in a vector pattern (it compiled
to a test against an unbound symbol and never matched) and anything after a record pattern's
field map (dropped silently). Each guard was sabotaged red. `nest check` over std/, tests/
and examples/ stays at zero warnings, plain and strict.

2026-11-19. **`map/shape-problems`, `text/after-line->char`, and a swap is one edit (ADR-760).**
Two small capabilities bedit kept hand-rolling. `map/shape-problems` checks a map against
`{:required :optional :check}` and answers problems as data (missing, unknown with a "did you
mean", invalid, not-a-map); `map/shape-problem->string` says one. The project manifest's
unknown-key warning now goes through it and suggests the near miss (`:dependecies` → did you
mean `:dependencies`?). `text/after-line->char` is the char just after a line, newline included
— the next line's start or the text's end — replacing bedit's seven copies of the branch on
`line-count`. Writing the suggestion showed `fuzzy/nearest` missed a transposed `:nmae`: its
Levenshtein distance counted a swap as two edits, so `edit-distance` is optimal string
alignment now.

2026-11-19. **`defbehaviour` is gone; a module contract is an ability (ADR-761).** ADR-168 kept
`defbehaviour` + `(:implements …)` for "a module with no dispatch value". Nothing anywhere
claimed one (hatch's two declarations were unclaimed and its live runtime held closures), and an
ability already enforces the contract — bodyless ops are required and the checker reports an
`impl` missing one — once the module defines a value to implement it for. Removed:
`std/protocol.blsp` (the prelude's last file outside `std/prelude/`), `*protocols*`,
`%register-protocol`, `reflect/behaviour-ops`, the `:implements` header clause (now refused
with a hint naming `defability`), the checker's behaviour pass and its `*protocols*` dep key,
the LSP's `:implements` goto/hover (`module_ref` now recognises module clauses only, and
`introspect::protocol_ops` is `ability_ops`, read off `*abilities*` alone). hatch moves its
live views onto `LiveModule` / `LiveComponentModule` abilities the same day. Guards:
`abilities.rs` "a module contract …" (missing op, arity mismatch, met contract), the
`modules_test` refusal.

2026-11-19. **A module contract is checked where it is implemented, across modules.** Moving
hatch's live views onto `LiveModule` showed the replacement for `defbehaviour` held only within
one file: the checker compared an `impl` only with a `defability` in the same file. Fixed with
it: an `impl` is checked against every loaded ability (`*abilities*`), per id rather than per
`impl` form (bedit splits an LSP request kind's ops across two modules); `impl` registers
under the ability's bare name, so a qualified `(impl web/session/SessionStore …)` dispatches;
`system/reload-defs` re-runs a top-level `impl`; each `sig` is qualified with its own module's
region, so two same-named records in one file keep their own types; `editor/ui`'s `Overlay`
declares provided ops instead of a hand-written `:default` impl. Guards in ADR-761, each
sabotage-verified. hatch's deliberately incomplete fixture view now draws the finding and
allows it.

2026-11-19. **The tree-sitter indenter reads a half-typed buffer (ADR-762).** bedit's corpus
types every sample a line at a time, and 163 lines landed wrong on the broken parse: an unclosed
`{` a level short, a `}` a level deep, keyword blocks by luck. The kernel now answers the tokens
before a point (`%tree-sitter-tokens`, skipping clean constructs), and `editor/treesit` matches
them as a stack: delimiters always, a language's keyword `:pairs`, `:clauses` (Elixir's `->`) and
`:modifiers` (Ruby's `x if y`) when its spec names them. Continuations add one level, the line
after a run goes back. Fontify drops the zero-width spans of MISSING nodes where they are made.
The corpus's typing gaps are 55 lines now, most of them `case` labels no electric word names.

2026-11-19. **Five capabilities bedit's corpus found missing.** `sexp/enclosing` descends through
reader-macro wrappers (ADR-763), so Common Lisp's backquoted macro body indents from its paren.
A Lisp dialect passes its docstring places, `:docs` (ADR-764): elisp's `defun` after its arglist,
`defvar` third. A face selector's `:has` asks for a child (ADR-765), so Rust's `///` paints as a
doc. `:blocks` takes a kind in a context (ADR-766), so Ruby's `rescue` body counts no extra level.
`:token-blocks` counts ADR-762's keyword stack on a clean parse (ADR-767), so HEEx's
`<% … do %>` blocks indent; a `:pairs` closer may be a named leaf's kind, and
`%tree-sitter-tokens` takes `all?`.

2026-11-19. **A release bundle launches lazily and carries its std modules (ADR-768).** Asking
why bedit starts slowly: `bedit --version` took ~0.6 s because the bundle materialised all 272
of its sections before `main`, and its std modules came from the user's stdlib cache — or from
source when no toolchain of exactly that stdlib had written one, 2.5× slower again. A launch
with an image now loads only what it reaches (the boot check and the image writer still load
everything); the image carries the std modules the app's load used, with their registries kept
in the root section; and the prelude preinstalls the bundle's section directory so its own boot
code materialises too. `--version` 0.60 → 0.20 s with or without a cache. `BROOD_IMAGE_TRACE`
reports sections in µs with facts, uses, deferred defines and a per-call total — the ms figures
had hidden most of the cost. Guard `an_imaged_bundle_launches_lazily_and_carries_its_std_modules`,
three halves sabotage-verified.

2026-11-19. **An image section spells each symbol once (ADR-769).** Measuring what was left of
bedit's launch: 336 000 symbol decodes, each a string allocation and an interner lookup, because
images reuse the node codec, which spells symbols by name. A section now carries a symbol table
and its values use indices; node links are unchanged. Decode 38 → 15.5 ms, images ~20% smaller
(bedit's 14.8 → 11.9 MB), `--version` ~0.18 s. Measured and not kept: promoting a section in one
call (the cost is the copy, not per-call overhead) and a cached `BROOD_TRACE_PROMOTE` read (no
change). Promote (~47 ms) is now the largest piece; building straight into the RUNTIME region is
GC-region work, left for the test machine.

2026-11-19. **A review of the day's indenter, test and std work.** The indent entries speak the
face selectors' language (ADR-766 amended): `:parent` a selector, a new `:not` in both (the
kernel's `Selector` too), `indent-entry-holds?` over the chain (the old name a deprecated
alias), `indent-problems` for a registration, and a `:spanned` dedent for Ruby's method-level
`else` and `begin`'s `end`. `:verbatim-from-start` names the kinds whose content begins at the
node (ADR-758 amended), `:continues` the continuation tokens (ADR-762 amended), and
`:token-blocks` backs out what a line's first keyword pops, clauses included, with `:middles`
named (ADR-767 amended; the HEEx `fn` limit documented). `:skip-unless`'s REASON cannot swallow
the body, and a describe does not nest (ADR-757 amended). `map/shape-problems` takes any key
collection and suggests by bare name; `text/after-line->char` takes `line-count`.

2026-11-19. **String patterns (ADR-770).** `(str "GET " path)` matches a string by its literal
ends — prefix, suffix, both, or the exact string — with at most one non-literal part, the slot,
matched against the middle. It lowers to the hand-written test (type, length floor, `%eq` on the
ends, one substring) and works in `match`, `fn` heads, refutable `let` and `receive`. The point
is the early warning a `cond` over `string/starts-with?` cannot give: a guard-free clause whose
string pattern covers a later clause fails compilation (`(str "+" _)` before `(str "+++" _)`),
compared structurally so it holds inside `fn` heads, message vectors and `(or …)` alternatives,
and reported only when a string pattern is part of the proof — every other match compiles as
before. A second slot and `&` are refused by name. Rust side: `ListForm::Str` / `Pattern::Str`,
read by hygiene and the CST like `or`. Measured first: 854 `starts-with?` and 286 `ends-with?`
calls across std/, tests/ and the downstream repos, 176 followed by slicing the prefix off.
Rejected: a regexp pattern (no dead-clause check possible, search-vs-whole trap, a hidden scan)
and, still, the view pattern. Guards: `tests/string_pattern_test.blsp` (37, each family red under
sabotage — the dead-clause check, the length floor and suffix test, the `:str`-only reporting),
`pattern_grammar.rs`, `type_check_catalog.rs`.

Migrated the same day: brood std/ (14 sites), bedit (42), hatch (18), mur-forge (16), hive,
bedit-agent, mail, s3 (7). The migration found a false positive in the first lowering — a type
test with its own failure exit left the later clauses' spliced copy reading the value as
`(not string)` — fixed by lowering to one exit behind one `and`, guarded in
`type_check_catalog.rs` (red with the old shape). `(str (or "a" "b") _)`, tried twice, is refused
naming `(or (str "a" _) (str "b" _))`. A test file's checker verdict gives up on the test macros,
so a checker guard written there was vacuous — it lives in the Rust catalog instead.

Follow-ups the same day: a pinned part is an END, not the slot — `(str ^marker body)` takes a
prefix held in a variable (the commonest site the migration could not convert); the formatter
puts a clause's body under its pattern when it does not fit after it, and keeps `:when guard` on
the pattern's line (tests/format_test.blsp, both red with the rules off) — the tree was
reformatted once, collapsing every body the old layout had hung so its old breaks were not kept
as an author's; no syntax for a non-empty slot (a literal clause first or a `:when` says it). A nil
pinned value fails the clause (`(str nil)` is "nil", so an unset prefix matched "nil-thing"); the
first test of it was vacuous — no input began with "nil" — and was rewritten until it went red
with the check removed.

2026-11-19. **Test support never ships.** bedit's new `corpus` module — the harness its language
packages test with — `(:use test)`s and registers tests from a function, and a release runtime is
built without `test` (`dev-tools`), so `nest release` of bedit failed its boot check on every
lean toolchain. `bundle-collect` now leaves out a module that still writes `describe`/`deftest`
once its top-level tests are stripped, with every module whose header needs one, and takes the
dead `(:use test)` out of a module whose tests sat beside its code (ADR-225) — which could not load
in a lean runtime either. Both halves in `tests/project_test.blsp`, each red with its half off.

2026-11-19. **An imaged value is built straight into the RUNTIME region (ADR-771).** A section's
values were rebuilt LOCAL and then copied again by the bind's promote; `Heap::build_shared` mints
them in place, under the promote lock, and stamps a value's positions under one lock. bedit's
`--version` 0.17 → 0.135 s, its sections 102 → 75 ms. The same day in bedit: M-x keeps a command's
symbol rather than the closure, and a plain ownership claim is just its file, which shrank the
always-loaded section 1.76 → 1.26 MB.
2026-11-19. **Full review of the editor toolkit and kernel, fixed.** A line breaks at LF, CR or
CRLF everywhere (ADR-772: the rope stopped taking ropey's `unicode_lines`, a buffer search's
`^`/`$` read CR, tree-sitter's points agree for a rope and a string), with new natives
`text/line-text`, `text/line-end->char`, `text/char->utf16` and `text/utf16->char`. A rope range
error names the bound that is wrong.
A served session takes a client's `[:key k]` only when `k` is key-shaped
(`editor/serve/client-input?`), so a guest cannot pass an internal event off as a key.
`jsonrpc/decode` resyncs past a bad `Content-Length` and caps a frame at 64 MiB. A key command's
error, and a layer hook's, reach the caller instead of leaving a silent dead key (the REPL shows
it under the input); `scope-dispatch` takes `pending` before `state` as `keymap-step` does.
`display/text`, `rect` and `bar` resolve a face name, a sig refuses any other non-map face, and
a frontend warns once per bad face. The window clips an op off the top or left edge as the
terminal does, and both skip a malformed op. A second `:skip-unless` is refused; `nest test
--help` drops `--doc`; the REPL lexes a multi-line form once per repaint. `fontify` on empty text
was reported to answer nil where its siblings answer `()`: those are the same value (the empty
list is nil), so nothing changed.

2026-11-19. **`nest test FILE:LINE` on a test's header line ran the test before it.** Found
chasing a hatch flake: `nest test tests/http_server_test.blsp:310`, the line of a `(test "…"`
header, ran the previous test — a test's recorded line is its first body form's (a macro sees
its arguments' positions, not its own), and the resolver took the last test declared at or
before the line. It now reads the file and maps a line inside a `(test …)` form, header
included, to the test recorded inside that form; a line outside every test form keeps the old
rule. Guard: `test_selection_test` "a test's own (test … header line selects THAT test" (red with
the source lookup off). The flake itself was hatch's (the workers' supervisor started after the
listener bound, so `start` could return before it was registered; hatch a83ec68).

2026-11-19. **Code review of the string-pattern work, ten findings, all fixed.** Data loss: the
`:when` rule rode a clause's guard up over a comment and the formatter deleted it. False
positive: `(str s)` with a refutable slot kept two exits (the special case for no ends), so the
`(not string)` misreading came back — it now goes through the one `and`. Silent dead code:
`(str "v" 1)` took the `1` as the slot and never matched — a non-string literal is refused, Rust
side too. The FILE:LINE resolver read the path as typed (a suffix fell back to the old bug) and
turned every node into a line by scanning; it reads the matched test's file and compares
offsets. The dead-clause check ran on every match; it runs only with a string pattern present.
The formatter judged a clause by its head's token kind, so `(:error …)` and `(_ …)` still hung
deep; it now knows it is inside a `match`/`receive` (`format/*clause-list*`, the scrutinee
excluded), and `:when` rides only a clause. Single-letter names renamed. One finding did not
hold: typing a slot binder in `pattern_bindings` changes nothing — `match`, `fn` heads and `let`
read it off the expansion, and `receive` binders are untyped for every pattern (through its
result vector), which is wider than string patterns; the catalog pins the three that work.
Every new guard sabotage-verified (the formatter's three, the catalog's `(str (or …))` case).


2026-11-20. **The checker says why it reported, keeps the editor current, and a gate pins
precision through every prelude macro.** From a design review of the type system. (1) A call
reported by *inclusion* — a precise argument (literal, declared parameter) merely wider than
its parameter, or any known type under `--strict` — now says so and names what would not fit:
`… got number (x) — the argument's type is precise, so every value must fit, and float |
decimal | ratio would not`; the same suffix on declared-return, multimethod and impl returns.
LSP hover on an argument shows its type and reading (`arg_gradual_at`, `describe_reading`);
docs/types.md § "Which reading a value gets" is the user-facing rule. (2) The LSP loaded a
project once and never again, so a module saved later was still checked by its OLD types in
every caller — now a save runs `project/reload-changed` (output to stderr). That exposed a
second fault: a start served from the startup image recorded no loaded mtimes, so the first
`reload-changed` in any tooling image (`nest mcp` too) reloaded the whole project;
`project/note-image-current` records them on the image-hit and partial paths. (3)
`precision_gate.rs`: every prelude macro has a case proving a type flows through its
expansion, or a recorded reason none applies; a new macro must be classified. It found
`condp` never narrowed (the predicate was bound to a temporary — now called by name when it
is a symbol) and records three gaps it asserts still silent, so fixing one flips it:
`receive` clause bindings, and the results of `with-out-str`/`with-err-str`. (4) The docs
say plainly the checker is advisory in the image and a gate in CI. Every guard
sabotage-verified (hover reading flipped, LSP refresh removed, image-hit mtimes removed).

2026-11-20. **Nine bugs the design review's research found, fixed.** (1) KI-406: a running
`defserver`/`defstatem` now runs redefined clauses — the loop is a clause of the server's own
function reached through its global name — and `code-change` runs the CURRENT definition's
migration. (2) KI-407: superseded code is reclaimed in a multi-process runtime — the waiting
root thread reports for itself, and the free is tried at every collector entry (the 1-in-64
stride compounded with the doubling back-off into never). (3) `seq` of any empty collection is nil (`(seq [])` was `[]`, truthy; std/tool/audit
printed empty groups). (4) `(def x:int 3)` is refused naming `(sig x int)`; `defrecord` reads
`n:int` as a typed field. (5) A misspelled type name is reported even capitalised (`x:Strng`),
and an unknown name in a runtime contract raises instead of admitting anything; `numeric`,
`ordered` and `record` got contract branches. (6) A union widened blindly past four
alternatives prints a `gave-up` note. (7) Contracts agree with the checker: a keyword passes an
arrow type, and a record type holds its declared field types. (8) The same-file return
fixpoint walks callees first, so a call chain's finding no longer depends on definition order.
(9) `(or (index-of …) 0)` is reported: an `or` whose first value is a numeric call (not a map
read) with a literal default never falls back. (10) Found by (5): a `deftype` and a function
of the same name share the declared-sig store, so the later erased the earlier
(`editor/treesit`'s `parse-state` type); an alias is stored under its own key now, so a type
and a function may share a name, as bedit's `liveeval` also does. The record contract checks DECLARED field types only — a record carries what
`assoc` added. Every guard sabotage-verified.
2026-11-20 (ADR-775). **A window can tell its app each time a frame is presented.** b2d's loop
stepped on a timer and drew fire-and-forget into a FIFO window, so a 60 Hz timer beat against
the panel: frames shown twice or dropped, visible as jitter in dino. `gui/open {:present-events
true}` now delivers `[:presented t-ns]` (on `os/now-ns`'s clock, kept monotonic) after every
present that reached the compositor, GPU target and CPU painter alike; headless and a skipped
frame send nothing, and it is off by default. `gui/refresh-hz` (and a `gui-display`'s
`:refresh-hz`) answers the monitor's rate. Found while measuring: the window drops a frame
identical to the one on screen, so a present-paced loop with nothing new to draw (a 60-step game
between steps on a 144 Hz panel) got no present back and stalled on its timer — presents fell
from 144 to ~23 a second; such a window now presents the identical frame again. Also measured: a
loop that draws on each present under FIFO on GNOME got its presents 1, 2 or 3 refreshes apart
(a trivial probe at 144 Hz: 147 of 299 one refresh apart), under MAILBOX one a refresh (998 of
999) — b2d's present-paced loop opens with the window's default. Guards: `present_tests`,
`window_spec_tests` (sabotaged: both red with the opt-in check removed),
`tests/gui_present_events_test.blsp`. Not run here: the full suites (desktop rule).

2026-11-20. **A project's image and check verdicts are kept per build (ADR-776).** Asking
whether startup needs compiled code cached: measured on the test machine, it does not. On
bedit's warm start (0.27 s) the VM compiler is ~1% of the samples, about 3 ms; Cranelift runs
on its own `brood-jit` thread, and `BROOD_TIER=1` starts in the same time. A cold load (3.5 s)
spends ~2.4% of its loader samples compiling and ~3.5% expanding macros. What the measuring
did find: the project image and the check manifests were one file each, stamped with the
build, so the second binary used on a checkout (installed beside dev, a profiling build,
`BROOD_TIER=1`) threw the first one's away, and the next switch back cost bedit a 4 s
`nest run` with 26 s of CPU. Both are now kept per build, three slots each, the least recently
used evicted (a read touches its slot). Guard `image_slots` drives four builds from one copy of
the binary whose mtime it resets before each run; red with one image path, and with either
touch removed (the oldest-written slot goes instead of the least recently used).

2026-11-20 (ADR-777). **Sound for games: pan, keyed one-shots, layered ambience.** dino's sound
needed a boar heard from the right, a forest of four loops at once that fog muffles by
crossfade, and footfalls that sound once though a present-paced loop draws a step on two or
three frames. `[:sound snd vol pan]` places a one-shot (a balance: never louder than `vol`);
`[:sound snd vol pan key]` plays only when the frame before (or an earlier op of the frame) did
not carry the same handle and key; `[:ambience snd vol]` keeps any number of loops going, keyed
by handle, fading like `:music`. One-shots now play from the shared samples instead of a copy a
play, the device is opened when a window gets its first sound (not on the first play), and it
asks for a 20 ms buffer instead of rodio's 50. app.js mirrors the three. Guards: `pan_tests`,
the one-shot source tests, `sound_tests` (keyed edge), the op parser tests. Not run here: the
full suites (desktop rule).

2026-11-21 (ADR-778). **What dino's hot paths found.** The "stale `&optional` once hot" bug was a
call spill landing in the block-argument window: `emit_call` bounded call-result spills by the
whole reserve, so a spill past its half overwrote a value a join had carried (dino's staged tail
call head, then called as `208`); bounded now, with map/vector reads counted as handle producers
and capped by the entries actually below a non-tail call. A widened join of a float and an
untyped slot keeps the float guess, so b2d-physics `warm-start!` no longer latches off native.
`(- a b c)`/`(/ a b c)` fold like `+`/`*`. `math/round`/`ceil` test finiteness with `(< (- x x)
1.0)` instead of two ability dispatches (2.1 µs → 0.5 µs a call). The kernel decides a record
name against a record value (contracted record parameter 9.5 → 2.0 µs, union 13.6 → 2.2 µs) (dropped on merging: main's ADR-773 decider already covers it).
dino render ~5% faster. Not run here: the full suites, A/B rows, gcstress, fuzz (desktop rule).

2026-11-23. **Startup, second pass: a warm `nest run` reads no source, and an edit restart
loads in the pool (ADR-779).** Measured on the test machine against bedit (311 modules).
The `BROOD_NO_CHECK=1` slowdown noted on 2026-11-20 no longer reproduces; it was the
single-slot caches. What a cached check still cost: the pre-flight's duplicate-def lint
re-read and re-parsed all 58 files of the entry's closure on every launch, 70 ms of 0.28 s.
The module index now records each file's top-level definitions (format v5) and every caller
of the lint reads them there; the interpreted copy of the def scan and a dead symbol counter
in `project-check` are gone. `file/stat` called `getpwuid` (a parse of `/etc/passwd`) on every
call, and the index stats every file on every run; the uid and gid names are now memoised per
OS process. The interner, the source-position maps and the GC's visited sets use a seeded
`foldhash` instead of SipHash (`core/hashing.rs`). Warm start **0.28 s → 0.18 s**.

An edit to one leaf file (`about`) reloaded 304 of 311 modules: the partial rebuild (ADR-419)
reloads every module that mentions an edited one, and nearly every module mentions `config`,
which mentions `about`. That rule is unchanged. The reload was sequential (`require-one` in a
loop); it now goes through the cold build's pool (`project/load-modules`), 2.2 s → 0.93 s. The
image write after it walked every registry twice for the same grouping (the prune and the
owners record; the `%isolate` restores exactly the state the first walk saw), plus a third
`before-regs` walk before the load that nothing had read since ADR-604. One walk now. Edit
restart **2.9 s → 1.6–1.7 s**. Guard `nest::warm_run_reads_no_source` makes a source file
unreadable after a warm-up and expects the run to start and still report the duplicate; red
with the lint pointed back at a re-scan. Not run here: the full suites (desktop rule).

2026-11-23. **`make gcstress` green again: a `def` over a draining tail (KI-409).** CI's
breakage job had failed its GC-stress step on five process files since the merge of
`b0d11feac`, before the day's perf commits (a baseline run on `b95ab6a28` failed the same
way). The step printed only `FAILED`; it now prints the exit status and the first panic:
`runtime string handle` at the test runner's `spawn`. A temporary drain trace on CI showed the
root acking clean and the drain freeing the generation while the test file loaded; the
generation was still reachable, but only through
`(def test/*units* (cons unit test/*units*))`, whose fresh cell kept an old-generation tail
that the top-level re-home could not see. Promotion now re-homes
every older-generation value, env frame and sub-trie it meets. With the free disabled
(`free_if_last_to_ack` removed, or `BROOD_RT_GC_FLOOR` huge) the five files passed, which is
why KI-407's fix exposed it, and why `d8a10b9cb` (the completing free taken out) turned the
step green without closing the hole. With the fix and the completing free put back, the five
files passed 3 cold-and-warm rounds in CI. Guard in `runtime_collector`, sabotage-checked.
Not run here: the suites and gcstress (desktop rule); proved in CI.

2026-11-23. **Arithmetic no guess can type stays native (ADR-780, KI-410).** b2d's
`block-walk` deopted ~12 times a frame and dino's `hanging-lianas` on most frames, both
`handle-int-guard(tag=4)` at `(* (count xs) (hash …))`: in a float-context arm the float path
refuses the never-float `count` and the integer path deopts on the float, and a self-tail loop
is never deopt-watched, so the deopt repeated on every activation. Such an op now dispatches by
tag at runtime (`arith_dispatch`, boxed answer in registers). The general case — `math/abs`
called with an int among float callers latched BAILED for every caller — gets deopt feedback:
four int-where-float-guessed deopts re-tier the arm with guessed arithmetic dispatched
(`[jit-relower] … reason=polymorphic-arithmetic`). Fixing it found a miscompile underneath: a
self-tail call copied a boxed arg into an int-carried param's register unchecked, so a float there
was read as its bits; the back edge now tag-checks it. Headless dino, 302 frames at distance
2 000 000: all deopts 4 767 → 619, `block-walk` 3 799 → 0, `hanging-lianas` 114 → 4. Guard
`cli::polymorphic_arithmetic`. Not run here: the suites, `make ab`/`ab-vm`, gcstress, fuzz
(desktop rule); CI runs the suites.

2026-11-23. **`file/slurp-bytes-from`: read a growing file from where the last read ended
(ADR-781).** A follower of a JSON-lines log another program appends to (bedit-agent's session
watcher) re-read and re-decoded the whole file, several megabytes, twice a second.
`(file/slurp-bytes-from path offset [limit])` seeks and answers the bytes from `offset` on: nil
for a missing file, empty bytes at or past the end, a raise for a negative offset or limit.
Bytes, not a string, because an offset can split a character. Offloadable like
`file/slurp-bytes`. Tests: `tests/slurp_bytes_test.blsp`.

2026-11-23. **`file/watch`: a file's changes arrive as messages (ADR-782).** The follow-up
ADR-781 named: `(file/watch path)` answers a ref and the caller receives
`[:file-watch handle path kind]` (`:created` `:modified` `:removed`); `(file/unwatch handle)`
ends it; the owner's exit ends it too (the scheduler's retirement, beside sockets and child
processes). A file is watched through its directory, so a missing file is watchable and
delete-and-recreate or save-by-rename keeps the watch. One `notify` watcher serves the OS
process (Linux allows 128 inotify instances per user), with handles counted per directory.
Bursts coalesce on the mailbox's delivery credit, one waiting message per handle, path and
kind, and unwatch withdraws a queued one. New dependency `notify` 9 (native only). Guard
`tests/file_watch_test.blsp` (12 tests, three guards sabotaged red: the retirement hook, the
withdrawal, the coalescing). Linux only here; macOS and Windows are CI's. Not run here: the
suites (desktop rule).

2026-11-23. **A texture can be smooth (ADR-783).** b2d's painted figure — limbs drawn as
sprites scaled ~1.1× and turned every frame — showed stair steps and shimmer along every arm
and garment edge, because every painter sampled sprites nearest. `gui/texture` and
`editor/frontend/display-texture` now take `{:filter :smooth}` (`:nearest` stays the default,
anything else is an error): the GPU binds the texture to a second, linear sampler and keeps its
texels premultiplied, drawing them in a new shader mode that un-premultiplies after the filter,
so edges fade by coverage instead of picking up the transparent pixels' black; the CPU painter
interpolates the same way (`sample_bilinear`); the browser page turns on image smoothing per
texture. **Breaking:** a display map's `:texture` entry takes a fifth argument, the filter, and
the wire's `[:texture …]` message and `%gui-texture` carry it (b2d's displays need the
parameter). Not run here: the suites (desktop rule); see the ADR for the tests.

2026-11-23. **The tree-walker job's 120 s timeout was KI-409, and the test now says so.**
`full.yml` on `258dc646` timed out `rehome_keeps_positions` (3 s on the run before). Rebuilt at
that commit, its fixture hung on 6 of 6 loaded loops within four runs: a loader process died
on `runtime map node` or `runtime string handle` (KI-409's freed generation), and main, which
spawned the loaders unlinked, waited forever for their `:done`. HEAD ran the fixture 1 800
times under the same load, and 1 500 more linked, with no failure; `full.yml` on `ff2e433c`
passed every job. The loaders are now `spawn-link`ed and the test asserts the exit status, so
a crashed loader reds the test in about a second with the panic printed. Checked against the
old binary: red 3 of 10 under load, each naming the panic.

2026-11-23. **A parameter named like a macro no longer makes a file opaque to the checker.** The
caller-derived parameter pass walked an `fn` form's items after the head as code, its
parameter list included, so `(fn (match) …)` read as a call of the `match` macro: one such lambda
made the file opaque, every derivation in it declined, and `--strict` then blamed an unrelated
helper whose `(inc index)` read `number` (bedit's `org/link-at` beside `org/item-sibling-by`).
The walk now visits each arm's body and its parameters' default expressions, never the list
itself (`caller_derived.rs` `fn_arm_parts` / `param_defaults`); two `caps.rs` tests pin both
halves, the first red with the parameter list walked again. `editor/treesit/block-entry-holds?`,
ADR-766's one-release deprecated alias, is removed and ledgered as a call shape.

2026-11-23. **Shadowing like other languages, and a named fn (ADR-784, ADR-785).** A module's own
definition of `drop`, `update` or `when` now shadows the language's with no header clause;
`(:shadow …)` is deleted outright (greenfield: no compatibility shim), from std's 21 modules and
the tests, and refused with a hint where a header still writes it. The import half of the old
rule stays, since an import is not in sight: a bare use of an imported language name compiles
once `:only` names it. `(fn name (params) body…)` rewrites to `letrec` in `macroexpand_all`, so
no engine learns a new form. Guards: `root_name_shadow.rs` (renamed from
`macro_shadow_warning.rs`), `import_shadow.rs`, `prelude_capture_test`, `modules_test`,
`named_fn_test`. The writing-brood skill's trap 14 had told agents never to define a shipped name,
which is why they renamed defensively; it now says the opposite.

2026-11-23. **3D meshes and the `[:scene …]` op (ADR-786).** A b2d game's figure, made in
Blender and baked to jointed sprites, hit the limits of 2D: joints that crack, a figure that
only faces the camera, light baked in, hair that cannot move. The runtime now draws 3D, as
mechanism: `gui/mesh` (`%gui-mesh`, a display's `:mesh`, the wire's `[:mesh handle spec]`,
replayed by a resuming session) uploads a mesh once as the little-endian attribute bytes a glTF
buffer holds — positions, normals, uvs, tangents, joints and weights, indices, morph targets —
validated by `mesh::Mesh::from_parts`. A `[:scene x y w h spec]` op draws meshes into a pixel
rect: a view-projection matrix, up to four directional lights over a sky/ground ambient, the
skeletons' joint palettes, and per draw a model matrix, morph weights and a material of a fixed
model (`:skin` with wrapped, scatter-tinted diffuse; `:standard`; `:cutout`; `:blend` for hair;
base and normal maps, Blinn-Phong specular, a fresnel rim, ACES tone mapping). It composites
where it stands as a premultiplied picture, so 2D and 3D mix in one frame without a mode. The
GPU target renders each scene into a 4× multisampled colour and depth target before the frame's
passes and draws the resolved picture through the sprite path (`TexKey::Scene`); vertices are
skinned and morphed in the vertex shader (`MESH_SRC`). The CPU painter rasterises the same
scene in software (`mesh::rasterize`, 2×2 supersampled) before its walk, so a headless capture
draws it too. glTF loading, skeletons, cameras and animation stay Brood (b2d). The browser tab
does not draw scenes yet (`editor/web/frame-json` leaves them out); recorded in the ADR. Run
here: the new unit tests (`host::gui::mesh`, `the_mesh_shader_validates`) only; the suites are
CI's (desktop rule).

2026-11-23. **Point and spot lights and shadow maps in a scene (ADR-788).** The game's woman
stands in a lamp-lit room, and four directional lights could not light it from the lamp or let
her shadow the floor. A scene's `:lights` now take three kinds, told by their keys: directional
(`:direction`), point (`:position`, `:range`: inverse-square falloff of `:color`-at-1-m,
windowed to nothing at the range) and spot (`:cone [inner outer]`, a smoothstep between); up to
8. `:shadow` on up to 4 of them renders shadow maps every frame — a perspective map for a spot,
an orthographic one fitted to the scene (or `:extent` about `:center`) for a directional light,
a six-face cube for a point light — planned once in `mesh::shadow_plan` for both painters from
per-joint mesh bounds (`MeshBounds`), so neither has to pose vertices to fit them. Casters are
skinned and morphed as in the colour pass, both faces, `:cutout`/`:blend` alpha-tested at their
`:cutoff`, `:cast-shadow false` opting out. A 3×3 bilinear PCF read as a 4×4 block of weighted
comparisons (CPU: 16 reads; GPU: four `textureGatherCompare`s on a comparison sampler), with the
receiver moved toward the light (slope-scaled) and along its normal, in texels where it stands —
no rasteriser depth bias, so both painters compute the same thing. A malformed light is now an
error raised by `gui/draw` (it was silently a white light pointing down). Run here: the targeted
unit tests (`host::gui::mesh`, `gui_scene_light_tests`, `the_mesh_shader_validates`), each new
guard sabotaged; the suites are CI's (desktop rule).

2026-11-24. **`nest test --watch` waits on `file/watch`.** The watcher stat'ed every source and test
file every 200 ms; it now subscribes to each directory that holds one (`watch-subscribed`, new
directories added as they appear), sleeps in a `receive` until the OS reports a change or the 5 s
backstop is due, drains the burst, and compares mtimes as before, so what reruns is unchanged.
Directories subscribed before the first run, so a save during it is not missed; where nothing can
be watched it polls at 200 ms as it did. Guard: `test_watch.rs`'s
`a_save_is_heard_from_the_os_not_the_backstop` (heard in under 3 s; red at 4.7 s with the
`:file-watch` receive removed).

2026-11-24. **A scene draw blends every morph it names (ADR-786 amended).** womanblend's face
asks for a smile, a blink and speech at once, about 14 of its 37 targets, and the eighth-heaviest
cap dropped the small ones first: the eyes never narrowed in a smile. The cap is gone in both
painters: the GPU reads each draw's `(target, weight)` pairs from a storage buffer in the draw
group (`morph_info.w` its first pair), so `DrawU` stays 256 bytes whatever the count; the CPU
painter blends them all. Measuring first showed the CPU painter's morphing fell out of the cache
past about 16 targets (every vertex walked across all targets: 8 took 2.1 ms at her 53,514
vertices, 37 took 16.1), so it now adds one target at a time over the vertices, streamed and
vectorised: about 0.16 ms a target, linear (37: 7.6 ms; 8: 2.9). An ignored test,
`morph_cost_at_her_size`, re-measures it. The GPU's cost per target is two storage reads per
vertex per pass (colour and each shadow view), not measured here (no window on the desktop).
Guard `every_morph_a_draw_names_is_blended` (20 targets). Run here: fmt, clippy, the targeted
`host::gui::mesh` tests, `the_mesh_shader_validates`; the suites are CI's (desktop rule).

2026-11-24 (same day, follow-up). **Morph targets are sparse, and the GPU reads one offset a
vertex.** Her face's targets each move about 2,500 of her body's 70,737 vertices (3.5%; the
largest, a cheek puff, 12,543), scattered through the mesh, so both painters were paying for the
whole body per target. `Morph` now keeps only the vertices it moves (`vertices`, with their
offsets), `mesh::add_morphs` blends a draw's onto the CPU painter's positions touching only
those, and the GPU target no longer keeps a dense buffer per target (84 MB for her) nor loops
over targets in its vertex shader: each frame the CPU blends a morphed draw's targets straight
into the bytes it uploads (`add_morphs_packed`, 32 a vertex, zeroed once), and a vertex reads
one position-and-normal pair in every pass whatever the number of targets (`morph_info.x` is now
whether the draw is morphed, `.w` where its pairs start). Measured at her size, release: the
CPU blend of 37 targets 0.27 ms (was 7.7 ms), the CPU painter's whole vertex pass 2.3 ms bare,
2.7 ms with all 37; a GPU frame (900×1000, a shadowed light) on an RTX 5060 1.96 ms bare,
2.6–3.0 ms morphed, on the Intel iGPU 8.5 ms bare, 8.6–8.9 ms morphed. New: a real-device test,
`a_morphed_scene_draws_where_every_target_puts_it_on_both_painters` (ten targets move a triangle
across the picture; checked on both adapters here, red with the GPU's morph flag cleared), and
the timings `morph_cost_at_her_size` and `gpu_morph_cost_at_her_size` (ignored, run by hand).
Run here: fmt, clippy, the 267 `gui` unit tests including the device test; suites are CI's.

2026-11-24 (ADR-789). **Editing Brood is safe for an LLM: bracket errors say where, and edits
take whole forms.** The recurring agent failure is a string-replace edit inside a function that
leaves a `)` too many or too few. The reader now names the other end: an unclosed delimiter
re-scans the source (only on failure) and reads its indentation parinfer-style, so
`missing.blsp:2:3: unclosed list (opened here)` became ``unclosed list: `(let` opened at 2:3 is
still open when line 5 starts `(defn b` at column 1 — `))` are missing before line 5``; `[1 2)`'s
bare `unexpected ')'` became `unexpected ')' — expected ']' to close the vector opened at 2:8`; an
extra closer names the form it falls after (``nothing is open here: the form `(defn a` that
started at 1:1 closed at 3:13``), or the margin form that closed early when indented forms follow
it. Still `E0002` for unclosed input, so the REPL's continuation is unchanged; a map left open
after a key is now incomplete input too. On top, in Brood: `form-edit` (`list-forms`,
`read-form`, `replace-form`, `insert-form`, `delete-form` over `sexp`'s positioned CST, a form
named by what it defines), served as `nest mcp` tools and as `nest form …`; `nest mcp`'s
`write`/`edit` refuse to leave a `.blsp` that read unreadable; `nest check-syntax` (the reader
alone, `--claude-hook` for a Claude Code PostToolUse payload, exit 2); and `nest new` /
`nest update-tooling` merge the `brood` server into `.mcp.json` and the hook into
`.claude/settings.json` without clobbering, idempotently. The skill, `brood-for-claude.md` and the
`brood-task` prompt lead with "change a function with `replace-form`". The new message caught a
typo of mine in `scaffold.blsp` while writing this (`unexpected ']' — expected ')' to close the
list opened at 427:8`). Guards: `syntax::reader::tests` (seven), `tests/form_edit_test.blsp`, the
form-tool block of `tests/mcp_test.blsp` (sabotaged: the edit guard disabled turns two red),
`crates/nest/tests/form_command.rs`, `update_tooling.rs`. Run here: fmt, clippy, `nest format
--check`, `nest check` and `--strict` over std/tests/examples, banned-names, `source_map`,
`embedded_paths_tracked`, `doc_refs`, `error_format_parity`, the reader unit tests and the
touched test files one by one; the suites are CI's (desktop rule).

2026-11-24 (ADR-788 follow-up). **Soft shadows: `:shadow {:softness metres}`.** A shadow's edge
was a 3×3 PCF of bilinear taps, a texel or two wide, so hair cards and a figure's own forms
cast hard, stair-stepped edges (womanblend: under the breasts, on the forearm, strands on the
chest). `:softness` is the radius, in metres at the receiver, over which the edge is filtered:
16 bilinear taps of a Poisson disc, turned per point by a hash of where it is (`soft_turn`, the
same on both painters) so the edge reads as grain, not rings; the reach in texels is the
softness over the texel's size there, held to 1 … 24. The receiver is also moved toward the
light by the softness times its slope to the light (held at 2), since taps that far out read the
surface deeper. Default 0 keeps the tight filter. The disc's classic points lie out to 1.234; it
is scaled by 0.81 into the unit circle, without which the outer taps outran the slope bias and a
lit floor shadowed itself by 4% (found by the acne check). The GPU target packs the softness into
the light colour's spare fourth. Guards: `a_soft_shadow_grades_its_edge_and_keeps_its_middle_dark_without_acne`
(CPU) and `a_soft_shadow_draws_on_the_gpu_as_on_the_cpu` (both adapters here, within 11 of 255).
Run here: fmt, clippy, the 268 `gui` unit tests; suites are CI's.

2026-11-24. **Matrix math stays on the fast path: the straight-line vector hoist (ADR-790).**
A 3D kernel benchmark (mat4 multiply, point transform, projection, a 1 000-point frame) found
`mat4-mul` making 100 runtime calls a product: the JIT's vector-base hoist served only loops
that allocate nothing, and a matrix multiply is straight-line code ending in `MakeVector`. An
arm whose control only moves forward now hoists a parameter vector read four or more times
before its first allocation. `mat4-mul` ~385 → 256 ns, transform 171 → 109 ns, the frame
~345 → ~280 µs; `make ab` noise on every row (a control build shows the +1–4% leaners are
layout). Also measured on the way: the published `ring` +6.3% between 0.57 and 0.59 is +0.9%
against a 2.6% floor under `make ab` — session drift, not a regression.

2026-11-24. **A `:path` dependency is locked without a hash.** `project.lock.blsp` recorded a
tree hash of every path dependency, which nothing read; a path dep loads live from outside the
project, so the hash pinned nothing and rewrote the committed lock whenever that tree changed
(bedit-agent's lock, after every bedit commit). Path entries are now `[name :path P :deps […]]`,
and `nest` no longer hashes the tree on every resolve. Guard: `package_test` "editing a path
dep's source leaves the lock as it was" (red with the hash back, as are two shape assertions).

2026-11-24 (ADR-788 follow-up). **Ambient occlusion: `:ambient-occlusion {:radius m :strength s}`.**
The ambient light lit every point alike, so folds forming as a figure moves read flat (womanblend:
the corners of her mouth and the seam between her lips in a smile, the creases beside her nose).
The camera's own depth becomes one more view of the shadow plan, drawn by the shadow pass; each
lit fragment tests 16 fixed hemisphere taps (`occlusion_tap`) against it and darkens its ambient
term by what encloses it, weighted down for surfaces far in front (`ambient_occlusion`, the same on
both painters; `view_distance` compares depths along the view for perspective and orthographic
cameras alike). Radius, strength and view ride in the scene uniform's spare fourths. Guards: a
card 10 cm over a floor darkens the floor beside its edge and leaves open floor and its own top
untouched to the byte (CPU), and the GPU draws it as the CPU does (`backend/gpu_scene`). Run here:
fmt, clippy (`--all-features`); the tests are CI's (desktop rule).

2026-11-24 (ADR-788 follow-up). **Mip chains for smooth textures, and a `:hair` surface.** Strand
cards crimped and glittered at mid distance (womanblend), smooth up close: no texture had mips,
so a fine texture seen small read as whichever texels landed on a pixel. Every `:smooth` texture
now carries a chain (`mip_chain`, alpha-weighted), sampled trilinearly by both painters (the CPU
one at a level per triangle, `triangle_lod`); sprites still read level 0. `:surface :hair`
lights strands along the bitangent (Kajiya-Kay with Scheuermann's two shifted highlights) and
turns alpha into coverage: a sample mask on the GPU, the same steps as a 2×2 dither on the CPU.
Guards: mip averaging, a fine checker seen small reading as an even grey, the highlight across
and not along a strand, half coverage drawing half a pixel, and the GPU drawing hair as the CPU
does. Run here: fmt, clippy (`--all-features`); the tests are CI's (desktop rule).

2026-11-24. **The sampling profiler answers "which function" (ADR-791).** A game's author wrote
a tool that redefined ~25 functions with timing wrappers to find where a 20 ms frame went; it
could not wrap reserved names and inflated a recursive 4 ms layer to 129 ms. The profiler that
existed since July could not have answered either: on a 160 ms smoke run (a JIT loop, a native
call chain, a builtin calling back) it charged **831 ticks at 997 Hz** — a fresh nested driver
sampled at its first boundary, tick or no tick, so 685 went to one function called 3000 times
from native code — and every stack was one frame deep. Now a process samples when the epoch
moved since *its* last sample (a mark on its heap) and is charged the ticks between; the driver
samples where the frame that ran is still current; native activations link to their callers
through `JitCallCtx::parent` (one store per native call) and sample at their reduction poll;
every open driver links itself into a thread-local chain and publishes its frames while it runs
its interpreter or a native activation, so a sample walks out through the drivers around it and
is committed at once. (A first version held such samples until the outermost driver got control
back; CI showed the flaw — the test runner, like `proc/interruptible`, keeps the outermost driver
inside one call-out for the whole profile, so four profiler tests read empty profiles. A runner-
shaped smoke run reproduced it: 0 ticks before, 83 after.) The same run: **147 ticks in 160 ms**, stacks
`inner-loop < middle < top < frame` and `churn < nested-churn` across `%isolate`. Policy is
the new DEV module `profile`: `profile/run`, `start`/`stop`, `sample`, `functions` (self and
total), `report` (two ranked tables), `folded`; `nest profile` prints the report.
`dev/profile->folded` moved to `profile/folded` (ledgered). Run here: the release build, one
seconds-long smoke run on old and new binaries, and the static gates; the suites, `make ab` and
`make ab-vm` (owed for the native call store) are CI's and the test machine's (desktop rule).

2026-11-24. **Float-heavy code: a JIT run keeps what it has read; long float vectors cross
processes packed (ADR-792).** b3d's `mat4-multiply` (two destructured 16-vectors, 112 ops, a
fresh vector) cost ~680 ns native. Profiled, it was not boxing: ~185 ns was the destructure —
each of sixteen `(nth a k)` re-checked tag, region and storage and called for the slab base —
and ~270 ns re-reading and re-tag-testing each destructured element at each of its four uses.
Two caches beside the existing f64/i64 slot caches, scoped to a straight-line run: a slot read
as a number keeps its `f64` and whether it really was a float (so two ints still deopt, KI-114),
and a vector slot read element by element decodes its storage once (`brood_rt_vector_base`),
dropped before anything that could allocate or call. The product now runs in ~317 ns (2.1×), a
16-element destructure 190 → 93 ns; b3d's 296-joint FK 630 → 520 µs, palette 400 → 280 µs
(FK is now calls, map reads and allocation). Messages: a vector of 16+ floats crosses as
`Message::FloatVector(Vec<f64>)` (the wire still spells it as a vector of floats), and a mixed
vector's numbers are copied without a recursive call each — a 6000-float round trip 280 → 20 µs.
Still open: the fresh vector's `malloc`/`free` (~85 ns for 16 elements), which wants nursery
element storage. Run here: `cargo check`/clippy/fmt and short single timing runs only; the new
`jit_float_run_cache_test`, the extended `message_roundtrip_test` and
`process::message::float_vector_tests` are CI's (desktop rule).

2026-11-24. **Soft shadows, an SH ambient, Fresnel and dual-lobe skin (ADR-793).** For the
game's woman under a lamp: ADR-788's shadows all had the same texel-wide edge, the ambient was a
two-colour hemisphere and the specular had no Fresnel. A shadow's `:softness` (texels) filters
it over a 16-tap golden-angle disc turned per pixel by interleaved gradient noise; a light's
`:size` (point/spot, metres) or `:angle` (directional, radians) makes it PCSS — a blocker search
over the same taps, the penumbra from the blockers' mean distance, crisp at contact and wide far
off, held to `:softness` (32 by default). A scene's `:ambient-sh` (nine `[r g b]` radiance
coefficients, three.js's basis, Ramamoorthi–Hanrahan irradiance) replaces `:sky`/`:ground`.
Specular: the normalised Blinn-Phong had kept its `1/π` while the diffuse had folded it into the
light, so it sat π too dim — fixed; Schlick's Fresnel with F0 = `:specular` × 0.08 (default 0.5
= 4 %, skin 0.35 = 2.8 %); `:lobes [rough-a rough-b mix]`, skin `[0.75 1.3 0.85]` by default.
A material's `:occlusion` texture multiplies the ambient. Malformed `:ambient-sh`/`:lobes`/
`:softness`/`:size`/`:angle` are refused. Both painters, mirrored function for function; the
scene uniform grows to 3072 bytes. Built (default and `gui-gpu`), clippy clean; tests written
(`host::gui::mesh`, `gui_scene_light_tests`) and left to CI (desktop rule) — none run here.
Merged onto main after the profiler (ADR-791) and float work (ADR-792), so renumbered 793; on
the way it met ADR-788's later follow-ups and keeps them: `:softness` stays in metres at the
receiver (what main's soft shadows and the womanblend viewer give it), turned into texels where
the receiver stands (`shadow_softness`) and held to `DEFAULT_SOFTNESS`; with a `:size`/`:angle`
it is the most the penumbra grows to. This branch's receiver-plane bias and golden-angle filter
replace main's Poisson disc and its softness slope bias. The ambient occlusion multiplies the
ambient with the `:occlusion` map's, `:hair` keeps its own highlights (shadowed by the light's
visibility), and the ambient occlusion's settings move from the ambient's spare fourths (now
the SH flag's) to an `occlusion` vec4 at the scene uniform's end.

2026-11-24 (ADR-793 follow-up). **Soft shadows read 32 taps.** The 16-tap disc's per-pixel
rotation showed as a fine grain over every soft shadow on womanblend's skin (a GPU frame of her
neck); 32 taps halve the variance and the shading reads smooth. Run here: fmt, clippy, a GPU
frame from the real window, before and after; the tests are CI's (desktop rule).

2026-11-24 (ADR-793 follow-up). **`{:filter :coverage}` textures: mips that keep their coverage.**
womanblend's strand cards averaged into faint sheets at distance (thin strands on clear cards).
A `:coverage` texture is smooth, and each mip level's alpha is scaled so as many texels reach half
alpha, as a share, as at full size (Castaño); colour untouched, both painters (`mip_chain`).
Guard: a texture of 1-texel strands keeps its strands two levels down. Run here: fmt, clippy; the
tests are CI's (desktop rule).

2026-11-24. **A number read on the float path branches again (ADR-792 follow-up).** With
ADR-790 and ADR-792 both on main, a point transform measured 112 → 132 ns and a projection
200 → 216 ns against the commit before ADR-792. `number_of` computed both the float's bits and
the int's `fcvt_from_sint` on every read and `select`ed, so each read carried the conversion's
latency and a data dependency; float code reads floats, so a branch on the tag predicts almost
perfectly. It now branches (float: a bitcast; int: a side block that converts; anything else
deopts), with the same `is_float` flag for the mixed rule. Against the pre-ADR-792 commit:
transform 112 → 111 ns, projection 200 → 197 ns, `mat4-mul` ~260 → 219 ns, a chain of products
223 → 189 ns, the 1 000-point frame 270 → 265 µs; `make ab`: `nbody` −6.3%, the rest noise
(`ring` read +5% twice; its generated code is identical to HEAD's but for embedded heap
addresses, so that is the Rust binary's layout). The int side was untested — reading an int's
bits as a float passed every test — so `jit_float_run_cache_test` gains "an int meets native
code settled on floats" (red with that sabotage).

2026-11-24 (ADR-793 follow-up). **`:surface :strands`: hair as real strands.** womanblend's cards
read as crimped ribbons and flat sheets; a `:strands` mesh is its groom's strands as ribbons
(two vertices a point, the normal the strand's direction, UV side and length) that the vertex
stage turns to face the camera, at least a pixel wide, thinner strands covering their share of
the pixel (`strand_vertex`, both painters), shaded as `:hair`. Material `:width [root tip]`.
Checked on her: 12 000 strands of 16 points read as hair up close and at mid distance (CPU
painter headless; the GPU window was not presented while the screen was locked). Run here: fmt,
clippy; the tests are CI's (desktop rule).

2026-11-24 (ADR-793 follow-up). **Strands cover by position, so they add up.** At 1.6 m
womanblend's strands thinned into a see-through veil: every strand thinner than a pixel took
the same samples of the fixed 2×2 dither, so ten overlapping strands covered no more than one.
A `:strands` fragment now picks its samples by a hash of where it is (`strand_sample_step`,
stochastic coverage, both painters), so overlapping strands fill different samples and the
hair reads as a volume. Guard: `strand_samples_are_spread_evenly_and_differ_from_point_to_point`.
Run here: fmt, clippy, a headless shot before and after; the tests are CI's (desktop rule).

2026-11-24. **Skin scatters light by a pre-integrated table at the mesh's curvature (ADR-794).**
womanblend's skin went red-brown wherever it was lit at a grazing angle (knees, shins, the
shadow side of the face): the `:skin` surface's wrapped diffuse tinted its whole wrap with one
`:scatter` colour. It is now Penner's pre-integrated skin shading: the diffuse light read from a
65 × 32 table (the cosine to the light, the curvature) of Lambert blurred round a ring by
d'Eon's six-Gaussian skin profile, built in Rust at first use and shared by both painters (the
GPU's as an `Rgba32Float` texture read with `textureLoad`). The curvature is the mesh's own, a
float a vertex found at upload from how its normals turn along its edges (`vertex_curvature`),
so no asset changes. **Breaking:** `:scatter` is a number now (how far light travels, 1 = human
skin on a mesh in metres; a `[r g b]` is refused with why) and `:wrap` is gone (ignored);
womanblend's `*skin*` and its second skin material need `:scatter 1.0` (or none) in place of
their colours. Checked: the table's numbers by a standalone calculation (flat row equal to
Lambert bit for bit; the light round the ring 1.0001 of Lambert's in every channel at every
curvature; red past the terminator at a finger's 8 mm radius 0.0195 against blue's 0.0001; no
band on a thigh), the curvature of a sphere (1/r exactly) and of a seamed strip, and her legs and
face on the GPU before and after. Run here: build, fmt, clippy, check-desktop; the tests are
written and compile but were NOT run (desktop rule) — CI's.

2026-11-24. **Three places a float function fell off the native tier for no reason of its own.**
Found from womanblend's frame (b3d-math), each with `dev/jit-state` and a 200 000-call loop.
(1) **`math/sqrt` under contracts.** `nest run`/`nest test` arm contracts (ADR-381), which binds
`math/sqrt` to a checking shim; `resolve_prim1` recognised the plain wrapper by its shape, so
every program in development paid a contracted call a root, 235 ns against 0.85 ns unarmed. It
now looks through a shim whose declaration is exactly `(number -> float)`
(`contracts::declares_arrow`), which the inline's own guard (a float or int that is not
negative in, a float out) cannot violate; any other declaration keeps the call, since the
inline would then skip a check that can fail. (2) **An unboxed int beside a float**
(`classify_float_operand`). The prelude's one-argument `-` is `(%sub 0 x)` and `/` is
`(%div 1 x)`; the literal reached the float path as an unboxed int, was classed `Never`, and
the arm deopted on every call until it latched (`float-pair-never-float`): a quaternion
product with `(- (* a b))` terms ran in 1.2 µs, 0.12 µs written `(- 0.0 (* a b))`. An `I64`
int is now a number known not to be a float: beside a float it promotes (KI-109's rule),
beside another int the pair still deopts with `FloatPairBothInt` (KI-114). An `I8` `Op::Int`
is a comparison's answer and stays `Never`. Six of womanblend's functions were latched by
this; none is now. (3) **The root of exactly zero.** With (1) the inline was reached by
functions that often root a zero length, where it deopted (`sqrt-float-not-positive`) and
latched two of them. The inline (VM and JIT) now answers a float zero of either sign with
the wrapper's `0.0` (`fsqrt` then `+ 0.0`, which changes no other answer), and
`is_canonical_sqrt_wrapper` requires the wrapper's zero branch to be the literal `0.0`.
Negatives, NaN and ints that are not positive still dispatch the wrapper. Tests:
`tests/jit_float_int_literal_test.blsp` (new; each arm settled native before its answers are
compared with the VM's) and `sqrt_call_site_inline_looks_through_a_contract_shim_it_cannot_violate`
in `eval/compile/tests.rs`. Run here: release build, fmt, the new `.blsp` file and
`jit_float_run_cache_test.blsp` (both green); the Rust test compiles but was NOT run, nor any
suite, A/B or fuzz-differential pass (desktop rule): CI's and the test machine's. Not done,
measured in womanblend's `docs/research/frame-time.md`: a message to a parked process is queued
on the sender's worker and no idle worker is woken to steal it (`wake_enqueue`), so a fan-out
to long-lived workers runs serially where a fan-out of spawns does not.

2026-11-24. **A detail tile for materials: a tiled micro-normal whose cavity damps the specular
(ADR-797).** womanblend's figure bakes one normal map for her whole body at half a millimetre a
texel, too coarse for pores, so close up her skin read smooth as plastic. A material's `:detail`
is now a small tile read `:detail-scale` times across the UVs: red and green a tangent-space
normal's x and y (the byte 128 is no tilt, so a flat tile is exactly nothing), blue the cavity.
Its normal is laid over the normal map's by the partial-derivative blend (two height fields
added: slopes add), its slope times `:detail-strength`; its cavity multiplies the specular and
the rim by `1 − :detail-cavity × (1 − cavity)` and leaves the diffuse alone. It is sampled at
its own scaled coordinates, so its mip level follows them in both painters (`triangle_lod`
takes the repeats; the GPU's derivatives are the scaled UVs') and it fades into its average
with distance: flat, and the tile's mean cavity. A fifth texture in the material group through
the sampler that was already repeating; `DrawU` is 192 of 256 bytes; the three new keys and the
handle are parsed strictly. Not read by `:hair` or `:strands`. `draw_uniform` and
`texture_bits` came out of `MeshGpu::render` as functions so a test holds them to the shader.
Checked: the arithmetic by a standalone calculation (a flat byte through the sampler is no tilt
to the bit; a flat tile over a bumped normal is that normal bit for bit; θ becomes
atan(strength × tan θ) to 1e-7; slopes add; `log2` of the level ratios exact; the byte gaps the
painted tests assert), and on womanblend on the GPU (so the shader validated on a real device):
her face at 0.3 m and her legs at 1.3 m, before and after, and split by term. Her tile
(`blender/export/skin/detail.png`, cells about 50 of its 1024 texels) at `:detail-scale 60` is
barely there at strength 1 and reads as fine pores on the nose and cheeks at
`:detail-strength 2.0`; scale 40 at 1.5 is bolder (cells 2 mm, a little orange-peel); scale
120 is under a pixel at that distance and has faded out, as it should. At 1.3 m nothing
glitters and the normal's effect is gone; the specular keeps the tile's mean cavity (0.83), a
slightly less oily sheen. Found on the way: womanblend's tongue material still has the old
`:scatter [r g b]`, which ADR-794 refuses, so the game draws nothing on a build from main until
it is a number (shots were taken with a temporary acceptance of it, removed again); and after
that refusal the process segfaults on the `brood-gui` thread at exit instead of just raising.
Run here: build, fmt, clippy, check-desktop's static gates; the tests are written and compile
but were NOT run (desktop rule) — CI's.

2026-11-25. **`assoc` on a vector inlines, and `math/tanh`.** Continuing the entry above.
(4) **`(assoc v i x)` on a vector** (`Heap::map_assoc_inline`, shared by the VM's `Prim3` arm
and `brood_rt_map_assoc`). The inline answered a map or a record and declined a vector, so
each call deopted to the wrapper and the arm latched off the native tier
(`map-assoc-declined`): any function that replaces one element of a vector, the commonest
write a simulation makes. The new binary showed it at once in four of b3d-skeleton's
functions (`turn`, `with-local`, `update-local`, `with-world-rotation`). A vector at an
integer index it has now answers a fresh vector, as `%vector-assoc` makes it; an index out of
range or not an int still reaches the wrapper and its error. Test:
`tests/jit_vector_assoc_test.blsp`. (5) **`math/tanh`**, written in Brood on `%exp` (no new
primitive): a series below 0.02, where the quotient of exponentials loses digits; the
quotient to 20; 1 past it. Within an ulp or two of the true value at the points checked
(`tests/math_test.blsp`). Asked for by womanblend, whose flesh layer levels a share off at a
ceiling with it. Run here: release build from a clean clone of main with this diff alone,
fmt, the two new `.blsp` files, `jit_float_run_cache_test.blsp`, `math_test.blsp`; womanblend's
scripted run (seven stretches, every layer's state checksummed) is bit-identical under the
old and the new binary. NOT run: the Rust suite, any other `.blsp` suite, A/B, fuzz.

2026-11-25 (ADR-793 follow-up). **`:strands` ribbons narrow where the strand runs at the eye.**
womanblend's hair is now wisps (ribbons 6 mm wide, textured with fine hairs); end-on they broke
into shingles. `strand_vertex` (CPU and shader) scales the width by the sine of the angle to the
line of sight, floor `STRAND_END_ON` 0.3. Run here: build, fmt, check-desktop's static gates; the
new test compiles but was NOT run (desktop rule): CI's.

2026-11-25. **A headless window the GPU draws: `BROOD_GUI_HEADLESS=gpu` (ADR-798).** womanblend's
figure is judged as the GPU draws her, and each look opened a window on its author's screen (and
drew nothing under a lock screen). The renderer's unit tests already drew into a texture on the
real device (`Target::Offscreen`, test-only); that target is now what a headless painting
window's frames go to when the switch says `gpu`: the offscreen thread holds a `GpuWindow` per
window (`GpuWindow::headless`: adapter asked with no surface, software refused as a window
refuses it, named once on stderr), paints each drawn frame when its queue is idle, and
`gui/capture` reads the texture back; `BROOD_GUI_DUMP` works as it is. With no GPU `gui/open`
fails. Measured on the desktop (RTX 5060 Laptop, Vulkan, driver 595.99.02; the adapter line
says so): a 320×200 frame of text, a rect, a turned quad and a line captured and dumped are
byte-equal, and 75 dB PSNR from the CPU painter's; womanblend's viewer stopped at one moment
of her clock, 1280×720, drawn off screen and in a window inside a headless compositor on the
same card, differs where two runs by either route differ (her hair's wisps: 2–11% of bytes)
and nowhere else (the room: at most ±1 in 0.02% of bytes, the same between two off-screen
runs); a face shot takes 18–20 s (8 of them the tool's settle) against 52 s by the CPU
painter at the same 900×970. Run here: release build, fmt on the files touched,
check-desktop's static gates, and the one new unit test
(`a_gpu_window_captures_the_frame_the_gpu_drew`, sabotaged red by taking the paint out of the
capture, restored). NOT run: the Rust suite, the `.blsp` suites, A/B, fuzz (desktop rule): CI's,
which has no GPU and skips the new test.

2026-11-25. **Functions holding a `(fn …)` literal go native under `BROOD_JIT_CLOSURES=1`
(ADR-803).** b3d-skeleton had 38 functions on the VM for good because each builds a closure
(the joint chain's world matrices among them, about a fifth of the game's tick). Both gates are
lifted for that class: the literal lowers as one `brood_rt_make_closure` callback running the
VM's own `MakeClosure` arm on captures staged on `roots` (a safepoint: handles beneath spilled,
roots base reloaded), and an arm that builds a closure is exempt from the call-mediated gate as
closure arms already were. A chunk calling `%receive` keeps the literal out, so receive chunks
are as they were. Opt-in, because default-on tiers the boot path's closure arms. Under the flag:
the whole `.blsp` suite (8873, 0 failed), the brood crate's 156 JIT/compile/tier/deopt tests,
and the new `crates/cli/tests/jit_closure_literal.rs` (five shapes settled native, answers equal
to the VM's; red with captures staged out of order and with the self-name unbound). Timing,
best of five: `nqueens` −16% at `BENCH_N=12`, `nbody` −5%, the other rows (spawn, startup
included) flat. NOT run: `make ab`/`ab-vm`, the fuzz differential, gcstress under the flag —
the gates for flipping the default.

2026-11-25. **…and by default: closure literals in the JIT, refined (ADR-803).**
b3d-skeleton had 38 functions on the VM for good because each builds a closure (the joint
chain's world matrices among them, about a fifth of the game's tick). The literal lowers as one
`brood_rt_make_closure` callback running the VM's own `MakeClosure` arm on captures staged on
`roots` (a safepoint: handles beneath spilled, roots base reloaded). Landed first as opt-in
`BROOD_JIT_CLOSURES=1` with a call-mediated-gate exemption; measured, the exemption won nothing
and admitted pure call plumbing (matmul +2.5% instructions, all compile), so it is gone, and a
chunk of only loads, calls and literals keeps the literal out. With that, no row is worse and
the lever is on by default (`BROOD_NO_JIT_CLOSURES=1` opts out): nqueens −9.8% instructions
(−16% wall at `BENCH_N=12`), latency −3.4%, spawn-live −1.9%, startup and the rest flat. A
chunk calling `%receive` keeps the literal out, so receive chunks are as they were. Guard:
`crates/cli/tests/jit_closure_literal.rs`, sabotaged red three ways. Run on the test machine:
the full sweep of benchmark rows both ways, `make test`, and the gates listed in the commit.
`make test` found one real bug on the way: native code raised `unbound` for a name an isolate
had unloaded since it compiled (`seq/keep` in `image_registrations_match_source`), where the VM
loads it again; a non-tail call now loads it, a read or tail head deopts to the VM's lazy path
(`jit_isolate_lazy_miss`).

2026-11-25. **Kernels at native speed: WASM numeric lists by copy (ADR-806), a narrow C ABI for a
project's own kernels (ADR-807), and `empty?` of a map in native code.** For b3d's skeleton
pass, whose Rust kernel (world-matrices, bit-identical to Brood) lost to Brood at the WASM
boundary. (1) An export of numeric-list parameters and a numeric-list result is called through
wasmtime's typed API: one runtime-typed list wrapper per direction delegating to wasmtime's own
copying implementations. 5 600 floats each way: 439 → 32 µs. (2) `native/open`/`call` load a C
library from the project's own tree (never `_deps`) and call `int32_t name(const double *in,
size_t, double *out, size_t)`; a crash names and quarantines the library (ADR-660's marks).
5 600 doubles each way: 19.7 µs. (3) Both take a vector of number vectors, flattened one level
in Rust: packing b3d's pose flat in Brood cost ~510 µs, more than its Brood pass. Its pose as
176 sixteen-float vectors: 14 µs native, 23 µs WASM. (4) `brood_rt_is_empty`/`first`/`rest`
declined every MAP, a leftover from records being maps (ADR-542 made them their own kind): a
plain map deopted every call until the arm latched (`is-empty-declined`: b3d's `within-reach`,
`reach-braked`), and a record slipped through to run its method nested. Now a map answers and a
record deopts (`tests/jit_empty_map_test.blsp`). Run on the test machine: the new `.blsp` files,
`wasm_test`, the new CLI tests, and sabotage of each guard; the full gates in the commit.

2026-11-25. **`math/clamp` and `contains?` at native cost (ADR-808).** From womanblend's frame,
~1 ms and ~0.9 ms a tick. Three costs, each general: a float `max`/`min` had no native lowering
and bailed the whole arm (now the VM's `extremum` exactly — ties and NaN keep the first, a
winning int stays an int); a contract made only of type variables (`clamp`, `max`, `min`) bound
a shim that could refuse nothing yet cost ~950 ns and hid the primitive (now no shim: a clamp
step under armed contracts 980 → 35 ns); `contains?` on a set called `%set-has?` and kept its
map branch inline, so it stayed on the VM (now `%set-has?` is `PrimOp::SetHas` and the map branch
a tail call: ~890 → ~56 ns from a native caller). First guards stayed green under sabotage —
the suite runs with contracts armed, so the `Max` op was never reached — and were rewritten to
assert on `math/clamp`'s own arm and the prim table; red under sabotage after. Also `make test`'s
`polymorphic_arithmetic` failed once inside a loaded full run (its trace shows `magnitude` never
tiered before the 0.1 s program ended); 30/30 alone and beside a suite since — a load-sensitive
test to watch. Disk was full mid-run; `target/debug` and `target/release-fast` cleared (asked).

2026-11-25. **Guards against the day's failure classes (ADR-809), and KI-411.** `make test-file`
(armed and unarmed), a shared `assert-settles-native`, exhaustive `emit_float_arith` and
`seq_op_needs_evaluator`, `BROOD_JIT_EAGER`/`make test-eager`, `merge=union` for the logs,
`scripts/next-number`, `native-kernels` in `RUN_FEATURES`, `make ab ARGS=--contracts`, and a
harder disk cleaner. `make test-eager`'s first run (8850/8851) found KI-411: a native loop never
ran a collection its builtin calls made due (warm `str` build: 1 collection, the VM's 3). Fixed by
the allocator flagging the crossing of the byte budget and `Heap::collect_if_bytes_spent` acting on
it after each builtin called from native code — one flag load a call (wordcount +4% against a
control build; asking `gc_due` every call had cost 13%). CI on the previous push
went red in the armed-from-source job: `contract.blsp`'s new `%contract-unchecked?` called
`string/starts-with?`, which the contract machinery may not load at boot; now `string/substring`
(a kernel native). Refactors: `probe_callback` (one table of JIT heap probes),
`cli_support::brood_state_dir`.

2026-11-26. **Records by key, results in rows, a cheaper `conj`, 64 contacts (ADR-810).** b3d's
asks: `{:records rs :keys ks}` for kernel inputs (native and WASM), `[count size]` /
`wasm/call-shaped` for rows back — its pose 334 → 25 µs a call. `conj` got a fixed 2-arity arm
over a new `%vector-push`, a builtin in tail position is now called directly from a native
caller, and a small append builds its inline store without a `Vec`: a `conj` loop 300 → ~100 ns
an element. The spill reserve counts a closure literal as the safepoint it is (24 womanblend arms
bailed `mkclo-spill-exhausted`). `MAX_CONTACTS` 16 → 64 (womanblend's room + both arms want 46); cost is per contact
used, and a test now holds the shader's literal sizes to the constant. Run: the touched suites
both ways (471/471, 36/36), the GPU/CPU contact tests (41/41), clippy on CI's flags.

2026-11-26. **The rest of womanblend's native-code gaps (ADR-811).** `count` of a record re-tiers
as a call after four declines instead of latching (`head-held`); `=` with a float lowers (IEEE on
two floats, structural otherwise) instead of bailing (`asked`, `drift-of`, `wanted`); a contract
shim declared `(int int -> int)` over `%rem`/`%quot`/bit ops is looked through (armed `math/rem`
301 → 14 ns); and a tail call to a builtin is called in place and its value returned, not sent
back through the caller's dispatch. Guards: `jit_count_call_test`, `jit_float_equal_test`, the
`resolve_prim` look-through test; each run in both contract modes. Run: `make test` and the
armed suite on the final tree.


2026-11-26. **`get` of a vector inline; `get-in` a native walk.** From b3d's hair frame
(`BROOD_JIT_BAIL_TRACE`: 60 674 `table-read-declined` deopts in `%get-in-walk` over 1 200
frames). `map_get_inline` / `map_get3_inline`, the rule the VM and native code share for
`get`, now answer a vector at an integer index (the element, or the default out of range); a
non-integer key still declines to the prelude's type error. `get-in`'s walk was a
has-then-get pair through `%get-in-has?` → `contains?` → `%contains-key?`, two of them named
helpers the profitability gate keeps on the VM (`call-mediated-boxed`) at ~1 µs a native→VM
crossing; it is now one 3-arity `get` a step with a sentinel default (a second sentinel tells
a stored sentinel from a miss) inside the self-tail loop, which stays native. `map/get-in` has
fixed 2/3 arities instead of `& default`. A three-key path through a vector 2 640 → 745 ns,
`(get (get v i) :name)` 475 → 106 ns. Worth knowing: with only the vector arm, `get-in` got
SLOWER (~5.5 µs) — the deopt had been dropping the whole walk onto the VM, where its helper
calls were cheap; native code paid a crossing a step. Guard: `jit_get_vector_test` (arms stay
native, zero deopts; sabotaged red in both contract modes). Run: `make test` 2711/2711, the
touched files both ways, `nest check` and `--strict`, clippy on CI's flags.
2026-11-26. **A contact's ring sized by what skin can squash, `:only`; soft flesh lagging its
bones, `:loose` (ADR-805, ADR-812).** womanblend's wall crouch swelled her thighs: one part driven
deep through the floor sized the floor's ring; the ring now goes by the press capped at
`MAX_SQUASH`. `:only [j …]` presses one limb's skin alone (a plane between her thighs). A draw's
`:loose {:palette j :amount a}` draws its soft skin toward a palette of damped followers the game
keeps (b3d-loose), by softness: no renderer state, alike on both painters. Run: the GPU/CPU
contact and scene tests (154/154), the new parity test on both adapters.

2026-11-26. **Hair at its real width: `:fibres` (ADR-813).** womanblend's chosen E1 hair into main:
exact coverage at a strand's real width (ShortCut, the nearest three a pixel lit), Karis 2016's
lobes varied strand by strand (`:strand`), a baked self-shadow (`:visibility`, `:density`), light
through hair only from a light whose shadow map knows what is in the way (the shadowless fill lit
the back of her hair white through her head), and `:clamp-planes` laying strands on glass. The
trial's env knobs became the material's `:density`. Run: the GUI suites, the fibre and clamp
parity tests on both adapters.

2026-11-26. **Skinning that blends rotations (ADR-814).** Le & Hodgins 2016's optimized centres of
rotation: `host::gui::centres` (walked over the surface's points, so seams do not crack),
`gui/skin-centres`, a mesh's `:centres`, both painters blending quaternions and stretches about
each vertex's centre, `gui/posed-positions` for probes. On womanblend: arms-up armpit squeezed
92% → 67%, collarbones 37% → 20%, the mat squat's bottom 40% → 29%.

2026-11-26. **Skin wrap light and cast shadows (ADR-815); contacts `:within` (ADR-816); hair fibres
tinted by their own colour (ADR-813 amended).** The light under the skin near the terminator takes a
cast shadow looked up just off the skin; a contact can act on one side of a plane only (womanblend's
knee meeting behind the knee, not over the kneecap); `:fibres`' self-shadow tints by each fibre's
transmittance from its colour, so hair colours no longer all read orange by a lamp. Run: the GUI
suites (164), parity of `:within` on both adapters.

2026-11-26. **An eye's limbal ring and scattering white (ADR-796); expression wrinkles and `:data`
textures (ADR-817).** The limbus a soft ring at the iris's edge on both sides, `:limbus [0.45 0.1]`
by default; the white lit by the skin model's scattering. A skin's `:wrinkles` lays two normal maps
by eight zones' masks and weights; textures that are numbers upload `:data` (raw, never
premultiplied). Both painters alike to the pixel (the wrinkle test: 139 against 211 on the CPU and
both adapters).

2026-11-26. **`seq/mapv` over a vector, natively.** From b3d's hair and springs profiles, where
`seq/mapv` → `map` → `into` was most of the frame: `mapv` was `(into [] (map coll f))`, six
calls the JIT keeps on the VM (`seq/mapv`, `map`, `into`, `seq`, `reverse`,
`%expect-collection`, each `call-mediated-boxed`) and two throwaway lists. A vector is now
walked by index straight into the result (`%mapv-vector`, a self-tail loop that lowers, `conj`
appending in place, ADR-511); every other collection goes through `map` as before. A 3-element
`mapv` 3.2 → 0.95 µs, 24 elements 6.6 → 4.8 µs, 176 even (the per-element `conj` dominates);
b3d's hair frame ~6% faster. Measured and dropped on the way: lifting the `call-mediated-boxed`
gate for named defns (a tiny callee 200 → 15 ns, but b3d's FK +20%, springs +12%: §7.1's verdict
stands), judging the gate on an arm's leaf derivation (no b3d arm has one that helps), and not
counting calls to builtins (31 more arms lowered, no frame-time win). Guard: `sequence_test`'s
native check on `%mapv-vector` (sabotaged red in both contract modes) and a cross-process mapv.
2026-11-26. **Contact shadows (ADR-818), GPU only; the CPU painter frozen as the fallback.** A
shadowed light marches 2 cm toward itself through the camera's depth view, so a lip shades the
teeth under it and a crease its floor where the shadow map cannot. New scene features go in for
the GPU painter alone from here. Also: the CPU painter's contact skip mask held 16 of the 64
contacts; it holds all of them now.

2026-11-26. **`seq/sort-by` sorts natively.** From b3d's stance, whose convex hull sorts eight
points several times a frame: `sort-by` of eight points took 35 µs (`sort` of eight ints, ~0.9),
through `map`, a Brood merge sort calling a closure per comparison, `reverse` and `map` again. Each
key is still computed once, now paired with its item AND its position as a `[key position item]`
triple, and the triples go to `%sort-cmp`: for any key that is not a record `%ord-compare` is the
kernel `compare`, the same `value_cmp` order, and the position settles every tie, so equal keys
keep their input order exactly as the stable merge sort did. A record key keeps the merge sort
(its `compare-to` is Brood's). Every pass is a self-tail loop that runs native, and the final
reverse is `%reverse-acc` (native), not `reverse` (kept on the VM by its builtin calls). Eight
points 35 → 3.5 µs. Measured by instruction count, not the profiler, which over-charges small
VM-bound functions here: it put `math/ceil` at 10% of springs and `wrapped`/`ease-share` at 14% of
a stance frame, where making them free saved 1% and under (so trig stays a call). Guards: the
stability tests in `sequence_test` (ties whose items run down, sabotaged red by dropping the
position) and the native check on `%sort-by-vector` (sabotaged red by routing vectors away), both
contract modes; a cross-process sort.

2026-11-26. **KI-412: a preempt through a re-tiered `count` call panicked the driver.** CI's bedit
smoke went red twice (`533a49199`, `129598bbb`) with `an unwound caller left no in-call journal
(ADR-401)`; the first time I read only its `remote_test` timeouts and filed it as the known flake.
A temporary dump of the unwound chain named it: `editor/buffer/buffer-length` → `count`, the caller
without a journal. ADR-811 lowers `count` of a record as a call after four declines, but
`unwindable` counted only bytecode `Call`s, so the arm journalled nothing for that call while the
`count` it called could still start an unwind. Fixed in the predicate. Reproduced ~1 run in 6
(`BROOD_J=2`, bedit `file_save_test` at `BEDIT_REF`), 0 in 40 after; the new
`preemption_shapes::an_unwound_count_call_returns_the_same_value` panics exactly so with the old
predicate. Run: `preemption_shapes` + `preemption`, `jit_count_call_test` both ways, clippy.

2026-11-26. **`BROOD_PERF_MAP`; three-argument `max`/`min`.** `BROOD_PERF_MAP=1` appends each native
arm to `/tmp/perf-<pid>.map` (`address size brood:<name>`), the file `perf report` reads to name JIT
code, so kernel sampling attributes native time to Brood functions with nothing changed in the
program. First use, on b3d's hair frame: only ~11% of samples are in JIT code at all; the rest is
the runtime's own (`exec_chunk`, the call dispatch, allocation, message copies) — the measure that
retired the sampling profiler's 10× over-charging of small VM-bound functions as a guide. `perf`
cannot walk through JIT frames (no frame pointers, no unwind tables), so the map names native time
but not the call chain into the runtime. `math/max`/`math/min` gained a three-argument arm, folded
as `%max`/`%min` fold (the rest list and `apply` cost ~20× two calls: 467 → 119 ns). Guards:
`cli::perf_map` (red with the writer disabled), and `math_test`'s three-argument agreement over ties
and NaN in every position (red with the fold order swapped), both contract modes.

2026-11-26. **KI-414: an imaged project module's errors named the wrong file.** womanblend's hair
crash read `std/seq.blsp:1270:69` for a line of `b3d-hair.blsp`. `%image-load-section` stamped a
section's forms with a file only for an embedded std module (KI-184); a project module's section
came back fileless, and whatever caught one of its errors (`try`, `seq/pmap`'s re-raise, the crash
reporter) filled in its own file through `or_file`. The project loader now passes the module's
path from `*module-files*`. Found by bisecting the shape until it flipped between runs: right from
source, wrong from the image. Guard: `nest::image_error_file` (sabotaged: `FILE nil`).

2026-11-26. **KI-415: a bare `require` re-evaluated a loaded project module.** `(require 'util)`
of a module registered rooted (`app/util`) fell through to the load-path filename probe, found the
module's own file and loaded it again, undoing live redefinitions (womanblend's film preludes).
The probe now resolves the file to its module through `*module-files*` and requires that. Guard:
`nest::require_bare_keeps_redefinition` (sabotaged red).

2026-11-26. **KI-416: the checker's joint fixpoint could cycle.** b3d-mass and b3d-hair read
"did not settle in 32 joint rounds"; 256 rounds did not help mass, so it was a loop, not a budget.
Reduced by deleting functions, then expressions, to three lines; a temporary trace of each round's
movers showed one return alternating `vector` / `vector<(tuple any)>`. `ascend_return` now joins an
answer that is not above the current one. b3d checks with one give-up left (gltf's widened
unions); no verdict over std/ and tests/ moved (check, strict, the 816 checker tests).

2026-11-26. **A sparse morph target's normals on vertices of their own.** `gui/mesh` took a sparse
target as one `:vertices` list for its positions and normals, but a glTF file holds a target's
POSITION and NORMAL as two sparse accessors with a list each: on womanblend's model none of 728
targets had the same two (3,455 vertices moved, 16,481 normals turned), so b3d's sparse read fell
back to filling every one (13 s). A target may now carry `:normal-vertices`, merged with
`:vertices` in one pass (both must ascend, as glTF's do), and `:vertex-type` /
`:normal-vertex-type` (`:u8`, `:u16`, `:u32`) so a loader hands the lists on at the width the
file holds them: 1,149 of her 1,302 sparse accessors are narrow. Guard:
`a_sparse_targets_normals_on_vertices_of_their_own_are_the_target_given_dense`.

2026-11-26. **`bytes/scatter`: a sparse accessor filled in one native pass.** b3d filled a glTF
sparse accessor with a `bytes/slice` an index, in Brood: womanblend's 2.4 million sparse values
took 13 s a read, which is why b3d kept every model's filled values in a 170 MB file beside it
(ten of them by now, 1.6 GB). `(bytes/scatter dense indices index-width values)` writes each
element at its index natively. Guard: `tests/bytes_test.blsp` "bytes/scatter" (held to the same
fill written a slice at a time).

2026-11-27. **A local `fn` whose body starts with a collection literal compiles.** The VM keys a
closure's compiled body on its first body form, which must be a pair (`compile::cache_key`), so
a capturing `(fn (x) [a b])` (or a map or set body) had no key and tree-walked on every call:
2.4 µs where the same body inside a `do` took 0.44. womanblend's viewer made 270 such calls a
frame and 50,000 at a start (91,866 fallbacks in a 100-frame run, 533 after). The `fn` lowering
(`eval/macros/patterns.rs`) now puts such a body inside a `do`, so its first form is a pair of
that one code position and it compiles like any other; nothing else of a `fn` changes (a
docstring stays leading). Found with `BROOD_DEFER_DBG`, which names an anonymous closure by its
parameters and body since 16b8cb088. Guard: `tests/vm_closures_test.blsp` "a closure whose body
starts with a collection literal" (what such closures answer; that they compile is read off
`BROOD_DEFER_DBG`, the perf counters being a build feature).

2026-11-27. **A reset or latched arm's native links are dropped by the code they point at.** A
JIT'd caller's fast link records the symbol its call site spells; a re-tier and the thrash
latch dropped links by the arm's OWN name, so a caller reaching the function through an alias
(`b3d-math/mat4-multiply` at the call, `b3d/b3d-math/mat4-multiply` on the arm; an imported bare
name) kept entering the code that had been taken away. A re-tier's fresh trial then counted the
old code's deopts and latched before the new code was in, and after the latch every call still
entered the latched native, deopted and re-ran on the VM: 5.5 µs a call where the function
takes 0.27, in 9 runs of 12 of a matrix-multiply loop (1 of 12 after, and that one at VM speed,
not deopting). womanblend's `womanblend-face/wanted` deopted on every call of every frame
(12,290 in a 520-frame run; none after). `Heap::invalidate_fast_links_to_code`, called with the
arm's code and its inlined upgrade's from `reset_arm_untried` and the latch
(`jit_runtime/deopt.rs` `unlink_arm`). Found with `BROOD_JIT_BAIL_TRACE`: the latch line's
`deopts=` kept counting past 16. Guard:
`a_callee_reached_only_through_native_links_still_gets_its_inlined_upgrade` drops its links by
code now. Still open: the same loop's first lowering guesses integers for floats read out of a
vector in about half its runs, and the float-context re-lowering that follows runs at 1 µs a
call where a first lowering that guessed right runs at 0.27.

2026-11-27. **A typed self-recursive function of a module tiers to native code; `seq/find`
checks its collection once.** The JIT's tiering election asks whether an arm's name still
names it (`record_self_global_ok`) and read the PUBLIC name, which under armed contracts
(`nest run`, `nest test`) holds the shim: every typed self-tail loop of a module answered
"rebound" at each election (`[jit-bail] reason=self-loop-name-rebound`, once every 128 calls,
for good) and never left the VM. It reads `contracts::self_call_binding` now, as the VM's own
self-call guard has since the `std/vt` grapheme loop. And `seq/find` called
`%expect-collection` at every step of its walk: three quarters of a find. Its walk is a
private `find-in`, vouched for once. `seq/find` over 36 items: 32 µs → 7 (womanblend's viewer
calls it about 70 times a frame). Guard: `tests/contract_test.blsp` "a contracted function's
self-loop tiers to native code" (red on 9beeb7d11 with contracts armed).

2026-11-27. **A process that stays dirty in a drain backs off its Phase-1 re-walk.** The drain
self-report's Phase 1 (roots, envs and LIVE ARMS) ran unthrottled for a small seed, on the
assumption that a small seed is cheap; but the seed counts arms and Phase 1 walks each one's
whole compiled tree, and a process whose loop never returns (a game's frame loop) runs the
code it started with for its whole life, so it is dirty in every drain armed after its first
redefinition. womanblend's viewer re-walked some twenty arms' trees every 64 safepoints for as
long as it ran: `rewrite_node` was the dearest function of the process, the collector 19% of
its game thread (`perf`, cpu-clock, a symbolised nest); `BROOD_RT_GC_FLOOR` raised out of reach
took its frame from 24.6 ms to 19.5. A small seed now re-validates at every report for its first
64 (so a process that stops running old code still acks at once), then at each power of two,
then once every 4096 (`tuning::p1_revalidation_due`). The collector's share after: 3%. Guards:
`p1_revalidation_tests`; `runtime_drain_completes`, `runtime_multigen`, `runtime_collector`
green. (`runtime_drain`'s parked-process test fails on this machine with and without the
change at load 20: a 5 s deadline.)

2026-11-27. **A vector's items replaced in one copy: a multi-pair `assoc`, and `seq/splice`.**
`assoc` on a vector copies it (7 µs at 3,000 items), and `(assoc v i a j b …)` was a
`%vector-assoc` a pair. womanblend's `womanblend-loose/lagging` put 20 joints' sixteen numbers
into a palette of 2,816 with 320 of them a frame: 10.5% of her frame, the dearest function of
her game by `nest`'s profiler (`profile/run`). `%vector-assoc-pairs` copies once for all the
pairs (the prelude's `%assoc-vec-pairs` is it now), and `%vector-splice` / `seq/splice` puts a
run of items in from an index in one copy, where two `subvec`s and two `into`s made three
(b3d-skeleton's `spliced`). Guard: `tests/vectors_test.blsp` "many items of a vector replaced
at once".

2026-11-27. **The JIT's cost gate admits an arm whose calls all inline away.** The
`call-mediated-boxed` gate refuses a first lowering to a named function holding a call and no
vector op or loop, and the leaf-inlined upgrade only follows a first lowering: a function
whose calls the inliner would have taken ALL of stayed on the VM for good. b3d-math's
`smoothstep` (three lines over `math/clamp`) took 559 ns a call; its spliced body takes 26.
`plan_general_lowering` now admits an arm whose `LeafInline::resume` chunk holds no non-tail
call. In womanblend's viewer 10 hot functions moved to native code (277 refused → 266); the
other 266 hold calls that remain, which is what the gate's cost model is about (§7.1 of
compute-frontier.md stands). Not measured on brood's benchmark rows: this machine does not
run them. Guard: `tests/jit_leaf_admit_test.blsp`.

2026-11-27. **The eager sequence ops walk each kind with a loop of its own; `into` a vector is
one copy; `contains?` on a map is native.** From womanblend's viewer, where `nest`'s profiler
put a fifth of the game thread in the prelude's sequence plumbing (`map` 13% inclusive, `seq`
5%, `into` 4%, `seq/keep` 8%, `%contains-key?` 3%). What each cost was the calls round the
work, not the work: from native code a function the cost gate keeps on the VM costs ~180 ns to
enter (a VM-to-VM call 76, native-to-native 27), and these ops were chains of such calls.
`%defseq` (`map`, `%filter`, `mapcat`, `seq/filter`, `seq/reject`, `seq/keep`) now defines two
private top-level self-tail walks an op, a vector's BY INDEX (walked with `rest` a vector costs
a view a step) and a list's, in place of one `letrec` loop over `seq`'s view; `seq/mapv` walks
a range and a list directly as it did a vector, appending with `%vector-push`; `seq/find`
walks a vector by index; `fold` and `%fold-source` hand a plain list on without the call into
`seq`; `into` a vector from a vector, list, nil, range or set is decided on two tags and is
one `%vector-concat`; `contains?` probes a map inline with `get`'s three-argument primitive
(`%map-get` with a default is a call, which is what kept it on the VM). Best of 25 batches,
this machine under load: `map` of a 4-item vector 2.2 → 0.9 µs and of 30 items 6.4 → 4.0;
`seq/mapv` of a 30-range 9.2 → 4.7, of a 4-item list 4.1 → 2.2; `seq/find` in 30 3.4 → 1.7;
`(into [] list-of-30)` 2.0 → 1.2; `contains?` on a map from a native loop 466 → 141 ns.
womanblend's serial tick 152 → 140–146 million instructions on its game thread (`perf`,
sampled). Found by the new tests and fixed: `(into [0] (seq/lmap xs f))` raised (a seq-view
is a `pair?`, and neither the kernel nor `append` walks one). Measured and not done: lifting
the cost gate again (her tick within 1%: the arms it admits meet `slot-int-guard` on float
code, 89 000 bail lines in 280 ticks). Worth knowing: a walk whose function once waited on a
message is `suspend-latched` for the process, so a native-tier assertion on a shared walk
depends on what ran before it. Guards: `tests/sequence_test.blsp` "the eager sequence ops walk
each kind of collection with a loop of its own" (every kind alike, order, calls once an item,
refusals by name, the walks native), `contains_native_test`. Run: 68 test files that use
these ops, both contract modes (2 835 tests); not `make test`, which this machine does not
run (`treesit_module_test`'s read-only grammar directory case failed in 2 of 5 such runs and
passes alone: not looked into).

2026-11-27. **A deopt no longer reads a `let` slot the next binding took (a miscompile).** A
deopt resumes at the last checkpoint, the last non-tail call native code finished, and the VM
runs again what native code ran since. The bytecode gives one frame slot to sibling `let`
scopes in turn, so that stretch could read a binding a later `let` had already stored over:
`(let (lag (let (wave …) (+ (helper) wave)) drop (let (worlds …) (- lift))) …)`, a float under
an integer guess at the `-`, resumed after `(helper)` and added `worlds` (in `wave`'s slot) to
its answer: `+: expected number, got vector`, on the first calls after the function went
native. Found in b3d's `hips-placed` by a womanblend session (a new binding before `drop`
failed "at random frames"; a `try` or a print, each a call and so a checkpoint, hid it).
Native code now checkpoints after a store over an earlier binding (`jit_plan::slot_rewrites`;
`jit_ckpt_depth` sizes the journal for it), in arms that journal at all: without a call a
deopt re-runs from ip 0, where every binding is made again before it is read. `load.rs`'s
note that a let slot is "dominated by this store, so a deopt's VM re-run recomputes the binding
before any read sees a stale slot" held only from ip 0. Guard:
`tests/jit_slot_reuse_deopt_test.blsp` (both cases fail on c807c63c7).

2026-11-27. **The checker: `append` answers a list whatever it is given.** `append_ty` gave
up (unknown) when an argument's element type was unknown, and `append` declares `any`, so a
function ending in `(append (map …) (mapcat …))` had a body the checker could not hold to
its declared `list`: three `[trusted]` warnings under `nest check --strict` after c807c63c7
(`editor/treesit/injection-problems` and `indent-problems`, `settings/file-diagnostics`),
which is what the pre-push hook and CI's `scripts/green.sh` run. The flat `list` now. Strict
over `std/` and `tests/`: zero warnings.

2026-11-27. **A tail call out of native code takes the native link.** A native function ENDING
in a call hands the call back to whoever entered it (`finish_nested`, outcome 4), which ran it
through `apply_value`: the arm looked up by hash (`compiled_arm_for`), the arguments copied, a
fresh driver started to find the callee's native code again. The same call NOT in tail
position took the fast link. `perf` on womanblend's game thread put 9.5% of it in that glue
(`dispatch`, `push_frame`, `vm_cache_arm_handle`, `vm_run_bc`'s entry). The staged call is now
made as native code makes a computed-head call (`jit_dispatch_call`): linked straight to the
target's native code, its arm found by the computed-call memo, with the native depth raised
for the hop as before (KI-11). The memo keeps a named function's entry across a collection
(only a LOCAL closure and its env move). womanblend's serial tick: 104.3 → 101.4 million
instructions on its game thread (`perf`, sampled, two lengths taken apart). Not measured on
brood's benchmark rows: this machine does not run them. Run: the 55 test files of the JIT,
tail calls, contracts, preemption and the checker; not `make test`.

2026-11-27. **Inside a closure, named calls and global reads use the inline caches.** The
call-site and global-read caches were consulted under the GLOBAL env only (`is_global`), the
guard standing for "no local shadows the name". So in the body of every closure that captures
a local — every `(fn …)` handed to `map`, `fold` or `seq/mapv` — each named call resolved its
head through the env chain and the global table and then looked its arm up by hash, and each
global read did the same walk, on every execution, on both tiers (`brood_rt_global_ic` 2.9%
of womanblend's game thread, `env_get` under it; the VM's `dispatch` under `exec_chunk` 4%).
`Heap::reads_global` asks what the guard meant: the env is the global one, or none of its
lexical frames binds the name — checked on each read, since a frame can gain a name and two
instances of a closure share a site. womanblend's serial tick 101.0 → 99.2 million
instructions. Guard: `tests/closure_global_cache_test.blsp` (a `def` seen at the next call,
a local of the same name winning, two instances of one closure).

2026-11-27. **`process_floor` collects the spawner's heap before it reads.** CI's first run
of c807c63c7 (with today's commits on top) read a parked process at 2 718 B against the
2 700 floor. Nothing new is allocated per spawn: a parked process's four cache tables are the
same before and after (`%ic-stats`), and the probe passes with its spawner spelled two other
ways. `seq/mapv` over a range appends item by item, each append a vector value of its own, and
since it walks the range natively no collection fell inside the probe's window: the reading
was the spawner's garbage. The probe runs `%gc-collect` before each reading; the same tree
reads 2 586, and the floor is 2 620.

2026-11-27. **An error raised under native code keeps its position.** The VM tags an error
with the position of the `Call` it came back through (`tag_pos`) and gives each trace frame
the place it was called from (`entry_site`). Native code keeps no instruction to read one
from, so once a function was hot an error its callee raised reached `catch` with no file,
line or column, and the frames native code recorded said a name and nothing else:
`(defn f (v x) (+ (nth v 0) (error "bad " x)))` described `{:file nil :line nil}` after a few
hundred calls. The call's site is recorded as the error comes back to native code
(`Heap::jit_error_site`: `brood_rt_call_slow`, the fast frame, the inline call's cold path),
and the arm's error block reads its position from the arm's own `site_pos`
(`brood_rt_trace_push`): the error's, when nothing nearer the raise gave one, and the entered
frame's. A native arm run at the driver's loop top gets its frame's place from the pending
VM caller (`attach_vm_trace_callers`). And when the native callee's own error has no position at all (a builtin's refusal, `%raise`
in a native `error`) and its caller is NOT hot, the driver tags it from its pending callers as
`attach_vm_trace` does. Still without one: a frame entered by a computed-head
call from native code, which has no site. Found by lifting the `call-mediated-boxed` gate on
a branch (`perf/lift-call-gate`: womanblend's tick 7% lighter, the eleven default rows within
noise in CI's `ab`), where `tests/rethrow_position_test.blsp` and the crash report's trace
failed once `error`'s callers were native: the gate had been hiding it for named functions,
and closures and loops had it already. Guard: `tests/jit_error_position_test.blsp` (fails on
0d3f559c6).

2026-11-27. **The JIT's cost gate admits a named function that does work of its own.**
`call-mediated-boxed` refused a first lowering to every named function holding a call and
no vector op or self loop (compute-frontier §7.1: "every row regressed" when it was lifted,
2026-08). It now admits such an arm when it holds a primitive of its own — arithmetic, a
comparison, a map or vector read, a map literal — and still refuses one that only forwards
calls. Why now: lifted outright, a 3D game's tick was 5% lighter and the eleven default rows
did not move (CI's Diagnose `ab`, twice); what had made every earlier trial on that game a
wash was the game's own model reader deopting 90,000 times at a big integer, not the gate
(b3d 68db8bb). Why not outright: with the forwarders native too, a parked process read 176 B
more in `process_floor` (more tables a process) and more native frames sat under `receive`s;
with the rule as it is the full suite is green and the game keeps the whole gain (her tick
94.9 million instructions against 95.1 lifted outright, 99.5 with the gate). What the lift
found on the way is fixed: an error raised under native code keeps its position (c18ce2dd5,
7cdd9009e). Left open: the fuller lift wants the receive-host check to see callees not yet
compiled (`arm_hosts_receive`; a version that reads the shared cache is on branch
`perf/lift-call-gate`'s history), and the spawn rows are not in `ab`'s default set.

2026-11-27. **A nursery's small vectors take their room from an arena; the computed-call memo
holds 32.** A vector of three to 32 items (a point, a quaternion, a 4×4 matrix) had a buffer
of its own: a `malloc` when made, a `free` when its nursery was dropped, for a value that
mostly dies before its first collection. `VecStore::Arena` takes its items from chunks of the
nursery's own `VecArena`, bumped through and dropped whole with the slabs; a collection copies
a survivor into the destination's arena (`flush_vector`), a clone or a promotion copies the
items out, and `reset_local_to` cuts the arena back with the slab. Inlining four items in
EVERY slot instead (tried the same day) cost `collatz` 10% and `bintree` 4%. The arena is boxed,
so a process that makes no such vector carries one pointer for it. And the computed-call memo
is 32 slots, not 8: every function native code reaches by a tail call is resolved through it
since d9c8d1d75, and eight direct-mapped slots thrashed. womanblend's serial tick 95.5 → 89.1
million instructions (three runs each, ±1.5); CI's `ab`: nbody −8.1%, no row slower.
`process_floor`'s floor 2 620 → 2 640: set that afternoon from ONE reading, the probe moves by
±15 B between runs, main reads 2 601–2 610, and the arena's pointer adds 8.

2026-11-27. **Keyword and symbol constants are three words in native code; an arm handle is
counted without atomics.** Every `(get m :key)` in native code called `brood_rt_const_load`
for its key: a keyword or symbol is an interned id that never moves, so its words are now
emitted as constants (native equality compares only the id's low 32 bits, so the zeroed high
half matches a heap keyword). And native code's call to a closure cloned the callee's
`ArmHandle` out of the computed-call memo and dropped it after, two atomic read-modify-writes
a call — a third of `jit_dispatch_call`'s own time — on a count only the thread running the
process touches: `ArmRef` counts in a `Cell` and is `Send`, not `Sync`, so a structure that
would share one between threads does not compile. womanblend's serial tick about 1% lighter
for each (three runs each); CI's `ab`: every row within noise.

2026-11-27. **A builtin's refusal in native code is located at the builtin's call.** Native
code calls a builtin directly through `brood_rt_call_native_fl`, and when the builtin refused,
nothing recorded which call it was: the error took the position of the call that entered the
native function (7cdd9009e's tag from the pending VM callers), one line off from the VM's.
`tests/jit_error_position_test.blsp` caught it as a flake in CI (whether the function had
gone native in time). The call's cold error branch now records its site
(`brood_rt_note_error_site`, so the hot trampoline keeps its register-sized arguments), and
the arm's error block tags the error with that call's position, as the other call paths do.

2026-11-28. **`bytes/f32-le`: a single read out of bytes as a float.** Brood could read
integers out of bytes (`bytes/uint-le`, a byte at a time in Brood) and nothing else, so a
reader of a binary format rebuilt every float from its bits in Brood: b3d's glTF reader and
womanblend's start spent most of their seven seconds on it (`b3d-math/f32-le`, a few
microseconds a float, called for every vertex coordinate of her body). `%bytes-f32-le` reads
the four bytes and builds the double from the single's bits as such a reader does (the sign
put on the magnitude's bits, so minus zero and a NaN's payload — a signalling one included —
come through as they are; the processor's conversion would quiet it): the same to the bit as
b3d's `f32-from-bits` on 300 000 patterns. Guard: `tests/bytes_test.blsp` "bytes/f32-le".

2026-11-28. **`bytes/f32s-le->`: numbers written as little-endian singles in one call.** The
other half of `bytes/f32-le`: a writer of a binary format built each single's bits in Brood,
then four bytes, then appended them all (b3d's `f32-le->`, a fifth of womanblend's start after
the read was native). Each number is rounded to the nearest single the IEEE way (ties to even,
subnormals kept, past the largest single an infinity), a NaN written as the quiet NaN with its
sign. The same bytes as b3d's encoder on 399 232 numbers of the normal range; below it b3d's
flushed to zero and this keeps the subnormal, as the standard has it. Guard:
`tests/bytes_test.blsp` "bytes/f32s-le->".

2026-11-28. **`bytes/f32s-le`: a buffer's singles as a vector, in one call.** The read side of
`bytes/f32s-le->`: a reader of a body's vertex positions read them a float at a time and built
a point for every vertex (womanblend's nipple weights, over her whole body three times at each
start). Each float exactly as `bytes/f32-le` reads it. Guard: `tests/bytes_test.blsp`
"bytes/f32s-le".

2026-11-28. **The inline fast frame's cold outcome names its callee by the code it called.** A
preempt unwinding through native code records each activation it passes, and records only an
arm known to be the one that ran: the call IC's, or the arm owning the code pointer. The
inline fast-frame path (§7.5) passed no code pointer to its cold callback, so when the IC no
longer named the callee (an inline swap changing its frame, an entry replaced) the resolve fell
to the callee's NAME, which an unwind refuses, and `jit_unwind_through`'s `expect` aborted the
process: "a native activation the preempt unwound through could not be named (ADR-401)", seen
once, in CI's bedit smoke on c00db0322. `brood_rt_xcall_cold` now takes the code pointer the
inline path called. Not reproduced here (it needs a preempt to land in that window); the
abort is the evidence, and CI's runs after this are the check. Noted on the way:
`crates/lisp/tests/preemption_shapes.rs` fails 2 to 4 of its 10 on this desktop at load 20 at
every commit of the day, this morning's included, and passes in CI.

2026-11-28. **`gui/image-thumbs`: many images decoded side by side.** womanblend's start decoded
her model's nine textures one after another, 0.4 s, most of it two PNGs of 18.6 and 11.3 MB.
Spread over processes (`seq/pmap`) the bytes went out and the pixels came back as copies, 35 MB
of PNG and about 150 MB of RGBA; here each thread reads the image's blob where it lies (an
`Arc`) and its pixels become the bytes value uncopied (`SharedBlob::from_owned_bytes`, which
`gui/image-thumb` now uses too, a 64 MB copy saved on a 4096² image). At most one thread a core,
each taking the next image; the answers are `gui/image-thumb`'s, in order. Guard:
`tests/image_test.blsp` "image-thumbs".

2026-11-28. **The exit gate shuts on a painter that is never idle.** GPU runs ending with a
SIGSEGV rose from one or two a day to about 15 an hour this morning, every one on the
`brood-offscreen` thread (the kernel's log: a jump into freed memory, or a fault inside
`libnvidia-glcore`), all while several sessions drew at once. The exit's `close_gate` tried the
gate's lock once a millisecond for a second, then gave up; a painter with frames queued lets go
of the lock between one frame and the next for microseconds and takes it straight back, so
under load the exit lost every try, gave up, and the driver's exit handler tore its state down
under a frame being painted. The read-backs of ADR-847/848 made each frame longer, and the
crashes followed. Now an exiting flag, read as each event starts, keeps every new event out,
and the exit waits only for the one in hand (5 s at most, said on stderr when it runs out); an
exit called from inside an event waits for nothing. Guard: `exit_gate::tests`, the
never-idle painter failing with the old shutting (the painter kept the gate for its full
second).

2026-11-30. **The GPU painters stop before any exit handler runs (ADR-858).** The SIGSEGVs on
`brood-offscreen` left after the exit gate (womanblend's start check, address 53) caught under
gdb: the game quit while the headless painter was compiling the scene's pipelines for its first
mesh, and NVIDIA's shader compiler had registered exit handlers of its own during that compile,
after the gate's `atexit` handler, so they ran first and tore its state down under the painter;
the gate then gave up after 5 s on a compile that could not end. Now `cli_support::exit` shuts the
gate before `std::process::exit` (which clippy refuses elsewhere), `run_on_main_stack` shuts it as
the runtime returns, and the shut waits out the event in hand, saying once after 5 s that it
waits. The start check's viewer run: 3 s and clean, where it took 5 s and printed the give-up
every time. Guards: `exit_gate::tests::an_exit_waits_out_an_event_longer_than_its_note`, clippy.
The never-idle painter's test now shuts once the painter has painted a frame, not after a 20 ms
sleep (on a loaded machine the exit came first and the painter had painted none).

2026-11-30. **Bounced light that varies over a room: a scene's `:probes` (ADR-861).** A grid of
SH irradiance probes, each nine coefficients in `:ambient-sh`'s order, looked up per fragment over
the eight probes round it (trilinear, DDGI's normal bias and back-face weight against leaks), in
place of the scene's ambient inside its reach. It feeds the diffuse ambient, the sheen's and the
rough reflections; the grid is a storage buffer at group 0 binding 11 (no sampled texture slot
was left), written only when its numbers change. Made by the game (womanblend's café bakes its
own from its boxes, sun and sky). Refused when malformed. Guards: the parse, the lookup's unit
tests, and four GPU tests on every hardware adapter (absent ⇒ the same bytes; a floor graded
smoothly between two probes as the CPU lookup says; a thin wall's dark side lit a tenth of the
bright probe, not half; outside the reach the scene's ambient), each sabotaged red.

2026-11-30. **Probes blended between two bakes (ADR-862).** `:probes` takes `:next {:sh …}` and
`:mix` 0 … 1: the shader draws each coefficient `a (1 − mix) + b mix` between the two grids, held
in one buffer, each half uploaded only when it changes, the mix a spare uniform lane. A game bakes
the next minute ahead and moves the mix every frame, so its bounced light no longer steps. Mix 0
and 1 are each grid alone to the byte on both GPUs; refused when malformed.

2026-12-02. **An occlusion map as the shadow of the lights with no shadow map (ADR-871).** A
material's `:occlusion-shadows true` scales every light that has no shadow map by the red of its
`:occlusion` map on that surface (the map alone, not the screen-space occlusion); off by default,
so nothing drawn before changes. For womanblend's teeth and tongue: her rim from behind and her
fill from the side, both without a map, lit her lower back teeth through her head. Bit 262144 of
the draw's flags. Guards: the parse (`occlusion_shadows_is_read_off_by_default_and_a_wrong_one_refused`)
and the shader's branch (`an_occlusion_map_shadows_the_lights_without_a_shadow_map_only_where_asked`).
Tests not run on the desktop: CI's.

2026-12-02. **A collection walks past atoms without a call.** `flush_value` answers an atom, and a
handle the pass does not collect, at once (`Value::heap_handle` plus `FlushForward::copies`, the
exact set `flush_value_grown` copies) before the stack-depth check and the call. A surviving
vector of floats (womanblend's skinning palettes, 2736-4656 floats each, several live at a
collection) was walked at ~8 ns an element: 445k floats were 6 ms of one minor collection's
pause, about 1 ms with this; the values visited in one such collection fell from ~700k to ~15k.
No semantics change. Tests not run on the desktop: CI's.

2026-12-02. **The old generation's slabs keep their room.** Two places threw it away, and each
regrowth copied a whole slab inside a collection's pause. A major compacted into empty slabs
(`Slabs::default()`), so the tenures after every major re-walked the doubling ladder; it now
compacts into slabs as large as the old generation was before it (`with_capacity_like`, as a
flip already did for the nursery). And the park-time trim shrank the old generation to fit: in a
process that parks every frame (womanblend's game loop between ticks), a trim fired whenever
the nursery's peak grew by half, and the next tenure copied the whole old generation into a
doubled slab. The trim now shrinks the nursery only; `hibernate` still shrinks both. Measured on
womanblend's course (headless GPU, 40 s): the visual workers' minor collections over 2 ms
fell from 9 to 2 and from 5 to 1. Tests not run on the desktop: CI's.

2026-12-02. **`%reverse-onto` walks a vector by index.** It took a vector through `%reverse-acc`'s
`rest`; now an index loop, as `reverse` already walks one. `mapcat` (each piece spliced through
it) and `%append-onto` gain: a `mapcat` of 100 three-item vector pieces 75 → 56 µs; list pieces
unchanged. Found by profiling womanblend's course (`profile/start`, all processes), where
`%reverse-onto` under `mapcat` was the top self-time function. Tests not run on the desktop: CI's.
2026-12-02. **Aging: a minor tenures only what survived the one before (ADR-872).** A game's
per-frame state, alive at every collection, was tenured and died old; now it dies young. On
womanblend's course (4 alternating pairs): majors 15 → 2, tenured objects ~4.1 M → ~0.63 M,
minor p99 ~3.5 → ~1.9 ms, worst frame 90–146 → 67–93 ms; minors twice as often, +0.5 s of
minor time per 90 s over three processes. Tests not run on the desktop: CI's and gcstress's.

2026-12-03. **A collection's dead space is freed off the pause** (`gc/reclaim.rs`). A minor's
pause ended by dropping the nursery it copied out of, freeing each dead vector's, string's and
map's buffer one by one (womanblend's course: most of each minor). Now that space goes to one
reclaimer thread, one space waiting at most while it frees another (else freed inline, as before;
a rendezvous left 3.4% of the course's minors inline, one waiting 1.1%, minor p99 2.9 → 1.8 ms).
In the pause stay only the dead holds on append buffers a live vector can share: only an old
vector's buffer can be (a survivor gets its own), so a buffer is marked when tenured
(`AppendBuf::old_held`) and a space notes the stores over marked buffers as they are made
(`Slabs::shared_vectors`); the pause lets go of those (a buffer's last hold excepted, which
goes with the space), so a live vector over the buffer holds it alone at once and its next
`conj` goes in place, as before. A debug assertion checks no such store goes unnoted. A first
cut walked every dead vector and let go of every hold, freeing each buffer whose last it was in
the pause: 130-180 us of a minor over `conj`-built vectors. Measured on a 65 000-object nursery
(`nest eval`, the same binary both ways): the free inside the minor 530 us inline → 4 us, 47 of 48
spaces handed over; with no shared buffers also 4 us; 300 rounds of `conj` onto a tenured
vector across 49 handed-over minors all right. The thread costs a process ~66 MB of address
space once (glibc's arena for a new thread, reserved, not resident: measured stand-alone;
`MALLOC_ARENA_MAX=1` 2 MB). Inline under Miri, on wasm and with `BROOD_GC_RECLAIM_INLINE=1`.
`BROOD_GC_TRACE` prints the drop apart, `(reclaimer)` or `(inline)`, each collection's whole
time and the process id. The course's frame A/B is still to run on a quiet machine. Tests not
run on the desktop: CI's.
2026-12-03. **A soft shadow's blockers are what stands in front of the light's own disc
(ADR-873).** The blocker search took every texel nearer the light within the shadow's whole
`:softness` as a blocker. One far across the map and high over the receiver covers none of the
light from there, but it raised the mean gap and widened a near blocker's penumbra: the shade of
Amy's jaw lay on her neck as a blob that changed shape as her head swayed (womanblend, the user:
"walking shadows"). The search now finds the widest light cone among the nearer texels, searches
that reach alone, and counts a tap only inside its own cone. GPU shader only (the CPU painter is
frozen, ADR-818). Guard: `a_blocker_beside_the_lights_disc_does_not_widen_a_near_shadow_on_the_gpu`
(211 against 225 before, 220 after, both adapters here); the lib's 41 `shadow` tests pass. The
whole suite not run on the desktop: CI's.

2026-12-03. **The shade inside an expression's fold (ADR-874).** `:wrinkles`' compress map's
alpha is now how open to the sky the skin lies once folded: the fragment's occlusion times `1 -
(1 - alpha) * pushed`, with the fold's own weight, on the GPU painter (`wrinkle_kept` in the mesh
shader). For womanblend's cheek dimple, which a tilt alone drew as a bump under a front light. Maps with no
alpha draw as before. Tests not run on the desktop beyond the one named in the ADR: CI's.

2026-12-03. **A cavity's own light (ADR-875).** A material's `:cavity` (0 … 1, with
`:surroundings`): what `:occlusion-shadows` takes from the lights comes back in part off the
cavity's walls, in the surroundings' colour. For womanblend's back teeth in a smile, which drew
black. Rides in `DrawU::sheen.w` as 1 + cavity; a material with none draws as before. Tests
not run on the desktop beyond the one named in the ADR: CI's.

2026-12-03. **A skin's flush (ADR-876).** A `:skin` material's `:flush {:map :weights :color}`:
an RGBA mask of four zones and their weights a frame multiply the skin's own colour toward what
a full flush leaves of it. For womanblend's Amy, who is to blush with what she feels. `DrawU`
grew to 544 bytes and a draw's slot to 768; the map is a seventeenth sampled texture, asked of
the adapter, left out of the shader on a device with 16. A material with none draws as before.
On the desktop only `cargo test -p brood --lib --features gui,gui-gpu host::gui` was run (419
pass): the rest is CI's.

2026-12-04. **A strand with no baked shade takes the hair's cast shadow (ADR-877).** A `:fibres`
strand whose mesh has no bake, or whose material asks for none of it (`:density 0`), was shaded
by neither the bake nor the hair's cast shadow: a mesh with no tangents is given a stand-in one,
which read as a bake. womanblend's Amy showed it as a glow either side of her neck, the rim
light behind her reaching the under-layer at her nape through all her hair. The draw now says
whether a strand is shaded by its bake (a flag bit); any other strand takes the cast shadow as
skin does. On the desktop only the new test was run
(`a_fibre_strand_without_a_bake_takes_the_hairs_cast_shadow_on_the_gpu`): the rest is CI's.

2026-12-04. **A surface may leave out its contact marches (ADR-878).** `:contact-shadows false`
on a material: its fragments make no march through the camera's depth view toward the lights
or along the reflection. For a scalp's cap under `:fibres` hair, which the marches cost 1.5 ms
of its 3.4 a frame on womanblend's Amy and never shaded. True by default; nothing else changes.
On the desktop only `cargo test -p brood --lib --features gui,gui-gpu host::gui` and the key's
own test were run: the rest is CI's.

2026-12-04. **The hair's cast shadow is read from a pyramid made once a frame (ADR-879).** The
hair's opacity maps are prefiltered by a compute pass into five levels of `Rgba32Float` a
shadow view (the nearest hair's distance, the light let through 2 cm and 7 cm behind it and
through all of it); a fragment loads 12 texels of it a light where it took 48 of the maps, and
the penumbra has no noise. womanblend's Amy: the scene 15.6 → 14.0 ms a frame, shadow 2.1 →
2.2 ms, the picture within 0.5 of 255 on average. A texel that kept the mean of the nearest
distances lit a strip of her temple beside the hair; it keeps the nearest. On the desktop only
`cargo test -p brood --lib --features gui,gui-gpu host::gui` was run: the rest is CI's.

2026-12-04. **A face's `:link` is an OSC 8 hyperlink in the terminal.** `{:link "file:///…"}` on
a text op: the cells keep the URL's key (`Style::link`, its hash, so the same URL is the same
cell from frame to frame), the screen keeps the URL (`Screen::links`, emptied by `[:clear]`), and
the writes open the link before its cells and close it where unlinked cells follow and at the
frame's end, control characters left out of the URL. A linked blank is never erased. The window
ignores the key. For plaude, whose transcript names files the user wants to open. On the desktop
only clippy and the build ran; the two new `screen` tests and the rest are CI's.

2026-12-04. **A sibling file no longer makes any prefix of its name "findable" to the checker.**
`%module-findable?` counted `util.blsp` beside the checked file as module `util` whatever it
declared, so in a project, where `src/app/util.blsp` is `app/util`, a `util/…` reference left
without its alias went unreported (plaude's `agent.blsp` lost `(:alias plaude/hooks …)` and only
its tests caught it). A sibling now provides `util` only when it declares no module, or `util`
itself. `nest check` over std/, tests/, bedit and plaude finds nothing new. On the desktop only
the checks ran; the new `gradual_checks` test and the rest are CI's.

2026-12-05. **`nest run` hands a flag it does not know to the project's `:main`.** Before, a flag
before the first word had to be nest's own: `nest run --scene face` was refused ("unexpected
argument") while `nest run face --scene x` went through, so a program with flags of its own had to
be started with a word or `--` first. `run` now carries `:program-flags`: from the first flag nest
does not know, that word and every one after it are the program's, as after a FILE (inside a
project a first word that is not a `.blsp` file already goes to `:main`). nest's own flags come
first (`nest run --for 6s --scene face`); one after an unknown flag is the program's. Outside a
project, where there is no `:main`, the flag is still refused. For womanblend, whose `nest run`
takes `--scene`, `--character`, `--clothing` and `--hair`. On the desktop only the checks ran; the
changed `nest_test` case and the two `blsp_dispatch` cases are CI's.

2026-12-05. **A `:fibres` hair's melanin by strand and along it (ADR-880).** `:melanin-map` (a
`:data` texture, `[melanin redness dye roughness]` a texel, read at the strand's own value across
and its place from the root down) and `:dye-color` change a strand's pigment the way pbrt, Blender
and MetaHuman do: the material's colour fitted to eumelanin and pheomelanin, their total scaled,
their red share moved, a dye's absorption added, back to an albedo by Chiang's inverse, so darker
roots, bleached tips, balayage, grey hairs and dye come out as plausible hair, its TT and TRT with
them. The map is bound in the regions map's slot, which hair never has. For strand-hair's bench,
whose cards bake the same arithmetic. On the desktop only the build, clippy and a naga validation
of the mesh shader ran; the new `native` and `gpu::tests` cases and the rest are CI's.

2026-12-05. **Fewer, wider strands where hair is thin on screen, and light scattered on through it
(ADR-881).** `:strand-lod true` on a `:fibres` material draws, for the camera, the leading share of
its strands (they are ordered at random at upload) each 1 / share as wide, the share its root width
in pixels at the hair's nearest point (an eighth at least, the shadow pass's own share);
`:scatter-through` lets the share of light a fibre does not pass straight, times its albedo, go on
through the hair in its baked shade instead of being absorbed, so fair and red hair stay lit on the
side away from the light. Both off by default. For strand-hair's bench. Also: two `gpu::tests`
expectations ADR-880 left stale (the draw's 560 bytes and its sheen's place) are brought up to date.
On the desktop only the build, clippy and the three new and changed tests ran; the rest are CI's.

2026-12-06. **A closure's capture frame is built in one push (`Heap::capture_env`).** `MakeClosure`
on the VM (`exec_chunk`) and in native code (`brood_rt_make_closure`) each built a frame with
`new_env` and then one `env_define` per capture, and every `env_define` went through the global
trace check, the global-scope test and the tenured-frame test to push one pair into a frame that
was fresh and LOCAL by construction. Both now call `capture_env`, which collects the staged roots
into the frame's `EnvVars` and pushes it once. Measured on whklat, `perf stat -e instructions:u
-r 5`: `nqueens` 788.8M → 781.6M (−0.9%, a capturing `fn` per `solve` call). `make ab
BASE=origin/main N=11` and `scripts/ab-bench.sh -n 15 --floor`, pinned cpu2: `nqueens` +0.0%
(floor 1.4%), `pipeline`, `wordcount`, `sort`, `supervisor` flat; `errors` read −12.5% (floor 0.0%)
and −14.7% at `--tier 1`, but its instruction count is unchanged (760.3M → 760.4M), so that is
layout, not this change, and is not claimed. Found while profiling and left for later: a `throw`
prints its payload into the error's `message` eagerly (`LispError::thrown`), ~6% of `errors` in
integer formatting, and the error box, message and trace are ~15% in the allocator; a lazy message
needs care where an error outlives its heap.
2026-12-06. **An offline path-traced reference for a scene (ADR-886).** `gui/path-trace scene
assets opts` renders a `[:scene …]` op — posed by the CPU painter's own skinning, morphs and
contacts, under the same camera, lights, ambient and materials — with a unidirectional path tracer
on every core: a binned-SAH BVH over triangles and strand segments, next-event estimation with
MIS, GGX over an energy-conserving diffuse with coat and sheen, skin by the painters' d'Eon profile
as a probe-ray BSSRDF, hair and `:hair` cards by pbrt's Marschner fibre BSDF of the same melanin,
eyes through `eye_seen`. Linear light out as OpenEXR or PFM, the picture through ADR-830's curve
(now `mesh::display_tone`) as PNG; deterministic by seed and progressive. Meshes and textures are
passed in, so it needs no window. On the desktop only the build, clippy (default and `gui-gpu`), the
new `host::gui::pathtrace` tests and a 16×16 run of the builtin ran; the rest are CI's.

2026-12-06. **KI-417: every native global read stalled on store forwarding; the inline-cache hit
is copied straight into its slot.** A Brood column refresh (min of 3 brood-only invocations at
`fee8c6db6`) read `wordcount` +21.9% and `persistent-map` +5.1% against the 2026-11-24 column.
`ab-bench -a` of the 2026-11-24 binary confirmed +22.4% / +9.4% (floors 0.0%); a `git bisect run`
over 317 commits, each built with its own Makefile and stdlib image and timed pinned best-of-11,
named `b03617718` (ADR-803's flip). Instructions unchanged, cycles +23%, `ld_blocks.store_forward`
+53%, 40% of them in `brood_rt_global_ic`: the commit's `Result<Value, i64>` return moved a
`Value`'s bytes 1–7 through a stack temporary as overlapping 4-byte stores that the copy into
`*out` could not forward from. `Heap::vm_global_ic_probe_into` copies the entry from the cache
table into the caller's slot. `ab-bench -b origin/main -n 11 --floor`, pinned cpu2: `wordcount`
−16.9%, `reduce` −8.7%, `persistent-map` −7.2%, `nbody` −5.4% (floors 0.0%), `sort` −4.3%, no row
worse (`strings` +3.8% re-ran +0.0% at N=21). Two tries that did not help and were reverted:
returning the status with `out` alone (the probe still built the temporary), and copying
`answer_or_park`'s answer in place. `docs/benchmarking.md` §7 has the trap: instruction counts
cannot see this.

2026-12-06. **`Value` is `#[repr(C, u64)]`: no padding, and native code writes the tag as a whole
word (KI-417's general fix).** Under `repr(C, u8)` bytes 1–7 of a `Value` were padding (every
payload sits at 8; KI-417's entry first said small payloads lived there — corrected), which LLVM
moved as overlapping 4-byte pieces when it took a `Value` apart, so a later load spanning two of
them could not be forwarded from the stores; and five JIT sites stored a ONE-byte tag
(`store_int`, the loop-carry reset, a self-call's boxed args), which a later 8- or 16-byte read
of the word cannot forward from either. Stage A widened the five stores (`wordcount` −4.8%,
`reduce` −4.5%, store-forward blocks −12% / `nbody` −23%); stage B made the discriminant a `u64`.
`raw_words` no longer reads uninitialised padding as integers. The layout test pins the
discriminant at 8 bytes (`size_of::<Discriminant<Value>>()`), sabotage-verified (red under
`repr(C, u8)`; a first version that wrote a `Value` over 0xFF bytes passed under the sabotage,
because the write copied the local's zero padding). `ab-bench -b origin/main -n 11 --floor`,
pinned cpu2, default tier: `sieve` −17.0%, `sort` −13.8%, `wordcount` −5.0% (floors ≤ 1.9%), the
rest within their floors; `--tier 1`: `mandelbrot` −12.5%, `fib` −7.3%, `nbody` −6.3%, `bintree`
−6.0%, `primes` +6.3% (floor 0.5%, re-run alone at N=21). That `primes` reading is code placement
in `exec_chunk`, not the change: instructions −0.8% and store-forward blocks −25% while cycles
rose, and the `make perf-symbols` builds of the same two trees read the new one 11% FASTER
(1.617G against 1.813G cycles). `ab-bench --counters` now prints instructions, cycles and
store-forward blocks per row and flags `stall?` (cycles up, instructions flat).

2026-12-06. **KI-418: leaf- and self-inlined arms kept their own tail calls as tail calls.**
`lazy_load_wait_parks` failed on the merged tree (9/80 under load): waiters for another process's
`http` load blocked their workers right after `%require-await`'s leaf-spliced upgrade installed.
A backtrace at the dirty block and the last slow-call head named `%require-await-loop` at
`%require-await`'s tail site: both inliners copied the caller's body with `shift_slots`, which
demotes every call (it exists to splice bodies into operand positions), so the upgrade made the
tail call nested and its `receive` could not park. `copy_keeping_tails` keeps them; 50/80 dirty → 0.
Pre-existing (`origin/main` booted from source: 40/80); the layout change only moved the timing.
Two structural guards, each sabotage-verified.

2026-12-06. **A `throw` of a value that prints without a heap defers its error's message.**
`LispError::thrown` printed every payload into the error's `message` when it was raised, and a
`throw` that a `catch` takes never reads it: the `errors` row spent its time formatting ints into
strings nobody saw. The 2026-09-16 attempt stopped at "a lazy message needs a heap at read time,
and `LispError` is heap-independent". It need not, for the values that print without one: nil, a
boolean, a fixnum, a float, a symbol and a keyword (`printer::display_immediate`, which
`write_value` now goes through for those kinds, so the two cannot print them differently). Such a
throw keeps the value in the message (`ErrorMessage`, a `OnceLock` filled on first read), and
every other throw prints as before. The message is a private field now: `message()` reads it and
`set_message` writes it. Whether a payload defers is a tag test (`prints_without_heap`): the first
cut asked `display_immediate(v).is_none()`, which formatted the int anyway, and measured +1.2%
instructions. `scripts/ab-bench.sh -n 15 --floor --counters` against `6c2ba60df`: `errors` 69 → 61
ms (−11.6%, floor 0.0%, instructions −12.4%), `errors-deep` −3.4% (instructions −3.5%). Guards: the
unit test `a_thrown_immediate_reads_as_printed_after_its_heap_is_gone` (each kind deferred, read
the same as the eager print before and after the heap is dropped, the tag test agreeing with the
printer) and `crates/cli/tests/thrown_immediate_rendering.rs` (an uncaught int, keyword and float
throw, and a monitor's `:down` reason), all three red with the deferred render emptied.

2026-12-06. **A caught `(error …)` builds only the fields it adds; an error map's keys are
interned once.** `caught_value` of a raised map (`error`, `assert`, a failed `match`, a contract)
called `to_value_map`, which allocated the message, kind and hint and built a whole map, then
looked five fields up in it and dropped the rest. `push_located_fields` now builds just
`:code :file :line :col :trace` onto the payload's entries, and `to_value_map` goes through it.
The keys a raise and its catch name (`:kind :message :code :file :line :col :hint :trace :fn
:at`) are interned once (`error::error_keys`) instead of per use in `%raise`, the rebuild and the
catch. A loop of `(try (error "bad " (math/rem i 100)) (catch e …))`, 200 000 raises, `perf stat
-r 5 -e instructions:u` with `BROOD_NO_CHECK=1`: 5.17G → 3.64G, 24.2k → 16.5k instructions a
raise (−32%). No benchmark row raises with `error`; the `errors` rows throw ints. `make test`
2811/2811.

2026-12-06. **An error's trace has room for its cap at its first frame.** `push_trace` grew the
vector from empty, four times on the way to `MAX_TRACE_FRAMES` (32) for an error unwinding a deep
stack, copying the frames each time. It now reserves the cap when the first frame arrives.
`ab-bench -n 15 --floor --counters` against `49a3675eb`: `errors-deep` 86 → 83 ms (instructions
−5.1%, store-forward blocks −44%), `errors` 62 → 61 ms (instructions +0.5%: its errors carry a
frame or two and now allocate room for 32).

2026-12-06. **Source file names are interned (`error::SourceFile`), so a trace frame is plain
data.** With a live stdlib image, `errors-deep` spends a third of its unwind recording frames:
`brood_rt_trace_push` cloned the arm's file name, an `Arc<str>`, for each of the 32 frames kept
(27% of the callback on one `lock incq`), and dropping the error decremented them again (7%).
File names are now interned once into a `&'static str` by `error::source_file` (a load interns
its file as it sets it, never per form), and every position, trace frame, compiled arm and call
site holds that: `TraceFrame` is `Copy`, recording a frame copies a pointer, dropping a trace
does nothing per frame, and `form_pos` no longer bumps a refcount per lookup. The paths a process
loads are a finite set, as its symbols are; the interner is listed in `process_wide_statics`
beside the symbol tables. `ab-bench -n 15 --floor --counters` against `2826bb3b`: `errors-deep` 85
→ 75 ms (−11.8%, instructions −6.4%, cycles −14%), `errors` −3.2%, `json` flat. A first run read
`json` +48% while another session's build held the machine (load 28); alone it is 0.0%.

An earlier profile of `errors-deep` put two thirds of its time in the tree-walker's `env_get`
on the main thread. That was the measuring binary: a `make perf-symbols` build has no stdlib image
of its own (`(stdimage/status)` said `:stale`), so every module loaded from source. Write one
(`nest stdimage` from the same tree) before profiling with it.

Not done: a `(throw "string")` copies the string into the message, ~410 instructions a throw
(637M vs 719M over 200 000 int and string throws), about a sixth of a minimal throw and catch.
A heap string cannot be read after its heap is gone and may move under the GC, so deferring it
needs the error to hold a refcounted handle to the bytes, which is the atomic traffic just taken
out of traces.

2026-12-06. **`push_trace` is inlined into its callers.** With the frames plain data, what was
left of `brood_rt_trace_push` was a store-forwarding stall: the callback built a `TraceFrame` on
the stack and passed it by value to an out-of-line `push_trace`, which re-read it with wider loads
(28% of `push_trace` on one `movups`). `#[inline]` lets the frame be written straight into the
vector. `ab-bench -n 15 --floor --counters` against `05bb8242a`: `errors-deep` 75 → 70 ms (−6.7%,
floor 1.3%; instructions −6.1%, store-forward blocks −73%), `errors` and an `(error …)` loop flat.
Over the day's five changes `errors-deep` went 89 → 70 ms and `errors` 69 → 61 ms.

2026-12-07. **Image-based lighting from a captured environment (ADR-892).** A scene's
`:environment {:width :height :rgb :intensity :rotation}` takes an equirectangular HDR map as
little-endian f32 bytes (read once by the blob's digest) and makes it the scene's whole ambient,
refused beside `:sky`/`:ground`/`:ambient-sh`; probes still stand in for it inside their reach. The
GPU makes each map once (`gpu/environment.rs`): a solid-angle-weighted box chain, six GGX levels by
filtered importance sampling (level 0 the map itself), and its nine SH coefficients, which lead the
storage buffer the colour pass reads at group 0 binding 13. Every diffuse ambient reads the
coefficients through the turned normal, every reflection of the surroundings the levels at the
lobe's roughness, under the same Karis fit and occlusions as before. The path tracer sees the map
and draws toward it by its light. On the desktop only the build, the parse, shader-validation and
path-tracer tests and the two GPU tests (a mirror's reflection to the level on Intel and NVIDIA,
a matte surface's irradiance to the level through the turn) ran; the rest are CI's.
2026-12-06. **An arm resolves its trace name once; a scalar worker's `throw` interns nothing.**
`CompiledArm::fn_name_text` holds `fn_name`'s spelling, set where the arm is built, so the three
places that record a trace frame (the JIT's callback, the VM's two walkers) read it instead of
looking the symbol up per frame. `brood_rt_i64_throw` interned `"throw"` on every throw to check
the global still binds the builtin (gdb: one `intern` per `errors-deep` iteration); the symbol is
interned once. `ab-bench -n 15 --floor --counters` against `c203d7446`: `errors-deep` instructions
−6.5% (wall −3.8% at load average 8), `errors` and `fib` flat. `make test` 2811/2811.

What is left of `errors-deep` is the loop around the `try`: `loop` is refused by the JIT
(`[jit-bail] arm=loop reason=chunk-outside-jit-subset`, the `TryEnter`), so every iteration's
`try`, call and add run on the VM (`exec_chunk` ~14% of instructions). ADR-400 kept arms holding
`try` off the JIT; lowering it is the next lever, for every hot function with a `try` in it.

2026-12-07. **The environment drawn where nothing is (ADR-893).** `:environment`'s `:background r`
(0 … 1, off by default) draws the map where nothing of the scene is, prefiltered to roughness r,
by a pass of its own ahead of the colour pass (one triangle; the colour pass loads its light in
place of the clear), its rays from the inverse of the jittered camera, exposed as surfaces are; with
`:temporal` it writes the motion of a point at infinity and the resolve takes a pixel's own motion
where no surface is in its 3 × 3. The path tracer's camera rays see it too. On the desktop the
parse, shader-validation, path-tracer and environment GPU tests ran (each pixel to the byte on
Intel and NVIDIA); the rest are CI's.

2026-12-07. **A reflection of the environment read no finer than its pixel (ADR-894).**
`ambient_radiance` takes ADR-795's `reflection_turn` and reads the environment's levels at the
lobe's roughness widened by the pixel's (their α² added, the pixel's the lobe `highlight_exponent`
resolves), so a far mirror ball over a banded map shows neighbours at most 6 levels apart where
level 0 left them up to 35; a flat mirror (curvature 0) is the same to the byte. Ran: the shader
validation and the environment GPU tests on Intel and NVIDIA.

2026-12-07. **The environment's passes timed (ADR-895).** `gui/scene-gpu-times` gains
`:environment`: two stamps round one compute pass holding every new map's dispatches, 0 on frames
that make none; the backdrop pass takes the colour pass's start stamp. One measurement by hand
(`environment_cost_on_the_gpu`, 1024², 25 glossy balls, a 2048 map): on the RTX 5060 the map is made
in 3.5 ms once, the colour pass is 1.87 ms under it against 1.07 ms under its `:ambient-sh`, 1.92 ms
with the backdrop; on Intel RPL-S 64 ms once, 124 against 106 ms.
2026-12-07. **Native code runs `try` (ADR-891).** An arm holding a `try` lowers: each region's
fallible instructions branch to a catch block of its own (`brood_rt_try_catch`, the VM's
own-frame catch: the arm's file, `caught_value`, `note_caught`, the heights a `brood_rt_try_mark`
noted at `TryEnter`), the stack beneath the `try` is kept for the handler with its handles and
body-rewritten slots spilled, and a frame handed to the VM mid-region gets the handler records
the VM's `TryEnter` would have made (`push_native_try_handlers`, at the deopt resume, the preempt
rebuild and the nested deopt). `BROOD_NO_JIT_TRY=1` opts out. Against `f3c080507`, live images:
`errors` −39% instructions (75 → 51 ms), `errors-deep` −6.8%, the rest within noise re-run
alone; a `(try (error …) …)` loop +6.8%, the native↔VM crossing of a variadic callee.

Two things the gates found. `preemption_shapes`' first-message harness never preempts a native
chain whose arms have not settled — a try-free native caller starved there too — so the native
`try` shapes live in the settled-chain harness (`a_native_try_over_a_native_loop_is_preemptible`,
`an_unwound_native_try_still_catches`). And `lazy_load_wait_parks` failed 38/40 under load:
`%lazy-require`'s `try` body reaches `%require-await-loop`'s `receive`, which nobody had compiled
when `%lazy-require` tiered, so `arm_hosts_receive` read it as receive-free and the waiters
blocked their workers until the suspend latch fired. A `try` body is where a receive must park,
so its walk is strict (`try_bodies_may_receive`): what it cannot see through keeps the arm on the
VM. 0/40 after. Also listed `LAST_ENVIRONMENT` (ADR-892's texel cache) in `process_wide_statics`,
which reddened the suite from `0fad6598d`.

2026-12-07. **Native code links straight to a `&` rest callee.** A call from native code to a
function with a rest parameter took `jit_dispatch_call`'s slow path — `vm_apply`, a fresh
`vm_run_bc`, `jit_tier` — only to reach the callee's own native code (`error`'s arm was native
all along: the `(try (error …))` crossing above). The link now builds that frame itself: the
arguments past the fixed ones folded into the rest list, as `push_frame` does
(`CompiledArm::frame_links_from_args`; an omitted optional with a real default still takes the
slow path), and a re-run after a deopt with no checkpoint unfolds the list back into the
arguments (`NestedFrame::rest`). A native loop calling a two-shape rest function: −41%
instructions (~700 a call). `raise` −2%: what is left of a raise is its map and string work, not
the crossing. `crates/cli/tests/jit_rest_link.rs` compares the VM and native answers over the
shapes (empty rest, many, an omitted optional beside the rest, captures, a raise, a deopt before
any checkpoint) and from sixteen processes; reading the re-run's arguments as a fixed frame's,
or leaving the rest slot unwritten, reddens it.
2026-12-07. **Shaped lights by linearly transformed cosines (ADR-896).** The GPU lights a shaped
light's diffuse by its polygon's clipped form factor (Lambert's), and reflects every shaped light
and emitter by Heitz et al.'s GGX fit, its two 64 × 64 tables the authors' numbers
(`assets/ltc_ggx.bin`, BSD, a storage buffer at group 0 binding 14), in place of ADR-795's box lobe
and the centre's Lambert: a rect 4 corners, a disc a 12-gon of its area, a sphere the disc of its
outline. Skin, an iris and a sheen take the light's vector form factor's way; hair keeps its
centre. The path tracer's spots shaped `:rect`/`:disc` are now those faces (they were spheres or
points). Against the path tracer, a matte floor under a 0.8 × 0.5 m softbox within 1 % (the old
way 36 % bright under it), rough and glossy floors within the fit's own error (the old way up to
5×); womanblend's lights move a skin 3 levels on the mean. Ran: the new GPU tests on Intel and
NVIDIA, the shader validation, the path tracer's rect test; clippy on the lib with `gui-gpu`.

2026-12-07. **Screen-space reflections (ADR-897).** `:ssr {:roughness-cutoff r :reach m :steps n}`
(or `true`; off by default): a glossy surface's reflected ray is marched through this frame's
camera depth view (quadratic steps, then six halvings, a 10 cm thickness) and where it lands read
from the last frame's seen light, kept over its exposure in a seven-level storage buffer
(`gpu/ssr.rs`, group 0 binding 15, half floats packed by hand) and seen through last frame's camera.
It is mixed into the environment's read in its place, under the same Fresnel, fit and occlusion,
fading by the cutoff, the edges, the reach and rays turning back to the eye; a lobe's cone picks the
level. No stochastic rays, so it looks the same without `:temporal`. A mirror floor shows a red
card's own pixel ([255 103 103] for the grey 164) and the environment where the card is above the
picture or nothing is hit, on Intel and NVIDIA. +0.67 ms on the RTX 5060 at 1024² all mirror. Ran:
the new GPU test (sabotaged twice), the shader validation, the parse; clippy on the lib with
`gui-gpu`. Not run: the full suites (CI).

2026-12-07. **Screen-space global illumination (ADR-898).** `:ssgi {:radius m :strength s}` (or
`true`: 1 m, 1; off by default): the light the scene's surfaces on screen throw onto each other.
`gpu/ssgi.rs` walks the camera's depth view at half resolution with GTAO's slices and a 32-sector
visibility bitmask (Therrien et al. 2023, sectors cut by the sine so each holds the same share of
the cosine), gathering the last frame's kept light (ADR-897's) from every surface that faces the
point and is not hidden by a nearer one, then blurs 5 × 5. The colour pass replaces the ambient's
and probes' light over the covered share with the found light, times the albedo, before the skin's
scattering; its occlusion stands in for GTAO's (and its multi-bounce fit) in the diffuse ambient.
Not on hair; the first frame is drawn as without it; nothing off screen bounces. A white floor
before a red unlit card: red less green 40 45 35 4 0 at 5, 15, 40, 80 and 160 cm, a red card
behind the camera nothing, the same on Intel and NVIDIA; +0.12 ms on the RTX 5060 at 1024².
Ran: the new GPU test (sabotaged: without the found light the floor only darkens, 144 to 120),
the shader validation, the parse, CI's renderer step (`--lib gui`, 521 passed), clippy on the lib
with `gui-gpu`. Not run: the full suites (CI).

2026-12-07. **Cascaded shadow maps for directional lights (ADR-899).** A directional light's
`:shadow {:cascades n}` (1 … 4, default 1: the one map as before) cuts its shadow into n maps along
the camera's view (Zhang's practical split, `:split` 0.75 by default, out to `:distance` or the
scene's farthest corner), each over the bounding sphere of its slice and snapped to its texels, so a
turn or a small move keeps every edge still. The shader reads the first cascade that holds the
fragment 34 texels inside its edge and blends into the next over a tenth of the map; biases and soft
filters are per cascade's texel already. Hair opacity maps, thin skin and the lifted skin look-up
read the same cascade. ADR-883's keeping is now per view: a camera move redraws only the cascades and
the camera's depth views. Long floor at 2048: a near pole's edge 3.5 cm against 11 cm in one map, no
seam at the three boundaries; shadow passes 39 → 123 µs on the RTX 5060. GPU painter only; not in the
path tracer. Ran: the new GPU test (sabotaged twice), the plan, parse, keeping and shader tests, CI's
renderer step (`--lib gui`), clippy on the lib with `gui-gpu`. Not run: the full suites (CI).

2026-12-07. **Fog and light shafts (ADR-900).** `:fog {:density d :albedo [r g b] :anisotropy g
:height m :falloff f :emission [r g b]}` (or `true`, a light haze; off by default): a participating
medium drawn by a froxel grid (`gpu/fog.rs`: a column every 8 pixels up to 192, 64 slices of one ratio
out to the farthest draw). A light pass, an entry point of the mesh shader's own module so it lights
a froxel with the surfaces' code, scatters every light through its shadow maps (cascades, cube faces,
spot maps) by Henyey-Greenstein, plus the ambient's mean and the glow; an integration marches each
column front to back (Hillaire's exact slice integral); the colour pass reads it trilinearly at
binding 17 (the fibres' group's last storage slot) at every fragment's own point (surfaces, hair,
fibres, panes, unlit, a skin's scattered light) and the environment's backdrop through the whole grid.
`:temporal` jitters each froxel and keeps a reprojected history. SceneU grows by three vec4, its slot
to 6400 bytes. Not in the path tracer. A wall 6 m off through 0.15/m lets through 0.406 against
exp(−σd) 0.405 (0.308 against 0.310 off-centre); a spot's cone in a dark room grey 117, its blocker's
shadow 0, beside 0; +51 µs on the RTX 5060 at 1024². Ran: the new GPU test (sabotaged four ways), the shader and layout tests,
the parse, CI's renderer step (`--lib gui`), clippy on the lib with `gui-gpu`. Not run: the full
suites (CI).

2026-12-07. **Temporal upscaling (ADR-901).** `:temporal {:scale s}` (0.5 … 1; `true` is 1) draws
the scene at s of its picture's width and height (the colour pass, the depth view, GTAO, SSR's
march, SSGI, fibres, skin scattering, fog) and rebuilds the picture's own pixels over time in
`fs_upscale` (`gpu/temporal.rs`), as TSR and FSR 2 do; the bloom, local exposure and finish run at
the picture's size after it. The jitter takes 8 / s² Halton points; the drawn picture's seen light
keeps each quarter of a pixel as a sample at its place; the guess weighs the 3 × 3's 36 quarters by
a narrow Gaussian of their distance in picture pixels, the sureness by Lanczos 2's main lobe; the
history (dilated motion over every sample, Catmull-Rom at the picture's size) is clipped by that
sureness and mixed by sureness gathered (at most 10); a disocclusion empties it; where no surface is
drawn round a pixel it is held within the 3 × 3's extremes. Textures read log2 s mips finer.
Finished from an interrupted session: its moving-card test at ½ was red (a ghost of 192 behind the
card, no surface to test on the background and the motion read from one sample); fixed by the
background's clamp, the motion searched in every sample and the history's distance the nearest
sample's. At ½ a still settles 0.87 levels / 31.9 dB from full size (stretched 26.0 dB), a line one
picture pixel wide keeps 0.86 of its peak at least; colour pass 2692 → 1245 → 726 µs at 1 / ⅔ / ½ on
the RTX 5060 at 900 × 1000 with GTAO and SSR. Not in the path tracer. Ran: the three upscale GPU
tests and the ghost test at ½ (sabotaged five ways), the parse and jitter tests, CI's renderer step
(`--lib gui`), clippy on the lib with `gui-gpu`, the statics test, `make check-desktop`. Not run:
the full suites (CI).

2026-12-07. **Depth of field recorded (ADR-902); `main` green again.** `f7477aff6` committed the
`:depth-of-field` read (`native::depth_of_field_spec`) and its lens (`mesh::DepthOfField`, `Focus`)
citing ADR-902, which was never written, so `every_adr_reference_resolves_to_an_adr` reddened every
CI run from it on. No session had the rest on disk; ADR-902 now records the design as written and
its status plainly: the key is read and refused when malformed, and draws nothing until the GPU
gather and the path tracer's lens sampling are written (listed in `handoff.md`). Ran: `doc_refs`.

2026-12-07. **Depth of field drawn (ADR-902).** `:depth-of-field` now blurs the picture on the GPU:
a gather after Jimenez's (far and near fields at half size, three levels, the near field's reach by
tiles, rings of taps shaped by `:blades`, a median and tent fill, a composite by coverage) on the
seen light after the temporal resolve and before the bloom and the finish; the path tracer samples
the lens itself. The near field also gathers what lies behind it, so a blurred foreground's own
edge shows the background, not its sharp self: without it the silhouette kept a step of 0.37 of its
contrast a column, with it 0.10. Its GPU test had read the near edge in red, which the finish curve
clips, and so failed while the blur was right; it reads green now. 0.69 ms at 1080p on the RTX 5060,
20.6 ms on Intel's integrated card. Ran: the lens, path-tracer, cost, shader and parse tests (the
hole fill sabotaged once), CI's renderer step (`--lib gui`, 539 tests, in two processes: in one
the Vulkan loader segfaulted naming a new texture after 90 to 120 GPU tests, a different test each
run, alone or on two threads, in tests this change does not touch), clippy on the lib with `gui-gpu`,
`make check-desktop`, `scripts/banned-names.sh`. Not run: the full suites (CI).
2026-12-07. **KI-419 fixed: two grammar-swap tests read each other's `:tsswap`.** The describe "a
grammar replaced at the same path and loaded again" loads a library under `:tsswap` in both its
tests, and the grammar registry is the OS process's; a describe's tests run in parallel, so when
the two shared one of the runner's waves of 4 one could read the other's entry. Reproduced on demand
with the two tests alone in a file under load (4 of 360 runs, either test), and every run with a
sleep between a load and its read; `:serial` fixes both (720 of 720, and the sleep probe passes).
The describe runs only where the JSON and TOML grammars are installed (`$BROOD_TEST_GRAMMARS`),
which CI does not do, so CI never ran it. Ran: the probes above, the whole file with and without
the bedit grammars and `treesit-grammars`, `doc_refs`.

2026-12-07. **KI-420 fixed; ROADMAP and handoff caught up.** `full.yml` on 2026-12-06 failed only
`gcstress-all`, on `gc_byte_trigger_test`'s native `str` build: a pinned GC floor turns the byte
trigger off by design, so a loop the JIT had made native before it started collected once where
the case asks for two. Reproduced 4 in 120 at 24 copies under stress (counts 1 or 13..99); the
case now skips under a pinned floor. That stress never collects inside a native loop is left as a
decision (`handoff.md` item 8). ROADMAP gained entries for ADR-799..902 (57, mostly the scene
painter); the handoff's State is 2026-12-07's. The checker's widened-union give-ups in b3d
measured: 17 distinct unions behind 524 reports, all data tables written as vector literals
(`handoff.md` item 1). Ran: the gcstress loop above, the file under stress, armed and unarmed,
`doc_refs`.

2026-12-07. **Motion blur (ADR-903).** `:motion-blur {:shutter s}` (0 … 1, the share of the frame
the shutter is open; `true` is 0.5, a 180° shutter) smears what moves along its motion: a tile-based
gather after McGuire et al. 2012 weighed as Jimenez's 2014 (`gpu/motion_blur.rs`: each pixel's half
streak from the colour pass's motion target, the longest in 32 × 32 tiles, the longest of the 3 × 3
round each, then taps along it counted where the nearer one's streak reaches, summed over the taps'
count with the pixel's own light filling the rest). It runs on the seen light at the picture's size
after the depth of field and before the bloom, local exposure and finish, so it works drawn smaller
under `:temporal {:scale s}`. The motion target was `:temporal`'s alone; a scene with the key draws
it without `:temporal` too (`SceneMotion::resolving` false: no jitter, turns or resolve). A frame in
which nothing moved skips the passes and is the key-less picture to the byte; one in which something
moved is finished one sample a pixel, so a still edge there can differ by up to 20 levels (measured).
A card moving 12 px a frame with the shutter open rises over 9.54 … 9.65 columns (a box of 12: 9.6),
keeping its row's light within 0.1 %; a camera pan blurs a near and a far card by their own motions;
a still card before a moving wall stays sharp to the byte. The first cut (bilinear tap reads, a soft
end a tap's spacing wide) fell 6 % short; reading each tap where its motion is read and ending a
streak over a pixel fixed it. 1.67 ms at 1080p on the RTX 5060 with every pixel moving, and the
motion target costs the colour pass 1.6 ms more without `:temporal`. Not in the path tracer. Ran:
the five GPU tests, the cost, shader and parse tests (seven guards sabotaged, each seen red), CI's
renderer step in its two halves, clippy on the lib with `gui-gpu`, `make check-desktop`,
`scripts/banned-names.sh`. Not run: the full suites (CI).

2026-12-07. **bedit's served-session flake fixed; `BEDIT_REF` → `47585e90`.** `remote_test`'s
checks read the last frame after 300 ms of quiet; under load the session had not drawn yet, the
drain returned `:none` and `r-frame-has?` raised `seq: expected a collection, got :keyword` (7 of
120 runs, 24 at a time). bedit `47585e90` waits for the frame that shows the text (0 of 240), and
keeps the pause before typing into a restarted loop, because without it the key landed at the end
of the document in 81 of 192 runs: a real race, `handoff.md` item 3. The smoke (`nest check`, the
headless boot, the full suite) passed at `47585e90`; 15 full bedit runs at the old pin passed too,
so the flake needs load to show.

2026-12-07. **Physical exposure (ADR-904).** `:physical-camera {:iso n :shutter t :aperture f
:frame-rate r}` (`true`: ISO 100, 1/60 s, f/2.8, 30 frames a second) exposes the light by EV100 =
log₂(f² / t × 100 / ISO), 1 / (1.2 × 2^EV100) after Lagarde and de Rousiers, times `:exposure`,
which keeps meaning a scale on the light (`Scene::light_exposure`, read by the colour pass's
uniform, SSR's kept light and the path tracer's toning). Named so because `:camera` is the
view-projection. The aperture is `:depth-of-field`'s and the shutter `:motion-blur`'s share (t × r),
whichever key gives it; both giving different values, or a shutter longer than a frame under the
blur, is refused. A card through four cameras from f/1.4 1/30 s ISO 1600 to a sunny f/16 1/1000 s
ISO 100 shows the formula's byte on the RTX 5060 and Intel RPL-S and in the path tracer, the EV100
read back within 0.005 stops. The shutter hand-over's first guard passed sabotaged (its case was
the default share); now it is not. No cost on the card. Ran: the two tests, three guards sabotaged,
CI's renderer step in its two halves, clippy on the lib with `gui-gpu`, `make check-desktop`,
`scripts/banned-names.sh`. Not run: the full suites (CI).

2026-12-07. **GC stress collects in native code; ADR-836/837 marked implemented.** Under
`BROOD_GC_STRESS` the byte trigger was off (a pinned floor), and native code has no VM safepoint,
so stress never collected inside a loop running natively: KI-420's red was that gap. Stress now
keeps a byte floor of one `BUDGET_UNIT` that survivors do not grow, so every fresh buffer makes the
next `collect_if_bytes_spent` collect. KI-420's case runs under stress again (120 of 120 loaded,
3000 collections each); `make gcstress-all` clean over 389 files; the Rust tests that set the flag
pass. `BROOD_GC_FLOOR` still turns the byte trigger off. ADR-836 and ADR-837 said "proposed" though
both shipped on 2026-11-27.

2026-12-07. **bedit: a key typed into a restarted served loop landed at the end of the document.**
`ed-served-fill-slot` read the buffer process's text with `buffer-sync`, which pairs it with its
version, and dropped the version, so the slot's link kept the adopted one until the seed push. A
key typed in between was based on it and rebased over every edit the dead loop made. bedit
`b4b1a511` keeps the version, as `hosted-resync` does; `remote_test` types into the restarted loop
at once again (43 of 96 loaded runs red with the fix removed, 0 of 192 with it, contracts armed
too); the bedit smoke passed. `BEDIT_REF` → `b4b1a511`.

2026-12-07. **The checker's widened-union note: tables are not counted, and each union counts
once.** b3d's 524 notes were 17 distinct unions, every one a data table written as a vector literal
(rows keyed by distinct literals: glTF attribute names, bone pairs) and iterated: the tuple keeps
each row exactly, and its element view, a fold of `union` over the slots, collapsed once per row past
four and counted each as blind, again at every re-typing. `Ty::union_of_slots` is that view, folded
as before (collecting every slot first and collapsing once cost 8% more instructions) but not
counted; the note counts distinct unions by a hash of their alternatives. b3d reports none; brood's
std+tests 15 where 22; `nest check` instructions unchanged on both (208.8 G, 418 G). Guards in
`check/tests/caps.rs`, each red with its half removed. Profiled on the way: union building is under
1% of a check; the checker's time is allocation, `Ty` clone and drop, and memory copies.

2026-12-07. **Auto exposure (ADR-905).** `:auto-exposure {:compensation :min :max :low :high
:brighter :darker}` (`true`: 0, EV100 −10 … 20, the middle 80 %, 3 and 1 a second) meters the seen
light each frame by a 128-bin histogram of log₂ luminance (`gpu/auto_exposure.rs`: workgroup sums,
then one invocation averaging the levels between the two shares), aims that at middle grey, holds it
to the EV100 range and adapts the kept EV100 toward it by 1 − e^(−rate × step), `:brighter` when
the scene got brighter and `:darker` when darker. The first frame and an `:accumulate` still snap;
a window steps by its clock (at most ¼ s), an offscreen target by a frame of the physical camera's
rate (30 without), so tests and recorded sequences are the same every time. The finish pass
multiplies by the gain (a storage buffer at its new binding 9) before the local exposure, whose grid
is read at the level before the gain. The local exposure's grid was not reused: per-cell, blurred in
place and only with its key. A dark and a bright card snap to within 0.003 stops of grey; a 3-stop
change adapts along e^(−3 t) and e^(−t) within 0.03 stops; a bright sixteenth of the picture is left
out by `:high 0.9` and pulls the card 0.69 stops with `:high 1`. Not in the path tracer. Ran: the GPU
test, the shader and parse tests, the local exposure's and bloom's tests, the timer's, three guards
sabotaged. Not run on this desktop: the cost test (written, unrun), CI's renderer step, the full
suites.

2026-12-07. **Film grain, chromatic aberration, vignette, lens flare (ADR-906).** Four keys, each off
by default, all in the finish pass (its uniform 32 → 80 bytes, no new binding): `:vignette
{:intensity k}` cos⁴ of atan(k × distance from the middle) on the light; `:chromatic-aberration
{:intensity px}` red read nearer the middle and blue farther out by px × distance at each sample
(bilinear, the same sample, so the multisampled finish keeps working); `:lens-flare {:intensity
:ghosts :halo}` Chapman's ghosts and halo from the bloom's glow (a glow made but not added without
`:bloom`); `:film-grain {:intensity :response :size}` a mean-0 unit-variance noise from a PCG hash of
the cell and the frame on the displayed light, less in the highlights. Measured: grain's mean within
0.3 % and its deviation 0.099 of 0.1, uncorrelated frame to frame; the aberration's edges within
0.35 px of the reads' geometry, at ½ under `:temporal` too; the vignette within 1.1 % of cos⁴; a
ghost at the point reflection and a halo beyond the source. Four guards sabotaged, each red. Not in
the path tracer. Ran: the four GPU tests, the shader and parse tests, the local exposure's and
bloom's tests. Not run on this desktop: any cost measurement, CI's renderer step, the full suites.
2026-12-07. **The checker is 24% cheaper.** Profiled on b3d (`nest check`, sequential, no
result cache) and cut where the time went, each step measured by instruction counts on a warm
binary: the scope maps on `Ctx` (`types`, `path_types`, `guards`, the alias maps, …) hash with
foldhash, not SipHash (−7%); they are copy-on-write `Arc`s, so a child scope shares its parent's
maps until it changes one, and `bind`'s clean-up of a name from a dozen maps copies only the maps
that hold it (−4%, then −11%); the shape tests that ask of every form "is this `(let (g c) (if
…))`, `(get m :k)`, `(not x)`?" read at most as many elements as the shape has, without allocating,
instead of collecting the whole form (−4%); `expr_ty`'s per-walk memo is swept only when it holds
something and dropped when it has grown. b3d 208.8 G → 159.3 G instructions (cycles −19%); brood's
std+tests check likewise. Output identical on brood (both gates), b3d and bedit. Left: `Ty` is 176
bytes and moved by value everywhere (memory copies are still 10% of a check), and its drop and
clone visit thirteen optional `Arc`s.

2026-12-07. **The checker is 35% cheaper** (b3d `nest check`: 208.8 G → 135.9 G instructions,
cycles 95.5 G → 67.5 G), continuing the entry above. A scope's variable types are a map shared
with the scopes it came from plus an overlay of its last eight changes (`ScopeTypes`), folded in
every eight writes: every `let` binds and every guard narrows in a fresh scope, and with the map
copied whole each time a body of N bindings copied N maps (−6%). `is_dead` asks the overlay and a
`never` list the shared map keeps, not every binding. The checker's per-walk memo tables
(`SPECIAL_MEMO`, keyed by whole argument-type lists, and the sig memos) hash with foldhash; `is_never`
of a single-term type tests it in place instead of cloning it into a one-element list (together
−10%). Output identical on brood (both gates), b3d and bedit; `ScopeTypes` has a model test against
a plain map and a folded-`never` case, both red with either half of the `never` bookkeeping removed.

2026-12-07. **The old scene ways retired (ADR-909), a breaking change to the gui API.** With every
b3d project on the environment, SSGI and the physical camera, the CPU painter's 3D went: its
rasteriser, shading, shadow and hair passes in `mesh.rs` (12,750 lines to 7,540), the CPU
renderer's scene pictures and mesh book. A frame holding a `[:scene …]` op is refused at
`gui/draw` in a window the CPU painter paints (`BROOD_GUI_GPU=0`, no GPU target, no `gui-gpu`,
`BROOD_GUI_HEADLESS=paint`; the error names which and the GPU painter) and at `gui/render-frame`;
`gui/capture` of a GPU window leaves it out, as it leaves the sprites. `:sky`/`:ground` are
refused by name, pointing to `:environment`; with no `:environment`, `:probes` or `:ambient-sh` a
scene has no ambient light (the old default was a grey fill nobody chose); a former sky and
ground is the `:ambient-sh` L00 = √π(s+g), L1-1 = 0.75(s−g)/0.488603. `:exposure` is re-documented
as compensation on the camera's exposure; it does the same. The tests that compared scenes on both
painters keep their GPU half, asserting what the CPU half asserted. Callers outside brood that
forced the CPU painter for scenes (womanblend's `b2d-shots`/face-shot, its film's `:cpu` painter,
`headless-gpu.sh`'s fallback; b2d's shots draw 2D only) are moving to `BROOD_GUI_HEADLESS=gpu`.
Ran: the changed GPU scene tests, `mesh`'s, the path tracer's, the scene parse tests, shader
validation, clippy, `make check-desktop`. Not run on this desktop: the full suites, CI's renderer
step, any cost measurement.

2026-12-07. **`symbol_is!`: a fixed spelling compared as an integer; the checker 41% cheaper than
this morning.** `value::symbol_is(sym, "let")` looked the symbol's spelling up and compared strings;
nearly every call compares against a constant word. The `symbol_is!` macro interns that word once
per call site into a process-wide id (ids are never recycled, as `RECORD_ID_SYMBOL` relies on) and
compares integers; `symbol_in!` does the same for a constant list (the checker's `is_one_of` and
`DETERMINISTIC_UNARY` scans). Converted across the kernel (some 500 sites, the compiler and
evaluator's form walks included); the function stays for a spelling known only at run time. The
checker's `list_items` returns a `SmallVec` of eight inline elements, so reading a short form no
longer allocates. b3d `nest check`: 135.9 G → 123.4 G instructions (−9%), and since this morning
208.8 G → 123.4 G (−41%), cycles 95.5 G → 63.2 G (−34%). Output identical on brood, b3d and bedit.

2026-12-07. **A spawned closure's large captured value is shared, promoted once (ADR-908).**
The design answer to handoff item 5 (the owner chose sharing over a lint). `copy_closure_into`
copies each captured value under a 1024-node budget; one past it is promoted into the RUNTIME
region and the child reads it in place, and the parent remembers it, so a pmap's `f` over a
large state is promoted once per fan-out where it was copied twice into every worker. Reused
only in the current RUNTIME generation, under the promote lock, so the shared collector's
"no old-generation handle arrives" premise holds. A 24-worker pmap over a 20 000-point state:
60 frames 3 630 ms → 136 ms. Spawn rows unchanged inside noise. `%shared?` (dev-tools) for
the tests; both contract modes, 15× under `BROOD_GC_STRESS=1 BROOD_GC_VERIFY=1`, each guard
red under its sabotage.

2026-12-07. **A native kernel's input and answer cross by a layout (ADR-910); b3d-hair's kernels
moved into b3d.** The owner's rule: 3D code goes to b3d, in Rust there. Moving `host/hair.rs` to
b3d's `native/` put its four steps behind `native/call`, doubles in and out, and gathering a lock's
maps into a list and splitting the answer back in Brood made the hair's frame 750 → 1 395 µs; the
decode alone (0.55 µs a point) cost more than the kernel. `native/call` now takes `{:layout l
:value v}` and answers `[:layout n l]`, `l` a small description of maps, lists, maybes, tuples,
ints and bools as doubles, written and read natively; a plain input flattens to any depth, nested
`{:records …}` included. b3d's `b3d-hair-native` calls the moved kernels with layouts and falls back
to b3d-hair's Brood reference when the library is not built or predates them. Frame, 22 locks of 7
bones: 779 → 786 µs mean of three, inside noise; per call `advance` 139 → 142 µs, `turned` 94 → 85,
`linked` 61 → 72; the parity tests still apart 0.0, and now red when a library on disk is not used.
The `%hair-*` primitives stay until womanblend's copy of b3d has advanced onto the move.

2026-12-07. **The hair's primitives leave brood (ADR-910, its second step).** womanblend's copy of
b3d advanced onto b3d's own hair kernels (`tools/deps.sh advance`: every name bound, the kernels and
the trees' tests; her start not judged on a machine without a GPU), so `%hair-moved`,
`%hair-advance`, `%hair-turned`, `%hair-linked` and `host/hair.rs` are deleted. `builtins/hair.rs`,
which held the cords' two primitives as well, is `builtins/cords.rs`; the three matrix and
quaternion helpers the cords took from `host/hair.rs` are `host/cords.rs`'s own.

2026-12-07. **The checker's `Ty` is 128 bytes, not 176.** Its two interval slots (`int_range`,
`len`; an `Option<Range>` is 32 bytes) live behind an `Arc` each, as every other refinement
does, read through `int_slot`/`len_slot`; a normalisation keeps the stored slot when it is
canonical already, so it allocates nothing. A compile-time assertion holds the size. b3d's
`nest check`: 109.7 → 104.8 billion instructions (−4.5%), cycles −5.5%; output identical on
brood, b3d and bedit; memory copies fall from ~10% of a check to ~5%.

2026-12-07. **A GPU process ends without the C exit handlers (ADR-911).** `nest run --for 6s` under
cage now and then died as it stopped, a SIGSEGV (addresses 24, 48) or `free(): chunks in smallbin
corrupted` on `brood-gui`. Stopped at `exit` under gdb: two NVIDIA driver threads named `brood-gui`
(named after the thread that made the device) in timed waits, beside `[vkcf]`, `[vkrt]` and `[vkps]`;
ADR-858's gate holds our threads, not the driver's, and the exit's handlers and library destructors
freed what those threads read. Once a GPU device is made, `cli_support::exit` and
`run_on_main_stack`'s return now flush stdout, stderr and C stdio and `_exit`.
`run_on_main_stack` takes a closure returning `()`. Ran: `cli_support::exit_handler_tests` (red with
the fix removed), clippy `--all-features` on brood, nest and cli, fmt, and under cage and gdb the fixed GPU run ending through `_exit` with no exit handler run
(status 0, output kept). Not run: the suites (CI); the crash is a race in the driver, so it was not looped here.

2026-12-08. **A `:fibres` ribbon's sides are ±1 (ADR-912).** `fibre_coverage` read a strand's distance
off its middle as `uv.x` (its side) times the drawn width, the edge at ±½, as every test mesh was
written; b3d's meshes and the documentation have the sides at ±1, so every strand of womanblend's
hair covered half its real width, and one thinner than a pixel between two pixel centres covered
neither (a sheet of 24 strands showed 16, the GPU's light of it about half the path tracer's). Now ½
`uv.x`; the six test meshes are written ±1. Ran: the six GPU tests that draw those meshes
(`a_fibre_strand_covers_its_pixel_by_its_real_width` red with the fix removed), fmt. Not run: the
suites (CI).

2026-12-08. **Light through skin crosses the first layer it meets (ADR-915).** `skin_through`
counted the air between a part and the skin in its cast shadow as tissue (the entry was the
shadowing part's near side). Each shadow view now also keeps an exit map, the nearest face turned
away from the light, in the second half of its own array, and a texel counts only while the point
lies within that first layer. ADR-864's test drew two open squares 2 mm apart; it is on closed
plates now, and a new test puts a plate over 8 mm of air above another, by a far light and by a
spot. womanblend's side-lit red rims were thought to be this; with `skin_through` taken out they
stay (ADR-815's lift, next). Ran: both GPU tests (the new one red with the exit test taken out),
fmt, clippy, womanblend's face shots before and after. Not run: the suites (CI).

2026-12-08. **The wrap at the terminator takes its shadow where it came in (ADR-916).** ADR-815
looked the red wrap's shadow up 8 mm × `:scatter` × thickness off the skin along its normal, 31 mm
on womanblend's face: from an eye socket or a nose fold that point was out past her nose's shadow,
and red rims shone in it under a hard side light. Now one red spread along the skin toward the
light. A new GPU test: a skin ball with a card's shadow over its terminator's band. Ran: the new
test (red with the lift: [24 0 0] in the shadow), ADR-915's two, the path tracer's tests, the
skin, terminator and scatter tests, fmt, clippy, womanblend's face side-lit and backlit. Not run:
the suites (CI).

2026-12-08. **A fibre's three paths as wide and as absorbed as the path tracer's (ADR-913).** A hair
bench (`gpu_scene::hair_bench`, a ball of 12 000 baked strands, ginger and dark brown, from the
front, from behind and from above, drawn on the GPU and in the path tracer) set `karis_hair`
beside the path tracer's hair BSDF. Its lobes now have d'Eon's widths at β (Karis's roughness² was
two to three times too narrow: TT from behind gave nothing), TT and TRT absorb by the fibre's
melanins (`fibre_absorbed`) where the colour to a power took the albedo for a fibre's
transmittance, their azimuths are fitted to the path tracer's averaged over the width, and R leans
toward the root. The path tracer's fibre frame runs toward the root, not as the mesh listed the
segment. The bench's backlit mean: ginger 0.12 → 0.66 (traced 0.28), dark 0.041 → 0.29 (0.16);
front and crown within a tenth band by band. The backlit overshoot is the grazing light let through
the hair over the crest (the bake's fit, womanblend's `:density`), not the lobes: a single sheet
draws 0.75 … 0.84 of the traced light from behind. Ran: both new tests (each red without its
change), the six GPU tests that draw strand meshes, the bench before and after on Intel RPL-S,
fmt, clippy. Not run: the suites (CI), the NVIDIA adapter (not offered this session), womanblend.

2026-12-08. **A fibre's paths along it as d'Eon's; the hair round it passes and sends back what its
melanins scatter (ADR-914).** ADR-913's backlit overshoot on the hair bench was not mostly the
light through many fibres: over the crest the light and the eye both run nearly along the strands,
where Karis's lobe (a Gaussian in sin θi + sin θo) drew 2.4 … 3.3 times pbrt's. Each path's lobe
along the strand is now d'Eon's, the path tracer's own (`hair_longitudinal`). A fibre crossed
passes dual scattering's forward share of its melanins (a_f ≈ 0.04 + 0.75 T), the backscatter is
the fibres' own A_b (a_b ≈ 0.06 + 0.15 T²) weighted by the hairs the bake counts behind the strand
and on by default (`:back-scatter` 1), and the sky lights a strand in its melanins' albedo. The
bench, mean against traced, ADR-913 → ADR-914: ginger front 0.78 → 0.97, behind 2.37 → 1.72, crown
0.70 → 0.90; dark front 0.70 → 0.76, behind 1.76 → 1.13, crown 0.97 → 1.09. Left: ginger from
behind, where the bake counts half the hairs toward the light down the crest's far side (8 mm cells
over a 1 cm layer) and `:density` 0.2 a fifth of that; b3d's bake is the cure. Ran: both new tests
(each red without its change), ADR-913's two, the six GPU tests that draw strand meshes, the native
material keys test, the bench on Intel RPL-S, fmt, clippy. Not run: the suites (CI), the NVIDIA
adapter, the path tracer's references again (ADR-913's, 128 samples), womanblend.
2026-12-08. **A scene chooses its curve: `:tone` (ADR-917).** ADR-830's luminance-only ACES fit
clips lit skin's red under a hard side light (18 to 19% of womanblend's side-lit skin at 254 or
255), which reads pale and flat. `:tone :agx` (Blender's AgX) and `:tone :pbr-neutral` (Khronos
PBR Neutral) are offered beside it, each set to show middle grey as it does; the default is
unchanged until the user has seen each. Unreal's per-channel ACES was measured (hue 15 to 21°
toward yellow on her lit skin) and is not offered. One WGSL file for the curves and their inverses
(`gpu/tone.wgsl`), shared by the finish and colour passes; the CPU's copies in `mesh`. Ran: the
four new tests (one on the GPU, Intel only), the lens test, the unlit-card test, fmt, clippy. Not run: the
suites (CI).

2026-12-08. **A dyed fibre keeps its dye (ADR-918).** ADR-914 fitted every fibre's absorption to
its two melanins, which took a `:dye-color`'s absorption back out: womanblend's dyed ginger drew
brown. A dyed fibre now keeps its whole absorption, on the GPU and in the path tracer; undyed hair
is unchanged. Ran: the new test (red without the change, both GPUs), ADR-914's two hair-bench
tests, the SSGI shader test, fmt, clippy. Not run: the suites (CI).
2026-12-08. **Bytes cross into a native kernel as they are (ADR-919).** The layout `:bytes` writes
a bytes value as its byte count, then its bytes eight to a double (the last padded with zeros), so
an image or a buffer crosses with no per-number walk; `native/written layout value` gives the
doubles a layout writes as bytes, so input a kernel reads every call (a rest pose, a groom) is
written once and kept. For b3d's cords and skin centres; no caller yet, nothing measured. Ran:
`tests/native_kernel_test.blsp` in both contract modes (red with the padding dropped). Not run: the
suites (CI).

2026-12-08. **The cords' solve moves to b3d; a missing kernel entry says the loader's reason.**
b3d's `native/src/cords.rs` is `host/cords.rs` with a copy of the mesh's f32 rotation-blending
skin (`joint_rotations`, `skin_matrix`, the weights summed to one), called as `b3d_cords_solved`:
`b3d-cords/cords-packed` writes the cords once with `native/written`, each frame passes them as
`:bytes`, and the kernel keeps what it read while the same doubles come. b3d's parity tests gained
a pivoted cord on two blended joints (to the bit), each red when the library is there but the
kernel did not answer. `%cords-*` stays until womanblend's copy of b3d advances. Found on the way:
libloading 0.9's error printed only `dlsym failed`, so b3d's `call-built` could not tell a library
built before a kernel (which should fall back to Brood) from one that will not load, and raised;
`native/call`'s errors now carry the loader's reasons (`undefined symbol: …`), held by
`tests/native_kernel_test.blsp` (red with the reasons dropped). Ran: that file in both contract
modes, b3d's cords, native and groom-native tests, b3d's kernel tests, both sabotages. Not run: the
suites (CI), womanblend.
2026-12-08. **A fibre with a melanin map keeps what its melanins cannot make (ADR-920).**
ADR-914's refit in `shade` stripped what ADR-880's `fibre_pigmented` kept of a colour beyond the
melanins, as it had a dye's (ADR-918): womanblend's Amy, asked a ginger redder than pheomelanin
makes, drew brown. Such a fibre now keeps its whole absorption, on the GPU and in the path
tracer; one with no map is fitted as before. Amy is ginger again, Krotua unchanged to under a
thousandth of a level. Open: d'Eon's pheomelanin cannot reach a bright ginger (ADR-920). Ran: the
new test (red without the change, both GPUs), ADR-918's and ADR-914's hair-bench tests, the
fibres draw-packing test, fmt, clippy. Not run: the suites (CI).
2026-12-08. **A strand is kept off the capsules once a frame (ADR-921).** `clamped_strand` tested
every hair vertex against every `:keep-off` capsule in every pass that draws it (fibres, their
shadows' two passes, both ribbon sides): half of womanblend's hair cost. A compute pass now keeps
each drawn vertex once into the posed buffer, only those the frame's strand share reaches (their
first-use order, kept at upload); the vertex stages read it. Her fibres' passes fell by half or
more (face 40 → 20 ms, portrait 50 → 22), the same still within 7 levels. Ran: the new GPU test,
the clamp-plane test, the strand GPU tests, the order test, fmt, clippy. Not run: the suites (CI).
2026-12-08. **An offscreen target holds one frame on the card at a time (ADR-922).** A headless
run submitted a frame every paint however far behind the card was; the scene timer then read back
a dozen frames in 600 ticks, and a timing's mean was whichever dozen came back (womanblend's room:
its shadow pass 15 ms on one run, 45 on the next). The offscreen target now waits for its last
frame before it submits the next, as a window's swapchain does: 300 to 360 frames of 600 read
back, mean 28.7 ms, p95 30.8. Ran: womanblend's room timing, both nests; fmt, clippy. Not run: the
suites (CI).

2026-12-08. **Skin centres move to b3d.** b3d's `native/src/centres.rs` is `host/gui/centres.rs`
with the decoding `Mesh::from_parts` does before it, called as `b3d_skin_centres` through
`native/call-blocking`; `b3d-gltf/with-centres` uses it. It has no Brood version (seconds for a
body in Rust), so the owner chose: without the library a primitive with neither its own nor kept
centres is skinned without them, said once a process. b3d's parity test (eight influences, u16
joints, u32 indices) matches `gui/skin-centres` byte for byte and is red with the index decoding
broken; the no-library path is held under `B3D_NATIVE=0`. `gui/skin-centres` stays until
womanblend calls b3d's. Ran: b3d's gltf, cords and native tests, its kernel tests. Not run:
brood's suites (nothing in brood changed but docs), womanblend.

2026-12-08. **b3d green again, and `make smoke-b3d`.** b3d's suite had failed since a doc example
of `b3d-hair/with-wind` still called `get-in` (ADR-506's rename), `nest check` warned three times,
and under `B3D_NATIVE=0` "a bust's keep-off reaches her skin down her back" held the fitted
keep-off's 3 mm bound, which only the library fits (its `a591532` keeps the old spheres without
it, by design): held now where the library fitted it, red with `body-keep-off` disabled and the
library loaded. b3d `9818663`: 373 of 373 with the library and without. `scripts/smoke-b3d.sh`
(`make smoke-b3d`, in `green-all`) builds b3d's kernels and runs `nest check` and the suite both
ways against this tree's `nest`: all four gates green (~2.5 min). Not yet in CI: b3d is private,
and a job needs a credential to check it out.
2026-12-08. **Every strand posed once a frame, a point at a time (ADR-923).** ADR-921 kept a
strand's points once a frame, but each colour pass still posed every strand vertex twice (now and
at last frame's palette, for its motion), and a strand mesh has two vertices a point. The kept
pass now runs for every strand draw, a point at a time where the mesh's vertices are two a point,
and stores its motion and self-shadow direction beside it; the vertex stages pose nothing.
womanblend's face view 63.8 → 54.0 ms on the GPU, portrait 89.3 → 60.0, the same still within 2
levels. Ran: the new test, the strand GPU and mesh tests, the shader validations, fmt, clippy. Not
run: the suites (CI).

2026-12-08. **The fibres' passes made for fibres alone; a kept strand's shadow read at its points
(ADR-926).** Ablation builds showed the fibres' front pass paid for the code compiled into it, not
the work it ran: `shade` is every surface's, behind run-time flag tests. An override `FIBRE_PASS`
in the fibre pipelines makes the surface known when the shader is made; a compute pass after the
shadow passes reads a kept strand's opaque shadow once a point for three shadowed lights, carried
along the ribbon. Fibres in her face view 20.4 → 13.5 ms, portrait 19.6 → 13.3, room 3.3 → 2.4;
pixels within 18/255 at the edge of her head's shadow.

2026-12-08. **The cords and skin centres leave brood.** womanblend calls `b3d-native/skin-centres`
(its change 537ecd4b73c8, trunk ef33aaa7c7d2) and its copy of b3d has the cords kernel, so
`%cords-*` (`builtins/cords.rs`, `host/cords.rs`), `gui/skin-centres`, `%gui-skin-centres` and
`host/gui/centres.rs` are deleted. The GPU tube test that borrowed `centres::centres` builds its
straight tube's centres itself. b3d's kernel test held the kernel to `gui/skin-centres` at run
time; it now holds it to that function's centres for its strip pinned as numbers (b3d `ecefff9`,
red with one changed by under a millionth). Ran: brood's related Rust tests (6 of 6; the tube's
GPU half needs a GPU), `make check-desktop`, `make smoke-b3d` on this tree: kernels, `nest check`
and the suite with the library green; under `B3D_NATIVE=0` four hair-rig tests time out at 120 s,
as they do on the installed brood from before the deletion (511f819be), so not this change.
womanblend's gate passed on whkbus (GPU), its landed-check here red only on the viewer's start
(no GPU).

2026-12-08. **The hair's opacity maps at 512 a side (ADR-927).** The hair's shadow passes were
bound by their pixels: 1024 maps, a texel half a millimetre at her head against strands drawn 3 mm
wide. At 512 her face view's shadow passes 8.7-10.6 → 5.6 ms, the room's unchanged; pixels within
24/255 (mean under 0.6), no edge softened. A test holds the shader's copy of the side to Rust's.

2026-12-08. **b3d's hair-rig tests under `B3D_NATIVE=0` off the 120 s ceiling.** Four timed out on
a loaded machine (load 24 on 12 cores): six tests each grew the bob or the ginger themselves, a
minute of Brood growing children apiece (the same CPU at b3d's green `9818663` and now, so not the
day's groom commits). b3d `92903ee` grows each once for the file; `12d983a` puts the process's
body back after, since `grow` sets it and the loading process runs the documented examples
(`b3d-bust/head-radius` read the bob's head, 103 for 112). The stance's `joint-world` target in
the handoff is gone: a walking frame profiles flat. Ran: `make smoke-b3d` on `194335a14`, all four
gates green (373 of 373 both ways).

2026-12-08. **A light that gives a point nothing is not looked for (ADR-928).** An ablation at
1920 × 1080 found `:contact-shadows` most of the room's and the café's colour pass; the march and
the shadow map were read for every light at every pixel, also for lights past their reach and
behind plain surfaces, whose terms are then zero. `shade` skips them first. Room 35 → 30 ms on
the GPU, café 73 → 55, the same stills within 1/255. Ran: 131 GPU, shader and light tests, fmt,
`make check-desktop`. Not run: the suites (CI).

2026-12-08. **A point wholly lit or wholly in shade is not filtered (ADR-929).** Each light map's
least and most depth over 8-texel cells and five levels above them, made after the shadow passes,
tell `soft_shadow` when every one of its hundred reads would agree; it then returns that answer
directly. Proven exact by a build that computed both and marked any difference (none in the room,
the face scene or the café). Café 50 → 46 ms on the GPU at 1920 × 1080, room unchanged (the pass
costs what the skip saves). Ran: the shader and shadow tests (52), fmt, `make check-desktop`.
Not run: the suites (CI).

2026-12-08. **A skin's soft shadows take fewer taps, and its terminator's shadow is its own
(ADR-930).** `:skin-shadows {:taps n :lifted bool}`, by default 16 taps and the point's own shadow
for the light scattered under the skin at the terminator: the room 31 → 21 ms on the GPU at 1920 ×
1080, her face within 11/255. A scene may ask for 4 … 32 taps and the old second lookup. Ran: the
parse, uniform and shader tests (20), fmt, `make check-desktop`. Not run: the suites (CI).

2026-12-08. **Every element combinator seeds its callback (the checker).** A lambda handed to
`map` and its siblings is walked with the element type as its parameter's; the list of those
combinators named four functions that no longer exist (`all?`, `none?`, `count-if`) and missed
`every?`, `seq/find`, `seq/filterv`, `seq/min-by`, `seq/max-by`, `seq/index-where`,
`seq/distinct-by` and `seq/group-by`, so `(every? (range n) (fn (joint) (seq/subvec … (* 16
joint) …)))` read `number` under `--strict`. b3d's strict warnings 233 → 217; the rest are
unannotated parameters reaching integer-only calls (`math/rem`, `seq/subvec`, `bytes/at`), which
only `sig`s would settle, and a `sig` is a contract armed under `nest run` (ADR-381): b3d's hot
per-strand and per-vertex functions are left unsigned. The test is red for `every?` with its entry
removed. Also b3d: every file through `nest format` (`a5a4977`, 76 files, the suite and its 247
documented names unchanged), and womanblend's copy advanced onto it. Ran: the checker tests,
`make prepush`, `make check-desktop`.

2026-12-09. **A strand is drawn as a curve through its points (ADR-931).** A `:fibres` strand
mesh's segments are cut by how far the strand turns at their ends (1 … 4 pieces) and drawn as the
Catmull-Rom curve through its kept points, where a segment is over 8 pixels on screen; tangents
kept by the pass that already reads each point. Her wave crests no longer corners. Amy's hair at
1920 × 1080: fibres +0.6 … +2.1 ms on the GPU. Ran: the strand and fibre tests (33), fmt, `make
check-desktop`. Not run: the suites (CI).

2026-12-09. **A type's hash no longer clones its terms or runs SipHash.** `Hash for Ty` listed
the terms by cloning them into a vector (`terms_vec`) and hashed each with a fresh
`DefaultHasher`, once per lookup of every memo keyed on argument types (`SPECIAL_MEMO` above
all): SipHash alone was 1.7% of a b3d check. It now hashes the terms where they lie, the head
term as `terms_vec` would give it (its binder flag unset), each with a fixed-seed foldhash; the
XOR stays, so a union's term order still does not matter. b3d `nest check` (sequential, no
result cache): 101.6 G → 98.1 G instructions (−3.5%), cycles −2.6%, three rounds each. Output
identical on brood (plain and `--strict`), b3d (both) and bedit. Dropping the alternatives from
the hash turns `union_and_intersection_are_commutative_as_sets` red. Ran: the 825 checker tests.

2026-12-09. **A file's facts hash with foldhash; the checker borrows spellings it only reads.**
`FileFacts`' twenty sets and maps (`file_globals`, asked by `expr_ty` for every symbol it types,
`inferred_fn_sig`, `declared`, …) still hashed with SipHash; they take foldhash now, as the scope
maps already did (`known_ns` stays the heap's shared set). The guard, annotation and lookup paths
that took a symbol's spelling as a fresh `String` (`symbol_name`, 1.7% of a check in allocation
and copying) to compare or search it borrow it (`symbol_name_ref`). b3d `nest check`
(sequential, no result cache): 98.1 G → 94.7 G instructions (−3.4%), two rounds. Output
identical on brood (plain and `--strict`), b3d (both) and bedit. Ran: the 825 checker tests,
clippy with `--all-features`.
2026-12-09. **Light wraps round a skin's convex curves, not into its hollows (ADR-932).** A mesh's
curvature is signed along each edge and held at 0 after the smoothing, so ADR-794's table wraps no
scattered red into a fold: Amy's lid folds, her lips' line and her nostrils lose 5 to 14 of
redness, her cheeks and nose tip keep theirs. Ran: the two curvature tests (`a_mesh_knows_how_sharply_it_curves`,
`a_trough_is_not_curved_and_a_ridge_is`), fmt, `make check-desktop`. Not run: the suites (CI).

2026-12-09. **The path tracer writes the normal it shades each pixel with (ADR-935).**
`%gui-path-trace` takes `:normals PATH`: the normal each pixel's first surface is lit about (its
diffuse frame's), world space and signed, as an EXR or PFM beside the render, so it lays beside
the GPU's `:show :normal` pixel for pixel. Asked for by womanblend's lid fold, which the GPU draws
turned from a lamp the trace lights it by, with skin as plain Lambert. Ran: the new test
(`the_normals_a_trace_shades_with_…`), the furnace and directional-card tracer tests, fmt,
`make check-desktop`. Not run: the suites (CI).

2026-12-09. **A process's first load is measured once it settles (ADR-936).** womanblend's game
process loaded her model to 240 000 old objects, just under the 256 Ki major floor; steady play's
trickle of tenured frame state crossed it 20 s in, and the major recopied 263 553 objects, 225 278
live, in a 15 ms pause in play. An aging minor that tenures under 1/64 of an old generation whose
4× is above the threshold now measures it once, as a major would (`Heap::major_measured`), and
`BROOD_GC_TRACE` says `[gc] load settled`. Ran: the two new tests and the GC tests beside them,
fmt. Not run: gcstress, test-both and the suites (CI or the other machine).

2026-12-09. **A specialized body is typed in its own scope, not its caller's (ADR-937).**
Call-site specialization typed a named function's body under the caller's scope, so a caller's
local `first` made the callee's `(first xs)` a call of it (`any` where every other caller got
`nil | int`) and the memo kept whichever caller asked first. `Ctx::body_scope` keeps the file's
facts and the walk's settings only. Two memo redesigns measured and refuted on the way (content-
keyed `expr_ty` memo +10.7% on b3d; specialization memo kept across fixpoint rounds −0.3%):
ADR-937 has the numbers. Ran: the 829 checker tests (two new, each sabotage-verified), `nest
check` on brood, b3d and bedit in both modes against the previous build (identical), clippy and
fmt via `make check-desktop`. Not run: the Brood suites (CI).

2026-12-09. **What the checker works out about an image function is kept for the run (ADR-938).**
Step 1 of `docs/checker-speed-plan.md`. Signatures, overloads and specializations of prelude and
loaded functions are worked out once per thread instead of per file and per round: in a clean
room with the file's view of the image logged and replayed before reuse, recursion broken by the
image's call-graph components, the two-deep specialization limit carried in the question. `nest
check`: brood −32% (`--strict` −17%), b3d −15%, bedit neutral; output identical on all three in
both modes. Four new tests in `check/tests/image_answers.rs`, each sabotage-verified;
`InferGuard` and its unit tests removed. Ran: the checker tests, `nest check` on brood, b3d and
bedit in both modes against the previous build, clippy and fmt. Not run: the Brood suites (CI).

2026-12-09. **Distant draws lie over one another in the order drawn (ADR-939).** A `:distant`
draw (ADR-856) now has pipelines of its own, less-or-equal and no depth write: a sky's clouds
blended over its opaque dome tied with it at the far plane's one depth and lost the test but where
rounding favoured them (womanblend's café: dotted streaks in the window's sky, or no clouds).
New GPU test `distant_draws_lie_over_one_another_in_the_order_drawn_on_the_gpu`, failing before
on both GPUs here (0 of 13 983 pixels showed the blended plane), passing after, with
`an_unlit_surface_and_a_distant_one_draw_on_the_gpu_as_meant`. Ran: those two, clippy and fmt,
the café's window before/after (womanblend docs/film/cafe-sky-2026-12-09). Not run: the Brood
suites (CI); the café's frame timing (on whklat).

2026-12-09. **The checker types only what it reads (ADR-940).** Step 2 of
`docs/checker-speed-plan.md` started by charging each typing to the place that asked for it.
The largest costs were answers nobody read:

- the diverging-guard scope after a body's last form;
- the exhaustiveness pass under `let`s with no `match` below them;
- binding types in the caller-derived site walk where no target is named;
- two places that typed a form twice.

The same-file return fixpoint now keeps each return while the facts it read (versioned per
name and kind) stand still. `nest check`: b3d −17%, bedit −20%, brood `--strict` −16%. Output
identical on all three projects, except that the depth-cap note now counts distinct
expressions.

Ran: the checker tests, sabotage of each guard, and `nest check` on brood, b3d and bedit in
both modes against the previous build. Not run: the Brood suites (CI).

2026-12-09. **A top-level typing question is answered once while what it rests on stands
(ADR-941).** The walk asks the same question again at each level: the same form, the same
scope object, with no fact written in between. About 17% of b3d's top-level questions are such
repeats. They are now kept per file, keyed on the scope id, the fact-write counter and the
image epoch. The global value-type pass no longer types `defn` bodies it then drops.

With ADR-940, `nest check` is now b3d −20%, bedit −22% and brood `--strict` −19%, with output
unchanged.

Ran: the checker tests, sabotage of each guard, and `nest check` on brood, b3d and bedit in
both modes. Not run: the Brood suites (CI).

### 2026-12-10 — checker speed: sharing answers without merging the passes does not pay

Tried keeping every costly typing answer below the top (checked against a stamp of the file
facts and the image epoch), then sharing child scopes between the walk and the inferencer.
Warm and sequential, it was level with ADR-941 or up to 1.2% slower, with identical output: a
scope's identity is fresh on every copy, and each side builds its own copy of every binding
scope, so the keys never match below the top. Dropped. The numbers are in
`docs/checker-speed-plan.md`; the remaining route is the merge (the walk returns the type it
checked).

The fair comparison for the committed work is warm and sequential (a first run rebuilds the
stdlib image; a parallel run's caches depend on how files land on threads): before step 2 →
ADR-941 is b3d 67.1 → 48.9 G, brood 176.8 → 137.5 G, bedit 998.2 → 732.8 G.

### 2026-12-10 — where `nest check`'s time goes now; the loader's co-located scan (ADR-942)

Timed `check_file_passes` by phase, warm and sequential, after ADR-941. On b3d, deriving
callers' parameter types takes 48%, same-file return inference 21% and the walk 20%. On bedit
the walk is 20% and loading 39%. On brood the walk is 40%. So the merge of the walk and the
inferencer is capped at the walk's share, and is not next. (perf's DWARF unwinding fails across
the checker's `stacker` segments; time phases with `Instant` marks instead.)

bedit's loading time was one probe: `%module-findable?` of a module named `editor`, asked once
per file, each time re-reading every `.blsp` on the load path (ADR-942). It is now remembered
per file while the file's modification time and size stand: 54.3 s → 0.97 s of probes.

### 2026-12-12 — native↔VM crossings re-measured; a nested call's staged head gets its spill slot

Handoff item 4 ("~1 µs around every function the `call-mediated-boxed` gate keeps on the VM")
re-measured on instruction counts. Since 2026-11-27 the gate refuses only arms that do no work
of their own, and such a forwarder costs ~220 instructions a call more than the same function
admitted, while its neighbours run on the VM too. The cliff was elsewhere: in `(f (g x))` the
compiler reads `f` first (KI-19), so it sits below `g`'s call, and the JIT's spill reserve
counted calls and collection reads as values needing a slot but not a global read or a
non-scalar constant (a string, a keyword, nil). Such arms bailed `call-spill-exhausted` and
stayed on the VM: `%reverse-onto`, `%case-check-test`, `%defn-check-name`, and user code of that
shape. `pushes_handle` (jit_plan.rs) is now the one list of what pushes an `Op::Handle`, and
`handles_below_safepoints` (prepass.rs) walks the operand stack as the lowering does, counting
only the handles a safepoint finds below its operands, so an arm that lowered before gets no
wider frame. A first version left keywords out (`emit_const` pushes them as a `Handle`) and
under-counted nqueens' `solve`, which then bailed `mkclo-spill-exhausted` (+14% in `make ab`):
the lowered-or-bailed arms of every benchmark row are now the same as before but for arms that
now lower. Shapes from a native loop: `(f (f x))` 3 678 → 1 696 instructions a call, a function
over a non-leaf callee 5 589 → 3 092. `make ab --floor`: rows noise (nbody's +15.7% in the
sweep was 0.0% re-run alone on a noisy box, instructions −0.9%).

What is left is in handoff item 4: a forwarder still refused between native neighbours pays a
fresh nested VM driver per crossing (7 389 an iteration in the trial; 3 599 with the gate
lifted outright, which won no row and was not kept).

Guard: `tests/jit_staged_head_spill_test.blsp` (two arms native, answers before and after
tiering, six workers), red with the fix removed in both contract modes. Ran: `make test`
2786/2786, the guard both ways, `make check-desktop`, `make ab --floor` twice.
2026-12-12. **The path tracer sees a distant draw round the eye, never in the world (ADR-943).**
The tracer placed a `:distant` draw where its model's translation put it, so womanblend's café
had its sun's card, 2.6 cm across and as bright as the sun, 1 m from its floor inside the room. It
lit a pool there where the sun cannot reach (the café against the trace: 225 to 0 in that pool).
Distant draws now keep their own hierarchies, posed by turn and scale. Only a camera ray that
leaves the world meets them, by its direction. New test
`a_distant_draw_is_seen_round_the_eye_and_lights_and_hides_nothing_in_the_world`. Ran: build,
fmt, the test binary compiled. Not run on the desktop: the test itself and the suites (CI).

### 2026-12-12 — startup re-measured on real projects; a warm check fingerprints each global once

Loading and project scaling, re-measured on scratch copies of bedit (312 modules, 529 files,
166k lines) and b3d (90 files, 33k lines) with the `release-fast` `nest`, on a box a womanblend
gate kept at load ~10 (read the user-time column; wall is noisy):

| | b3d wall / user / RSS | bedit wall / user / RSS |
|---|---|---|
| `nest eval` cold (no image) | 0.83 s / 1.5 s / 475 MB | 2.9 s / 7.8 s / 828 MB |
| `nest eval` warm | 0.15 s / 0.27 s / 127 MB | 0.53 s / 0.70 s / 273 MB |
| `nest run --check-boot` warm | 0.19 s / 0.30 s / 157 MB | 0.62 s / 0.80 s / 277 MB |
| `nest test` one small file, warm | 0.15 s / 0.25 s / 186 MB | 0.41 s / 0.64 s / 227 MB |
| `nest check` cold | 7.3 s / 26 s / 596 MB | 36 s / 195 s / 1.5 GB |
| `nest check` unchanged (replay) | 0.07 s | 0.07–0.10 s |
| `nest eval` after a leaf edit | 0.31 s | 0.95 s |
| `nest check` after a leaf edit | 1.1 s / 390 MB | 2.2 s / 917 MB |

A warm bedit `nest eval '(+ 1 1)'` materialises all 381 of the project's sections. The check
after a one-file edit is where the project, not the change, sets the cost: of bedit's 2.2 s
only 0.1 s is the re-check of the one file. The rest is `ensure-loaded` 0.44 s (the rebuild of the
module 0.21 s, the image rewrite 0.21 s, of which encoding and writing are 9 ms), the
whole-project lints 0.18 s, the require closures 0.13 s, the preload of every module 0.49 s,
reading the 7.8 MB text manifest 0.07 s and the reuse test 0.58 s.

The reuse test asked `reflect/check-deps-fp` once per cached file, and each call rendered the
fact of every global the file observed. bedit's 527 entries hold 363 000 symbol references, mostly
the same globals over and over. `reflect/check-deps-fps` fingerprints a batch with each fact rendered
once (`FactMemo`, deps.rs), and the reuse test and the restamp after a re-check each ask it once.
bedit's reuse test went from 582 ms to 152 ms and the check after a leaf edit from 2.2 s to 1.56 s,
with the same one file re-checked and the same eight notes. Guard
`a_batch_of_fingerprints_is_each_files_own_and_sees_a_shared_edit`, red with every symbol
memoised under one key. `crates/nest/tests/check_incremental.rs` goes red (2 of 6) with the batch
read at the wrong index. Ran: those, the eight `check_*` test binaries (15/15), `make check-desktop`.
2026-12-12. **A skin's light is spread under it, its pigment is not (ADR-946).** `:subsurface`
spread albedo times irradiance, so a freckle's or a lip line's pigment went soft and red at its
edges. The colour pass now writes the irradiance alone, and the skin's colour in a fourth
target. The finish lays the spread irradiance on each pixel's own colour. New GPU test
`a_freckles_edge_on_skin_stays_sharp_with_subsurface_on_the_gpu`. Ran: build, fmt, womanblend's
face stills before/after. Not run on the desktop: the GPU tests and the suites (the test
machine, CI).

### 2026-12-12 — a require closure is walked over a stack, and computed once per check

`project-check/project-require-closures` walked each file's closure with `(append (rest
frontier) deps)`, which copies the frontier at every step: 228 ms for bedit's 527 files (18 557
closure members, 12 µs each). It now pushes a module's requires onto a stack (80 ms, the same
closure for every file, compared against the old walk over all 527). `project-preload!` then
computed every listed file's closure a second time. It now computes them only for a file the
project's closures do not cover, one outside the source paths, so a plain `nest check` skips
that second pass. Guard `tests/check_require_closure_test.blsp` covers a chain, a diamond, a
cycle and a module-less script, and goes red with the transitive step removed.

### 2026-12-12 — a project listing is remembered per directory while the directory stands

One `nest run` lists the project's files four times or more: the loader, the image
fingerprint, the module index and the check. Each listing stat'd every entry twice, once in
`file/walk-files` to find directories and once in `file/regular?`, which costs 46 ms at 2 000 files.
`project/files-ending-in` now walks through a per-directory memo, `dir -> [mtime-ns listed-at
items]`, so a repeat listing costs a stat per directory: 46 → 4.5 ms at 2 000 files, the loader's
`collect` 26 → 1 ms, and the same files in the same order as before (compared on bedit,
`std/`, `tests/` and the 2 000-module rig). A symlink is re-resolved on every walk.

The first guard caught a real hole. An inode's times come from a coarse clock, so a file
deleted in the same tick as another was created left the directory's mtime unchanged, and the
listing still showed it. As git does for its index, a listing is reused only when it was taken
more than 2 s after the directory last changed (`*listing-settle-ns*`). A directory being written
to is listed afresh each time. Guard `tests/project_listing_test.blsp` covers creates, deletes,
renames, a nested change, symlinks and walk order, plus a settled directory changed under its
memo: a change in the listing's own tick (the mtime put back to it), and an mtime moved to
another past time. It goes red with the mtime comparison removed and with the settle window
removed.

### 2026-12-12 — a fingerprint is hashed as it is produced

With each fact memoised, half of a batch of check fingerprints was building each file's fact
string (~35 KB on bedit, ~690 globals) and growing its buffer. `FnvStream` feeds the same pieces
to FNV-1a as they are produced, which gives the same stamp: bedit's batch 192 → ~170 ms. Of what
is left, ~55% is rendering the 58 750 distinct facts (`fact_of_sym`) and the rest is walking 363 000
references. Guard `a_streamed_hash_is_the_hash_of_the_concatenation` (deps.rs) goes red with
the stream's multiplier changed.

### 2026-12-12 — an edit reloads the project (Finding 5); the image rewrite after an edit 185 → ~110 ms

**Finding 5 (`large-project-scaling.md`, queue item 8, needs a decision).** A check after a
comment edit to bedit's `codefold` reloaded 305 of 312 modules (`ensure-loaded` 1.25 s of
2.5 s). ADR-419 counts every module prefix in a file's text, transitively. Under that rule an
edit to 263 of bedit's 312 modules reloads 251 or more, while requires alone give a mean of 14.
A read-only audit found sections carry no compiled state (closures are body forms, recompiled
per process), but they do freeze name resolution, macro expansions, sig type scoping and
values captured by load-time calls. So a narrower rule has two kinds of edge, interface and
value; the doc has both designs. New `BROOD_IMAGE_TRACE` lines name the partial rebuild's
changed, edited, pinned and invalid sets (`[image] partial:`), and time `write-image`'s walks
(`[image-write-walks]`).

**The rewrite after a true leaf edit.** Of its ~180 ms, 6 ms was encoding and writing:
- `registrations-by-module` took 62 ms over 8 000 entries because `%add-reg` appended with
  `append`, copying a module's vector per entry (`keymaps` owns 712). `conj` (ADR-511's append
  buffer) brings it to ~23 ms.
- `%image-write` rescanned every baked-in std module for the footer's signature index on
  every write (~45 ms). A write that copies sections now takes the index stored in the image it
  copies from. A copy is only made by the partial rebuild, which requires an unchanged build,
  and the index depends only on the build's baked-in sources. 54–65 → 15–18 ms. Guard
  `image_section_sigs::a_write_that_copies_a_section_keeps_the_signature_index_it_copied_from`,
  red with an empty index written on the copy path.

Left: grouping globals into sections (~15 ms) and the KI-357 credits walk (~21 ms). Both are
O(project) and want the kept modules' answers carried from the previous record (Finding 4).

### 2026-12-12 — a module's contract sweep reads an owner index, not every declaration

Under `nest test` and `nest run` (contracts armed), `provide` offers each module's declared names
to the contract policy (`%contracts-sweep!`). It found them by collecting every declaration in
both sig stores and keeping the ones spelled `module/name`, allocating each name's string, once
per provided module: 25 ms of bedit's 280 ms one-file `nest test`, 37 ms of `nest run
--check-boot`, and quadratic in a project's size (modules × declarations). The store's two
writers (`set_declared_sig`, `env_undefine`) now keep an owner index beside it, and the frozen
prelude store's is built once per runtime. `Heap::declared_sig_names_of` reads it: 25 → 17 ms
and 37 → 19 ms. What is left is the shims themselves, proportional to the module's own
declarations. Found by timing each step of a materialise from the prelude: the section load
is ~95 ms of the one-file test, registrations and impls 4 ms, `provide` 26 ms.

Guard `contract_sweep_index` (two tests, one with eight processes declaring at once) holds the
index to the old walk after declarations, a re-declaration, a nested module, a root name, an
alias and an undefine. It reds with the insert-side index update removed (both tests) and with
the undefine-side one removed (one). The contract test files pass armed and unarmed.

Also measured: JIT compilation is off a start's critical path. `BROOD_TIER=1` leaves the
one-file test's wall time at 0.30 s and takes CPU from 0.43 to 0.28 s; the background
compiler uses a spare core.

### 2026-12-13 — the listing memo is a table: concurrent listings lost one another's entries

`project_listing_test.blsp`'s settled test failed in CI on a branch that never touched the
listing: a directory listed from memory was missing a file created since. The memo was a
global map that each listing read and `def`d back whole, and one image lists in several
processes at once (a test file's tests run in parallel, the loader's workers). A listing in one
process wrote back a map taken before another process's latest listing, which brought that
directory's older listing back; when the directory's mtime returned to that older listing's
(the test sets it back, as a restore or an archive does), the older listing was served. The memo
is now a `table`, and each directory's entry is put on its own. Guard: a new test lists 48
directories at once, each through the settled sequence, and fails on the old memo (126 to 166
of 480 stale in ten rounds; 0 with the table). The first describe's two tests share one
directory and the second starts where the first left off, so it is now `:serial`.
### 2026-12-13 — `:shadowed-local`: a `let` binder that rebinds an enclosing local to another kind

womanblend's viewer split bound a map as `worn` in a `let` where `worn` already held a number.
Every drawn frame failed, while every headless baseline still passed. `nest check` now warns on a
`let` binder (pattern binders included) that rebinds an enclosing lexical local when the two
bindings' known types are of different kinds (`nil` left out), unless the new value reads the
old name. Counted on brood (582 files) and womanblend (241 files): 13 findings at first, 9 of them
literal values of one kind, then 6, all values made from the old one, then 0. The `worn` line,
put back, is the one finding. ADR-956.

### 2026-12-13 — KI-423: the ADR-366 loop probe and the RUNTIME compaction

The 2026-12-09 full run's one red, which nobody had filed: under `make gcstress-all`,
`lazy_load_test`'s loop case read `stale=nil`. Reproduced only under stress and load (the child
at eight in parallel, 40 of 1 200). Under stress the RUNTIME compaction runs at 256 closures,
whenever the child holds its runtime alone, and it clears the compiled-body cache, which the
read-only probe then reads as "dropped, never recompiled". It is a test fault: the loop summed
right every time. The case's child now pins `BROOD_RT_GC_FLOOR=1M`: 400 of 400 loaded stress runs
pass, and it is red with the handoff sabotaged.
### 2026-12-13 — the soft shadows' mask stands for what it should, and saves its cost (ADR-957)

The mask (78's first cut) stood for almost no lit point: `shadow_visibility`'s no-blocker read
recorded a texel and a half of penumbra at every fully lit point, under the mask's narrow limit,
so every lit fragment ran its own soft shadow (49 % of the room "narrow"). The edge is now kept
only where the smallest filter finds one; the narrow test measures a grid texel on the surface
(÷ its facing), which replaces the edge-on rule; and where a frame has a mask, a fragment it does
not stand for takes the hard read, since the soft filter's presence, not its work, was the colour
pass's cost. Womanblend's room: the mask stands for 94 % of the pixels, the colour pass 7.4 →
5.7 ms, the face view's 3.3 → 2.4, the error against path traces unchanged in the room, face
view, café and treadmill. `BROOD_GUI_SHADOW_MASK=off|why` in place of the two trial switches.

### 2026-12-13 — a cleanup pass: flags, dead builtins, unused std, one-off tooling

Surveyed the tree for what nothing needs, checked each find against brood and every
downstream project, and removed:
- **23 `BROOD_*` flags nothing sets**, with the code path only each selected: opt-outs for
  long-default features (`NO_I64`, `NO_HOF`, `NO_HOF_JIT`, `NO_INT_SLOT_CACHE`,
  `NO_JIT_COMPUTED`, `NO_TW_REENTRY`, `NO_RECV_MARK`, `NO_SHARE_FN`), A/B levers for landed
  changes (`GC_TENURE_RESERVE`, `GC_RECLAIM_INLINE`, `L1_BUDGET`), tracers for closed issues
  (`TRACE_GLOBAL`, `REG_TRACE`) and the painter's escape hatches and measuring switches
  (`GUI_DAMAGE`, `GUI_BLIT`, `GUI_COLUMNS`, `GUI_THREADS`, `GUI_HAIR_PREPASS`,
  `GUI_NO_DUAL_SOURCE`, `GUI_CONTACT_SKIP`, `GUI_HAIR_TRIAL`, `HAIR_SKY_BOXES`,
  `GUI_MAIN_THREAD`).
- **Builtins:** `%git-changed-files` (replaced by `vcs/git-changed`) and `%locals` (a second
  name for `%scope`). The checker's `find_op_key` stopped reading the pre-ADR-172 `%impl-for`
  shape, which had made `json`'s private `custom` read as an ability op.
- **std:** `os/user-home`, `version/compare-cores`, `version/match-parts?`,
  `multimap/map-vals`, `tempo/tempo?`, `reload/code-version`, `editor/treesit/face-of-kinds`,
  `gui/mesh-influences`, and the test runner's legacy `:slow` (use `:slowest 5`).
- **Tooling:** four build logs committed by accident (root `*.log` is ignored now), ADR-952's
  scratch scripts, `diagnose.yml`'s KI-307/308 jobs and their repro, `migrate-adr-512.pl`,
  `stress/idle_backoff_probe.blsp`.
Fixed on the way: `BROOD_GC_TRACE=0` read as on in one of its two readers. Kept on a second
look: `gui/free-mesh` (the only way to release a GPU mesh), `gui/drag-move`,
`gui/strand-visibility-format` (ADR-952's version probe) and `telemetry/subscribe-remote`
(the entry point of a tested feature).

### 2026-12-14 — an edit reloads what read it, not what names it (ADR-964)

The owner chose Finding 5's Design A. A project build now records, for each module file it
loads, which project modules its load read a global of or ran a function of
(`%load-reads-watch!`, `%load-reads`), and each module's interface digest
(`%module-interfaces`). Both go in the modules record. A partial rebuild reloads the edited
modules closed over those value edges. Only when a reloaded module's interface moved does it
reload the modules whose text names it (ADR-419's mention graph, now the interface graph), in
waves. Two hooks see every read: `env_get`, and the tree-walker machine's `enter`. That holds
because, while a load records, a project function has no compiled arm and is never skipped as a
pass-through. The compiler's own lookups go through `env_get_unrecorded`. A first cut recorded
`main` as reading `consumer` because the macro-head check asked whether `consumer/pick` was
bound.

`partial_image.rs`: the `geom` edit now reloads the six modules that read it, and not `mac`
(a quoted template) or `main` (references inside a function). New cases: a top-level `def`
read, a function `map` ran, a pass-through closure another module registered, and an interface
that moved (the reload meets the clash a fresh build raises, and a reload under `nest eval`
over a materialised module). Sabotaged: the `env_get` hook, the entry hook, the arm gate, the
pass-through gate and the waves each turn a case red. A `compile::run` gate written first could
not fail, because a VM site's first read goes through `env_get`, so it was removed.

On a scratch copy of bedit (311 modules, debug `nest`): a body edit reloads 6.4 modules on
average (median 1; 214 modules reload alone, 4 reload 101–226, none 251+), where ADR-419's text
rule reloaded ~260. Edits for real: `codefold` 30 modules (was 305), `about` 1, `modes` 64.
### 2026-12-14 — the tenure census lands (ADR-965, `BROOD_GC_CENSUS`)

The census of what a minor tenures (written 2026-12-12 on `75/tenure-census` as ADR-943, a
number the path tracer's distant draws took on `main` since) is on `main` as ADR-965.
`BROOD_GC_CENSUS=1` prints a `[gc-census]` line for each minor that tenured anything: counts by
kind, the tenured map nodes' commonest keys and shapes, the tenured closures' names, the
tenured vectors' commonest lengths. New guard `census::tests::a_census_reads_what_the_minor_just_tenured`
runs a real tenuring minor and reads the line; sabotage-verified (reading the old generation
from its start instead of past its earlier length lists the map tenured before, and the test
goes red). Not carried: the frame cadence (`proc/frame-end`), which sat in the same
abandoned worktree but was withdrawn on the `75/frame-nursery` branch (its premise was a misread
trace).
### 2026-12-14 — a linked callee's tail call by name is made in place (ADR-966)

Handoff item 4's tail-call lever. A native arm's tail call by name staged `[callee, args…]` and
returned outcome 4. Only the driver runs that in the frame's place; every native entry (the
fast frame, `jit_run_fast_link`, a computed-head link, `hof_apply_native`) followed it nested,
through the caller's cold path and a general computed-head `jit_dispatch_call`. Now the
activation knows how it was entered (`JitCallCtx::nested_tail`, 1 from a native entry and the
inline blob), and from a native entry makes the call itself (`emit_tail_in_place` →
`brood_rt_tail_call`): arguments staged at its own frame base, the callee entered through the
site's fast link (a builtin's cell called directly), anything else through `jit_dispatch_call`
with the site, which now publishes a tail site's link too. A driver's activation keeps the
staged exit, so a tail-recursive loop at the driver stays flat and preemptible. The trace is
the VM's: a Brood callee's error leaves the tail-calling frame out, a builtin's records it by
name (`jit_error_position_test` caught the first cut dropping that frame under `error`).

Instructions an iteration (a 1M- and a 3M-iteration run subtracted, perf-symbols builds):
`tail` (a native loop calling a linked callee that ends in a tail call) 1 225 → 569; a mutual
tail chain of 100 hops under a native caller 913 → 366 a hop; past the cap (5 000 hops, drained
on the VM) 1 099 → 965; `one` 223 → 228, `nontail` 448 → 430, a builtin in tail position
555 → 555, the refused forwarder (`fwd`, lever a) 3 549 → 3 574: unchanged.

Two cuts measured and dropped on the way: the non-tail fast link's guard chain inline at every
tail site (the json row's compile thread +50 %, its instructions +6 %), and publishing a missing
link from the callback before calling (a builtin or arm-less callee re-installed its IC entry
on every call: nqueens +4.5 %). Left open: the refused forwarder (lever a: no single piece of its
nested VM entry is worth a structural change), a tail site's call through the callback rather
than the inline xcall blob, and a named self-tail loop entered from native code, which is a
native frame an iteration (up to the cap) rather than a loop.
### 2026-12-14 — b3d in CI behind a token; a viewer says up front whether it draws scenes (ADR-967)

**CI's `downstream-b3d` job** runs `scripts/smoke-b3d.sh --require` (b3d's kernels built, `nest
check`, the suite with the library and under `B3D_NATIVE=0`) on b3d pinned at `B3D_REF`
(`686b717c`), built as bedit's job builds brood. b3d is private: it is checked out with the
`B3D_TOKEN` secret (a fine-grained token, broodlang/b3d only, Contents: read-only). Without the
secret — a fork, or before the owner adds it — the job prints a notice and passes with every
other step skipped. It is in `last-green`'s needs, as bedit's is.

**ADR-967.** A window the CPU painter paints used to refuse the first scene a session sent it
(ADR-909). Now `gui/scene-refusal` answers that refusal before any frame, `gui-display` turns it
into `:can [:scene]`, the attach identity carries it, and a session sends a `[:scene …]` op only
to a client that said `:scene` — any other gets the frame with a line where the scene was, and
the daemon's stderr says so once per client. A hand-over holds a frame with a scene until the new
client says what it can do.

### 2026-12-14 — the check's preload walk picks its globals in linear time

Measured after ADR-964 on the generated rig, a one-module edit then `nest check`: 0.52 s at 500
modules, 1.85 s at 2 000. The reload itself is 11 ms at 2 000; the rest is the whole project —
`materialize-all` 461 ms (a check wants every module in the heap), the preload 322 ms, the
whole-project lints 266 ms, the image rewrite 219 ms. Inside the preload,
`materialise_referenced_modules` chose each round's globals by testing every global name against
every loaded module's prefix: 2 042 prefixes × ~50 000 names, 97 ms of the first round. A set
probe per `/`-prefix of the name selects the same globals: `preload-materialise` 256 → 186 ms
at 2 000 modules (82 ms at 500, unchanged). Guarded by `transitive_scan_loads_without_the_trace`
(red with the selection emptied). What remains is linear and needs the designs in
`docs/large-project-scaling.md` Finding 4.

### 2026-12-14 — ADR-967's two looping cases read the case before's frame

CI's contracts job at `e40b952fa` failed `an app knows from its first model whether its client
draws scenes`: the `[:primary]` client read `scene=true`. Both cases attached from the test
process, so a frame the first case's session sent after the one the test read was still in that
mailbox, and the second case's first `[:frame …]` was it. `a client that does not say :scene…`
loops over four clients the same way. Each case now runs in its own process
(`in-own-mailbox`), whose mailbox no earlier session ever sent to; the assertions stay in the
test process. `serve_test` 72/72 in both contract modes, then ten more contract-mode runs clean.


### 2026-12-14 — `nest check` after an edit keeps the verdicts the reload cannot have moved (ADR-968)

A one-module comment edit, then `nest check`, on the 2 000-module rig: 1.50 → 0.79 s. The check
loads lazily (`:check`) and keeps, without a fact read, every cached verdict stamped against the
image the edit started from that observed nothing the reload moved: 2 001 of 2 002. The moved
set is the reloaded modules plus every global and declared signature the reload wrote (a runtime
journal, since the rebuild loads through the pool), and the registries whose project entries
changed. Every other verdict is stamped afresh with the modules its facts live in materialised
first, and each entry records the image generation it is good for.

Three things turned up on the way. Left to the pool with nothing materialised, the reload of a
hub (bedit's `model`, 166 modules) materialised unchanged modules mid-load and replayed their
edges into modules in flight (`vc/murbar` refusing `vc/murcore`), so the check's reload loads its
reach one module at a time, in the order the whole path does. An export key is spelled `a/b/`,
not `a/b`, so the first cut never saw an export set move and never materialised one. Comparing
facts dumped from a whole check and a trusting one found it. And a `sig` one module declares
for another module's function is restored, stale, by the other module's kept image section
(KI-424, open). Differential on a bedit copy, seven cumulative edits: the same warnings and exit
codes as `BROOD_NO_CHECK_CACHE=1` after every step. bedit itself gains little (a leaf edit
1.34 → 1.12 s): at 312 modules the re-check and the reload are the check.

### 2026-12-15 — a `sig` declared for another module's function goes with its declarer (KI-424)

`decl`'s `(sig lib/same (int -> int))` was filed in `lib`'s image section, by the name. A
partial rebuild that reloaded `decl` and kept `lib` restored the sig `decl` declared before the
edit: changed to `string`, the uncached `nest check` still warned `expects int`; deleted, both
checks did. The sig's declarer is now recorded when it is not the name's module, and the image
files the sig in the declarer's section as a `KIND_FOREIGN_SIG` entry carrying it (image v14,
prelude image v10), so it comes and goes with `decl`'s load, as it does from source. ADR-968's
trust path needed one more fact, because a reload that stops declaring a sig writes nothing:
the project record keeps each module's foreign sigs (`:foreign-sigs`) and a check counts the
reloaded modules' as moved. The first version of the guard changed the sig before deleting it,
so the cached verdict it deleted under was already clean and the cached half passed against the
missing record; the guard now deletes straight after the int sig. One test of twelve checks
timed out under the tree-walker (120 s), so it is two: `a_sig_another_module_declares_goes_with_its_declarer`
(uncached) and `a_deleted_sig_another_module_declared_moves_its_callers_verdict` (cached), ~30 s
each under the tree-walker, both halves sabotaged red.

### 2026-12-15 — a shut eyelid is not a buckle: the relax leaves a face's keys alone (ADR-822)

womanblend's lashes left the lid in a blink, by up to 1.27 mm. The lid's keys squeeze its skin, and
the squeezed-skin relax (ADR-822) could not tell that from skinning's buckle and opened the lid
about a fifth. The relax's mask now reads the bones' squeeze alone on skin held to its bones' motion
(`:mush-joints` 0); bodies keep the relax they had. Found late because a probe set
`BROOD_GUI_CONTACT_SKIP`, removed on 2026-12-13, and an unknown flag is ignored without a word.

### 2026-12-15 — A strand mesh's order is its own, not its strands' tones

A strand's `:strand` value was both its lightness and its place in the order the shadow pass and
the strand LOD take a leading share of. With each lock of a groom at one tone the share was the
darkest locks: the hair's shadow left the neck. Strands are ordered by a hash of their place now
(`mesh::strand_place`, ADR-813 amended; `any_leading_share_of_a_strand_mesh_is_an_even_choice_of_its_strands`).
Seen on the way, not this change's (its meshes carry no `:strand`):
`a_fibre_strand_without_a_bake_takes_the_hairs_cast_shadow_on_the_gpu` fails on this desktop's two GPUs.

### 2026-12-15 — a far draw's maps held from the level it can sample (ADR-969)

A material's `:map-level` (0 near … 3) says how far the app sees a draw from, and a mipmapped
texture larger than 1024² is held on the device only from the finest level any draw asks for:
`gpu/resident_maps.rs`. Let go after 120 painted frames by a copy on the device, written back from
the host's whole chain at most 8 MB a frame while the draws sample what they had. The host keeps
4/3 of every such texture. For womanblend's rooms of several different women, whose maps are 276 MB
each.

### 2026-12-15 — a far draw's strands hold room for what they draw (ADR-970); a longer sound buffer

A strand mesh's points are numbered at upload as its indices first use them, so a far hair's leading
share of strands is a leading run of points and its room in the posed buffer is cut to it (90 MB a
woman, near). The picture is the same to the byte.

The output device's buffer is 40 ms a period, was 20: a game starting on a busy desktop printed a
dozen "buffer underrun" lines. cpal's thread has no real-time priority over PipeWire's ALSA device
(it refuses the plugin types), so the buffer is the slack there is. Not reproduced at a load of 14,
so the cure is reasoned, not shown. `BROOD_AUDIO` set to anything but 0 now keeps sound on off
screen too.

### 2026-12-15 — Two GPU hair tests red since ADR-952 were out of date, the drawing right

CI has no GPU, so both stayed red on the desktop from 2026-12-13.
`a_fibre_strand_without_a_bake_takes_the_hairs_cast_shadow_on_the_gpu` held a baked strand to
ADR-813's rule (shaded by its bake, not the cast shadow; ADR-952 lights every strand through the
opacity maps), drew under a sky, which alone lit the strand under the tress, and counted on
`:shadow-keep` 0.95 a strand, which a fibre no longer reads: its eight strands are one hair crossed
in the maps. It has 64 strands now, no sky, and a baked strand in the same shadow.
`a_sheet_of_fibres_shines_and_glows_from_behind_as_the_path_tracer_draws_it_on_the_gpu` read a
coloured pixel's light a channel at a time by the grey curve, where the curve scales a colour by
its luminance: dim blue read a fifth too bright. Read whole (`shown_light`), the sheet is drawn 1.47,
1.51, 1.54 of the traced light from the front and 0.92, 0.92, 0.85 from behind; its bound is 1.7, from
1.85. **Open:** the front's even half too much, which the old reading hid as blue's alone. Run on the
Intel TGL GPU only.

### 2026-12-15 — the tools around the language: one pass over code, docs, skills and the MCP server

No language or runtime change. An audit of `std/tool`, the scripts, the LSP and the live docs; each
finding was confirmed in the source before its fix.

**Tools that did the wrong thing.** `nest rename` took a directory holding a `.gitignore` for a
nested checkout and skipped it (`stress/`). `nest publish` listed a tracked file deleted from the
work tree, and a non-ASCII name as git quotes it. `nest test FILE --cover-lines` measured only what
ran. `nest run --watch` reported a deleted file on every poll and watched a returned one twice.
`update-brood` did not see a release as newer than its own pre-release. A second project set up in
one image kept the first's `:main`, `:format-paths` and `:doc-paths`. `--fix-sigs` and a `[[name]]`
cross-reference split a nested module's name at its first slash. The structural edits did not know
`#{…}`. The debugger ignored a breakpoint changed after launch. A remote observer took a late answer
for the next question's (the replies carry the request's token now, so both ends need this build).
`nest complete` offered a nested module by its file's name alone. `evsrv` left one sink set after a
test run, and could answer a stopped run's id twice.

**MCP and skills.** `macroexpand`'s `:mode` schema said `:seq` where JSON Schema says `enum`, a
rename wave's damage; a test now holds every tool's schema to JSON Schema's keys, and the docs to
naming every tool. The error catalogue had wrong fixes (sets, `node/start`) and four missing codes;
its examples are read, and run where they state a value. `nest new` and `nest update-tooling`
install the `brood-debug` skill, which shipped pages pointed at and nothing installed.

**LSP.** `def-`, `defn-` and `defdyn` are in the outline and workspace symbols. The unbound-name
quick-fix read the name out of a message with a hint wrongly.

**Scripts.** `check-imaged` and `check-corpora` read a crashed or refused check as clean; `doctor`
and `fuzz/stress.sh` lost their failure counts; `ab-pin` built its baseline in `/tmp` and with the old
commit's flags.

**Merged.** One manifest reader (`project/read-manifest`, `project/manifest-options`) for eleven
copies, `project/source-module`, `seq/list-chunks`, `vcs/git-tracked-files`, `file/spit-atomic` for
two hand-written ones. `docs/` no longer teaches `require` or ADR-151's root `defdyn`; three finished
design notes moved to `docs/archive/`.

**Split.** `project-fix` holds the rewriters `project-check` carried (ADR-972).

**Deleted.** Four one-off scripts nothing ran (`stale-names.sh`, `stdlib-audit.blsp`,
`redundant-sigs.blsp`, `release-ecosystem.blsp`) and two `package` functions only tests called.

**`./configure --without-jit` and `--without-stdimage` reach `nest` and `brood-lsp`.** Both crates
took every default feature of `brood`, so the flags changed `brood` alone. They name their features
now, the two as defaults of their own; `wasm` stays fixed in, since `nest run` and `nest test` run
the project's code and a package may ship a `.wasm`. Guard: `scripts/ci/check-optional-features.sh`,
in CI.

**The package manager in layers (ADR-975).** `package` was 1 706 lines and is now six modules with
no call upward: `package`, `package-solve`, `package-install`, `package-registry`, `package-cache`,
`package-roots`. A failed download or a wrong checksum no longer deletes the copy in `_deps/`, and a
project with no dependencies loads only `package-roots`. Found on the way: a bare `nest check` here
covers `tests/` only, so an unbound name in `std/` passed it; `make check-desktop` names the files.

**`docs/handoff.md` is gone.** Its open items are in ROADMAP's "Still open", its flake-hunting notes
in `working-in-the-repo.md`. The rest was state that had gone stale or work already in this log.

**The skin relax leaves a point that is not squeezed alone (ADR-822).** Its 48 passes a frame copied
every such point from one half of the work to the other. The gather fills both halves now and the
passes write squeezed points only. A bent tube of 72 000 points is posed bit for bit as before; the
contact pass on an integrated Intel card, ten alternating rounds: 6.77 ms to 6.30 straight, 7.18 to
6.95 bent.

**The pre-push hook asks the pinned bedit and b3d about a rename.** ADR-975's three names were
pushed before bedit took them, and the downstream job was red for two pushes.
`scripts/downstream-renames.sh` looks for each name a push adds to the rename ledger in the commits
`ci.yml` pins, in under a second; on that push it names the three calls.

**`nest check` 12 to 17% cheaper (ADR-976).** The walk that finds a file's call sites is kept while the
facts it read stand, in one cache for every pass that asks. The first version answered faster still and
wrongly, two false warnings in b3d: a `defn-`'s `def` is inside a `do`, and the cache had only ever
looked for an outermost one. That gap was there before and hidden.

**A check after one edit, cheaper again (ADR-977; Finding 4).** The whole-project lints answer from a
record and rescan the edited file alone (246 ms to 31 at 2 000 modules); a file's observed names are
one string instead of a list (bedit's manifest read 126 ms to 37, the check's peak 880 MB to 350).
The image rewrite, next on that list, had already been fixed: 13 ms of sections and 9 of
registrations at 2 000 modules. What is left is a dozen steps of 10 to 40 ms and, on bedit, loading
the modules the edited file's check needs.

**A forwarder native code keeps entering is compiled (ADR-978).** `(f (f x))` between native callers:
5 525 instructions an iteration to 2 122. The cost gate still refuses it at first and admits it after
a thousand entries from native code, so boot and prelude helpers, which the VM calls, stay as they
were: those were why lifting the gate had been refused. The count first had a field of its own, which
cost `pfib` 6 % cycles at tier 1 by making the arm's struct longer; it now uses the hotness counter.

### 2026-12-16 — the HTTP client's wait is the caller's to say; a stream's headers reach its reader

`http/request` gave up after 30 s of silence, fixed in `http-collect`; an MCP tool that works for a
minute before it answers could not be called over HTTP. `:timeout-ms` in the request's options says it
for one request, `http/*response-timeout-ms*` for all. `sse/connect` now sends
`[:sse-open status headers]`: the head was parsed and its headers thrown away, and OpenRouter's
`X-Generation-Id`, with which a stopped reply's bill can be looked up, is nowhere else. Both were
found from plaude.
### 2026-12-16 — A sheet of hair was never drawn half too bright: the test read it over a clear background

The entry of 2026-12-15 left open a front 1.47, 1.51, 1.54 of the path tracer's. Both fibre models
written out and summed over the test's own view agree in front to 2–4 %, so the drawing was not it.
`sheet_scene`'s background was clear, its strands 0.85 of a pixel wide: over a clear background the
finish pass tones the fibres' colour and weighs that by its coverage (`finish.rs`), and the tone
curve undone on such a pixel reads dim light too bright and bright light a little too dim. Over an
opaque black one they mix as light, before the curve: front 0.98, 1.01, 1.02, behind 0.90, 0.89,
0.78. The bound is 1.35, from 1.7. Only the test changed. **Open:** from behind, the GPU's R gives
nothing straight on and its TT a little less blue than the traced. Run on the Intel TGL GPU only.

### 2026-12-16 — `nest check --watch`, and six ways a check after an edit was wrong

**`nest check --watch` (ADR-980)** keeps the project loaded and applies each save: bedit's `comment`
1.29 s to 0.46, one module of 2 000 0.94 to 0.70, a `codefold` edit that reloads 65 modules 2.44 to
1.86. What it cannot apply it answers by starting itself over (`os/exec`, new).

**KI-425.** The way to test it was to compare every answer with a fresh check of a copy, and the
one-shot failed the same comparison: a deprecation, a type, a foreign signature or a privacy that moved
left callers' verdicts standing, and a form that did not compile stayed reported after its repair.
Random edits on bedit then found a false `circular (:use …)`: loads nested in another module's had filed
their header's edges under it, 356 of them. The comparison is now the test.

A reload looked at every global of the project once per module it reloaded. Once in all: 1.5 s to 0.5
for 65 modules, in both commands.
### 2026-12-16 — A lock of hair is shaded by its own depth (ADR-982)

The light between hairs, left open by the entry below, was two faults that hid each other: the
opacity maps' first slice was deeper than a lock, so light went straight through, and what hairs
scatter was sent every way alike, so too little came on. Thinner slices alone made thin locks too dark
and the hair by her face lighter; with the scattered light going forward, and the pyramid keeping the fourth slice it
dropped, Amy's hair under one small light is 0.88, 1.00, 0.94 of the traced. One lock's numbers misled
twice: its edges are chance, and the bench clipped its brightest pixels.

### 2026-12-16 — Hair lit from past its side is drawn as it is traced (ADR-981)

The blue left open above led further than blue. Compared as formulas round the whole strand, the GPU's
lobes agree with the path tracer's at β 0.4, where they were fitted, and at real hair's 0.2 to 0.3 give
two thirds of the light that arrives 100° to 120° round from the eye. TT's lobe has a fourth power
beside its square now, TRT's width follows β, R is blurred by β and takes the exact Fresnel (Schlick's
left dark hair's blue at 0.76). Drawn at β 0.22: 0.64–0.97 of the traced before, 0.94–1.09 after. **Open:**
straight behind a sheet at β 0.4, red is 0.88 and blue 0.84 though the formulas agree there.

### 2026-12-16 — One rule for a `let`, whoever in the checker reads it (ADR-984, KI-427)

The first part of merging the checker's walk with its inferencer, done for the design: measured first,
the speed to gain is 8 to 12 %. Looking for two copies of the `let` rule found seven, and they disagreed in ways a user
sees: two kinds of error missed, and a false finding under `--strict` for the plainest early return.
Nothing of the kind is in brood, b3d or bedit, so their output is unchanged.

The full rule in the inferencer had once cost two minutes on one file, and costs nothing there now. The
blow-up it was feared for came back by another door: typing a local helper once more to find
its callers doubled per level of nesting. The three projects hid it (outputs the same, 14 % more on
brood); a nest of twelve helpers showed it.

### 2026-12-16 — What a form can evaluate to, listed once (ADR-985, KI-428)

The branching forms after `let`. A test that went red explained a false warning nobody had met: a function
that calls itself from both branches of an operand read as never calling itself. The first fix carried
"this is the function's own result" down through the inferencer. Sabotaging it showed the rule it
guarded was needed by nothing, so the rule went and the fix with it.

### 2026-12-16 — An early return at the top of a function (ADR-986)

A probe for the last step, written the way anyone would write it, warned twice on a right program: early
returns had been read in every sequence except a function's body. The three real projects showed nothing
at any of these steps, so each is judged by small programs run through the old and the new checker.

### 2026-12-16 — Starting a program no longer stalls a large runtime (ADR-989)

A game's spike log showed two 45 ms stalls two ticks apart, once a second, in whichever layer
happened to be running. Its music listener ran `busctl` and `pw-dump` once a second, and each was a
`fork` of a multi-gigabyte process, forced by the two `pre_exec` hooks every pipe child gets. Linux's
pipe children now go through `posix_spawn` with the same session and signals as attributes.
### 2026-12-16 — What a call hands its callback (ADR-988, KI-429)

Fourth part of the checker merge. `walk/handed.rs` holds the one answer, for the walk, inference and both
collectors of call sites. Comparing the two old ones by small programs turned up three wrong
verdicts (KI-429); brood, b3d and bedit show none of them. Stopped here for the b3d refactor: typing
operands and callback bodies once is still to do.
### 2026-12-16 — A package's native library draws on the window's GPU (ADR-987)

`crates/gpu-table`: a table of C functions over integer handles, with brood's side and a library's side
(`wgpu`'s own types over it). `[:kernel x y w h …]` shows what a library draws, `gui/kernel` runs it
outside a frame. For moving the 3D renderer to b3d; `crates/gpu-table/examples/tint.rs` is the smallest
library.

**2026-12-17 — a fetched package's native code (ADR-991).** `:native-from [b3d]` in a project's
`project.blsp` lets that package's native library load from `_deps`; `nest native build` runs the
package's own `:native-build` command there. Without the name, `native/open` refuses as before and says
the line to add. `%native-open` takes the allowed names as a second argument.

**2026-12-17 — brood's 3D renderer is gone (ADR-992).** b3d draws its own scenes through ADR-987's table,
so brood's copy went: the `[:scene …]` op, `gui/mesh` and the `gui/scene-*` family, `gui/posed`,
`gui/path-trace`, the probes, `editor/frontend/display-mesh`, a display's `:can`, the `:coverage`,
`:colour` and `:data` filters and seven debug flags. Breaking, and for b3d's games alone. The join was
narrow: two op walks, one texture path and the device's limits, which stay for the kernels.

**2026-12-17 — a few steady processes collect as a lone one does (ADR-993).** The collector's object
floor was one lone-process floor divided among all live processes, so nine long-lived workers each
collected every 7K objects: 3.5 minors inside each call of a game's busiest worker. The processes
now share eight lone floors (`shared_floor`): up to eight keep 64K each, a hundred-way fan-out still
comes down to about 5K. That game spends 9% less CPU a tick, its peak memory unchanged.

**2026-12-17 — the check types a scope once, and an export edit costs what it touches (ADR-994, ADR-995).**
The walk and the inferencer built the same scopes under different ids; an id is now the parent's and the
step taken, so the second finds the first's answers (b3d −4 %, bedit −9 %, brood −6 % instructions). And a
file depends on the exports it names: a public function added to bedit's `model` re-checks 1 file, not 360
(19.7 s → 3.7 s). The native ↔ VM item was profiled and left: a tail call's route is 3.8 % of one row.
Seen and not fixed: inside a project the unused-import lint compares a `:use`'s short name with the rooted
one, so it never reports a project's own module.

**2026-12-17 — a new name reloads the modules it can reach (ADR-996).** Adding a function to a module
reloaded every module naming it; now those that spell the name, or ran a macro that does. One added to
bedit's `model`: 258 modules → 166, 4.5 → 3.2 s.

**2026-12-18 — the unused-import lint sees a project's own modules.** It looked a `:use`'s short name
(`model`) up in an import table keyed by the rooted one (`bedit/model`, ADR-070), so a project's
own module was never reported: bedit had 69 such imports, brood's tests 4. The `:use` and the
module of a qualified name that expansion leaves short (a `sig` for another module's function) are
rooted first. bedit's became `(:load …)`, which loads as before and imports nothing; brood's went.
Guard: `crates/nest/tests/check_unused_project_import.rs`, red with either rooting undone.

**2026-12-18 — a guard on an optional field is not dead because this file always passes it (KI-430).**
The never-true and always-true lints judged a field read off a caller-derived parameter by what the
file's own callers pass; four false findings in b2d. They now also ask with those parameters unknown.
And `check_matches_fresh` has a tree-walker budget: its first weekly Full run timed out two cases at
120 s that were working, not hung.

**2026-12-18 — two more from b2d (KI-431, KI-432).** A function read before its argument's type was
known kept `never` as its result, so a correct program's `mapv` was "empty". And a `defn` with a
docstring and no parameter list hung the evaluator: the two halves of the `fn` lowering disagreed
about where a docstring may stand.

**2026-12-18 — every dependency brought up to date, wgpu 31 and Unicode 18 among them (dependabot #16).**
- *wgpu 30 → 31.* Its types are `crates/gpu-table`'s messages, so the table is **version 3**: a package's
  library built for 2 is refused until rebuilt on this crate (b3d's). wgpu now takes an empty vertex or
  index range, which the table's 0 ("the rest of the buffer") would have drawn whole, so the rest is
  `THE_REST`. Guard: `same_picture.rs`, `a_range_with_nothing_in_it_is_not_the_whole_buffer`.
- *unicode-segmentation 1.14* is Unicode 18, as `unicode-normalization` and `unicode-width` already were;
  the UCD corpus moved from 16 with it. Its file has U+2701 ZWJ U+2701 as two clusters, so the one case
  the runner excluded is tested like the rest.
- *rustls 0.23.49* deprecates the builder that takes the process's provider; `host/net.rs` names
  aws-lc-rs. A client now offers a post-quantum and a classical key share by default.
- *wasmtime 51.0.2* (three advisories; Winch, which one is about, is not built here), cranelift 0.138.2,
  skrifa 0.50 with swash 0.2.11, windows-sys 0.101, aws-lc-rs 1.20, mio, shuttle, tree-sitter, brotli.
- `num-bigint` stays at 0.4, as `.github/dependabot.yml` says. Windows was type-checked from Linux, not
  run: its CI jobs are off since 2026-12-05.

**2026-12-18 — what the checker's "gave up" notes hide (KI-433).** 46 files of mur-forge and 8 of bedit
say a union was widened past four alternatives. Checked with the cap at eight in a throwaway build:
no new finding in mur-forge (45 of the 46, `mur/checks` did not end in four minutes), bedit, hatch,
hive or store, so the cap stays. The other note, an unexpanded macro, was wrong in both files that had
it: each calls a local named like a macro.

**2026-12-18 — `polymorphic_arithmetic` on a loaded machine.** Red once in the Full run, as once on
2026-11-25: its program is over in 0.06 s, and `magnitude` had not compiled when it ended (cut to ten
frames or fewer it gives the same trace here). A run that did not get there is given ten times the frames,
up to 40 000; with the re-tier broken it still fails.

**2026-12-18 — the preempt abort of 2026-11-28, fixed this time (KI-434).** That entry's commit held no
code. Reproduced now (5 runs of 15) and gone (0 of 80). And a Mac build did not compile since the
pipeline cache of 2026-12-13, which names wgpu's Vulkan type: the release's dry run said so, the Mac CI
job being off.

**2026-12-19 — a review of the week's changes: two findings, both fixed.** KI-433's test for a local let a
multi-clause fn's macro calls through, since the walk read the first clause as a parameter list (it had
always done so, harmlessly until the local test). And `nest eval` ran the tests in its source without
`--test`, so without a scratch home: refused now.

**2026-12-20 — `math/wrap`.** `math/mod` takes integers on purpose (its result is an int, and KI-206 made it
say so), so each game wrote the float one itself: b2d's `wrap-around`, b3d's `wrap-angle`, wroom's by hand.
One function beside `mod` instead of a wider `mod`, which would lose its `int` result type. A value a
rounding below 0 answers 0, not the span, which b2d's gets wrong.

**2026-12-21 — host-layer review fixes.** A script with no `#!` line runs again: `posix_spawn` (ADR-989)
answers ENOEXEC where `execvp` ran it through `/bin/sh`, so the spawn now does that itself. `http/request`
refuses a `:timeout-ms` that is not a whole number of milliseconds before it dials, as it refuses a bad
URL; the read's `receive` raised it with the request sent and the socket open, and a read that
raises now closes its socket first. `os/run-process` (`std`'s spawn, also `posix_spawn`) gets the same
`/bin/sh` retry. `math/wrap` of floats is the
exact remainder (1e300 against 7.0 had answered 0.0), `-0.0` comes back `0.0`, and NaN, an infinity or a
negative value against an infinite span answer NaN rather than raising. `native/open` finds the project
whose `_deps` holds a library by path components, `\` too on Windows, where every package library was
refused. A kernel's library is let go after its host, whose things may call back into it. Two frames in
flight default to FIFO (ADR-1000 amended): under MAILBOX nothing paced such a window. And two cheapenings:
the pipeline cache's size bound is read from the header before the file is hashed, and a child whose
environment is unchanged gets ours without a map built.

**2026-12-21 — a multi-clause fn is read as clauses by every checker walker.** The 2026-12-19 fix taught
one walk that `(fn ((a) …) ((a b) …))`'s second item is a clause, not a parameter list; five more read it
the old way, and each lost or invented a finding: the let-bound helper's derivation (a handover in the
first clause unseen, so `(count n)` was flagged for a `:none` its guard filters; a call there not a site,
so `--strict` lost `+` of a string), `:pure` (an effect in a clause callback went unreported), sealed-match
exhaustiveness (the first clause never walked), the self-call walk, and the un-expanded `defn` walk. A fn's
arms now have one reading, `walk::fn_arms`, which every walker that binds a fn's parameters takes them
from; `tests/fn_clauses.rs` holds the rule over all of them, that a callback written as clauses finds what
it finds written plainly. And a file's stamp of a `:use`d module searches the sorted export list for each
name the file looks up when it looks up fewer than the module exports, rather than scanning the list for
every file; the stamp is the same.

**2026-12-21 — toolchain review fixes.** The partial rebuild missed a load's reads made in another
process: `(def table (seq/pmap [1 2] mid/get-it))` kept its old table after an edit to what `get-it`
read, because pmap's workers read on heaps no load frame watches. A load that spawns is now pinned and
always reloads, as a computed string evaluation was (ADR-964 amended; `pin_loading_module`, was
`note_dynamic_load_eval`). `scripts/fuzz/stress.sh` passed a timeout, a missing binary and a plain error,
and exited 0 with no binary at all: only exit 0 with no tripwire or self-check failure passes now, and the
time-boxed programs get boxes inside the timeout. `scripts/downstream-renames.sh` reads whole ledger
entries, so an edit to an entry's `new` line no longer checks the new name as old, and the
`rename_hint("…")` test strings are no entries. `fix-renames` and `fix-sigs` write with `file/replace`
(atomic, mode kept). CI hands `B3D_TOKEN` only to the steps that need it, and the b3d checkout no longer
persists it. `docs/testing.md` lost the removed renderer's read-back tests (ADR-992). Two cheapenings:
the directory watcher's known files are a set (a tick was quadratic in the file count), and an interface
wave reads each project file once for all the modules that only gained names (ADR-996), not once each.

**2026-12-21 — a blob shared when it was tenured is counted once the old generation alone holds it.**
86f2b1eda counts a blob in a process's budgets only while the heap is its one holder, and a tenure measures
only what it appended, so a blob shared when tenured (received in a message while the sender still held
it) was counted 0 and never looked at again: once the sender let go and the process dropped it too, it was
dead and this heap's alone, and the old generation kept every such blob until the object count called a
major. One heap holding a blob in two slots read as two holders the same way. The old slots whose blob was
held elsewhere are now noted (`slabs::HeldBlob`, in the heap's extras, sorted by blob address), and each
tenuring minor re-reads their refcounts: a blob whose count is the number of noted slots holding it is the
old generation's alone and is counted once (`settle_held_blobs`); a major notes afresh. A blob read from a
global still sizes no reader's budget. Nothing for a process with no shared old blob; a noted blob is one
refcount read per tenure, so not every minor (1000 noted blobs took a small-nursery flip from 8 to 23 us).
Guard: `a_blob_shared_when_tenured_is_counted_once_the_old_generation_alone_holds_it` (the message case,
two slots, both); each case keeps all 12 of its 16 MiB blobs with the noting removed.

**2026-12-21 — a forwarder's admission and a suspend latch (ADR-978 amended).** A refused forwarder is one
of its function's admitted copies (KI-313), so a suspend latch sweeps it too; the latch kept no reason,
since a refused forwarder's reason was its crossing count, and the count went on: the thousandth native
entry put the arm back to untried, the next tier-up latched it again, and `%jit-arm-state` read
`call-mediated-boxed` until then. The latch now records its reason and ends the count. And an admitted
forwarder whose native code deopts keeps its admission (`CompiledArm::restart_hotness`), where the reset
to the tier threshold had sent it through another thousand crossings. Also: `note_global_define` reads
`global_writes_on` before it spells the symbol's name, so a `def` outside a recorded load costs no
string work.

**2026-12-21 — `math/wrap` against an infinite span answers a negative value's limit, `inf`.** No answer lies in `[0, inf)` for `-1.0`; the formula gives NaN, but the answer for a finite span, `span - 1`, grows to `inf`, which is also what Python's floored `%` gives. The one answer outside `[0, span)`, documented as such.

**2026-12-21 — a loop entered once takes its arm's second body at its back edge (ADR-1002).** Profiled
the benchmark rows for native↔VM crossing costs: the largest is native→native calls through
`brood_rt_fast_frame` → `jit_run_fast_link` instead of the inline call path (9 % of `nqueens`, 8 % of
`nbody`, 6 % of `primes`). A probe found every such call past the inline path's guards. Its callers were
never re-lowered or never swapped: a self-tail loop entered once (`count-primes`, `sweep`) never re-enters
`jit_tier`, so its compiled second body was never installed. Callers over the 8-slot cap make up the rest.
The first body now asks at its back-edge poll (`brood_rt_upgrade_ready`) and leaves for the VM when the
second is ready (`BackEdgeUpgradeReady`, not counted as a deopt). Instructions: `primes` −6.7 %, `collatz`
−4.6 %, `nbody` −1.7 %, no row up. Admitting anonymous closures to the re-lowering was measured and dropped:
no gain, `json` +3.1 %. Guard: `tests/jit_loop_upgrade_test.blsp`, sabotage-verified in both contract modes.
`xcall_relower_test.blsp`'s loops now actually run the re-lowered body (they never did). GC stress + verify
over the 50 `jit_*`/xcall files, six fuzz generators clean.

**2026-12-22 — an http worker whose accept loop was stopped exits quietly.** The crash dump held five
deaths at `http.blsp`'s `tcp/set-binary`, "no such socket", over a month of suite runs: a socket dies with
its owner, so a connection the accept loop still held when a test stopped its server was gone before its
worker claimed it. `tcp/controlling-process` now answers `true`, or `false` for a socket already gone,
and `tcp/set-binary` leaves a gone socket alone (it has no inbound to decode, like
`tcp/set-idle-timeout`); the server's worker serves only a claim that took. Guards: `tcp_test.blsp` §
"a socket that went with its owner", red with the old error back.

**2026-12-22 — KI-422 closed: the per-process floor's window caught a one-time allocation.** On main the
`process_floor` probe read two values on one binary, ~2 626 or ~2 645 B, the higher failing one run in three.
Waiting for every process to park instead of sleeping 200 ms changed nothing; a warm-up fleet the measured
fleet's size (20 000, not 5 000) did: 2 502–2 507 B over eight runs, 2 471–2 487 beside twelve busy loops.
About 400 KB that the runtime grows with the processes in flight had been landing in the window. Floor
2 640 → 2 530; `BROOD_JIT_VERIFY=1` (+129 B) reds it.

**2026-12-22 — KI-397 closed: an Interp's drop missed a process still on its way to parking.** Reproduced
2 in 320 (24 copies beside ten busy loops), `parked 1 … exits 2`. `receive` marks a process waiting before
`park_on_receive` takes the waiter slot, and a process due a trim or a collection runs it with the lock
released; the drop's one sweep of the slots found that one's empty. The teardown now closes parking for
its runtime first (`RuntimeCode::close_parking`), and a park reads it under the mailbox lock and retires
instead. The original test 400/400 under load, and a new guard (64 processes that allocate before their
`receive`, the Interp dropped at the first park) is red 48 of 48 with the check removed. `make test` green.

**2026-12-22 — `make test-gpu`: the GPU tests fail where they would skip.** CI's runners have no adapter, so
`same_picture` (the kernel table) and `gpu_ink` skip there with a line nextest does not show.
`BROOD_REQUIRE_GPU=1` turns the skip into a failure; `make test-gpu` sets it: 8 of 8 drew on whklat's Intel
UHD, and with Vulkan hidden (`VK_ICD_FILENAMES` at nothing) it fails naming the flag. ROADMAP's coverage item
is closed: its scene painter and mesh relay went to b3d with ADR-992.

**2026-12-22 — KI-395 closed on its record; KI-413 the one watched entry.** The JIT fast-link mirror check has
not fired since its read-order change (2cc607717): 266 CI runs and 120 local runs of the debug-build
`nest check --strict` step, three at a time. KI-413 (the mur forge's pool processes stopped, alive) stays
watched: it was seen only in production, and its diagnostic's output is in the deploy's logs.

**2026-12-22 — a process may run apart from whoever wakes it (ADR-1003).** `(proc/flag :apart true)`: woken by a
running process's send, it goes to the least-loaded worker, which is told, instead of behind its sender on the
sender's own queue. Found from wroom, whose rivals were handed to a helper process that did not run until the
step that asked it was over: a reply to a sender that works on was missing after 4 ms in 178 of 400 sends, and
is there after 0.15 ms in all 400 with the flag. Off for every other process: the direct handoff stays.

**2026-12-22 — registry rows a load read are a reload edge (ADR-964, amended).** A load that read rows
another module registered (`(registry/entries :app/menu)`) kept the old rows from the image when that
module was edited. The std readers' entries are now noted while a load records, with the part they read,
and a reload compares the rows it rewrote, old against new, reloading their readers when one moved. The
first design, an edge from each reader to every writer under its part, reloaded 224 of bedit's 312
modules for a comment; comparing rows brought it back, after three things the comparison found were wrong
already: a closure has no structural hash (now digested by its source), `settings/define` gave a reloaded
setting the registry's size for a rank (now `registry/previous` keeps it), and bedit's claims and deferred
commands came back in another order or not at all (fixed in bedit, keeping a claim's place). Over every
bedit module, one comment edit each: 2 098 modules reloaded before, 2 100 after. A cold build: +0.5 %.

**2026-12-23 — a native loop keeps its values in registers (ADR-1008).** Three rows rewritten in C under
Brood's own rules put tier-1's code, not the 24-byte `Value`, at 4 to 10 times of the gap to .NET; the
2026-07-01 "near the JIT floor" reading had tested the frame stores alone. Nine changes to the lowering:
a back-edge poll and a vector read's fallback that change no register (x86-64 only), deopt reasons built
where a guard fails, slab bases loaded from the heap in place of four callbacks, a global's number kind
checked once at entry, and a slot's or a carried parameter's words taken from where the run already has
them. Instructions: `loop` −46 %, `collatz` −25.5 %, `sieve` −18.3 %, `mandelbrot` −14.5 %, `matmul`
−14.4 %, `primes` −12.8 %, `nbody` −12.4 %. Not explained: `collatz` takes the same time. `make test`
removes `target/ab/`, so an A/B across a suite run wants `scripts/ab-pin.sh`.

**2026-12-23 — KI-436: a loop whose global changed kind deopted at every entry.** ADR-1008's entry
check on a hoisted global raised a deopt reason that nothing read, and the kind it checks is
recorded once: `(def step 0.5)` over a loop compiled with `step` an int ran 85.5 G instructions
where it had run 4.2 G. Found an hour after the push, by asking the question the ADR had left open.
The first such deopt now re-lowers the arm with no global's kind assumed. An open question about
a new guard's failure path is a test to write before the push.

**2026-12-24 — KI-437, KI-438: two faults a game met.** wroom's builds now and then came out with
names unbound that its modules `:use`. A module that took over 30 s to load on a busy machine was
loaded a second time by a process waiting for it; the waiter now waits while the loader lives. The
game had shipped for days on a branch with that fix, which had never been merged. Looking into it
showed that `nest eval --in` never saw a module's imports either, whatever its help said.

**2026-12-24 — a `let` binding the frame need not hold is not written to it (ADR-1010).** The plan was
to move those stores to the deopt path; most were read by nobody, because a deopt resumes where the
binding is made again. With one test for two boxed floats, number globals hoisted in loops that
allocate, and unchanged parameters no longer copied onto themselves: `mandelbrot` −31 %, `nbody`
−18 %, `primes` −9 % in instructions. `matmul` is bound by cache misses down a column, not by code.
A JIT test warmed for 3000 calls can assert before the native code of a short function is ready:
one of these passed with its fix removed until it was warmed for longer.

**2026-12-24 — KI-439, KI-440: values native code kept too long.** An abort in the game's gate led to a
rule asked in five places, "is there a call here?", which none of them asked of a `count` lowered as a
call (ADR-811): a collection in it moved vectors the code still held. Looking there showed the second:
an edge into a join was filled in with what another branch had loaded, which Cranelift refuses with a
panic that turns the JIT off for the process. When one instruction can be two things, the question
belongs in one predicate.

**2026-12-24 — dependencies: cranelift 0.139, wasmtime 52, mimalloc 3.7.** Every compatible update as
well, in the workspace and the fuzz crate, and cargo-nextest 0.9.154. No source change was needed.
mimalloc's crate is published from Microsoft's own repository now; its files are the tag's, byte for
byte. It takes 25 to 50 % off peak memory on most benchmark rows (`json` 165 to 83 MB) at the same
speed, and adds 4 % on `spawn-live`. Cranelift takes 5 to 7 % of the instructions off `loop` and
`collatz`. Left where they are: num-bigint 0.5, until bigdecimal and num-rational move to it, and the
wasm test guest's lockfile, which describes the `.wasm` committed beside it.

**2026-12-24 — KI-441: a function that calls itself had no row digest.** `make test-both` aborted in the
test of `%registry-row-digest` under the tree-walker. The walk followed a closure's captures back into
the closure. Its budget bounded the work and not the stack, and nil, its answer when the budget runs
out, equals nil: with a larger stack the test read two different functions as the same. Under the VM
only a function that calls itself holds itself, and there the cost was a reload too many. The weekly
tree-walker run had last gone two days before the digest was written.

**2026-12-24 — KI-442: the registers of a spilled value outlived the call.** The game's abort went on
after KI-439. A probe that printed the frame's slots before and after the last collection, beside what
the next call was handed, showed the slot right and the argument old. A call's error exit is emitted
with the call, before the lowering lets go of what it has in hand, and it is where a preempt records
the caller's operands. Clearing a cache between instructions does not cover an instruction that
itself has a before and an after.

**2026-12-24 — KI-443, KI-444: two bugs behind a slow test.** A JIT test kept hitting its 120 s limit on a
busy machine. It drove `fib 30` 4000 times so that an inlined body would be swapped in under it, and
the trace showed no swap at all: `fib` over ints has been a register worker for some time. Looking for
a function that still swaps found one that never ended (KI-444). A test that waits for a state should
ask for the state; the new one takes 30 ms. KI-443 is the tree-walker recording a registry read twice,
which KI-441's entry had wrongly claimed as its own symptom without rerunning the test.

**2026-12-25 — checks that could not fail, and checks that could not pass.** `make gcstress-all` ran no
test when the stdlib image was stale: every file spent its 900 s building one under stress. The image
is built once now, unstressed, failures are named as they happen, and a test has ten minutes instead
of the plain run's two. A weekly tree-walker case asserted that caches were written in a job that
switches them off. `make smoke-bedit` took a `nest` without the grammars and reported 56 failures; it
says how to build one instead. The other way round, `jit_float_int_literal_test` still passed with the
rule it guards removed, and now holds the loop that needs it. Remove what a test guards from time to
time: what made it fail can move to another path while the test stays green.

Reading the other gates for the same fault found four more. `gcstress-all` said "all clean" after 35
of 409 files when a worker was killed; the fuzz runner looked for a crash in one engine of four;
`tier-audit` never read a row's exit status. `check-stress` had skipped all nine of its test files
since `builtin-modules` became `reflect/builtin-modules`: a failed query read as a build with no
modules, which also excused any unbound `module/name` in the examples. A script that asks the binary
a question has to tell "none" from "no answer". All nine pass.

**2026-12-25 — a loop's entry reads its globals through the inline cache.** The hoist of ADR-1008 looked
every global up in full at each entry, which a short loop entered often pays each time. It shares the
cache site of the arm's own read: `nbody` takes 4.2 % fewer cycles, the other rows measured (`fib`,
`mandelbrot`, `matmul`, `sieve`) are within noise. The case worth a test is a global rebound to a value
of the same kind, since the entry's tag check catches the other. `dev/why-not-native` no longer asks
for more calls of a function whose callers pass it through: `%jit-arm-state` had compiled a copy to
look at, and called that copy untried.

**2026-12-25 — a docstring example may be wrapped.** A ` ;=> ` line whose form was opened on the lines
above it was read alone, and failed with "unexpected trailing content", which says nothing about the
example. `doctest` joins the indented lines above until the form reads, as it did already for a
markdown block. b3d went from 13 failing examples to 7, all seven wrong as written.

**2026-12-25 — the stdlib image is built on the default engine whatever the run is on.** `nest` builds a
missing image in a child, and the child inherited `BROOD_TIER=0`: 23 s of tree-walking against 4.5.
Every `nest` test with a cache of its own paid that first, about thirty of them at once, so
`make test-both` on a busy machine timed thirty out at 120 s with nothing wrong, and an idle one
finished at 103 s. Alone they take 10 s now, from 30-34. The checks themselves still run on the
engine the run asked for; only the build moved.

**2026-12-25 — an interrupt reaches a native loop on a busy machine (KI-446).** `proc/interrupt`, a quit
key and a ceiling were looked for at the end of a quantum only when no process was waiting for the
worker. With one waiting the loop was preempted, resumed in native code, and never looked. Found by
running the test files on two CPUs, where seven interrupt tests failed every time.

**2026-12-25 — every test file on two CPUs, on each engine.** Beside KI-446 it found the tree-walker
skipping a contract when a local held the function (KI-447), and three tests that assumed more than they
said: that a second worker is idle, that a helper has parked, that `BROOD_TIER=1` makes native code.

**2026-12-26 — a process queued on a held worker runs (KI-448).** A worker held by a native frame moves its
queue away once, and what the held process woke or spawned later went back on it and waited for an idle
thief. Found by running every test file beside busy loops. `push_runnable` now sends it to a live worker.
Message passing costs under 1% more instructions; CPU time is unchanged.

**2026-12-26 — an isolated run's cleanup does not wait on itself (KI-449).** Found by running every test
file with six loops holding all the workers for good, so that everything else runs on overflow threads: 408
of 411 files passed. Two failed on this. The third, `process_limit_test`, asks for a second free worker and
there was none.

**2026-12-26 — two tests the same sweep found.** `hot_reload_test` failed one run in eight under
`BROOD_JIT_EAGER=1`: it waited for a loop to turn native after a definition elsewhere had put the arm back to
untried, which the next activation undoes, and a loop with an empty mailbox has none. It now sends one.
`observability_test` spent two minutes on the tree-walker profiling work it asserts nothing about there, one
test at 106 s of its 120 s limit; it skips it, and takes 8 s.

**2026-12-26 — a call that waits for a program leaves the pool (KI-450).** KI-449 fixed the two waits a sweep
had run into. Reading every kernel call that can block found four more: `os/run-process`, the package
manager's `git` and `tar`, and `%run-program-file`. When a bug is a missing line at a call, look at the other
calls of that kind before closing it.

**2026-12-26 — a parked process is not lost to its sender's panic (KI-451).** Found by asking, for KI-413, every
way a process can leave its waiter slot without reaching a queue. There was one, and it took a borrow
instead of a take to close: what is never moved out cannot be dropped on the way.

**2026-12-26 — small calls cost less: `math/abs` in place, a vector pattern's names without a second one.** A
checked `math/abs` took ~2 200 instructions, ~1 800 of them its contract; it is now a `Prim1` like `sqrt`, looked
through its shim because an int answers an int and a float a float. Unpacking `[x y z]` bound every element twice.
Reading the elements was the suspect and was innocent: `%vector-ref` was already inlined. Count the parts first.

**2026-12-26 — a failed clause's names stay its own (KI-453).** Found by a test written for the change above, which
failed with and without it. Code spliced into another scope must be asked what it reads there.
**2026-12-26 — a socket the system refuses is an error (KI-452).** The reactor dropped the result of every
registration, so at the system's limit `tcp/listen` gave back a socket no connection to was ever answered,
and a connection could go silent under a process that looked healthy: a supervisor acts on a death, and
nothing had died. Asking for a socket now throws. A connection already held is closed, and its owner hears
`[:tcp-closed]` rather than an error, because most owners in `std/` match only that. The system's own words
for the limit are "No space left on device", so the message says what was reached and what to do instead.
Its first version failed `net_reactor_death` once in CI: a `listen` learns of the reactor's death from its
unanswered question, before the flag that says so was set, and a `connect` in that gap looked as if it
worked. Whoever sees the death first now sets the flag.

**2026-12-27 — a pattern group Brood does not have is an error (ADR-1011).** `(?m)` and `(?=...)` read as a
group holding a question mark, matched nothing and said nothing; the HTTP benchmark fixture had one.
`regex/problem` gives the same message as a value, for a pattern still being typed.

**2026-12-27 — a watched directory may go and come back (KI-454).** `file/watch` asked the OS once per directory
and trusted its own count from then on, so a directory deleted and recreated was silent for every handle, old or
new. Reading for ignored failures found this one too: the count was a record of what had been asked for, not of
what was there.

**2026-12-27 — two ways a node's death went unheard (KI-455, KI-456).** A link with no reader thread was never
taken down, and a death whose reason held a table was never sent. In both, the result of the one step that mattered
was ignored, and the watcher was alive and waiting, so nothing stepped in.

**2026-12-27 — a branch on a failure is an error (ADR-1012).** `(or (string/->number "x") 0)` handed back the failure as if it were the number. `if`, and everything built on it,
now raises a `:type` error that says what failed and to ask `failure?`. The tree-walker, the VM and native code
each decide a branch in one place; native code leaves the failure to the VM. **Breaking** for code that branched on
a failure: a trial build found none in the suites of bedit and b3d.

**2026-12-27 — four calls that answered wrongly in silence are errors (ADR-1013).** `(assoc m :k)`,
`index-of` and `includes?` on a map, and a `let` that names a dynamic variable. **Breaking** for code
that relied on them. `(cons 1 [2 3])` is now the list `(1 2 3)`; it was `(1 . [2 3])`. Refusing it was tried first and
broke working code in three projects. `(str nil)` is `"nil"`, on purpose and now tested.

**2026-12-27 — the checker reports a `=` that can never be true (ADR-1014, KI-457).** Two types that share no value:
`(= [1 2] (map xs f))`, `(= n "1")`. Its first run showed that such verdicts could rest on what one file's callers pass,
through a computed value; fixed for this lint and the older one for type predicates.

**2026-12-27 — a search that finds nothing answers nil (ADR-1015).** `index-of`, `string/last-index-of`,
`bytes/index-of` and `seq/index-where` answered -1, which is true. **Breaking**: `(< i 0)` is `(nil? i)`, `(>= i 0)` is
`i`, `(= i -1)` is `(nil? i)`, which `nest check` points at.

**2026-12-27 — a map is written out in key order (ADR-1016).** `pr-str`, `str`, the REPL and `json/encode`, for maps, sets
and records alike. `keys`, `vals` and every other walk keep the unspecified order they had. The hash of a string key is now
the kernel's own code, the same function as before.

**2026-12-27 — a named `let` (ADR-1017).** `(let go (index 0 acc nil) … (go (inc index) …))` is a local loop, rewritten to
`letrec` in the expander. The formatter, the language server's scopes and the guard lint read the form as written and
learned it; everything else sees the rewrite.

**2026-12-27 — a reload is all or nothing (ADR-1018).** `system/reload-defs` stages what the file defines and publishes it
after the last form; a throw leaves the image, source positions included, as it was. A name deleted from the file is removed.
`project/reload-changed` takes all the changed files or none.

**2026-12-27 — a terminal that goes away is told to its reader (KI-460).** `term/forward-input` ended in silence when the
terminal failed; it delivers `[:hangup :display-lost]` now, as a window does.

**2026-12-27 — `deftype` is `type-alias` (ADR-1019). BREAKING.** It names a type and makes none. The old
spelling is an error naming the new one.

**2026-12-27 — a defaulted parameter takes a type form (ADR-1020).** `(unit: (or string nil) nil)`; a default may hold a
typed `fn`.

**2026-12-27 — a reload replaces the signatures its file declares (KI-461).** An edited or deleted `sig` stayed enforced
after a save until a restart, and a failed reload kept the new types beside the old code.

**2026-12-27 — a parameter's default is expanded like the rest of the function (KI-462).** A named `fn`, a named `let` or a
typed `fn` in one failed at the call.

**2026-12-27 — `:enforced` replaces `sig!`, and properties follow a function's parameters (ADR-1021). BREAKING.**
`(defn port (text:string -> int) :enforced …)`; `:pure` and `:total` go there too. A misspelled property is an error.

### 2026-12-27 — One way to dispatch (ADR-1022)

`defmulti`/`defmethod` are gone. An ability with `:dispatch [0 1]` chooses its impl by several arguments together, and
`:mirror :same`/`:negated` lets one impl answer for the swapped pair. `+ - * /` on a record go to `Add`, `Sub`, `Mul`, `Div`;
`<` and `sort` to `Comparable`. **Breaking:** `(defmethod num/add [usd usd] (a b) …)` is
`(impl Add [usd usd] (num/add (a b) …))`, `(defmethod compare-to [ver ver] (a b) …)` is
`(impl Comparable [ver ver] (compare-to (a b) …))`, and a missing one raises `:%no-impl`, not `:%no-method`.

**2026-12-27 — an op's parameters say their types like any others (KI-463).** `(scale (self factor:float) :-> int)`.
**Breaking:** the pair `(factor float)` is an error that names the new spelling.

**2026-12-27 — the checker says so at every limit that costs an answer, and one limit goes.** Ten more bounds print a
`checker gave up:` note when a file meets them, from one table (`types/limits.rs`). A kept answer about a library function
carries the limits it met, so a file's notes do not depend on which file asked first. Three depths the design sets
(how far a call is re-typed for its caller) print nothing. The notes led straight to a cause: re-typing a recursive call never
settled when the function nests its own argument (`(wrap (- n 1) (list acc))`, a JSON value rebuilt with text keys), since it
grew a level a round where the return fixpoints fold it into a recursive type. It folds now, and no such note is left in
Brood or its sixteen projects. A call whose argument rises to `any` on the way has the function's general type.

**2026-12-27 — a union keeps eight alternatives, not four.** Eight took the match compiler's own file from 0.6 s to past five
minutes once, since containment divides the alternatives every possible way. The ones that share no value with the type asked
about cover none of it, so they are left out first, and eight costs 1 to 3% over four. Notes over the sixteen projects: 74 to 9. In
b3d the strict check finds four more places a value may be nil. A `match` clause that several earlier ones cover together is now
looked for however many shapes there are.

**2026-12-27 — a type that holds itself no longer accepts every value (KI-464).** Found by the note above that was left in b3d.

**2026-12-27 — every type relation is held against real values (KI-465, KI-466).** `tests/type_relations_have_a_model.rs`
makes random types, each beside a description that says by itself which values it holds, and checks what the relations claim.
It found six wrong answers, four of which could call right code wrong. `BROOD_MODEL_ROUNDS` and `BROOD_MODEL_SEED` search
further; 900 000 pairs over six seeds find nothing now.

**2026-12-27 — a random expression's type is held against its value (KI-467, KI-468).** `scripts/fuzz/run.sh expression_types 200`
makes expressions, asks the checker for the type of each, runs it, and looks whether the value is in the type. It found
five kinds of wrong type and one wrong answer from `dissoc`.

**2026-12-28 — a type alias can have parameters (ADR-1023), and one that names itself is held to at every depth (KI-469).**
`(type-alias (tree ?A) …)`, used as `(tree int)`. Its tests found the older fault: with two modules that each had a recursive
alias of one name, a contract looked at the first level only. A misspelled type in an alias's body is reported at the alias.

**2026-12-28 — a reload changes the state of the servers it touches (ADR-1024).** `gen/upgrade` pauses them, publishes, and lets each
go on in the new code, its state through the `code-change` clause if that is new. `nest run --watch` does it at every save.
`reload/reload-file` answers the report where it answered the path. `proc/set-label!` and `proc/label` say what a process runs.

**2026-12-28 — `nest run --watch src` reaches the program again in a named project (KI-470).** The save was loaded under the name
without the package, and a definer written with its module (`gen/defserver`) was skipped. `reload/publish` is the one way in now.

**2026-12-28 — `nest deploy NAME` (ADR-1025).** Checks the project, then has the program running under that name load the changed files
in one step, its servers paused and their state changed. A warning, or a file saved since the check, and nothing is loaded.

**2026-12-28 — `gui/presents` says where each paint's time went (ADR-1028).** For a window with `:present-events`: from `gui/draw` to
the present returning, stage by stage, and how long the GUI thread was without a core. Always on, asked for when wanted.
**2026-12-28 — a changed map keeps the branches it shares with a global one (KI-475).** Found by a packaged game on Windows that died with
"runtime map node" at the end of a race.

**2026-12-28 — a packaged program on Windows.** `nest release` keys a module by the name it declares, whatever folder it lies in; a program with no terminal keeps
what it says in `%LOCALAPPDATA%\<name>\output.log`, and waits are as fine as elsewhere (`timeBeginPeriod`). Pictures are drawn with Vulkan and shown through DXGI, and a
window on the slower of two screens is told of its presents at that screen's own refresh (`screen_beat.rs`): Windows hands them over on the faster one's beat,
65 a second at 60 Hz. UDP sockets may broadcast. `BROOD_GUI_STALL_MS` says which paints took long.
**2026-12-28 — opaque records (ADR-1026).** `(defrecord account (id:int balance:int) :opaque)` makes a value only its module can build, read or
change; the last open question of the November design review. It is a new value kind and the 26th tag, so whatever reads fields refuses it
without being told. Reading one costs what reading a record does. Two old faults were found on the way: a guest node's message was not looked
into past a record (KI-471), and the privacy check skipped map and set literals (KI-472). And `defrecord` declares the accessors' types for
`field:type` fields as it did for `(field type)` ones.

**2026-12-28 — what the review of it changed.** `account-with` checks every pair, not the first alone, and two pairs take 183 ns where they
took 716. `sort-by` on opaque keys raises without a `Comparable`, as `sort` does. A method that waits, called by an operator on opaque values,
parks. `(impl Seqable …)` for an opaque record is refused, since nothing would call it. And `nest check` names mistakes with any value that
run without a word: a changed copy thrown away (`(do (assoc m :a 1) m)`), a `(record x)` clause for a record the value never is, a `match` over
`(or a b)` missing one, a `record-id` compared with an id it cannot be, `sort` of records with no order. A missing case was never reported in a
named project (KI-473).

**2026-12-28 — `math/mod` takes any two numbers (ADR-1027).** `(math/mod 7.5 2)` is `1.5`; two integers are as they were.

**2026-12-28 — The shared region frees large data (ADR-1030, KI-474).** A global rebound to a large value, or a large value a `spawn`
captures, is reclaimed: 2,000 of either held 930 MB and hold 67 to 80 MB. The collector now runs during a test file too.
**2026-12-28 — a program on Windows ends without its libraries' teardown.** `_exit` there still tells every library that the process ends
(`DllMain`), so it is `TerminateProcess` on itself once a GPU driver is loaded, as ADR-911 has it elsewhere. And a packed program says in its log which card it draws on.

**2026-12-28 — `gui/screens`, and full screen on a chosen one (ADR-1029).** `(gui/fullscreen id true 1)` fills the second screen from the left.

**2026-12-28 — sound goes on when the computer's speakers change.** A stream does not follow the default device: plugging in headphones ended it with
an error nobody acted on, and the program was silent until it was started again. The audio thread opens the device that is there now, and its
loops go on. A packed Windows program that ends with an error says so in a message box, as its output is only in a file.

**2026-12-29 — an opaque record's updater costs its caller no call.** `(account-with acc :balance 70)` was a call into the updater, some 535
instructions more than the `assoc` it wraps. Its clauses for one pair and for two call nothing now: they end with `%opaque-over`, a compiled
primitive that puts the record's tag on its field map with fields set and declines when a key was added, so the prelude's function names the
field as before. Native code holds them in place of the call: 869 instructions an update against 714 for `assoc` (ADR-1026).

**2026-12-29 — the parked process's floor holds still, and is 32 B lower.** `process_floor` failed half its runs. Two causes: three 8 B
fields added in a week, and a window that still caught one-time growth (KI-422, again). A fleet of the measured size now lives and leaves
before the measured one, and readings agree to 3 B. `Mailbox::label` is 32 bits, in the padding beside the flags; the capture memo
(`Heap::capture_shares`) is allocated by the first spawn that shares a large value. The `repeat` job of diagnose.yml, which looked for test
binaries where Cargo no longer puts them and reported every round as failed without running one, asks Cargo now.
**2026-12-29 — discarded shared data piles up to 128 MiB before a cycle, and less under a memory limit.** A server whose handler hands
its own data to spawned workers ran at half its speed since ADR-1030, with a 99th percentile of 59 ms against 3.5: 82 cycles in 20 000
requests, each sending every process back to compile its hot functions (789 waits on the JIT's module, 28.5 s). A unit of the region's
size now stands for 32 KiB of data, not 8: 18 cycles, the old speed, 5.1 ms. With a hard memory limit the floor is a sixteenth of it, so
a 64 MiB device holds 33 MiB where a constant would have run it out of memory. The owner decided the longer answer the same day: a data
space of its own, so a cycle over discarded data moves no function (ADR-1031).

**2026-12-29 — a cycle over discarded shared data moves no code (ADR-1031, steps 2 to 4).** Shared data that holds no function
of its own lands in a data space, generations 2 and 3, and a cycle of that space copies its live globals, frees the rest, and
leaves the code epoch and every compiled function as they were. The fan-out server ran 17 cycles in 20 000 requests with shared
code moved 0 times, and waited on the JIT's module 0 to 6 times where the build before waited 113 to 167. A spawned process starts
its check of the region at its spawner's threshold, which took 14 344 scheduling stalls at a small floor down to 124.
`dev/gc-stats` has `:runtime-relocations`. Still open: live data a full cycle moves into the code space, and the floor.

**2026-12-29 — a checked call from native code keeps its contract shim where the collector finds it (KI-476).** Found by a game's test run
that aborted with "runtime closure handle". The native call path held the shim in a Rust local across the call, and a cycle of the shared
region completed inside that call freed it. It rides the operand roots now, as it does on the other two paths.

**2026-12-29 — the collector knows of the functions native code calls (KI-477).** Found by a game's test run that failed on well-formed
code with "parameter list must be a list". A function called from native code was in no registry the shared region's collector reads, so
a cycle completed during the call freed the text of the closures it was about to build. An arm that holds shared literals is registered
for the call now and is never fast-linked, and the self-inliner, which copied such literals out of the collector's sight, leaves it alone.

**2026-12-29 — the checker sees a function where the collection belongs, by name and in every sequence function (KI-478).** Found by a
game whose author kept writing Clojure's order. `(seq/mapv f xs)`, `(seq/sort-by f xs)` and seven more had no curated signature and
passed unread, and a function given by its name, `(map inc xs)`, passed in all of them. The message says which order Brood has.

**2026-12-29 — sound looks once a second whether it is still heard.** Found by a player who pulled their headphones out on Windows: no sound came back. A
stream is not always told that its device is gone, and one opened between a device's leaving and the next one's becoming the default plays to nobody and
hears of nothing. A silent source under the mix counts what is asked of it, and the default device's id is compared: neither going on nor the same, it is opened again.

**2026-12-29 — a module that builds large data no longer loads at a crawl (KI-479).** Found by a game whose builds took a minute and a half or a quarter of
an hour. While a load is open and stages a value of the draining generation, the re-home waits for it, and the question whether it does walked all the load
had defined at every drain report. The answer is kept with the load's frame now. A first try throttled the reports' own walks by their size: its test
passed and the builds were as slow, since those walks were not the ones that cost.

**2026-12-29 — a full cycle of the shared region leaves shared data in the data space.** A cycle that moves code copied every live shared
value into the code space, where only another such cycle frees it. Its map now lands what comes out of the data space in the current data
generation (ADR-1031, the section of this date). A compaction still takes the data in.

**2026-12-29 — what is hot stays compiled over a full cycle of the shared region.** Such a cycle dropped every compiled function, and each was
compiled again once hot. It takes them along now (ADR-1031, "A full cycle keeps the compiled functions"). Found on the way: a decimal, ratio
or bytes literal was invisible to that collector (KI-480).

**2026-12-30 — native code adopted from another copy of a function read literals nobody moved (KI-481).** The change above made it easy to
meet: a function first called by two processes at once could read another's constant after a cycle. An arm that holds shared literals keeps
to its own native code now. Five of the shared-region leak fix's parts that had no test of their own have one.
**2026-12-29 — a fresh nursery has a quarter to spare.** Found by a game whose longest steps grew through a race while its collections stayed at 0.8 ms. A
minor sized the next nursery to the last one's lengths, so about every second cycle ran a little over them just before its end: the slab doubled, and one step
copied it into pages fresh from the OS. No pause counter saw it. `Slabs::with_room_like` gives slabs of 1024 and more a quarter extra; a major's old space keeps
the lengths. Two runs each on one machine, sodium's race from 80 s on: steps given 400 pages or more went from 40-54 in 1200 to 0-2, and the 99th of 100 steps
from 17.4-18.4 ms to 13.3-15.1, but for one run's 18.0 at 100 s; the last 40 s of one run with the fix are left out, others' work had the machine by then.

**2026-12-30 — Brood is less late on a busy machine (ADR-1032).** With every core taken by both other programs and Brood, timers and spawns were
6 ms late one time in a hundred; they are 2 ms late now. The threads something waits on ask Linux for shorter turns. All-core computing on a
quiet machine pays 4 %. `scripts/busy-probe.sh` measures it.

**2026-12-30 — A process blocked under a native frame no longer holds the shared region.** A green process that waits for a message inside a check, an
`eval-string` or a callback of a built-in blocks its worker, where it reached no safepoint and could not be inspected as a parked one is: every
cycle of the shared region waited until its message came. It now answers from the wait, 20 times a second, as a root does (KI-474's rule for
`nest` commands, `report_blocked_wait_liveness`), and what it holds of the draining generation is copied out for it. Guard:
`a_process_blocked_under_a_native_frame_answers_a_drain` (`runtime_collector.rs`), red without the answer and without the copy.

**2026-12-30 — A link outlives a pause of both its nodes (KI-482).** A node that was itself stopped, as in a paused container, no longer counts that
time as its peer's silence.

**2026-12-30 — The HTTP server refuses a request with no request line.** `GET` with no target, a missing version or an empty line was answered as
`GET /`, since `parse-request` fills in what a program's own text leaves out. From the network it is a 400 now. Found by a probe of bad clients:
400 silent connections, 200 half requests, 20 that never read 20 MB and 300 that hang up midway left ordinary requests at 3 to 6 ms.

**2026-12-30 — Long numbers read in less than the square of their length (KI-483).** 2 million digits: 7.6 s before, 0.3 s now. One such number in a request held
a worker all that time. `decimal/of` refuses `1_000`, as every other reader of numbers does.

**2026-12-30 — A diff costs what changed, not the square of the text.** `diff/lines` filled a table of every old line by every new one, also for two equal texts: 11 s
at 8000 lines. It now reads the kernel's line diff (ADR-468), and `diff/seq` keeps what is equal at both ends before it builds its table: 5 ms each. As many items are
kept as before; among repeated items a change may be shown at another of the equal places. Found by timing the everyday functions at n, 2n and 4n.

**2026-12-30 — A kept-alive connection holds every response to the size limit (KI-484).** A body with no length was read without one, and each piece copied all before
it: 60 MB took 13.4 s, now 65 ms, and an endless one is a `failure` at `http/*max-response-bytes*`. Trailers stop at `http/*max-head-bytes*`.

**2026-12-30 — A request that may have been acted on is not sent again (KI-486).** `http/request-on` repeated any request that failed on a reused socket, a POST too. It
is sent again only when none of it was written; else it is a `failure`, and repeating it is the caller's to decide.
**2026-12-30 — A graphics card with no room ends no window (KI-485).** The window's own textures (an app's, a picture's, a page of glyphs) are made inside error scopes:
one the card refuses is not kept, and the app is told once, `[:display-degraded {:what :texture …}]`. A kernel's library hears which texture or buffer did not fit, with its
size, and a frame says out of memory before what was refused because of it. `BROOD_GUI_GPU_MEMORY=N` prints each texture of N MB or more a library makes. The guard asks
for a texture too wide for any card, which takes the same path; a card really out of memory is not in a test.

**2026-12-30 — macOS and Windows are checked when someone asks, and released again.** Their CI jobs are in `platforms.yml`, which only starts by hand. A release builds macOS once
more, in a job nothing waits for, so a missing runner holds up no other platform.

**2026-12-30 — `seq/some?`.** The bare `any?` by the name one looks for beside `seq/find`: an alias asked for, for convenience, which calls `any?` and walks nothing itself.

**2026-12-30 — The head of a request has a minute.** A client that sent its head a byte at a time held a connection of `http/serve` for as long as it liked, since the
only limit was on the time between two pieces. `http/*head-timeout-ms*` (60 s) is the whole head's, and the connection is dropped at it. The server reads through
`tcp/read-until` and `tcp/read-n` now, and its own two readers are gone.

**2026-12-30 — KI-487: a function goes by its number only while it is its own.** The number native code is shared under says at which relocation of the shared region it is
right, so a running function the collector passed by adopts nothing and publishes nothing. No arm grew for it.

**2026-12-30 — `nest deploy` says which files were saved after the check.** The arguments of its `string/join` were the wrong way round, and it answered with an error about types.

**2026-12-30 — KI-488: fractions are reduced by Lehmer's method.** 80 000 digits over 80 000: 2.1 s to 94 ms; small fractions run a third of the instructions. `(string/->number "+1/2")`
is `1/2`, as the reader has it.

**2026-12-30 — KI-489, and where a module is looked for is said once.** `%in-package` is the one way into a package's load, back out of it on a raise too. `%module-findable?`, which the
checker asks, now looks where `require` does for a dependency's module in a folder (`%unregistered-module-file`).

**2026-12-30 — ADR-1033: the collector works harder as the memory limit comes near.** A process was stopped at the soft limit for garbage a
collection would have freed; now the nursery stays within a share of the room left, and a major is due sooner past half the limit. A queue of
110 MB of strings runs under a limit of 256 MB, where one of 60 was stopped.
**2026-12-30 — A review of the last week's code.** Duplicated and unused code out of the collector, the JIT's lowering, the message copier and
the library. Two bugs came up in it: the checker dropped the declared return of an op that dispatches on several arguments when it named an
alias or a record of the same file, since it read those before it knew the file's types; and `system/reload-defs` let go of a signature that a
top-level call declares when the call names it inside a map.

**2026-12-30 — KI-490: a refused socket is closed before its error is sent.** Found by a red CI run of a test that opens the same port again.

**2026-12-30 — KI-491: a verdict about a module that was not found is not kept.** `brood file` replayed its "unbound symbol" warnings over a
script that ran, once it had been started from a directory without the module.

**2026-12-30 — KI-492: a request that cannot be written raises in its caller.** On a kept HTTP connection it ended the connection's process and
left the caller waiting 90 s. `http/request-on` on a closed connection is now a failure at once.

**2026-12-30 — the fuzz generators share one module.** `scripts/fuzz/draws.blsp` holds the seeded draws and the driver all fifteen carried a copy
of; a generator runs from `scripts/fuzz`. 2,520 programs over three seeds are byte for byte what they were.

**2026-12-30 — KI-493: a type with an exception in one of its members can be written.** `reflect/expr-type` shows `(or nil (and string (not "")))`
where it showed the display form.

**2026-12-30 — what a hint for a foreign name quotes is checked.** The hint for `some?` gave `any?` its arguments the old way round, and others
named `even?`, `disj`, `filter`, `seq/lremove` and `require`. A test reads every quoted piece of code with the checker. The type fuzzer called
three renamed functions as well, which tested nothing; it now asks the checker about its templates before it writes a program.

**2026-12-30 — KI-494: `nest check` keeps no verdict that rests on a module outside the project.** One found through the current directory was
replayed in every other, and edits to it were missed.

**2026-12-30 — A decimal, ratio or bignum crosses processes by value.** A message (and a table entry) held each as text, so every send, `table/put`
and `table/get` printed it and parsed it back. It now holds the number; only the wire between nodes writes text, in the same format as before.
Instructions per number beyond a small integer's: a decimal queued 2,915 → 486, stored 1,813 → 571, read 1,502 → 311; a ratio queued 3,948 → 564; a
bignum queued 4,755 → 2,087. A 320,000-digit integer sent in 0.03 ms, from 54. Other messages cost what they did.

**2026-12-30 — A param holding an integer past `i64` is not compiled as a small one.** The tier-time sample read a bignum's `Tag`, which is `Int`,
and carried it in an `i64` register that refuses it at every entry: sixteen deopts, a second lowering, and then a run at one of two speeds
(1,370M or 1,590M instructions for 200,000 sends). It stays boxed now: 1,350M every time. Arithmetic over bignums costs what it did, or 0.3-0.6% less.

**2026-12-30 — KI-495: a NaN no longer leaves a list of ratios unsorted.** `compare` called a ratio equal to NaN; every other number is below it.

**2026-12-30 — `<` between a float and an exact number compares their values (ADR-1034).** It rounded the exact one to a float, so
`(<= 9007199254740993 9007199254740992.0)` was `true` and `(<= 0.1 0.1M)` too; both are `false`. A break only for near-ties. Pure float code costs
what it did, an int beside a float about 5 instructions more in a native loop, and sorting ints with floats half of what it did.

**2026-12-30: the first process to block takes its host off native code (KI-496).** A function that reaches a `receive` through a computed head went
native, and every process that called it while the first one waited held an OS thread. The first to block now latches it as it blocks: 41 held threads
became 1 in the guard, and the race that failed 1 run in 120 is at 0 of 1,200.
**2026-12-30 — A resized window stretches its last frame until its app draws the next (ADR-1035).** A game put over the whole screen while it
loaded showed its loading picture in a corner: the window repaints on a resize, and its app was busy. A frame of pixel ops alone is stretched
over the new size until the next comes; one of cells, or with a `:kernel`, paints as before.

**2026-12-30 — A GPU window's capture holds its 3D scene (ADR-1036).** `gui/capture` of a real window was painted by the CPU painter, which draws no
kernel. The GPU painter now paints the frame into a texture and reads that back.

**2026-12-31: arithmetic on bignums, ratios and decimals is answered without a call.** The VM answered `+`, `<` and their kind itself for ints and
floats, and called the Brood operator for any other number, which called the kernel function. It calls the kernel function now, for exact numbers (no
record, so nothing in it runs Brood); what raises still takes the call, so an error reads as before. About 1,060 instructions fewer for each: `<` on two
bignums 2,750 to 1,280, `+` on two decimals 2,500 to 1,430. Decimals of up to 18 digits also compare and hash by an `i64` and a scale, where each was
written out digit by digit: `=` 2,270 to 440, a map lookup by a decimal key 4,590 to 900. Ints and floats are as they were.

**2026-12-31: three tests that could not fail.** Both tests of `jit_suspend_latch.rs` had lowered nothing since their shapes were refused up front, said
"vacuous" and passed; `host` reaches its `receive` through a computed head now, and a run that sees no blocked worker fails. The checker's
`zz_probe_failure` printed what an unguarded failure draws and asserted nothing; it asserts it now. No other kernel or tool test says of itself that it
proves nothing.

**2026-12-31: an unhandled failure says that it is one.** `nest check` gave the reason "under --strict every value of a known type must fit, and failure
would not" for a value that may be a failure, though it reports those without `--strict` too. It says "it may be a failure, which has to be handled
first (`failure?` tells one)" now, in both modes.

**2026-12-31: fractions compare and hash by their two parts.** `=` on two fractions divided them out and a map lookup wrote the key as text; every
fraction is in lowest terms, so its numerator and denominator answer both. `=` 920 to 405 instructions, a map lookup by a fraction 2,570 to 930, `<` on
short ones 1,800 to 1,360 (cross-multiplied in an `i128`). A bignum hashes by its digits without a copy of them: a lookup 1,340 to 870.

**2026-12-31: a passing assertion is `true`.** `is`, `refute`, `assert=`, `assert-error` and `check-property` answered nil, so `(and (is a) (is b))`
ended at its first and an `every?` predicate at its first element, and the test passed: 49 assertions in 31 places of `tests/` had never run. All of
them hold. The five answer `true` now, so such a test does what it says.

**2026-12-31: arithmetic on large integers lends its operands.** `+`, `-` and `*` copied both bignums before computing. They borrow them now
(`Heap::bigint_ref`): on 30-digit operands `+` 1,700 → 1,467 instructions, `*` 2,133 → 1,750, ten runs of 10,000 Fibonacci steps 195M → 164M.
`num_bin` is inlined into its three callers by request: the change alone had made it one shared copy, and a decimal `+` 60 instructions dearer. The same
lending for decimals gained nothing and was dropped.

**2026-12-31: the suspend latch no longer clears the call site's fast link.** `jit_latch_dirty_blocked` emptied the link its native caller had followed, so
that the next call would not enter the latched native. Only native code follows a link (the VM's direct call asks the arm for installed code), and a
`receive` under a native caller blocks its worker whichever tier the callee runs on, so the clear prevented nothing; what heals is the caller's own latch.
`vm_fast_link_clear_site` is gone. No change in behaviour.

**2026-12-31: the tests that need an installed grammar are bedit's.** 44 tests of the tree-sitter services asked for a grammar brood is not built with (HCL,
C, Lua, Rust, HEEx, PHP and others) and ran in no CI; seven of them sat behind a plain `when`, so no run even said it skipped them. They moved to bedit, whose
CI installs every grammar it declares. All 44 pass. Three tests skipped beside them needed only a bundled grammar or none, and run here now.

**2026-12-31: `sdf` is gone (ADR-1037).** The native signed-distance evaluator (3,100 lines, b2d's shapes a second time) had b2d as its only caller,
and b2d is no longer developed. A breaking removal: `sdf/*` and `%sdf-*`. The source is in the history at `7b871ad1e`, with a copy in b2d's `native/sdf`.

**2026-12-31: a remote telemetry subscriber that is killed is unsubscribed (KI-497).** `telemetry/serve` watches its subscribers now; before, one that
went without a word left its forwarder attached for good. Found by making each of 1,502 public library functions answer nil and running the tests that
name it: about 1,270 are caught, and most of the rest are held by a doc example or a Rust test. The functions that STOP something were the gap: tests called
them as clean-up and never looked. `task/cancel`, `log/stop-logger`, `log/set-level`, `reconnect/unwatch` and telemetry's stops are now held.

**2026-12-31: `nest rename` refuses a name that is taken (KI-498).** Renaming a global onto another definition of its module merged the two for good, and a
local of the new name captured the call. Both are refused now, as `nest move` and `rename-module` already did, and so is text that is not a name. Found
by asking which `nest` commands no test runs to a success: `rename`, `rename-module`, `docs`, `profile`, `dap`, `native build` and `test --cover-branches`.
The two renames are held by `rename_command.rs`; the others were tried by hand (`docs`, `test --cover-branches`: right) and still want a test.

**2026-12-31: `nest native build` finds a `:path` dependency, and `nest profile --function` refuses a name that is not there (KI-499).** The five commands
no test ran (`docs`, `profile`, `dap`, `native build`, `test --cover-branches`) are run by one now, `project_commands.rs`, and two of them were wrong.

**2026-12-31: `nest native build` finds a `:path` dependency of a dependency too (KI-499).** The lock is what records where it sits; the build looked in
`_deps/` for it, and `nest fetch`, which it advised, puts nothing there.

**2026-12-31: the window's GPU device has the block-compressed picture formats, where the card does.** `request_device` asks for
`TEXTURE_COMPRESSION_BC` as it asks for timestamps: a kernel that draws on the device (ADR-987) can ask for nothing of its own. b3d packs a picture in a
quarter of the memory with it; brood uses the formats for nothing itself.

**2026-12-31: a dependency's own `:path` is relative to its manifest, as documented (KI-500).** It was joined to the project's root, which agrees only while
every package sits in one directory. The lock records such a path from the root.

**2026-12-31: every `nest` command and flag, run by hand in a small project (KI-501, KI-502).** `nest doc MODULE` finds the project's modules, `nest update`
refuses a name that is no dependency, `nest doctest` names a file it cannot read, and the manifest's `:main` follows a rename or a move of the entry point.

**2026-12-31: `nest new` asks before it overwrites a file (ADR-1038).** One question for each file that is there and differs; enter, and nobody to answer, keep it.
It overwrote them all before, and said so afterwards.

**2026-12-31: `nest publish --bump` checks first and commits only its own change (KI-503).** An unknown level is refused, where it was taken for a patch; a missing
token is found before the bump is committed; and what else is staged stays out of the release commit.

**2026-12-31: `nest publish` names what is not committed or not in git, and asks before it goes on (ADR-1039).** `--allow-dirty` skips the question, not the warning.

**2027-01-01: files reloaded together see each other's new names (KI-504).** A deploy of a new function and the file that uses it, by its bare name, said it had worked
and left the name unbound in the running program.

**2027-01-01: `brood-lsp --version` and `--help` answer.** The server read no arguments and waited for an editor whatever it was given. One it does not know is still
passed over, as editors add their own.

**2027-01-01: `nest rename` of a name no file has fails, and says so.** It said "0 file(s) changed" and succeeded, whichever way it was asked to rename.

**2027-01-01: `nest observe --connect` and `nest attach` say in one line why a node cannot be reached (KI-505).** A wrong cookie is named as that, by every `node/connect`. Neither writes terminal codes any more unless it took the terminal.

**2027-01-01: an HTTP answer that stops short is a failure (KI-506).** `http/request`, `fetch` and `post` gave it as a whole response. They decode a chunked body now too. `nest update-brood --dir` installs even when the running Brood is the latest, makes a missing directory, and says before the download when it cannot write there.

**2027-01-01: the one-shot HTTP client speaks HTTP/1.1 (KI-507).** GitHub cuts some answers to an HTTP/1.0 request short without a word. `Host` carries the port, and both clients pass over interim answers.

**2027-01-01: a deep recursion of plain integers ends on one core (KI-508).** The compiler thread's own map answered a function that had left the register worker with that worker. Found by running the `brood` command by hand; twice as fast on many cores as well.

**2027-01-01: the REPL no longer warns about right definitions (KI-509).** `reflect/check` knows what the form it reads defines and guards, as the check of a file does: a function that calls itself is not unbound at its first definition, and a redefinition is measured by its own parameters. Found by driving the REPL on a terminal.
**2027-01-01: a window takes a texture packed as BC7 (ADR-1040).** `%gui-texture-packed`, and `:texture-packed` of `gui-display`: a quarter of the card's memory. Where the card has no such format, and for the CPU painter, the blocks are unpacked.

**2027-01-01: a rename from an editor reaches `shapes/area` too, and refuses what is not the project's (KI-510).** In a named project the language server compared qualified calls with the rooted name, which no file writes. Found by driving `brood-lsp` by hand over a small project.

**2027-01-01: `nest mcp` keeps its stdin from the code it evaluates (KI-511).** `(io/read-line)` in an `eval` took the client's next request. A server whose protocol is stdin now owns it (`%read-line-start` with `own`), a line that is not UTF-8 is answered, `check-source` says when a snippet does not parse, and a long answer is cut and says so. Found by driving the server by hand.

**2027-01-01: `nest mcp`'s `callers` finds every use (KI-512).** It searched for the spelling it was asked with. `codemod/global-references` answers by the rules `nest rename` has for what a name means in a file, and the two now share them.

**2027-01-01: the large parts of a startup image are packed (ADR-1041).** LZ4, in 1 MB blocks: a game's image of 606 MB is 206 MB, and its start 0.13 s longer. `./configure --without-image-compression` turns it off. The image format is v15, so every image is written once more.

**2027-01-01: `http/serve` refuses a body cut short.** It handed the handler as much as had come, which a handler cannot tell from a whole upload. A body that ends before its `Content-Length` is answered 400, one that stops coming 408. Breaking for a handler that took part of a body on purpose.

**2027-01-01: `nest deploy` names what only a restart takes.** It said "already runs the current files" when `project.blsp`, a `:path` dependency's module or a deleted one had changed.

**2027-01-01: a damaged startup image is noticed (KI-513).** One wrong byte in one changed a number in a program's data. Each part of an image has a checksum now (format v16), and a damaged image is made again. Found by damaging one by hand, after packing them (ADR-1041).

**2027-01-02: `nest deploy NAME --undo` takes the last deploy back (ADR-1043).** The program loads what the files held before, and a `defserver`'s state goes back through a new `downgrade` clause. When one server has no way back, nothing is undone.

**2027-01-02: `nest check --explain` (ADR-1044).** Under each finding about a type: who declares what was wanted, and how the value got the type it has, back through names and calls.

**2027-01-02: a call of an ability's op has the type of the impl it runs (ADR-1045).** `(area (square 2))` is an int where `area` is declared a number, and an op with no declared result is no longer read as anything. The last open point of the type review.

**2027-01-02: a window with two frames under way takes input while the card works (ADR-1046).** With `:frames-in-flight 2` the paint waited in the swapchain's acquire, on the thread every window's input comes in on: at 100 ms a frame, a key reached the program after 68 ms and the screen after 494. The paint is now put off until the card has finished a frame: 2 and 371 ms, with as many frames a second. A window with one frame in flight never waited. Measured with a compositor of its own (mutter without a shell) and a program pressing the keys.
**2027-01-01 — a field read by a name in the code, three things compared, and a build that stood still.** From the
game sodium, whose step is 16 cars, each a map of some 74 fields.

- **`(get m :key)` with the keyword written in the source** passes native code's constants, the keyword's id and its
  hash, to `brood_rt_map_get_named`, and `Heap::map_get_named` walks the trie in a loop that compares two integers an
  entry. Before, each read hashed the key anew (a thread-local cache) and compared by `equal`. `map_get` takes the same
  walk for any keyword. A read of a map of 74: 47–57 ns before, 18–25 after (i5-11500H, others at work on it); a whole
  step of the game 7.4 % fewer instructions in three pairs of runs, every car the same over 3 000 steps. Whether a step
  takes less time had not been shown when this was written. The binary is 0.2 MB larger, of 455. Guard:
  `tests/jit_get_named_test.blsp` (a walk that misses a level does not start at all; a record's miss taken for nil fails it).
- **`<` `>` `<=` `>=` `=` of three arguments** have a clause of their own, so a number between two others makes no list.
  The pairs, their order and a NaN's answer are the chain's: `tests/three_compared_test.blsp` passes on either.
- **KI-516, KI-514:** `seq/pmap` monitors its workers; `Heap::footprint` counts a shared blob once. The soft memory
  limit's line named a process with an impossible size, and after it nothing moved: two separate
  faults. A worker stopped on purpose leaves the old `pmap` waiting; that it was what stood still in the game's build
  is likely, and had not been shown when this was written. Guards: `tests/library_gaps_test.blsp`,
  `a_footprint_counts_shared_memory_once`.
**2027-01-01: a name bound before its module is loaded is not lost in a released program (KI-515).** `load_section_entries` keeps an already defined data global (`reserve`), and looked it up with
`env_get`, which answers with the value of a `binding` in force: the definition was skipped. It asks `global_beneath_bindings` now. Found by a game whose packed version died while loading. `defonce`
asks `bound?`, which sees a `binding` too: not changed.

**2027-01-02: a process cannot say that it can wait, and why not yet (ADR-1048).** Erlang's `low` is the shape if it comes. What was measured points elsewhere first:
a native call that waits for the window holds its worker, and a woken process can wait while other cores are idle. The open steps are in ROADMAP's list.
**2027-01-02: a decimal stays in a table's lock-free slots (ADR-1047).** The first one moved the table to a map behind a lock. On whklat a put of a
decimal took 89 ns and takes 44, a get took about 205 and takes 139, both as for a whole number; six processes reading at once no longer wait for each other.

**2027-01-02: `gui/kernel` holds no worker while it waits (ADR-1049).** Only the calling process waits for the window's thread; a game that sent its models from
many processes at once stopped every other process. **An error out of `proc/offload` or `io/read-line` is the error that was raised (KI-517)**, not `[:error map]`.

**2027-01-02: the file watcher waits for a save to be over (KI-518).** It loaded a file that was emptied and not yet written, and the running program lost the file's names until the next look.
A changed file is loaded once its date and size are the same at two looks 50 ms apart. Guard: `tests/reload_watch_test.blsp` holds a file empty, and fails with CI's message without the wait.

**2027-01-02: a package's library asks the card's own hardware what a ray meets (ADR-1050).** A window's device has wgpu's ray queries where the card has them, and the table carries the shapes and
scenes they are asked of. Its version stays 3: no library has to be rebuilt.
