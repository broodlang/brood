# Type annotations — `(sig …)` and the road to sound gradual typing

**Status:** slices 1–10 shipped — slice 1 (`(sig …)`, checker-facing), slice 2
(`(sig … :enforced)`, runtime enforcement), slice 3 (`BROOD_CONTRACTS=1`), slice 4
(element-level `(list E)`/`(vector E)` checks), slice 5 (`&` rest params),
slice 6 (`(and A B …)` intersections — runtime + checker), slice 7
(`(map K V)` key/value contracts — runtime), slice 8 (`?A` type variables —
grammar + runtime passthrough), slice 9 (`(map K V)` full checker refinement
— `Ty::map_of`, `get`/`keys`/`vals`/`assoc` result rules), slice 10
(`?A` `SigTerm`/`SigWithVars` unification — per-call return-type resolution),
and the **gradual checks** — slice 11 (`(def x …)` vs a non-arrow `(sig x T)`
value type, `GradualTy`'s first consumer), slice 12 (return-type checking +
declared globals in value position), slice 13 (precise sig-param returns — the
first non-disjoint "merely wider" catch). See [the gradual checks](#the-gradual-checks-slices-1113)
and [ADR-110](decisions.md). Since then: every declaration is a runtime contract under `nest
run`/`nest test` (ADR-381), and typed parameters are the inline spelling (ADR-420).

This is Brood's answer to "can we be *more sound* given our parameters?"
(advisory, never-gate, zero-false-positive, hot-reload, policy-in-Brood). The
mechanism is the **strong arrow** of semantic subtyping (Castagna, Duboc, Valim),
done Brood's way: a function that **checks its arguments at run time** can be *trusted* by the static checker.
We get soundness by leaning on a runtime check — not by inserting casts and not
by gating compilation. See [`research/set-theoretic-types-in-brood.md`](research/set-theoretic-types-in-brood.md)
and [`types.md`](types.md).

## Surface

A top-level declaration form:

```clojure
(sig area  (number -> number))
(sig clamp (number number number -> number))
(sig const (any -> any))
```

`sig` (not `::` — a leading `:` lexes as a keyword in Brood, so `(:: …)` is a
keyword-headed list, unusable as a form head). The arrow marker `->` reads as an
ordinary symbol, so `(number -> number)` is a plain list the parser splits on
`->`.

**Placement is free** (ADR-381). A `(sig …)` may stand above the definition it
describes — where std writes it, since a signature reads as documentation — or below
it; `:enforced` too. A declaration is only ever a declaration; whether it is *enforced* is
decided when the name's **binding** comes to exist, whichever side the form is on. (Until
2026-09-21, `BROOD_CONTRACTS=1` turned every `sig` into a rebinding and a forward one
took the module's whole load with it — KI-81, KI-113, and a tree-wide placement gate that
existed only to police that. The gate is gone; the rule it enforced has no failure left.)

**Typed parameters** (ADR-420) are the inline spelling: `(defn area (w:number h:number ->
number) …)` registers `(sig area (number number -> number))`. A position left untyped is
`_` — an unconstrained parameter, or (with no `-> TYPE`) a result the checker goes on
inferring: `(defn pair (x:int y) …)` declares `(int _ -> _)`, and `pair`'s callers read the
inferred return exactly as before the parameter was typed. The types are taken out of the
parameter list in the compile pass (`eval/macros/typed.rs`), so every engine binds the plain
names; the readers of raw source (scope analysis, the std signature index, the checker's
raw-form passes) split `name:type` with the same rule (`syntax/typed.rs`).

### Type-expression grammar (slice 1)

```
type   ::= base | literal | typevar | arrow | seq | map-kv | union | inter
base   ::= any | never | int | float | number | string | symbol
         | keyword | bool | nil | pair | vector | list | map | set | fn
         | seqable | countable | numeric | ordered | bytes | decimal | ratio
         | failure | record | rope | pid | ref | socket | subprocess | table
         | _                                   ; an open position (ADR-420)
literal ::= <keyword> | <int> | <bool> | <string> ; a literal value, e.g. :maximized
typevar ::= ? <name>                           ; e.g. ?A, ?el — static only
arrow  ::= ( type* -> type )                   ; fixed arity
         | ( type* -> (is type) )              ; a type GUARD: truthy ⇒ arg 1 is `type`, falsy ⇒
                                               ; it is not (ADR-301) — checked against the body,
                                               ; and inferred for an undeclared predicate (ADR-725)
         | ( type* & type -> type )            ; fixed leading params + variadic rest
         | ( type* &optional type* -> type )   ; fixed params + optional (ADR-127)
         | ( type* &optional type* & type -> type ) ; + a trailing rest too
seq    ::= (list type) | (vector type) | (set type) ; element type checked at runtime;
                                               ; `(list E)` is `nil | list<E>` — may be empty
         | (list type type+)                   ; a fixed-arity positional list (ADR-348)
         | (tuple type*)                       ; a fixed-arity positional vector (ADR-128)
         | (seqable type)                      ; a SEQUENCE of E, whichever shape carries it:
                                               ; `nil | list<E> | vector<E> | set<E>` (ADR-365).
                                               ; NOT `map`/`bytes` — see below
map-kv ::= (map key-type val-type)             ; key/val checked at runtime
range  ::= (int lo hi)                         ; an int within [lo, hi]; `_` is an open end (ADR-350)
         | (len type lo hi)                    ; a countable of length within [lo, hi]
sig    ::= (sig name type prop*) | (sig name prop+) ; prop ::= :pure | :total | :enforced (ADR-351, ADR-1021)
union  ::= (or type type+)
inter  ::= (and type+)                         ; intersection; (and) = any
compl  ::= (not type)                          ; complement — every value that is NOT a type
record ::= (record [&open] key-type-pair…)     ; a keyed shape; CLOSED unless `&open`
rec    ::= (rec name type)                     ; recursive: `name` in `type` is the whole (ADR-349)
```

