//! **Image answers kept for the run** — what the checker works out about a function the
//! IMAGE defines (the prelude, a loaded module): its inferred signature, its overloads, and
//! its result under given argument types (call-site specialization). Worked out once and kept
//! across files and rounds (`docs/checker-speed-plan.md`, step 1); before, each file and each
//! round of same-file inference re-typed the prelude's bodies from scratch — 42% of b3d's
//! check went there, asking ~10 k distinct questions ~93 k times.
//!
//! An image function's body does not change while a run checks its files, so an answer about
//! it is a fact about the image — provided it depends on nothing else. Three things made it
//! depend on the moment, and are ruled out here:
//!
//! - **The file.** Image answers are worked out in a *clean room* ([`clean_room`]): no file
//!   facts (`Ctx::default()`) — an image body cannot see a checked file's definitions when it
//!   runs either. What stays is the file's VIEW of the image: which loaded records, aliases and
//!   abilities a type name resolves to, which records `<` and `+` take (ADR-299, B8). Each
//!   lookup in that view is logged with what it found ([`ViewRead`]); a kept answer is reused
//!   only by a file in which every lookup it made finds the same ([`view_holds`]).
//! - **The order questions were asked in.** A question refused because its function was
//!   already in flight answered flat — so the answer depended on what asked first. Here a
//!   question about a function in the same strongly connected component of the image's call
//!   graph ([`ImageGraph`]) as the answer being worked out is ALWAYS refused, whoever asks:
//!   every other answer rests on answers strictly further down an acyclic graph, none of
//!   which is ever in flight. Self-recursion keeps `specialize_recursive`'s fixpoint.
//! - **Budgets.** Specialization nests two deep, as before — but as part of the QUESTION: a
//!   result asked with depth `d` types its body with the calls in it asked at `d - 1`, and
//!   depth 0 is the flat answer ([`RESULT_DEPTH`]). So the answer is the same whoever asks,
//!   and the work is bounded without the file's fuel. An answer that met the nesting cap is
//!   used but not kept ([`POISONED`]).
//!
//! **Dependencies.** Each kept answer carries the globals its working-out observed, and a use
//! records them into the file's incremental-check record (ADR-119) — the record is the same
//! whether the answer was worked out now or for an earlier file. The answers are dropped when
//! one of those globals is redefined, or when a heap of another runtime asks.

use super::*;
use crate::core::heap::RuntimeCode;
use crate::types::limits::{self, Limit, LimitsMet};

/// How many image answers may be worked out inside one another — a chain down the image's
/// call graph. Past it the innermost question is refused, and nothing on the chain is kept.
const MAX_WORKING: usize = 16;

/// The most answers kept for one question, each for a different view of the image.
const MAX_VIEWS: usize = 4;

/// The most answers kept per thread — a safety valve; b3d's whole check keeps ~10 k.
const MAX_KEPT: usize = 1 << 18;

/// The image's call graph, explored lazily from the functions asked about: which strongly
/// connected component each image function is in (Tarjan's algorithm over the loaded
/// closures' bodies; an edge to every global a body names that is bound to a closure).
#[derive(Default)]
struct ImageGraph {
    component_of: FastMap<Symbol, u32>,
    components: Vec<Component>,
    /// Every name a body explored names, and the closure it was bound to (`None`: not a
    /// closure). The graph is stale when one of these changes — not when a name that was
    /// no closure is rebound to another value (`*load-path*`, once per file).
    probed: FastMap<Symbol, Option<crate::core::value::ClosureId>>,
}

/// One strongly connected component of the image's call graph.
struct Component {
    /// Its functions, in a fixed order.
    members: Box<[Symbol]>,
    /// The components its functions call outside it.
    successors: Box<[u32]>,
}

/// A question about an image function.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Question {
    /// Its inferred signature ([`super::infer_sig`]).
    Sig(Symbol),
    /// Its arms' signatures ([`super::infer_overload_of`]).
    Overloads(Symbol),
    /// Its result under these argument types, its body's own calls specialized this many
    /// levels further down ([`image_summary`]).
    Result(Symbol, Vec<Option<Ty>>, u8),
}

impl Question {
    fn function(&self) -> Symbol {
        match self {
            Question::Sig(sym) | Question::Overloads(sym) | Question::Result(sym, _, _) => *sym,
        }
    }
}

/// An answer, by question kind.
#[derive(Clone)]
pub(super) enum Answer {
    Sig(Option<Box<Sig>>),
    Overloads(Option<Vec<Sig>>),
    Result(Option<Ty>),
}

/// What working an answer out observed of the image.
#[derive(Default)]
struct Observed {
    syms: Vec<Symbol>,
    known_ns: Vec<String>,
    exports: Vec<String>,
    import_lookups: Vec<Symbol>,
}

