# The MCP server: `nest mcp`

`nest mcp` serves a Brood project to a coding agent over the Model Context Protocol. It is
the agent-side counterpart to [`lsp.md`](lsp.md): the LSP serves an editor at a cursor, the
MCP server serves an *agent* working by name against a long-lived image. The decision is
[ADR-036](decisions/adr-001-099.md#adr-036--nest-mcp-a-per-project-model-context-protocol-server-tools-surface-in-brood);
the protocol half as a module any program can use is ADR-711.

## Why a server, and why not the LSP

| | `brood-lsp` | `nest mcp` |
|---|---|---|
| Addresses things by | **cursor in an open buffer** | **name** (`map`, `tests/foo_test.blsp`) |
| Runs user code | **never** — a half-typed buffer can't be eval'd | **yes** — `eval` / `run-tests` / `load` are the point |
| The image | one, never mutated by buffer text | one per session, **mutated by the agent** |
| Latency budget | sub-frame (typing) | per call (seconds are fine) |

What MCP can give and the LSP cannot safely is **a per-session image** the agent changes with
`def`/`load`/`eval`, where hot reload (ADR-013) lets the next call see the new binding.

## Where it lives

| Part | Where |
|---|---|
| Protocol: JSON-RPC dispatch, handler isolation, the JSON projection, stdio and HTTP transports | `std/mcp-server.blsp` |
| `nest mcp`'s tools, resources, prompt and staleness warning: one server SPEC over it | `std/tool/mcp.blsp` |
| Whole-form editing behind the `*-form` tools | `std/tool/form-edit.blsp` |
| The catalogues behind `error` and `find-pattern` | `std/tool/explain.blsp` |
| The documents compiled into the binary, bound as `mcp/*documents*` | `crates/nest/src/mcp.rs` |

Everything but the embedded documents is Brood (ADR-006), so a project extends the surface
without a Rust release. Each tool is a `defn` in `std/tool/mcp.blsp` taking the arguments as a
keyword-keyed map, and an entry in `(mcp/tools)`, which the dispatcher reads afresh on every
`tools/list` and `tools/call`. **A project adds its own** by defining `mcp-tools` in a root
`mcp.blsp`, typically `(defn mcp-tools () (cons {…} (mcp/tools)))`.

**The stdio transport is newline-delimited JSON**, one compact message a line, *not* the
`Content-Length` framing LSP uses: a real client never completes `initialize` against that.

## The tools

Each earns its place by needing the runtime to answer; what a file read or a grep would
answer is not here, because the agent already has those.

| Tool | Args | Returns | Why it needs the runtime |
|---|---|---|---|
| `eval`        | `{source}`                  | `{value}` or `{error}`; over 50 000 characters, `{value, cut}` | The point — iterate without restart; runs every form and returns the last value |
| `load`        | `{file}`                    | `{ok, diagnostics, shadows}`           | Reload a `.blsp` into the live image, *and* check it: `diagnostics` are `check-file-structured` warnings (type/arity/unbound/non-tail-recursion); `shadows` flags qualified names another project file also defines |
| `write`       | `{path, content}`           | `{ok, path, diagnostics, shadows}`     | Create/overwrite a project file *through* the image, not the raw filesystem: `path` is project-relative and sandboxed under the project root (absolute paths, `~`, `..` rejected); a `.blsp` file is loaded into the session and checked, so success carries `diagnostics`/`shadows` like `load` (failure is `{ok: false, error}`) |
| `edit`        | `{path, old, new}`          | `{ok, path, diagnostics, shadows}`     | Exact-string replace in a project file (sandboxed like `write`; `old` must occur exactly once); a `.blsp` file is reloaded and checked, same result shape as `write`. `write` and `edit` refuse to leave a `.blsp` that read unreadable: nothing is written, and `{ok: false, error, line, col, hint}` gives the reader's message with the position in the NEW text (ADR-789) |
| `list-forms`  | `{path}`                    | `{ok, forms: [{kind, name, line, end-line}]}` | A file's top-level forms by what they define, to find one without reading the file |
| `read-form`   | `{path, name}`              | `{ok, text, line, end-line}`           | The exact source of the top-level form defining `name` (`parse`, or `defn parse` to pick the kind); missing or ambiguous lists the definitions |
| `replace-form`| `{path, name, text}`        | `{ok, path, line, end-line, diagnostics, shadows}` | Replace that whole form; `text` must read as exactly one form or nothing is written. Formatted, reloaded and checked. **The way to change a function**: brackets cannot drift (ADR-789) |
| `insert-form` | `{path, text, after}`       | same as `replace-form`                 | Add a form after the one defining `after`, or at `"start"` (after the `defmodule`) or `"end"` |
| `delete-form` | `{path, name}`              | `{ok, path, diagnostics, shadows}`     | Remove the whole form defining `name` |
| `lookup`      | `{name}`                    | `{arglist, doc, type, source_location}`| Resolves prelude, project, macros uniformly; `type` is the checker's arrow signature (shared with LSP hover) |
| `abilities`   | `{}`                        | `{abilities: [name]}`                  | List every ability (generic-function interface) in the image — the discovery entry point for `ability` |
| `ability`     | `{name}`                    | `{ops, sealed, members, requires, owner, derivable, impls}` or `{error}` | Describe a dispatch point: its ops (with params, provided-default flag), sealed member set, `:requires` super-abilities, and which types implement it — read it before writing an `impl` |
| `check-source`| `{source}`                  | `{diagnostics: [{line, col, message}]}` or `{error}` (it does not parse) | Advisory type-check a source **string** (not the whole project) — iterate on a snippet before writing it to a file |
| `macroexpand` | `{form, mode: "1"\|"all"}`  | `{expanded}`                           | Teaches the agent quasiquote/`when-let`/etc. |
| `run-tests`   | `{}`                        | `{total, passed, failed, failed-assertions, ms, results}` | Structured, not GNU-line parsing |
| `check`       | `{}`                        | `{diagnostics: [{file, line, col, message}]}` | Advisory type-check of the project, structured |
| `format`      | `{source}`                  | `{formatted}`                          | Idempotent reformatter |
| `processes`   | `{}`                        | `{processes: [{id, status, mailbox, memory, reductions, ...}]}` | After `spawn`, snapshot every live green process with its full `proc/info` stats — the observer's per-process view (mailbox backlog, reductions/work counter, heap, monitors) |
| `process-info`| `{id}`                      | `{id, status, mailbox, reductions, ...}` or `{error}` | Drill into one process by the numeric id from `processes` |
| `node`        | `{}`                        | `{node, workers, peak-threads, spawned, process-count, mem-bytes, mem-peak, peers}` | Runtime-wide stats — the observer's header; "is the runtime healthy/busy?" |
| `vitals`      | `{}`                        | `{gc, sched, vm, processes, metrics}`  | The unified snapshot behind one call (`telemetry/runtime-snapshot`); the point-in-time companion to `watch-runtime` |
| `watch-runtime`| `{ms?, filter?}`           | `{events: [{kind, pid, detail}], count, ms}` | Watch the kernel runtime-event **stream** for `ms` (default 500, capped 5000) — GC pauses (`:gc`), spawn/exit churn (`:spawn`/`:exit`), JIT deopts (`:deopt`) — a *trace*, not a snapshot. `filter` selects kinds (e.g. `{gc: true, exit: true}`). |
| `callers`     | `{name}`                    | `{references: [{file, line, col}]}`    | Cross-file find-references — the *use* sites of a global (complements `lookup`'s def site). `mod/name` is that module's own in every spelling, bare uses included; a bare name is every module's so called |
| `apropos`     | `{pattern}`                 | `{matches: [name]}`                    | Discover globals by name substring — answer "does X exist?" without guessing names |
| `all-globals` | `{}`                        | `{globals: [name]}`                    | The full name list of the live image (prelude + project) |
| `doc-search`  | `{query}`                   | `{results: [{name, doc}]}`             | Find a capability by *behaviour* — searches docstrings, not names |
| `bench`       | `{source, iterations?}`     | `{ms, iterations, per-iter-ms, value}` | Time an expression in the live image |
| `error`       | `{code}`                    | `{code, summary, causes, fix, example}` | Teach-the-error — a stable error code (`E0044`) → its Brood-idiomatic **fix**, not just the message (`std/tool/explain.blsp`) |
| `find-pattern`  | `{query}`                 | `{matches: [{intent, idiom, example, see}]}` | Intent → idiom — "how do I loop / mutate / build a string / spawn"? The Brood way, not a Clojure/Scheme reflex |

> **"Sandboxed" above means an ergonomic guardrail on `write`/`edit`, not a containment
> boundary for the server.** The path gate itself is real and was audited: `project-path`
> rejects `/`, `~` and `..` lexically *and* re-checks containment after `canonicalize` on
> both sides, and `canonicalize` resolves the longest existing prefix through the
> filesystem (so symlinks in it are followed) before applying any non-existent tail
> lexically — no traversal or symlink escape was found. But `eval` runs arbitrary Brood
> with the full builtin set (`file/spit`, `os/run-process`, `%os-cmd`) and `load` takes an
> unsandboxed path, and neither goes through `project-path`. So an agent driving this
> server can write anywhere the process can: **the `nest mcp` process is the trust
> boundary, not the project root.** Run it as a principal you would give that access to.

**`eval`/`load` run under a 30s watchdog (2026-05-30).** They evaluate arbitrary
code, so a runaway (an infinite loop) would otherwise wedge the single-threaded
server. Every handler runs in its own process; for `eval`/`load` the dispatcher waits
at most 30s for its answer, then kills it (`(exit pid :kill)`) and replies with an
`evaluation exceeded its time limit` error. The other tools run unbounded (`run-tests` self-bounds per test). Handler output
(`io/puts`, and terminal escapes from `term/draw`/`term/emit`) is captured off the
JSON-RPC stream via a **process-scoped, spawn-inherited** capture buffer, so even a
handler that spawns can't corrupt the channel.

**A raise says where it came from.** A handler that raises is answered with a
`-32603` whose `error.data` is the kernel's error map (`kind`, `code`, `message`,
`file`/`line`/`col`, `trace`); a value the handler *threw* (`(throw "bad input")`,
`(error …)`) is `{kind: "user", message, file, line, col, trace}`. A tool's own soft
`error` field (`eval`, `load`, `write`, …) carries the same position, a thrown value as
`{kind: :user, payload, file, line, col, trace}`. `catch` binds a thrown value verbatim, so
the dispatcher reads the position through `%try-described` (see `language.md`).

## Progress

A `tools/call` that
carries an MCP `_meta.progressToken` gets live `notifications/progress`
streamed on the stdout channel during the (synchronous) call: a Brood handler
calls `(mcp/progress progress total message)` — a no-op without a token, so
any handler can use it. The `check` tool reports per file
(`checked foo.blsp`, 3/12). Mechanism: the handler runs in its own process with
`mcp-server/*progress-sink*` bound; `mcp/progress` sends each report to the dispatcher,
which writes the notification while it waits for the handler's answer.
`project-check` calls it only when the `mcp` module is already loaded, so a plain
`nest check` never loads it.

## Resources

URI-addressed read-only blobs, served directly by the dispatcher (no eval):

- `brood://docs/brood-for-claude` — the AI pocket reference (already
  `%builtin-doc`-baked, commit `d650bcb`); the *primary* resource the agent
  fetches at session start.
- `brood://docs/error-codes` — stable error codes (`E0010`/`E0030`/etc.)
  and the structured `catch` shape (`{:kind :code :message :file :line
  :col :hint :trace}`). Agents branch on `:code` / `:kind` for programmatic
  handling; the dispatcher mirrors the same fields into
  JSON-RPC `error.data`. See [`archive/llm-native.md`](archive/llm-native.md) §4.
- `brood://docs/language` — language reference.
- `brood://docs/decisions` — ADRs.
- `brood://docs/types` — the type system contract.
- `brood://prelude` — the prelude source.

Notes about developing Brood itself (`docs/archive/incarnations.md`, the archived LLM-native plan
and demo findings) are not served: the server runs in a user's project, and an agent there
should read the language reference, not the repo's working notes (2026-11-08).

## Prompts

One prompt, `brood-task`, orients a fresh agent: the language traps, what each tool is for and
where to read more. Its text is [`prompts/brood-task.md`](prompts/brood-task.md), a plain
document another agent harness can use as a system prompt too.

## Session model & hot reload

- **One `Interp` per JSON-RPC connection**, alive for that connection.
  State accumulates: a `def` in one `eval` call mutates the shared RUNTIME
  region (ADR-013); the next call sees it. Green processes spawned by an
  `eval` keep running between calls; subsequent `eval`s can `send` /
  `receive` against them.
- **No cross-connection sharing.** Two agents on one project root each get a
  fresh `nest mcp` process and a fresh image — same constraint that drove the
  LSP's design (`!Sync` `Heap`). Revisiting is an additive change later.
- **The test registry resets per run.** `(describe …)` / `(test …)` *register*
  by accumulating into `test/*units*` (`std/tool/test.blsp`); in a long-lived image,
  `load`ing the same test file twice would register every unit twice and
  inflate the `run-tests` count. The project test runners call `reset-units`
  before (re)loading test files, so each `run-tests` reflects exactly the
  current files — no fall back to a fresh `nest test` for a trustworthy count.

## Captured stdout — `print` is safe in a handler

The transport is newline-delimited JSON over **stdout**, so a handler that
wrote straight to stdout would corrupt the JSON-RPC stream — the one
thing the skill used to have to warn against, because printing is the natural
debugging reflex. It no longer can: the dispatcher installs a process-scoped,
spawn-inherited capture buffer around every `tools/call`, so `io/puts` and `io/write`
divert into it instead of the channel. The captured text rides back as a **second** content
block in the reply, labelled `[captured stdout]`:

```json
{ "content": [
    { "type": "text", "text": "<the handler's return value as JSON>" },
    { "type": "text", "text": "[captured stdout]\n…whatever the handler printed…" }
]}
```

`content[0]` is always the return value (the stable shape an agent parses); the
stdout block appears only when something was printed. It is delivered uniformly for every
tool rather than threaded through each handler's return map. Capture is
process-scoped and **spawn-inherited** — it lives in the process `Ctx`
(`crates/lisp/src/builtins/io.rs`), so output from green processes the handler
`spawn`s on other workers is captured too, not just the synchronous handler's.
Output to `*err*` is untouched — it never shared the protocol channel.

## The `.mcp.json` scaffold

`nest new foo` writes `foo/.mcp.json`:

```json
{
  "mcpServers": {
    "brood": { "command": "nest", "args": ["mcp"] }
  }
}
```

So `cd foo && claude` auto-attaches the project's MCP server. Combined with
the `%builtin-doc`-baked `brood-for-claude.md`, a fresh project is ready for
agent-assisted development from the first commit — closing the loop with the
scaffolding work already done.

## Serving tools from another program: `mcp-server`

The protocol lives in `std/mcp-server.blsp` (ADR-711), a runtime module; `nest mcp` is one
server SPEC over it. A program serves its own tools by handing `mcp-server` a map:

```clojure
(mcp-server/start-http
  {:catalogue (fn () [{:name "buffers" :description "The open buffers."
                       :schema {:type "object"} :handler (fn (_args) (open-buffers))}])
   :info {:name "my-editor" :version "1.0"}})
;; => {:pid … :port 41733 :token "…" :url "http://127.0.0.1:41733/mcp"}
```

and pointing the agent at `:url` with an `X-Token` header. `serve-stdio` is the other
transport; `:methods` adds JSON-RPC methods (resources, prompts) beside the tools.

## Related

- [`lsp.md`](lsp.md) — the editor-side counterpart; same JSON-RPC-over-stdio
  shape, opposite addressing model.
- [`shared-code.md`](shared-code.md) — the hot-reload semantics that make a
  long-lived MCP session useful in the first place.
- [`tooling.md`](tooling.md) — the GNU-line contract that the structured
  `check` / `run-tests` outputs *supersede* for MCP clients (the GNU lines
  remain for humans and editors).
- [`brood-for-claude.md`](brood-for-claude.md) — the resource the MCP server's
  `brood://docs/brood-for-claude` URI serves; the primary thing an agent
  fetches at session start.
