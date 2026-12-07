//! The `Send`, self-contained value form a [`Value`] takes to cross a heap.
//!
//! `Heap` (per-process) is `!Sync` and uses local-only handles, so a `Value`
//! can't directly cross into another process's heap or across the wire. This
//! module is the bridge: [`to_message`] deep-copies a `Value` out into a
//! [`Message`] (an inert, owned, `Send` tree); [`from_message`] rebuilds the
//! `Message` into a destination heap. Symbols travel by their interned id
//! locally and by name across nodes (the `dist` codec re-interns on arrival).
//!
//! Closures travel as data via [`ClosureMsg`] (ADR-033 closure-as-data),
//! capturing only the free *local* bindings the body actually references —
//! free globals re-resolve on the receiver.
//!
//! Both directions cap nesting at [`MAX_MESSAGE_DEPTH`]; the wire codec in
//! `crate::dist::wire` uses the same depth bound so round-trip is symmetric
//! and neither side can be tricked into overflowing its native Rust stack.

use std::sync::Arc;

use crate::core::blob::SharedBlob;
use crate::core::heap::Heap;
use crate::core::value::{self, Closure, ClosureId, EnvId, MapId, NativeId, Symbol, Value};
use crate::error::{LispError, Pos};

/// A `Send`, self-contained copy of a value, for crossing heaps.
///
/// `Clone` and `Drop` are written by hand (below): the derived ones recurse once per
/// nesting level, and a value built at runtime is nested as deep as the program made it.
pub enum Message {
    Nil,
    Bool(bool),
    Int(i64),
    /// An arbitrary-precision integer (a value outside the i64 range), sent as
    /// its decimal string — a portable form that round-trips across nodes (which
    /// have independent heaps) without a custom byte layout. The receiver's
    /// `from_message` parses it and `int_from_bigint`-normalizes it.
    BigInt(String),
    /// An arbitrary-precision base-10 decimal, sent as its canonical decimal
    /// string (mirrors [`Message::BigInt`]) — a portable form that round-trips
    /// across nodes without a custom byte layout. The receiver's `from_message`
    /// parses it back into a `Value::Decimal`.
    Decimal(String),
    /// An exact rational, sent as its `num/den` string (mirrors [`Message::Decimal`]).
    /// The receiver's `from_message` parses it back into a `Value::Ratio`.
    Ratio(String),
    Float(f64),
    /// A small string sent inline by deep copy. Used for strings below
    /// [`crate::core::blob::SHARED_BLOB_THRESHOLD`] (where atomic refcount
    /// traffic would dominate the per-byte copy) and for any string arriving
    /// from a cross-node wire send (the sender's `Arc<SharedBlob>` cannot be
    /// shared across runtimes — the receiver re-allocates).
    Str(String),
    /// A large string sent by handle. The sender bumps the `Arc` refcount
    /// once, both sides keep the same `SharedBlob` identity, and no bytes are
    /// copied. Only used *within one runtime*; the dist wire encoder
    /// downgrades this back to `Str`, since a handle means nothing to
    /// another runtime.
    StrShared(Arc<SharedBlob>),
    /// **Raw bytes** sent by handle. Always
    /// Arc-backed, so within one runtime it crosses by reference (a refcount bump, no byte
    /// copy). A same-runtime receiver reconstructs it with `alloc_bytes`. Across the wire (a
    /// cross-node send, or the startup image) it is copied inline as a length-prefixed raw
    /// blob — immutable data, so the receiver allocates its own `SharedBlob` with no shared
    /// identity. Never decoded as UTF-8 text.
    Bytes(Arc<SharedBlob>),
    Sym(Symbol),
    Keyword(Symbol),
    /// A closure sent **by shared handle** rather than by deep copy — the serialised
    /// counterpart of ADR-194's L1 fast path, and the fix for the throughput/RSS decay in
    /// `docs/handoff.md` thread 6.
    ///
    /// Only ever produced when the closure already lives in the shared RUNTIME region and
    /// the target process is on the **same runtime** (`Mailbox::runtime_tag`), so the handle
    /// means the same thing on both sides. Deep-copying it instead is what made the receiver
    /// hold a LOCAL closure, which has no VM-eligible arm (`cache_key` requires a non-LOCAL
    /// body), so it tree-walked every call and `spawn_impl` re-promoted a fresh copy into the
    /// append-only region per call — ~0.87 RUNTIME closures per operation, unbounded.
    ///
    /// `pin` keeps the handle's generation alive for exactly as long as this message exists.
    /// A queued message is in no heap and no process's roots, so the drain's reachability
    /// probe cannot see it — and the drain's cached clean ack explicitly assumes it cannot
    /// exist. See [`crate::core::heap::GenPin`]. The dist wire encoder must reject this
    /// variant: a handle is meaningless to another runtime (separate regions).
    FnShared {
        bits: u64,
        pin: crate::core::heap::GenPin,
    },
    /// A cons-list value, plus the **source position** of the original pair
    /// (if known). Carrying the `Pos` here lets a remote-shipped closure's
    /// body forms keep their source coordinates through `(send …)` and across
    /// nodes — the receiver's `from_message` re-stamps it on the rebuilt pair
    /// via `heap.set_form_pos`, so a diagnostic from inside a remote-run
    /// lambda still points at the *sender's* source line. `None` for lists
    /// built at runtime (no recorded position to begin with).
    List(Vec<Message>, Option<Pos>),
    /// An improper (dotted) list, `(a b . c)`: the items, then the tail as the LAST
    /// element — so it has at least two, and every walker treats it as a flat container.
    Dotted(Vec<Message>),
    Vector(Vec<Message>),
    /// A vector of [`PACKED_FLOATS_MIN`] or more elements, every one a float, carried as the
    /// bare `f64`s: eight bytes an element where a `Vector` of `Float`s takes a whole
    /// `Message` each, so a mesh, a joint palette or a block of samples crosses as one tight
    /// buffer instead of a tree. It is the same Brood value as that `Vector` — it rebuilds
    /// as an ordinary vector of floats, and a node link sends it as one.
    FloatVector(Vec<f64>),
    Map(Vec<(Message, Message)>),
    /// A **failure** value — its fields, mirroring `Map` (they share one CHAMP store).
    Failure(Vec<(Message, Message)>),
    /// A **record** (ADR-542) — its identity and its fields. In-process the id is the
    /// interned `Symbol`; the node-link wire codec re-encodes it by name, as it does a
    /// keyword, since separate runtimes have independent interners.
    Record(Symbol, Vec<(Message, Message)>),
    /// A set value — its elements (the backing values are all `true`, so only the
    /// elements ship). Rebuilt as a `Value::Set` on the receiver, preserving the
    /// distinct set type across a `send`/node boundary.
    Set(Vec<Message>),
    Ref(u64),
    /// A process id carrying node identity. In-process this keeps the interned
    /// node `Symbol`; the node-link wire codec (`crate::dist`) re-encodes the
    /// node by *name*, since separate runtimes have independent interners.
    Pid {
        node: Symbol,
        id: u64,
    },
    /// A TCP socket id. Valid only *within one runtime* (the socket registry is
    /// global to the OS process); the dist wire codec rejects it, since the id is
    /// meaningless on another node.
    Socket(u64),
    /// A child-process id. Valid only *within one runtime* (the subprocess registry
    /// is global to the OS process); the dist wire codec rejects it, since the id is
    /// meaningless on another node. The subprocess reader thread emits this in its
    /// `[:proc handle …]` mailbox messages.
    Subprocess(u64),
    /// An in-memory table id (the shared mutable table, ADR-107). Valid only *within one runtime*
    /// (the table registry is global to the OS process) — it may cross in a message or
    /// be captured by a `spawn`ed closure, so many processes share one store. NOT
    /// node-portable: the cross-node wire codec rejects it (the id means nothing in
    /// another runtime). Only the handle rides the message; the store's contents are
    /// deep clones already.
    Table(u64),
    /// A serialised closure (a function sent as a message). Because a closure's body and
    /// its optionals' defaults are S-expression *forms* (plain data), and its free
    /// globals resolve on the receiver, a function can travel as data. Only its free
    /// *local* variables are copied (see [`ClosureMsg::captured`]). This is what
    /// makes `(spawn …)` shippable to another node — see `docs/decisions.md`.
    Closure(Box<ClosureMsg>),
    /// A builtin (`Value::Native`) carried by the **name** it is bound to, not by its Rust
    /// function pointer (which has no portable form). Produced ONLY by the startup-image
    /// writer ([`to_message_image`]): the image restores global bindings in the same runtime,
    /// where a builtin is a stable, registered primitive, so it travels by name and
    /// [`from_message`] re-resolves it. A cross-process / cross-node *message* still refuses a
    /// builtin — the image is binary-keyed (system/build-id in its fingerprint), so the name is
    /// guaranteed to resolve to the same primitive on read; a plain message has no such
    /// guarantee. The wire codec encodes it like any other by-name symbol.
    Native(Symbol),
}

/// The wire form of a [`Closure`]: everything but the global env, which is
/// re-resolved on the receiver rather than copied.
///
/// `pub(crate)` fields rather than accessors: the wire codec in
/// `crate::dist` needs every field (closure-as-data shipping; ADR-033) and
/// they're inert plain data once built — no invariant to defend at the
/// boundary.
/// Run `f` on a stack that has room for it. Every walker over a `Message` recurses once
/// per nesting level, and a value built at runtime can be nested to any depth — the
/// reader's 256-level cap is for source, not for `(fold xs nil (fn (acc x) [x acc]))` —
/// so each CONTAINER step grows the native stack when it is near its end (a leaf pays
/// nothing). A fixed depth cap instead would make an ordinary deep persistent structure
/// unsendable.
pub(crate) fn grow<R>(f: impl FnOnce() -> R) -> R {
    crate::stack::maybe_grow(64 * 1024, 1024 * 1024, f)
}

/// How many source positions rebuilding `message` re-stamps: its non-empty lists that carry
/// one (`from_message` calls `set_form_pos` for exactly those; an empty list rebuilds as nil).
/// A loader that knows the total sizes the position table once instead of growing it by
/// doubling through the load. Walks with an explicit stack, as [`message_bytes`] does.
pub(crate) fn positioned_lists(message: &Message) -> usize {
    let mut total = 0usize;
    let mut pending = vec![message];
    while let Some(next) = pending.pop() {
        if let Message::List(items, Some(_)) = next
            && !items.is_empty()
        {
            total += 1;
        }
        next.for_each_child(|child| pending.push(child));
    }
    total
}

/// The bytes a queued message holds: every node, its text, and the blobs it shares. An
/// estimate for choosing which process to stop under memory pressure
/// ([`crate::process::pressure`]), so a shared blob counts in full for every holder. Walks
/// with an explicit stack, so a deeply nested message costs no native stack.
pub(crate) fn message_bytes(message: &Message) -> usize {
    let mut total = 0usize;
    let mut pending = vec![message];
    while let Some(next) = pending.pop() {
        total += std::mem::size_of::<Message>();
        match next {
            Message::BigInt(text) | Message::Decimal(text) | Message::Ratio(text) => {
                total += text.capacity()
            }
            Message::Str(text) => total += text.capacity(),
            Message::StrShared(blob) | Message::Bytes(blob) => total += blob.len(),
            Message::FloatVector(numbers) => {
                total += numbers.capacity() * std::mem::size_of::<f64>()
            }
            _ => {}
        }
        next.for_each_child(|child| pending.push(child));
    }
    total
}

impl Message {
    /// The `Message::Pid` of a process `id` that lives on **this** runtime.
    pub(crate) fn local_pid(id: u64) -> Message {
        Message::Pid {
            node: crate::dist::local_node(),
            id,
        }
    }

    /// A container (or a shipped closure, whose arms and captures are nested messages):
    /// a recursive walk over it takes its step under [`grow`], since a message is nested
    /// as deep as the sender built it. A leaf pays nothing.
    /// Visit every message directly inside this one: a container's elements, a map's keys
    /// and values, and a closure's captured values, optional defaults and arm bodies.
    ///
    /// The one list of what a message contains, for the walkers that only read. `Drop`'s
    /// `take_children` moves the same children out and `message_fits` must stop early, so
    /// each keeps its own match — but over this same set. `message_bytes` once stopped at a
    /// closure, so a queued closure's captured data went uncounted by the memory-pressure
    /// victim choice.
    pub(crate) fn for_each_child<'a>(&'a self, mut visit: impl FnMut(&'a Message)) {
        match self {
            Message::List(items, _)
            | Message::Dotted(items)
            | Message::Vector(items)
            | Message::Set(items) => items.iter().for_each(visit),
            Message::Map(entries) | Message::Failure(entries) | Message::Record(_, entries) => {
                for (key, value) in entries {
                    visit(key);
                    visit(value);
                }
            }
            Message::Closure(closure) => {
                for (_, value) in &closure.captured {
                    visit(value);
                }
                for arm in &closure.arms {
                    for (_, default) in &arm.optionals {
                        visit(default);
                    }
                    arm.body.iter().for_each(&mut visit);
                }
            }
            _ => {}
        }
    }