struct Kept {
    answer: Answer,
    /// Every lookup in the file's view working the answer out made, and what it found.
    view: Rc<[ViewRead]>,
    /// Shared by every use, and numbered so a file records it once.
    observed: Rc<(u32, Observed)>,
    /// The limits that cut it short: every file that uses the answer reports them.
    limits: LimitsMet,
}

/// One lookup in the checked file's view of the image, and a fingerprint of what it found.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(in crate::types::check) enum ViewRead {
    /// A type name, resolved with this module as the declaring one (`annot::named_type`).
    TypeName {
        name: Box<str>,
        scope: Option<Box<str>>,
        found: u64,
    },
    /// The members a sealed op's domain is drawn from (`annot::sealed_op_members`).
    SealedOp { op: Box<str>, found: u64 },
    /// A sealed member set as a type (`annot::sealed_members_ty`).
    SealedMembers { members: Box<[String]>, found: u64 },
    /// An operator's domain (`sigs::operator_domain`).
    OperatorDomain { op: Box<str>, found: u64 },
}

/// A fingerprint of what a view lookup found.
pub(in crate::types::check) fn fingerprint<T: std::hash::Hash>(found: &T) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    found.hash(&mut hasher);
    std::hash::Hasher::finish(&hasher)
}

/// Is an answer being worked out — does a view lookup need logging?
pub(in crate::types::check) fn logging_view() -> bool {
    VIEW_LOGS.with(|logs| !logs.borrow().is_empty())
}

/// Log a view lookup into the answer being worked out.
pub(in crate::types::check) fn note_view(read: ViewRead) {
    VIEW_LOGS.with(|logs| {
        if let Some(log) = logs.borrow_mut().last_mut() {
            log.push(read);
        }
    });
}

/// Does every lookup in `view` find the same in the file being checked now?
fn view_holds(heap: &Heap, view: &[ViewRead]) -> bool {
    // The replays log too; into a log of their own, dropped.
    VIEW_LOGS.with(|logs| logs.borrow_mut().push(Vec::new()));
    let holds = view.iter().all(|read| match read {
        ViewRead::TypeName { name, scope, found } => {
            fingerprint(&super::super::annot::named_type_in(
                heap,
                name,
                scope.as_deref(),
            )) == *found
        }
        ViewRead::SealedOp { op, found } => {
            fingerprint(&super::super::annot::sealed_op_members(op)) == *found
        }
        ViewRead::SealedMembers { members, found } => {
            fingerprint(&super::super::annot::sealed_members_ty(members)) == *found
        }
        ViewRead::OperatorDomain { op, found } => {
            fingerprint(&operator_domain(Some(heap), op)) == *found
        }
    });
    VIEW_LOGS.with(|logs| logs.borrow_mut().pop());
    holds
}

/// What the checker can read of a global — what has to change for an answer that observed
/// it to be stale. A function is read by identity (its body, arity, signature), a registry
/// by its content; any other value by its kind alone (`infer::global_ty`), so rebinding
/// `*load-path*` to another list, once per file, changes nothing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fact {
    Unbound,
    Closure(crate::core::value::ClosureId),
    Native(crate::core::value::NativeId),
    Registry(crate::core::value::MapId),
    Kind(Tag),
}

impl Fact {
    fn of(heap: &Heap, sym: Symbol) -> Fact {
        match heap.env_get(heap.global(), sym) {
            None => Fact::Unbound,
            Some(Value::Fn(id)) => Fact::Closure(id),
            Some(Value::Native(id)) => Fact::Native(id),
            Some(Value::Map(id)) if is_registry(sym) => Fact::Registry(id),
            Some(other) => Fact::Kind(value::tag(other)),
        }
    }
}

/// Is `sym` a registry the checker reads by content (`deps::obs_registry`)?
fn is_registry(sym: Symbol) -> bool {
    use crate::core::registries as reg;
    [
        reg::RECORD_IDS,
        reg::OPAQUE_IDS,
        reg::ABILITIES,
        reg::ABILITY_REQUIRES,
        reg::IMPLS,
        reg::OP_ABILITY,
        reg::SEALED,
        reg::IMPL_FROM,
        reg::ABILITY_DISPATCH,
    ]
    .contains(&value::symbol_name_ref(sym))
}

/// The per-thread state: the graph, the kept answers, and what a redefinition must drop.
#[derive(Default)]
struct Store {
    /// The runtime the store describes.
    runtime: Option<std::sync::Weak<RuntimeCode>>,
    /// The runtime's global generation when the store was last known current.
    generation: u64,
    graph: ImageGraph,
    /// A question's answers, one per distinct view that was asked it.
    kept: FastMap<Question, Vec<Kept>>,
    /// Every global some kept answer observed, and what the checker reads of it.
    observed: FastMap<Symbol, Fact>,
    next_observed: u32,
}

