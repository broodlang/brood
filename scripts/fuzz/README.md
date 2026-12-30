# Brood stress / fuzz harness

Differential + chaos stress tools used to hunt GC/VM/JIT and distribution bugs.
Re-runnable. Build the armed binary first (per-deref GC tripwire + heap verifier):

```
RUSTFLAGS="-C debug-assertions=on" cargo build --release --bin brood
```

## Differential / oracle fuzzing

```
scripts/fuzz/run.sh <generator> [count] [base-seed]
```

Generates `count` programs and runs each under the tree-walker (reference,
`BROOD_TIER=0`), the VM without the JIT (`BROOD_TIER=1`), VM+JIT (default), and
GC-stress (`BROOD_GC_STRESS=1 BROOD_GC_VERIFY=1`); flags any output **divergence**
between engines, any `BAD` line (oracle generators self-check), or any **crash** (a
crashing input is copied next to this README).

**A differential is evidence only when the programs run.** `run.sh` counts a program as
**`STALE GENERATOR`** (and exits nonzero) when the reference engine reports an unbound
symbol or prints nothing — for every generator but `syntax`/`checker`, whose programs are
meant to be rejected — and `crates/cli/tests/fuzz_generators_live.rs` runs one program per
generator in the ordinary test suite, so a rename wave reds CI instead of silently
hollowing the harness out. The generators are Brood, but the programs they emit live in
string templates no `nest check` sweep reads — grep the templates after a rename.

**An engine differential cannot see a bug in a heap-level cache** — the string slot's
char→byte index (ADR-213) and the form-start safepoint table (ADR-214) are shared by every
engine config, so all four agree on a wrong answer. That is why `strings` is an *oracle*
generator: it checks each result against a code-point-vector reference or an invariant.
Reach for an oracle whenever the thing under test is memoised below the engine. Generators (`scripts/fuzz/generators/`):

| generator | what it stresses |
|-----------|------------------|
| `numeric` / `arithmetic` | numeric tower (int/float/bignum/decimal), div/overflow/shift edges |
| `metamorphic` | semantics-preserving rewrites of a body — all must agree (JIT lowering) |
| `tier_transition` | arg types cycle int→float→bignum across iterations (JIT deopt/retier) |
| `match` | pattern matching, value-derived oracle |
| `quasiquote` | `` ` ``/`~`/`~@` vs an explicit constructor oracle |
| `trycatch` | errors raised inside JIT'd code stay catchable (no abort) |
| `rope` | rope edits vs a string oracle (unicode, newlines) |
| `opaque` | an opaque record's updater in a hot loop vs `assoc` on a map (one, two and three pairs; a field the record has not) |
| `syntax` | malformed source — the reader must never crash (only clean errors) |
| `checker` | random/malformed `(sig …)` — the checker must never panic/hang |
| `strings` | char-indexed string ops + the form-start scanner vs a code-point oracle |
| `linmap` | the linear-map rewrite vs an untouched named-function reference |
| `expression_types` | the checker's type for a random expression vs the value it has (oracle) |
| `pipeline` | `seq/l*` pipeline fusion + counted range loops vs a pre-built view |

Each generator is a Brood script. The seeded draws and the driver they share are the module
`draws.blsp`, found from this directory:
`cd scripts/fuzz && brood generators/<g>.blsp -- <count> <base-seed> <outdir>`.

## Distribution chaos

```
scripts/fuzz/dist_chaos.sh <run-id>               # mesh churn + wrong-cookie flood + dead-peer dials
scripts/fuzz/dist_chaos_remote_spawn.sh <run-id>  # remote-spawn + monitor under node deaths
```

Spawns a TCP node mesh under traffic, kills nodes (incl. the hub) mid-flight, and
flags any node that exits with a crash code (134/139/132/101 — not the harness's
own SIGKILL=137), any panic/SIGSEGV in a node's stderr, or a new `.brood_crash_dump`.

## cargo-fuzz (coverage-guided, ASAN)

See `crates/lisp/fuzz/README.md` (`reader` + `eval` targets; needs nightly).

## GC/VM/JIT stress programs

```
scripts/fuzz/stress.sh
```

Runs `scripts/fuzz/stress/*.blsp` under `GC_STRESS`+`GC_VERIFY`+`RT_GC_FLOOR=1`
(minor GC at every safepoint AND forced RUNTIME compaction), flagging any
crash/tripwire. Programs: `eval_storm` (runtime code-gen: compiler+JIT under GC),
`conc_storm` (20k spawns), `bigdata_storm` (major-GC churn over big nested maps),
`bignum_storm` (arbitrary-precision soak), `inliner_torture` (varied recursive
JIT-inlined fns + consts + throws + hot-reload), `gc_lifecycle` (every value kind
held across GC + send + Table round-trips).
