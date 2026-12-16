# Editor integration (tooling contract)

Brood is meant to be the language of a self-editing editor, so being
*editor-readable* is a language concern, not an afterthought bolted onto an
editor. This document is the **contract** between the Brood CLI and any editor
front-end (today: the Emacs mode in `brood.el`): the exact output formats and
introspection entry points an editor can rely on.

There is **one output format**, always on — structured, GNU-anchored, and equally
readable by humans, LLMs reading a captured run, and editors. No "human vs
machine" mode flag.

> Status: this lands in stages.
> - **Stage 1 (done):** parseable error output (below).
> - **Stage 2 (done):** structured test reporter with per-assertion source
>   locations; `reflect/form-pos` / `reflect/current-file` introspection (below).
> - **Stage 3 (done):** richer introspection (`reflect/arglist`, completions) for
>   eldoc / completion-at-point / xref — generalised across editors by a
>   language server (`brood-lsp`), wired into Emacs via Eglot. Design:
>   [`lsp.md`](lsp.md) / ADR-025.

## Error output: GNU `FILE:LINE:COL:`

When the CLI runs a file (`brood file.blsp`) and evaluation fails, the error is
written to **stderr** in the GNU convention that `compilation-mode`, `flymake`,
and most editors parse out of the box:

```
FILE:LINE:COL: KIND error: MESSAGE
```

Examples:

```
examples/tour.blsp:12:5: parse error: unexpected ')'
examples/tour.blsp:3:1: unbound error: unbound symbol: nope
```

`KIND` is one of `parse`, `unbound`, `arity`, `type`, `runtime`, or absent for a
user `(throw …)` (which prints `error: …`). The process exits non-zero.

### Position precision

- **Parse errors** carry the reader's **exact** `line:col` — the character where
  parsing failed.
- **Runtime errors** carry the **`line:col` of the innermost combination** that
  produced them — not the enclosing top-level form. The evaluator's
  error-propagation path is annotated at every call boundary (`or_form_pos`,
  innermost wins), and the compile pass (macroexpand-all) copies positions
  through to rebuilt list forms — so a misuse inside a `(when …)` or `(let …)`
  body still points at the failing line, not the outer form's start. Body
  forms inside a `def`'d closure live in the shared RUNTIME region after
  promotion and have no recorded position; an error inside such a closure
  reports the **call site** (the innermost LOCAL combination), not the line
  inside the body. A caught error's `:trace` carries the call stack for that gap.

When the file and position are both known the CLI also prints the offending
**source line and a caret** under the column:

```
examples/tour.blsp:12:5: parse error: unclosed list (opened here)
    (defn f (x
            ^
```

If no position is known the CLI falls back to `FILE: message` (file still
clickable, no line). `LispError` carries optional `error::Pos { line, col }` and
`file`; `Interp::eval_source` and `reflect/load` tag the *enclosing top-level form*'s
position as a fallback (an error with no inner pos takes that), and the eval
loop's per-call annotation refines it to the innermost LOCAL form. The REPL
path (`eval_str`) leaves `file` unset, but `pos` is still attached so
multi-line input gets a `LINE:COL:` prefix on the diagnostic.

### Bracket errors say where the bracket belongs (ADR-789)

A delimiter error names the other end, so the fix is a lookup rather than a count:

```
a.blsp:2:3: parse error: unclosed list: `(let` opened at 2:3 is still open when line 5 starts `(defn b` at column 1 — `))` are missing before line 5
a.blsp:2:12: parse error: unexpected ')' — expected ']' to close the vector opened at 2:8
a.blsp:3:14: parse error: unexpected ')' — nothing is open here: the form `(defn a` that started at 1:1 closed at 3:13
```

- **Unclosed:** for each delimiter still open at the end, the first later line whose first
  token starts at or left of the opener's column has left its body (parinfer's reading of
  indentation). The earliest such line wins, the innermost opener on a tie; the closers
  that line leaves open are listed. With no such line the innermost opener is named, as
  `unclosed list (opened here)`. The error is still incomplete input (`E0002`), so a REPL
  keeps reading a multi-line form. The re-scan runs only once reading has failed.