    /// [`Message::for_each_child`], mutably: the same children, for a walk that rewrites a
    /// message in place (a guest link renaming the pids of its own node, ADR-425).
    pub(crate) fn for_each_child_mut<'a>(&'a mut self, mut visit: impl FnMut(&'a mut Message)) {
        match self {
            Message::List(items, _)
            | Message::Dotted(items)
            | Message::Vector(items)
            | Message::Set(items) => items.iter_mut().for_each(visit),
            Message::Map(entries) | Message::Failure(entries) | Message::Record(_, entries) => {
                for (key, value) in entries {
                    visit(key);
                    visit(value);
                }
            }
            Message::Closure(closure) => {
                for (_, value) in &mut closure.captured {
                    visit(value);
                }
                for arm in &mut closure.arms {
                    for (_, default) in &mut arm.optionals {
                        visit(default);
                    }
                    arm.body.iter_mut().for_each(&mut visit);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn nests(&self) -> bool {
        matches!(
            self,
            Message::List(..)
                | Message::Dotted(..)
                | Message::Vector(..)
                | Message::Map(..)
                | Message::Failure(..)
                | Message::Record(..)
                | Message::Set(..)
                | Message::Closure(..)
        )
    }
}

impl Clone for Message {
    fn clone(&self) -> Self {
        match self {
            Message::Nil => Message::Nil,
            Message::Bool(b) => Message::Bool(*b),
            Message::Int(n) => Message::Int(*n),
            Message::BigInt(s) => Message::BigInt(s.clone()),
            Message::Decimal(s) => Message::Decimal(s.clone()),
            Message::Ratio(s) => Message::Ratio(s.clone()),
            Message::Float(f) => Message::Float(*f),
            Message::Str(s) => Message::Str(s.clone()),
            Message::StrShared(b) => Message::StrShared(Arc::clone(b)),
            Message::Bytes(b) => Message::Bytes(Arc::clone(b)),
            Message::Sym(s) => Message::Sym(*s),
            Message::Keyword(s) => Message::Keyword(*s),
            Message::FnShared { bits, pin } => Message::FnShared {
                bits: *bits,
                pin: pin.clone(),
            },
            Message::List(items, pos) => grow(|| Message::List(items.clone(), *pos)),
            Message::Dotted(items) => grow(|| Message::Dotted(items.clone())),
            Message::Vector(items) => grow(|| Message::Vector(items.clone())),
            Message::FloatVector(numbers) => Message::FloatVector(numbers.clone()),
            Message::Map(entries) => grow(|| Message::Map(entries.clone())),
            Message::Failure(entries) => grow(|| Message::Failure(entries.clone())),
            Message::Record(id, entries) => grow(|| Message::Record(*id, entries.clone())),
            Message::Set(items) => grow(|| Message::Set(items.clone())),
            Message::Ref(n) => Message::Ref(*n),
            Message::Pid { node, id } => Message::Pid {
                node: *node,
                id: *id,
            },
            Message::Socket(id) => Message::Socket(*id),
            Message::Subprocess(id) => Message::Subprocess(*id),
            Message::Table(id) => Message::Table(*id),
            Message::Closure(c) => grow(|| Message::Closure(c.clone())),
            Message::Native(s) => Message::Native(*s),
        }
    }
}

impl Drop for Message {
    /// Iterative: the children are moved out into a worklist before any of them is
    /// freed, so a tree nested a million levels deep costs no native stack to drop.
    /// (The derived glue recursed once per level.)
    fn drop(&mut self) {
        let mut work: Vec<Message> = Vec::new();
        take_children(self, &mut work);
        while let Some(mut m) = work.pop() {
            take_children(&mut m, &mut work);
        }
    }
}

/// Move every child of `m` into `out`, leaving `m` a childless shell.
fn take_children(m: &mut Message, out: &mut Vec<Message>) {
    match m {
        Message::List(items, _)
        | Message::Dotted(items)
        | Message::Vector(items)
        | Message::Set(items) => {
            out.append(items);
        }
        Message::Map(entries) | Message::Failure(entries) | Message::Record(_, entries) => {
            for (k, v) in entries.drain(..) {
                out.push(k);
                out.push(v);
            }
        }
        Message::Closure(c) => {
            for (_, v) in c.captured.drain(..) {
                out.push(v);
            }
            for arm in c.arms.iter_mut() {
                for (_, d) in arm.optionals.drain(..) {
                    out.push(d);
                }
                out.append(&mut arm.body);
            }
        }
        _ => {}
    }
}

#[derive(Clone)]
pub struct ClosureMsg {
    pub(crate) name: Option<Symbol>,
    /// One per arity clause (a single-arity closure has one). See `ClosureArm`.
    pub(crate) arms: Vec<ClosureArmMsg>,
    pub(crate) doc: Option<String>,
    /// The closure's *free variables* that resolve to a **local** binding, flattened
    /// to one frame (name → value). Empty = a global-capturing closure (the common
    /// case, e.g. a `(spawn (* (+ 1 1)))` thunk). We copy only what the body actually
    /// references from its lexical scope — not the whole frame chain — so unrelated
    /// (and possibly unsendable) siblings don't ride along, and a closure capturing a
    /// sibling closure can't form a serialisation cycle through its defining frame.
    pub(crate) captured: Vec<(Symbol, Message)>,
    /// Modules the receiving runtime must load before this closure's body can run
    /// (KI-55). Auto-require (ADR-227/229) fires on the node that **compiles** a form;
    /// a shipped closure arrives already expanded and resolved, so nothing on the
    /// receiver triggers the load and a body calling `reflect/form-pos` dies with a bare
    /// `unbound symbol` far from the cause. The sender — which *does* have the module
    /// loaded, or the reference would not resolve for it either — names them here, and
    /// the receiver weaves a load for each one it lacks into the rebuilt body (see
    /// [`guard_form`]). Almost always empty (a bare-name body) or one element. See
    /// [`ModuleNeed`].
    pub(crate) modules: Vec<ModuleNeed>,
    /// The module whose source the closure's code was written in — its contract boundary
    /// (`Closure::module`, ADR-383). Carried so a shipped closure keeps the boundary it
    /// was authored under; a copy that lost it would be contracted like a stranger's.
    pub(crate) module: Option<Symbol>,
    /// The closure's own arms, by handle, when its code lives in a shared region and the
    /// copy stays inside this runtime ([`IntoMessage::share_code`]); `arms` is then empty.
    /// The receiver then runs the same code and finds it compiled: rebuilt as LOCAL data
    /// instead, a body has no `cache_key`, never compiles, and runs on the tree-walker,
    /// where a `receive` cannot park and holds its OS worker (KI-268).
    pub(crate) shared_arms: Option<Arc<[value::ClosureArm]>>,
    /// One pin per RUNTIME generation `shared_arms`' forms live in, held for the message's
    /// whole life: a queued message is in no heap, so the drain cannot see the handles —
    /// the reason [`Message::FnShared`] carries a pin too.
    #[expect(
        dead_code,
        reason = "held for its Drop: each pin lasts exactly as long as the message"
    )]
    pub(crate) shared_pins: Vec<crate::core::heap::GenPin>,
}

/// One module a shipped closure's body needs on the receiver (KI-55).
///
/// Two symbols, because the receiver has two different jobs: `probe` answers "is this
/// already satisfied here?" with a single allocation-free global lookup (it is one
/// qualified name the body actually references, so it is bound exactly when the module
/// is loaded), and `module` is what gets `require-one`d when it is not. Deriving the
/// module on the *sender* also keeps the receiver from having to re-resolve an alias or
/// an intra-package root against its own tables.
#[derive(Clone)]
pub struct ModuleNeed {
    pub(crate) module: Symbol,
    pub(crate) probe: Symbol,
}

/// One arity clause of a [`ClosureMsg`] — the sendable (deep-copied) form of a
/// `ClosureArm`. Params/rest are interned symbols; optionals' defaults and the
/// body are code-as-data.
#[derive(Clone)]
pub struct ClosureArmMsg {
    pub(crate) params: Vec<Symbol>,
    pub(crate) optionals: Vec<(Symbol, Message)>,
    pub(crate) rest: Option<Symbol>,
    pub(crate) body: Vec<Message>,
}

/// The shortest all-float vector copied as a [`Message::FloatVector`]. Below it a vector is
/// a tuple — a point, a colour, a quaternion — that Rust consumers of a message may match
/// element by element, and packing it saves nothing worth having.
pub(crate) const PACKED_FLOATS_MIN: usize = 16;

/// Maximum nesting depth `to_message` will descend into — a sanity bound on a runaway
/// structure, not a stack limit: every walker grows the native stack as it descends
/// ([`grow`]), and `Clone`/`Drop` are hand-written for the same reason, so the cap is
/// a million levels. The wire decoder
/// (`dist::wire::MAX_DECODE_DEPTH`) is defined in terms of this so the two can't
/// diverge — wire round-trip stays symmetric.
pub(crate) const MAX_MESSAGE_DEPTH: u32 = 1 << 20;

/// Deep-copy a value out of `heap` into a `Send` message. A closure is sent as
/// data (see [`ClosureMsg`]); builtins and macros can't be.
pub fn to_message(heap: &Heap, v: Value) -> Result<Message, LispError> {
    crate::perf_time!(ns_msg_out, { to_message_timed(heap, v) })
}

fn to_message_timed(heap: &Heap, v: Value) -> Result<Message, LispError> {
    copy_value(&mut IntoMessage::new(None), heap, v, 0)
}

/// [`to_message`], but told which runtime the message is destined for. When that is *this*
/// runtime, an already-shared RUNTIME closure crosses as a handle ([`Message::FnShared`])
/// instead of being deep-copied. `None` — every other caller, including the whole dist wire
/// path — behaves exactly as before.
pub fn to_message_to_runtime(
    heap: &Heap,
    v: Value,
    dest_runtime: Option<u64>,
) -> Result<Message, LispError> {
    let mut target = IntoMessage::new(dest_runtime);
    // Within this runtime a closure with shared code keeps it, pinned for the message's
    // life (`ClosureMsg::shared_pins`); the same off-switch as `FnShared`.
    target.share_code = dest_runtime == Some(heap.runtime_tag()) && share_fn_enabled();
    copy_value(&mut target, heap, v, 0)
}

thread_local! {
    /// Set only while the startup-image writer serialises a global: it flips a builtin from
    /// "refused" to [`Message::Native`]. A plain `send` never sets it, so message and wire
    /// semantics are unchanged. See [`to_message_image`].
    static IMAGE_NATIVE_BY_NAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Reverts [`IMAGE_NATIVE_BY_NAME`] on drop, so an early `?`-return or a panic can't leave it
/// stuck on for the next `to_message` on this thread.
struct ImageNativeMode;
impl ImageNativeMode {
    fn enter() -> Self {
        IMAGE_NATIVE_BY_NAME.with(|f| f.set(true));
        ImageNativeMode
    }
}
impl Drop for ImageNativeMode {
    fn drop(&mut self) {
        IMAGE_NATIVE_BY_NAME.with(|f| f.set(false));
    }
}

/// [`to_message`] for the **startup image** only: a builtin is serialised by name
/// ([`Message::Native`]) instead of being refused, because the image restores bindings in the
/// same runtime where the primitive is registered under that name (and is binary-keyed, so it
/// re-resolves). Everything else behaves exactly as `to_message`.
pub fn to_message_image(heap: &Heap, v: Value) -> Result<Message, LispError> {
    let _mode = ImageNativeMode::enter();
    copy_value(&mut IntoMessage::new(None), heap, v, 0)
}

/// The death reason for a process killed by an uncaught error: `[:error {…}]`,
/// where the map mirrors [`LispError::to_value_map`] — `{:kind :message [:code
/// :file :line :col :hint :trace]}`, `:trace` a list of `{:fn [:file :line
/// :col]}` frames — so a monitor's `[:down …]` / a trapping link's `[:EXIT …]`
/// carries the **structured** error (reason and stack trace), not
/// a flattened string. Built as a heap-independent [`Message`] directly (the
/// dying process's heap is about to drop), so it deep-copies into any
/// receiver's heap and crosses the dist wire intact. A supervisor can log
/// `(get m :message)` / walk `(get m :trace)` from the reason alone.
pub fn error_reason(e: &crate::error::LispError) -> Message {
    let kw = |s: &str| Message::Keyword(crate::core::value::intern(s));
    let mut m: Vec<(Message, Message)> = Vec::with_capacity(8);
    m.push((kw("kind"), kw(e.kind.tag_name())));
    m.push((kw("message"), Message::Str(e.message().to_string())));
    if let Some(code) = e.code {
        m.push((kw("code"), Message::Str(code.to_string())));
    }
    if let Some(file) = &e.file {
        m.push((kw("file"), Message::Str(file.clone())));
    }
    if let Some(pos) = e.pos {
        m.push((kw("line"), Message::Int(pos.line as i64)));
        m.push((kw("col"), Message::Int(pos.col as i64)));
    }
    if let Some(hint) = &e.hint {
        m.push((kw("hint"), Message::Str(hint.clone())));
    }
    if !e.trace.is_empty() {
        let frames: Vec<Message> = e
            .trace
            .iter()
            .map(|f| {
                let mut fm: Vec<(Message, Message)> = Vec::with_capacity(4);
                if let Some(name) = f.name {
                    fm.push((kw("fn"), Message::Str(name.to_string())));
                }
                if let Some(file) = &f.file {
                    fm.push((kw("file"), Message::Str(file.to_string())));
                }
                if let Some(pos) = f.pos {
                    fm.push((kw("line"), Message::Int(pos.line as i64)));
                    fm.push((kw("col"), Message::Int(pos.col as i64)));
                }
                Message::Map(fm)
            })
            .collect();
        m.push((kw("trace"), Message::List(frames, None)));
    }
    Message::Vector(vec![kw(crate::process::keywords::ERROR), Message::Map(m)])
}

/// [`error_reason`] for a process whose heap is still alive — the reason a crashed green
/// process retires with. The map is what a `catch` in that process would have bound
/// ([`LispError::caught_value`]): a thrown map arrives as thrown, and a contract violation
/// keeps its `:kind :contract`, `:blame`, `:expected` and `:got`, where [`error_reason`]
/// alone has only the error's flattened text to work from (the thrown value is a handle into
/// the heap about to drop). Any of the standard fields — `:kind :message :code :file :line
/// :col :hint :trace` — the bound map lacks is filled in from the error, so a supervisor can
/// read `(get m :message)` and walk `(get m :trace)` from any reason. A throw of something
/// other than a map, or a payload that cannot be copied out, falls back to [`error_reason`]:
/// the reason is always `[:error <map>]`.
pub fn error_reason_in(heap: &mut Heap, e: &crate::error::LispError) -> Message {
    let standard = error_reason(e);
    if e.payload.is_none() {
        return standard;
    }
    let caught = e.caught_value(heap);
    if !matches!(caught, Value::Map(_)) {
        return standard;
    }
    let mut bound = match to_message(heap, caught) {
        Ok(m @ Message::Map(_)) => m,
        _ => return standard,
    };
    let mut standard = standard;
    if let (Message::Map(entries), Message::Vector(parts)) = (&mut bound, &mut standard)
        && let Some(Message::Map(fields)) = parts.last_mut()
    {
        for (key, value) in std::mem::take(fields) {
            let present = match &key {
                Message::Keyword(name) => entries
                    .iter()
                    .any(|(k, _)| matches!(k, Message::Keyword(s) if s == name)),
                _ => true,
            };
            if !present {
                entries.push((key, value));
            }
        }
        *fields = std::mem::take(entries);
    }
    standard
}

// ===== The value walker ======================================================
//
// One deep-copy traversal serves both ways a value leaves its heap: serialised into a
// heap-independent [`Message`] ([`IntoMessage`] — every send, the dist wire, the startup
// image) and copied straight into a parked receiver's heap ([`IntoHeap`] — the L1 fast
// path, [`copy_cross_heap`]). What differs — the output, the budget, and which values
// decline and how — is a [`CopyTarget`]. The walker is generic over it and every target
// method is `#[inline]`, so each target gets its own monomorphised walker: no dynamic
// dispatch, no runtime test of which target is active, and the other target's hooks (a
// budget charge that is a no-op for a message, a `Message` constructor the heap copy never
// calls) compile away.

/// What [`copy_value`] builds and when it stops.
trait CopyTarget {
    /// The copied value: a [`Message`], or a [`Value`] in the destination heap.
    type Out;
    /// Why the walk stopped: a user-facing [`LispError`] for a message, or [`Declined`]
    /// for the L1 copy (whose caller falls back to the `Message` path, which then
    /// produces the error).
    type Decline;
    /// Charge one node of work: called once per value visited and once per cons cell.
    fn charge(&mut self) -> Result<(), Self::Decline>;
    /// Decline up front a container of `nodes` children that cannot fit, before it is
    /// materialised. Checked against the budget, not charged to it — the children are
    /// charged as the walk visits them.
    fn reserve(&mut self, nodes: i64) -> Result<(), Self::Decline>;
    /// A value this target cannot carry; `error` is the user-facing reason.
    fn refuse(&mut self, error: impl FnOnce() -> LispError) -> Self::Decline;
    /// A leaf: `into_heap` builds it in the destination heap, `into_message` as a message.
    /// Each target calls exactly one.
    fn leaf(
        &mut self,
        into_heap: impl FnOnce(&mut Heap) -> Value,
        into_message: impl FnOnce() -> Message,
    ) -> Self::Out;
    /// A LOCAL string whose payload is an `Arc` — it crosses by handle (an atomic
    /// increment, no payload copy) either way.
    fn shared_string(&mut self, blob: Arc<SharedBlob>) -> Self::Out;
    /// A list (from a cons spine or a range); `whole` is the source value, for its
    /// source position.
    fn list(&mut self, src: &Heap, whole: Value, items: Vec<Self::Out>) -> Self::Out;
    /// An improper list: its items, then its tail as the last element.
    fn dotted(&mut self, items_and_tail: Vec<Self::Out>) -> Self::Out;
    fn vector(&mut self, items: Vec<Self::Out>) -> Self::Out;
    /// A vector of [`PACKED_FLOATS_MIN`] or more elements, every one a float: copied whole,
    /// charged one node an element as the walk would have been.
    fn floats(&mut self, items: &[Value]) -> Result<Self::Out, Self::Decline>;
    fn map(&mut self, entries: Vec<(Self::Out, Self::Out)>) -> Self::Out;
    fn set(&mut self, elements: Vec<Self::Out>) -> Self::Out;
    fn failure(&mut self, src: &Heap, id: MapId, depth: u32) -> Result<Self::Out, Self::Decline>;
    /// A record (ADR-542): its identity `rid` and its field map.
    fn record(
        &mut self,
        src: &Heap,
        rid: Symbol,
        fields: MapId,
        depth: u32,
    ) -> Result<Self::Out, Self::Decline>;
    fn closure(
        &mut self,
        src: &Heap,
        v: Value,
        id: ClosureId,
        depth: u32,
    ) -> Result<Self::Out, Self::Decline>;
    fn native(&mut self, src: &Heap, id: NativeId) -> Result<Self::Out, Self::Decline>;
}

/// Deep-copy `v` out of `src` into `target`'s form.
fn copy_value<T: CopyTarget>(
    target: &mut T,
    src: &Heap,
    v: Value,
    depth: u32,
) -> Result<T::Out, T::Decline> {
    // Every 32 levels, make sure the next 32 fit (see [`grow`]); the modulus keeps the
    // remaining-stack read off the per-node path.
    if depth % 32 == 31 {
        grow(|| copy_value_inner(target, src, v, depth))
    } else {
        copy_value_inner(target, src, v, depth)
    }
}

fn copy_value_inner<T: CopyTarget>(
    target: &mut T,
    src: &Heap,
    v: Value,
    depth: u32,
) -> Result<T::Out, T::Decline> {
    if depth >= MAX_MESSAGE_DEPTH {
        return Err(target.refuse(|| {
            LispError::runtime(format!(
                "value nested deeper than {MAX_MESSAGE_DEPTH} levels (cannot serialise)",
            ))
            .with_code(crate::error::error_codes::MESSAGE_TOO_DEEP)
            .with_hint(
                "messages cross processes by deep copy — flatten or chunk the data \
                 (e.g. send a list of items rather than one nested tree)",
            )
        }));
    }
    // Charged *before* the copy so an over-budget walk stops adding work rather than
    // finishing the node it is on.
    target.charge()?;
    Ok(match v {
        // Atoms carry no heap identity — they are the same value in any heap.
        Value::Nil => target.leaf(|_| v, || Message::Nil),
        Value::Bool(b) => target.leaf(|_| v, || Message::Bool(b)),
        Value::Int(n) => target.leaf(|_| v, || Message::Int(n)),
        Value::Float(f) => target.leaf(|_| v, || Message::Float(f)),
        Value::Sym(s) => target.leaf(|_| v, || Message::Sym(s)),
        Value::Keyword(s) => target.leaf(|_| v, || Message::Keyword(s)),
        Value::Ref(n) => target.leaf(|_| v, || Message::Ref(n)),
        Value::Pid { node, id } => target.leaf(|_| v, || Message::Pid { node, id }),
        // Numbers ship as their canonical string (`num/den` for a ratio).
        Value::BigInt(id) => target.leaf(
            |dst| dst.int_from_bigint(src.bigint(id).clone()),
            || Message::BigInt(src.bigint(id).to_string()),
        ),
        Value::Decimal(id) => target.leaf(
            |dst| dst.alloc_decimal(src.decimal(id).clone()),
            || Message::Decimal(src.decimal(id).to_string()),
        ),
        Value::Ratio(id) => target.leaf(
            |dst| dst.alloc_ratio(src.ratio(id).clone()),
            || Message::Ratio(src.ratio(id).to_string()),
        ),
        // Raw bytes ship their Arc<SharedBlob> by reference (no byte copy). Byte-clean.
        Value::Bytes(id) => target.leaf(
            |dst| dst.alloc_bytes(Arc::clone(src.bytes(id))),
            || Message::Bytes(Arc::clone(src.bytes(id))),
        ),
        // A LOCAL Shared string crosses by its `Arc`; PRELUDE/RUNTIME and LOCAL Inline
        // strings are copied. Neither needs charging beyond its one node: a string big
        // enough to be worth charging for is shared (see the `SHARED_BLOB_THRESHOLD`
        // assertion by `L1_COPY_BUDGET`), and an inline one is bounded by that threshold.
        Value::Str(id) => match src.local_shared_blob(id) {
            Some(blob) => target.shared_string(blob),
            None => target.leaf(
                |dst| dst.alloc_string(src.string(id)),
                || Message::Str(src.string(id).to_string()),
            ),
        },
        Value::Pair(_) => {
            // Walk the spine charging per cons cell, so the L1 copy declines a huge list
            // before paying its whole O(n) spine under the mailbox lock — and copy each
            // head as its cell is visited, so the walk builds one `Vec` rather than the
            // heads and then their copies. The budget is charged the same nodes either
            // way (one per cell, then the head's own), so it bounds the same work.
            // A dotted list's tail rides as one more item (`dotted` knows it is the tail).
            let mut out = Vec::new();
            let mut cursor = v;
            let dotted = loop {
                match cursor.unpack() {
                    crate::core::value::ValueRef::Nil => break false,
                    crate::core::value::ValueRef::Pair(pair) => {
                        target.charge()?;
                        let (head, tail) = src.pair(pair);
                        out.push(copy_value(target, src, head, depth + 1)?);
                        cursor = tail;
                    }
                    _ => {
                        out.push(copy_value(target, src, cursor, depth + 1)?);
                        break true;
                    }
                }
            };
            if dotted {
                target.dotted(out)
            } else {
                target.list(src, v, out)
            }
        }
        Value::Vector(id) => {
            // Read straight off the slab: `src` is borrowed shared and the recursion takes
            // it shared too, so the items need no copy of their own first.
            let items = src.vector(id);
            target.reserve(items.len() as i64)?;
            // A long vector of nothing but floats is copied whole (`Message::FloatVector`).
            if items.len() >= PACKED_FLOATS_MIN
                && items.iter().all(|item| matches!(item, Value::Float(_)))
            {
                return target.floats(items);
            }
            let mut out = Vec::with_capacity(items.len());
            // A number (or nil, or a bool) is copied right here rather than through a call
            // to this function: a vector of floats is the common big message (a mesh, a
            // joint palette, samples), and the recursive call per element — a frame the
            // size of this whole match — was most of what each element cost. Charged and
            // depth-limited exactly as the call would be.
            let atoms_inline = depth + 1 < MAX_MESSAGE_DEPTH;
            for &item in items.iter() {
                out.push(match item {
                    Value::Nil | Value::Bool(_) | Value::Int(_) | Value::Float(_)
                        if atoms_inline =>
                    {
                        target.charge()?;
                        copy_number_atom(target, item)
                    }
                    _ => copy_value(target, src, item, depth + 1)?,
                });
            }
            target.vector(out)
        }
        // A range crosses as the list it stands in for (its elements are plain ints;
        // rare across a message boundary, so realising it is fine). An un-realisable one
        // (`range_to_vec`'s element cap) is refused.
        Value::Range(id) => {
            target.reserve(src.range_len(id))?;
            let items = src
                .range_to_vec(id)
                .map_err(|error| target.refuse(|| error))?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(copy_value(target, src, item, depth + 1)?);
            }
            target.list(src, v, out)
        }
        // A lazy seq-view can't be realised here (the walk has only `&Heap`, no evaluator
        // to run its transducer). `send` is a Rust builtin with no pre-realize step, so a
        // raw view reaches here directly: refuse it clearly rather than risk silent
        // corruption — never a panic.
        Value::SeqView(_) => {
            return Err(target.refuse(|| {
                LispError::type_err(
                    "cannot send a lazy seq-view in a message; realise it first \
                     (e.g. with `seq`, `vec`, or `into`)",
                )
            }));
        }
        Value::Map(id) => {
            // Two nodes per entry (key and value); `map_size` is O(1).
            target.reserve((src.map_size(id) as i64).saturating_mul(2))?;
            let entries = copy_entries(target, src, id, depth)?;
            target.map(entries)
        }
        Value::Failure(id) => target.failure(src, id, depth)?,
        Value::Record { id: rid, fields } => target.record(src, rid, fields, depth)?,
        Value::Set(id) => {
            target.reserve(src.map_size(id) as i64)?;
            // Off the trie, as a map's entries are (`copy_entries`): the values are all
            // `true` and dropped.
            let mut out = Vec::with_capacity(src.map_size(id));
            src.try_fold_entries(id, &mut |element, _| {
                out.push(copy_value(target, src, element, depth + 1)?);
                Ok(())
            })?;
            target.set(out)
        }
        Value::Fn(id) => target.closure(src, v, id, depth)?,
        Value::Macro(_) => {
            return Err(target.refuse(|| LispError::type_err("cannot send a macro in a message")));
        }
        Value::Native(id) => target.native(src, id)?,
        Value::Rope(_) => {
            // A rope is process-local: it lives in exactly one process's heap
            // (the buffer-as-process model, ADR-045). Move its *content* across
            // as a string instead — the receiver rebuilds a rope if it needs one.
            return Err(target.refuse(|| {
                LispError::type_err(
                    "cannot send a rope in a message; send (rope->string r) and \
                     rebuild with (string->rope s) on the other side",
                )
            }));
        }
        // A socket is a global-registry id (not a per-heap handle like a rope),
        // so it is valid across every green process *in this runtime* — it may
        // cross in a message or be captured by a `spawn`ed closure (the
        // per-connection-handler pattern). It is NOT node-portable: the cross-node
        // wire codec rejects it (the id means nothing in another runtime).
        Value::Socket(id) => target.leaf(|_| v, || Message::Socket(id)),
        // A subprocess is a global-registry id like a socket (the owning process
        // drives it and receives its output as messages); the reader thread emits
        // `[:proc handle …]`, so the handle must round-trip through a message. Valid
        // across this runtime's processes; not node-portable.
        Value::Subprocess(id) => target.leaf(|_| v, || Message::Subprocess(id)),
        // A table is a global-registry id like a socket: the handle rides the message
        // so many processes share one store. Valid across this runtime; not
        // node-portable (the wire codec rejects it).
        // Another process may hold it from here, so its registry slot is never recycled.
        Value::Table(id) => {
            crate::core::table::note_shared(id, false);
            target.leaf(|_| v, || Message::Table(id))
        }
    })
}

/// Copy a `nil`, bool, int or float — an atom with no heap identity — as `copy_value_inner`
/// does, for a container walk that copies its atoms in line (the vector arm).
#[inline]
fn copy_number_atom<T: CopyTarget>(target: &mut T, atom: Value) -> T::Out {
    match atom {
        Value::Bool(flag) => target.leaf(|_| atom, || Message::Bool(flag)),
        Value::Int(number) => target.leaf(|_| atom, || Message::Int(number)),
        Value::Float(number) => target.leaf(|_| atom, || Message::Float(number)),
        Value::Nil => target.leaf(|_| atom, || Message::Nil),
        _ => unreachable!("copy_number_atom takes nil, a bool, an int or a float"),
    }
}

/// A map's (or a failure's) entries, each key and value copied. Walked straight off the
/// source trie ([`Heap::try_fold_entries`]), so the only `Vec` is the copies' own.
fn copy_entries<T: CopyTarget>(
    target: &mut T,
    src: &Heap,
    id: MapId,
    depth: u32,
) -> Result<Vec<(T::Out, T::Out)>, T::Decline> {
    let mut out = Vec::with_capacity(src.map_size(id));
    src.try_fold_entries(id, &mut |key, value| {
        out.push((
            copy_value(target, src, key, depth + 1)?,
            copy_value(target, src, value, depth + 1)?,
        ));
        Ok(())
    })?;
    Ok(out)
}

/// Serialise into a heap-independent [`Message`]. `visited` carries the closures currently
/// being serialised, so a self- or mutually-recursive *local* closure is rejected cleanly
/// instead of looping; `dest_runtime` is the runtime the message is bound for, if known
/// (see [`to_message_to_runtime`]).
struct IntoMessage {
    visited: Vec<ClosureId>,
    dest_runtime: Option<u64>,
    /// Carry a closure whose code already lives in a shared region by its ARMS
    /// ([`ClosureMsg::shared_arms`]), pinned ([`ClosureMsg::shared_pins`]), instead of as
    /// code-as-data. Set only for a copy that stays inside this runtime: `spawn`'s
    /// [`copy_closure_into`] and a same-runtime send ([`to_message_to_runtime`]). The wire,
    /// the startup image and every other copy leave it off.
    share_code: bool,
    /// Nodes this copy may still visit, or `None` for no limit (every message). Set only by
    /// [`copy_closure_into`], which shares a captured value past it instead of copying it
    /// (ADR-908); `over_budget` says that is why the copy stopped.
    budget: Option<i64>,
    over_budget: bool,
}

impl IntoMessage {
    fn new(dest_runtime: Option<u64>) -> Self {
        IntoMessage {
            visited: Vec::new(),
            dest_runtime,
            share_code: false,
            budget: None,
            over_budget: false,
        }
    }

    /// The decline for a copy past its budget.
    fn past_budget(&mut self) -> LispError {
        self.over_budget = true;
        LispError::runtime("a captured value too large to copy: shared instead")
    }
}

impl CopyTarget for IntoMessage {
    type Out = Message;
    type Decline = LispError;

    /// A message has no budget; a spawn's captured value does (ADR-908).
    #[inline]
    fn charge(&mut self) -> Result<(), LispError> {
        match &mut self.budget {
            None => Ok(()),
            Some(left) => {
                *left -= 1;
                if *left < 0 {
                    Err(self.past_budget())
                } else {
                    Ok(())
                }
            }
        }
    }
    #[inline]
    fn reserve(&mut self, nodes: i64) -> Result<(), LispError> {
        match self.budget {
            Some(left) if nodes > left => Err(self.past_budget()),
            _ => Ok(()),
        }
    }
    #[inline]
    fn refuse(&mut self, error: impl FnOnce() -> LispError) -> LispError {
        error()
    }
    #[inline]
    fn leaf(
        &mut self,
        _into_heap: impl FnOnce(&mut Heap) -> Value,
        into_message: impl FnOnce() -> Message,
    ) -> Message {
        into_message()
    }
    /// The receiver installs the same handle into its own slab via
    /// `alloc_string_from_shared`.
    #[inline]
    fn shared_string(&mut self, blob: Arc<SharedBlob>) -> Message {
        Message::StrShared(blob)
    }
    #[inline]
    fn list(&mut self, src: &Heap, whole: Value, items: Vec<Message>) -> Message {
        Message::List(items, src.form_pos_only(whole))
    }
    #[inline]
    fn dotted(&mut self, items_and_tail: Vec<Message>) -> Message {
        Message::Dotted(items_and_tail)
    }
    #[inline]
    fn vector(&mut self, items: Vec<Message>) -> Message {
        Message::Vector(items)
    }
    fn floats(&mut self, items: &[Value]) -> Result<Message, LispError> {
        if let Some(left) = &mut self.budget {
            *left -= items.len() as i64;
            if *left < 0 {
                return Err(self.past_budget());
            }
        }
        let numbers = items
            .iter()
            .map(|item| match item {
                Value::Float(number) => *number,
                _ => unreachable!("`floats` is handed only a vector of floats"),
            })
            .collect();
        Ok(Message::FloatVector(numbers))
    }
    #[inline]
    fn map(&mut self, entries: Vec<(Message, Message)>) -> Message {
        Message::Map(entries)
    }
    #[inline]
    fn set(&mut self, elements: Vec<Message>) -> Message {
        Message::Set(elements)
    }
    /// A failure crosses as its fields — the map path verbatim, re-wrapped so the
    /// receiver gets a failure rather than a plain map.
    #[inline]
    fn failure(&mut self, src: &Heap, id: MapId, depth: u32) -> Result<Message, LispError> {
        Ok(Message::Failure(copy_entries(self, src, id, depth)?))
    }
    /// A record crosses as its identity and its fields — the map path for the fields.
    #[inline]
    fn record(
        &mut self,
        src: &Heap,
        rid: Symbol,
        fields: MapId,
        depth: u32,
    ) -> Result<Message, LispError> {
        Ok(Message::Record(
            rid,
            copy_entries(self, src, fields, depth)?,
        ))
    }
    /// Share by handle when the destination is THIS runtime and the closure already lives
    /// in the shared region — the serialised twin of [`IntoHeap`]'s, and the guards mirror
    /// it exactly. RUNTIME only: never promote to make something shareable, which grows
    /// the append-only region per send. Same runtime only: the process registry is global,
    /// so a second `Interp`'s handles must not cross. Plus the shared `BROOD_NO_SHARE_FN`
    /// off-switch. `pin_gen_of` holds the handle's generation for the message's whole life.
    /// Anything else is serialised as data ([`ClosureMsg`]).
    #[inline]
    fn closure(
        &mut self,
        src: &Heap,
        _v: Value,
        id: ClosureId,
        depth: u32,
    ) -> Result<Message, LispError> {
        if let Some(tag) = self.dest_runtime
            && share_fn_enabled()
            && id.region() == crate::core::value::RUNTIME
            && tag == src.runtime_tag()
            && let Some(pin) = src.pin_gen_of(id)
        {
            return Ok(Message::FnShared { bits: id.0, pin });
        }
        Ok(Message::Closure(Box::new(closure_to_message(
            self,
            src,
            id,
            depth + 1,
        )?)))
    }
    /// A builtin is a Rust function pointer with no portable form — and on another node
    /// the receiver has its own copy anyway. In a MESSAGE it is refused (the sender must
    /// reference it by name). But the STARTUP IMAGE carries it by the name it is bound
    /// to: the image restores bindings in the same runtime and is binary-keyed, so the
    /// name re-resolves to the same primitive on read. See `Message::Native`.
    #[inline]
    fn native(&mut self, src: &Heap, id: NativeId) -> Result<Message, LispError> {
        if IMAGE_NATIVE_BY_NAME.with(|f| f.get()) {
            Ok(Message::Native(crate::core::value::intern(
                &src.native(id).name,
            )))
        } else {
            Err(LispError::type_err(
                "cannot send a builtin in a message; reference it by name (code is shared)",
            ))
        }
    }
}

/// Serialise a closure into its wire form. The body and optional-default *forms*
/// are data (S-expressions), so they go straight through. For the environment we
/// copy only the **free variables that resolve to a local binding** — every symbol
/// the body/defaults mention, looked up in the captured frame chain *below* the
/// global scope. Free globals are skipped (they re-resolve on the receiver), which
/// is also why a builtin reached only via a global symbol never gets dragged in.
fn closure_to_message(
    target: &mut IntoMessage,
    heap: &Heap,
    id: ClosureId,
    depth: u32,
) -> Result<ClosureMsg, LispError> {
    if target.visited.contains(&id) {
        // The free-variable walk re-entered this same closure: a local closure that
        // refers to itself (or a cycle of them). Top-level recursion is fine — those
        // capture the global env (no local capture) and resolve by name.
        return Err(LispError::type_err(
            "cannot send a self-referential local closure (define it at top level instead)",
        ));
    }
    target.visited.push(id);
    // Borrow the closure — the walk only needs `&Heap`, so there's no need to clone the
    // whole `Closure` (notably its body `Vec`) on every send.
    let closure = heap.closure(id);

    // Copy only the free variables that resolve to a *local* binding. Skipped
    // entirely for a global-capturing closure (no local env) — the common case
    // (e.g. a `(spawn …)` thunk), so collecting symbols costs nothing there.
    let mut captured = Vec::new();
    if let Some(env) = closure.env {
        let mut mentioned = std::collections::HashSet::new();
        for arm in closure.arms.iter() {
            for &form in &arm.body {
                collect_symbols(heap, form, &mut mentioned);
            }
            for &(_, default) in &arm.optionals {
                collect_symbols(heap, default, &mut mentioned);
            }
        }
        for symbol in mentioned {
            if let Some(value) = local_lookup(heap, env, symbol) {
                captured.push((symbol, copy_value(target, heap, value, depth)?));
            }
        }
    }

    // Code already in a shared region crosses by handle when the copy allows it — see
    // `ClosureMsg::shared_arms` for why a rebuilt LOCAL body is the wrong answer.
    let shared_arms =
        (target.share_code && arms_are_shared(&closure.arms)).then(|| Arc::clone(&closure.arms));
    let mut shared_pins: Vec<crate::core::heap::GenPin> = Vec::new();
    if let Some(shared) = &shared_arms {
        for arm in shared.iter() {
            let forms = arm
                .body
                .iter()
                .copied()
                .chain(arm.optionals.iter().map(|&(_, d)| d));
            for form in forms {
                if let Some(pin) = heap.pin_gen_of_form(form)
                    && !shared_pins
                        .iter()
                        .any(|held| held.generation() == pin.generation())
                {
                    shared_pins.push(pin);
                }
            }
        }
    }
    // Otherwise deep-copy each arm's `&optional` defaults and body (code-as-data).
    let mut arms = Vec::with_capacity(closure.arms.len());
    for arm in closure.arms.iter().filter(|_| shared_arms.is_none()) {
        let optionals = arm
            .optionals
            .iter()
            .map(|&(symbol, default)| Ok((symbol, copy_value(target, heap, default, depth)?)))
            .collect::<Result<Vec<_>, LispError>>()?;
        let body = arm
            .body
            .iter()
            .map(|&form| copy_value(target, heap, form, depth))
            .collect::<Result<Vec<_>, LispError>>()?;
        arms.push(ClosureArmMsg {
            params: arm.params.clone(),
            optionals,
            rest: arm.rest,
            body,
        });
    }

    // Which modules the receiver must load first (KI-55). Skipped entirely for a
    // destination inside THIS runtime — its processes share our globals, so every module
    // this body references is loaded there by construction — and for the startup image,
    // which restores into the runtime it was written from. What is left is exactly the
    // case auto-require cannot reach: a closure crossing to another runtime (a node, or a
    // second `Interp` in this process), where the receiver never compiles the body and so
    // never infers its imports.
    let modules = if target.dest_runtime == Some(heap.runtime_tag())
        || IMAGE_NATIVE_BY_NAME.with(|f| f.get())
    {
        Vec::new()
    } else {
        let mut candidates = Vec::new();
        for arm in closure.arms.iter() {
            for &form in &arm.body {
                collect_qualified_syms(heap, form, &mut candidates);
            }
            for &(_, default) in &arm.optionals {
                collect_qualified_syms(heap, default, &mut candidates);
            }
        }
        if candidates.is_empty() {
            Vec::new()
        } else {
            resolve_module_needs(heap, &candidates)
        }
    };

    target.visited.pop();
    Ok(ClosureMsg {
        name: closure.name,
        arms,
        doc: closure.doc.clone(),
        captured,
        modules,
        module: closure.module,
        shared_arms,
        shared_pins,
    })
}

/// Whether every form of every arm lives in a shared region (or is an immediate), so the
/// arms are valid by handle in any process of this runtime and their body has a
/// `cache_key` there.
fn arms_are_shared(arms: &[value::ClosureArm]) -> bool {
    let shared_form = |v: Value| match v.unpack() {
        value::ValueRef::Pair(p) => p.region() != value::LOCAL,
        value::ValueRef::Nil
        | value::ValueRef::Bool(_)
        | value::ValueRef::Int(_)
        | value::ValueRef::Float(_)
        | value::ValueRef::Sym(_)
        | value::ValueRef::Keyword(_) => true,
        _ => false,
    };
    arms.iter().all(|arm| {
        arm.body.iter().all(|&f| shared_form(f))
            && arm.optionals.iter().all(|&(_, d)| shared_form(d))
    })
}

/// Copy a spawned closure into the child's heap the way `spawn` should (ADR-405): its CODE
/// stays shared — the same arms, whose forms already live in a shared region, so the child
/// compiles nothing and shares every compiled and JIT'd body (`cache_key` names the closure
/// by that AST) — and only the values it CAPTURES are copied, into a fresh env frame in
/// `child`, exactly as a message copies them.
///
/// `spawn` used to `promote` the closure into the shared RUNTIME region instead. For a
/// closure that captures locals — every `(spawn (handle request))` — that appended a new
/// closure and env per spawn to the region every process shares, which the multi-process
/// collector then had to age and reclaim: under a stream of spawns it ran periodically, and
/// a spawn landing in its window waited on its write lock (`promote_lock`) for 100–300 µs —
/// the request dispatcher's latency spikes.
///
/// `None` when the copy does not apply and `promote` should be used: a closure that
/// captures nothing (already shared — `promote` is a handle copy), code that is not shared
/// (built from forms read into a LOCAL heap), or a captured value the message copy refuses
/// (a self-referential local closure).
pub(crate) fn copy_closure_into(heap: &Heap, f: Value, child: &mut Heap) -> Option<Value> {
    let Value::Fn(id) = f else {
        return None;
    };
    let cl = heap.closure(id);
    let env = cl.env?;
    if env == EnvId::GLOBAL || env.region() != value::LOCAL {
        return None;
    }
    if !arms_are_shared(&cl.arms) {
        return None;
    }
    let mut mentioned = std::collections::HashSet::new();
    for arm in cl.arms.iter() {
        for &form in &arm.body {
            collect_symbols(heap, form, &mut mentioned);
        }
        for &(_, d) in &arm.optionals {
            collect_symbols(heap, d, &mut mentioned);
        }
    }
    // `visited` starts at the closure being copied, so a capture that reaches back to it
    // (a self-referential local closure) is refused rather than copied around the cycle.
    let mut target = IntoMessage::new(Some(heap.runtime_tag()));
    // A closure inside a captured value (a repo's adaptor functions) keeps its shared code
    // too, exactly as this one does. Copied as LOCAL data it would run on the tree-walker
    // in the child, where every `receive` holds an OS worker: 200 clients of a 3-connection
    // pool stalled that way (KI-268).
    target.share_code = true;
    target.visited.push(id);
    // Each captured value is copied as a message copies it — unless it is LARGE: past
    // [`CAPTURE_COPY_NODES`] it is promoted into the shared RUNTIME region and the child
    // reads it in place (ADR-908). A fan-out that captures one big value (a pmap's `f`
    // over a whole state) then promotes it once, where it was copied twice into every
    // worker. A small capture — every request handler's — is copied as before, so the
    // region does not grow per spawn (ADR-405).
    let mut captured = Vec::new();
    for sym in mentioned {
        if let Some(val) = local_lookup(heap, env, sym) {
            let visiting = target.visited.len();
            target.budget = Some(CAPTURE_COPY_NODES);
            target.over_budget = false;
            match copy_value(&mut target, heap, val, 0) {
                Ok(message) => captured.push((sym, Captured::Copied(message))),
                Err(_) if target.over_budget => {
                    // The walk stopped part-way: the closures it entered were not popped.
                    target.visited.truncate(visiting);
                    captured.push((sym, Captured::Shared(heap.promote_capture(val))));
                }
                Err(_) => return None,
            }
        }
    }
    // Built in the child, which no one runs yet: nothing here can collect, so the frame and
    // the values need no rooting until the child's driver roots its body's env.
    // Parented on the global env BY NAME: `spawn` installs the child's global after this,
    // and a parent read from `child.global()` here was an unset id — the frame itself, a
    // self-parented env every free lookup walked forever.
    let frame = child.new_env(Some(EnvId::GLOBAL));
    for (sym, capture) in &captured {
        let v = match capture {
            Captured::Copied(msg) => from_message(child, msg),
            Captured::Shared(shared) => *shared,
        };
        child.env_define(frame, *sym, v);
    }
    let copy = Closure {
        name: cl.name,
        arms: cl.arms.clone(),
        doc: cl.doc.clone(),
        env: Some(frame),
        module: cl.module,
        identity: cl.identity,
    };
    Some(Value::Fn(child.alloc_closure_pre(copy)))
}

/// How a spawned closure's captured value reaches the child: copied, or shared.
enum Captured {
    Copied(Message),
    /// A RUNTIME handle the child reads in place (ADR-908).
    Shared(Value),
}

/// The most nodes [`copy_closure_into`] copies of one captured value; a larger one is
/// shared instead (ADR-908). A request handler's captures are a few dozen nodes; the
/// value a fan-out captures — a model, a hair state — is thousands.
const CAPTURE_COPY_NODES: i64 = 1024;

/// Collect every symbol that appears anywhere in `form` (operator or operand
/// position, at any depth) into `out`. Deliberately over-approximate: it doesn't
/// track nested binders, because the [`local_lookup`] filter in `closure_to_message`
/// keeps only names that actually resolve to a captured local — a param or a
/// not-yet-bound inner name simply isn't there, so it's harmless to list it.
fn collect_symbols(heap: &Heap, form: Value, out: &mut std::collections::HashSet<Symbol>) {
    match form {
        Value::Sym(s) => {
            out.insert(s);
        }
        Value::Pair(_) => {
            // Walk the spine *iteratively* so a long list can't overflow the stack
            // (recursion depth stays bounded by nesting, not length), with no
            // `list_to_vec` allocation per node. The trailing `collect_symbols` on the
            // final non-pair tail also covers an improper `(a . b)` (and `Nil` no-ops).
            let mut cur = form;
            while let Value::Pair(id) = cur {
                let (car, cdr) = heap.pair(id);
                collect_symbols(heap, car, out);
                cur = cdr;
            }
            collect_symbols(heap, cur, out);
        }
        Value::Vector(id) => {
            for item in heap.vector(id).to_vec() {
                collect_symbols(heap, item, out);
            }
        }
        Value::Map(id) | Value::Failure(id) | Value::Record { fields: id, .. } => {
            for (k, v) in heap.map_entries(id) {
                collect_symbols(heap, k, out);
                collect_symbols(heap, v, out);
            }
        }
        _ => {}
    }
}

/// Is `name` a module name we are willing to hand to the loader? (KI-55.)
///
/// The list rides in from another node, and `require-one` resolves a module name to a
/// **file path**. Cross-node closure shipping is authenticated (a cookie holder already
/// has remote eval by design), so triggering a load is inside the threat model — but a
/// name that can climb out of the module roots is not, so this admits only what a real
/// module name looks like: slash-separated segments of `[A-Za-z0-9_.+*<>=!?-]`, no empty
/// segment, no `.`/`..` segment, no leading/trailing slash, and a length cap.
fn safe_module_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 200 {
        return false;
    }
    name.split('/').all(|seg| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.+*<>=!?-".contains(&b))
    })
}

