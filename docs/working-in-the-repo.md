# Working in the Brood repo — reference

`CLAUDE.md` holds the rules and invariants that apply to every change. This page holds the
reference material it points to: what each `nest` subcommand is, the build and CI commands
in detail, the debug tooling, and the checklist for a stdlib rename. The module map is
[source-map.md](source-map.md), generated from the code.

## The two binaries

The CLI is split (ADR-028): **`brood` runs the language**, **`nest` runs the project**.
Both embed the `brood` lib. `nest` subcommands: `new`, `test`, `check` (`--fix-renames`
applies the unambiguous half of a rename wave from the ledger, ADR-304), `run` (refuses to
launch over an unbound symbol in the entry point's require-closure; `--no-check` skips it;
`--watch`; `--check-boot` loads every module and resolves `:main` but runs nothing, KI-66),
`doc`, `docs`, `doctest`, `format`, `repl`, `mcp` (an MCP server over the project, ADR-036),
`observe`, `attach` (thin frontend for a `ui-run` daemon, ADR-090), `completions`/`complete`,
`grammar` (editor grammars from `(special-forms)`, ADR-092), `rename`, `check-syntax` (the
reader alone over FILEs, or a Claude Code hook payload with `--claude-hook`, ADR-789), `form`
(`list`/`read`/`replace`/`insert`/`delete` a whole top-level form by name, ADR-789), `ws`, `stdimage`, the
package manager (`fetch`/`update`/`tree`/`add`/`remove`, ADR-037; `publish`/`search` against
the hosted `hive` registry, ADR-147/211; `key`, ADR-212), `native` (the native code of
dependencies, ADR-991), `eval` (one expression with the project loaded), `profile` (a file under
the sampling profiler, ADR-791), `dap` (a debug adapter, ADR-452), `deploy` (changed files into a
running program), `move` (definitions to another module), `rename-module`, `deps` (the module graph
as contexts, ADR-752), `release` (bundling, ADR-038;
boot-checks the binary it wrote and deletes it on failure; `--no-smoke` opts out), and
`update-tooling`/`update-brood`.

## Commands in detail

- **After a push, `make ci-wait` — never a hand-written `gh run list -L 1` loop**: right after a
  push that returns the PREVIOUS run, and every push cancels the run before it; `ci-wait`
  follows the newest run whose commit contains yours and prints the failing tests.
- **Waiting for a build: never `while pgrep -f "cargo build"`** — the pattern matches the waiting
  shell's own command line, so the loop never ends. Wait on the build command itself.
- **`make green` answers "is the tree green?" — never hand-read the run list.** A cancelled
  CI run is not evidence (every run is cancelled by the next push), and `make check` is not
  what CI runs: CI also runs `nest format --check`, the zero-warning checker gates, the
  examples and stress gates, and a `downstream-bedit` job (bedit at `BEDIT_REF`;
  `make smoke-bedit` is the same locally). `make green` prints **"no verdict"** rather than
  "green" when CI has concluded nothing recent (KI-68/KI-69).
- **A change to `native/call`, its layouts, `native/written` or the loader: `make smoke-b3d`.**
  b3d's kernels (the hair, cords and skin centres moved out of the runtime) are their callers,
  and b3d has no CI of its own. The smoke builds them and runs b3d's suite twice, with the
  library and under `B3D_NATIVE=0`, so a kernel and its Brood reference cannot part silently
  (~2.5 min; in `make green-all`). CI's `downstream-b3d` job runs the same script on b3d at
  `B3D_REF` (top of `ci.yml`; bump it as `BEDIT_REF`). b3d is private, so the job checks it out
  with the **`B3D_TOKEN` repository secret** — a fine-grained personal access token, resource
  owner broodlang, repository access b3d only, permission Contents: read-only. Without the
  secret (a fork, or before it is added) the job prints a notice and passes with every step
  skipped.
- **Clippy: `--all-features` is load-bearing.** CI runs
  `cargo clippy --all-targets --all-features -- -D warnings`; a plain
  `cargo clippy --all-targets` passes code CI rejects. A failing clippy step skips every
  CI step behind it. Every `unsafe` block and impl needs a `// SAFETY:` comment
  (`undocumented_unsafe_blocks`, workspace lint).