thread_local! {
    static STORE: RefCell<Store> = RefCell::new(Store::default());
    /// The components whose answers are being worked out right now, innermost last.
    static WORKING: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    /// How many answers met a limit. One that moves while an answer is worked out makes
    /// it, and every answer it rests on, unfit to keep.
    static POISONED: Cell<u64> = const { Cell::new(0) };
    /// Inside an image answer being worked out, the depth the results its body asks for are
    /// asked at; `None` outside one, where the file's specialization depth decides.
    static RESULT_DEPTH: Cell<Option<u8>> = const { Cell::new(None) };
    /// How many [`prepare_signatures`] are running: like [`WORKING`], they hold component
    /// numbers, so the store is not dropped under them.
    static PREPARING: Cell<u32> = const { Cell::new(0) };
    /// The view logs of the answers being worked out, innermost last.
    static VIEW_LOGS: RefCell<Vec<Vec<ViewRead>>> = const { RefCell::new(Vec::new()) };
    /// Whether a kept answer's view holds in the file being checked, by its number.
    static VIEW_HOLDS: RefCell<FastMap<u32, bool>> = RefCell::new(FastMap::default());
    /// The components whose functions' signatures have been asked in the file being checked
    /// ([`prepare_signatures`]). A file's, not the run's: a kept answer holds only in a file
    /// that sees the image as the one it was worked out in did ([`VIEW_HOLDS`]), and a component
    /// marked prepared for the run was never prepared again in a file whose view its answers did
    /// not hold in. Each of its functions was then worked out inside its caller, a chain the
    /// length of the call graph's longest path (womanblend's walk, 16 deep and refused at
    /// `MAX_WORKING`, in a cold `nest check` of its src, tests and tools in one call, 2026-12-12).
    static PREPARED: RefCell<FastSet<u32>> = RefCell::new(FastSet::default());
    /// The kept answers whose observations the current dependency record already holds.
    static RECORDED: RefCell<FastSet<u32>> = RefCell::new(FastSet::default());
    /// Answers that could not be kept (they rest on a refusal, [`POISONED`]), by question and
    /// the exact chain open when it was asked, until the outermost answer ends ([`answer`]).
    static UNKEPT: RefCell<FastMap<(Question, Box<[u32]>), (Answer, LimitsMet)>> =
        RefCell::new(FastMap::default());
}

/// Bound on [`UNKEPT`]; past it the table starts again.
const MAX_UNKEPT: usize = 1 << 16;

/// The depth an image result asked here is asked at: one less than the answer being worked
/// out asks for, else what the file's own specialization nesting leaves.
fn result_depth() -> u8 {
    RESULT_DEPTH.get().unwrap_or_else(|| {
        let open = SPECIALIZING.with(|open| open.borrow().len());
        u8::try_from(MAX_SPECIALIZE_DEPTH.saturating_sub(open)).unwrap_or(0)
    })
}

/// Is an image answer being worked out? Its work is bounded by [`RESULT_DEPTH`], not by the
/// file's fuel, which an answer kept for the run must not depend on.
pub(super) fn working_out() -> bool {
    WORKING.with(|working| !working.borrow().is_empty())
}

/// An entry in [`WORKING`] or [`PREPARING`], taken out again however its scope ends — a
/// panic the checker catches must not leave the store pinned.
enum Open {
    Working,
    Preparing,
}

impl Open {
    fn working(id: u32) -> Open {
        WORKING.with(|working| working.borrow_mut().push(id));
        Open::Working
    }

    fn preparing() -> Open {
        PREPARING.set(PREPARING.get() + 1);
        Open::Preparing
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        match self {
            Open::Working => {
                WORKING.with(|working| working.borrow_mut().pop());
            }
            Open::Preparing => PREPARING.set(PREPARING.get() - 1),
        }
    }
}

/// Is `sym`, as `ctx` sees it, a function the image defines — not one the checked file
/// defines (whose answers move with the file's inference)?
pub(in crate::types::check) fn is_image_function(sym: Symbol, ctx: &Ctx) -> bool {
    !ctx.is_file_global(sym) && ctx.fn_form(sym).is_none() && ctx.clause_arms(sym).is_none()
}

/// A new file: its dependency record holds none of the kept answers' observations.
pub(super) fn start_file() {
    RECORDED.with(|recorded| recorded.borrow_mut().clear());
    VIEW_HOLDS.with(|holds| holds.borrow_mut().clear());
    PREPARED.with(|prepared| prepared.borrow_mut().clear());
}

