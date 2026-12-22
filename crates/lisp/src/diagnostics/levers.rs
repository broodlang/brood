//! What this process's optimisation levers DID: how many times each one acted. Read by
//! `%levers`, and printed at exit as one `[levers] …` line on stderr under `BROOD_LEVERS=1`, so a
//! measuring script reads it from any program without changing the program.
//!
//! It is a measurement's positive control. An A/B that changes a lever, or a switch that turns one
//! off, has measured something only if the lever's count differs between the two sides; when it
//! does not — a cache served both sides the same code (KI-435), a shape the lever never matched, a
//! misspelt variable, a JIT that switched itself off — every delta reads as noise and is believed.
//!
//! A count is bumped where the lever acts, which is never a hot path: a source rewrite when it
//! rewrites a form (expansion time), the JIT when it installs native code (compile time). So the
//! table costs nothing where a program spends its time. Expansion counts cover the code this
//! process EXPANDED: a module served from an image was expanded by the run that wrote it.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// A lever whose acts are counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lever {
    /// A stage chain under a `fold`/`reduce` fused into one literal (ADR-360 §7).
    PipelineFuse,
    /// A tally through a `fold`/`reduce` literal built in place (ADR-360 §6).
    TallyRewrite,
    /// A `fold`/`reduce` with a literal `fn` made a counted loop (ADR-360 §7).
    RangeLoop,
    /// An arm's native code installed by the JIT (a first lowering or a hot re-lowering).
    JitCompiled,
    /// The JIT's code generator panicked, which turns the JIT off for the rest of the process.
    JitCodegenPanicked,
}

const LEVERS: [(Lever, &str); 5] = [
    (Lever::PipelineFuse, "rewrite/pipeline-fuse"),
    (Lever::TallyRewrite, "rewrite/tally"),
    (Lever::RangeLoop, "rewrite/range-loop"),
    (Lever::JitCompiled, "jit/compiled"),
    (Lever::JitCodegenPanicked, "jit/codegen-panicked"),
];

static COUNTS: [AtomicU64; LEVERS.len()] = [const { AtomicU64::new(0) }; LEVERS.len()];

/// `lever` acted once.
pub fn fired(lever: Lever) {
    COUNTS[lever as usize].fetch_add(1, Relaxed);
}

/// Every lever's name and count, in a fixed order.
pub fn snapshot() -> Vec<(&'static str, u64)> {
    LEVERS
        .iter()
        .map(|&(lever, name)| (name, COUNTS[lever as usize].load(Relaxed)))
        .collect()
}

/// Under `BROOD_LEVERS=1`, print the counts as one `[levers] name=n …` line on stderr — once,
/// however many exit paths a process takes.
pub fn report_if_requested() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    if !std::env::var_os("BROOD_LEVERS").is_some_and(|v| v != "0") {
        return;
    }
    ONCE.call_once(|| {
        let line: Vec<String> = snapshot()
            .into_iter()
            .map(|(name, count)| format!("{name}={count}"))
            .collect();
        eprintln!("[levers] {}", line.join(" "));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_lever_has_its_own_slot_in_order() {
        for (index, (lever, _)) in LEVERS.iter().enumerate() {
            assert_eq!(*lever as usize, index, "{lever:?} is not at its own index");
        }
    }
}