- **`make test` runs via `cargo-nextest`**: each test in its own process (a SIGSEGV is
  contained to one case), hard-capped per case (`.config/nextest.toml`). `cargo test` has no
  per-test timeout and can hang. `make ensure-nextest` installs it.
- **`make check-desktop`** runs CI's static gates (fmt, `nest format --check`, `nest check`
  and `--strict` as CI spells them, clippy) plus `TEST=tests/x_test.blsp` if given — the
  recipe before a `--no-verify` push from a machine that runs no suites.
  **`make affected-tests`** prints the tests that name what the current change touches.
- **Perf-benchmark builds: `--bin brood` (or `-p cli`), never `-p brood`.** `-p brood` builds
  only the lib and does not relink the binary, so an A/B silently compares stale binaries.
  The JIT is a default feature (ADR-101). The tier ceiling is **`BROOD_TIER=0|1|2`**
  (tree-walker / bytecode VM / native, ADR-222) — the only engine knob.
- **Measuring performance:** `docs/benchmarking.md` §6 has the rules and why: `make ab
  ARGS=--floor`; `make ab-vm` for the VM call path; a base-vs-base control before believing a
  few-percent delta; re-run a tiering-sensitive row unpinned; measure a short and a long run;
  **count the calls** before optimising anything; attribute with `make perf-brood` +
  `(perf/summary)` (its own profile, `target/release-perf/`, never the timing binary). Run
  `make doctor` first — a stale binary fails by agreeing with the baseline.

## Debug tooling

**`brood --debug-flags` lists every `BROOD_*` flag the runtime reads**, grouped for triage,
from `crates/lisp/src/diagnostics/debug_flags.rs`. Both directions are gated by tests: every
catalogued name must exist in the source, and every `BROOD_*` read under `crates/*/src` or
`std/` must be catalogued. That file is the reference — add a flag's description there, not
here. The ones you reach for first: `BROOD_GC_STRESS` / `BROOD_GC_VERIFY` (GC races),
`BROOD_TIER` (which engine), `BROOD_J=1` (one worker), `BROOD_JIT_DUMP_IR` /
`BROOD_JIT_BAIL_TRACE` (did an arm lower, and why not), `BROOD_PERF_STATS` (counters; needs
`make perf-brood`).

**Which Brood functions is the time going to? The sampling profiler** (ADR-791,
`std/tool/profile.blsp`; the API is in `docs/language.md` under the observability
instruments). It attributes running time to Brood functions by qualified name — interpreted,
native (JIT) and through builtins that call back — with nothing in the program changed, so it
replaces hand-written timing wrappers (which cannot wrap a reserved name and inflate a cheap or
recursive function many times over):

    (io/puts (profile/report (profile/run (fn () (step-many-frames)))))
    nest profile app.blsp --top 30          # report on stderr, app.blsp.folded for a flame graph

Around part of a running loop, `(profile/start)` … `(profile/stop session)`; from outside it,
`(profile/sample 3000 {:pid pid})`. Read **self** time for the code that is slow itself and
**total** time for the call that is slow because of what it calls. `perf/report` is the other
instrument: it *counts* the VM's kinds of work and needs a `perf-stats` build; the profiler
*times* functions on any build.

**Build with `RUSTFLAGS="-C debug-assertions=on" cargo build --release`** to keep release
speed while arming every debug check (plain `--release` strips them; plain debug is correct
but too slow to expose contention races).

**Two layers of use-after-GC detection** (a moving collector relocates LOCAL handles; a
handle held across a collection without re-rooting goes stale):

1. **Per-deref tripwire** (always on under debug-assertions). Every LOCAL handle accessor in
   `core/heap.rs` checks a poison bit + a generation epoch (`check_epoch_aged`), panicking at the
   *instant of the bad deref*. Catches a stale handle that's **dereferenced**.
2. **Heap verifier** (`BROOD_GC_VERIFY=1`, `Heap::verify_local_graph`, works in plain
   release). The tripwire misses a stale handle **stored** into a heap cell without being
   deref'd (it surfaces far away — an OOB slab index, or `promote` recursing a corrupted
   graph to a `SIGSEGV`). Before each collection the verifier walks the live LOCAL graph and
   panics naming the stale handle and **the cell that holds it** (`0` = a root) — its
   immediate parent, not a full root path — at the store site's next collection, so you find
   the missed-rooting site, not the distant blow-up. Reach for it when GC_STRESS gives a
   `SIGSEGV` or a raw index panic rather than a clean tripwire message.