/// For exploring the graph: the closure `sym` is bound to, noted in `probed`
/// rather than in the file's dependency record — the graph is the store's, and the answers
/// that rest on it record what their typing reads.
fn probe(
    heap: &Heap,
    sym: Symbol,
    probed: &mut FastMap<Symbol, Option<crate::core::value::ClosureId>>,
) -> Option<crate::core::value::ClosureId> {
    *probed
        .entry(sym)
        .or_insert_with(|| bound_closure(heap, sym))
}

/// The closure `sym` is bound to right now, read without recording it.
fn bound_closure(heap: &Heap, sym: Symbol) -> Option<crate::core::value::ClosureId> {
    let global = heap.env_get(heap.global(), sym)?;
    match crate::builtins::contracts::shim_original(heap, global).unwrap_or(global) {
        Value::Fn(id) => Some(id),
        _ => None,
    }
}

/// Every closure-bound name the arms of closure `id` mention, in a fixed order.
fn callees(
    heap: &Heap,
    id: crate::core::value::ClosureId,
    probed: &mut FastMap<Symbol, Option<crate::core::value::ClosureId>>,
) -> Vec<Symbol> {
    let bodies: Vec<Value> = heap
        .closure(id)
        .arms
        .iter()
        .flat_map(|arm| arm.body.iter().copied())
        .collect();
    let mut names: Vec<Symbol> = super::super::walk::collect_all_syms(heap, &bodies)
        .into_iter()
        .filter(|&name| probe(heap, name, probed).is_some())
        .collect();
    // So the graph — and every component number — is the same whatever the hash seed.
    names.sort_unstable_by_key(|name| value::symbol_name_ref(*name));
    names
}

/// Drop everything if `heap` is of another runtime, or a global something kept observed
/// was defined or redefined since the store was last current.
fn keep_current(heap: &Heap) {
    // Not while answers are being worked out: they hold component numbers. A global
    // rebound meanwhile (a module loaded on demand) is still seen — the comparison is with
    // the generation the store was last current at.
    if PREPARING.get() > 0 || WORKING.with(|working| !working.borrow().is_empty()) {
        return;
    }
    let generation = heap.runtime_generation();
    STORE.with(|store| {
        let mut store = store.borrow_mut();
        let same_runtime = store
            .runtime
            .as_ref()
            .is_some_and(|handle| heap.is_runtime(handle));
        if same_runtime && store.generation == generation {
            return;
        }
        let stale = !same_runtime
            || heap.rebound_since(store.generation).iter().any(|name| {
                store
                    .observed
                    .get(name)
                    .is_some_and(|&was| was != Fact::of(heap, *name))
                    || store
                        .graph
                        .probed
                        .get(name)
                        .is_some_and(|&was| was != bound_closure(heap, *name))
            });
        if stale {
            *store = Store {
                runtime: Some(heap.runtime_handle()),
                ..Store::default()
            };
            RECORDED.with(|recorded| recorded.borrow_mut().clear());
            VIEW_HOLDS.with(|holds| holds.borrow_mut().clear());
            PREPARED.with(|prepared| prepared.borrow_mut().clear());
        }
        store.generation = generation;
    });
}

/// The component of image function `root`, exploring the graph from it as needed; `None`
/// when `root` is not bound to a closure.
fn component(heap: &Heap, root: Symbol) -> Option<u32> {
    if let Some(id) = STORE.with(|store| store.borrow().graph.component_of.get(&root).copied()) {
        return Some(id);
    }
    let mut graph = STORE.with(|store| std::mem::take(&mut store.borrow_mut().graph));
    if probe(heap, root, &mut graph.probed).is_some() {
        explore(heap, root, &mut graph);
    }
    let id = graph.component_of.get(&root).copied();
    STORE.with(|store| store.borrow_mut().graph = graph);
    id
}