A bare name also resolves to an ability (ADR-181/186), a `defrecord` name, or a `type-alias`
alias (ADR-327) — in the module that wrote the `sig` first (its own `type-alias` or `defrecord`),
then the one `(:use …)`d module declaring it, then globally (ADR-633). A base name is never
rebound. `record` alone is any nominal record value (ADR-542), which is not a `map`.

**The complement `(not T)` (ADR-263).** Every value that is *not* a `T`. The
lattice has computed complements since ADR-023 — the else-branch of a `(string?
x)` guard is one — but there was no way to write one, so "anything but nil", the
most-wanted annotation in a nil-carrying language, could not be said:

```lisp
(sig head-of ((and any (not nil)) -> any))
```

Exact, a refined type included: `(not (tuple int))` subtracts that shape (ADR-288).
Exactly one argument: `(not A B)` is reported as malformed
rather than guessed. The runtime `type-matches?` implements the same clause, so a
`:enforced` contract agrees with the checker.

**Keyword-literal (singleton) types (ADR-105).** A *bare* keyword in type position
is a literal type — the value must be exactly that keyword. Enumerate a closed set
with `(or …)`: `(or :maximized :fullboth :fullscreen nil)`. Write keywords bare, not
`'`-quoted — they're self-evaluating and unambiguous in type position, and bare is
what the runtime `(sig … :enforced)` contract matches by equality. A keyword outside the set
is flagged by the checker/LSP and throws under a runtime contract; the diagnostic
names the exact value (`got :bogus`).

**Int/bool/string-literal (singleton) types (ADR-117/120).** The same
machinery, three more kinds — `(or 200 404 500)`, `(or true false)`,
`(or "GET" "POST")` — same runtime-contract behavior as the keyword case, and
any combination composes freely on one declared type (`(or :ok 5)`). `false`
**is** a legitimate literal type now — the earlier "`false` is not a literal
type, use `nil`" guidance was scoped to the keyword-only era (avoiding
`false`/`nil` confusion in an *enumerated keyword* set specifically), not a
technical restriction; now that bool-literal types are their own real kind,
`(sig f (false -> any))` means exactly what it looks like. Call-site literal-argument precision **shipped as Gap B0** (2026-07-10): a
literal int/bool/string *argument* is now recognized as a singleton via
`Ty::of_value`/`expr_ty`, the way a literal keyword argument always was (an
early int attempt was reverted; B0 landed it cleanly). See
[type-int-literals.md](type-int-literals.md)/[type-bool-string-literals.md](type-bool-string-literals.md)
for the history.

**Match exhaustiveness and redundancy (ADR-118/120/121/122).** A `match` over a
scrutinee whose declared type is a pure enumerable literal type (any mix of
the kinds above, plus `nil`) is flagged when its clauses don't cover every
member (unless a catch-all is present); a clause whose literal duplicates one
already tried is flagged as unreachable, whether or not it came from `match`.
See [type-match-exhaustiveness.md](type-match-exhaustiveness.md) and
[type-match-redundancy.md](type-match-redundancy.md).

**Dead-clause lint (ADR-131).** A guard (`cond` predicate or `match` literal
pattern) that narrows a *typed* binding to the empty type flags the branch as
dead code — `is X, which can never be Y`. It fires for two kinds of binding: a
**sig-typed parameter** (`(sig f (int -> …))` + `(cond (string? n) …)`), and a
**precise surface `let`-local** (`(let (port 8080) (cond (string? port) …))`).
Eligibility is deliberately narrow — a `let`-local qualifies only when its RHS is
**precise** (a literal / integer-closed expression, so `gradual_of.dynamic ==
false`; a call-result or redefinable-global binding is `dynamic` and excluded,
keeping the verdict reload-safe) and its name is **surface** (not a gensym macro
temp). That binding-level gate is the whole of the surface-vs-generated scoping:
a macro tests its own gensym temps, never the user's named local, so no guard-site
position check is needed. Sound because a local is immutable within its scope, so
an over-approximated-but-precise type narrowed to `never` genuinely proves the
branch dead. A negative test that *deliberately* writes a dead clause opts out
with `(check-allow :unreachable-clause …)`.

