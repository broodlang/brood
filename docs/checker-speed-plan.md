# Making `nest check` fast: the plan (2026-12-09)

Status: **approved by the owner 2026-12-09 — step 1, then step 2.** Output changes are accepted,
each changed line reviewed. **Step 1 is built (ADR-938, 2026-12-09)**: brood's check −32%, b3d's
−15%, bedit neutral (default parallel); step 2 is next. The measurements are on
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

### Step 1 — summaries of image functions, for the whole run

**Built (ADR-938).** As below, with what building it found. Signature inference walks the
image's call graph depth-first, deeper than any nesting cap, and a refused answer may not be
kept — so a component's callees' signatures are worked out first, bottom-up. `*load-path*` is
rebound once per file: a kept answer is stale only when what the checker reads of a global
changes. Emptying the file's tables lost loaded records (bedit warned); instead every lookup in
the file's view of the image is logged and replayed before reuse. And unbounded nesting cost
bedit 2–3%: the two-deep limit stays, as part of the question, which replaces the per-body budget
below. bedit gains nothing: its check is not image-function work.

Measured before building (b3d, whole run): specializations of **image** functions — the prelude
and loaded modules — are 93.4 k body walks and 6.15 M visits, **42% of all**; same-file functions'
are 4.7 k walks and 0.71 M (5%). Those 93.4 k walks ask only **10.1 k distinct** `(function,
argument types)` questions, over 861 functions: the memo is cleared per file and per round, so
the prelude's bodies are re-typed again and again. Kept for the whole run instead (a throwaway
experiment that ignored the determinism below): b3d **101.8 G → 67.8 G (−33%)**, brood's std and
tests **230.8 G → 188.9 G (−18%)**.

An image function does not change during a run, so its summary can be computed once and kept
for the run — and later baked into the stdlib image, as its signature already is (ADR-370). The
condition is that a summary is a function of `(function, argument types)` and the image
ALONE, never of the order questions were asked in: a file's verdict must not depend on which
files were checked before it on the same thread (`check/tests/order.rs`). Today the order leaks
in through refusals (the two-deep limit, a name in flight, the per-file fuel). So:

