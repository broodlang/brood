# Making `nest check` fast: the plan (2026-12-09)

Status: **approved by the owner 2026-12-09 — step 1, then step 2.** Output changes are accepted,
each changed line reviewed. Nothing here is built yet. The measurements are on
b3d (84 files), `BROOD_CHECK_SEQUENTIAL=1 BROOD_NO_CHECK_CACHE=1`, instructions, second runs.
Today's check: **101.8 G**, 14.8 M `infer::expr_ty` visits over ~474 k distinct source forms.

## Where the work goes

A compound form is typed about 10 times on average (4.85 M visits of compound forms over the
474 k distinct ones; 14.8 M visits counting atoms). By the context it is typed in (an earlier
attribution over b3d's 245 k source nodes, visits per node in parentheses):

| context | share of visits |
|---|---|
| specialized bodies, a named function re-typed under one call's arguments | 36.5% (21×) |
| callback bodies typed for their caller (`lambda_ret`) | 29.8% (17×) |
| the plain walk | 17.2% (9.9×) |
| signature inference | 8.4% |
| caller-derived parameters | 8.1% |

Three causes, all structural:

1. **The walk and the inferencer are separate passes.** `walk::check_into` descends the tree
   and, at each call, asks `expr_ty` for its operands' types; `expr_ty` types each operand's
   whole subtree; then the walk descends into that operand and asks again. A form at depth
   *d* is typed about *d* times. Their scopes are built by DIFFERENT rules on purpose: the
   walk's `let` (`walk::let_bind_scope`) records guard aliases and let-bound lambda
   signatures, and the inferencer's `let` (`infer.rs`, the `kw::LET` arm) keeps only the cheap
   subset, because the full rule re-infers per binding and the inferencer runs inside every
   expression the walk asks about (the match compiler's file: 0.9 s → past two minutes). So
   no scope object is shared between them, and nothing keyed by scope identity can be reused.
2. **Every re-entry builds fresh scopes.** A callback body is typed under `ctx.clone()` plus
   its parameters, at each ask; a specialized body under a new scope per call.
3. **Answers resting on a refusal are re-derived.** A specialization refused because two are
   already in flight, or because its name is being inferred, gives a flat answer that must not
   be reused once that state changes. 62% of the specialization memo's entries were such.

## What has been tried (all 2026-12-09)

| experiment | result |
|---|---|
| key `expr_ty`'s memo by the scope's CONTENT | +10.7% — 3.8 M distinct scopes for 474 k forms; unsound as written (outlived its forms) |
| keep the specialization memo across the fixpoint's rounds | −0.3% — the re-walks are mostly refusal-shaped answers |
| keep the per-identity memo `(form, scope object)` for the whole file pass | **−4.1%** (97.6 G), visits −8%; hits barely move (826 k → 810 k) |
| type a specialized body in its own scope (ADR-937, landed) | +1.4%, the precondition for the summaries below |

The third says how rarely the same scope object is asked about the same form: the work is not
repeated questions, it is the same question asked under a scope rebuilt from scratch.

## The proposal, in order

### Step 1 — per-function summaries, bottom-up

ADR-937 made a specialized body's answer a function of `(name, argument types)`. Compute those
answers as **summaries**, once per file pass, in callee-before-caller order over the file's call
graph, a strongly connected component as one fixpoint (`specialize_recursive` already does this
for a single function). A summary never meets a callee in flight, so there are no refusal-shaped
answers, and the two-deep specialization limit (`MAX_SPECIALIZE_DEPTH`) and its fuel can go.
Loaded (image) functions keep their memo as today.

- Reaches: the 36.5% share, and the fixpoint's per-round re-walks.
- Output: changes. Answers that were flat because of a refusal become precise, and the
  checker's answer no longer depends on the order it asked in. More precise types can find new
  true mismatches as well as remove false ones, so every changed line is reviewed.
- Size: `sigs/specialize.rs` and `same_file_inference.rs`; a few sessions.

### Step 2 — the walk returns the type it checked

Merge the two passes: `check_into` returns the form's type, built from the types its children
returned, and the walk stops asking `expr_ty` about forms it is about to walk anyway. One scope
per binding form, built once, by one rule. This removes cause 1 (the plain-walk share and much of
the callback share, since a callback is then typed once per call site).

- Reaches: most of the remaining visits; the per-node count should fall from ~10 toward the
  number of genuinely different contexts a form is typed in.
- Output: changes where the inferencer used its cheap `let` rule: those types get the walk's
  precision.
- Size: large. `walk/` and `infer.rs` (over 3 000 lines) are both restructured; `expr_ty`
  stays as the entry point for callers outside the walk (signature inference, the LSP).

### Not proposed

- **A smarter memo key** (step 2's problem is not solvable by keying: the scopes really differ).
- **Keeping the per-identity memo for the file pass** on its own: −4.1% for a memo whose
  lifetime must then be tied to the forms (a module load mid-pass can collect and reuse a
  `PairId`). Step 2 removes the need for it.

## How each step is judged

- `nest check` output on brood, b3d and bedit, plain and `--strict`, diffed against the
  previous build; each changed line explained.
- The checker's test suite, the soundness oracle (`soundness_oracle.rs`), and `make
  test-contracts` for the `sig` side.
- Instruction counts on b3d and brood, sequential and parallel.

## Decision

The owner, 2026-12-09: start step 1, accepting reviewed output changes; step 2 too, as the
lasting fix.