A dead clause is reported **once** (2026-10-02), as `unreachable clause: <the symbol
the test named> is T, which can never be U`, and only `:unreachable-clause` silences
it — including when the dead test is a type predicate (`(cond (string? port) …)`).
A never-true type predicate *outside* a dead clause (`(refute (keyword? 'k))`) is a
`:type-mismatch` finding. `:type-mismatch` also covers a `=` that can never be true (`(= n "1")` on an int), and a non-exhaustive literal
`match`, an ability or operator call with no impl for its
arguments, and a call with the wrong number of arguments (a named callee or an
immediately-applied `fn`) — none of which had a category before, so none could be
silenced. That mattered once `try` bodies were checked (KI-67): a test that provokes
an arity error inside a `try` on purpose now says so with `check-allow`.

**`:unbound` (ADR-145).** `(check-allow :unbound …)` suppresses the
unbound-symbol lints over the wrapped forms — for globals defined at
*runtime* that the source checker cannot see: an `eval`-driven `def`, the
wasm `use-native` binding (which defines a Brood fn per component export at
load time). The one lint whose ground truth is the live image rather than
the source; everywhere else, prefer fixing the reference.

**`:cross-module-def`.** A module that, while it loads, re-binds a global another module
already defined — `(def theme/rows (conj theme/rows row))`, usually written inside the
owner's macro and expanded in the user's module — is a read-modify-write with no lock. Under
the parallel cold load (ADR-426) two modules doing it at once each read the old value and one
write is lost; the write is also missing from the startup image, which carries what loading
creates (ADR-218). bedit's theme registered every feature's faces this way, and an image built
in the pool dropped whole modules' worth of them. Use `std/registry` (`registry/put`: one
locked write, carried by the image). Read on the EXPANDED forms (the write is the owner's own
in the macro's template), at load time only (not inside a `fn`), and only for a global that is
already bound: a fresh name with a slash in it (the linmap rewrite's `fn/linmap-loop__N`) is a
new definition. Where the module is the only writer — `describe` collecting its tests while the
runner loads files one at a time — wrap the writes in `(check-allow :cross-module-def …)`.

**`:discarded-catch`.** `(check-allow :discarded-catch …)` suppresses the
discarded-catch lint: a `(try … (catch e nil))` whose handler **says nothing** —
`nil`, `false`, or an empty `(do)` — cannot have read the error it caught, so an
**unbound symbol** after a rename, or a real fault, is swallowed unseen and the result
is indistinguishable from "there was no value". A *sentinel* is not flagged: `(catch e
:raised)`, `(catch _ true)`, a string or a number is the author encoding "it threw" as
a value, which is the idiomatic did-it-throw assertion and carries intent. A downstream project ran for hours with
ten unbound references because each sat in exactly that shape around a GUI call. The
binding's spelling is not an opt-out — `(catch _ nil)` is the pattern — while a body
with any call in it (`(catch _ (fallback))`, `(catch e (log/warn (error-message e)))`)
is a deliberate fallback that works and stays silent. The lint reads the
**un-expanded** forms, so only an author-written `catch` is seen — never the one
`assert-error` or `error-of` builds. Prefer inspecting `e` or narrowing what you catch;
where the constant genuinely *is* the answer (probing whether an optional feature
exists, a "did it throw?" test), wrap it with a one-line comment saying so.

**`&optional` params (ADR-127).** `(sig f (int &optional string -> int))`
declares `f`'s second argument as optional, mirroring a closure's own
`(a &optional b)` shape; combine with a trailing `& rest` for all three
kinds together (`(int &optional string & number -> int)`), matching a
closure's full `(req &optional opt & rest)` param list. Both the call-site
argument-type check and arity checking treat the declared range correctly
(omitting an optional arg is fine; supplying it is type-checked; one
argument beyond required+optional is still an arity error). Inside the
body, an optional param is seeded as `T | nil` rather than the exact `T` a
required param gets — it may genuinely be absent — so a defensive
`(nil? b)` check is never mistaken for dead code, while using it
unconditionally as if it can't be `nil` is still caught. `&optional` before
`&` in a sig is required (mirroring reader order); the reverse order is
dropped by the parser rather than misparsed.

Base names map to the same lattice points the predicates imply (`number` =
`int∪float∪decimal∪ratio`, `list` = `nil∪pair`, `fn` = `fn∪native`, `seqable` =
`nil∪pair∪vector∪set∪map∪record∪bytes` — every collection the sequence combinators walk, `string`
excluded — for a polymorphic-sequence parameter without falling back to `any`, `countable`
= `seqable∪string∪rope∪table` — what `count`/`get`/`empty?` accept; `numeric` / `ordered` =
`number` plus every record with a `num/*` / `compare-to` method, the domains of `+` and `<`
as the registry stands — ADR-299, …).

**A sequence of something — `(seqable T)` (ADR-365).** Bare `seqable` says the argument is
a collection and nothing about what it holds, so a body that reads its elements cannot be
checked at all (`(reduce xs math/min)` — of what?). `(seqable T)` is the element-typed form,
and it is exactly the union authors were writing by hand:

```lisp
(sig min ((seqable number) -> number))      ; = (or nil (list number) (vector number) (set number))
(defn min (xs) … (reduce xs math/min))      ; …and now the body VERIFIES
```

**`map`, `record` and `bytes` are in bare `seqable` and not in `(seqable T)`.** Their element
types come from the kind, not from a refinement — a map walks as `[key value]` entries, a
`bytes` as octets — so none is a collection of an arbitrary `T`; write `(map K V)` or `bytes`
for those. `(seqable T)` is therefore a *subtype* of `seqable`, the way `(map K V)` is of `map`:
refining drops the members that do not match.

**Naming a type — `(type-alias name T)` (ADR-327).** A structural alias: `name` in any
`sig` IS `T` exactly as written — a record shape, a union, a tuple, another alias.

```lisp
(type-alias pane (record &open :path list :payload map :selected bool
                      :rect (tuple int int int int)))
(sig pane-at (layout (tuple int int) -> (or nil pane)))
(sig pane-rows (pane -> int))                ; every consumer names the shape once
```

What a `defrecord` gives a *nominal* value, this gives a shape that stays a plain map:
the toolkit's panes, dividers and layouts are documented-in-prose maps, and every
function over them either spelt the shape or left the parameter `any`. Module-scoped
like a `sig` — declared in `m`, it is `m/name` everywhere. A bare type name in a `sig` or
an alias body means what it means in the module that WROTE it (ADR-633): that module's own
`type-alias` or `defrecord` of the name, then the one `(:use …)`d module declaring it (or
`short/name` via `(:alias mod :as short)`), then the one loaded module that declares it (two
candidates at any step decline, and the sig reports an unknown type, as a record name does).
The checker and the runtime contract resolve alike: the contract checks a value wherever the
call happens, so the declaration is stored with those names qualified (`web/conn/conn`) —
scoped again when a name it uses is declared later in its module, or when the module
finishes loading — and `%declared-sig` / `reflect/declared-signature` show it as written. A declaration only: `name` is not bound at
runtime, so a stray reference to it is unbound rather than a type-turned-value; `nest
doc` lists a module's aliases under **Types**, and `(reflect/type-aliases 'm)` answers
them as data. A self-referential alias is a recursive type, exact at every depth (ADR-369),
and a contract enforces an alias like the type it names (KI-165).

`(type-alias (tree ?A) T)` has parameters, and `(tree int)` is `T` with `int` for `?A` (ADR-1023).
It is stored as `(%forall (?A) T)`. The checker reads the body with each parameter bound to a type,
and `(tree int)` met inside `(tree int)` is the recursive reference; the contract substitutes the
type-form, a level of the value at a time.

Under the hood it is a declared-sig entry wrapped `(%type T)`, which is why it survives
an image, is read through the checker's dep-tracked path, and costs no new store;
`parse_type` declines the marker, so nothing reads an alias as a signature.

### A declaration that cannot be read is reported, not dropped (ADR-259)

A `sig` is read *first* — ahead of the primitive table, the curated table and
inference — so a declaration the parser cannot read used to be worse than none:
the annotated position silently widened to `any`. Four shapes are now reported:

```lisp
(sig q1 (strng -> int))          ; unknown type `strng`
(sig q2 ((tupel int) -> int))    ; unknown type constructor `tupel`
(sig q3 (int -> int))            ; …beside (defn q3 (a b) …): arities disagree
(sig q4 (int -> int))            ; nothing named `q4` is defined here
```

The third used to *suppress* a correct check: within a file the declared sig was
the only arity source, so a wrong one made a wrong call type-check clean and die
at run time. The **definition** now owns the arity, and only a provably-disjoint
declaration is reported (a multi-arm `defn` annotated with one arm's arrow
overlaps, and stays silent).

One deliberate silence: an unknown **capitalised** name is assumed to be an
ability used as a type (ADR-181/186), whose module a single-file check may not
have loaded.

A `(sig name (… -> …))` whose type-expr is an **arrow** declares a function
signature. Non-arrow `(sig x int)` (a value's type) declares a **value type**:
it's consumed by the **gradual-assignment check** (`GradualTy`'s first consumer),
which verifies a `(def x <expr>)` assigns a value *consistent* with the declared
type — flagging `(def x "s")` against `(sig x int)`, and `(def x g)` when `g`'s
own declared type is disjoint from `x`'s, while deferring on a dynamic value
(an over-approximated call, an unknown global) so hot reload is never fought.

## How the checker uses it (slice 1 — shipped)

- `check_file` scans the **un-expanded** top-level forms for `(sig name …)`
  (`sig` lowers to a `%register-sig` call, which the checker does not read from the
  expanded tree), parses each to a `Sig`, and stores `name → Sig` on the
  `Ctx` (`Ctx.declared`).
- A declared sig is consulted **first** — ahead of primitive / curated / inferred
  sigs — in the call-check path (`walk`) and in `expr_ty` (for the result type).
  So `(foo "x")` is flagged against the declared params, and
  `(string/upper (foo 3))` against the declared result.
- Arity falls back to the declared param count when the callee isn't otherwise
  resolvable (a file-local `defn` the read-only checker can't inspect).

This closed the **biggest expressiveness gap** of its day: a multi-clause / branchy
function, which `infer_sig` could not touch then, participates in checking the moment
the author writes one line of `sig`. (Inference has since reached those shapes too —
ADR-261 and the per-arm overloads.)

**Slice 1 is not *sound* on its own — and says so.** Nothing forces `foo` to actually
obey `(int -> int)`: the checker checks the body it can type against the declaration
(the return, each arm of an overload since 2026-09-17), and *trusts* the declaration
where it cannot (a body whose result is a kernel message, a table read, a dispatch
through a closure). That trust is visible: under `--strict` such a declaration is
reported as `declared return type T is trusted, not verified — the body's result is
unknown to the checker`, and the author acknowledges it with `(check-allow :trusted …)`.
Enforcing it at run time is the job of slice 2.

## Slice 2 — runtime enforcement via `:enforced` (shipped)

`(sig name (P… -> R) :enforced)`, or `:enforced` after a function's typed parameters, declares the signature *and* installs a **runtime
contract**: it rebinds `name` to a same-arity wrapper that checks each argument
against `P…` and the result against `R`, **throwing** on a mismatch. That makes
`name` a *strong arrow* — applied off-domain it returns a value in `R`, fails a
runtime check, or diverges; it can never silently return an off-type value. The
checker reads `(sig … :enforced)` exactly like `(sig …)`, so the static trust is now
**sound** — the reported type holds unless the program throws (the paper's
(i)/(ii)/(iii) guarantee).

**Enforcement is binding-time policy (ADR-381).** The kernel offers a binding to ONE
Brood function, `%contract-wrap` (`std/prelude/contracts.blsp`), at the three moments a
name with a declared arrow comes to hold a closure — a `def` (either engine, `load`, the
REPL), a `%register-sig` landing on a bound name, and the sweep after a module's bindings
arrive (from source or from the stdlib image; the prelude's own root names at runtime
boot under `BROOD_CONTRACTS=all`) — and binds what it returns: the closure itself when
nothing is to be enforced, or a checking shim. `type-matches?` (end of `core.blsp`)
decides membership over `type-of`/predicates; `%contract-check-args`/`-rest`/`-ret` do
the checks and raise the blamed error. The kernel's part is three primitives
(`builtins/contracts.rs`) and the carry of what a `def` records beside a binding — the
closure's name and docstring, `defn-` privacy, `meta` — so a contracted name introspects
like the plain one. A shim is recognised by construction (its captured frame binds the
original as `%contract-orig`), so a second offer never stacks one on another, and a hot
reload — a `def` — re-wraps the new definition instead of dropping the contract.
Fixed arities up to eight keep the function's arity; `reflect/arglist` reads the shim's
parameters (`a b …`).

**Blame.** A mismatch raises a structured error naming the party at fault
(ROADMAP item 10): an argument that fails its type is the CALLER's — `{:kind :contract
:blame :caller :function 'name :argument 2 :expected int :got "two" :message …}` — and a
result that fails is the CALLEE's (`:blame :callee`, `:argument nil`). `error-message`
reads `:message`; `(get e :blame)` reads the verdict. A caught one also carries what a
built-in error does — `:code "E0080"`, `:file`/`:line`/`:col` and `:trace` — because the
kernel raises it (`%contract-raise`); a `:contract`-kind map a program throws itself comes
back exactly as thrown. A callback argument is checked for callability only, so no blame
swaps sides through a higher-order argument.

**`&optional` is the one shape that cannot preserve arity.** A wrapper has no way to
tell "not supplied" from "supplied `nil`", so passing an explicit `nil` through would
silently override the callee's own default. That shim is therefore *variadic* — it
`apply`s only the arguments it actually received — and `arity-of` reads `2+` where the
function reads `2-3`, which the reload check notes on stderr. Read as fixed parameters
instead, the `&optional` marker counts as a parameter: that is how
`(sig pad-left (string int &optional string -> string))` once armed a **4-arity** shim
over a 2-3-arity function and made every `(string/pad-left s 10)` an arity error.

**A contract guards the module boundary (ADR-383).** A module's calls to its OWN
contracted functions are not checked — direct, through a thin wrapper, from a nested
`fn` or a named loop, or with the function handed over as a value. The checker holds
those calls to the declaration statically; the check is owed to callers *outside* the
module, which is where the shim meets them (Racket's `contract-out` shape). Beside the
shim the kernel binds the original under a private alias (`string/%orig%char-at`), and
the module's own code reads that: compiled code resolves it at compile time from the
closure's authoring module (`Closure::module`, inherited by every closure an arm builds),
the pass-through redirect and the tree-walker by value at the call. The alias follows
every `def` of the public name, so a reload lands on the module's own calls too, and it
resolves to the public name on a miss, so it can only ever check more. `:enforced` has no
boundary: the module's own calls to a forced name are checked, which is how a module
tests its own contracts. A root name (a script's, the prelude's under `all`) has no
module and no boundary. Measured on `string/format`, whose `char-at` is per character:
armed ×5.9 → ×1.5. `BROOD_NO_CONTRACT_BOUNDARY=1` pins every call to the shim.

Design decisions, as built:
- **Where the check lives** — the wrapper rebinds the **global**, so every call from
  outside the module is checked, including indirect / `apply`; the module's own calls
  read the uncontracted alias (above).
- **Dev mode enforces, a release does not** — `(sig … :enforced)` always enforces; plain
  `(sig …)` is enforced when `BROOD_CONTRACTS=1` is set, which **`nest run` and
  `nest test` set by default** (ADR-381); `BROOD_CONTRACTS=0` opts a run out, and a
  released bundle (the `brood` runtime) never arms. `BROOD_CONTRACTS=all` also enforces
  the prelude's own declarations, which plain `1` leaves alone: they are the
  language's hottest names, each a thin wrapper over a native that already raises the
  precise error, and a shim on `nth` makes a 0.4 µs call a 4.5 µs one.
- **Unknown types accept** — a type-expr `type-matches?` can't interpret (an
  unknown base name, an arrow param) accepts any value, so a contract never
  throws on a type it doesn't understand (no spurious runtime failure). Every base name
  of the grammar IS interpreted, including `set`, `bytes`, `seqable`, `countable`,
  `nil`, `never`, `table`, `pid`, `ref`, `rope`, `failure` (added 2026-09-21 — they used
  to fall to the alias lookup and accept).
- **Hot reload** — re-`def`ing `name` re-wraps the new definition: the contract is a
  property of the binding, and a `def` is where a binding comes to exist.
- **Cost** (release, 2026-09-21, prelude exempt): a contracted call pays ~3.5 µs over
  the plain one — `string/starts-with?` 0.9 → 4.3 µs, a `(string int -> string)` user
  function 3.4 → 6.9 µs. Per-character helpers with a sig (`string/char-at` under
  `string/format`) make their callers ×6; a recursive descent over a collection with a
  `(list T)` sig re-walks the collection at every level. Whole test files: `json_test`
  ×1.5, `resolver_test` ×3.5, `format_test` ×35 (0.2 → 8 s). Before the prelude was
  moved out from under its own macros the same shim cost ~600 µs (`type-matches?` was
  tree-walked; see contracts.blsp's header). The principled next step, not taken: a
  contract as a MODULE BOUNDARY, with a module's calls to its own functions unchecked.
  (Since taken, ADR-383.) **2026-10-27, ADR-480:** a check costs what CHANGED. Verdicts
  about compound values are remembered by the identity of type and value (values are
  immutable, so an unchanged sub-value is the same object next time), and the kernel
  vouches for an argument list or a result in one call when every part is decided by its
  type's tag, a decidable form (`?A`, an arrow, an `or`), or a remembered verdict — the
  Brood walk runs only over what changed. `string/char-at` armed: 2.05 → 0.65 µs a call
  (0.24 unarmed); a re-check of an unchanged record: 40 → 0.4 µs; bedit's typed character
  7.7 → 1.8 ms (1.3 unarmed). `(%type-verdict-counts)` reports the memo's hits.

Verified by `tests/contract_test.blsp`: a correct call passes; a bad argument,
a bad *result* (a fn that lies about its return type), and a union-type
non-member all throw; the error blames the right party; an `:enforced` sig above its definition
and a redefinition are both enforced. `crates/nest/tests/contracts_default.rs` proves
the default-on run enforces the project's own and a std declaration reached through the
stdlib image, that `BROOD_CONTRACTS=0` opts out, and that the image writer refuses to
run armed (an image built with contracts on would carry every shim into unarmed runs).

**Also shipped (slices 3–8):** `BROOD_CONTRACTS=1` enforces every `(sig …)` as
a runtime contract (same as `:enforced`) for a dev/test run; element-level checks
walk `(list E)` / `(vector E)` arguments at call time; `&` rest params let
`(sig f (int & number -> int) :enforced)` check both fixed and variadic arguments;
`(and A B …)` intersections are enforced at runtime and parsed by the static
checker (`Ty::intersect`); `(map K V)` checks every key/value pair at runtime
and the checker flat-accepted the annotation as `Ty::Map` (superseded by slice 9); and `?A`
type variables are parsed by both runtime and checker (resolved to `any` / `Ty::ANY`,
superseded by slice 10 — call-site unification shipped). See
`tests/contract_test.blsp` for coverage.

## The gradual checks (slices 11–13)

These are the first consumers of `GradualTy` (`crates/lisp/src/types.rs`) — the
*set-theoretic* gradual type `dynamic()` (ADR-024). The key realisation
([ADR-110](decisions.md)): the existing **disjointness** pass over `Option<Ty>` gets
gradual behaviour for free (an unknown is silent = `dynamic()`), so `GradualTy` adds
nothing *there*. It earns its place only in a check with **assignment / subtyping**
semantics — one that errors when a value is *not a subtype* of where it flows — because
that's where consistency (and the gradual benefit-of-the-doubt) actually differs from
disjointness. `walk::gradual_of` maps an expression to a `GradualTy`; `consistent_with`
decides the check.

- **Slice 11 — assignment.** A non-arrow `(sig x T)` declares `x`'s *value type*;
  `(def x <expr>)` is checked to assign a value consistent with `T`. `(def n "hi")`
  against `(sig n int)` flags.
- **Slice 12 — return types + value-position globals.** A `(sig f (P… -> R))` checks the
  body's last form yields a value consistent with `R` (`(sig f (int -> string))` with body
  `(+ x 1)` flags — `number ∩ string = ⊥`). And `expr_ty` now surfaces a declared global's
  type, so `(string/upper g)` with `(sig g int)` is caught.
- **Slice 13 — precise sig-param returns.** A `(sig …)`-typed parameter carries its *exact*
  contract type, so returning one where it's *merely wider* than `R` is caught:
  `(sig f (number -> int)) (defn f (x) x)` flags. This is the first diagnostic the
  disjointness checker structurally can't produce.

**The capability `Option<Ty>` can't express:** a redefinable global with a declared type is
`dynamic_within(t)` — a *bounded dynamic* (`Option<Ty>` has only known/unknown). So
`(def count label)` with `label : string`, `count : int` is flagged (`string ∩ int = ⊥`),
which the disjointness pass — every global an untracked `None` — misses. This is exactly
the hot-reload motivation of ADR-024: warn on a provable mismatch with the declared
*contract*, defer when the bound merely overlaps.

**The false-positive rule (why none of this regressed the zero-FP bar):** an
over-approximated value (a call result — `(+ int int)` is typed `number`) is
`dynamic_within(t)`, so consistency uses `∩ ≠ ⊥` and never over-warns on a widened guess
(`(def n (+ 1 2))` vs `int` *defers*); only a **precise** value — a literal or a sig-param —
is `stat(t)` and checked with `⊆`. Project-wide `nest check` stayed at 3 (the intentional
recursion lint) through all three slices.

**Since closed (2026-09-17, C10).** Catching a wider *call-result* body (typed `number`,
declared `int`) was deferred here on the ground that arithmetic results were imprecise.
Integer-closed arithmetic now types exactly (`(+ int int)` is `int`, ADR-350 carries the
interval), and `--strict` (ADR-298) reports the over-approximated case: a call result is
named under `--strict` and deferred in plain mode, which is the gradual valve.

## Fixed gap — a `defmodule`-declared arrow sig didn't seed the body-return check (ADR-126)

Discovered 2026-07-05 while building ADR-125's end-to-end `--watch` smoke
test, unrelated to that feature; fixed the same day. `(sig fname (A -> B))`
followed by `(defn fname …)` **inside a `defmodule` block** didn't seed
`check_def`'s body-vs-declared-return-type check, even though the identical
pattern at the root namespace (no `defmodule`) worked correctly. Repro:

```
(defmodule m "doc")
(sig f (-> string))
(defn f () 42)   ; now warns "f: declared return type string ... yields int"
```

**Root cause:** Pass 2.5 (`annot::parse_sig_decl`) scans un-expanded forms and
records the declared sig under the symbol **as literally written** (bare
`f`), with no `resolve_reference`/qualification step. But `defn f` inside a
`defmodule` expands to `(def m/f (fn …))` — the qualified symbol. `check_def`'s
seeding lookup (`ctx.declared_sig(name)`, `walk/binders.rs`) used `name` from the
*expanded* form (`m/f`), which never matched the bare-keyed `f` Pass 2.5
recorded — so the sig was invisible to the seeding path. Call-site checking
(`sig_of`) never had this problem: it falls back through
`declared_heap_sig`, which reads the heap-wide store `%register-sig`
populates *with* qualification (requires the file to have actually been
`eval`'d — true for `nest check`'s whole-project mode, which loads sources
first). `check_def`'s body-return seeding had no such fallback.

**Fix:** gave `check_def`'s seeding lookup the same `declared_heap_sig`
heap-wide fallback ADR-124 gave the value-sig path:
`ctx.declared_sig(name).or_else(|| declared_heap_sig(heap, name))`. Verified
with the revert-then-confirm technique used throughout this session's
checker changes (`defmodule_declared_arrow_sig_seeds_return_type_check`
fails with the fix reverted, passes restored). `nest check`'s whole corpus
(`std/` + `tests/`) stayed at 91 warnings before and after — the pattern
this fixes (a genuinely mismatched `defmodule`-qualified `sig`+`defn` pair)
doesn't currently occur anywhere in the committed source, so the fix closes
the gap without surfacing any pre-existing bugs. See ADR-126.

## Suppressing an advisory lint on purpose — `(check-allow :category form…)`

The advisory lints are false-positive-clean, but some test code *deliberately*
trips a correct lint: a redundant `match` clause proving the
first match wins. The lint is right; the warning is unwanted. Comments can't
express the opt-out — the reader strips them before the checker runs — so the
directive is a form:

```lisp fragment
(assert= (check-allow :unreachable-clause (match 1 (1 :first) (1 :second) (_ :z)))
         :first)

;; A negative test that deliberately violates its own `sig` — proving the `:enforced`
;; runtime contract throws — opts the static return/argument lint out.
(check-allow :type-mismatch
  (defn c-bad-ret (x) "not an int"))
(sig c-bad-ret (int -> int) :enforced)
```

`check-allow` is a prelude macro that expands to a `(%lint-allow :category (do …))`
marker. That marker **survives macroexpansion** (which is what the checker walks)
and is a **pure runtime no-op** — `%lint-allow` just yields its body's value, so a
wrapped top-level `defn` still defines globally and a wrapped expression still
returns its value. It wraps one form or many.

The checker reads the marker: a `SUPPRESS_*` bit (see `check/ctx.rs`) threads down
the walk so `check_if`'s redundant-clause lint declines inside an `:unreachable-clause`
scope. Recognised categories today: **`:unreachable-clause`**, **`:type-mismatch`** (a `sig`-declared return or
call-site argument the wrapped code deliberately violates), **`:unbound`** (a name
bound only at runtime), **`:deprecated`** (ADR-283), **`:discarded-catch`** (a `(catch e nil)` whose nothing is genuinely the
answer — read by `check/discarded_catch.rs` on the un-expanded forms),
**`:cross-module-def`** (a module re-binding another module's global while it loads,
where it is the only writer — read by `check/cross_module_def.rs` on the EXPANDED forms),
**`:generated`** (the compiler's own copy of code it checks elsewhere — the linear-map
rewrite wraps the unrewritten loop it keeps behind its seed check in one, ADR-360; the
subtree is not walked at all, so never write it by hand), and
**`:duplicate-def`** (one file binding the same top-level name twice in one module — the
later definition silently replaces the earlier; wrap a deliberate override, read on the
un-expanded forms like the sig collector), and **`:trusted`** (2026-09-17 — a declared
return the checker cannot verify because the body's result is the unknown: a kernel
message, a table read, a call through a closure in a dispatch table; `--strict` reports
it as *trusted, not verified* and this is the author saying so. Wrap the whole `defn`:
the return check runs at the definition, not inside the body. Narrower than
`:type-mismatch`, which also silences a body that provably contradicts its declaration —
prefer fixing the leaf where one exists: a record's field types, a `(map K V)` where a
bare `map` stood, a value sig on a `defdyn`), **`:pure`** and **`:total`** (ADR-351, see
[type-properties.md](type-properties.md)), **`:list-truthiness`** (ADR-620
— a truthiness test on a value that may be an empty list or another collection, kept on
purpose), **`:shadowed-local`** (ADR-956 — a `let` binder that rebinds an enclosing local's
name to a value of another kind, the old value meant to be gone below it; renaming one of the
two is usually the better answer), and
**`:constant-condition`** (2026-09-20 — a test the checker can prove is always true,
because its type admits neither `nil` nor `false`. The class it exists for is a
number tested for its truth: `(if (count xs) …)`, or a function of yours that answers `-1` for
"not found", which is truthy. Suppress it
only where the constancy IS the assertion — a test pinning that an empty record or a
non-empty list is truthy). An unrecognised
category suppresses nothing — a typo is a
no-op that still lints, never a silent blanket opt-out. This is what lets
`nest check` stay at **zero** warnings project-wide without weakening any lint.

## Why this is the right "more sound" move for Brood

Classic type soundness needs gating; we don't gate. Sound *gradual* typing
classically needs inserted casts; we don't change compilation. The strong-arrow
route gives soundness from a runtime check the programmer opted into — advisory
when you don't annotate, sound exactly where you do, and never in the way of hot
reload. It also hands the editor real declared types for hover/completion — the
consumer that actually justifies the work.
