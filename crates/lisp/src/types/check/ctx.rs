//! The scope/narrowing context that threads through the checker walk.
//!
//! `Ctx` is the single value the walk carries: every `let`/`if`/`fn` opens a
//! cloned-and-extended `Ctx`, and every type query bottoms out by reading
//! `Ctx`'s tables. It collects four kinds of fact:
//!
//! - **Types** (`types`) — what is each in-scope variable narrowed to right
//!   now? Populated by `let`-binding RHSs and by `if`-guards; intersected on
//!   each refinement (`narrow`).
//! - **Guard aliases** (`guards`) — a `let`-stored guard result like
//!   `(let (cond (int? x)) (if cond …))` — so the inner `if cond` narrows
//!   `x`, not the bool `cond`.
//! - **Let-binding aliases** (`aliases`) — `(let (a b) …)` makes `a` and
//!   `b` co-name the same value; narrowing either propagates to the other
//!   via BFS through this adjacency map. What makes `match`'s internal
//!   scrutinee `m__28` reach the user-visible `x`.
//! - **Locals** (`locals`) — every name introduced by a binder, regardless
//!   of whether we know its type. A fn-param is `ANY` but is in scope, so it
//!   must not be flagged "unbound".
//! - **File-globals** (`file_globals`) — names a `def`/`defn`/`defmacro`
//!   earlier in the same file introduced. The file isn't being evaluated so
//!   these aren't in `heap`'s globals; the checker tracks them itself.

use std::collections::{HashMap, HashSet};

use crate::core::hashing::{FastMap, FastSet};
use std::sync::Arc;

use crate::core::value::{Arity, Symbol, Tag, Value};
use crate::types::{Sig, Ty};

use super::guards::Guard;

// ---- Type-variable representation for user-declared sigs --------------------

/// A type-expression term that may contain type variables (`?A`, `?B`…).
/// Used only for user-declared `(sig …)` / `(sig … :enforced)` forms; primitive sigs
/// are plain [`Sig`] and remain untouched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SigTerm {
    /// A concrete type — no variable.
    Ty(Ty),
    /// A type variable, identified by its index in the declaration
    /// (assigned sequentially at parse time: first `?`-symbol seen = 0).
    Var(u32),
    /// `(list ?A)` — the element type may be a variable.
    ListOf(Box<SigTerm>),
    /// `(vector ?A)` — the element type may be a variable.
    VectorOf(Box<SigTerm>),
    /// `(set T)` with a variable inside — `set<T>`.
    SetOf(Box<SigTerm>),
    /// `(seqable T)` with a variable inside — `nil | list<T> | vector<T> | set<T>`
    /// (C11, ADR-365). With nothing known of `T` it resolves to bare `seqable`, which
    /// admits `map` and `bytes` too: unrefined, the name means every collection the
    /// combinators walk.
    SeqableOf(Box<SigTerm>),
    /// `(record [&open] :k ?A …)` — a field type may be a variable. Declaration order is
    /// kept (a `Vec`, not the shape's `BTreeMap`) only for display stability; binding is
    /// by field NAME. What this exists for: `defrecord`'s constructor signature
    /// `(sig pt (?x ?y -> (record :__id__ :pt :x ?x :y ?y)))`, so that `(pt 1 2)` is the
    /// shape `{__id__: :pt, x: 1, y: 2}` at the call and `(:x (pt 1 2))` is `1` — where a
    /// concrete `x: any` in the signature made every field of every constructed record
    /// unknown.
    RecordOf {
        fields: Vec<(Symbol, SigTerm, bool)>,
        open: bool,
    },
    /// `(or ?A nil)` — a union with a variable in it, the optional-value idiom. Binds the
    /// variable to the argument MINUS the concrete alternatives (`?A ← T ∖ nil`), which is
    /// exact when one alternative is a variable and the rest are concrete; with two
    /// variables in one union nothing binds (ambiguous — they widen to `any`).
    Or(Vec<SigTerm>),
    /// `(and …)` — an intersection; every conjunct unifies against the whole argument.
    And(Vec<SigTerm>),
}

impl SigTerm {
    /// Resolve this term to a concrete `Ty` given a substitution built by
    /// unification. Unresolved variables widen to `Ty::ANY` (safe — a
    /// missing binding means no argument pinned the var).
    pub(super) fn resolve(&self, subst: &HashMap<u32, Ty>) -> Ty {
        match self {
            SigTerm::Ty(t) => t.clone(),
            SigTerm::Var(i) => subst.get(i).cloned().unwrap_or(Ty::ANY),
            SigTerm::ListOf(inner) => {
                let e = inner.resolve(subst);
                if e == Ty::ANY {
                    crate::types::Ty::LIST
                } else {
                    Ty::list_of(e)
                }
            }
            SigTerm::VectorOf(inner) => {
                let e = inner.resolve(subst);
                if e == Ty::ANY {
                    Ty::of(Tag::Vector)
                } else {
                    Ty::vector_of(e)
                }
            }
            SigTerm::SetOf(inner) => {
                let e = inner.resolve(subst);
                if e == Ty::ANY {
                    Ty::of(Tag::Set)
                } else {
                    Ty::set_of(e)
                }
            }
            SigTerm::SeqableOf(inner) => {
                let e = inner.resolve(subst);
                if e == Ty::ANY {
                    Ty::SEQABLE
                } else {
                    Ty::seqable_of(e)
                }
            }
            SigTerm::Or(alts) => alts
                .iter()
                .map(|t| t.resolve(subst))
                .fold(Ty::NEVER, Ty::union),
            SigTerm::And(parts) => parts
                .iter()
                .map(|t| t.resolve(subst))
                .fold(Ty::ANY, Ty::intersect),
            SigTerm::RecordOf { fields, open } => {
                let resolved: std::collections::BTreeMap<Symbol, (Ty, bool)> = fields
                    .iter()
                    .map(|(name, term, required)| (*name, (term.resolve(subst), *required)))
                    .collect();
                if *open {
                    Ty::record_of_open(resolved)
                } else {
                    Ty::record_of(resolved)
                }
            }
        }
    }
}

/// A function signature whose parameters and return may contain type
/// variables.  Used exclusively for user-declared sigs; primitive sigs
/// remain plain [`Sig`].
#[derive(Clone, Debug)]
pub(super) struct SigWithVars {
    pub(super) params: Vec<SigTerm>,
    pub(super) rest: Option<SigTerm>,
    pub(super) ret: SigTerm,
}

impl SigWithVars {
    /// Build the unification substitution from a slice of argument types.
    /// Each arg's known type is unified against the corresponding param term
    /// (left-to-right, one level deep).  Binding two args to the same var
    /// unions their types (over-approximation; sound).
    ///
    /// An argument the checker cannot type binds every variable its term mentions to
    /// `any`: the variable stands for THAT argument's values too, and nothing is known of
    /// them. Skipping the argument instead read `(math/min 3 x)` under `(& ?A -> ?A)` as
    /// exactly `3` — the known operand alone — where the value is `x` as often as not
    /// (the by-name extremum rule answers the unknown here).
    pub(super) fn unify_args(&self, arg_tys: &[Option<Ty>]) -> HashMap<u32, Ty> {
        let mut subst: HashMap<u32, Ty> = HashMap::new();
        for (i, arg_ty) in arg_tys.iter().enumerate() {
            let term = if i < self.params.len() {
                &self.params[i]
            } else if let Some(r) = &self.rest {
                r
            } else {
                continue;
            };
            match arg_ty {
                Some(ty) => unify_term(term, ty.clone(), &mut subst),
                None => unify_unknown(term, &mut subst),
            }
        }
        subst
    }

    /// Resolve the return type given the argument types.
    pub(super) fn resolve_ret(&self, arg_tys: &[Option<Ty>]) -> Ty {
        let subst = self.unify_args(arg_tys);
        self.ret.resolve(&subst)
    }
}

/// Resolve a call's return type against a **declared overload** (ADR-116) —
/// the per-clause counterpart of [`SigWithVars::resolve_ret`]. A candidate
/// `sig` matches when every argument whose type is *known* is a subtype of
/// `sig`'s parameter at that position (`Sig::param`, which already folds a
/// variadic `rest` in); an unknown arg never rules a candidate out. A declared
/// `(and (A -> B) (C -> D))` is an INTERSECTION: the function satisfies every
/// arm at once, so an argument inside both domains yields a value inside both
/// results — the matching candidates' `ret`s are **met**. That is what lets
/// `math/pow` declare `(and (int (int 0 _) -> int) (number int -> number))` and
/// have `(pow b 3)` read `int` beside the catch-all (the union read `number`,
/// which made the catch-all arm cancel every sharper one it overlapped). **Zero
/// matches widens to `Ty::ANY`** rather than ever fabricating a return type for
/// a call that fits no declared arm. See `docs/type-arrow-intersection.md`.
pub(super) fn resolve_overload_ret(sigs: &[Sig], arg_tys: &[Option<Ty>]) -> Ty {
    resolve_overload_with(sigs, arg_tys, Ty::intersect)
}

/// The same resolution for an **inferred** clause overload
/// (`sigs::infer_overload_from_clauses`): the runtime takes the FIRST clause
/// whose pattern admits the value, so statically the result is in the UNION of
/// every clause the argument types admit, not their meet.
pub(super) fn resolve_clause_overload_ret(sigs: &[Sig], arg_tys: &[Option<Ty>]) -> Ty {
    resolve_overload_with(sigs, arg_tys, Ty::union)
}

fn resolve_overload_with(sigs: &[Sig], arg_tys: &[Option<Ty>], combine: fn(Ty, Ty) -> Ty) -> Ty {
    let mut matched: Option<Ty> = None;
    for sig in sigs {
        let compatible = arg_tys.iter().enumerate().all(|(i, arg_ty)| {
            let Some(arg_ty) = arg_ty else {
                return true; // unknown arg type never rules a candidate out
            };
            match sig.param(i) {
                Some(param_ty) => arg_ty.is_subtype(&param_ty),
                None => false, // more args than this candidate (non-variadic) accepts
            }
        });
        if compatible {
            matched = Some(match matched {
                Some(acc) => combine(acc, sig.ret.clone()),
                None => sig.ret.clone(),
            });
        }
    }
    matched.unwrap_or(Ty::ANY)
}

/// Unify a `SigTerm` against an argument of UNKNOWN type: every variable the term
/// mentions absorbs `any`, since the argument's values are among the variable's and
/// nothing is known of them. The counterpart of [`unify_term`] for a `None` argument.
pub(super) fn unify_unknown(term: &SigTerm, subst: &mut HashMap<u32, Ty>) {
    match term {
        SigTerm::Ty(_) => {}
        SigTerm::Var(i) => {
            subst.insert(*i, Ty::ANY);
        }
        SigTerm::ListOf(inner)
        | SigTerm::VectorOf(inner)
        | SigTerm::SetOf(inner)
        | SigTerm::SeqableOf(inner) => {
            unify_unknown(inner, subst);
        }
        SigTerm::Or(alts) | SigTerm::And(alts) => {
            for part in alts {
                unify_unknown(part, subst);
            }
        }
        SigTerm::RecordOf { fields, .. } => {
            for (_, term, _) in fields {
                unify_unknown(term, subst);
            }
        }
    }
}

/// Unify a single `SigTerm` against a known concrete `ty`, extending `subst`.
/// One level deep — no recursive types.
pub(super) fn unify_term(term: &SigTerm, ty: Ty, subst: &mut HashMap<u32, Ty>) {
    match term {
        SigTerm::Ty(_) => {} // concrete: nothing to bind
        SigTerm::Var(i) => {
            let entry = subst.entry(*i).or_insert(Ty::NEVER);
            *entry = entry.clone().union(ty);
        }
        SigTerm::ListOf(inner) => {
            if let Some(elem) = ty.elem_ty() {
                unify_term(inner, elem.clone(), subst);
            }
        }
        SigTerm::VectorOf(inner) => {
            if let Some(elem) = ty.elem_ty() {
                unify_term(inner, elem.clone(), subst);
            }
        }
        SigTerm::SetOf(inner) => {
            if let Some(elem) = ty.elem_ty() {
                unify_term(inner, elem.clone(), subst);
            }
        }
        // `elem_ty_union`, not `elem_ty`: the argument matching a `(seqable ?A)` is itself
        // a union of members more often than not — that is the whole point of the
        // spelling — and `elem_ty` answers for one term only.
        SigTerm::SeqableOf(inner) => {
            if let Some(elem) = ty.elem_ty_union() {
                unify_term(inner, elem, subst);
            }
        }
        SigTerm::Or(alts) => {
            let vars: Vec<&SigTerm> = alts
                .iter()
                .filter(|t| !matches!(t, SigTerm::Ty(_)))
                .collect();
            if vars.len() == 1 {
                let concrete = alts
                    .iter()
                    .filter_map(|t| match t {
                        SigTerm::Ty(c) => Some(c.clone()),
                        _ => None,
                    })
                    .fold(Ty::NEVER, Ty::union);
                unify_term(vars[0], ty.difference(concrete), subst);
            }
        }
        SigTerm::And(parts) => {
            for part in parts {
                unify_term(part, ty.clone(), subst);
            }
        }
        SigTerm::RecordOf { fields, .. } => {
            // Bind each variable field from the argument's shape, by name. An argument
            // that is not a record (or lacks the field) binds nothing — the var widens to
            // `any` at resolve, which is the conservative reading.
            if let Some(shape) = ty.record_fields() {
                for (name, term, _) in fields {
                    if let Some((fty, _)) = shape.get(name) {
                        unify_term(term, fty.clone(), subst);
                    }
                }
            }
        }
    }
}