/// Collect every **qualified symbol** that appears in the closure-body form `form` as
/// code, into `out` (KI-55) — the candidates [`resolve_module_needs`] then turns into the
/// module list the receiver must load.
///
/// Two things this walk deliberately does *not* do, and one it does:
///   - a `(quote …)` / `(quasiquote …)` subtree is data, not code, so it is skipped —
///     `'json/x` must not drag `json` onto the receiver;
///   - it resolves nothing: the only work per symbol is a name lookup, a `/` scan and a
///     dedup against a handful of candidates, so the pass stays proportional to the
///     deep-copy this rides alongside;
///   - it dedups by symbol, so a body naming `math/sqrt` five times resolves it once.
///
/// The spine walk is iterative so a long body list can't overflow the stack.
fn collect_qualified_syms(heap: &Heap, form: Value, out: &mut Vec<Symbol>) {
    match form {
        Value::Sym(s) => {
            if value::symbol_name_ref(s).contains('/') && !out.contains(&s) {
                out.push(s);
            }
        }
        Value::Pair(_) => {
            // `(quote x)` / `(quasiquote x)` is data — skip the whole subtree.
            if let Value::Pair(id) = form
                && let Value::Sym(h) = heap.pair(id).0
                && (crate::symbol_is!(h, crate::core::keywords::QUOTE)
                    || crate::symbol_is!(h, crate::core::keywords::QUASIQUOTE))
            {
                return;
            }
            let mut cur = form;
            while let Value::Pair(id) = cur {
                let (car, cdr) = heap.pair(id);
                collect_qualified_syms(heap, car, out);
                cur = cdr;
            }
            collect_qualified_syms(heap, cur, out);
        }
        Value::Vector(id) => {
            for item in heap.vector(id).to_vec() {
                collect_qualified_syms(heap, item, out);
            }
        }
        Value::Map(id) | Value::Failure(id) | Value::Record { fields: id, .. } => {
            for (k, v) in heap.map_entries(id) {
                collect_qualified_syms(heap, k, out);
                collect_qualified_syms(heap, v, out);
            }
        }
        Value::Set(id) => {
            for e in heap.set_elems(id) {
                collect_qualified_syms(heap, e, out);
            }
        }
        _ => {}
    }
}