/// Tarjan's algorithm from `root`, iterative: assign a component to every image function
/// reachable from it that has none yet.
fn explore(heap: &Heap, root: Symbol, graph: &mut ImageGraph) {
    struct Frame {
        name: Symbol,
        callees: Vec<Symbol>,
        next: usize,
    }
    #[derive(Default)]
    struct Search {
        index: FastMap<Symbol, u32>,
        low: FastMap<Symbol, u32>,
        stack: Vec<Symbol>,
        on_stack: FastSet<Symbol>,
        callees_of: FastMap<Symbol, Vec<Symbol>>,
        counter: u32,
    }
    impl Search {
        fn open(
            &mut self,
            heap: &Heap,
            name: Symbol,
            probed: &mut FastMap<Symbol, Option<crate::core::value::ClosureId>>,
        ) -> Frame {
            self.index.insert(name, self.counter);
            self.low.insert(name, self.counter);
            self.counter += 1;
            self.stack.push(name);
            self.on_stack.insert(name);
            let found = probe(heap, name, probed)
                .map(|id| callees(heap, id, probed))
                .unwrap_or_default();
            Frame {
                name,
                callees: found,
                next: 0,
            }
        }
    }
    let mut search = Search::default();
    let mut frames = vec![search.open(heap, root, &mut graph.probed)];
    while let Some(frame) = frames.last_mut() {
        if let Some(&callee) = frame.callees.get(frame.next) {
            frame.next += 1;
            let name = frame.name;
            if graph.component_of.contains_key(&callee) {
                continue;
            }
            if !search.index.contains_key(&callee) {
                let next = search.open(heap, callee, &mut graph.probed);
                frames.push(next);
            } else if search.on_stack.contains(&callee) {
                let reached = search.index[&callee];
                let mine = search.low.get_mut(&name).expect("an open node");
                *mine = (*mine).min(reached);
            }
            continue;
        }
        let Frame {
            name,
            callees: found,
            ..
        } = frames.pop().expect("a frame");
        search.callees_of.insert(name, found);
        let name_low = search.low[&name];
        if let Some(parent) = frames.last() {
            let parent_low = search.low.get_mut(&parent.name).expect("an open node");
            *parent_low = (*parent_low).min(name_low);
        }
        if name_low != search.index[&name] {
            continue;
        }
        // `name` roots a component: it and everything above it on the stack.
        let id = u32::try_from(graph.components.len()).expect("component count");
        let mut members = Vec::new();
        loop {
            let member = search.stack.pop().expect("the root is on the stack");
            search.on_stack.remove(&member);
            graph.component_of.insert(member, id);
            members.push(member);
            if member == name {
                break;
            }
        }
        members.sort_unstable_by_key(|member| value::symbol_name_ref(*member));
        let mut successors: Vec<u32> = Vec::new();
        for member in &members {
            for callee in search.callees_of.remove(member).unwrap_or_default() {
                if let Some(&other) = graph.component_of.get(&callee)
                    && other != id
                    && !successors.contains(&other)
                {
                    successors.push(other);
                }
            }
        }
        graph.components.push(Component {
            members: members.into_boxed_slice(),
            successors: successors.into_boxed_slice(),
        });
    }
}

/// Record `observed` into the heap's dependency record, once per record.
fn record(heap: &Heap, observed: &(u32, Observed)) {
    if !RECORDED.with(|recorded| recorded.borrow_mut().insert(observed.0)) {
        return;
    }
    let (_, observed) = observed;
    for &sym in &observed.syms {
        heap.rec_check_dep_sym(sym);
    }
    for prefix in &observed.known_ns {
        heap.rec_check_dep_ns(prefix);
    }
    for prefix in &observed.exports {
        heap.rec_check_dep_exports(prefix);
    }
    for &bare in &observed.import_lookups {
        heap.rec_check_dep_import_lookup(bare);
    }
}

/// Would a question about image function `sym` be worked out here — is it a closure, and
/// not in the component of an answer being worked out? A call site asks this before typing
/// its arguments, which a refusal would waste.
pub(in crate::types::check) fn image_open(heap: &Heap, sym: Symbol) -> bool {
    if result_depth() == 0 {
        return false;
    }
    keep_current(heap);
    component(heap, sym).is_some_and(|id| !WORKING.with(|working| working.borrow().contains(&id)))
}