/// Locally-known types for variables in scope — populated by `let`/`let*`
/// bindings and by an enclosing `if`'s guard. Globals are never tracked here
/// (they're redefinable under hot reload — `dynamic()`, not `Any`).
///
/// `Ty::ANY` and "absent" both mean "no useful info"; we keep absent variables
/// out of the map so the printer in tests stays uncluttered.
///
/// **Guard aliases.** When a `let` binds a name to a recognised guard call —
/// `(let (cond (int? x)) (if cond …))` — we also remember that the bound name
/// *is* the result of testing that variable, so the inner `if cond` can
/// narrow `x` (not the bool `cond` itself). The aliasing is sound because
/// Brood is immutable: between the let and the if, neither `x` nor `cond` can
/// change, so the assertion the guard recorded still applies.
/// Advisory-lint categories a `(check-allow …)` marker can suppress for the
/// subtree it wraps. A cheap `u8` bitset so it copies with every `Ctx` clone
/// (`narrow`/`bind` clone the ctx per branch); the whole checker needs only a
/// couple of bits. See `docs/type-annotations.md` and the `%lint-allow` handling
/// in `walk.rs`. (Bit 0 was the non-tail-recursion lint's, deleted by ADR-751.)
pub(super) const SUPPRESS_UNREACHABLE: u16 = 1 << 1;
/// A declared-vs-actual type mismatch the checker would otherwise warn on: a
/// `sig`-typed function whose body yields a type disjoint from its declared
/// return, or a literal call-site argument disjoint from the parameter's
/// declared type. Deliberately-wrong code under test (a negative test proving a
/// `:enforced` runtime contract throws) suppresses it with `(check-allow :type-mismatch …)`.
pub(super) const SUPPRESS_TYPE_MISMATCH: u16 = 1 << 2;
/// `(check-allow :unbound …)` — the wrapped forms reference globals the checker
/// cannot see because they are defined at *runtime* (`eval`-driven `def`s: the
/// wasm `use-native` binding, a plugin loader). The one lint whose ground truth
/// is the live image, not the source.
pub(super) const SUPPRESS_UNBOUND: u16 = 1 << 3;
/// `(check-allow :deprecated …)` — a use of a name a `(meta … :deprecated …)` marks
/// (ADR-283). A library must sometimes call its own deprecated name from the shim that
/// replaces it, and a test must sometimes exercise the old surface deliberately.
pub(super) const SUPPRESS_DEPRECATED: u16 = 1 << 5;
/// `(check-allow :total …)` — a `:total`-declared function's coverage finding (a `match`
/// failure the checker cannot prove unreachable) and its termination finding (ADR-351).
pub(super) const SUPPRESS_TOTAL: u16 = 1 << 6;
/// `(check-allow :pure …)` — a `:pure`-declared function's effect finding, and a `ui-memo`
/// thunk that performs one on purpose (a test that counts its own recomputations by
/// sending a message from the thunk is the case).
pub(super) const SUPPRESS_PURE: u16 = 1 << 7;
/// `(check-allow :trusted …)` — a declared return the checker cannot verify because the
/// body's result is the unknown (a kernel message, a primitive with no signature), which
/// strict otherwise reports as "trusted, not verified". The author asserting
/// the return where the checker cannot see it — narrower than `:type-mismatch`, which
/// also silences a body that provably contradicts its declaration.
pub(super) const SUPPRESS_TRUSTED: u16 = 1 << 8;
/// `(check-allow :constant-condition …)` — a test the checker can prove is always true,
/// because its type admits neither `nil` nor `false`. Suppressed where the constancy IS
/// the point: a test asserting that an empty record or a non-empty list is truthy is
/// pinning the language's falsy set, and the lint restating it is noise.
pub(super) const SUPPRESS_CONSTANT_COND: u16 = 1 << 9;
/// `(check-allow :list-truthiness …)` — a truthiness test on a value that may be a list or
/// another collection (ADR-620). Suppressed where the asymmetry is the point: a test pinning
/// that `()` is `nil` while `[]` is truthy.
pub(super) const SUPPRESS_LIST_TRUTHINESS: u16 = 1 << 10;
/// `(check-allow :shadowed-local …)` — a `let` binder that rebinds an enclosing local's name
/// to a value of another type on purpose (ADR-956): the old value is not wanted below it.
pub(super) const SUPPRESS_SHADOWED_LOCAL: u16 = 1 << 11;

/// One step of a narrowable access path: a keyword field (`(get x :k)`) or a
/// fixed integer index (`(nth x 0)` / `(first x)` / `(second x)` / `(third x)`).
/// A path is a base symbol plus a chain of these — the key of a path narrowing.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum PathKey {
    Field(Symbol),
    Index(usize),
    /// A **deterministic unary call** — `(string/->number s)` and the other parsers in
    /// [`super::known_ops::DETERMINISTIC_UNARY`]. The same immutability argument the field
    /// and index steps rest on: the argument cannot change between two evaluations, and
    /// these primitives are functions of their argument alone, so the two occurrences in
    /// `(if (failure? (parse s)) d (parse s))` denote one value and a guard on the first
    /// narrows the second.
    Call(Symbol),
}

/// A scope's identity, for what typing reads of it: two scopes with one id have the same
/// bindings. A copy keeps its id, and a scope made from another by a [`ScopeStep`] is named by
/// the two, so the walk and the inferencer, which each build the scope of a `let` or a branch,
/// build the same one. The key half of `infer::expr_ty`'s memos.
///
/// What is written in place (a file fact, a setting) mints an id of its own: two copies of a
/// scope, one of them written to, are two scopes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct CtxId(u64);

/// One change made to a scope's bindings, with everything the result depends on besides the
/// scope it was made to. A step typing cannot see (a suppressed lint, a mark only a lint
/// reads) is none, and keeps the id.
#[derive(Clone, PartialEq, Eq)]
enum ScopeStep {
    Bind(Symbol, Option<Ty>),
    Narrow(Symbol, Ty),
    NarrowPath(Symbol, Vec<PathKey>, Ty),
    WithoutPath(Symbol, Vec<PathKey>),
    Guard(Symbol, Guard),
    CondFacts(Symbol, CondFacts),
    CountAlias(Symbol, Symbol),
    IndexBound(Symbol, Symbol, i64),
    Alias(Symbol, Symbol),
    PathAlias(Symbol, Symbol, Vec<PathKey>),
    /// The name, the literal's form, its arrow and the scope it stands in.
    LetLambda(
        Symbol,
        Option<crate::core::value::PairId>,
        Option<Ty>,
        CtxId,
    ),
    Inferring(Option<Symbol>),
    LiteralsUnderived,
    NothingAssumed,
    SelfDemands(Symbol, Vec<(Symbol, Ty)>),
    UnderSelfDemands(Symbol),
}

/// By the kind of step and the name it is about: one scope has few steps about one name, and
/// hashing every type bound cost more than comparing the few (3 % of a check).
impl std::hash::Hash for ScopeStep {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            ScopeStep::Bind(name, _)
            | ScopeStep::Narrow(name, _)
            | ScopeStep::NarrowPath(name, ..)
            | ScopeStep::WithoutPath(name, _)
            | ScopeStep::Guard(name, _)
            | ScopeStep::CondFacts(name, _)
            | ScopeStep::CountAlias(name, _)
            | ScopeStep::IndexBound(name, ..)
            | ScopeStep::Alias(name, _)
            | ScopeStep::PathAlias(name, ..)
            | ScopeStep::LetLambda(name, ..)
            | ScopeStep::Inferring(Some(name))
            | ScopeStep::SelfDemands(name, _)
            | ScopeStep::UnderSelfDemands(name) => name.hash(state),
            ScopeStep::Inferring(None) | ScopeStep::LiteralsUnderived => {}
            ScopeStep::NothingAssumed => {}
        }
    }
}

/// Bound on [`SCOPE_STEPS`]; past it the table starts again, which only loses sharing.
const MAX_SCOPE_STEPS: usize = 1 << 18;

thread_local! {
    /// The id of each scope made by a step from another, for the file being checked.
    static SCOPE_STEPS: std::cell::RefCell<FastMap<(CtxId, ScopeStep), CtxId>> =
        std::cell::RefCell::new(FastMap::default());
}

/// Forget which scope each step led to — per file, with the memos keyed by scope. Ids are
/// never reused, so a scope made before and one made after are only taken for different.
pub(super) fn forget_scope_steps() {
    SCOPE_STEPS.with(|steps| *steps.borrow_mut() = FastMap::default());
}

impl CtxId {
    fn fresh() -> CtxId {
        thread_local! {
            static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
        }
        CtxId(NEXT.with(|next| {
            let id = next.get();
            next.set(id + 1);
            id
        }))
    }

    /// The id of the scope `step` makes of this one. A specialized body is typed in a scope of
    /// its own ([`Ctx::body_scope`]) that no other pass builds, so nothing under it is recorded.
    fn after(self, step: ScopeStep) -> CtxId {
        if !super::sigs::quiet_for_reuse() {
            return CtxId::fresh();
        }
        SCOPE_STEPS.with(|steps| {
            let mut steps = steps.borrow_mut();
            if steps.len() >= MAX_SCOPE_STEPS {
                steps.clear();
            }
            *steps.entry((self, step)).or_insert_with(CtxId::fresh)
        })
    }
}

impl Default for CtxId {
    fn default() -> CtxId {
        CtxId::fresh()
    }
}

thread_local! {
    /// The next [`FileFacts`] version stamp: per thread and never reused, so a stamp names
    /// one write.
    static NEXT_FACT_VERSION: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
    /// The names whose fixpoint facts each open [`with_fact_reads`] has read, innermost
    /// last. A read lands in the innermost; a closing one hands its names on outward.
    static FACT_READS: std::cell::RefCell<Vec<Vec<(Symbol, Fact)>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Which of a name's fixpoint facts a version stamp is for (see [`FileFacts::versions`]): a
/// function's return moving says nothing about its declaration or its derived parameters.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub(super) enum Fact {
    InferredSig,
    InferredOverload,
    InferredValue,
    Declared,
    DerivedParams,
    DerivedCounts,
}

pub(super) fn fact_writes() -> u64 {
    NEXT_FACT_VERSION.with(|next| next.get())
}

fn next_fact_version() -> u64 {
    NEXT_FACT_VERSION.with(|next| {
        let version = next.get();
        next.set(version + 1);
        version
    })
}

fn note_fact_read(sym: Symbol, fact: Fact) {
    FACT_READS.with(|reads| {
        if let Some(reads) = reads.borrow_mut().last_mut() {
            reads.push((sym, fact));
        }
    });
}

/// Record, as read by every open [`with_fact_reads`], the names a kept answer read when it
/// was worked out — a reuse rests on them as the working-out did.
pub(super) fn note_fact_reads(names: &[(Symbol, Fact)]) {
    FACT_READS.with(|reads| {
        if let Some(reads) = reads.borrow_mut().last_mut() {
            reads.extend_from_slice(names);
        }
    });
}

/// The names the innermost open [`with_fact_reads`] has read so far, each once.
pub(super) fn fact_reads_so_far() -> Vec<(Symbol, Fact)> {
    let mut names = FACT_READS.with(|reads| reads.borrow().last().cloned().unwrap_or_default());
    names.sort_unstable();
    names.dedup();
    names
}

/// Run `work`, and say which names' fixpoint facts it read (see [`FileFacts::versions`]),
/// each once. An enclosing run reads them too.
pub(super) fn with_fact_reads<T>(work: impl FnOnce() -> T) -> (T, Vec<(Symbol, Fact)>) {
    // Closed on the way out, a panic included, so the stack never keeps a dead frame.
    struct Frame;
    impl Drop for Frame {
        fn drop(&mut self) {
            let names = FACT_READS.with(|reads| {
                let mut reads = reads.borrow_mut();
                let mut names = reads.pop().unwrap_or_default();
                names.sort_unstable();
                names.dedup();
                if let Some(outer) = reads.last_mut() {
                    outer.extend_from_slice(&names);
                }
                names
            });
            CLOSED_READS.with(|closed| *closed.borrow_mut() = names);
        }
    }
    FACT_READS.with(|reads| reads.borrow_mut().push(Vec::new()));
    let frame = Frame;
    let out = work();
    drop(frame);
    (
        out,
        CLOSED_READS.with(|closed| std::mem::take(&mut *closed.borrow_mut())),
    )
}