- An image body is typed with **no file facts** (ADR-937's `body_scope` still carries the file's;
  an image body cannot see a file's definitions at run time either).
- Inside it, a callee in the **same strongly connected component** of the image's call graph is
  read flat (its signature, never specialized); any other callee by its own summary. Each
  summary then rests only on summaries further down an acyclic graph: no refusal, no in-flight
  answer, no depth limit. Self-recursion keeps `specialize_recursive`'s fixpoint.
- The components are computed lazily (Tarjan over the loaded closures' bodies), per thread, and
  dropped when the image changes.
- The per-file fuel becomes a per-body budget, so running out depends on the body, not on what
  ran before it.
- The same rule for flat inference of a loaded function's signature (`infer_sig`), whose cycle
  refusal is the same order leak; its memo can then live for the run as well.

Same-file functions keep today's specialization and fixpoint; they are 5% of the work.

- Output: changes where a refusal or the depth limit made an answer flat, and where an image
  body saw a file's definitions. Every changed line on brood, b3d and bedit is reviewed.
- Size: a new image-graph module, `sigs/specialize.rs`, `infer_sig` in `sigs.rs`.

### Step 2 — the walk returns the type it checked

**Begun (ADR-940, 2026-12-09).** Measured first, charging each typing to the place that asked
for it. The largest costs after step 1 were answers nobody reads (a guard after a body's last
form, exhaustiveness and site-walk binding types under subtrees that cannot use them, two
double typings) and a return fixpoint re-typing bodies whose inputs had not moved. Those are
cut: b3d −17%, bedit −20% (ADR-940). A top-level question repeated in the same scope with no
fact written since is answered once (ADR-941): b3d −20%, bedit −22% in all. The profile is
flat now, and the site walk's binding types are nearly all read; what remains is the merge
below.

Merge the two passes: `check_into` returns the form's type, built from the types its children
returned, and the walk stops asking `expr_ty` about forms it is about to walk anyway. One scope
per binding form, built once, by one rule. This removes cause 1 (the plain-walk share and much of
the callback share, since a callback is then typed once per call site).

**Tried and measured: sharing answers without merging (2026-12-10).** ADR-941 answers a
question once while it is asked in the same `Ctx` object. The idea was to extend that below
the top, without merging the two passes: keep every costly answer asked in the resting state
(checked against a stamp of the file facts and the image epoch, nothing kept across a refusal
or the depth cap), then make the walk and the inferencer hand out the same child-scope objects
by keeping them by `(form, parent scope)`. Measured warm and sequential against ADR-941, with
identical output:

| `nest check` | ADR-941 | answers kept below the top |
|---|---|---|
| b3d | 48.9 G | 49.0 G |
| brood `--strict` | 145.3 G | 147.0 G |
| bedit | 732.8 G | 738.7 G |

The keys never match below the top: a scope's identity is fresh on every copy, and each side
builds its own copy of every `let`, `fn` and `do` scope. Sharing the `if` scopes alone cannot
fix that: on b3d, 175 k of the first 200 k `guards::branch_scopes` calls had a parent scope
asked about nowhere else, and only 6.5 % repeated a `(test, parent)` pair. Every scope
construction would have to be shared, which is the merge itself. Dropped; the remaining route
is the merge below.

**Where the time goes (2026-12-10, after ADR-941, warm and sequential).** Deriving callers'
parameter types is 48% of b3d's check, 32% of bedit's and 30% of brood's. The walk is 20%,
20% and 40%. Same-file return inference is 21% of b3d's. Loading was 39% of bedit's, nearly
all of it one module probe repeated per file, now fixed (ADR-942). The merge below can save at
most the walk's share, so deriving callers' parameter types comes first.

**Deriving callers' parameter types, the first cut (ADR-976, 2026-12-16).** Its cost is the walk that
finds the call sites (34% of b3d's check), not typing their arguments (2%). A form's walk is now kept
while the facts it read stand, across every pass that asks: b3d −13%, bedit −17%, brood −12%. Of the
walks left, most are a form's first, about 60% of the time, and the rest follow a return that moved.

**The merge.** The walk computes each form's type from the types its children returned and
hands it upward; each binding form gets one scope, built by one rule (the walk's
`let_bind_scope`); a callback is typed once per call site. `expr_ty` stays as the entry point
for callers outside the walk (signature inference, the LSP).

- Reaches: most of the remaining visits; the per-node count should fall from ~10 toward the
  number of genuinely different contexts a form is typed in.
- Output: changes where the inferencer used its cheap `let` rule: those types get the walk's
  precision.
- Size: large. `walk/` and `infer.rs` (over 3 000 lines) are both restructured; `expr_ty`
  stays as the entry point for callers outside the walk (signature inference, the LSP).

**How it is being built (2026-12-16, the owner: for the design, its cost aside).** Not `check_into`
returning types beside an `expr_ty` kept for everyone else, which would leave two implementations, but
one typing that reports findings when it is given somewhere to put them. One form at a time, the
output of brood, b3d and bedit compared after each:

1. `let` and `letrec`: **built (ADR-984)**. One rule for seven passes; +9 % on b3d, +2 % on bedit and brood.
2. `if`, `do` and the branching forms: **built (ADR-985)**. One list of results for both typings; about
   1 % cheaper than after the first.
3. Function bodies: **built (ADR-986)**, with their early returns. What a call hands its
   callback: **built (ADR-988)**. Not begun: the walk still types an operand or a callback's body,
   descends, and types it again.
   **Found instead (ADR-994, 2026-12-17):** a scope is named by how it was built, so the second
   typing is a lookup: b3d −4 %, bedit −9 %, brood −6 %.
4. The old inferencer and the memos that exist because forms are typed again and again go.

**What the merge can still save (measured 2026-12-16, after ADR-976).** Every type asked for by the
walk was charged to it, and each form counted the first time it was typed under one top-level form
and again every time after. Sequential, no check cache, share of the whole run:

| | the walk | of it, asking types | forms typed before | most a merge saves |
|---|---|---|---|---|
| b3d | 21 % | 11.3 % | 73 % | 8 % |
| bedit | 35 % | 18.7 % | 66 % | 12 % |
| brood `--strict` | 32–36 % | 12.5–13.7 % | 65 % | 8–9 % |

The last column assumes a repeated typing costs an average one and would become free. It would not:
a callback typed under other arguments is a different question, and the one scope rule the merge
needs is the walk's, the dearer of the two. The typing done outside the walk (callers' parameters,
same-file returns, signatures) is 24 to 44 % and the merge does not reach it.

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