/// Turn the qualified symbols a closure body mentions into the modules the receiver has to
/// load (KI-55), deduped by module — normally zero or one entry.
///
/// A candidate is kept only when it is **bound as a global here**, which is what tells a
/// genuine reference (auto-require loaded its module when this body was compiled) from a
/// qualified-looking symbol that merely sits in the body. That filter is also what makes an
/// unresolvable module on the receiver a real error rather than a false alarm: we only ever
/// name modules we ourselves have. This is the resolving half, run once per *distinct*
/// symbol — `module_to_require` interns and consults the import table, so it must not sit
/// inside the walk.
fn resolve_module_needs(heap: &Heap, candidates: &[Symbol]) -> Vec<ModuleNeed> {
    let mut out: Vec<ModuleNeed> = Vec::new();
    for &s in candidates {
        if heap.env_get(EnvId::GLOBAL, s).is_none() {
            continue; // not a resolved reference here — nothing to ask the receiver for
        }
        let Some(module) = crate::eval::derive::module_to_require(heap, s) else {
            continue; // alias prefix, root-escape, or the bare `/` operator
        };
        if !safe_module_name(value::symbol_name_ref(module)) {
            continue;
        }
        if out.iter().any(|n| n.module == module) {
            continue;
        }
        out.push(ModuleNeed { module, probe: s });
    }
    out
}

/// Look `sym` up in the local frame chain rooted at `env`, stopping *before* the
/// global scope — so only a genuinely captured lexical binding is returned, never
/// a global. `None` means it's a global (resolved on the receiver) or unbound.
fn local_lookup(heap: &Heap, env: EnvId, sym: Symbol) -> Option<Value> {
    let mut cur = Some(env);
    while let Some(e) = cur {
        if e == EnvId::GLOBAL {
            break;
        }
        let (parent, vars) = heap.env_frame_ref(e);
        // Scan from the end so a later binding shadows an earlier one (as `env_get`).
        if let Some(&(_, v)) = vars.iter().rev().find(|&&(s, _)| s == sym) {
            return Some(v);
        }
        cur = parent;
    }
    None
}