thread_local! {
    /// What the [`with_fact_reads`] that just closed read, for it to return.
    static CLOSED_READS: std::cell::RefCell<Vec<(Symbol, Fact)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The names whose entry differs between two versions of a per-name fact table.
fn moved_names<V: PartialEq>(
    before: &FastMap<Symbol, V>,
    after: &FastMap<Symbol, V>,
) -> Vec<Symbol> {
    let mut moved: Vec<Symbol> = after
        .iter()
        .filter(|(sym, value)| before.get(sym) != Some(*value))
        .map(|(&sym, _)| sym)
        .collect();
    moved.extend(
        before
            .keys()
            .filter(|sym| !after.contains_key(sym))
            .copied(),
    );
    moved
}

/// The FILE-level half of a [`Ctx`]: what a whole file's walk knows about the
/// file — its globals, declared and inferred signatures, the forms of its functions — as
/// opposed to what one SCOPE knows about its bindings. Behind an `Arc` so that extending a
/// scope (`bind`, `narrow`, a branch of an `if`) shares it by reference: before the split
/// every `Ctx::clone` deep-copied these ~20 maps — hundreds of `Sig`s, each a `Vec<Ty>` —
/// and a `perf` profile of the checker on `std/editor/buffer.blsp` read 70% of its time in
/// `Vec<Ty>::clone`, `RawTable<(Symbol, Sig)>::clone`, `Ty::drop` and the allocator
/// (ADR-340/341's fixpoints made the file's walk repeat, which multiplied the copies; the
/// copies were the cost). The between-pass mutators (`add_inferred_fn_sig`, …) go through
/// `Arc::make_mut`: in place when this is the only holder, a single copy otherwise — so the
/// value semantics are exactly the pre-split ones, only the sharing changed.
#[derive(Clone, Default)]
struct FileFacts {
    /// When each name's fixpoint facts last changed — its inferred signature or overloads,
    /// its derived parameters or count relations, its inferred value type, its declaration
    /// — as a [`next_fact_version`] stamp (absent: never written). A stamp is handed out
    /// once, so an equal stamp in any copy of these facts names the same value: what lets
    /// [`with_fact_reads`]' callers keep an answer while what it read stands still.
    versions: FastMap<(Symbol, Fact), u64>,
    /// The same for every other fact, as one stamp: those are written before inference,
    /// and a write to one during it retires every kept answer.
    shared_version: u64,
    /// Top-level names defined earlier in the same file (`def`/`defn`/
    /// `defmacro` accumulated by [`check_file`]). The file isn't being
    /// evaluated, so these aren't in `heap`'s global table — we track them
    /// here so a later form doesn't flag them as unbound.
    file_globals: FastSet<Symbol>,
    /// File-local `(defmacro name …)` names. A subset of `file_globals` tagged as
    /// *macros* specifically, so the walk can recognise a call whose head is a
    /// file-local macro it couldn't expand (single-file mode, or a macro defined
    /// inside a deferred `test`/`describe` thunk) and treat its argument syntax as
    /// opaque — a macro may quote its args, splice them into a binder, or `def` a
    /// symbol arg, so walking them as evaluated code would false-flag. Populated by
    /// [`collect_def_names`](super::walk::collect_def_names).
    file_macros: FastSet<Symbol>,
    /// File-local `def`/`defn` names whose value is a **variadic** `fn` (a `&`
    /// rest param). The declared `(sig …)` parser only builds fixed-arity sigs,
    /// so a sig on a variadic defn would otherwise yield a spurious *exact* arity
    /// (`Arity::exact(sig.params.len())`) and a false "wrong number of arguments"
    /// warning when called with more args. Recording the def site's real
    /// variadic-ness lets the arity check suppress the sig-derived exact arity —
    /// preserving the advisory no-false-positives rule. Populated by
    /// [`collect_def_names`](super::walk::collect_def_names).
    variadic_globals: FastSet<Symbol>,
    /// File-local `def`/`defn` names → the arity their **definition** admits, read
    /// off the def site's own parameter list ([`collect_def_names`](super::walk::collect_def_names)).
    /// The file isn't loaded while it is checked, so `sigs::arity_of` (which reads the
    /// global table) sees nothing for a same-file name — before this, a call to a function
    /// defined in the same file had **no arity check at all**, and a `(sig …)` that
    /// disagreed with the definition silently supplied a wrong one. Multi-arm closures
    /// store the interval hull (smallest min, largest max), exactly as `arity_of` does for
    /// a loaded closure: sound (over-accepting), never a false positive. Absent for a
    /// def whose value isn't a `fn` form, or whose parameter list the checker can't read
    /// (a destructuring binder) — the check then stays silent, as before.
    file_arity: FastMap<Symbol, Arity>,
    /// `(sig name (… -> …))` declarations — authoritative signatures the user
    /// wrote, read *first* by the call-checker (ahead of primitive/curated/
    /// inferred). Populated by [`check_file`]'s scan of the un-expanded forms.
    /// Slice 1 trusts these without runtime enforcement; slice 2 (the strong
    /// arrow) makes that trust sound. See `docs/type-annotations.md`.
    /// **Inferred** per-arm signatures for a same-file *multi-arm* function — the
    /// inferred counterpart of [`declared_overload`](Ctx::declared_overload). A
    /// multi-arm closure has no single `Sig`, so its callers' arguments went
    /// unchecked; each arm has one, and a call no arity-relevant arm accepts is a
    /// provable error. Populated by `check_file`'s same-file inference.
    inferred_overload: FastMap<Symbol, Vec<Sig>>,
    declared: FastMap<Symbol, Sig>,
    /// Declared names whose RESULT the declaration leaves open — `(T… -> _)`, what a typed
    /// parameter list without `-> TYPE` declares (ADR-420). They stay inference candidates,
    /// and the inferred result is written into the declaration.
    open_ret: FastSet<Symbol>,
    /// The property keywords a `(sig name … :pure :total)` declared in THIS file
    /// (ADR-351), keyed like `declared`; a loaded module's are read off the heap store.
    declared_props: FastMap<Symbol, Vec<Symbol>>,
    /// The `:total`-declared function whose body this scope is inside (ADR-351): a `match`
    /// failure reachable here that is not proven covered is reported against it.
    total_fn: Option<Symbol>,
    /// `(sig x T)` declarations for **value** names (non-arrow types) — `x : int`.
    /// The gradual-assignment check reads these to verify a `(def x <expr>)`
    /// assigns a value consistent with `T` (via [`GradualTy::consistent_with`]).
    /// Separate from [`declared`] (function arrow sigs); a name has at most one.
    declared_value_ty: FastMap<Symbol, Ty>,
    /// **Inferred** value types for undeclared globals defined exactly once by a
    /// `(def g <non-fn-expr>)` (Gap A, `docs/type-gating.md`). The type of the RHS,
    /// used as a *current-image* observation — always exposed as `dynamic_within`
    /// (the `∩` relation), never a precise `stat`, because a global is redefinable
    /// (a reload re-derives it; ADR-125). Read *after* [`declared_value_ty`], which
    /// is authoritative. Only populated for globals defined exactly once (a
    /// redefined global's type is ambiguous — it stays `dynamic()`).
    inferred_value_ty: FastMap<Symbol, Ty>,
    /// **Same-file inferred function signatures** — the sig the checker inferred for a
    /// `(defn …)` in *this* file, from its form (the file isn't loaded while it's checked, so
    /// `sigs::sig_of`'s loaded-closure inference can't see it). Populated by `check_file`'s
    /// fixpoint pass and read at a call site *after* a declared sig (which is authoritative),
    /// so a same-file caller gets the same checking a cross-module caller of a loaded function
    /// already got. Return-only for now (params-less), so it flows results without imposing
    /// argument constraints. Redefinable-global caution is the caller's (treated as an
    /// over-approximation, like the loaded-inferred sigs).
    inferred_fn_sig: FastMap<Symbol, Sig>,
    /// **Caller-derived parameter types** of this file's module-PRIVATE functions (the caller-derived parameter pass,
    /// ADR-341): per parameter, the union of what every call site in the file hands it —
    /// `None` for a position some site cannot type. A private function's callers are all in
    /// its file, so this is a sound binding for the walk of its body and for the return its
    /// same-file callers read. Absent for a function that escapes as a value, has no site,
    /// declares a sig, or is not a single plain-parameter arm.
    derived_params: FastMap<Symbol, Vec<Option<Ty>>>,
    /// **Caller-derived count relations** between a private function's parameters
    /// (ADR-350): `(n, xs)` pairs of positions such that EVERY call site hands `n` the
    /// count of what it hands `xs` — a caller's `(count codes)` or a `let`-bound count
    /// alias of it, and a self-call passing both through. Read as a count alias in the
    /// body, so `(< i n)` there bounds `(nth xs i)`. Absent (empty) for every function
    /// whose sites do not all say so.
    derived_count_aliases: FastMap<Symbol, Vec<(usize, usize)>>,
    /// The `(fn …)` FORM of each same-file, single-def, undeclared function (the same-file inference
    /// candidates) — what call-site specialization (`sigs::specialized_ret`) re-types under
    /// a call's argument types. The file isn't loaded while it is checked, so this is the
    /// only way its bodies are reachable; a loaded function's arms come from the heap.
    fn_forms: FastMap<Symbol, Value>,
    /// The un-expanded clauses of each same-file multi-clause `defn` (pattern or arity
    /// heads), keyed by the qualified name same-file inference records overloads under. The expanded
    /// tree of such a definition is one variadic `fn` over `%match` (ADR-226) and says
    /// nothing about what each clause takes; the clauses do, so specialization reads them.
    clause_arms: FastMap<Symbol, Vec<Value>>,
    /// The un-expanded clauses of each same-file **inline pattern-clause `fn` literal**
    /// (`(reduce xs '() (fn (((x y & acc) "+") …) ((acc val) …)))`), keyed by the printed
    /// form of its clause-HEAD list — the very list the match lowering embeds in its
    /// `(%match-error (quote :fn) … (quote heads))` raises, which is how the lowered
    /// variadic lambda a combinator hands to `callback_ret` finds its way back to the
    /// clauses it was lowered from. `None` marks a key two literals with *different*
    /// bodies share: ambiguous, so no answer (typing the wrong body would be worse than
    /// the flat one). The second `String` is the full printed clause list, for exactly
    /// that collision test.
    fn_literal_clauses: FastMap<String, Option<(Vec<(Vec<Value>, Vec<Value>)>, String)>>,
    /// User-declared sigs that contain type variables (`?A`) — the full
    /// [`SigWithVars`] for unification at call sites.  Populated alongside
    /// [`declared`] when the sig annotation has at least one `?`-symbol.
    /// `declared` always carries the flattened version (`?A` → `Ty::ANY`) so
    /// the arity-fallback path is unchanged; this table carries the richer form.
    declared_vars: FastMap<Symbol, SigWithVars>,
    /// User-declared sigs whose type-expr is an **overload** — `(and (int ->
    /// int) (bool -> bool))`, 2+ distinct arrows (ADR-116). Populated
    /// alongside [`declared`] instead of it (an overloaded sig has no single
    /// `Sig` — [`annot::parse_sig_decl`] can't produce one, since `Ty::as_arrow()`
    /// is `None` for a genuine overload). Read by [`resolve_overload_ret`] to
    /// give a call site the *matching arm's* return type instead of a flat
    /// fallback. See `docs/type-arrow-intersection.md`.
    declared_overloads: FastMap<Symbol, Vec<Sig>>,
    /// Known namespace prefixes — every `mod/` (the segment up to and including the
    /// last `/`) for which *some* `mod/<name>` global is loaded in the heap. Lets
    /// the unbound check stay silent on a qualified reference whose module we don't
    /// know (a module defined dynamically — `%load-string`, a required temp module —
    /// or in another file a single-file check didn't load): we can't prove such a
    /// name unbound. A typo in a *known* module (`mod/` present) is still flagged.
    /// `Arc` so per-scope `Ctx` clones don't copy the set. Populated by
    /// [`check_file`]; empty in fragment mode (so any qualified name is left alone).
    known_ns: Arc<HashSet<String>>,
    /// The prefixes (`mod/`) of this file's qualified references whose module is not
    /// loaded AND could not be: `require` would find no module of that name — no std
    /// module, no project or dependency source on the load path, no image section. Such a
    /// reference is a misspelt module (`net/http/post` for `http/post`), unbound at run
    /// time whatever else loads, so it is flagged where [`known_ns`](Self::known_ns) alone
    /// would stay silent. Probed once per file (`check::collect_file_scope`, through the
    /// prelude's `%module-findable?`); empty in fragment mode.
    absent_ns: Arc<FastSet<String>>,
    /// Names the top-level form currently being walked guards with an explicit
    /// `(bound? 'name)` test. Such a reference is *correct code for an image that
    /// doesn't define the name* — the whole point of the guard — so the unbound
    /// diagnostic must not fire on it. See [`is_bound_guarded`](Ctx::is_bound_guarded).
    /// Reset per top-level form by `check_file`, so the exemption is scoped to the
    /// function that actually does the guarding. `Arc` so per-scope clones stay cheap.
    bound_guarded: Arc<FastSet<Symbol>>,
}

/// What a `let`-bound test proves when its name is truthy (`then`) and when it is falsy
/// (`else_`): each a list of `(variable, type)` narrowings. See [`Ctx::cond_facts`].
#[derive(Clone, Default, Debug, PartialEq, Eq, Hash)]
pub(super) struct CondFacts {
    pub(super) then: Vec<(Symbol, Ty)>,
    pub(super) else_: Vec<(Symbol, Ty)>,
}

impl CondFacts {
    pub(super) fn is_empty(&self) -> bool {
        self.then.is_empty() && self.else_.is_empty()
    }

    /// These facts with every one about `sym` dropped.
    fn without(&self, sym: Symbol) -> CondFacts {
        let kept = |list: &[(Symbol, Ty)]| -> Vec<(Symbol, Ty)> {
            list.iter()
                .filter(|(target, _)| *target != sym)
                .cloned()
                .collect()
        };
        CondFacts {
            then: kept(&self.then),
            else_: kept(&self.else_),
        }
    }
}

/// A scope's variable types: a map shared with the scopes it was built from, plus the last
/// few changes made over it. Every `let` binds and every guard narrows, each in a fresh
/// scope; with the whole map copied on each, typing a body of N bindings copied N maps of
/// up to N entries (the largest single cost of checking b3d). Now a scope copies at most
/// [`RECENT_CHANGES`] entries, and the shared map is copied once per that many changes.
#[derive(Clone, Default)]
struct ScopeTypes {
    base: Arc<TypesBase>,
    /// Changes over `base`, one entry per name; `None` removes the name.
    recent: Arc<Vec<(Symbol, Option<Ty>)>>,
}

#[derive(Clone, Default)]
struct TypesBase {
    map: FastMap<Symbol, Ty>,
    /// The names `map` types as `never`, kept as the map changes so [`Ctx::is_dead`] asks
    /// the few changed entries, not every binding in scope.
    never: Vec<Symbol>,
}

/// How many changes a [`ScopeTypes`] keeps over its shared map before folding them in.
const RECENT_CHANGES: usize = 8;

impl ScopeTypes {
    fn recent_entry(&self, sym: Symbol) -> Option<&Option<Ty>> {
        self.recent
            .iter()
            .find(|(name, _)| *name == sym)
            .map(|(_, ty)| ty)
    }

    fn get(&self, sym: &Symbol) -> Option<&Ty> {
        match self.recent_entry(*sym) {
            Some(ty) => ty.as_ref(),
            None => self.base.map.get(sym),
        }
    }

    fn contains_key(&self, sym: &Symbol) -> bool {
        self.get(sym).is_some()
    }

    fn insert(&mut self, sym: Symbol, ty: Ty) {
        self.record(sym, Some(ty));
    }

    fn remove(&mut self, sym: &Symbol) {
        if self.contains_key(sym) {
            self.record(*sym, None);
        }
    }

    fn record(&mut self, sym: Symbol, ty: Option<Ty>) {
        let recent = Arc::make_mut(&mut self.recent);
        match recent.iter_mut().find(|(name, _)| *name == sym) {
            Some(entry) => entry.1 = ty,
            None => recent.push((sym, ty)),
        }
        if recent.len() > RECENT_CHANGES {
            self.fold();
        }
    }

    /// Fold the recent changes into the shared map (copying it if another scope holds it).
    fn fold(&mut self) {
        let recent = std::mem::take(Arc::make_mut(&mut self.recent));
        let base = Arc::make_mut(&mut self.base);
        for (sym, ty) in recent {
            base.never.retain(|name| *name != sym);
            match ty {
                Some(ty) => {
                    if ty.is_never() {
                        base.never.push(sym);
                    }
                    base.map.insert(sym, ty);
                }
                None => {
                    base.map.remove(&sym);
                }
            }
        }
    }

    /// Every name in scope with its type.
    fn iter(&self) -> impl Iterator<Item = (Symbol, &Ty)> {
        let shared = self
            .base
            .map
            .iter()
            .filter(|(sym, _)| self.recent_entry(**sym).is_none())
            .map(|(sym, ty)| (*sym, ty));
        let changed = self
            .recent
            .iter()
            .filter_map(|(sym, ty)| ty.as_ref().map(|ty| (*sym, ty)));
        shared.chain(changed)
    }

    /// Does some name in scope have type `never`?
    fn any_never(&self) -> bool {
        self.recent
            .iter()
            .any(|(_, ty)| ty.as_ref().is_some_and(Ty::is_never))
            || self
                .base
                .never
                .iter()
                .any(|sym| self.recent_entry(*sym).is_none())
    }

    /// Is this the very scope map `other` is — no change made over the other?
    fn same_as(&self, other: &ScopeTypes) -> bool {
        Arc::ptr_eq(&self.base, &other.base) && Arc::ptr_eq(&self.recent, &other.recent)
    }
}

/// Remove `key` from a copy-on-write scope map, copying the map only when it holds the key:
/// a scope shares its parent's maps until it changes one, and `bind` clears its name from
/// a dozen maps that rarely hold it.
fn cow_remove<K: std::hash::Hash + Eq + Clone, V: Clone>(
    map: &mut Arc<FastMap<K, V>>,
    key: &K,
) -> Option<V> {
    if map.contains_key(key) {
        Arc::make_mut(map).remove(key)
    } else {
        None
    }
}

/// Keep the entries of a copy-on-write scope map that `keep` accepts, copying the map only
/// when one is dropped.
fn cow_retain<K: std::hash::Hash + Eq + Clone, V: Clone>(
    map: &mut Arc<FastMap<K, V>>,
    mut keep: impl FnMut(&K, &V) -> bool,
) {
    if map.iter().any(|(key, value)| !keep(key, value)) {
        Arc::make_mut(map).retain(|key, value| keep(key, value));
    }
}

/// A `fn` literal bound by a `let`, with what its call-site signature is worked out from
/// (`sigs::let_fn_sig`). Worked out when a call asks: only the walk does, and every pass
/// that reads the `let` binds the name.
pub(super) struct LetLambda {
    pub(super) form: crate::core::value::Value,
    /// The arrow the name was bound to.
    pub(super) arrow: Option<Ty>,
    /// The scope the literal stands in, its own name included.
    pub(super) scope: Ctx,
    pub(super) sig: std::sync::OnceLock<Option<Sig>>,
}

#[derive(Clone, Default)]
pub(super) struct Ctx {
    /// See [`CtxId`].
    id: CtxId,
    /// Strict mode (`nest check --strict`): a dynamic value with a PRECISE bound is
    /// checked by inclusion, not overlap — see [`crate::types::GradualTy::consistent_with_mode`].
    strict_mode: bool,
    /// Lint categories suppressed in the current subtree (a `(check-allow …)`
    /// scope, ORed as we descend). `0` = nothing suppressed (the common case).
    suppressed: u16,
    /// Ability facts for the file (op-fn symbols → `(ability, op)`, and the covered
    /// impls) — set once at the file level so `check_into` can flag an ability op applied
    /// to a record-typed value with no impl. `None` in a file with no `defability`.
    /// Shared (`Arc`) so cloning `Ctx` as the walk descends stays cheap.
    ability: Option<std::sync::Arc<super::protocol::AbilityInfo>>,
    /// The file's facts about abilities that dispatch on several arguments — set
    /// once at the file level so `check_into` can flag a generic call whose args' identities
    /// come from *inference* (a record-typed variable), complementing the syntactic pass.
    /// `None` in a file with no such op. Shared (`Arc`) so cloning `Ctx` stays cheap.
    joint: Option<std::sync::Arc<super::protocol::JointDispatch>>,
    /// The function whose signature is being **inferred** (`sigs::infer_sig`), if any. A call
    /// to it with no result worked out yet is ⊥, and each round of the ascent reads the last
    /// one's answer. `None` outside return inference. (Set only on the return-inference
    /// `Ctx`, never the file walk.)
    inferring_self: Option<Symbol>,
    types: ScopeTypes,
    /// **Path narrowings** — the type of a *compound path* asserted by an
    /// enclosing guard, keyed by a base symbol plus a chain of [`PathKey`]s
    /// (keyword fields and/or fixed indices). Occurrence typing through
    /// (possibly nested) field / index access: `(if (int? (get r :age)) …)`
    /// records `(r, [Field :age]) → int`, and `(if (int? (nth (get cfg :items) 0)) …)`
    /// records `(cfg, [Field :items, Index 0]) → int`, for the then-branch. Sound
    /// because Brood is immutable — neither the base nor the pure access chain can
    /// change between the guard and a use, so the assertion holds. Consulted by
    /// `guards::expr_ty`'s path lookup; empty in the common (no-guard) case.
    path_types: Arc<FastMap<(Symbol, Vec<PathKey>), Ty>>,
    /// `bound-name → the guard its value states`: a `let`-stored guard result, biconditional
    /// — or `then_only` for a `when`-shaped binding, `(let (s (if k E nil)) …)`, whose truthy
    /// value proves `k` truthy and whose falsy value proves nothing (`E` may be nil).
    guards: Arc<FastMap<Symbol, Guard>>,
    /// **Test results bound to a name** (ADR-725): `name → what a truthy / falsy `name`
    /// proves`, for a `let` whose right-hand side is a test of any shape — `(let (ok (and
    /// (string? x) (int? w))) (if ok …))` narrows `x` and `w` in the then-branch, where a
    /// single-variable [`Ctx::guard`] alias cannot say it. Read off the test's own branch
    /// scopes when the binding is made; sound under immutability, as the guard aliases are,
    /// and dropped for a target the moment it is rebound.
    cond_facts: Arc<FastMap<Symbol, Arc<CondFacts>>>,
    /// **Count aliases** (ADR-350): `n → xs` for a `(let (n (count xs)) …)`, so a guard on
    /// `n` — `(>= n 4)`, `(< i n)` — is a fact about `xs`'s length and about `i` as an
    /// index of `xs`. Sound under immutability: `xs` never changes, so `n` is its count
    /// for the whole scope. `bind` on either name drops it.
    count_aliases: Arc<FastMap<Symbol, Symbol>>,
    /// **Index bounds** (ADR-350): `i → {xs → k}` when a guard
    /// established `i + k < (count xs)` on this path — the relational fact `(nth xs i)`
    /// reads (with `i ≥ 0` from its interval) to drop the `nil` arm. `bind` on either name
    /// drops it.
    ///
    /// `k` is the **largest** offset proved below the count, and every smaller one follows:
    /// from `i + k < n` and `b ≤ k` comes `i + b ≤ i + k < n`. That is what lets
    /// `(and (<= (+ i 10) n) … (nth s (+ i 4)))` — `std/json.blsp`'s `\uXXXX` escape scan —
    /// read an element rather than `nil | element`. The plain `i < (count xs)` is `k = 0`,
    /// so the original rule is the offset rule at zero (C12).
    index_bounds: Arc<FastMap<Symbol, HashMap<Symbol, i64>>>,
    /// **Let-binding aliases.** `(let (a b) …)` aliases `a` and `b` — they
    /// name the same value through the scope, so narrowing either propagates
    /// to the other. Stored as an undirected adjacency map (each name maps
    /// to its co-equivalent set), so `narrow` BFSes the equivalence class
    /// and tightens every member. Brood is immutable, so the relation is
    /// sound for the binding's extent; `bind` (shadow) disconnects the name
    /// from every neighbour to prevent stale aliasing across re-bindings.
    aliases: Arc<FastMap<Symbol, HashSet<Symbol>>>,
    /// **Path aliases.** `(let (el (%vector-ref m 0)) …)` — the `match` compiler's shape —
    /// names the PATH `m[0]`, so a guard on `el` is a guard on the path: `(%eq el :ok)`
    /// retains the tuple alternatives of `m` whose first position admits `:ok`, and the
    /// clause's `(%vector-ref m 1)` then reads the `:ok` shape's second position, not the
    /// union over every arm. Sound under immutability, as `aliases` is; `bind` on either
    /// name drops it.
    path_aliases: Arc<FastMap<Symbol, (Symbol, Vec<PathKey>)>>,
    /// Every locally-bound name in scope — fn/lambda params and let bindings.
    /// Distinct from `types`: a fn-param has *no known type* (`ANY` by default)
    /// but is *in scope*, so it must not be flagged unbound. `types` records
    /// narrowings on top; `locals` records existence.
    locals: Arc<FastSet<Symbol>>,
    /// A `let`-bound name whose RHS is a `fn` LITERAL → the call-site signature
    /// `sigs::let_bound_lambda_sig` derived from that literal (parameter domains + result).
    /// Scoped like every binding: `bind` on the name drops it, and the scope clone the
    /// `let` body is walked in is discarded with the body.
    let_lambdas: Arc<FastMap<Symbol, Arc<LetLambda>>>,
    /// What each `let`-bound name in scope was bound to, for
    /// [`explain`](super::explain); empty unless findings are explained. Typing never reads it,
    /// so it is no [`ScopeStep`].
    origins: Arc<FastMap<Symbol, Value>>,
    /// Whether a `let`-bound `fn` literal in this scope is typed by its own arrow, its
    /// parameters not derived from its callers (see [`Ctx::with_literals_underived`]).
    literals_underived: bool,
    /// Parameters bound to a CALLER-DERIVED type in the walk of a private body (the caller-derived parameter pass).
    /// Such a binding is for checking the body's uses, not for judging its guards: a
    /// defensive `(nil? x)` the in-file callers never exercise is not "never true" in the
    /// sense the impossible-predicate lint reports — the author wrote it for the callers
    /// that are not here yet. A name bound to anything read or computed from one — a field, an
    /// element, `(count xs)` — is marked with it (KI-430, KI-457), and each mark holds what
    /// the name's type is for ANY caller, `None` where that is unknown. Dropped by `bind` (a
    /// shadow), like every binding fact.
    derived_locals: Arc<FastMap<Symbol, Option<Ty>>>,
    /// Is a global the program sets as it runs unknown here, whatever it starts as? See
    /// [`Ctx::with_nothing_assumed`].
    settings_unknown: bool,
    /// The function whose body this scope is in, when its parameters are unknown, with
    /// each parameter's body DEMAND — the induction hypothesis a self-call's arguments are
    /// typed under (see [`Ctx::under_self_demands`]). Dropped per parameter by `bind`.
    self_demands: Option<Arc<(Symbol, Vec<(Symbol, Ty)>)>>,
    /// Parameters whose type was **seeded from the enclosing function's `(sig …)`
    /// declaration** — the subset of `types` we trust enough to flag a *dead
    /// clause* on. A guard that narrows one of these to the empty type means a
    /// `match`/`cond` clause can never run (the declared type is incompatible
    /// with the pattern). Gating on this set is what keeps the dead-clause lint
    /// free of false positives: a literal scrutinee or a compiler-generated guard
    /// (destructure / `match` lowering) never involves a sig-typed param, so it
    /// is never flagged. Shadowing removes a name (see [`bind`](Ctx::bind)).
    ///
    /// A `Vec` in binding order, not a set (B8): `newly_dead_binding` names
    /// the FIRST one a guard killed, and a guard can kill two at once through an alias
    /// — from a set, which one the warning named was hash order.
    sig_params: Vec<Symbol>,
    /// **Surface `let`-locals eligible for the dead-clause lint** — the broadening
    /// of that lint past sig-typed params. A `let`-bound local qualifies only when
    /// its RHS has a **precise** (`GradualTy.dynamic == false`) type — a literal or
    /// integer-closed expression, never a call-result or redefinable-global
    /// reference (those are `dynamic`, so a "dead" conclusion could be invalidated
    /// by a reload — excluding them keeps the lint reload-safe) — and its name is
    /// **surface** (not a gensym temp from macro expansion) with a source position.
    /// A local is immutable within its scope, so an over-approximated-but-precise
    /// type narrowed to `never` by a guard proves the branch dead, exactly as a
    /// sig-param does. Shadowing removes a name (see [`bind`](Ctx::bind)). Binding
    /// order, for the same reason as `sig_params`.
    dead_clause_locals: Vec<Symbol>,
    /// Whether to flag *operand / value-slot* unbound symbols (a bare symbol in
    /// an evaluated argument or a `def`/`let`/`if` value position). On only when
    /// checking a **complete file** ([`check_file`]): there every top-level def
    /// is in `file_globals` and the project image is loaded, so an unresolved
    /// operand is genuinely unbound. Off for a bare fragment ([`check_form`] /
    /// the `(check 'form)` builtin / REPL snippets), where a free variable is
    /// legitimately ambiguous (a surrounding-scope or REPL global), so flagging
    /// it would be a false positive. Call *heads* are flagged in both modes —
    /// an unbound callee is reliably a real error. Threads through every cloned
    /// sub-scope.
    check_operands: bool,
    /// The file-level half — shared by reference across every scope derived from one walk's
    /// root; see [`FileFacts`].
    file: Arc<FileFacts>,
}

impl Ctx {
    /// The file-level half for mutation — in place while this scope is its only holder, a
    /// single copy otherwise (`Arc::make_mut`), which keeps the pre-split value semantics.
    fn file_mut(&mut self) -> &mut FileFacts {
        self.id = CtxId::fresh();
        let facts = Arc::make_mut(&mut self.file);
        facts.shared_version = next_fact_version();
        facts
    }
    /// The file-level half for writing one name's fixpoint facts (see
    /// [`FileFacts::versions`]): stamps that name, and nothing else.
    fn file_mut_for(&mut self, sym: Symbol, fact: Fact) -> &mut FileFacts {
        self.id = CtxId::fresh();
        let facts = Arc::make_mut(&mut self.file);
        facts.versions.insert((sym, fact), next_fact_version());
        facts
    }
    /// When `sym`'s `fact` last changed (see [`FileFacts::versions`]).
    pub(super) fn fact_version(&self, read: (Symbol, Fact)) -> u64 {
        self.file.versions.get(&read).copied().unwrap_or(0)
    }
    /// When any other file fact last changed (see [`FileFacts::shared_version`]).
    pub(super) fn shared_fact_version(&self) -> u64 {
        self.file.shared_version
    }
    /// A scope for typing a NAMED function's body for one call (call-site specialization):
    /// this file's facts and the walk's settings — strict mode, suppressed lints, ability
    /// and joint-dispatch facts, operand checks — and none of this scope's bindings,
    /// narrowings or demands. The body sees its own parameters and the globals, as it does
    /// when it runs, never its caller's locals: a caller's parameter named `first` turned
    /// the callee's `(first xs)` into a call of that parameter. Its answer is memoized by
    /// `(name, argument types)` alone, so it may depend on nothing else.
    pub(super) fn body_scope(&self) -> Ctx {
        Ctx {
            strict_mode: self.strict_mode,
            suppressed: self.suppressed,
            ability: self.ability.clone(),
            joint: self.joint.clone(),
            check_operands: self.check_operands,
            file: self.file.clone(),
            ..Ctx::default()
        }
    }
    /// This scope's local bindings over `other`'s file-level facts — a scope captured in
    /// an earlier derivation round (`sigs::SiteCache`) read against the returns and
    /// derived parameters as they stand now.
    pub(super) fn with_file_of(&self, other: &Ctx) -> Ctx {
        Ctx {
            id: CtxId::fresh(),
            file: other.file.clone(),
            ..self.clone()
        }
    }
    /// The locally-known type for `sym`, or `None` if it isn't tracked.
    pub(super) fn get(&self, sym: Symbol) -> Option<Ty> {
        self.types.get(&sym).cloned()
    }
    /// The guard (variable + asserted type) `sym` was bound to, if any.
    pub(super) fn guard(&self, sym: Symbol) -> Option<Guard> {
        self.guards.get(&sym).cloned()
    }
    /// Is `sym` in scope here? — a local binder (fn-param or let), a recorded
    /// narrowing, guard alias, or let-binding alias, or an accumulated
    /// file-global. Bindings in the surrounding heap (prelude, builtins,
    /// earlier-defined globals in a real runtime) are checked separately by
    /// the caller — this is the *local* view only.
    pub(super) fn is_local(&self, sym: Symbol) -> bool {
        self.locals.contains(&sym)
            || self.types.contains_key(&sym)
            || self.guards.contains_key(&sym)
            || self.aliases.contains_key(&sym)
            || self.file.file_globals.contains(&sym)
    }
    /// Is `sym` a `def`/`defn`/`defdyn`-defined **file-global** (as opposed to a
    /// lexical binder)? Used by the unused-`let` lint to tell a deliberate shadow
    /// of a file-global (`(let (*dt* 5) …)`) from a genuine leftover.
    pub(super) fn is_file_global(&self, sym: Symbol) -> bool {
        self.file.file_globals.contains(&sym)
    }
    /// Does a lexical binder spelled `sym` shadow one of this file's globals, under the
    /// bare spelling or the module-qualified one a `def` head inside the module binds
    /// (`*dt*` → `mod/*dt*`; a module's `defdyn` is one since ADR-722)?
    pub(super) fn shadows_file_global(&self, heap: &crate::core::heap::Heap, sym: Symbol) -> bool {
        use crate::core::value::{intern, symbol_name_ref};
        self.is_file_global(sym)
            || heap.compile_ns().is_some_and(|ns| {
                let spelling = symbol_name_ref(sym);
                !spelling.contains('/')
                    && self.is_file_global(intern(&format!("{}/{spelling}", symbol_name_ref(ns))))
            })
    }
    /// A copy of this ctx with the given lint categories additionally suppressed
    /// (a `(check-allow …)` scope entered). ORs into any already-suppressed set.
    /// The file's ability facts, if any (`None` unless `set_ability` ran at file level).
    pub(super) fn ability(&self) -> Option<&super::protocol::AbilityInfo> {
        self.ability.as_deref()
    }

    /// Install the file's ability facts (once, at the top of file checking).
    pub(super) fn set_ability(&mut self, info: std::sync::Arc<super::protocol::AbilityInfo>) {
        self.id = CtxId::fresh();
        self.ability = Some(info);
    }

    /// The file's joint-dispatch facts, if any (`None` unless `set_joint` ran at file level).
    pub(super) fn joint(&self) -> Option<&super::protocol::JointDispatch> {
        self.joint.as_deref()
    }

    /// Install the file's joint-dispatch facts (once, at the top of file checking).
    pub(super) fn set_joint(&mut self, info: std::sync::Arc<super::protocol::JointDispatch>) {
        self.id = CtxId::fresh();
        self.joint = Some(info);
    }

    /// This object's identity (see [`CtxId`]).
    pub(super) fn id(&self) -> u64 {
        self.id.0
    }

    /// A clone marked as inferring `sym`'s signature (see the `inferring_self` field).
    pub(super) fn with_inferring_self(&self, sym: Symbol) -> Ctx {
        let mut c = self.clone();
        c.inferring_self = Some(sym);
        c.id = self.id.after(ScopeStep::Inferring(Some(sym)));
        c
    }
    /// This scope, inferring nobody's signature.
    pub(super) fn without_inferring_self(&self) -> Ctx {
        let mut c = self.clone();
        if c.inferring_self.take().is_some() {
            c.id = self.id.after(ScopeStep::Inferring(None));
        }
        c
    }
    /// The function whose signature is being inferred, if this `Ctx` is a return-inference one.
    pub(super) fn inferring_self(&self) -> Option<Symbol> {
        self.inferring_self
    }

    /// Whether strict mode is on for this check — see [`Ctx::strict`].
    pub(super) fn strict(&self) -> bool {
        self.strict_mode
    }

    /// Turn strict mode on or off (set once, at the root of a file check).
    pub(super) fn set_strict(&mut self, on: bool) {
        self.id = CtxId::fresh();
        self.strict_mode = on;
    }

    pub(super) fn with_suppressed(&self, mask: u16) -> Ctx {
        let mut c = self.clone();
        c.suppressed |= mask;
        c
    }
    /// Is any category in `mask` currently suppressed by an enclosing
    /// `(check-allow …)`? Checked by a lint before emitting a warning.
    pub(super) fn is_suppressed(&self, mask: u16) -> bool {
        self.suppressed & mask != 0
    }
    /// Is `sym` a genuine *lexical* binder in scope — a fn/lambda/defn param or a
    /// `let`/`letrec` name (the `locals` set), as opposed to a guard-narrowed free
    /// variable or an accumulated file-global? A lexical local can never be a
    /// macro, so a call with such a head evaluates its arguments — which is what
    /// the operand-unbound check needs to know (`evaluates_args` in `walk`).
    pub(super) fn is_lexical_local(&self, sym: Symbol) -> bool {
        self.locals.contains(&sym)
    }
    /// **Narrow** `sym` to the intersection with `ty` (a guard refinement —
    /// the same lexical variable in the same scope getting tighter). The
    /// caller already knows `sym` lives in this scope (e.g. it's a free
    /// variable inside an `if`'s branch); for an unknown one we treat the
    /// prior as `ANY`, so the intersection is just `ty`.
    ///
    /// **Alias propagation.** If `sym` is an alias for another local (via
    /// `(let (sym other) …)`), narrowing `sym` also narrows `other`, and
    /// recursively any further alias chain. That's how a narrowing on
    /// `match`'s internal scrutinee `m__28` reaches the user-visible variable
    /// `x` the `let` bound it to.
    pub(super) fn narrow(&self, sym: Symbol, ty: Ty) -> Ctx {
        let mut c = self.clone();
        let reached = c.narrow_chain(sym, ty.clone());
        // A narrowing of a path's ALIAS is a narrowing of the path — and, for an index
        // position, of the base's positional alternatives (`narrow_path`'s retention).
        // Every name the chain reached counts, not only `sym`: the pattern matcher binds a
        // destructured `tag` as `(let (el (%vector-ref g 0)) (let (tag el) …))`, so a guard
        // on `tag` reaches the path only through its alias `el`.
        let mut paths: Vec<(Symbol, Vec<PathKey>)> = reached
            .iter()
            .filter_map(|s| c.path_aliases.get(s).cloned())
            .collect();
        // Report order, not hash order (B8): the narrowing composes the same either way,
        // but a deterministic walk keeps two runs of the check byte-identical.
        paths.sort_by_key(|(base, keys)| (crate::core::value::symbol_name(*base), keys.len()));
        paths.dedup();
        for (base, keys) in paths {
            c = c.narrow_path(base, keys, ty.clone());
        }
        // A narrowing of `n` where `n` is `(count xs)` is a narrowing of `xs`'s LENGTH
        // (ADR-350): `(>= n 4)` proves `xs` has at least four elements — and no `nil`,
        // when the interval excludes 0.
        if let Some(xs) = c.count_aliases.get(&sym).copied()
            && let Some(r) = ty.int_range()
            && !r.is_all()
        {
            let base = if crate::types::Range::subset(crate::types::Range::point(0), r) {
                Ty::ANY
            } else {
                Ty::ANY.difference(Ty::of(Tag::Nil))
            };
            c.narrow_chain(xs, base.with_len(r));
        }
        c.id = self.id.after(ScopeStep::Narrow(sym, ty));
        c
    }
    /// Narrow the compound path `base.keys…` (a field/index access chain) to
    /// `prior ∩ ty` for the returned scope — occurrence typing under a guard.
    /// Keyed by `(base, keys)`; intersects with any prior narrowing so nested
    /// guards compose. Sound only because Brood values are immutable (see
    /// `path_types`).
    pub(super) fn narrow_path(&self, base: Symbol, keys: Vec<PathKey>, ty: Ty) -> Ctx {
        let mut c = self.clone();
        c.id = self
            .id
            .after(ScopeStep::NarrowPath(base, keys.clone(), ty.clone()));
        let prior = c
            .path_types
            .get(&(base, keys.clone()))
            .cloned()
            .unwrap_or(Ty::ANY);
        let known = prior.intersect(ty);
        // A guard on ONE position rules out every positional alternative of the base whose
        // element there cannot be what the guard established (ADR-350): under
        // `(= (nth r 0) :error)` a `(tuple :ok T)` is not `r`, in the then-branch; under its
        // negation the `(tuple :error string)` is not. Sound in both branches — a
        // positional shape's read at `k` is its element there, or `nil` past its end — and
        // it is what lets the whole value `r` (returned, or passed on) carry the dispatch,
        // not only the reads of that position. A term without a positional shape is kept.
        if let [PathKey::Index(k)] = keys.as_slice()
            && let Some(base_ty) = c.types.get(&base).cloned()
        {
            let retained = base_ty.retain_terms(|term| match term.positional_elems() {
                Some(elems) => {
                    let at = elems.get(*k).cloned().unwrap_or(Ty::of(Tag::Nil));
                    !at.is_disjoint(&known)
                }
                None => true,
            });
            // A binder already holding ANOTHER position of the base — `v` in
            // `(let ([tag v] r) (if (= tag :ok) … v …))` — was bound before the guard,
            // from the union over every alternative. The alternatives the guard kept say
            // what that position holds now, so narrow it to that. Read
            // only when every kept term answers the position; a term that does not
            // (`element_at_over_union` → `None`) leaves the binder as it was.
            let siblings: Vec<(Symbol, usize)> = c
                .path_aliases
                .iter()
                .filter_map(|(alias, (b, ks))| match ks.as_slice() {
                    [PathKey::Index(j)] if *b == base && j != k => Some((*alias, *j)),
                    _ => None,
                })
                .collect();
            for (alias, j) in siblings {
                if let Some(at) = retained.element_at_over_union(Some(j)) {
                    c.narrow_chain(alias, at);
                }
            }
            c.types.insert(base, retained);
        }
        // …and a guard on one FIELD rules out every CLOSED record alternative whose read
        // of that field cannot be what the guard established: under `(if (:ok r) …)` over
        // `(or (record :ok int) (record :error string))` the `:error` record reads `nil`
        // there, so it is not `r` in the then-branch, and the `:ok` record (whose `:ok` is
        // a required `int`, never falsy) is not `r` in the else-branch — where `(:error r)`
        // is then a `string`, not `nil | string`. A field the shape does not
        // declare reads `nil` only where no `Lookup` impl can answer the miss, so a
        // `defrecord` value (one carrying `:__id__`) keeps its alternative for an
        // undeclared field; an OPEN shape is kept likewise. An optional field may be absent.
        if let [PathKey::Field(field)] = keys.as_slice()
            && let Some(base_ty) = c.types.get(&base).cloned()
        {
            let identity = crate::core::value::intern("__id__");
            let retained = base_ty.retain_terms(|term| {
                if term.record_is_open() != Some(false) {
                    return true;
                }
                let Some(fields) = term.record_fields() else {
                    return true;
                };
                let read = match fields.get(field) {
                    Some((ty, true)) => ty.clone(),
                    Some((ty, false)) => ty.clone().union(Ty::of(Tag::Nil)),
                    None if fields.contains_key(&identity) => return true,
                    None => Ty::of(Tag::Nil),
                };
                !read.is_disjoint(&known)
            });
            // Selecting among alternatives only: a guard that rules out EVERY one is
            // about a branch the shape says cannot run, which is the dead-clause
            // lint's question, not a narrowing's.
            if !retained.is_never() {
                c.types.insert(base, retained);
            }
        }
        // A name BOUND to this very path — `foo` in `(let (foo (get m :foo)) (if (int? (get
        // m :foo)) … foo …))` — is the same value (immutability), so it narrows with the
        // path (ADR-725). The other direction — a guard on `foo` narrowing the path — is
        // `narrow`'s path-alias step.
        let bound_here: Vec<Symbol> = c
            .path_aliases
            .iter()
            .filter(|(_, (alias_base, ks))| *alias_base == base && *ks == keys)
            .map(|(alias, _)| *alias)
            .collect();
        for alias in bound_here {
            c.narrow_chain(alias, known.clone());
        }
        Arc::make_mut(&mut c.path_types).insert((base, keys), known);
        c
    }
    /// The narrowed type of the path `base.keys…`, if a guard asserted one.
    pub(super) fn path_ty(&self, base: Symbol, keys: &[PathKey]) -> Option<Ty> {
        self.path_types.get(&(base, keys.to_vec())).cloned()
    }
    /// This scope with the narrowing of one path forgotten — what `expr_ty` reads a
    /// narrowed path's STRUCTURAL type in, so the two can be intersected.
    pub(super) fn without_path(&self, base: Symbol, keys: &[PathKey]) -> Ctx {
        let mut c = self.clone();
        Arc::make_mut(&mut c.path_types).remove(&(base, keys.to_vec()));
        c.id = self.id.after(ScopeStep::WithoutPath(base, keys.to_vec()));
        c
    }
    /// In-place narrow over the equivalence class of `sym` — BFS through the
    /// alias graph, intersecting `ty` into each visited name's type. A
    /// `visited` set caps each name at one narrow so a cycle (the
    /// always-present bidirectional edge) terminates cleanly.
    /// Returns every name the narrowing reached — `sym` and its let-alias chain.
    fn narrow_chain(&mut self, sym: Symbol, ty: Ty) -> FastSet<Symbol> {
        let mut visited = FastSet::default();
        let mut queue = vec![sym];
        while let Some(s) = queue.pop() {
            if !visited.insert(s) {
                continue;
            }
            let prior = self.types.get(&s).cloned().unwrap_or(Ty::ANY);
            self.types.insert(s, prior.intersect(ty.clone()));
            if let Some(neighbours) = self.aliases.get(&s) {
                for &n in neighbours {
                    if !visited.contains(&n) {
                        queue.push(n);
                    }
                }
            }
        }
        visited
    }
    /// **Bind** `sym` to `ty`, overwriting any prior entry — a fresh let-bound
    /// or fn-param variable shadows the outer. `None` clears the type entry so
    /// a shadowing binding of unknown type doesn't keep an outer narrowing
    /// (but the name is still in scope via `locals`, so an unbound check
    /// doesn't fire on it). Disconnects `sym` from the alias graph entirely
    /// — removes its bin and also removes it from every neighbour's bin —
    /// so a fresh binding doesn't inherit aliases through stale back-edges.
    /// Consumes the scope, so a loop of binds pays no clone per binding; a caller
    /// binding from a borrowed scope clones it once first.
    pub(super) fn bind(self, sym: Symbol, ty: Option<Ty>) -> Ctx {
        let mut c = self;
        c.id = c.id.after(ScopeStep::Bind(sym, ty.clone()));
        match ty {
            Some(t) => {
                c.types.insert(sym, t);
            }
            None => {
                c.types.remove(&sym);
            }
        }
        if !c.locals.contains(&sym) {
            Arc::make_mut(&mut c.locals).insert(sym);
        }
        // A guard alias is about the binding its target named WHEN it was recorded: one
        // keyed by `sym` is stale, and so is one whose TARGET is `sym` — under
        // `(let (ok (int? x)) (let (x "s") (if ok …)))` the `ok` says nothing about the
        // new `x` (narrowing it would read a live branch as dead).
        cow_retain(&mut c.guards, |name, g| *name != sym && g.sym != sym);
        // …and the same for a bound test's facts: the name's own, and every fact about the
        // rebound variable.
        cow_remove(&mut c.cond_facts, &sym);
        if c.cond_facts.values().any(|facts| {
            facts
                .then
                .iter()
                .chain(&facts.else_)
                .any(|(target, _)| *target == sym)
        }) {
            for facts in Arc::make_mut(&mut c.cond_facts).values_mut() {
                *facts = Arc::new(facts.without(sym));
            }
            cow_retain(&mut c.cond_facts, |_, f| !f.is_empty());
        }
        cow_retain(&mut c.count_aliases, |n, xs| *n != sym && *xs != sym);
        cow_remove(&mut c.index_bounds, &sym);
        if c.index_bounds
            .values()
            .any(|bounded| bounded.contains_key(&sym))
        {
            for bounded in Arc::make_mut(&mut c.index_bounds).values_mut() {
                bounded.remove(&sym);
            }
        }
        // A fresh binding of `sym` invalidates any `(get sym :k)` path narrowing —
        // the new value is unrelated to whatever a prior guard asserted.
        cow_retain(&mut c.path_types, |(base, _), _| *base != sym);
        cow_retain(&mut c.path_aliases, |name, (base, _)| {
            *name != sym && *base != sym
        });
        // A fresh binding shadows the sig-typed param / dead-clause local of the
        // same name — the new binding's type is unrelated, so it must not drive
        // the dead-clause lint.
        c.sig_params.retain(|p| *p != sym);
        cow_remove(&mut c.let_lambdas, &sym);
        cow_remove(&mut c.origins, &sym);
        cow_remove(&mut c.derived_locals, &sym);
        if let Some(hypothesis) = &c.self_demands
            && hypothesis.1.iter().any(|(param, _)| *param == sym)
        {
            let (name, params) = &**hypothesis;
            let kept = params.iter().filter(|(param, _)| *param != sym).cloned();
            c.self_demands = Some(Arc::new((*name, kept.collect())));
        }
        c.dead_clause_locals.retain(|p| *p != sym);
        if let Some(neighbours) = cow_remove(&mut c.aliases, &sym) {
            for n in neighbours {
                if let Some(set) = Arc::make_mut(&mut c.aliases).get_mut(&n) {
                    set.remove(&sym);
                }
            }
        }
        c
    }
    /// What `sym` was bound to, when findings are explained.
    pub(super) fn origin(&self, sym: Symbol) -> Option<Value> {
        self.origins.get(&sym).copied()
    }
    pub(super) fn note_origin(&mut self, sym: Symbol, value: Value) {
        Arc::make_mut(&mut self.origins).insert(sym, value);
    }
    pub(super) fn without_origin(&self, sym: Symbol) -> Ctx {
        let mut c = self.clone();
        cow_remove(&mut c.origins, &sym);
        c
    }
    /// Record that `sym` was let-bound to the result of the test `guard` reads — so a later
    /// `(if sym then else)` narrows its variable accordingly. Self-aliasing (`(let (x (int?
    /// x)) …)` would shadow the outer `x` the guard means to narrow) is rejected.
    pub(super) fn add_guard(&self, sym: Symbol, guard: Guard) -> Ctx {
        if sym == guard.sym {
            return self.clone();
        }
        let mut scope = self.clone();
        scope.id = self.id.after(ScopeStep::Guard(sym, guard.clone()));
        Arc::make_mut(&mut scope.guards).insert(sym, guard);
        scope
    }
    /// Record what the test `sym` was let-bound to proves (see [`Ctx::cond_facts`]). A fact
    /// about `sym` itself is dropped: `(let (x (and (int? x) …)) …)` names a new `x`.
    pub(super) fn add_cond_facts(&self, sym: Symbol, facts: CondFacts) -> Ctx {
        let facts = facts.without(sym);
        if facts.is_empty() {
            return self.clone();
        }
        let mut c = self.clone();
        c.id = self.id.after(ScopeStep::CondFacts(sym, facts.clone()));
        Arc::make_mut(&mut c.cond_facts).insert(sym, Arc::new(facts));
        c
    }
    /// The facts a `let`-bound test named `sym` carries, if any.
    pub(super) fn cond_facts(&self, sym: Symbol) -> Option<Arc<CondFacts>> {
        self.cond_facts.get(&sym).cloned()
    }
    /// Whether any `let`-bound test's facts are in scope — the common case is none.
    pub(super) fn has_cond_facts(&self) -> bool {
        !self.cond_facts.is_empty()
    }
    /// The variables whose type `self` narrows below `base`'s, with the narrowed type — what
    /// a branch scope learned over the scope it was built from. In name order, so two runs
    /// record the same facts.
    pub(super) fn narrowed_since(&self, base: &Ctx) -> Vec<(Symbol, Ty)> {
        if self.types.same_as(&base.types) {
            return Vec::new();
        }
        let mut out: Vec<(Symbol, Ty)> = self
            .types
            .iter()
            .filter(|(sym, ty)| base.types.get(sym) != Some(*ty))
            .map(|(sym, ty)| (sym, ty.clone()))
            .collect();
        out.sort_by_cached_key(|(sym, _)| crate::core::value::symbol_name(*sym));
        out
    }
    /// Record `(let (n (count xs)) …)`: `n` is the length of `xs` for the scope.
    pub(super) fn add_count_alias(&self, n: Symbol, xs: Symbol) -> Ctx {
        if n == xs {
            return self.clone();
        }
        let mut c = self.clone();
        c.id = self.id.after(ScopeStep::CountAlias(n, xs));
        Arc::make_mut(&mut c.count_aliases).insert(n, xs);
        c
    }
    /// The collection `n` is the count of, if a `let` bound it so.
    pub(super) fn count_alias(&self, n: Symbol) -> Option<Symbol> {
        self.count_aliases.get(&n).copied()
    }
    /// Record that `i + offset < (count xs)` holds on this path. The LARGEST offset wins:
    /// a bigger one implies every smaller one, so two guards on the same pair keep the
    /// stronger fact.
    pub(super) fn add_index_bound(&self, i: Symbol, xs: Symbol, offset: i64) -> Ctx {
        if i == xs {
            return self.clone();
        }
        let mut c = self.clone();
        let slot = Arc::make_mut(&mut c.index_bounds)
            .entry(i)
            .or_default()
            .entry(xs)
            .or_insert(offset);
        *slot = (*slot).max(offset);
        c.id = self.id.after(ScopeStep::IndexBound(i, xs, offset));
        c
    }
    /// Is `i` bounded above by SOME collection's count on this path — `i < (count xs)` for
    /// an `xs` that, being immutable, never changes? A counter climbing under such a bound
    /// is a descent of `(count xs) - i` (ADR-351's termination check reads it).
    pub(super) fn is_index_bound_by_any(&self, i: Symbol) -> bool {
        self.index_bounds.get(&i).is_some_and(|set| !set.is_empty())
    }
    /// Does `i + offset < (count xs)` hold on this path? True when a guard proved it for
    /// `offset` or for any LARGER one (`i + offset ≤ i + k < count xs`).
    ///
    /// A count alias is such a bound by construction: `(let (n (count xs)) …)` makes
    /// `n - 1 < (count xs)`, so `(nth xs (- n 2))` and a `let`-bound `(dec n)` read as indexes.
    pub(super) fn is_index_bound_at(&self, i: Symbol, xs: Symbol, offset: i64) -> bool {
        self.index_bounds_of(i)
            .iter()
            .any(|&(bounded, proved)| bounded == xs && offset <= proved)
    }
    /// Every `(xs, k)` with `i + k < (count xs)` on this path — the guards' facts and a count
    /// alias's own (`k = -1`).
    pub(super) fn index_bounds_of(&self, i: Symbol) -> Vec<(Symbol, i64)> {
        let mut out: Vec<(Symbol, i64)> = self
            .index_bounds
            .get(&i)
            .map(|by_collection| {
                by_collection
                    .iter()
                    .map(|(&collection, &proved)| (collection, proved))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(xs) = self.count_alias(i) {
            out.push((xs, -1));
        }
        out
    }
    /// Record `(let (sym target) …)` — an undirected alias. Each side gets
    /// the other added to its neighbour-set, so a later `narrow` on either
    /// reaches both via `narrow_chain`'s BFS. Self-aliases are rejected
    /// (no-op): `(let (x x) …)` shadows the outer `x` and "aliasing itself"
    /// would just add a vacuous self-loop.
    pub(super) fn add_alias(&self, sym: Symbol, target: Symbol) -> Ctx {
        if sym == target {
            return self.clone();
        }
        let mut c = self.clone();
        Arc::make_mut(&mut c.aliases)
            .entry(sym)
            .or_default()
            .insert(target);
        Arc::make_mut(&mut c.aliases)
            .entry(target)
            .or_default()
            .insert(sym);
        c.id = self.id.after(ScopeStep::Alias(sym, target));
        c
    }
    /// Record that `sym` was let-bound to the access path `base.keys…` — see
    /// `path_aliases`. A path rooted at `sym` itself would shadow what it names.
    pub(super) fn add_path_alias(&self, sym: Symbol, base: Symbol, keys: Vec<PathKey>) -> Ctx {
        if sym == base || keys.is_empty() {
            return self.clone();
        }
        let mut c = self.clone();
        c.id = self.id.after(ScopeStep::PathAlias(sym, base, keys.clone()));
        Arc::make_mut(&mut c.path_aliases).insert(sym, (base, keys));
        c
    }
    /// Record a top-level `(def/defn/defmacro name …)` so subsequent forms in
    /// the same file see `name` as bound (the file isn't being evaluated, so
    /// `name` won't appear in `heap`'s global table). In-place mutation; the
    /// accumulator threads through [`check_file`].
    pub(super) fn add_file_global(&mut self, sym: Symbol) {
        self.file_mut().file_globals.insert(sym);
    }
    /// Record a file-local `(defmacro name …)` — both as a file-global (it's a
    /// bound name) and in the macro set (its calls take opaque syntax).
    pub(super) fn add_file_macro(&mut self, sym: Symbol) {
        self.file_mut().file_globals.insert(sym);
        self.file_mut().file_macros.insert(sym);
    }
    /// Is `sym` a file-local macro name accumulated by [`check_file`]?
    pub(super) fn is_file_macro(&self, sym: Symbol) -> bool {
        self.file.file_macros.contains(&sym)
    }
    /// Adopt the heap's cached, shared prefix set ([`Heap::known_ns_prefixes`]) as `known_ns`
    /// (each prefix ends in `/`) — an O(1) `Arc` bump, so a whole-project check builds it once
    /// instead of per file.
    pub(super) fn set_known_ns_arc(&mut self, prefixes: Arc<HashSet<String>>) {
        self.file_mut().known_ns = prefixes;
    }
    /// Is `prefix` (a `mod/` segment, trailing slash included) a namespace the
    /// loaded image knows? Used to decide whether an unresolved *qualified* name is
    /// a real unbound reference or a dynamically/elsewhere-defined one.
    pub(super) fn module_is_known(&self, prefix: &str) -> bool {
        self.file.known_ns.contains(prefix)
    }
    /// Adopt the prefixes of this file's qualified references that no module could
    /// satisfy (see [`absent_ns`](FileFacts::absent_ns)).
    pub(super) fn set_absent_ns(&mut self, prefixes: HashSet<String>) {
        self.file_mut().absent_ns = Arc::new(prefixes.into_iter().collect());
    }
    /// Is `prefix` (a `mod/` segment, trailing slash included) a module that nothing on
    /// the load path provides — so `prefix…` can never be bound?
    pub(super) fn module_is_absent(&self, prefix: &str) -> bool {
        self.file.absent_ns.contains(prefix)
    }
    /// Record the `(bound? 'name)`-guarded names of the top-level form about to be
    /// walked (see [`bound_guarded`](Ctx::bound_guarded)).
    pub(super) fn set_bound_guarded(&mut self, names: HashSet<Symbol>) {
        self.file_mut().bound_guarded = Arc::new(names.into_iter().collect());
    }
    /// Does the enclosing top-level form test `sym` with `(bound? 'sym)`? Then a
    /// reference to it is deliberately conditional — an ambient global some other
    /// module `def`s (`project/*name*`, set at project setup) — and reporting it
    /// unbound would flag code that is correct precisely *because* of the guard.
    pub(super) fn is_bound_guarded(&self, sym: Symbol) -> bool {
        self.file.bound_guarded.contains(&sym)
    }
    /// Record that file-local `sym`'s value is a **variadic** `fn` (has a `&`
    /// rest param). Consulted by the arity check so a `(sig …)`-derived *exact*
    /// arity is never used to flag a variadic defn (see `variadic_globals`).
    pub(super) fn mark_variadic_global(&mut self, sym: Symbol) {
        self.file_mut().variadic_globals.insert(sym);
    }
    /// The inferred per-arm signatures of a same-file multi-arm function, if any.
    pub(super) fn inferred_overload(&self, sym: Symbol) -> Option<Vec<Sig>> {
        note_fact_read(sym, Fact::InferredOverload);
        self.file.inferred_overload.get(&sym).cloned()
    }
    /// Record a same-file multi-arm function's per-arm signatures (same-file inference).
    pub(super) fn add_inferred_overload(&mut self, sym: Symbol, sigs: Vec<Sig>) {
        self.file_mut_for(sym, Fact::InferredOverload)
            .inferred_overload
            .insert(sym, sigs);
    }
    /// Is `sym` a file-local definition whose value is a variadic `fn`?
    pub(super) fn is_variadic_global(&self, sym: Symbol) -> bool {
        self.file.variadic_globals.contains(&sym)
    }
    /// Record the arity a same-file definition of `sym` admits. A name defined more
    /// than once (a redefinition, or a `def` in two branches) merges to the interval
    /// **hull** of the two — accepting a call either definition would accept, which is
    /// the only sound reading when the checker can't say which one a given call sees.
    pub(super) fn add_file_arity(&mut self, sym: Symbol, arity: Arity) {
        self.file_mut()
            .file_arity
            .entry(sym)
            .and_modify(|a| {
                *a = Arity {
                    min: a.min.min(arity.min),
                    max: match (a.max, arity.max) {
                        (Some(x), Some(y)) => Some(x.max(y)),
                        _ => None,
                    },
                };
            })
            .or_insert(arity);
    }
    /// The arity a same-file definition of `sym` admits, if the checker could read it.
    pub(super) fn file_arity(&self, sym: Symbol) -> Option<Arity> {
        self.file.file_arity.get(&sym).copied()
    }
    /// The user-declared signature for `sym` from a `(sig …)` form, if any.
    pub(super) fn declared_sig(&self, sym: Symbol) -> Option<Sig> {
        note_fact_read(sym, Fact::Declared);
        self.file.declared.get(&sym).cloned()
    }
    /// The property keywords this file's `(sig …)` declared for `sym` (ADR-351); empty
    /// when none. A loaded module's are `deps::obs_declared_sig_props`'s.
    pub(super) fn declared_props(&self, sym: Symbol) -> &[Symbol] {
        self.file
            .declared_props
            .get(&sym)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
    /// The `:total` function this scope is the body of, if any (ADR-351).
    pub(super) fn total_fn(&self) -> Option<Symbol> {
        self.file.total_fn
    }
    /// This scope as the body of the `:total` function `name`.
    pub(super) fn with_total_fn(&self, name: Symbol) -> Ctx {
        let mut c = self.clone();
        c.file_mut().total_fn = Some(name);
        c
    }
    /// Record the property keywords of a `(sig name … :pure …)` declaration, unioning
    /// with any recorded before (a properties-only sig beside a typed one).
    pub(super) fn add_declared_props(&mut self, sym: Symbol, props: &[Symbol]) {
        let entry = self.file_mut().declared_props.entry(sym).or_default();
        for &p in props {
            if !entry.contains(&p) {
                entry.push(p);
            }
        }
    }
    /// Record a `(sig name (… -> …))` declaration. In-place; threads through
    /// [`check_file`] like [`add_file_global`](Ctx::add_file_global).
    pub(super) fn add_declared_sig(&mut self, sym: Symbol, sig: Sig) {
        self.file_mut_for(sym, Fact::Declared)
            .declared
            .insert(sym, sig);
    }
    /// Mark `sym`'s declared result as open (ADR-420): see [`Self::is_open_ret`].
    pub(super) fn mark_open_ret(&mut self, sym: Symbol) {
        self.file_mut().open_ret.insert(sym);
    }
    /// Does `sym`'s declaration leave its result to inference?
    pub(super) fn is_open_ret(&self, sym: Symbol) -> bool {
        self.file.open_ret.contains(&sym)
    }
    /// The declared **value** type for `sym` from a non-arrow `(sig x T)`, if any.
    pub(super) fn declared_value_ty(&self, sym: Symbol) -> Option<Ty> {
        self.file.declared_value_ty.get(&sym).cloned()
    }
    /// Record a `(sig x T)` value-type declaration (`T` non-arrow).
    pub(super) fn add_declared_value_ty(&mut self, sym: Symbol, ty: Ty) {
        self.file_mut().declared_value_ty.insert(sym, ty);
    }
    /// The **inferred** value type for undeclared global `sym` (Gap A), if one was
    /// recorded. Never returned when a declared value type exists (callers check
    /// [`declared_value_ty`] first). Callers must treat it as `dynamic_within`.
    pub(super) fn inferred_value_ty(&self, sym: Symbol) -> Option<Ty> {
        note_fact_read(sym, Fact::InferredValue);
        self.file.inferred_value_ty.get(&sym).cloned()
    }
    /// Record an inferred current-image value type for an undeclared,
    /// defined-exactly-once global (Gap A). No-op if a declared value type already
    /// exists (that's authoritative).
    pub(super) fn add_inferred_value_ty(&mut self, sym: Symbol, ty: Ty) {
        if !self.file.declared_value_ty.contains_key(&sym) {
            self.file_mut_for(sym, Fact::InferredValue)
                .inferred_value_ty
                .insert(sym, ty);
        }
    }
    /// The same-file inferred function signature for `sym`, if one was recorded. Read
    /// *after* [`declared_sig`] (authoritative). Callers treat its return as an
    /// over-approximation (a call result), like a loaded-inferred sig.
    pub(super) fn inferred_fn_sig(&self, sym: Symbol) -> Option<Sig> {
        note_fact_read(sym, Fact::InferredSig);
        self.file.inferred_fn_sig.get(&sym).cloned()
    }
    /// Record a same-file inferred function sig (same-file inference). No-op if a sig is already
    /// declared for `sym` — a declaration wins.
    pub(super) fn add_inferred_fn_sig(&mut self, sym: Symbol, sig: Sig) {
        if !self.file.declared.contains_key(&sym) {
            self.file_mut_for(sym, Fact::InferredSig)
                .inferred_fn_sig
                .insert(sym, sig);
        } else if self.file.open_ret.contains(&sym) {
            // An open result (ADR-420): the declaration keeps its parameters and takes
            // the inferred result, so typing one parameter never costs the return. The
            // inferred sig is recorded too — the same-file fixpoint reads it to see whether
            // the return has settled; every caller reads the declaration first.
            let ret = sig.ret.clone();
            if let Some(declared) = self
                .file_mut_for(sym, Fact::Declared)
                .declared
                .get_mut(&sym)
            {
                declared.ret = ret;
            }
            self.file_mut_for(sym, Fact::InferredSig)
                .inferred_fn_sig
                .insert(sym, sig);
        }
    }
    /// This scope, with every `let`-bound `fn` literal under it typed by its own arrow. For
    /// the one typing of a literal that only finds its callers (`walk::let_scope`): deriving
    /// the literals nested in it too typed each of them twice per level, 2^depth in all.
    pub(super) fn with_literals_underived(&self) -> Ctx {
        let mut c = self.clone();
        c.literals_underived = true;
        c.id = self.id.after(ScopeStep::LiteralsUnderived);
        c
    }
    pub(super) fn literals_underived(&self) -> bool {
        self.literals_underived
    }
    /// The `fn` literal `sym` is `let`-bound to, if any.
    pub(super) fn let_lambda(&self, sym: Symbol) -> Option<Arc<LetLambda>> {
        self.let_lambdas.get(&sym).cloned()
    }
    /// Record the `fn` literal `sym` is `let`-bound to.
    pub(super) fn bind_let_lambda(&self, sym: Symbol, lambda: LetLambda) -> Ctx {
        let mut c = self.clone();
        let form = match lambda.form {
            Value::Pair(pair) => Some(pair),
            _ => None,
        };
        c.id = self.id.after(ScopeStep::LetLambda(
            sym,
            form,
            lambda.arrow.clone(),
            lambda.scope.id,
        ));
        Arc::make_mut(&mut c.let_lambdas).insert(sym, Arc::new(lambda));
        c
    }
    /// The caller-derived parameter types of private function `sym`, if the caller-derived parameter pass derived them.
    pub(super) fn derived_params(&self, sym: Symbol) -> Option<&Vec<Option<Ty>>> {
        note_fact_read(sym, Fact::DerivedParams);
        self.file.derived_params.get(&sym)
    }
    /// Install the caller-derived parameter pass's caller-derived parameter types (replacing any earlier set).
    pub(super) fn set_derived_params(&mut self, derived: HashMap<Symbol, Vec<Option<Ty>>>) {
        let derived: FastMap<Symbol, Vec<Option<Ty>>> = derived.into_iter().collect();
        let moved = moved_names(&self.file.derived_params, &derived);
        self.id = CtxId::fresh();
        let facts = Arc::make_mut(&mut self.file);
        for sym in moved {
            facts
                .versions
                .insert((sym, Fact::DerivedParams), next_fact_version());
        }
        facts.derived_params = derived;
    }
    /// The caller-derived count relations of `sym`'s parameters (ADR-350), as `(n, xs)`
    /// position pairs; empty when none is established.
    pub(super) fn derived_count_aliases(&self, sym: Symbol) -> &[(usize, usize)] {
        note_fact_read(sym, Fact::DerivedCounts);
        self.file
            .derived_count_aliases
            .get(&sym)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
    /// Install the caller-derived count relations (replacing any earlier set).
    pub(super) fn set_derived_count_aliases(
        &mut self,
        relations: HashMap<Symbol, Vec<(usize, usize)>>,
    ) {
        let relations: FastMap<Symbol, Vec<(usize, usize)>> = relations.into_iter().collect();
        let moved = moved_names(&self.file.derived_count_aliases, &relations);
        self.id = CtxId::fresh();
        let facts = Arc::make_mut(&mut self.file);
        for sym in moved {
            facts
                .versions
                .insert((sym, Fact::DerivedCounts), next_fact_version());
        }
        facts.derived_count_aliases = relations;
    }
    /// Seed a body scope's count aliases from `sym`'s derived relations over its
    /// positional `params`.
    pub(super) fn with_derived_count_aliases(&self, sym: Symbol, params: &[Symbol]) -> Ctx {
        let mut c = self.clone();
        for &(n, xs) in self.derived_count_aliases(sym) {
            if let (Some(&n), Some(&xs)) = (params.get(n), params.get(xs)) {
                c = c.add_count_alias(n, xs);
            }
        }
        c
    }
    /// Bind `sym` to its caller-derived type — a plain binding, marked so the impossible-
    /// predicate lint leaves the body's guards alone (see `derived_locals`).
    pub(super) fn bind_derived(self, sym: Symbol, ty: Option<Ty>) -> Ctx {
        let mut c = self.bind(sym, ty);
        c.mark_derived(sym, None);
        c
    }
    /// Mark the bound `sym` as holding something read or computed from a caller-derived local,
    /// by a `let` or by a callback handed its elements. `for_any_caller` is its type when
    /// nothing is known of the callers.
    pub(super) fn mark_derived(&mut self, sym: Symbol, for_any_caller: Option<Ty>) {
        Arc::make_mut(&mut self.derived_locals).insert(sym, for_any_caller);
    }
    /// This scope with nothing known of its caller-derived locals, nor of a global the program
    /// sets as it runs: what is true in it is true for a caller in another file too, and
    /// whatever `module/*name*` holds by then.
    pub(super) fn with_nothing_assumed(&self) -> Ctx {
        let mut scope = self
            .derived_locals
            .iter()
            .fold(self.clone(), |scope, (&sym, for_any_caller)| {
                scope.bind(sym, for_any_caller.clone())
            });
        scope.id = scope.id.after(ScopeStep::NothingAssumed);
        scope.settings_unknown = true;
        scope
    }
    /// Is `sym` a global whose starting value says nothing in this scope?
    pub(super) fn is_unknown_setting(&self, heap: &crate::core::heap::Heap, sym: Symbol) -> bool {
        self.settings_unknown && super::guards::is_rebound_global(heap, sym)
    }
    /// Enter the body of `name`, whose `params` are unknown but demanded (see the
    /// `self_demands` field).
    pub(super) fn with_self_demands(&self, name: Symbol, params: Vec<(Symbol, Ty)>) -> Ctx {
        let mut c = self.clone();
        c.id = self.id.after(ScopeStep::SelfDemands(name, params.clone()));
        c.self_demands = Some(Arc::new((name, params)));
        c
    }
    /// The scope a call to `callee` types its arguments in: this one, or — for a SELF-call
    /// inside a body entered through [`Ctx::with_self_demands`] — this one with each
    /// parameter not rebound since narrowed to its demand. The induction step: the
    /// activation making the call was entered inside the domain every checked call is held
    /// to, so its parameters lie in it (a narrowing already in scope is kept, met with it).
    pub(super) fn under_self_demands(&self, callee: Symbol) -> Option<Ctx> {
        let hypothesis = self.self_demands.as_ref().filter(|h| h.0 == callee)?;
        let mut c = self.clone();
        for (param, demand) in hypothesis.1.iter().filter(|(_, demand)| !demand.is_any()) {
            let met = match self.types.get(param) {
                Some(current) => current.clone().intersect(demand.clone()),
                None => demand.clone(),
            };
            c.types.insert(*param, met);
        }
        c.id = self.id.after(ScopeStep::UnderSelfDemands(callee));
        Some(c)
    }
    /// Is `sym` a local bound to a caller-derived type and not rebound since?
    pub(super) fn is_derived_local(&self, sym: Symbol) -> bool {
        self.derived_locals.contains_key(&sym)
    }
    /// The `(fn …)` form of a same-file function recorded by same-file inference, for call-site
    /// specialization.
    pub(super) fn fn_form(&self, sym: Symbol) -> Option<Value> {
        self.file.fn_forms.get(&sym).copied()
    }
    /// Record a same-file function's `(fn …)` form (same-file inference candidates only).
    pub(super) fn add_fn_form(&mut self, sym: Symbol, form: Value) {
        self.file_mut().fn_forms.insert(sym, form);
    }
    /// The un-expanded clauses of a same-file multi-clause `defn`, if recorded.
    pub(super) fn clause_arms(&self, sym: Symbol) -> Option<&Vec<Value>> {
        self.file.clause_arms.get(&sym)
    }
    /// Record a same-file multi-clause `defn`'s clauses (see [`clause_arms`]).
    pub(super) fn add_clause_arms(&mut self, sym: Symbol, clauses: Vec<Value>) {
        self.file_mut().clause_arms.insert(sym, clauses);
    }
    /// The surface clauses of the inline pattern-clause `fn` literal whose clause-head
    /// list prints as `key` — see the field. `None` also for an ambiguous key.
    pub(super) fn fn_literal_clauses(&self, key: &str) -> Option<&Vec<(Vec<Value>, Vec<Value>)>> {
        match self.file.fn_literal_clauses.get(key) {
            Some(Some((clauses, _))) => Some(clauses),
            _ => None,
        }
    }
    /// Record one inline pattern-clause literal's clauses under its head-list key.
    /// A second literal with the same heads keeps the entry only if its full printed
    /// clause list agrees (an identical literal); otherwise the key goes ambiguous.
    pub(super) fn add_fn_literal_clauses(
        &mut self,
        key: String,
        clauses: Vec<(Vec<Value>, Vec<Value>)>,
        printed: String,
    ) {
        use std::collections::hash_map::Entry;
        match self.file_mut().fn_literal_clauses.entry(key) {
            Entry::Vacant(e) => {
                e.insert(Some((clauses, printed)));
            }
            Entry::Occupied(mut e) => {
                let keep = matches!(e.get(), Some((_, p)) if *p == printed);
                if !keep {
                    e.insert(None);
                }
            }
        }
    }
    /// The full (variable-bearing) declared sig for `sym`, if it was parsed
    /// with at least one type variable.
    pub(super) fn declared_sig_with_vars(&self, sym: Symbol) -> Option<&SigWithVars> {
        self.file.declared_vars.get(&sym)
    }
    /// Record the type-variable-bearing sig alongside the flattened one.
    pub(super) fn add_declared_sig_with_vars(&mut self, sym: Symbol, sig: SigWithVars) {
        self.file_mut().declared_vars.insert(sym, sig);
    }
    /// The declared overload (2+ distinct arrow sigs) for `sym`, if any.
    pub(super) fn declared_overload(&self, sym: Symbol) -> Option<&Vec<Sig>> {
        self.file.declared_overloads.get(&sym)
    }
    /// Record a `(sig name (and (A -> B) (C -> D) …))` overload declaration.
    pub(super) fn add_declared_overload(&mut self, sym: Symbol, sigs: Vec<Sig>) {
        self.file_mut().declared_overloads.insert(sym, sigs);
    }
    /// Seed parameter `sym` with the type `ty` its enclosing function's `(sig …)`
    /// declared for it, and remember it as a sig-typed param (so a guard that
    /// later narrows it to `never` is a provable dead clause). Returns the
    /// extended scope.
    pub(super) fn bind_sig_param(self, sym: Symbol, ty: Ty) -> Ctx {
        let mut c = self.bind(sym, Some(ty));
        c.sig_params.push(sym); // `bind` just removed any earlier `sym`
        c
    }
    /// Is `sym` a parameter seeded from a `(sig …)` declaration? Its tracked type
    /// is then the *exact* contract type (or a guard-narrowed subset), so the
    /// gradual checks can treat it as `stat` (precise, `⊆`) rather than an
    /// over-approximated `dynamic`.
    pub(super) fn is_sig_param(&self, sym: Symbol) -> bool {
        self.sig_params.contains(&sym)
    }
    /// Mark an already-bound `let`-local as **dead-clause eligible** — see
    /// [`dead_clause_locals`](Ctx::dead_clause_locals). Called by `check_let` after
    /// `bind`, only for a surface, precisely-typed binding.
    pub(super) fn mark_dead_clause_local(&mut self, sym: Symbol) {
        if !self.dead_clause_locals.contains(&sym) {
            self.dead_clause_locals.push(sym);
        }
    }
    /// After a guard narrowed this scope from `before`, return a **dead-clause-
    /// eligible binding that has just become the empty type** (with the type it had
    /// in `before`), if any — i.e. a sig-typed param or a precise surface `let`-local
    /// whose type is disjoint from what the guard asserts, so the branch is
    /// unreachable. Both sets are tiny (one scope's typed bindings), so the scan is
    /// cheap. Restricting to these two sets is what keeps the dead-clause lint sound
    /// and free of false positives on generated / redefinable bindings.
    /// Is this scope UNREACHABLE — has a guard narrowed some local to `never`? A branch
    /// entered under such a scope cannot run (the test that led here is contradicted by
    /// what is known of the value), so it is neither checked nor typed. What made this
    /// necessary: once `%vector-ref` on a literal tuple types as the exact element, the
    /// `with`/`match` lowering's `(%eq el :ok)` over a literal `[:error :nope]` has a then-
    /// branch whose `el` is `:error ∩ :ok = never` — a branch the runtime never enters,
    /// which the checker walked and reported `(+ a b)` in, with `b` the literal `:nope`.
    pub(super) fn is_dead(&self) -> bool {
        self.types.any_never()
    }

    ///
    /// `guarded` — the symbol the guard itself tested — is preferred when it qualifies:
    /// a guard on an alias kills the alias AND what it aliases, and the finding should
    /// name the one the code tests. After it, binding order (B8): the first the author
    /// bound, never whichever a set yielded first.
    pub(super) fn newly_dead_binding(&self, before: &Ctx, guarded: Symbol) -> Option<(Symbol, Ty)> {
        std::iter::once(&guarded)
            .filter(|p| self.sig_params.contains(p) || self.dead_clause_locals.contains(p))
            .chain(self.sig_params.iter())
            .chain(self.dead_clause_locals.iter())
            .find_map(|&p| {
                let now_never = self.types.get(&p).is_some_and(Ty::is_never);
                let was_never = before.types.get(&p).is_some_and(Ty::is_never);
                if now_never && !was_never {
                    before.types.get(&p).map(|prior| (p, prior.clone()))
                } else {
                    None
                }
            })
    }
    /// Turn on operand / value-slot unbound checking — see [`check_operands`].
    /// [`check_file`] calls this on the root ctx so the whole-file walk runs
    /// strict; the flag rides every cloned sub-scope.
    pub(super) fn enable_operand_checks(&mut self) {
        self.check_operands = true;
    }
    /// Whether operand / value-slot unbound checking is on for this scope.
    pub(super) fn checks_operands(&self) -> bool {
        self.check_operands
    }
}

#[cfg(test)]
mod scope_types_tests {
    use super::{RECENT_CHANGES, ScopeTypes};
    use crate::core::hashing::FastMap;
    use crate::core::value::{Symbol, Tag};
    use crate::types::Ty;

    fn name(index: u32) -> Symbol {
        crate::core::value::intern(&format!("scope-types-test-{index}"))
    }

    #[test]
    fn a_never_binding_folded_into_the_shared_map_still_makes_the_scope_dead() {
        // `is_dead` asks the recent changes and the shared map's `never` list, not every
        // binding: a `never` that has been folded in must still be found, and a rebinding
        // that folds over it must clear it. Sabotage: don't record a folded `never` and
        // the first assertion goes red.
        let mut scope = ScopeTypes::default();
        scope.insert(name(0), Ty::NEVER);
        for index in 1..=(RECENT_CHANGES as u32 + 1) {
            scope.insert(name(index), Ty::of(Tag::Int));
        }
        assert!(
            scope.recent_entry(name(0)).is_none(),
            "the never binding was folded in"
        );
        assert!(scope.any_never());
        let alive = scope.clone();
        scope.insert(name(0), Ty::of(Tag::Str));
        for index in 100..=(100 + RECENT_CHANGES as u32) {
            scope.insert(name(index), Ty::of(Tag::Int));
        }
        assert!(!scope.any_never(), "the rebinding folded over the never");
        assert!(
            alive.any_never(),
            "a scope sharing the old map is not changed by it"
        );
    }

    #[test]
    fn scope_types_read_as_a_map_under_any_edits() {
        // The overlay against a plain map, over a long run of inserts and removes across
        // many folds, with clones taken along the way and edited apart.
        let types = [
            Ty::of(Tag::Int),
            Ty::of(Tag::Str),
            Ty::NEVER,
            Ty::of(Tag::Nil),
        ];
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut scopes: Vec<(ScopeTypes, FastMap<Symbol, Ty>)> =
            vec![(ScopeTypes::default(), FastMap::default())];
        for _ in 0..4000 {
            let pick = (next() as usize) % scopes.len();
            let roll = next();
            let key = name((roll % 24) as u32);
            if roll % 7 == 2 && scopes.len() < 16 {
                let copy = scopes[pick].clone();
                scopes.push(copy);
                continue;
            }
            let (scope, model) = &mut scopes[pick];
            match roll % 7 {
                0 | 1 => {
                    scope.remove(&key);
                    model.remove(&key);
                }
                _ => {
                    let ty = types[(roll >> 8) as usize % types.len()].clone();
                    scope.insert(key, ty.clone());
                    model.insert(key, ty);
                }
            }
            for (scope, model) in &scopes {
                let mut seen: Vec<(Symbol, Ty)> =
                    scope.iter().map(|(sym, ty)| (sym, ty.clone())).collect();
                seen.sort_by_key(|(sym, _)| *sym);
                let mut expected: Vec<(Symbol, Ty)> =
                    model.iter().map(|(sym, ty)| (*sym, ty.clone())).collect();
                expected.sort_by_key(|(sym, _)| *sym);
                assert_eq!(seen, expected);
                assert_eq!(scope.any_never(), model.values().any(Ty::is_never));
                for index in 0..24 {
                    assert_eq!(scope.get(&name(index)), model.get(&name(index)));
                }
            }
        }
    }
}