- **Mismatched:** a closer of the wrong kind names the one expected and where its opener is.
- **Extra:** a closer at top level names the form it falls after; when the forms before it
  began indented, it names the form at the margin that closed early, whose body they were.

`nest check-syntax FILE…` prints exactly these, reader only, with no project load.

### Auto-running the advisory checker

`brood <file>`, `brood --test <file>`, `nest test`, and `nest run` all
**auto-run the advisory checker** before evaluating, so unbound-symbol /
type-misuse / arity warnings appear before the run starts. Warnings go to
**stderr** (so the file's own stdout output stays unmixed) in the same GNU
`FILE:LINE:COL: warning: msg` format the `brood --check` mode uses. The run
proceeds regardless, with one exception: `nest run` over a project's `:main`
refuses to launch over an unbound symbol in the entry point's require-closure
(ADR-304; `--no-check` skips the pre-flight, and `--watch` warns and starts anyway).

- `nest check` is the dedicated mode: same walk as the auto-check but no
  eval, warnings to **stdout** (pipeable), **exit non-zero** when any
  warning fires (for CI).
- `nest check --watch [FILES]` stays up with the project loaded and, on every save, prints what
  a fresh `nest check` would (ADR-980). A save that does not read is reported and changes
  nothing; a new or deleted source file, the manifest or a dependency makes it start over.
- Set `BROOD_NO_CHECK=1` to silence the auto-check (e.g. when timing a hot
  path, or while the checker has known false positives in your code).

What the walk flags, beyond types/arity/unbound: **non-tail self-recursion**.
Brood loops must be tail-recursive — deep *non*-tail recursion overflows the
green-process stack (a silent footgun that only bites at depth). The checker
walks each function's body mirroring the evaluator's tail-position rules
(`if`/`when`/`cond`/`do`/`let`/`letrec`/`and`/`or`) and warns
when a function calls *itself* outside tail position (e.g. `(* n (fact (- n 1)))`
— `fact` is an argument, so non-tail). Conservative: it stops at nested closures
(a different frame) and only warns when certain, preferring a miss to a false
positive. The same diagnostics flow through the LSP (published on every
keystroke) and the `nest mcp` `check` / `load` tools.

## Test output: a structured block per failure

`nest test` reports each failed assertion as a GNU-anchored block — the first
line is the editor-parseable `FILE:LINE:COL:`, the rest are indented labelled
fields:

```
tests/math_test.blsp:2:25: test failed: math › adds
    assert: (assert= (+ 1 1) 3)
    actual: 2
    expect: 3
```

The anchor's `LINE:COL` is **per-assertion** (not just the test's line): each
assertion macro captures its own location at macro-expansion time. A passing run
prints only the summary line. There is no progress/colour output, and no mode
flag — this *is* the format.

### How this is produced

The reader records every list form's `line:col` in a heap side-table;
`(reflect/form-pos form)` returns it (or `nil`), and `(reflect/current-file)` returns the
file `reflect/load` is reading. The `is` / `assert=` / `refute` / `assert-error` macros (in
`std/tool/test.blsp`) call these at expansion — while the original form still exists,
before it macro-expands — and embed the `(file line col)` into a structured
failure record `(loc detail-lines)`. The runner prints those records.

## Running a project: `nest run`

`nest run [args…]` runs the project's entry point. The entry is configured by
the optional `:main` key in `project.blsp` and defaults to module `main`, fn
`main` — so a project scaffolded by `nest new` runs out of the box without
declaring anything:

```
(project
  :name    "myapp"
  :version "0.1.0")          ; :main omitted -> (main main)

;; override the fn name:
(project ... :main (main start))

;; or just the module (fn name defaults to `main`):
(project ... :main cli)
```

`project.blsp` is read as **data, not evaluated**, so write `:main` as bare
symbols — `:main cli` / `:main (main start)`, **never** quoted (`:main 'cli`
misparses: the `quote` is read literally as the module name).

Extra positional args after `run` are passed to the entry fn as strings, so
`nest run alpha beta` calls `(main "alpha" "beta")`. The entry can be no-arg
(`(defn main () …)`) or variadic (`(defn main (& args) …)`); a fixed-arity
mismatch surfaces as a normal Brood error.