/// Whether rebuilding `m` into a heap is small enough to do **with the mailbox mutex
/// held** — the receive-side counterpart of [`l1_copy_budget`]'s question on the send side
/// (KI-56, ADR-245).
///
/// A selective-receive scan that has skipped the head cannot pop its candidate (it may not
/// match, and has to stay queued), so it rebuilds *in place*, under the lock, once per
/// candidate. That is the same unbounded hold the send side had. The scan asks this first
/// and, for anything too big, pops the candidate and rebuilds with the mutex released —
/// which is exactly what the optimistic branch beside it already does.
///
/// The probe is a bounded, **allocation-free** walk of the wire tree that stops the moment
/// the count clears `budget`, so it is O(min(n, budget)) and cannot itself become the
/// stall it exists to prevent.
pub(crate) fn message_fits(m: &Message, budget: i64) -> bool {
    fn walk(m: &Message, left: &mut i64) {
        match m {
            Message::List(..)
            | Message::Dotted(..)
            | Message::Vector(..)
            | Message::Map(..)
            | Message::Failure(..)
            | Message::Record(..)
            | Message::Set(..) => grow(|| walk_inner(m, left)),
            _ => walk_inner(m, left),
        }
    }
    fn walk_inner(m: &Message, left: &mut i64) {
        if *left < 0 {
            return;
        }
        *left -= 1;
        match m {
            Message::List(items, _)
            | Message::Dotted(items)
            | Message::Vector(items)
            | Message::Set(items) => {
                for it in items {
                    walk(it, left);
                    if *left < 0 {
                        return;
                    }
                }
            }
            Message::Map(entries) | Message::Failure(entries) | Message::Record(_, entries) => {
                for (k, v) in entries {
                    walk(k, left);
                    walk(v, left);
                    if *left < 0 {
                        return;
                    }
                }
            }
            // Unlike the send side, a `Str` here IS worth charging for. `to_message` routes
            // anything at or above `SHARED_BLOB_THRESHOLD` to `StrShared` (an `Arc` bump on
            // rebuild, free) — but a `Message` does not only come from `to_message`: one
            // decoded from a remote node's wire frame carries whatever that encoder chose,
            // so an inline `Str` of any length can arrive here and `alloc_string` memcpys it.
            Message::Str(s) => *left -= (s.len() / 1024) as i64,
            // Rebuilt as a vector of that many floats: a node each, as a `Vector` of them.
            Message::FloatVector(numbers) => *left -= numbers.len() as i64,
            // Rebuilding a shipped closure reconstructs *code* — arms, captured env, and
            // (ADR-245's sibling, KI-55) the woven module guards. Never under the lock.
            Message::Closure(_) => *left = -1,
            // Everything else is one node: an atom, or an `Arc` handed over without a copy.
            _ => {}
        }
    }
    let mut left = budget;
    walk(m, &mut left);
    left >= 0
}

/// Rebuild a message into `heap`.
pub fn from_message(heap: &mut Heap, m: &Message) -> Value {
    crate::perf_time!(ns_msg_in, { from_message_timed(heap, m) })
}

fn from_message_timed(heap: &mut Heap, m: &Message) -> Value {
    if m.nests() {
        grow(|| from_message_inner(heap, m, 0))
    } else {
        from_message_inner(heap, m, 0)
    }
}

/// Rebuild a container's element, `depth` levels below the message's root. The root
/// made sure of room ([`grow`]); below it the stack is re-checked every 32 levels — the
/// rule [`copy_value`] uses on the way in — rather than at every nested container, which
/// read the remaining stack (and, with `perf-stats`, the clock, timing each element
/// inside its parent's own `ns_msg_in`) once per container. A closure always checks: its
/// rebuild runs a whole decoder of its own, not one more level of this walk.
fn from_message_nested(heap: &mut Heap, m: &Message, depth: u32) -> Value {
    if depth % 32 == 31 || matches!(m, Message::Closure(_)) {
        grow(|| from_message_inner(heap, m, depth))
    } else {
        from_message_inner(heap, m, depth)
    }
}

fn from_message_inner(heap: &mut Heap, m: &Message, depth: u32) -> Value {
    match m {
        // A closure handed over by handle (same runtime, already-shared region). No rebuild,
        // no allocation — the point of the whole exercise.
        //
        // `rearm_drain_ack` is the other half of the lifetime argument. Until now this heap
        // may have acked a RUNTIME drain "clean", and `report_gen_liveness` caches that for
        // the whole epoch because "an old-gen handle can never arrive by message (messages
        // deep-copy)". It just did. Forgetting the ack makes this process re-walk on its next
        // safepoint, where Phase 2 finds the handle in its local heap and pins the generation
        // the ordinary way. The message's `GenPin` covers the window before that walk.
        Message::FnShared { bits, .. } => {
            heap.rearm_drain_ack();
            Value::Fn(crate::core::value::ClosureId(*bits))
        }
        Message::Nil => Value::nil(),
        Message::Bool(b) => Value::boolean(*b),
        Message::Int(n) => Value::int(*n),
        Message::BigInt(s) => match s.parse::<num_bigint::BigInt>() {
            // Normalize through `int_from_bigint` so a value that (against the
            // sender's invariant) fits i64 still demotes to `Int`.
            Ok(n) => heap.int_from_bigint(n),
            // A malformed decimal string can only come from a corrupt/forged
            // wire frame; fall back to 0 rather than panic the receiver.
            Err(_) => Value::int(0),
        },
        Message::Decimal(s) => match s.parse::<bigdecimal::BigDecimal>() {
            Ok(n) => heap.alloc_decimal(n),
            // A malformed decimal string can only come from a corrupt/forged
            // wire frame; fall back to 0 rather than panic the receiver.
            Err(_) => Value::int(0),
        },
        Message::Ratio(s) => match s.parse::<num_rational::BigRational>() {
            Ok(n) => heap.alloc_ratio(n),
            Err(_) => Value::int(0),
        },
        Message::Float(f) => Value::float(*f),
        Message::Sym(s) => Value::symbol(*s),
        Message::Keyword(s) => Value::keyword(*s),
        Message::Native(s) => {
            // Re-resolve the builtin by the name it was imaged under. The image is binary-keyed
            // (system/build-id in its fingerprint), so the same primitive is registered under this name
            // on read. Defensive fallback to nil if a stale image ever slipped through — a
            // missing binding, never a wrong one. Only the image produces this variant.
            match heap.env_get(heap.global(), *s) {
                Some(v @ Value::Native(_)) => v,
                _ => Value::nil(),
            }
        }
        Message::Str(s) => heap.alloc_string(s),
        Message::StrShared(blob) => heap.alloc_string_from_shared(Arc::clone(blob)),
        Message::Bytes(blob) => heap.alloc_bytes(Arc::clone(blob)),
        Message::List(items, pos) => {
            let mut vals = Vec::with_capacity(items.len());
            for item in items {
                vals.push(from_message_nested(heap, item, depth + 1));
            }
            let v = heap.list(vals);
            // Re-stamp the original source position on the rebuilt pair, so
            // a diagnostic from inside a sent / remote-spawned closure still
            // points at the sender's source line. `set_form_pos` no-ops on
            // non-LOCAL handles, but `heap.list` always produces LOCAL.
            if let Some(p) = pos {
                heap.set_form_pos(v, *p);
            }
            v
        }
        Message::Dotted(items) => {
            let mut vals = Vec::with_capacity(items.len());
            for item in items {
                vals.push(from_message_nested(heap, item, depth + 1));
            }
            // Never empty off this runtime's encoder, and the wire decoder refuses fewer
            // than two; an empty one still rebuilds as `nil` rather than panic.
            let tail = vals.pop().unwrap_or(Value::nil());
            heap.list_with_tail(vals, tail)
        }
        Message::Vector(items) => {
            // Numbers are rebuilt in line, as the sending side copies them (`copy_number_atom`):
            // no call per element of a vector of floats.
            let mut vals = Vec::with_capacity(items.len());
            for item in items {
                vals.push(match item {
                    Message::Float(number) => Value::float(*number),
                    Message::Int(number) => Value::int(*number),
                    Message::Bool(flag) => Value::boolean(*flag),
                    Message::Nil => Value::nil(),
                    _ => from_message_nested(heap, item, depth + 1),
                });
            }
            heap.alloc_vector(vals)
        }
        Message::FloatVector(numbers) => {
            let vals: Vec<Value> = numbers.iter().map(|number| Value::float(*number)).collect();
            heap.alloc_vector(vals)
        }
        Message::Failure(entries) => {
            let mut pairs = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                pairs.push((
                    from_message_nested(heap, k, depth + 1),
                    from_message_nested(heap, v, depth + 1),
                ));
            }
            match heap.map_from_pairs(pairs) {
                Value::Map(id) => Value::failure(id),
                other => other,
            }
        }
        Message::Record(rid, entries) => {
            let mut pairs = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                pairs.push((
                    from_message_nested(heap, k, depth + 1),
                    from_message_nested(heap, v, depth + 1),
                ));
            }
            match heap.map_from_pairs(pairs) {
                Value::Map(id) => Value::record(*rid, id),
                other => other,
            }
        }
        Message::Map(entries) => {
            let mut pairs = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                let k = from_message_nested(heap, k, depth + 1);
                let v = from_message_nested(heap, v, depth + 1);
                pairs.push((k, v));
            }
            heap.map_from_pairs(pairs)
        }
        Message::Set(items) => {
            let mut elems = Vec::with_capacity(items.len());
            for item in items {
                elems.push(from_message_nested(heap, item, depth + 1));
            }
            heap.set_from_elems(elems)
        }
        Message::Ref(n) => Value::ref_(*n),
        Message::Pid { node, id } => Value::pid(*node, *id),
        Message::Socket(id) => Value::socket(*id),
        Message::Subprocess(id) => Value::subprocess(*id),
        Message::Table(id) => Value::table(*id),
        Message::Closure(c) => closure_from_message(heap, c),
    }
}

/// Wrap `form` so the modules in `missing` are loaded **before it runs** (KI-55), or hand
/// `form` back untouched when there are none — the overwhelmingly common case, and one
/// that allocates nothing.
///
/// The load is woven into the closure's own body rather than run here, at rebuild time,
/// for two reasons and they are both hard:
///
///   1. **`from_message` is not a place where Brood code may run.** It rebuilds a value
///      graph whose half-built lists/vectors/maps live in unrooted Rust locals, and the
///      selective-`receive` scan calls it **while holding the mailbox lock** (the
///      peek-in-place branch of `mailbox::scan`). A module load evaluates arbitrary
///      top-level code — it can collect, and `require-one` can `sleep` waiting out another
///      process's in-flight load of the same feature, which under that lock is a deadlock.
///   2. **A call site is where the error belongs.** Woven in, a module this node cannot
///      load raises an ordinary Brood error naming the module, the reference, and the fact
///      that the closure was shipped — from the call that needed it, instead of a bare
///      `unbound symbol` at whatever line happens to touch the name first.
///
/// The emitted guard is built from **primitives and core special forms only** (`if`, `do`,
/// `quote`, `fn`, `%try`) — a rebuilt body is never macroexpanded on the receiver, so
/// `when`/`try` would survive to the compiler as unexpanded calls:
///
/// ```text
/// (do (if (bound? 'math/sqrt)
///       nil
///       (%try (fn () (require-one 'math))
///             (fn (e) (throw (str "…needs module `math`…: " (if (map? e) (get e :message) e))))))
///     <form>)
/// ```
///
/// The `bound?` test makes it idempotent and self-retiring: once the module is loaded the
/// guard is one primitive call per invocation, and a closure whose modules were already
/// present here never got a guard in the first place.
fn guard_form(heap: &mut Heap, missing: &[&ModuleNeed], form: Value) -> Value {
    if missing.is_empty() {
        return form;
    }
    let sym = |s: &str| Value::symbol(value::intern(s));
    let mut out: Vec<Value> = Vec::with_capacity(missing.len() + 2);
    out.push(sym("do"));
    for need in missing {
        let module = value::symbol_name_ref(need.module);
        let probe = value::symbol_name_ref(need.probe);
        if !safe_module_name(module) {
            // The list arrived over a socket and a module name drives a filesystem path.
            // Refuse to emit a load for it at all; the reference then fails as an ordinary
            // unbound symbol, with this line to say why.
            eprintln!(
                "[shipped-closure] refusing to load module `{module}` (referenced as \
                 `{probe}` by a closure shipped from another runtime): not a valid module name"
            );
            continue;
        }
        // (fn () (require-one 'module))
        let q = heap.list(vec![sym("quote"), Value::symbol(need.module)]);
        let load = heap.list(vec![sym("require-one"), q]);
        let load_thunk = heap.list(vec![sym("fn"), Value::nil(), load]);
        // (fn (e) (throw (str "…" (get e :message))))
        let msg = heap.alloc_string(&format!(
            "this closure was shipped from another runtime and needs module `{module}` \
             (its body references `{probe}`), which this node cannot load: "
        ));
        // `(if (map? e) (get e :message) e)` — a structured error is a map, but a plain
        // `(throw "…")` (which is what a missing module raises) binds the string itself.
        let get_msg = heap.list(vec![
            sym("get"),
            sym("e"),
            Value::keyword(value::intern("message")),
        ]);
        let is_map = heap.list(vec![sym("map?"), sym("e")]);
        let reason = heap.list(vec![sym("if"), is_map, get_msg, sym("e")]);
        let text = heap.list(vec![sym("str"), msg, reason]);
        let throw = heap.list(vec![sym("throw"), text]);
        let params = heap.list(vec![sym("e")]);
        let handler = heap.list(vec![sym("fn"), params, throw]);
        let try_load = heap.list(vec![sym("%try"), load_thunk, handler]);
        // (if (bound? 'probe) nil <try_load>)
        let q = heap.list(vec![sym("quote"), Value::symbol(need.probe)]);
        let bound = heap.list(vec![sym("bound?"), q]);
        let guard = heap.list(vec![sym("if"), bound, Value::nil(), try_load]);
        out.push(guard);
    }
    if out.len() == 1 {
        return form; // every need was refused — nothing to guard with
    }
    out.push(form);
    heap.list(out)
}

/// Rebuild a serialised closure into `heap`. Body/optional-default forms are
/// reconstructed as local data; captured frames are recreated (outermost first)
/// and chained onto this process's global scope, so the closure's free globals
/// resolve here. The result is a fresh, independent copy — a later redefinition
/// of *this* function won't reach it, but globals it *references* still do.
fn closure_from_message(heap: &mut Heap, c: &ClosureMsg) -> Value {
    // The modules this body needs that this runtime does NOT already have (KI-55). The
    // probe check is one global lookup and no allocation, so a closure arriving into a
    // runtime that already has its modules — every same-runtime send, every table read,
    // and any node that has loaded them once — costs exactly that and nothing else.
    let missing: Vec<&ModuleNeed> = c
        .modules
        .iter()
        .filter(|need| heap.env_get(EnvId::GLOBAL, need.probe).is_none())
        .collect();
    // Shared code arrives as its own arms (`ClosureMsg::shared_arms`); anything else
    // rebuilds every arm's optional-default forms and body as local data.
    let arms: Arc<[value::ClosureArm]> = match &c.shared_arms {
        Some(shared) => {
            // This heap may have acked a drain of these forms' generation clean and now
            // holds handles into it — the `FnShared` arm's KI-188 rule.
            heap.rearm_drain_ack();
            Arc::clone(shared)
        }
        None => c
            .arms
            .iter()
            .map(|arm| {
                let optionals = arm
                    .optionals
                    .iter()
                    .map(|(s, d)| {
                        let d = from_message(heap, d);
                        // A default is evaluated at frame setup, *before* the body — so a
                        // module a default needs has to be loaded ahead of it too.
                        (*s, guard_form(heap, &missing, d))
                    })
                    .collect();
                let mut body: Vec<Value> = arm.body.iter().map(|f| from_message(heap, f)).collect();
                if let Some(first) = body.first().copied() {
                    body[0] = guard_form(heap, &missing, first);
                }
                value::ClosureArm {
                    params: arm.params.clone(),
                    optionals,
                    rest: arm.rest,
                    body,
                    passthrough: None, // recomputed by `alloc_closure` on rebuild
                }
            })
            .collect(),
    };
    // Rebuild the captured free vars as one frame chained onto this process's
    // global scope, so the closure's free globals resolve here. No captures =>
    // a global-capturing closure (`env: None`).
    let env = if c.captured.is_empty() {
        None
    } else {
        let e = heap.new_env(Some(EnvId::GLOBAL));
        for (s, m) in &c.captured {
            let v = from_message(heap, m);
            heap.env_define(e, *s, v);
        }
        Some(e)
    };
    let id = heap.alloc_closure(Closure {
        name: c.name,
        arms,
        doc: c.doc.clone(),
        env,
        module: c.module,
        // A copy across heaps is a new cell — never `=` to its source — so it is a
        // creation as far as the hash is concerned.
        identity: crate::core::value::fresh_closure_identity(),
    });
    Value::func(id)
}