/// The answer to `question` about an image function — kept, or worked out by `work_out` in
/// the clean room and kept. `None` when the question is refused: its function is in the
/// component of the answer being worked out (read flat there), or too many are open.
pub(super) fn answer(
    heap: &Heap,
    question: Question,
    work_out: impl FnOnce() -> Answer,
) -> Option<Answer> {
    keep_current(heap);
    let Some(id) = component(heap, question.function()) else {
        // Not a closure: nothing to work out and nothing worth keeping.
        return Some(work_out());
    };
    let refused = WORKING.with(|working| {
        let working = working.borrow();
        match working.iter().position(|&open| open == id) {
            // The designed refusal: a question inside the component being worked out.
            Some(at) if at + 1 == working.len() => Some(false),
            // A refusal of an OUTER component — a call-graph edge the exploration did not
            // see. It is the moment's, so nothing open may be kept.
            Some(_) => Some(true),
            None if working.len() >= MAX_WORKING => Some(true),
            None => None,
        }
    });
    if let Some(poison) = refused {
        if poison {
            POISONED.set(POISONED.get() + 1);
            limits::met(Limit::LibraryDepth);
        }
        return None;
    }
    let variants: Vec<(Answer, Rc<(u32, Observed)>, Rc<[ViewRead]>, LimitsMet)> =
        STORE.with(|store| {
            store
                .borrow()
                .kept
                .get(&question)
                .map(|variants| {
                    variants
                        .iter()
                        .map(|kept| {
                            (
                                kept.answer.clone(),
                                Rc::clone(&kept.observed),
                                Rc::clone(&kept.view),
                                kept.limits,
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        });
    for (found, observed, view, met) in variants {
        let number = observed.0;
        let holds = match VIEW_HOLDS.with(|holds| holds.borrow().get(&number).copied()) {
            Some(holds) => holds,
            None => {
                let holds = view_holds(heap, &view);
                VIEW_HOLDS.with(|cache| cache.borrow_mut().insert(number, holds));
                holds
            }
        };
        if holds {
            // The answer being worked out, if any, rests on the same lookups.
            VIEW_LOGS.with(|logs| {
                if let Some(log) = logs.borrow_mut().last_mut() {
                    log.extend(view.iter().cloned());
                }
            });
            record(heap, &observed);
            limits::include(met);
            return Some(found);
        }
    }
    // An answer that rests on a refusal is not kept, and a chain refused at `MAX_WORKING` deep
    // poisons every answer open above it: each was worked out again by every caller that asked
    // it, each time down to the same refusal, so the work grew as the chain's fan-out to the
    // sixteenth power (a cold `nest check` of a tree's src, tests and tools in one call: 8.4
    // million refusals in 90 s, unending, 2026-12-12). The same question under the same open
    // chain is worked out to the same answer, so it is remembered while that chain is open,
    // and its asker is poisoned by it as working it out would have.
    let open_chain: Box<[u32]> = WORKING.with(|working| working.borrow().as_slice().into());
    let unkept_key = (question.clone(), open_chain);
    if let Some((found, met)) = UNKEPT.with(|unkept| unkept.borrow().get(&unkept_key).cloned()) {
        POISONED.set(POISONED.get() + 1);
        limits::include(met);
        return Some(found);
    }
    // This answer's limits are the ones its own working-out meets. What `prepare_signatures`
    // asks ahead is reported by whichever answer comes to use it.
    let outer_limits = limits::take();
    if matches!(question, Question::Sig(_) | Question::Overloads(_)) {
        prepare_signatures(heap, id);
    }
    limits::take();
    let poisoned_before = POISONED.get();
    let outer = heap.take_check_dep_record();
    heap.begin_check_dep_record();
    let outer_recorded = RECORDED.with(|recorded| std::mem::take(&mut *recorded.borrow_mut()));
    let inside = match &question {
        Question::Result(_, _, depth) => depth.saturating_sub(1),
        Question::Sig(_) | Question::Overloads(_) => {
            u8::try_from(MAX_SPECIALIZE_DEPTH).unwrap_or(u8::MAX)
        }
    };
    let (found, view) = {
        let _working = Open::working(id);
        VIEW_LOGS.with(|logs| logs.borrow_mut().push(Vec::new()));
        let outer_depth = RESULT_DEPTH.replace(Some(inside));
        let found = clean_room(work_out);
        RESULT_DEPTH.set(outer_depth);
        let mut view = VIEW_LOGS
            .with(|logs| logs.borrow_mut().pop())
            .unwrap_or_default();
        let mut seen: FastSet<ViewRead> = FastSet::default();
        view.retain(|read| seen.insert(read.clone()));
        (found, Rc::<[ViewRead]>::from(view))
    };
    VIEW_LOGS.with(|logs| {
        if let Some(log) = logs.borrow_mut().last_mut() {
            log.extend(view.iter().cloned());
        }
    });
    RECORDED.with(|recorded| *recorded.borrow_mut() = outer_recorded);
    let mut observed = Observed::default();
    if let Some(inner) = heap.take_check_dep_record() {
        observed.syms = inner.syms.into_iter().collect();
        observed.known_ns = inner.known_ns.into_iter().collect();
        observed.exports = inner.exports.into_iter().collect();
        observed.import_lookups = inner.import_lookups.into_iter().collect();
    }
    if let Some(outer) = outer {
        heap.put_check_dep_record(outer);
    }
    let met = limits::so_far();
    limits::include(outer_limits);
    let keep = POISONED.get() == poisoned_before;
    if !keep {
        UNKEPT.with(|unkept| {
            let mut unkept = unkept.borrow_mut();
            if unkept.len() >= MAX_UNKEPT {
                unkept.clear();
            }
            unkept.insert(unkept_key, (found.clone(), met));
        });
    }
    let observed = STORE.with(|store| {
        let mut store = store.borrow_mut();
        let number = store.next_observed;
        store.next_observed += 1;
        let observed = Rc::new((number, observed));
        if keep && store.kept.len() < MAX_KEPT {
            for &sym in &observed.1.syms {
                store
                    .observed
                    .entry(sym)
                    .or_insert_with(|| Fact::of(heap, sym));
            }
            // A few views per question; past that the oldest gives way.
            let variants = store.kept.entry(question).or_default();
            if variants.len() >= MAX_VIEWS {
                variants.remove(0);
            }
            variants.push(Kept {
                answer: found.clone(),
                view,
                observed: Rc::clone(&observed),
                limits: met,
            });
            VIEW_HOLDS.with(|holds| holds.borrow_mut().insert(number, true));
        }
        observed
    });
    record(heap, &observed);
    if WORKING.with(|working| working.borrow().is_empty()) {
        // (the outermost answer is done: what could not be kept is the moment's, and goes)
        UNKEPT.with(|unkept| unkept.borrow_mut().clear());
    }
    Some(found)
}

/// Ask the signatures of every function below component `root` in the call graph, callees
/// before callers, so working out `root`'s own finds each of them kept: a signature then
/// costs one level of nesting, not a chain the length of the graph's longest path.
fn prepare_signatures(heap: &Heap, root: u32) {
    let _preparing = Open::preparing();
    let mut order: Vec<u32> = Vec::new();
    let mut stack: Vec<(u32, usize)> = vec![(root, 0)];
    let mut seen: FastSet<u32> = FastSet::default();
    seen.insert(root);
    while let Some((id, next)) = stack.pop() {
        let successor = STORE.with(|store| {
            let store = store.borrow();
            store.graph.components[id as usize]
                .successors
                .get(next)
                .copied()
        });
        match successor {
            Some(successor) => {
                stack.push((id, next + 1));
                let fresh = PREPARED.with(|prepared| !prepared.borrow().contains(&successor));
                if fresh && seen.insert(successor) {
                    stack.push((successor, 0));
                }
            }
            None if id != root => order.push(id),
            None => {}
        }
    }
    for id in order {
        PREPARED.with(|prepared| prepared.borrow_mut().insert(id));
        let members =
            STORE.with(|store| store.borrow().graph.components[id as usize].members.clone());
        for member in members.iter().copied() {
            infer_sig(heap, member);
            infer_overload_of(heap, member);
        }
    }
}

/// Run `work_out` with no file state in scope but the file's view of the image (logged): no
/// specialization in flight, a fresh `expr_ty` depth. The outermost image question enters
/// it; the inner ones are inside.
fn clean_room<R>(work_out: impl FnOnce() -> R) -> R {
    if WORKING.with(|working| working.borrow().len()) > 1 {
        return super::super::infer::with_fresh_depth(work_out);
    }
    let specializing = SPECIALIZING.with(|open| std::mem::take(&mut *open.borrow_mut()));
    let nest = SPEC_ARG_NEST.with(|nest| nest.replace(0));
    let out = super::super::infer::with_fresh_depth(work_out);
    SPEC_ARG_NEST.with(|cell| cell.set(nest));
    SPECIALIZING.with(|open| *open.borrow_mut() = specializing);
    out
}

/// What image function `sym` returns for arguments of types `inputs`: its body re-typed
/// under them in the clean room. `None` when nothing can be learned (not a closure, no
/// fixed arm that admits the call, a body that cannot be typed) or the question is refused.
pub(in crate::types::check) fn image_summary(
    heap: &Heap,
    sym: Symbol,
    inputs: &[Option<Ty>],
) -> Option<Ty> {
    let depth = result_depth();
    if depth == 0 || inputs.iter().all(Option::is_none) {
        return None;
    }
    let question = Question::Result(sym, inputs.to_vec(), depth);
    match answer(heap, question, || {
        Answer::Result(summarized(heap, sym, inputs))
    })? {
        Answer::Result(ty) => ty,
        _ => None,
    }
}

/// [`image_summary`]'s work: `sym`'s fixed arms of this arity that admit `inputs`, each
/// tail typed with its heads bound to them, the union — or the self-recursive fixpoint.
fn summarized(heap: &Heap, sym: Symbol, inputs: &[Option<Ty>]) -> Option<Ty> {
    let arms = loaded_fixed_arms(heap, sym)?;
    let base = Ctx::default();
    if arms.iter().any(|arm| arm.result_mentions(heap, sym)) {
        return specialize_recursive(heap, sym, &arms, inputs, &base);
    }
    let mut ret: Option<Ty> = None;
    for arm in arms.iter().filter(|arm| arm.heads.len() == inputs.len()) {
        let admits = arm
            .heads
            .iter()
            .zip(inputs)
            .all(|(&head, input)| match input {
                Some(ty) => !ty.clone().intersect(pattern_domain(heap, head)).is_never(),
                None => true,
            });
        if !admits {
            continue;
        }
        let mut scope = base.with_inferring_self(sym);
        for (&head, input) in arm.heads.iter().zip(inputs) {
            scope = bind_head(heap, scope, head, input.clone());
        }
        // One untypeable arm makes the union an under-approximation.
        let ty = super::walk::body_ty(heap, &arm.body, &scope)?;
        ret = Some(match ret {
            Some(acc) => acc.union(ty),
            None => ty,
        });
    }
    ret
}

#[cfg(test)]
mod deep_chains {
    //! A chain of image answers worked out inside one another past [`MAX_WORKING`]: its
    //! innermost question is refused, and every answer open above it rests on the refusal and
    //! may not be kept. Each caller asked them again, each time down to the same refusal, so a
    //! chain asking twice at every link was worked out 2^16 times over (a cold `nest check` of
    //! a tree's src, tests and tools in one call ran on without end, 2026-12-12). Specialized
    //! results are asked here, which `prepare_signatures` does not answer callees-first, so the
    //! chain is as deep as it is long, whatever the call graph sees.
    use super::*;
    use crate::core::heap::Heap;
    use crate::core::value::{EnvId, Tag, intern};
    use std::cell::Cell;

    const LINKS: usize = 24;

    fn link_name(index: usize) -> Symbol {
        intern(&format!("deep-chain-link-{index}"))
    }

    /// `link_name(index)`'s answer, asking the next link twice: `int` when both answer `int`,
    /// unknown when either is refused or unknown. `workings` counts each one worked out.
    fn asked(heap: &Heap, index: usize, workings: &Cell<usize>) -> Option<Answer> {
        let question = Question::Result(link_name(index), vec![Some(Ty::of(Tag::Int))], 2);
        answer(heap, question, || {
            workings.set(workings.get() + 1);
            if index + 1 == LINKS {
                return Answer::Result(Some(Ty::of(Tag::Int)));
            }
            let first = asked(heap, index + 1, workings);
            let second = asked(heap, index + 1, workings);
            let both_int = [first, second]
                .iter()
                .all(|found| matches!(found, Some(Answer::Result(Some(_)))));
            Answer::Result(both_int.then(|| Ty::of(Tag::Int)))
        })
    }

    /// What `asked` answers, worked out with no store: a link asked with `MAX_WORKING`
    /// answers open is refused, and the refusal reaches every link above it.
    fn expected(index: usize) -> Option<Option<String>> {
        if index >= MAX_WORKING {
            return None;
        }
        if index + 1 == LINKS {
            return Some(Some("int".to_string()));
        }
        match expected(index + 1) {
            Some(Some(_)) => Some(Some("int".to_string())),
            _ => Some(None),
        }
    }

    fn shown(found: Option<Answer>) -> Option<Option<String>> {
        found.map(|answer| match answer {
            Answer::Result(ty) => ty.map(|ty| ty.to_string()),
            _ => panic!("a result question answered as another kind"),
        })
    }

    #[test]
    fn a_chain_refused_for_depth_is_worked_out_once_a_link_and_answers_as_before() {
        let mut interp = crate::Interp::new();
        // (each link calls the next twice; the image functions are only what `component` reads)
        for index in (0..LINKS).rev() {
            let body = if index + 1 == LINKS {
                "x".to_string()
            } else {
                let next = index + 1;
                format!("(+ (deep-chain-link-{next} x) (deep-chain-link-{next} x))")
            };
            interp
                .eval_str(&format!("(defn deep-chain-link-{index} (x) {body})"))
                .expect("defn");
        }
        let mut heap = Heap::with_regions(interp.heap.prelude_arc(), interp.heap.runtime_arc());
        heap.set_global(EnvId::GLOBAL);
        let workings = Cell::new(0);
        let found = asked(&heap, 0, &workings);
        assert_eq!(
            shown(found),
            expected(0),
            "the chain's answer is what it was"
        );
        // (the sixteen links open when the seventeenth was refused, each once: before, link
        // `k` was worked out 2^k times, 65535 in all)
        assert_eq!(
            workings.get(),
            MAX_WORKING,
            "each link below the refusal worked out once"
        );
        // (and none of them was kept: each rests on the refusal)
        let kept = STORE.with(|store| {
            (0..MAX_WORKING)
                .filter(|&index| {
                    let question =
                        Question::Result(link_name(index), vec![Some(Ty::of(Tag::Int))], 2);
                    store.borrow().kept.contains_key(&question)
                })
                .count()
        });
        assert_eq!(
            kept, 0,
            "an answer resting on a refusal is not kept for the run"
        );
    }
}
