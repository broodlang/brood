//! The limits that cut an answer short, and the record of which ones a file met.
//!
//! Every search in the checker is bounded, and past a bound it answers with something sound and
//! less exact: unknown, a wider type, "not proved". That is the right answer and it hides
//! findings, so a file that met a bound says so, one `checker gave up:` note per limit. A bound
//! whose only cost is work done twice (a memo that is full) is not one of these, and nor is a
//! depth the design sets, such as how many calls deep a function is re-typed for its caller.
//!
//! What is kept is WHICH limits were met, not how often: a count moves with how often the
//! checker asks a question, a fact about the checker and not about the file.

use std::cell::Cell;

macro_rules! limits {
    ($($(#[$doc:meta])* $limit:ident => $note:expr,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Limit { $($(#[$doc])* $limit,)* }

        impl Limit {
            pub(crate) const ALL: &'static [Limit] = &[$(Limit::$limit,)*];

            /// What was given up, after `checker gave up: `.
            pub(crate) fn note(self) -> &'static str {
                match self { $(Limit::$limit => $note,)* }
            }
        }
    };
}

limits! {
    /// `recursive::MAX_REC_UNROLLS`: "is this a part of that" on two recursive types.
    RecursiveRelation => "two recursive types were compared for longer than the checker allows, and the answer was taken to be no",
    /// `recursive::MAX_REC_MEET_DEPTH`: what two recursive types have in common.
    RecursiveMeet => "what two recursive types have in common was not worked out to the end, so a narrowed value kept a wider type",
    /// `annot::MAX_ALIAS_CHAIN`.
    AliasChain => "a chain of type aliases is too long to follow, and its end was read as `any`",
    /// `same_file_inference::MAX_GUARD_ROUNDS`.
    PredicateRounds => "what a predicate proves was still changing when the checker stopped reading it, so a test with it may narrow less",
    /// `sigs::MAX_SELF_ASCENT_ROUNDS`.
    RecursiveReturn => "the result of a recursive function did not settle and was read as `any`",
    /// `sigs::specialize::MAX_RECURSIVE_ITERS`.
    RecursiveCall => "the result of a call to a recursive function did not settle for the arguments given, so the call has the function's general result type",
    /// `sigs::param_domains::MAX_REVERSE_DEPTH`.
    NestedDemand => "what a function requires of its parameters was not followed to the innermost of its nested calls",
    /// `guards::MAX_PATH_KEYS`.
    AccessPath => "a test on a value read through a very long chain of accessors narrowed nothing",
    /// `sigs::summaries::MAX_WORKING`.
    LibraryDepth => "what a library function returns rests on a chain of calls too long to follow, and was read as unknown",
    /// `exhaustive::MAX_EXACT_UNION`.
    ClauseCoverage => "a clause that several earlier ones cover together was not looked for in a `match` of many shapes",
}

/// A set of [`Limit`]s.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LimitsMet(u16);

impl LimitsMet {
    pub(crate) fn contains(self, limit: Limit) -> bool {
        self.0 & (1 << limit as u16) != 0
    }
}

thread_local! {
    /// The limits met since the last [`take`]: this file's, or those of the answer being worked
    /// out for the run (`check::sigs::summaries`).
    static MET: Cell<LimitsMet> = const { Cell::new(LimitsMet(0)) };
}

/// Record that `limit` cut an answer short.
pub(crate) fn met(limit: Limit) {
    MET.with(|met| met.set(LimitsMet(met.get().0 | 1 << limit as u16)));
}

/// The limits met so far.
pub(crate) fn so_far() -> LimitsMet {
    MET.get()
}

/// The limits met so far, starting again from none.
pub(crate) fn take() -> LimitsMet {
    MET.take()
}

/// Count `earlier` as met now: an answer that rests on them was used again.
pub(crate) fn include(earlier: LimitsMet) {
    MET.with(|met| met.set(LimitsMet(met.get().0 | earlier.0)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_limit_is_told_apart_and_a_kept_answer_brings_its_own() {
        take();
        for &limit in Limit::ALL {
            met(limit);
            for &other in Limit::ALL {
                assert_eq!(
                    so_far().contains(other),
                    other == limit,
                    "{limit:?} {other:?}"
                );
            }
            take();
        }
        met(Limit::AliasChain);
        let kept = take();
        met(Limit::AccessPath);
        include(kept);
        assert!(so_far().contains(Limit::AliasChain) && so_far().contains(Limit::AccessPath));
        take();
    }
}
