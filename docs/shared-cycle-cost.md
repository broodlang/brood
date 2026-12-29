# What a cycle of the shared region costs, and what to do about it

Written 2026-12-29, beside ADR-1030 (KI-474). One fix is on this branch; the rest is a proposal, nothing of it decided.

ADR-1030 made the shared region's collector count data and finish its cycles. Before it, thrown-away data stayed for good; that is
fixed. A cycle has three costs, measured here on `5f7a203c2` against its parent `b2e62e9d6`.

## 1. Cycles with nothing to collect: fixed on this branch

A process starts with the least limit (`rt_gc_floor`, 32 MiB of data), and `maybe_runtime_collect` began a cycle on that limit alone. In
a program with more live shared data than that, a new process could begin one over data that was all in use:

    (def held (into [] (map (range 200000) (fn (each) {:at each :name (str "thing " each) :place [each 2 3]}))))
    ;; then 40 processes, one after another, each calling a few functions: 20 cycles; the parent: 0

**The fix:** a cycle begins only when the region is twice what was last found live (`next_cycle_units`), the same for every process.
40 processes: 0 cycles. Data that is thrown away still brings cycles on.
**The test:** `new_processes_begin_no_cycle_over_data_that_is_all_in_use`; without the fix it counts 15 cycles for 30 processes.

## 2. Compiled functions are never freed: the native code is kept over a cycle now

Done 2026-12-29 as proposed below, except that a process's `vm_cache` is still dropped and refilled from the shared map (ADR-1031, "A
full cycle keeps the compiled functions"). What was "not checked" held two more handles: an arm's share key and a leaf's callees. The
memory a game keeps has not been measured again.


A cycle moves the code epoch and clears the shared closures, so what is hot is compiled again, as new `CompiledArm`s. Native code is
never freed, and `JIT_ARM_KEEPALIVE` holds the arm of every piece of it for good. So each cycle leaves a set of compiled functions
behind. A game (sodium, 177 modules) held 97 MB of them after 13 cycles, about 7 MB a cycle (heaptrack, at the end of the run).

**Can a cycle keep the native code that is still valid? Probably, for most of it.** `native_still_valid` (KI-303) already keeps an arm
through a rebind. A cycle fails its first check, `code_relocations`. An arm's literals are `ConstVal` cells, which native code reads
where it uses them, and `rewrite_arm_handles` already rewrites them in place for the arms on a stack. The proposal:

- as the live globals are migrated, rewrite the literals of every shared arm too, through the same forwarding map;
- move `shared_closures` to the closures' new handles instead of clearing it, and each process's `vm_cache` when it next looks;
- let `native_still_valid` pass an arm so rewritten, and reset only those with a moved handle in the machine code itself.

Not checked: whether anything else in native code or a leaf derivation (`LeafInline`, which records closure handles) holds a handle
outside a `ConstVal`. That has to be listed first; a missed one is a silent wrong answer. It needs the JIT's full checks (ADR-1030, item 2).

**Can the kept functions be freed? Not simply.** The machine code reads the arm, so an arm can go only with its code, and the code only
when no process runs it or holds a pointer to it. That would take a module of code for each epoch and a drain for it, like the
region's own. Keeping valid code makes this much less needed, so it should come first.

## 3. A cycle copies all live data in one go: open

`migrate_live_globals` runs to its end in whichever process begins the cycle. With 100,000 to 300,000 small maps live, a loop of 1.1 ms a turn
was held up for 3 to 237 ms at worst over seven runs, and never over 2.5 ms on a Brood without the change (three runs). It varies
that much probably because it depends on which process does the copying; that was not checked.

**Proposal:** hand the copying to a process of the runtime's own, or do it in slices as the drain does. The first is smaller, but
a definer waits for the copy, which must be measured.

## Order

1. The fix of section 1, on this branch: small, tested.
2. Keep valid native code over a cycle. Done.
3. The copying out of the way of whoever begins it.

## Not run

The whole suite, the fuzzers, `make ab` and GC stress. With `BROOD_RT_GC_FLOOR` set low, new processes now begin fewer cycles, so a
stress run exercises fewer of them than before.