`project-run/run` (in `std/tool/project-run.blsp`) walks from `file/cwd` up to
`project.blsp`, loads the manifest (which may override `project/*main*`), puts the
project's source paths on `*load-path*`, `require`s the entry module — pulling in
everything it transitively requires — checks that require-closure, then `apply`s the
entry fn to the CLI args. A missing project, an unbound entry fn, or a non-callable
entry are reported as editor-parseable errors and exit non-zero. `--main MOD[/FN]`
overrides the entry for one run; `nest run FILE.blsp` runs that file instead; a non-`.blsp`
FILE inside a project is passed to the entry as an argument (the editor case).
`--check-boot` loads every module and resolves `:main` but runs nothing (KI-66);
`--name NAME` starts a local node first; `--watch PATH` (repeatable) re-loads on save.

Before handing off, the run does an advisory **duplicate-global** pass over the
project's source files (`project-duplicate-def-warnings` in
`std/tool/project-check.blsp`): a qualified name bound in more than one source file
is a bug where the last loaded silently wins. The warning
goes to stderr (GNU-ish), is never fatal, and honours `BROOD_NO_CHECK=1`. The
same pass runs in `nest test` (via `project-check/check`).

### Bounded runs: `nest run --for DURATION`

An infinite loop or full-screen TUI never returns, so it can't be `reflect/eval`'d and
is awkward to verify. `nest run --for DURATION` runs the program for at most
that long, then exits **cleanly** — a first-class `timeout Ns nest run`:

```
nest run --for 2s              # run :main for 2 seconds, then stop
nest run --for 500ms game.blsp
nest run --for 1500            # bare integer = milliseconds
```

`DURATION` is `Ns`, `Nms`, or a bare integer (ms); anything else exits 2 with a
usage hint. Mechanism: the entry runs as a linked green process and the root waits
on its exit with a `(receive … (after ms …))` timeout (`run-wrapped` in
`std/tool/nest.blsp`); when the cap fires the root prints `[stopped after …]` and
exits 0, dropping the program where it stood. A program that dies first exits 1. It
composes with `--watch`. Lets a
whole loop (not just its pure functions) be exercised, and makes time-based
behaviour — e.g. a memory-growth check — reproducible in CI without a manual
`timeout`.

### Proposed: assertable TUI frames (`nest run --snapshot N`)

**Status: not built — design note.** `--for` lets a TUI *run*, but its output
still isn't *assertable*: today the only way to verify an animation is to drop to
the shell and byte-grep the escapes
(`nest run --for 600ms 2>&1 | cat -v | grep -oE '\^\[\[[0-9;]*[A-Za-z]'`). That's
the one place the otherwise-tight feedback loop falls back to shell archaeology,
and it's invisible to `nest test` and to the MCP eval loop.

The fix is a headless **frame-capture** mode: `nest run --snapshot N` renders the
first `N` frames to a plaintext file — either escapes resolved into a character
grid, or a structured dump of the display-protocol render ops (`std/editor/display.blsp`)
— so a frame becomes a value you can assert on: `(assert= frame expected)`. Two
payoffs:

1. **Testable TUIs.** A render loop's output stops being "eyeball the bytes" and
   becomes a fixture in a `tests/*_test.blsp` file.
2. **An MCP `run-frame` tool.** A "render one frame to a string" entry point lets
   an agent exercise an animation's output over MCP without the CLI detour — and
   it rewards structuring code so the pure frame-builder is separable from the
   blocking loop (the right shape anyway).