// ---- inbound IO chunk decoding (proc/net readers) ----

/// Decode one inbound IO chunk into the payload to deliver, carrying an incomplete
/// trailing UTF-8 sequence across reads so a multi-byte character split at a
/// read-buffer (64 KiB) boundary is not mangled.
///
/// - **Binary mode** (`binary == true`): byte-faithful. Any bytes held in `carry`
///   from a prior text-mode read are flushed *ahead of* `chunk` into one `bytes`
///   payload, so flipping to binary mid-stream never drops or reorders bytes.
/// - **Text mode** (`binary == false`): `carry ++ chunk` is split at the longest
///   valid-UTF-8 prefix. The valid prefix is delivered as a string; a genuinely
///   invalid byte in the *middle* is passed through `from_utf8_lossy` (→ U+FFFD),
///   exactly as the old per-chunk decode did; only an *incomplete trailing*
///   sequence — a valid multi-byte start whose continuation bytes haven't arrived
///   yet — is held back in `carry` for the next read. That carry is bounded to ≤3
///   bytes: a lone continuation or over-long lead byte is a hard error
///   (`error_len().is_some()`), not "incomplete", so it is emitted immediately
///   rather than accumulated (no unbounded-growth DoS from a stream of `0x80`s).
///
/// Returns `None` when a text-mode chunk contributed only continuation bytes to an
/// as-yet-incomplete character — nothing to deliver yet.
pub(crate) fn chunk_payload(carry: &mut Vec<u8>, chunk: &[u8], binary: bool) -> Option<Message> {
    if binary {
        if carry.is_empty() {
            return Some(Message::Bytes(SharedBlob::new(chunk)));
        }
        let mut v = std::mem::take(carry);
        v.extend_from_slice(chunk);
        return Some(Message::Bytes(SharedBlob::new(&v)));
    }
    let mut work = std::mem::take(carry);
    work.extend_from_slice(chunk);
    let valid = match std::str::from_utf8(&work) {
        Ok(_) => work.len(),
        // Incomplete trailing sequence → carry the tail, deliver the valid prefix.
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        // A genuine invalid sequence in the middle → deliver the whole chunk lossily
        // (as the previous per-chunk `from_utf8_lossy` did) and carry nothing.
        Err(_) => work.len(),
    };
    *carry = work.split_off(valid);
    (!work.is_empty()).then(|| Message::Str(String::from_utf8_lossy_owned(work)))
}

/// Flush any bytes still held in `carry` at end-of-stream. In text mode a leftover
/// carry is a genuinely truncated final character (the stream ended mid-sequence),
/// so it is delivered lossily (→ U+FFFD). Binary mode never carries, so this is a
/// no-op there. Returns `None` when nothing is buffered.
pub(crate) fn chunk_flush(carry: &mut Vec<u8>) -> Option<Message> {
    (!carry.is_empty()).then(|| Message::Str(String::from_utf8_lossy_owned(std::mem::take(carry))))
}

// ===== Direct cross-heap copy (L1) ===========================================
//
// The local-send fast path. `send` normally serialises the value into a
// heap-independent `Message` and the receiver rebuilds it — two full copies of the
// graph, with both intermediates becoming garbage. That shape is right for the *dist*
// wire (a peer node has its own heap and its own interner), but a local send to a
// **parked** receiver can copy straight from one heap into the other — removing one of
// the two copies, a large share of send+receive.
//
// Two invariants make this sound, both verified in the code rather than assumed:
//
//  * **Exclusive access.** Only ever called with the receiver *parked*: the L1 delivery
//    takes its `Box<Process>` out of the mailbox under the state lock, so nothing else
//    can touch that heap for the duration. A *running* receiver falls back to `Message`.
//  * **No incremental rooting needed.** Allocation never collects in this runtime
//    (collection runs at eval safepoints), so children accumulated in an ordinary Rust
//    `Vec` while building a parent cannot go stale mid-copy. `from_message` relies on
//    exactly this.
//
// The result must then be parked in `Heap::msg_roots` — a *traced* slot table — and not
// on `roots`, which is the operand stack and is truncated on every frame pop.

/// Deep-copy `v` out of `src` and into `dst`, returning the equivalent value in `dst`.
/// `None` for anything the message path refuses (a rope, a macro, a builtin, an
/// unrealised lazy seq) or that is nested past [`MAX_MESSAGE_DEPTH`], and
/// for a failure or a closure it cannot share by handle — the caller then falls back to the
/// `Message` path, which carries those or produces the proper user-facing error.
/// Bounded: `budget` (start it at [`l1_copy_budget`]) is decremented as the copy walks and
/// the whole thing declines (`None`) the moment it goes negative. The caller reads `budget`
/// afterwards to tell *why* it declined — a negative value means the size cap, anything
/// else means a value kind the copier does not handle.
///
/// **Why a cap at all** (KI-56). This copy runs with the receiver's mailbox mutex held —
/// that is not incidental, it is what makes the fast path sound: the lock is what gives us
/// the parked receiver's `Box<Process>` and therefore exclusive `&mut` on its heap. So the
/// lock hold is proportional to the message, and a *large* message stalls every unrelated
/// operation on that mailbox: an unrelated lock-acquire probe sees nothing at ~8 KB
/// payloads but millisecond p99 stalls by ~80 KB, while the wire path stays flat because
/// its heavy work happens *outside* the lock. Don't move this copy out of the lock — that
/// is unsound, since `shutdown_runtime_parked` reaps parked waiters and would
/// skip a process during the window — but to **decline the large ones** and let them take
/// the wire path that already handles them well. The `st.waiter` invariant is untouched.
pub(crate) fn copy_cross_heap(
    src: &Heap,
    dst: &mut Heap,
    v: Value,
    budget: &mut i64,
) -> Option<Value> {
    copy_value(&mut IntoHeap { dst, budget }, src, v, 0).ok()
}

/// The copy-work budget for one L1 delivery, in units: **one heap node is one unit**, and
/// a copied string charges one more per [`STR_BYTES_PER_UNIT`] of payload (a string is a
/// single node but a `memcpy`, and a byte moved is not free just because it is not a
/// pointer chase).
///
/// The default sits between the ~8 KB and ~80 KB stall boundaries described above.
/// Below it every ordinary message — a request, a reply, a keyword-tagged tuple, a
/// record — keeps the fast path; above it the send is one of the rare multi-KB-to-MB
/// payloads that would stall the lock.
///
/// `BROOD_L1_BUDGET=<units>` overrides it, and **`0` means unlimited** — the A/B lever,
/// the bisect switch, and the way to run uncapped without a rebuild.
const L1_COPY_BUDGET: i64 = 4096;

/// The budget counts **nodes**, which bounds the copy only because no single node can carry
/// an unbounded payload. Strings are the one kind that could: a string of
/// [`SHARED_BLOB_THRESHOLD`] bytes or more is an `Arc<SharedBlob>` and crosses by handle
/// (no payload copy), so only a *sub-threshold* string is ever memcpy'd, and its cost is
/// bounded by that threshold.
///
/// Raise the threshold far enough and that stops being true — a node-counting budget would
/// then let a large string copy under the lock — the stall of KI-56.
/// This fails the build instead.
const _: () = assert!(
    crate::core::blob::SHARED_BLOB_THRESHOLD <= 4096,
    "a node-counting L1 budget assumes an inline string is small; \
     raise SHARED_BLOB_THRESHOLD and the budget must charge string payload again"
);

/// The configured budget, or [`i64::MAX`] when disabled. Read once and cached.
pub(crate) fn l1_copy_budget() -> i64 {
    static B: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *B.get_or_init(|| parse_l1_budget(std::env::var("BROOD_L1_BUDGET").ok().as_deref()))
}

/// `BROOD_L1_BUDGET`'s meaning, split out so it is testable without a process-global env
/// read. Unset keeps the default; `0` means unlimited; **anything unparseable also keeps
/// the default** — a typo must not silently uncap the lock hold, which is the failure this
/// whole mechanism exists to prevent.
fn parse_l1_budget(raw: Option<&str>) -> i64 {
    match raw.map(str::trim) {
        None => L1_COPY_BUDGET,
        Some("0") => i64::MAX,
        Some(s) => match s.parse::<i64>() {
            Ok(n) if n > 0 => n,
            _ => L1_COPY_BUDGET,
        },
    }
}

/// Whether a closure crossing a **same-runtime** local send — the L1 parked-receiver copy
/// or the serialised path — is handed over as a shared RUNTIME handle (the default)
/// instead of being deep-copied into the receiver. `BROOD_NO_SHARE_FN=1` reverts both to
/// the copy — the A/B and bisect lever, and the stopgap if a shared handle is ever
/// implicated in a fault. Read once and cached.
fn share_fn_enabled() -> bool {
    static F: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    !crate::diagnostics::debug_flags::is_set(&F, "BROOD_NO_SHARE_FN")
}

/// The L1 copy's decline: the caller falls back to the `Message` path, which produces the
/// user-facing error (or, past the budget, carries the value outside the lock).
struct Declined;

/// Copy straight into a parked receiver's heap, charging `budget` (see
/// [`copy_cross_heap`]). Declines — [`Declined`] — everything the message path refuses, and
/// also a failure and any closure it cannot share by handle, which then take the `Message`
/// path so their existing semantics and error messages are unchanged.
struct IntoHeap<'copy> {
    dst: &'copy mut Heap,
    budget: &'copy mut i64,
}

impl CopyTarget for IntoHeap<'_> {
    type Out = Value;
    type Decline = Declined;

    /// One unit per node visited, leaving the budget negative when it runs out.
    #[inline]
    fn charge(&mut self) -> Result<(), Declined> {
        *self.budget -= 1;
        if *self.budget < 0 {
            return Err(Declined);
        }
        Ok(())
    }
    /// Early-out before a container is materialised: one that cannot possibly fit would
    /// otherwise pay its full O(n) cost under the lock and only then decline — the stall
    /// this budget exists to bound. Declining here leaves the budget **negative** so the
    /// caller can tell it apart from a value kind the copier does not handle; the per-node
    /// charge reaches the same state by simply running out.
    #[inline]
    fn reserve(&mut self, nodes: i64) -> Result<(), Declined> {
        if nodes > *self.budget {
            *self.budget = -1;
            return Err(Declined);
        }
        Ok(())
    }
    /// The budget is left as it is: not the size cap.
    #[inline]
    fn refuse(&mut self, _error: impl FnOnce() -> LispError) -> Declined {
        Declined
    }
    #[inline]
    fn leaf(
        &mut self,
        into_heap: impl FnOnce(&mut Heap) -> Value,
        _into_message: impl FnOnce() -> Message,
    ) -> Value {
        into_heap(self.dst)
    }
    #[inline]
    fn shared_string(&mut self, blob: Arc<SharedBlob>) -> Value {
        self.dst.alloc_string_from_shared(blob)
    }
    #[inline]
    fn list(&mut self, _src: &Heap, _whole: Value, items: Vec<Value>) -> Value {
        self.dst.list(items)
    }
    #[inline]
    fn dotted(&mut self, mut items_and_tail: Vec<Value>) -> Value {
        let tail = items_and_tail.pop().expect("a dotted list has a tail");
        self.dst.list_with_tail(items_and_tail, tail)
    }
    #[inline]
    fn vector(&mut self, items: Vec<Value>) -> Value {
        self.dst.alloc_vector(items)
    }
    /// A float has no heap identity, so the elements are copied as they stand: one slice
    /// copy, charged as the walk would have charged them.
    fn floats(&mut self, items: &[Value]) -> Result<Value, Declined> {
        *self.budget -= items.len() as i64;
        if *self.budget < 0 {
            return Err(Declined);
        }
        Ok(self.dst.alloc_vector_from_slice(items))
    }
    #[inline]
    fn map(&mut self, entries: Vec<(Value, Value)>) -> Value {
        self.dst.map_from_pairs(entries)
    }
    #[inline]
    fn set(&mut self, elements: Vec<Value>) -> Value {
        self.dst.set_from_elems(elements)
    }
    #[inline]
    fn failure(&mut self, _src: &Heap, _id: MapId, _depth: u32) -> Result<Value, Declined> {
        Err(Declined)
    }
    fn record(
        &mut self,
        _src: &Heap,
        _rid: Symbol,
        _fields: MapId,
        _depth: u32,
    ) -> Result<Value, Declined> {
        Err(Declined)
    }
    /// A closure that **already lives in the shared code region** crosses to a process
    /// of the **same runtime** by handle, not by copy. Both processes read that region
    /// through the same `Arc`, so the handle means the same thing in `dst` — this is
    /// what `spawn` relies on for its thunk, and a copy duplicated code the receiver's
    /// runtime already has (docs/runtime-frontier.md A3). In practice: a closure that
    /// captures **no locals** (`(fn () (spawn-link (worker)))`) is already RUNTIME.
    ///
    /// **It deliberately does NOT promote a local closure to make it shareable**:
    /// promotion appends to the append-only RUNTIME region, so transient sent closures
    /// would grow it in proportion to sends — a leak in any long-running receiver.
    /// A PRELUDE-region closure still copies (it would need its own guard: the prelude
    /// is a second `Arc`).
    ///
    /// Guards, all load-bearing:
    ///  - `region() == RUNTIME` — the no-new-promotion rule above.
    ///  - `shares_runtime_with` — the process REGISTRY is global, so a second `Interp`
    ///    in the same OS process has a *different* region; its handles must not cross.
    ///    Cross-**node** sends never reach here at all (they serialise via `Message`).
    ///  - `share_fn_enabled` — `BROOD_NO_SHARE_FN=1` reverts to the copy.
    ///  - anything else declines to the existing `Message` path unchanged.
    ///
    /// Lifetime: a shared handle retained in `dst`'s LOCAL data pins its RUNTIME
    /// generation, and that is *sound* — the drain's Phase 2 walks the whole local
    /// heap, so `runtime_gen_referenced` sees it and refuses to free underneath us;
    /// aging never moves handles, and compaction requires unique ownership. It costs
    /// reclamation latency for a superseded version whose only remaining reference is
    /// a receiver's retained handle — bounded by that value's lifetime.
    #[inline]
    fn closure(
        &mut self,
        src: &Heap,
        v: Value,
        id: ClosureId,
        _depth: u32,
    ) -> Result<Value, Declined> {
        if share_fn_enabled()
            && id.region() == crate::core::value::RUNTIME
            && src.shares_runtime_with(self.dst)
        {
            // The wire path's `FnShared` arm does the same: `dst` may have acked a drain
            // of this handle's generation clean, and now holds a handle into it (KI-188).
            self.dst.rearm_drain_ack();
            Ok(v)
        } else {
            Err(Declined)
        }
    }
    #[inline]
    fn native(&mut self, _src: &Heap, _id: NativeId) -> Result<Value, Declined> {
        Err(Declined)
    }
}

#[cfg(test)]
mod chunk_tests {
    use super::{Message, chunk_flush, chunk_payload};

    /// Pull the delivered string out of a text-mode payload.
    fn text(m: Option<Message>) -> Option<String> {
        m.map(|m| match &m {
            Message::Str(s) => s.clone(),
            _ => panic!("expected a Str payload"),
        })
    }

    /// Pull the delivered bytes out of a binary-mode payload.
    fn raw(m: Option<Message>) -> Vec<u8> {
        match &m {
            Some(Message::Bytes(b)) => b.as_bytes().to_vec(),
            _ => panic!("expected a Bytes payload"),
        }
    }