**Crash artifacts.** `brood`/`nest` install a panic hook (`cli_support::install_crash_dump`)
that appends the panic + backtrace to **`.brood_crash_dump`** in the cwd — durable when a TUI
scrolls the message away; at 16 MiB it rotates to `.brood_crash_dump.old`, replacing the last
one. It catches Rust *panics*, **not** `SIGSEGV`: a fatal signal (SIGSEGV, SIGBUS, an abort)
leaves a one-line record under `$XDG_STATE_HOME/brood/crashes/` instead (ADR-635,
`crash-report/previous-crashes`), with no backtrace; for the stack use
`gdb --batch -ex run -ex bt <test-binary>` (`rr` isn't installed, and `valgrind` won't see a
*logical* use-after-GC over safe `Vec` slabs).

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
- Don't build the debug profile while a suite runs: `cargo build` relinks `target/debug/brood`
  under the running tests. Release builds are safe.
- Probes worth keeping: a program in `unshare -U` with `ulimit -u N` gets an exact thread budget
  (`crates/cli/tests/thread_exhaustion.rs`); `systemd-run --user --scope -p MemoryMax=…` gives a
  real container cap locally.
- Tests of the tree-sitter services that need a grammar other than the bundled Ruby and Elixir
  are bedit's (`tests/treesit_grammars_test.blsp`, `tests/grammar_library_test.blsp`): its CI
  installs every grammar it declares. A change to `editor/treesit`, `editor/grammar-install` or
  the kernel's `treesit` builtins runs those two as well.

## When you rename or reorder a stdlib function

A rename wave or argument reorder is not a find-and-replace (ADR-302/308 cost ten bugs, six
silent). **Enumerate these before the first edit.**

**A call has five spellings**, and a textual rewriter sees only the first: bare `(map xs f)`;
qualified `(string/join xs sep)`; root-scoped `(/map xs f)`; macro-constructed
`(list '/mapv …)` (ungreppable until expansion); and string-embedded — `%load-string`,
`reflect/eval-string`, and `nest new`'s scaffold templates (a sweep finds ~118 strings with
`(map …)`, ~15 executable — read them).

**Code generators are outside every static gate** — the fuzz generators
(`scripts/fuzz/generators/*.blsp`, `stress/fuzz_programs.blsp`) write Brood as strings, so
grep them too; `crates/cli/tests/fuzz_generators_live.rs` runs each generator once and fails
on an unbound symbol. The scaffold templates are covered by
`crates/nest/tests/scaffold_quality.rs` (format, check, tests, `--check-boot`, and a full run
for the templates whose `main` terminates).

**The Rust checker encodes argument positions structurally**, and they degrade to `any`
*silently* — `types/check/sigs.rs`, `infer.rs`, `walk.rs`. Two gates must stay green:
`types::check::sigs::convention_tests::curated_combinators_put_the_callback_last`, and
`tests/introspection_test.blsp` "combinator result inference survives the argument order"
(pin a type the checker can actually prove; `any` is what a broken position yields too).

**`map` is a function name AND a type name.** `(map K V)` in a `sig` is a type; `(map -> int)`
parses as a two-argument call. Check `(sig …)` **and** `(sig … :enforced)`.

**Prefer the reorder that fails loudly.** Moving a collection into argument one fails at once;
reordering a *callback's own* parameters fails silently (ADR-308 keeps `(fn (acc x))`).

**`doctest` is the completeness gate.** `tests/doc_examples_test.blsp` and
`tests/doctest_test.blsp` execute every `form → result` docstring example. Run them early.

**A rename wave ends downstream.** Put every moved public name in the rename ledger
(`crates/lisp/src/renames.rs`) so bedit's `nest check` says `renamed to …` and
`--fix-renames` applies it; fix and push bedit; then `make smoke-bedit ARGS=--bump` (moves
`BEDIT_REF` to bedit's pushed HEAD) and commit the pin with the change. The pre-push hook
refuses a push whose new ledger entries are still called by the bedit or b3d CI pins
(`scripts/downstream-renames.sh`). Smoke with a
grammar-enabled `nest` (`brood/treesit-grammars`), or bedit's mode tests fail on
"no grammar for :elixir", which is not a regression.