This belongs with the M3 display protocol (`std/editor/display.blsp` is the natural seam
— a snapshot is just "run the render ops against a string backend instead of the
terminal"). Pairs with a `verify-tui` skill once the entry point exists.

## Formatting source: `nest format`

`nest format` rewrites every `.blsp` under the project's source + test paths (plus any
extra `:format-paths`, and the root's own `.blsp` files) in place using a single,
opinionated style. `--changed` limits it to the files git reports as changed. `nest format --check` does the same
walk read-only and exits non-zero if anything would change — the CI mode. In a git
work tree a file git ignores is not the project's and is skipped by both (generated
output such as a fuzz run's `stress/fuzz_out/`; a tracked file is never skipped). Both
are policy in Brood (`std/format.blsp`); the only new Rust is the `reflect/parse-source`
primitive, which returns the lossless CST as nested vectors so the walker can
see whitespace and comments.

The layout, in one paragraph: every form is emitted on a single line if it fits
within the width budget (`(format/width)`: the project's `:format-width`, else 100 cols); otherwise it
breaks across lines with each body argument on its own line at +2 indent. A small
table of *header counts* (format's private `*headers*`) keeps a fixed prefix of args on the
first line of certain forms — `defn` keeps `name params`, `let` keeps the bindings
list, `if`/`when` keep the predicate, etc. — so the body indents under
a recognisable header. Comments inside a list force the multi-line shape; they
re-emit on their own line at the surrounding indent, with their original text
preserved verbatim. Blank lines between top-level forms (or top-level comments)
are preserved when the author left one; runs of 3+ blanks collapse to a single
blank.

**Width-driven break layout (2026-08-03).** The break rules were reworked toward a
proper width-driven pretty-printer, informed by Oppen (1980), Wadler's *A prettier
printer*, and CL's XP (Waters). Four changes to the canonical layout:

- **Configurable width.** A manifest `:format-width` (e.g. `80`) overrides the built-in 100,
  stored in `project/*width*` and read via `format/width`. `nest format`, the LSP and
  the MCP server all honour it.
- **Linear break for collections-of-collections.** A vector or list whose args are
  *themselves* collections breaks one-per-line (CL `:linear`) instead of fill-packing.
  Fill stays for sequences of atoms, which is the case it exists for.
- **No head-riding for data collections.** A `[…]` / `#{…}` no longer rides a sibling
  onto the open-bracket line — riding is a *call* affordance (`(head arg)`).
- **Miser drop.** A `:key value` pair whose flat form exceeds the width puts the value
  on the next line at a block indent (CL miser mode), avoiding far-right drift and
  giving the value's own contents the full width. The trigger is content-based, so it
  stays idempotent.

### Idempotency is a contract

`(= (format/source (format/source s)) (format/source s))` for every input.
That's the property `tests/format_test.blsp` asserts on a grab-bag of shapes
*and* on the full prelude — the largest single Brood source in the tree. A
break of idempotency is a bug, not a stylistic preference.

### Comment preservation, in detail

The CST records each `;` comment as a `[:comment "...;...\n"]` node. The
formatter strips the trailing newline (so adjacent blocks join cleanly), then
re-emits the comment on its own line at the current indent. A comment between
the head and the first body item of a list lives inside the list — it goes on a
line of its own at the body indent. A comment between top-level forms behaves
like a top-level block: it gets its own line, and blank lines around it survive.

### What is *not* in scope (yet)

- **Width is not settable per invocation.** It is configurable per *project* —
  `:format-width` in `project.blsp` — but there is no CLI flag to override it for
  one run.
- **No "align after head"** for generic calls — every overflow arg goes to
  `+2`, never to `(head)`-column. Simpler, idempotent under rename of the head.
- **No `if`-cascade recognition.** A hand-aligned `(if a 1 (if b 2 (if c 3)))`
  re-emits as a nested staircase. If you wrote it as `cond` it would stay flat;
  the formatter is not in the business of rewriting forms.

## Shell completion: `nest completions`

TAB completion for `nest`, covering subcommands, flags, **and project-aware
values**. Install by sourcing the emitted script from your shell startup file:

```bash
eval "$(nest completions bash)"      # ~/.bashrc
eval "$(nest completions zsh)"       # ~/.zshrc  (after compinit)
nest completions fish | source       # ~/.config/fish/config.fish
```

What completes:

| position | candidates |
| --- | --- |
| `nest <TAB>` | every subcommand |
| `nest test --<TAB>` | that subcommand's flags |
| `nest test <TAB>` | the project's `*_test.blsp` files |
| `nest check\|run\|format <TAB>` | every `.blsp` under the source + test paths |
| `nest test --only\|--exclude\|--include <TAB>` | every tag declared with `:tags [...]`, plus the `test:` / `describe:` prefixes |
| `nest remove\|update <TAB>` | the dependencies the manifest declares |
| `nest doc <TAB>` | baked-in std modules plus the project's own |
| `nest run --main <TAB>` | the project's modules |
| `nest new --template <TAB>` | the scaffold templates |
| `nest grammar <TAB>`, `nest completions <TAB>` | the enum's own values |

### How it is put together

Two halves, split by which side owns the truth:

- **Subcommands and flag names come from the command table** `*commands*` in
  `std/tool/nest.blsp` (ADR-322), the same table the argument parser reads, so a flag
  added there is completable immediately and a renamed flag cannot leave a stale
  completion behind. The two commands still in Rust (`release`, `stdimage`) are mirrored
  in `*rust-commands*`, and `crates/nest/tests/complete.rs` asserts that mirror against
  clap's definition. Positional enums take their choices from the same table.
- **Project-dependent values come from `std/tool/complete.blsp`** (Brood), and only
  when the cursor is actually at a value position — so completing a subcommand or a
  flag never pays interpreter startup.

The emitted shell scripts are deliberately thin: each forwards the current words to
`nest complete` and offers what comes back, so there is one implementation and the
shells cannot disagree with it.

### Two invariants worth knowing

1. **Completion never fails.** It runs on a keypress, so `nest complete` exits 0
   and writes nothing to stderr no matter what it is handed — no project, an
   unparseable manifest, hostile argument text. A stack trace pasted into a
   half-typed command line would be far worse than a missing suggestion. This is
   pinned by tests in `crates/nest/tests/complete.rs`.
2. **Silence means "fall back".** When there is no useful candidate — `--seed`
   takes a number, say — nothing is printed, and each script then defers to the
   shell's own filename completion. A confidently wrong list is worse than none.

Tags are found by scanning test source **text** for `:tags [...]` rather than by
registering the suite, because loading a project image costs far more than a
keypress budget allows (and a project whose sources don't compile would complete
nothing). The trade-off is that a tag computed at runtime is invisible — acceptable,
since a completion list is a hint, not a specification.

3. **`std/tool/complete.blsp` carries no module dependencies, and that is load-bearing.**
   The rule above is about not loading the *project*, but the same budget rules what the
   completion module may `require` of itself: a `(:use …)` clause, or even a single bare
   `mod/name` reference (which auto-requires under ADR-229), is paid on every TAB press
   before any candidate is computed. It opened with `(:use-internals project)` for four
   twenty-line helpers until 2026-08-18, which pulled in all 2967 lines of `project` plus
   `scaffold` — **770 ms of the 950 ms** a completion took in a debug build, ~100 ms of
   ~110 ms in release. So the module now finds the project root, reads the manifest as
   data and walks directories itself, and the one completion that genuinely needs another
   module (`--template`, from `scaffold`) calls `require-one` inside the function so only
   that path pays. If you add a candidate kind, resist reaching for `project`: read what
   you need off the filesystem, as the tag scanner already does.

## Documentation output: Markdown from `nest doc`

`nest doc [module]` emits Markdown documentation to stdout: with no operand it
documents the whole project (every source file under it); with a module name it
documents that one module (a baked-in std module, or one on `*load-path*`); with
`--all` it is the complete builtin + prelude reference. `nest docs` writes the same
material as a browsable HTML site (default `doc/`). Each
module renders as a `# module <name>` heading, the module docstring (the file's
leading string form, if any), a `## Definitions` section with each function /
macro as a `### (name args…)` heading plus its docstring, and a `## Variables`
list of non-function bindings.

### How this is produced

Policy is Brood (`std/tool/docs.blsp`); Rust supplies only the mechanism. The tool
**loads the module and introspects it** rather than parsing source: it snapshots
`(reflect/global-names)`, loads the module, and the new names are what it defined — read
back via the existing `(reflect/doc f)` / `(reflect/arglist f)`. The module docstring is read
from source with `file/slurp` + `reflect/read-string` (a leading string form is discarded on
load, so it can't be recovered by introspection). This reuses the canonical
docstring machinery and is one-shot, unlike the continuously-running LSP, which
must never evaluate user code (see `docs/lsp.md`).

One consequence of the load-and-diff attribution: a module **already loaded**
before the snapshot yields an empty delta, so it can't be re-documented in the
same process (this is why `docs` lazily requires `project`). Accurate
attribution independent of load order is the job of the static CST walk planned
in `docs/lsp.md`.

## Checking examples: `nest doctest`

`nest doctest` checks that what the documentation shows still holds (ADR-498). It runs the
project's docstring examples, then the fenced blocks of the markdown `:doc-paths` names
(default `README.md` when there is one). `nest doctest FILE.md…` runs only those files.
It exits 1 on any failure and prints one `FAIL` line per failure, naming `file:line`:

```text
  FAIL README.md:4: (+ 1 1)  ;=> got 2, documented 3
  FAIL docs/guide.md:31: setup raised: unbound symbol: conn — in (send conn :ping)
  FAIL docs/guide.md:58: block did not finish — timed out after 10000 ms
1 markdown file(s), 12 block(s) checked, 3 failing example(s)
```

**One source file's examples:** `nest doctest src/x.blsp std/y.blsp` checks only the docstring examples of the names those files define, private
helpers included, each failure at the example's own line — what to run while editing a
file, instead of the whole-image gate. Inside a project its image is loaded first, so the
examples see every module the file uses; a standard-library module is the binary's own copy
(rebuild after editing `std/`), any other file is loaded from disk.

```text
  FAIL src/demo.blsp:7: demo/double: (demo/double 3)  ;=> got 6, documented 7
1 source file(s) checked, 1 failing example(s)
```

The markers are the same everywhere: `form ;=> result` is evaluated and compared as a value;
`form ;~> result` is read, and its head must exist with an arity that takes the arguments,
but it is not run. Examples run at the top level, so they are written with the full
namespace.

In markdown, ```` ```clojure ````, ```` ```lisp ```` and ```` ```brood ```` blocks run, and
```` ```clojure fragment ```` opts one out. A block's unmarked lines are setup, run in
order; a block runs in a process of its own (`nest run --no-check`) under a 10 s timeout, so
its definitions do not reach the next block. The manifest key:

```clojure fragment
(project
  :name "myapp"
  ;; files, directories (every .md under them), and ! to leave a path out
  :doc-paths ["README.md" "guides" "!guides/drafts"])
```

`nest test` still gates the docstrings on every run; the markdown is checked on demand.
The engine is `std/tool/doctest.blsp` and the command's policy `docs/run-doctests`.

## Editor side (Emacs)

Everything lives in one file, `brood.el` (`brood-mode`, derived
from `lisp-data-mode`). It splits its external commands along the same
brood/nest line as the CLI (ADR-028): **language** commands shell out to
`brood-program-name`, **project** commands to `nest-program-name`.

Run-in-a-compilation-buffer commands (clean, un-coloured output through a pipe;
`brood-compilation-mode` uses the built-in `gnu` matcher plus a position-less
fallback, so `next-error` / clicking jumps straight to the failing line):

| Command | Key | Runs |
|---|---|---|
| `brood-run`  | `C-c C-c` | `brood FILE` — the current file |
| `brood-test` | `C-c C-t` | `nest test` — discover + run the suite |
| `brood-doc`  | `C-c C-d` | `nest doc [module]` (prefix arg prompts) |
| `brood-new`  | `C-c C-n` | `nest new NAME` — scaffold a project |

`brood-toggle-test` (`C-c C-,`) jumps between a source file and its test —
`src/REL.blsp` ⟷ `tests/REL_test.blsp`, resolved against the project root
(nearest `project.blsp`) — offering to create the counterpart if it's missing.
There's also an inferior REPL (`run-brood`) with the usual `brood-send-*`
eval-in-REPL commands.

### Language server (Eglot)

Stage 3 — richer introspection (hover, completion, signature help, go-to-def,
references, live diagnostics) — is delivered by the `brood-lsp` server (see
[`lsp.md`](lsp.md)), not by bolting features onto the mode. `brood.el` registers
it with Eglot (`eglot-server-programs`, via a `brood--eglot-contact` function so
a custom `brood-eglot-server-program` is honoured at connect time). `M-x
brood-eglot` (or plain `M-x eglot`) connects; add `eglot-ensure` to
`brood-mode-hook` for auto-connect. Once connected, Eglot supplies the xref,
eldoc, capf and flymake backends — the cross-editor generalisation of the GNU
error contract above.