    #[test]
    fn ascii_passes_straight_through() {
        let mut carry = Vec::new();
        assert_eq!(
            text(chunk_payload(&mut carry, b"hello", false)).as_deref(),
            Some("hello")
        );
        assert!(carry.is_empty());
    }

    #[test]
    fn a_multibyte_char_split_across_two_reads_is_reassembled() {
        // "é" is 0xC3 0xA9; split it across the chunk boundary.
        let mut carry = Vec::new();
        // First read ends mid-character: deliver the valid prefix, carry the tail.
        assert_eq!(
            text(chunk_payload(&mut carry, b"ab\xc3", false)).as_deref(),
            Some("ab")
        );
        assert_eq!(carry, vec![0xc3]);
        // Second read completes it: no U+FFFD anywhere.
        assert_eq!(
            text(chunk_payload(&mut carry, b"\xa9cd", false)).as_deref(),
            Some("écd")
        );
        assert!(carry.is_empty());
    }

    #[test]
    fn a_4byte_emoji_dribbled_one_byte_at_a_time_survives() {
        // "🦀" (U+1F980) = F0 9F A6 80.
        let mut carry = Vec::new();
        assert_eq!(text(chunk_payload(&mut carry, b"\xf0", false)), None);
        assert_eq!(text(chunk_payload(&mut carry, b"\x9f", false)), None);
        assert_eq!(text(chunk_payload(&mut carry, b"\xa6", false)), None);
        assert_eq!(carry.len(), 3); // carry never exceeds 3 bytes
        assert_eq!(
            text(chunk_payload(&mut carry, b"\x80", false)).as_deref(),
            Some("🦀")
        );
        assert!(carry.is_empty());
    }

    #[test]
    fn a_genuinely_invalid_byte_is_lossy_now_not_carried_forever() {
        // 0xFF is never a valid UTF-8 byte: replace it immediately, don't accumulate.
        let mut carry = Vec::new();
        assert_eq!(
            text(chunk_payload(&mut carry, b"a\xffb", false)).as_deref(),
            Some("a\u{fffd}b")
        );
        assert!(carry.is_empty());
    }

    #[test]
    fn binary_mode_is_byte_faithful_and_flushes_a_text_carry() {
        let mut carry = vec![0xc3]; // a partial char left over from text mode
        // Flipping to binary flushes the carry ahead of the new bytes, verbatim.
        assert_eq!(
            raw(chunk_payload(&mut carry, &[0x28, 0xff], true)),
            vec![0xc3, 0x28, 0xff]
        );
        assert!(carry.is_empty());
    }

    #[test]
    fn flush_delivers_a_truncated_final_char_lossily() {
        let mut carry = vec![0xf0, 0x9f]; // stream ended mid-emoji
        assert_eq!(text(chunk_flush(&mut carry)).as_deref(), Some("\u{fffd}"));
        assert!(carry.is_empty());
        assert!(chunk_flush(&mut carry).is_none()); // nothing left
    }
}

#[cfg(all(test, feature = "dev-tools"))]
mod positioned_list_tests {
    use super::{Message, from_message, positioned_lists};
    use crate::core::heap::Heap;
    use crate::error::Pos;

    /// `positioned_lists` is a capacity hint for the prelude image's position table (KI-302),
    /// so a miscount is silent: the load still works, it just rehashes again. Pin it to what
    /// the rebuild actually stamps, over each shape that decides it — a positioned list, one
    /// without a position, an EMPTY positioned list (it rebuilds as nil, so nothing is
    /// stamped), and positioned lists reached through a vector and a map.
    #[test]
    fn the_count_is_what_the_rebuild_stamps() {
        let at = Some(Pos { line: 1, col: 1 });
        let leaf = || Message::List(vec![Message::Int(1)], at);
        let message = Message::List(
            vec![
                leaf(),
                Message::List(vec![Message::Int(2)], None),
                Message::List(vec![], at),
                Message::Vector(vec![leaf(), Message::Nil]),
                Message::Map(vec![(Message::Int(3), leaf())]),
            ],
            at,
        );
        let mut heap = Heap::new();
        let (before, ..) = heap.pos_table_stats();
        from_message(&mut heap, &message);
        let (after, ..) = heap.pos_table_stats();
        assert_eq!(positioned_lists(&message), 4);
        assert_eq!(after - before, positioned_lists(&message));
    }
}

#[cfg(test)]
mod ratio_decode_tests {
    use super::{Message, from_message};
    use crate::core::heap::Heap;
    use crate::core::value::Value;

    /// A ratio off the wire is the PEER's spelling — a forged or careless one may be
    /// unreduced. Decoding must land on the canonical value: `4/2` is the integer 2 (a
    /// `Value::Ratio` is never integer-valued), `-3/-6` is `1/2`, and a zero denominator
    /// does not panic the receiver.
    #[test]
    fn an_unreduced_wire_ratio_decodes_canonically() {
        let mut heap = Heap::new();
        let whole = from_message(&mut heap, &Message::Ratio("4/2".to_string()));
        assert!(
            matches!(whole, Value::Int(2)),
            "\"4/2\" must decode to the integer 2"
        );
        let half = from_message(&mut heap, &Message::Ratio("-3/-6".to_string()));
        match half {
            Value::Ratio(id) => assert_eq!(heap.ratio(id).to_string(), "1/2"),
            _ => panic!("\"-3/-6\" must decode to the ratio 1/2"),
        }
        // Malformed: the documented fallback, not a panic.
        let zero_denominator = from_message(&mut heap, &Message::Ratio("1/0".to_string()));
        assert!(matches!(zero_denominator, Value::Int(0)));
    }
}

#[cfg(test)]
mod shipped_module_tests {
    use super::safe_module_name;

    /// What a real module name looks like — the curated stdlib, an intra-package
    /// module, and the punctuation Brood allows in a name.
    #[test]
    fn real_module_names_are_accepted() {
        for name in [
            "math",
            "reflect",
            "json",
            "editor/buffer",
            "std/tool/project",
            "my-app/http-client",
            "a1_b2",
            "vec+",
            "ok?",
        ] {
            assert!(safe_module_name(name), "should accept `{name}`");
        }
    }

    /// The list rides in over a socket and a module name resolves to a FILE PATH, so
    /// anything that could climb out of the module roots — or is simply not a name —
    /// is refused before the loader ever sees it. Authenticated peers get remote eval
    /// by design; that is not a reason to hand them a path.
    #[test]
    fn path_escapes_and_junk_are_refused() {
        for name in [
            "",
            "..",
            "../etc/passwd",
            "a/../../b",
            "/etc/passwd",
            "a//b",
            "a/",
            "with space",
            "quote'd",
            "semi;colon",
            "tilde~",
            "back\\slash",
            "new\nline",
            "nul\0byte",
        ] {
            assert!(!safe_module_name(name), "should refuse `{name}`");
        }
        // And a name no sane module has, so a hostile peer can't drive a huge lookup.
        assert!(!safe_module_name(&"a".repeat(201)));
    }
}

/// The L1 copy budget (KI-56): the cap that keeps a large local send from holding the
/// receiver's mailbox mutex for the length of a deep copy.
///
/// These call [`copy_cross_heap`] with an explicit budget rather than the env-derived one,
/// so they pin the *mechanism* and stay deterministic whatever `BROOD_L1_BUDGET` says.
#[cfg(test)]
mod copy_budget_tests {
    use super::{L1_COPY_BUDGET, copy_cross_heap, parse_l1_budget};
    use crate::core::blob::SHARED_BLOB_THRESHOLD;
    use crate::core::heap::Heap;
    use crate::core::value::Value;

    /// A vector of `n` ints in a fresh heap, plus that heap.
    fn heap_with_vector(n: usize) -> (Heap, Value) {
        let mut h = Heap::new();
        let items: Vec<Value> = (0..n as i64).map(Value::Int).collect();
        let v = h.alloc_vector(items);
        (h, v)
    }

    /// The ordinary case: a small message copies, and copies *correctly*. A budget that
    /// declined everything would pass a "does it stall" test and fail this one.
    #[test]
    fn a_small_value_copies_within_budget_and_round_trips() {
        let (src, v) = heap_with_vector(8);
        let mut dst = Heap::new();
        let mut budget = L1_COPY_BUDGET;
        let copied = copy_cross_heap(&src, &mut dst, v, &mut budget).expect("should copy");
        let Value::Vector(id) = copied else {
            panic!("expected a vector, got {copied:?}")
        };
        let got: Vec<i64> = dst
            .vector(id)
            .iter()
            .map(|e| match e {
                Value::Int(i) => *i,
                other => panic!("expected an int, got {other:?}"),
            })
            .collect();
        assert_eq!(got, (0..8).collect::<Vec<i64>>());
        assert!(budget > 0, "a tiny message must not exhaust the budget");
    }

    /// The cap itself. A message past the budget declines, and the *sign of the budget*
    /// is what tells the caller it was the cap rather than an uncopyable value kind —
    /// `try_deliver_local` reads exactly this to bump the right counter.
    #[test]
    fn an_oversized_value_declines_with_a_negative_budget() {
        let (src, v) = heap_with_vector(10_000);
        let mut dst = Heap::new();
        let mut budget = 128;
        assert!(copy_cross_heap(&src, &mut dst, v, &mut budget).is_none());
        assert!(budget < 0, "the decline must be attributable to the cap");
    }

    /// Every container kind has to decline *before* materialising, and every one has to
    /// stay attributable while doing it. A vector, a list, a map and a set reach that by
    /// four different routes — an O(1) length check, a bounded spine walk, `map_size`
    /// doubled for key+value, and `map_size` — so each is pinned separately.
    #[test]
    fn every_container_kind_declines_attributably() {
        let mut src = Heap::new();
        let items: Vec<Value> = (0..5_000i64).map(Value::Int).collect();
        let vector = src.alloc_vector(items.clone());
        let list = src.list(items.clone());
        let map = src.map_from_pairs(items.iter().map(|k| (*k, *k)).collect());
        let set = src.set_from_elems(items);

        for (what, v) in [
            ("vector", vector),
            ("list", list),
            ("map", map),
            ("set", set),
        ] {
            let mut dst = Heap::new();
            let mut budget = 64;
            assert!(
                copy_cross_heap(&src, &mut dst, v, &mut budget).is_none(),
                "{what} should decline"
            );
            assert!(
                budget < 0,
                "{what}'s decline must be attributable to the cap"
            );
        }
    }

    /// The boundary, both sides of it. `n` elements inside a vector cost `n + 1` units
    /// (the vector node itself), so this also pins that the container is charged.
    #[test]
    fn the_boundary_is_exact() {
        let (src, v) = heap_with_vector(100);
        let mut dst = Heap::new();

        let mut exact = 101;
        assert!(
            copy_cross_heap(&src, &mut dst, v, &mut exact).is_some(),
            "101 units must cover a 100-element vector plus its own node"
        );

        let mut one_short = 100;
        assert!(copy_cross_heap(&src, &mut dst, v, &mut one_short).is_none());
    }

    /// Why counting nodes is enough: a big string is not copied at all. At or above
    /// `SHARED_BLOB_THRESHOLD` it is an `Arc<SharedBlob>` and crosses by handle, so a
    /// 1 MB string costs the same one unit as a short one — and the lock is held for an
    /// atomic increment, not a megabyte of `memcpy`.
    ///
    /// This is the test that fails if that coupling is ever broken (alongside the
    /// `const _` assertion, which catches the threshold moving).
    #[test]
    fn a_large_string_crosses_by_handle_and_costs_one_unit() {
        let mut src = Heap::new();
        let v = src.alloc_string(&"x".repeat(1024 * 1024));
        let mut dst = Heap::new();
        let mut budget = 1;
        assert!(
            copy_cross_heap(&src, &mut dst, v, &mut budget).is_some(),
            "a shared-blob string must not be charged for its payload"
        );
        assert_eq!(budget, 0);
    }

    /// The other side of the same coupling: a string below the threshold *is* copied,
    /// but the threshold is what bounds how much that can cost.
    #[test]
    fn an_inline_string_is_bounded_by_the_blob_threshold() {
        let mut src = Heap::new();
        let v = src.alloc_string(&"x".repeat(SHARED_BLOB_THRESHOLD - 1));
        let mut dst = Heap::new();
        let mut budget = 1;
        assert!(copy_cross_heap(&src, &mut dst, v, &mut budget).is_some());
        // That it *stays* small is the `const _` assertion beside `L1_COPY_BUDGET`, which
        // fails the build rather than a test.
    }

    /// `BROOD_L1_BUDGET`'s three rules. The last one is the important one: a typo must
    /// not silently uncap the lock hold.
    #[test]
    fn the_env_override_reads_as_documented() {
        assert_eq!(parse_l1_budget(None), L1_COPY_BUDGET);
        assert_eq!(parse_l1_budget(Some("0")), i64::MAX); // explicitly unlimited
        assert_eq!(parse_l1_budget(Some("512")), 512);
        assert_eq!(parse_l1_budget(Some("  512  ")), 512);
        for bad in ["", "yes", "-1", "4096x", "1e6"] {
            assert_eq!(parse_l1_budget(Some(bad)), L1_COPY_BUDGET, "`{bad}`");
        }
    }
}

/// [`message_fits`] — the receive-side budget probe (ADR-245). What it has to get right is
/// the *direction* of its errors: judging a big message small leaves the stall in place,
/// while judging a small one big costs only one extra lock acquire.
#[cfg(test)]
mod message_fits_tests {
    use super::{Message, message_fits};

    fn ints(n: usize) -> Vec<Message> {
        (0..n as i64).map(Message::Int).collect()
    }

    #[test]
    fn an_ordinary_message_fits() {
        // The dominant shape: a small keyword-led tuple.
        let m = Message::Vector(vec![
            Message::Keyword(1),
            Message::Int(7),
            Message::Str("ok".into()),
        ]);
        assert!(message_fits(&m, 4096));
    }

    #[test]
    fn a_large_container_does_not_fit() {
        assert!(!message_fits(&Message::Vector(ints(10_000)), 4096));
        assert!(!message_fits(&Message::List(ints(10_000), None), 4096));
        assert!(!message_fits(&Message::Set(ints(10_000)), 4096));
        let entries: Vec<(Message, Message)> = (0..10_000i64)
            .map(|i| (Message::Int(i), Message::Int(i)))
            .collect();
        assert!(!message_fits(&Message::Map(entries), 4096));
    }

    /// Nesting must not hide size: a shallow container of deep ones is still big.
    #[test]
    fn nesting_does_not_hide_the_count() {
        let inner: Vec<Message> = (0..8).map(|_| Message::Vector(ints(1000))).collect();
        assert!(!message_fits(&Message::Vector(inner), 4096));
    }

    /// The probe must stop at the budget rather than walking the whole tree — otherwise
    /// it becomes the stall it exists to prevent. Pinned behaviourally: a message far
    /// past the budget answers the same as one just past it.
    #[test]
    fn the_walk_is_bounded_not_exhaustive() {
        assert!(!message_fits(&Message::Vector(ints(4098)), 4096));
        assert!(!message_fits(&Message::Vector(ints(2_000_000)), 4096));
    }

    /// A `Str` is one node but a `memcpy` on rebuild, and — unlike the send side — a
    /// `Message` can arrive from a remote encoder, so a long inline string is possible.
    #[test]
    fn a_long_inline_string_is_charged_by_its_payload() {
        assert!(message_fits(&Message::Str("x".repeat(4096)), 4096));
        assert!(!message_fits(
            &Message::Str("x".repeat(8 * 1024 * 1024)),
            4096
        ));
    }

    /// A refusal deep inside a container has to propagate out — the walk returns early on
    /// a negative count rather than continuing to the next sibling.
    ///
    /// (`Message::Closure`, the other refusal, is not constructed here: a `ClosureMsg`
    /// needs a real compiled closure. It is covered end-to-end by the closure-shipping
    /// tests, which rebuild one through this same scan.)
    #[test]
    fn a_refusal_inside_a_container_propagates_out() {
        let m = Message::Vector(vec![
            Message::Keyword(1),
            Message::Str("x".repeat(8 * 1024 * 1024)),
            Message::Int(2),
        ]);
        assert!(!message_fits(&m, 4096));
    }
}

/// A shared closure handle crossing a same-runtime send can carry a handle into a RUNTIME
/// generation that is DRAINING. A receiver that already acked that drain clean must lose
/// its ack, or the drain completes on the sender's later ack and frees the generation
/// under the receiver (the clean-stays-clean invariant assumes no old-gen handle can
/// arrive by message — this is the one way one does). Both delivery paths: L1
/// (`copy_cross_heap`, parked receiver) and the wire (`Message::FnShared`).
#[cfg(test)]
mod drain_ack_tests {
    use super::{L1_COPY_BUDGET, copy_cross_heap, from_message, to_message_to_runtime};
    use crate::Interp;
    use crate::core::heap::Heap;
    use crate::core::value::Value;

    const MAIN: u64 = 1;
    const SENDER: u64 = 2;
    const RECEIVER: u64 = 3;

    /// `(main, sender, receiver, f_gen0)` with a drain of gen 0 armed, the sender holding
    /// the only gen-0 handle, and main + receiver already acked clean.
    fn armed() -> (Interp, Heap, Heap, Value) {
        let mut interp = Interp::new();
        interp.heap.set_rt_auto_collect(false);
        interp.eval_str("(defn f (x) (* x 2))").expect("define f");
        let f_gen0 = interp.eval_str("f").expect("resolve f");
        assert!(interp.heap.age_runtime(), "age to gen 1");
        interp.eval_str("(defn f (x) (+ x 1))").expect("redefine f");
        interp.heap.collect(&mut [], &mut []);
        assert!(!interp.heap.runtime_gen_referenced(0));
        let mut sender = Heap::with_regions(interp.heap.prelude_arc(), interp.heap.runtime_arc());
        sender.push_root(f_gen0);
        let receiver = Heap::with_regions(interp.heap.prelude_arc(), interp.heap.runtime_arc());
        interp.heap.begin_gen_drain(0);
        interp.heap.report_gen_liveness(MAIN);
        receiver.report_gen_liveness(RECEIVER);
        sender.report_gen_liveness(SENDER);
        assert!(
            !interp.heap.gen_drained(&[MAIN, SENDER, RECEIVER]),
            "sender pins gen 0"
        );
        (interp, sender, receiver, f_gen0)
    }

    /// The sender lets go and acks; the receiver's retained handle must still pin.
    fn sender_releases(interp: &Interp, mut sender: Heap, receiver: &Heap) {
        sender.truncate_roots(0);
        sender.report_gen_liveness(SENDER);
        receiver.report_gen_liveness(RECEIVER);
        assert!(
            !interp.heap.gen_drained(&[MAIN, SENDER, RECEIVER]),
            "the receiver holds a gen-0 handle it got by message — gen 0 is not dead",
        );
    }

    #[test]
    fn an_l1_shared_closure_withdraws_the_receivers_clean_ack() {
        let (interp, sender, mut receiver, f_gen0) = armed();
        let mut budget = L1_COPY_BUDGET;
        let got = copy_cross_heap(&sender, &mut receiver, f_gen0, &mut budget).expect("copies");
        assert!(
            matches!((got, f_gen0), (Value::Fn(a), Value::Fn(b)) if a.0 == b.0),
            "shared by handle, not copied"
        );
        receiver.push_root(got);
        sender_releases(&interp, sender, &receiver);
    }

    #[test]
    fn a_wire_shared_closure_withdraws_the_receivers_clean_ack() {
        let (interp, sender, mut receiver, f_gen0) = armed();
        let m =
            to_message_to_runtime(&sender, f_gen0, Some(receiver.runtime_tag())).expect("encodes");
        assert!(
            matches!(m, super::Message::FnShared { .. }),
            "shared by handle"
        );
        let got = from_message(&mut receiver, &m);
        receiver.push_root(got);
        drop(m); // the in-flight pin goes with the message
        sender_releases(&interp, sender, &receiver);
    }
}

#[cfg(test)]
mod depth_tests {
    //! A message is nested as deep as the sender built it (up to a million-level sanity
    //! bound). Every walker must survive that on a SMALL
    //! thread: the dist reader and the offload pool run on the default 2 MiB stack, not
    //! the workers' 16 MiB.
    use super::*;

    /// A list nested `depth` levels, built bottom-up (the builder is not the thing under
    /// test).
    fn nested(depth: usize) -> Message {
        let mut m = Message::Int(1);
        for _ in 0..depth {
            m = Message::List(vec![m], None);
        }
        m
    }

    fn on_small_stack<F: FnOnce() + Send + 'static>(f: F) {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(f)
            .expect("spawn")
            .join()
            .expect("the walk must not overflow a 2 MiB stack");
    }

    #[test]
    fn a_million_deep_message_clones_fits_and_drops_on_a_small_stack() {
        on_small_stack(|| {
            let m = nested(1_000_000);
            let copy = m.clone();
            // `message_fits` walks the whole tree; the budget is nodes, so this says no.
            assert!(!message_fits(&copy, 4096));
            assert!(message_fits(&nested(100), 4096));
            drop(copy);
            drop(m);
        });
    }

    #[test]
    fn every_container_kind_is_walked_iteratively() {
        on_small_stack(|| {
            let mut m = Message::Int(1);
            for i in 0..300_000usize {
                m = match i % 5 {
                    0 => Message::List(vec![m], None),
                    1 => Message::Vector(vec![m]),
                    2 => Message::Map(vec![(Message::Keyword(crate::core::value::intern("k")), m)]),
                    3 => Message::Set(vec![m]),
                    _ => Message::Failure(vec![(
                        Message::Keyword(crate::core::value::intern("m")),
                        m,
                    )]),
                };
            }
            let copy = m.clone();
            drop(m);
            drop(copy);
        });
    }
}

#[cfg(test)]
mod decline_tests {
    //! The two copy targets decline differently, and each difference is a contract:
    //! the L1 copy ([`copy_cross_heap`]) declines a value kind it does not carry *without*
    //! touching the sign of the budget (so `try_deliver_local` counts a kind gap, not the
    //! cap), and the message path ([`to_message`]) either carries that kind or refuses it
    //! with the user-facing error.
    use super::*;

    /// `copy_cross_heap` with an unlimited budget: declined, and not for size.
    fn declines_as_a_kind_gap(src: &Heap, v: Value) {
        let mut dst = Heap::new();
        let mut budget = i64::MAX;
        assert!(copy_cross_heap(src, &mut dst, v, &mut budget).is_none());
        assert!(budget >= 0, "a kind gap must not read as the size cap");
    }

    /// The error `to_message` refuses `v` with.
    fn refusal(src: &Heap, v: Value) -> LispError {
        match to_message(src, v) {
            Err(error) => error,
            Ok(_) => panic!("the message path should refuse this value"),
        }
    }

    #[test]
    fn a_failure_is_carried_by_a_message_and_declined_by_the_heap_copy() {
        let mut src = Heap::new();
        let failure = src.alloc_failure("boom");
        declines_as_a_kind_gap(&src, failure);
        let message = to_message(&src, failure).expect("a failure crosses as a message");
        assert!(matches!(message, Message::Failure(ref entries) if entries.len() == 1));
    }

    #[test]
    fn an_improper_list_crosses_by_both() {
        let mut src = Heap::new();
        let inner = src.alloc_pair(Value::Int(3), Value::Int(4));
        let dotted = src.list_with_tail(vec![Value::Int(1), inner], Value::Int(2));
        let mut dst = Heap::new();
        let expected_inner = dst.alloc_pair(Value::Int(3), Value::Int(4));
        let expected = dst.list_with_tail(vec![Value::Int(1), expected_inner], Value::Int(2));
        let mut budget = i64::MAX;
        let copied = copy_cross_heap(&src, &mut dst, dotted, &mut budget)
            .expect("the heap copy carries `(1 (3 . 4) . 2)`");
        assert!(dst.equal(copied, expected));
        let message = to_message(&src, dotted).expect("a message carries `(1 (3 . 4) . 2)`");
        assert!(matches!(message, Message::Dotted(ref items) if items.len() == 3));
        let rebuilt = from_message(&mut dst, &message);
        assert!(dst.equal(rebuilt, expected));
    }

    /// Short of the size cap, a range too long to realise is refused by `range_to_vec`.
    #[test]
    fn an_unrealisable_range_is_refused_by_both() {
        let mut src = Heap::new();
        let range = src.alloc_range(0, i64::MAX - 16, 1);
        declines_as_a_kind_gap(&src, range);
        let error = refusal(&src, range);
        assert!(
            error.message().contains("range too large"),
            "{}",
            error.message()
        );
    }

    /// A range past the budget declines *before* it is realised, attributably.
    #[test]
    fn an_oversized_range_declines_on_the_cap() {
        let mut src = Heap::new();
        let range = src.alloc_range(0, 1_000, 1);
        let mut dst = Heap::new();
        let mut budget = 64;
        assert!(copy_cross_heap(&src, &mut dst, range, &mut budget).is_none());
        assert!(
            budget < 0,
            "the range's decline must be attributable to the cap"
        );
        // A range too long to realise, under the same small budget: the length check
        // must come *before* `range_to_vec`, or this reads as a kind gap.
        let wide = src.alloc_range(0, i64::MAX - 16, 1);
        let mut budget = 64;
        assert!(copy_cross_heap(&src, &mut dst, wide, &mut budget).is_none());
        assert!(
            budget < 0,
            "checked against the budget before it is realised"
        );
        assert!(matches!(
            to_message(&src, range).expect("a small range crosses as a message"),
            Message::List(ref items, _) if items.len() == 1_000
        ));
    }

    /// Nesting past [`MAX_MESSAGE_DEPTH`]: the message path names the limit and its code;
    /// the heap copy declines (and the `Message` fallback then raises that error).
    #[test]
    fn a_value_nested_past_the_depth_limit_is_refused_by_both() {
        let mut src = Heap::new();
        let mut v = Value::Int(1);
        for _ in 0..=MAX_MESSAGE_DEPTH {
            v = src.alloc_pair(v, Value::Nil);
        }
        declines_as_a_kind_gap(&src, v);
        let error = refusal(&src, v);
        assert_eq!(
            error.code,
            Some(crate::error::error_codes::MESSAGE_TOO_DEEP)
        );
    }
}

#[cfg(test)]
mod message_bytes_tests {
    use super::{ClosureArmMsg, ClosureMsg, Message, message_bytes};

    /// A queued closure's captured values, optional defaults and body are memory the
    /// pressure victim choice must see. `message_bytes` stopped at a closure, so a closure
    /// holding a megabyte weighed the same as an empty one.
    #[test]
    fn a_closure_weighs_what_it_captures_and_carries() {
        let big = || Message::Str("x".repeat(100_000));
        let closure = |captured, default, body| {
            Message::Closure(Box::new(ClosureMsg {
                name: None,
                arms: vec![ClosureArmMsg {
                    params: Vec::new(),
                    optionals: vec![(crate::core::value::intern("o"), default)],
                    rest: None,
                    body: vec![body],
                }],
                doc: None,
                captured: vec![(crate::core::value::intern("c"), captured)],
                modules: Vec::new(),
                module: None,
                shared_arms: None,
                shared_pins: Vec::new(),
            }))
        };
        let empty = message_bytes(&closure(Message::Nil, Message::Nil, Message::Nil));
        for (what, message) in [
            (
                "a captured value",
                closure(big(), Message::Nil, Message::Nil),
            ),
            (
                "an optional default",
                closure(Message::Nil, big(), Message::Nil),
            ),
            ("the body", closure(Message::Nil, Message::Nil, big())),
        ] {
            assert!(
                message_bytes(&message) >= empty + 100_000,
                "{what} of 100 kB went uncounted: {} bytes vs {empty} for an empty closure",
                message_bytes(&message)
            );
        }
    }
}

#[cfg(test)]
mod float_vector_tests {
    use super::{
        Message, PACKED_FLOATS_MIN, copy_cross_heap, from_message, message_bytes, message_fits,
        to_message,
    };
    use crate::core::heap::Heap;
    use crate::core::value::Value;

    fn floats(count: usize) -> Vec<Value> {
        (0..count)
            .map(|index| Value::Float(index as f64 * 0.5 - 3.25))
            .collect()
    }

    fn float_elements(heap: &Heap, vector: Value) -> Vec<f64> {
        let Value::Vector(id) = vector else {
            panic!("expected a vector, got {vector:?}")
        };
        heap.vector(id)
            .iter()
            .map(|element| match element {
                Value::Float(number) => *number,
                other => panic!("expected a float, got {other:?}"),
            })
            .collect()
    }

    /// The threshold vector packs, and rebuilds in another heap as the same floats, each
    /// still a float. Sabotage: drop the `FloatVector` arm from `from_message` and the
    /// receiver gets nil.
    #[test]
    fn a_long_float_vector_packs_and_rebuilds_as_the_same_floats() {
        let mut source = Heap::new();
        let items = floats(PACKED_FLOATS_MIN);
        let vector = source.alloc_vector(items.clone());
        let message = to_message(&source, vector).expect("a vector of floats serialises");
        let Message::FloatVector(numbers) = &message else {
            panic!("a {PACKED_FLOATS_MIN}-float vector must pack");
        };
        assert_eq!(numbers.len(), PACKED_FLOATS_MIN);
        let mut destination = Heap::new();
        let rebuilt = from_message(&mut destination, &message);
        let expected: Vec<f64> = (0..PACKED_FLOATS_MIN)
            .map(|index| index as f64 * 0.5 - 3.25)
            .collect();
        assert_eq!(float_elements(&destination, rebuilt), expected);
    }

    /// Below the threshold, or with one element that is not a float, a vector stays a
    /// `Vector` — the tuple shape Rust consumers of a message match element by element.
    #[test]
    fn a_short_or_mixed_vector_stays_a_vector() {
        let mut heap = Heap::new();
        let short = heap.alloc_vector(floats(PACKED_FLOATS_MIN - 1));
        assert!(matches!(
            to_message(&heap, short).expect("serialises"),
            Message::Vector(_)
        ));
        let mut items = floats(PACKED_FLOATS_MIN);
        items[3] = Value::Int(7);
        let mixed = heap.alloc_vector(items);
        let message = to_message(&heap, mixed).expect("serialises");
        let Message::Vector(elements) = &message else {
            panic!("a vector with an int in it must not pack");
        };
        assert!(matches!(elements[3], Message::Int(7)));
    }

    /// A node link (and the startup image) must see exactly the bytes a `Vector` of these
    /// `Float`s encodes to: the packed form is this runtime's own, and a peer that has never
    /// heard of it decodes an ordinary vector.
    #[test]
    fn the_wire_encodes_a_float_vector_as_a_vector_of_floats() {
        let numbers: Vec<f64> = (0..20).map(|index| index as f64 / 3.0).collect();
        let packed = Message::FloatVector(numbers.clone());
        let spelled_out = Message::Vector(numbers.iter().map(|n| Message::Float(*n)).collect());
        let mut packed_bytes = Vec::new();
        let mut spelled_bytes = Vec::new();
        crate::dist::wire::encode_msg(&mut packed_bytes, &packed).expect("encodes");
        crate::dist::wire::encode_msg(&mut spelled_bytes, &spelled_out).expect("encodes");
        assert_eq!(packed_bytes, spelled_bytes);
    }

    /// The same-runtime direct copy (`IntoHeap`) copies the floats whole and charges the
    /// budget one unit an element, as the walk did — so a huge vector still declines to the
    /// message path rather than copying under the mailbox lock.
    #[test]
    fn the_direct_copy_charges_each_float_and_declines_past_the_budget() {
        let mut source = Heap::new();
        let vector = source.alloc_vector(floats(64));
        let mut destination = Heap::new();
        let mut budget = 1000;
        let copied = copy_cross_heap(&source, &mut destination, vector, &mut budget)
            .expect("64 floats fit a budget of 1000");
        assert_eq!(float_elements(&destination, copied).len(), 64);
        assert!(
            budget <= 1000 - 64,
            "each float must be charged: {budget} left"
        );
        let mut small_budget = 32;
        assert!(copy_cross_heap(&source, &mut destination, vector, &mut small_budget).is_none());
        assert!(
            small_budget < 0,
            "the decline must be attributable to the cap"
        );
    }

    /// A queued packed vector is weighed by its payload, and rebuilding it counts a node an
    /// element, as the vector of floats it stands for would.
    #[test]
    fn a_packed_vector_is_weighed_by_its_floats() {
        let packed = Message::FloatVector(vec![1.0; 10_000]);
        assert!(message_bytes(&packed) >= 10_000 * std::mem::size_of::<f64>());
        assert!(!message_fits(&packed, 4096));
        assert!(message_fits(&Message::FloatVector(vec![1.0; 100]), 4096));
    }
}
