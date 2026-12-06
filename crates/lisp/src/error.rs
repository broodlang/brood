//! Error type used throughout the interpreter.
//!
//! Every fallible operation returns [`LispResult`]. Errors carry a coarse
//! [`ErrorKind`] (useful later for `try`/`catch` and for tooling) plus a
//! human-readable message.

use std::fmt;
use std::path::Path;

use crate::core::value::Value;

/// Return the shortest useful path for display: relative when the file lives
/// under the cwd, absolute otherwise. Best-effort — falls back to `path` as-is
/// if the cwd or canonicalization is unavailable.
pub(crate) fn display_path(path: &str) -> String {
    let p = Path::new(path);
    if p.is_absolute()
        && let Ok(cwd) = std::env::current_dir()
        && let Ok(rel) = p.strip_prefix(&cwd)
    {
        return rel.to_string_lossy().into_owned();
    }
    path.to_string()
}

/// Is `file` standard-library source — an embedded std module (`std/math.blsp`), or one
/// read from this checkout's `std/`? What [`LispError::relocated_out_of_std`] moves an error
/// out of.
pub(crate) fn is_std_source(file: &str) -> bool {
    file.starts_with("std/")
        || Path::new(file).starts_with(concat!(env!("CARGO_MANIFEST_DIR"), "/../../std"))
        || Path::new(file)
            .canonicalize()
            .ok()
            .zip(
                Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../std"))
                    .canonicalize()
                    .ok(),
            )
            .is_some_and(|(file, std)| file.starts_with(std))
}

/// A 1-based source position (line and column), used for editor-parseable
/// error reporting (see `docs/tooling.md`). Columns count characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Pos {
    pub line: u32,
    pub col: u32,
}

/// A half-open byte range into the source text, `start..end`. Used by the
/// tooling CST (`syntax::cst`) to record where every node was read. Byte
/// offsets index `&str` directly; a `LineIndex` (in the LSP layer) projects them
/// to editor positions. `Pos` is the line/col projection used for diagnostics;
/// `Span` is the raw range. See `docs/lsp.md` / ADR-025.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Span {
            start: start as u32,
            end: end as u32,
        }
    }
    /// Does this span contain byte offset `at`? Half-open: `start <= at < end`.
    pub fn contains(&self, at: u32) -> bool {
        self.start <= at && at < self.end
    }
    /// Slice the source this span was taken from.
    pub fn slice<'s>(&self, src: &'s str) -> &'s str {
        &src[self.start as usize..self.end as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The reader could not parse the source text.
    Parse,
    /// A symbol was referenced that has no binding.
    Unbound,
    /// A function or special form was called with the wrong number of args.
    Arity,
    /// A value had the wrong type for the operation.
    Type,
    /// A catch-all for runtime failures (overflow, division by zero, ...).
    Runtime,
    /// Raised by `(throw v)` from user code.
    User,
    /// A running process was interrupted at a safepoint (ADR-491): its quit key arrived, another
    /// process asked (`proc/interrupt`), or its interrupt window's ceiling passed. Catchable like
    /// any error; nothing was left half-written, since nothing mutates.
    Interrupted,
}

impl ErrorKind {
    /// The stable lowercase tag name — the keyword that appears as `:kind` in a
    /// caught built-in error map (e.g. `:unbound`, `:type`). Stable across
    /// versions so agents and Brood code can branch on it (ADR-036,
    /// `docs/archive/llm-native.md` §4).
    pub fn tag_name(self) -> &'static str {
        match self {
            ErrorKind::Parse => "parse",
            ErrorKind::Unbound => "unbound",
            ErrorKind::Arity => "arity",
            ErrorKind::Type => "type",
            ErrorKind::Runtime => "runtime",
            ErrorKind::User => "user",
            ErrorKind::Interrupted => "interrupted",
        }
    }

    /// The label that opens a diagnostic line — `"error:"` for a user `throw`,
    /// `"<kind> error:"` otherwise. The single source of truth for both the
    /// [`fmt::Display`] impl and the CLI's colored `report_error`, so the two
    /// can't drift.
    pub fn label(self) -> &'static str {
        match self {
            ErrorKind::User => "error:",
            ErrorKind::Parse => "parse error:",
            ErrorKind::Unbound => "unbound error:",
            ErrorKind::Arity => "arity error:",
            ErrorKind::Type => "type error:",
            ErrorKind::Runtime => "runtime error:",
            ErrorKind::Interrupted => "interrupted:",
        }
    }
}

/// A non-error **control signal** (ADR-100 §7 migration). It travels on the error
/// channel — a [`LispError`] whose `control` is `Some` — so it propagates through the
/// existing `?`/`Err` plumbing *without* re-typing every signature, but it is **not a
/// failure**: error-handling natives (`%try`, and the cleanup natives `binding`/
/// `%isolate`) must **re-raise** it untouched, and the bytecode driver (`vm_run_bc`)
/// **intercepts** it rather than unwinding. It is never a user-visible error and
/// carries no message/kind semantics — `kind`/`message` on a control `LispError` are
/// inert placeholders.
///
/// Distinct from `throw`/`raise`: those *unwind* the stack to a handler (abandon the
/// continuation); `Suspend` *captures* the continuation to resume at the same point.
#[derive(Debug, Clone)]
pub enum Control {
    /// A green process hit `receive` on an empty mailbox: capture its VM
    /// continuation to the scheduler and park it. `deadline` is the absolute wake
    /// time for a `(receive … (after ms …))`, so the scheduler arms a timer; `None`
    /// waits indefinitely.
    Suspend {
        deadline: Option<crate::process::SchedDeadline>,
    },
    /// An `(exit pid reason)` reached a process **blocked** in a native-nested
    /// `receive` (one behind a `try`/`%isolate`/HOF native frame, which blocks the
    /// worker on the mailbox condvar rather than capturing — the §7.4 carve-out).
    /// The block path can't capture a continuation, so it unwinds untrappably instead:
    /// this rides the error channel like `Suspend`, so `try`/`%try` **re-raise** it
    /// (never catch — an exit signal isn't a catchable throw), and `vm_run_bc` turns
    /// it into `VmOutcome::Killed`. The exit *reason* is not carried here — it stays in
    /// the mailbox (`state.kill`), read by `handle_capture_outcome` at death, exactly
    /// as the loop-top hard-kill path does.
    Kill,
    /// A native arm's reduction budget ran out while other native activations sat between
    /// it and the bytecode driver (ADR-401). It rides the error channel outward through
    /// those activations — each records itself in the thread's unwind record (`take_unwound`) and keeps its frame —
    /// and the driver rebuilds them as interpreter frames and parks the process. Raised
    /// only where every frame up to the driver can be rebuilt, so nothing else ever sees
    /// it; like the other control signals, `try` never catches it.
    PreemptUnwind,
    /// A builtin handed its call back to the engine that called it (ADR-505): the call it
    /// would have made into Brood from Rust — a record's `num/add` under `+`, a record's
    /// `->seq` under `first` — waits in [`Heap::take_redirect`], and the engine makes it in
    /// the builtin's place, as an ordinary call, so a `receive` inside parks. Raised only
    /// for an engine that offered to take it ([`Heap::redirect_offered`]), which takes it at
    /// once: no other code ever sees it.
    ///
    /// [`Heap::take_redirect`]: crate::core::heap::Heap::take_redirect
    /// [`Heap::redirect_offered`]: crate::core::heap::Heap::redirect_offered
    Redirect,
}

/// One call-stack entry on an error's `:trace` (innermost first). `name` is the
/// function the frame was executing (`None` for an anonymous `fn` or the
/// top-level form); `file`/`pos` locate the **call site** — where that function
/// was called *from* — which is buildable from purely local frame state in both
/// engines and collapses tail calls identically (a tail callee reuses its
/// caller's frame, so the entry shows the tail chain's final name at the
/// original call site).
/// Where a caught user error was raised: its payload with the position, file and trace the
/// error had collected when a handler caught it (KI-291, [`Heap::note_caught`]).
///
/// [`Heap::note_caught`]: crate::core::heap::Heap::note_caught
#[derive(Debug, Clone)]
pub struct CaughtOrigin {
    pub payload: crate::core::value::Value,
    pub pos: Option<Pos>,
    pub file: Option<String>,
    pub trace: Vec<TraceFrame>,
}

#[derive(Debug, Clone, Copy)]
pub struct TraceFrame {
    pub name: Option<&'static str>,
    /// Interned ([`source_file`]), so a frame is plain data: building one copies a pointer,
    /// and dropping an error's trace does nothing per frame. As an `Arc<str>` each frame cost
    /// an atomic increment as it was recorded and a decrement as the error dropped, a third
    /// of `errors-deep`'s unwind; as a `String`, an allocation per frame per unwind.
    pub file: Option<SourceFile>,
    pub pos: Option<Pos>,
}

/// A source file's path, interned for the life of the process by [`source_file`]. Every
/// position, trace frame and compiled arm names its file by one, so copying it is free and
/// two of the same path are the same pointer. The paths a process loads are a finite set, as
/// its symbols are, and a reload of a file finds the entry its first load made.
pub type SourceFile = &'static str;

/// Intern `path` as a [`SourceFile`]. Called where a file name enters the runtime (a load
/// sets its current file, a rethrown error map names its frames' files), never per form.
pub fn source_file(path: &str) -> SourceFile {
    static FILES: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<SourceFile>>> =
        std::sync::LazyLock::new(Default::default);
    let mut files = FILES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(interned) = files.get(path) {
        return interned;
    }
    let interned: SourceFile = Box::leak(path.into());
    files.insert(interned);
    interned
}

/// Cap on `:trace` length — deep recursion keeps the *innermost* frames (the
/// interesting end: the recursion cycle), appended first as the error unwinds.
pub const MAX_TRACE_FRAMES: usize = 32;

/// The keywords an error map is read and built by, interned once. A raise and its catch name
/// them on every throw (`%raise` reads `:code`, the rebuild reads `:kind` and `:message`, the
/// catch writes the location fields), and `intern` hashes the spelling each time.
pub(crate) struct ErrorKeys {
    pub kind: Value,
    pub message: Value,
    pub code: Value,
    pub file: Value,
    pub line: Value,
    pub col: Value,
    pub hint: Value,
    pub trace: Value,
    pub function: Value,
    pub at: Value,
}

pub(crate) fn error_keys() -> &'static ErrorKeys {
    static KEYS: std::sync::LazyLock<ErrorKeys> = std::sync::LazyLock::new(|| {
        let key = |name| Value::keyword(crate::core::value::intern(name));
        ErrorKeys {
            kind: key("kind"),
            message: key("message"),
            code: key("code"),
            file: key("file"),
            line: key("line"),
            col: key("col"),
            hint: key("hint"),
            trace: key("trace"),
            function: key("fn"),
            at: key("at"),
        }
    });
    &KEYS
}

/// An error's message: text, or the heap-free value a `(throw v)` carried, printed the first
/// time something reads it ([`LispErrorData::message`]). A program that throws and catches
/// never reads it, so a throw of an int or a keyword formats and allocates nothing for it;
/// and since a deferred value needs no heap to print ([`display_immediate`]), the error stays
/// readable after the heap it was raised in is gone. A throw of any other value is printed
/// when it is raised, as before.
///
/// [`display_immediate`]: crate::syntax::printer::display_immediate
#[derive(Clone)]
pub struct ErrorMessage {
    text: std::sync::OnceLock<String>,
    deferred: Option<Value>,
}

/// The text, as the field read when it was a `String`: a deferred message is printed for it.
impl fmt::Debug for ErrorMessage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), formatter)
    }
}

impl ErrorMessage {
    fn text(text: String) -> Self {
        ErrorMessage {
            text: std::sync::OnceLock::from(text),
            deferred: None,
        }
    }

    /// The message `value` prints as, deferred when it needs no heap to print.
    fn thrown(value: Value, heap: &crate::core::heap::Heap) -> Self {
        if !crate::syntax::printer::prints_without_heap(value) {
            return ErrorMessage::text(crate::syntax::printer::display(heap, value));
        }
        ErrorMessage {
            text: std::sync::OnceLock::new(),
            deferred: Some(value),
        }
    }

    fn as_str(&self) -> &str {
        self.text.get_or_init(|| {
            self.deferred
                .and_then(crate::syntax::printer::display_immediate)
                .unwrap_or_default()
        })
    }
}

#[derive(Debug, Clone)]
pub struct LispErrorData {
    pub kind: ErrorKind,
    /// Read with [`message`](Self::message), written with [`set_message`](Self::set_message).
    message: ErrorMessage,
    /// Call trace captured as the raise unwinds the live frame stacks — VM
    /// `BcFrame`s and/or tree-walker eval frames — innermost first, capped at
    /// [`MAX_TRACE_FRAMES`]. Empty until the first frame boundary the error
    /// crosses; zero cost on the non-throwing path (an empty `Vec` never
    /// allocates). A caught built-in error surfaces it as `:trace` (see
    /// [`LispError::to_value_map`]); `report_error` prints it for uncaught ones.
    pub trace: Vec<TraceFrame>,
    /// `Some` iff this is a [`Control`] signal riding the error channel (a suspend),
    /// not a real error. `None` for every actual error. See [`Control`].
    pub control: Option<Control>,
    /// The value carried by `(throw v)`, so `catch` can rebind it. Built-in
    /// errors leave this `None`; `try_catch` then projects the structured
    /// fields (kind, code, message, location, hint) into a Brood map.
    pub payload: Option<Value>,
    /// Source position, when known. Set by the reader (precise, for parse
    /// errors) or filled in by the file runner with the enclosing top-level
    /// form's start (for runtime errors). Drives `FILE:LINE:COL:` output.
    pub pos: Option<Pos>,
    /// The file the error occurred in, when known (set by `load` / the file
    /// runner). Combined with `pos` for `FILE:LINE:COL:` diagnostics.
    pub file: Option<String>,
    /// Stable error code (`"E0010"`, `"E0030"`, …) — see `error_codes` below
    /// and `docs/error-codes.md`. `None` for errors that haven't been tagged
    /// yet (callers fall back to branching on [`ErrorKind`]). Static `&str`
    /// so the registry is a plain table.
    pub code: Option<&'static str>,
    /// Optional human-readable hint pointing at a likely fix, e.g.
    /// `"scheduler race under -j 0 — try -j 1"`. Set by raise sites that
    /// know the common gotcha; omitted otherwise.
    pub hint: Option<String>,
    /// The tag of the value a [`LispError::wrong_type`] rejected, while the message does
    /// not yet say WHICH argument it was. `who: expected int, got string ("1")` is
    /// unreadable when the call passed two strings, so the primitive gate
    /// (`eval::call_native`) takes this, finds the one argument of that tag its declared
    /// type does not admit, and names it in the message: `string/->number: radix
    /// (argument 2) expected int, …`. `None` once named, and for every other error.
    pub rejected_tag: Option<crate::core::value::Tag>,
    /// The printed value a call tried to invoke, while a `cannot call non-function` message
    /// does not yet say WHAT was called. The engines raise it where only the value is known;
    /// a call site that knows its head is a local (`eval::name_local_callee`) names it and,
    /// when the local shadows a root function, says so. `None` once named, and for every
    /// other error.
    pub uncalled: Option<String>,
    /// The position already names the place to fix, so the macro-expander boundary keeps it.
    /// Every other position an error picks up while a macro's expander runs points into the
    /// macro's definition, and that boundary replaces it with the call's (ADR-618). Pinned:
    /// a macro's own `reflect/error-at` (`%raise`'s `:at`), naming the sub-form it is
    /// complaining about; and an error inside a module that a qualified call head loaded
    /// during expansion (`derive::require_qualified_head`), which is the module's line, not
    /// the head's.
    pub pos_pinned: bool,
}

impl LispErrorData {
    /// The human-readable message, without the kind's label.
    pub fn message(&self) -> &str {
        self.message.as_str()
    }

    pub fn set_message(&mut self, message: impl Into<String>) {
        self.message = ErrorMessage::text(message.into());
    }
}

/// `LispError` is a thin newtype over a **boxed** [`LispErrorData`]. It's returned
/// in every [`LispResult`], so keeping it one pointer wide (8 bytes) keeps the
/// happy-path `Result<Value, LispError>` small (~24 B vs the ~144 B it would be
/// inline) — the error payload heap-allocates only on the cold error path.
/// `Deref`/`DerefMut` expose the fields transparently, so every `e.kind` /
/// `e.pos` / … access and the `with_*` / `or_*` builders read exactly as if the fields were
/// inline (the message through `e.message()`); constructors are the only sites that box.
#[derive(Debug, Clone)]
pub struct LispError(Box<LispErrorData>);

impl std::ops::Deref for LispError {
    type Target = LispErrorData;
    #[inline]
    fn deref(&self) -> &LispErrorData {
        &self.0
    }
}

impl std::ops::DerefMut for LispError {
    #[inline]
    fn deref_mut(&mut self) -> &mut LispErrorData {
        &mut self.0
    }
}

// ---------- error codes (see `docs/error-codes.md`) ---------------------------
//
// **Stable** identifiers attached to built-in errors at construction time. The
// numbering scheme groups by [`ErrorKind`]:
//   E00xx — Parse / reader
//   E01xx — Unbound / scope
//   E02xx — Arity
//   E03xx — Type
//   E04xx — Runtime (division, overflow, IO, …)
//
// Codes never get repurposed — once shipped they're permanent. New errors get
// the next free slot in their range.
pub mod error_codes {
    pub const PARSE_GENERIC: &str = "E0001";
    /// Input ended in the middle of a form or string (EOF mid-parse) — distinct
    /// from a genuine syntax error, so a REPL / editor can tell "needs more
    /// input" (read another line) from "this is wrong" without re-scanning text.
    pub const INCOMPLETE_INPUT: &str = "E0002";
    pub const UNBOUND_SYMBOL: &str = "E0010";
    pub const ARITY_MISMATCH: &str = "E0020";
    pub const TYPE_MISMATCH: &str = "E0030";
    /// `(/ x 0)` or `(math/rem x 0)` — guard with `(when (not (= y 0)) …)`.
    pub const DIV_BY_ZERO: &str = "E0040";
    /// Integer overflow on the checked numeric ops (`%add`/`%sub`/`%mul`/
    /// `rem`).
    pub const INT_OVERFLOW: &str = "E0041";
    /// `vector-ref` / `substring` / similar with an out-of-range index.
    pub const INDEX_OUT_OF_RANGE: &str = "E0042";
    /// A process's call stack — its pending calls' frames, and the native stack its nested
    /// activations grew onto — passed its ceiling, a quarter of the memory the runtime may
    /// use or the process's `:max-heap` (ADR-751, `crate::stack`). A recursion is as deep
    /// as memory allows, so this is a recursion that does not stop; catchable.
    pub const STACK_DEPTH_EXCEEDED: &str = "E0044";
    /// Allocation crossed the configured *soft* memory limit (ADR-043). Raised
    /// at the eval safepoint so a runaway/hostile program fails cleanly instead
    /// of exhausting host RAM. Catchable; tune via `BROOD_MEM_LIMIT`.
    pub const MEMORY_LIMIT: &str = "E0043";
    /// This process's live heap stayed over its own `(proc/flag :max-heap n)`
    /// limit after a collection. Raised at
    /// the next safepoint **in that process only** (a catchable kill: uncaught,
    /// it retires just the offender; every other process is untouched — unlike
    /// the ADR-043 *hard* cap, which aborts the whole OS process).
    pub const PROC_MEMORY_LIMIT: &str = "E0045";
    /// This process's mailbox grew past its own `(proc/flag :max-mailbox n)`
    /// bound (ADR-307). Raised at the next safepoint or `receive` **in that
    /// process only** — the sender is never blocked and no message is dropped;
    /// uncaught, it retires just the offender. The backpressure story stays a
    /// library concern (`gen/call` with a timeout); this is the guard against a
    /// receiver that cannot keep up quietly eating the machine.
    pub const PROC_MAILBOX_LIMIT: &str = "E0046";
    /// The process was interrupted at a safepoint (ADR-491): its quit key arrived while it
    /// was busy (a window's C-g), another process called `proc/interrupt`, or the ceiling of
    /// its interrupt window (`proc/interruptible ms thunk`) passed. Catchable, and sticky: a
    /// catch inside the window is interrupted again until `proc/interruptible` closes it.
    pub const INTERRUPTED: &str = "E0047";
    /// A process marked `(proc/flag :responsive :refuse)` called a native that waits on the
    /// outside world (`os/cmd`, `run-process`), which it refuses before the wait (ADR-517).
    pub const BLOCKED_RESPONSIVE: &str = "E0048";
    /// File IO failed: `load` / `slurp` / `spit` / `make-dir` / `list-dir` /
    /// `cwd` / `check-file` couldn't read or write a path.
    pub const FILE_IO: &str = "E0050";
    /// `run-process` could not start the requested program (typically: not
    /// on PATH).
    pub const SUBPROCESS_FAILED: &str = "E0051";
    /// `node-start` / `connect` / other distribution-layer failure.
    pub const DISTRIBUTION: &str = "E0060";
    /// `send` saw a message value nested past `MAX_MESSAGE_DEPTH` — the
    /// deep-copy stack would have overflowed.
    pub const MESSAGE_TOO_DEEP: &str = "E0070";
    /// A runtime contract (a `sig` armed by `BROOD_CONTRACTS`, or a `sig!`) refused an
    /// argument or a result. Raised by `%contract-raise` with the policy's structured map
    /// (`:blame :function :argument :expected :got`) as the caught value, plus the
    /// position and trace a built-in error carries (see [`LispError::caught_value`]).
    pub const CONTRACT_VIOLATION: &str = "E0080";
    /// `(error part…)` — the language's own raise for a caller's mistake (ADR-501). Raised by
    /// `%raise` with `{:kind :error :message …}`; caught enriched like a contract violation.
    pub const RAISED_ERROR: &str = "E0090";
    /// `(assert test …)` found `test` falsy: `{:kind :assert :message "assert failed: …"}`.
    pub const ASSERTION_FAILED: &str = "E0091";
    /// No clause of a `match`/`case`, refutable `let` or pattern `fn` matched:
    /// `{:kind :match :message … :context … :value … :patterns …}`.
    pub const MATCH_FAILED: &str = "E0092";
    pub const RUNTIME_GENERIC: &str = "E0099";

    /// The codes a Brood-built error map may be raised with (`%raise`, `%contract-raise`):
    /// a catch binds such a map enriched with position and trace. A user `throw` carries
    /// no code, so a map a program throws itself comes back exactly as thrown.
    /// `TYPE_MISMATCH` is here for the prelude's own argument checks (`seq`'s "expected a
    /// collection"), which are the type error a Rust primitive would raise, written in Brood.
    pub fn raised_map_code(code: &str) -> Option<&'static str> {
        [
            TYPE_MISMATCH,
            CONTRACT_VIOLATION,
            RAISED_ERROR,
            ASSERTION_FAILED,
            MATCH_FAILED,
        ]
        .into_iter()
        .find(|known| *known == code)
    }

    /// The `:kind` an error with each code is caught with — one row per code, and the
    /// promise that it does not change (road-to-1.0 §B7): a program that branches on
    /// `{:code "E0042"}` and `{:kind :runtime}` must see both keep their meaning. A new code
    /// gets a row here; `crates/lisp/tests/error_code_kinds.rs` freezes the shipped rows and
    /// checks this table against `docs/error-codes.md` and against what the codes raise.
    pub const KINDS: &[(&str, &str)] = &[
        (PARSE_GENERIC, "parse"),
        (INCOMPLETE_INPUT, "parse"),
        (UNBOUND_SYMBOL, "unbound"),
        (ARITY_MISMATCH, "arity"),
        (TYPE_MISMATCH, "type"),
        (DIV_BY_ZERO, "runtime"),
        (INT_OVERFLOW, "runtime"),
        (INDEX_OUT_OF_RANGE, "runtime"),
        (MEMORY_LIMIT, "runtime"),
        (STACK_DEPTH_EXCEEDED, "runtime"),
        (PROC_MEMORY_LIMIT, "runtime"),
        (PROC_MAILBOX_LIMIT, "runtime"),
        (INTERRUPTED, "interrupted"),
        (BLOCKED_RESPONSIVE, "runtime"),
        (FILE_IO, "runtime"),
        (SUBPROCESS_FAILED, "runtime"),
        (DISTRIBUTION, "runtime"),
        (MESSAGE_TOO_DEEP, "runtime"),
        (CONTRACT_VIOLATION, "contract"),
        (RAISED_ERROR, "error"),
        (ASSERTION_FAILED, "assert"),
        (MATCH_FAILED, "match"),
        (RUNTIME_GENERIC, "runtime"),
    ];
}

impl LispError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        LispError(Box::new(LispErrorData {
            kind,
            message: ErrorMessage::text(message.into()),
            trace: Vec::new(),
            control: None,
            payload: None,
            pos: None,
            file: None,
            code: None,
            hint: None,
            rejected_tag: None,
            uncalled: None,
            pos_pinned: false,
        }))
    }

    /// Build a [`Control`] signal (rides the error channel; not a real error).
    /// `kind`/`message` are inert placeholders so the struct stays well-formed.
    pub fn control(c: Control) -> Self {
        LispError(Box::new(LispErrorData {
            kind: ErrorKind::Runtime,
            message: ErrorMessage::text(String::new()),
            trace: Vec::new(),
            control: Some(c),
            payload: None,
            pos: None,
            file: None,
            code: None,
            hint: None,
            rejected_tag: None,
            uncalled: None,
            pos_pinned: false,
        }))
    }

    /// The `receive`-on-empty suspend control signal (ADR-100 §7). See [`Control`].
    pub(crate) fn suspend(deadline: Option<crate::process::SchedDeadline>) -> Self {
        LispError::control(Control::Suspend { deadline })
    }

    /// The untrappable kill control signal — an `(exit …)` interrupting a process
    /// blocked in a native-nested `receive`. See [`Control::Kill`].
    pub fn kill_signal() -> Self {
        // Normally intercepted (`is_kill_signal`) long before anything renders it, so
        // the message was left empty — but a ROOT process has no such interception, and
        // an exit signal that killed a `brood file` run printed `runtime error:` with
        // nothing after the colon. Naming the reason costs a peek at the mailbox on a
        // path that only runs when the process is already dying.
        LispError::killed_by(crate::process::pending_kill_phrase(
            crate::process::self_pid(),
        ))
    }

    /// The [`Control::Kill`] signal naming its exit reason (`reason_phrase`, e.g.
    /// `:noproc`) — also what a root program killed by an exit signal publishes (KI-225).
    pub fn killed_by(reason_phrase: Option<String>) -> Self {
        let mut e = LispError::control(Control::Kill);
        e.set_message(match reason_phrase {
            Some(reason) => format!("killed by an exit signal: {reason}"),
            None => "killed by an exit signal".to_string(),
        });
        e
    }

    /// Is this the [`Control::Kill`] signal? `vm_run_bc` uses it to turn an unwinding
    /// kill into a `VmOutcome::Killed` (retire with the mailbox's pending reason)
    /// rather than an error-crash.
    pub fn is_kill_signal(&self) -> bool {
        matches!(self.control, Some(Control::Kill))
    }

    /// The native preempt-unwind signal — see [`Control::PreemptUnwind`].
    #[cfg(feature = "jit")]
    pub(crate) fn preempt_unwind() -> Self {
        LispError::control(Control::PreemptUnwind)
    }

    /// Is this the [`Control::PreemptUnwind`] signal?
    #[cfg(feature = "jit")]
    pub(crate) fn is_preempt_unwind(&self) -> bool {
        matches!(self.control, Some(Control::PreemptUnwind))
    }

    /// Is this the [`Control::Suspend`] signal (a `receive` parking on an empty
    /// mailbox)? `jit_suspend_feedback` uses it to latch a native arm that hosted a
    /// nested suspend back onto the VM — only a clean all-VM stack captures/migrates.
    pub fn is_suspend_signal(&self) -> bool {
        matches!(self.control, Some(Control::Suspend { .. }))
    }

    /// Is this a builtin handing its call back ([`Control::Redirect`])?
    pub(crate) fn is_redirect(&self) -> bool {
        matches!(self.control, Some(Control::Redirect))
    }

    /// Is this a [`Control`] signal (a suspend) rather than a real error? Error-handling
    /// natives test this to **re-raise** it instead of catching/cleaning up.
    pub fn is_control(&self) -> bool {
        self.control.is_some()
    }

    /// Attach a stable error code (builder).
    pub fn with_code(mut self, code: &'static str) -> Self {
        self.code = Some(code);
        self
    }

    /// Attach a human-readable hint (builder).
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Append a call-stack entry (innermost first, as the raise unwinds).
    /// Silently drops entries past [`MAX_TRACE_FRAMES`] — deep recursion keeps
    /// the innermost frames, which is the end that shows the cycle. No-op for
    /// [`Control`] signals (a suspend/kill is not an error), and for a fully
    /// empty entry (no name, file, or position — e.g. the top-level program
    /// thunk, or an anonymous callback at a native boundary): it carries no
    /// information, and the engines don't agree on which synthetic frames exist.
    #[inline]
    pub fn push_trace(&mut self, frame: TraceFrame) {
        if frame.name.is_none() && frame.file.is_none() && frame.pos.is_none() {
            return;
        }
        if self.control.is_none() && self.trace.len() < MAX_TRACE_FRAMES {
            // Room for the whole cap at the first frame: an error unwinding a deep stack grew
            // the vector four times on its way to the cap, copying its frames each time.
            if self.trace.capacity() == 0 {
                self.trace.reserve_exact(MAX_TRACE_FRAMES);
            }
            self.trace.push(frame);
        }
    }

    /// Is the trace at its cap? Frame walkers use this to stop early.
    pub fn trace_full(&self) -> bool {
        self.trace.len() >= MAX_TRACE_FRAMES
    }

    /// Attach a source position (builder style).
    pub fn with_pos(mut self, pos: Pos) -> Self {
        self.pos = Some(pos);
        self
    }

    /// Attach `pos` only if none is set yet — so a precise inner position
    /// (e.g. a parse error) is never overwritten by a coarser fallback.
    pub fn or_pos(mut self, pos: Pos) -> Self {
        if self.pos.is_none() {
            self.pos = Some(pos);
        }
        self
    }

    /// Attach the recorded source position (and originating file, if known) of
    /// `form` only when none is set yet — the [`or_pos`](Self::or_pos) shape,
    /// but driven by [`Heap::form_pos`](crate::core::heap::Heap::form_pos). The
    /// eval loop uses this on every error-propagation path, so an error bubbles
    /// up tagged with the *innermost* form whose position was recorded by the
    /// reader. The lookup happens only on the error path, so the hot path pays
    /// nothing.
    pub fn or_form_pos(self, heap: &crate::core::heap::Heap, form: Value) -> Self {
        if self.pos.is_some() {
            return self;
        }
        match heap.form_pos(form) {
            Some((p, file)) => {
                let e = self.with_pos(p);
                match file {
                    Some(f) => e.or_file(f),
                    None => e,
                }
            }
            None => self,
        }
    }

    /// Attach a file only if none is set yet (the innermost `load` wins).
    pub fn or_file(mut self, file: impl Into<String>) -> Self {
        if self.file.is_none() {
            self.file = Some(file.into());
        }
        self
    }

    /// Re-locate an error a program's run raised INSIDE the standard library at the program's
    /// own code. `std/math.blsp:167:7: <: expected number` names a line the reader never wrote
    /// and an operator they never called; what they need is the call of theirs that led there,
    /// and which library function it was. So, when the error's file is std source and not the
    /// program itself:
    /// - the headline position becomes the innermost trace frame in `program_file`, else
    ///   `form_pos` — the top-level form that was running (a tail call keeps no caller);
    /// - the message is prefixed with the library function the program called — the
    ///   outermost std frame of the trace (`math/abs: <: expected number …`) — unless it
    ///   already names it;
    /// - the std raise site stays visible as the innermost trace line.
    ///
    /// A std file's own text that does not parse stays where it is: no std code ran, nothing
    /// the program did made the text unreadable, and the line that does not parse is the one to
    /// fix (ADR-740). It is told by its trace, which has no frame in that file. A parse error
    /// std code RAISES — a regex's pattern, read by `std/regex.blsp` — has frames there and
    /// moves to the program's call like any other.
    pub fn relocated_out_of_std(
        mut self,
        program_file: Option<&str>,
        form_pos: Option<Pos>,
    ) -> Self {
        let Some(raised_in) = self.file.clone() else {
            return self;
        };
        if !is_std_source(&raised_in) || program_file == Some(raised_in.as_str()) {
            return self;
        }
        if self.kind == ErrorKind::Parse
            && !self
                .trace
                .iter()
                .any(|frame| frame.file == Some(raised_in.as_str()))
        {
            return self;
        }
        let in_program = |frame: &TraceFrame| {
            frame.pos.is_some() && frame.file.is_some_and(|f| Some(f) == program_file)
        };
        let user_site = self.trace.iter().find(|f| in_program(f)).map(|f| f.pos);
        // The library function the program called: the frame its code entered (whose call
        // site is in the program), else the outermost std frame the trace kept.
        let entry = match self.trace.iter().find(|f| in_program(f)) {
            Some(frame) => frame.name,
            None => self
                .trace
                .iter()
                .filter_map(|f| f.name)
                .rfind(|name| !name.starts_with('%')),
        };
        let raised_at = self.pos;
        self.pos = user_site.flatten().or(form_pos);
        self.file = program_file.map(str::to_string);
        if let Some(entry) = entry
            && !self.message().starts_with(&format!("{entry}:"))
        {
            let message = format!("{entry}: {}", self.message());
            self.set_message(message);
        }
        // The raise site, on the innermost frame — the library function it is in — when that
        // frame has no call site of its own (a tail call), else as a frame of its own.
        let site = (Some(source_file(&raised_in)), raised_at);
        let shown = self
            .trace
            .iter()
            .any(|f| f.pos == raised_at && f.file == Some(raised_in.as_str()));
        match self.trace.first_mut() {
            _ if shown => {}
            Some(frame) if frame.pos.is_none() => (frame.file, frame.pos) = site,
            _ => self.trace.insert(
                0,
                TraceFrame {
                    name: None,
                    file: site.0,
                    pos: site.1,
                },
            ),
        }
        self
    }

    /// A one-line GNU diagnostic: `[FILE:][LINE:COL: ]kind error: message`, the
    /// form editors parse (see `docs/tooling.md`). Falls back gracefully when
    /// the file or position is unknown (e.g. at the REPL). The file is shown as
    /// a relative path when it lives under the cwd, and as an absolute path
    /// otherwise.
    pub fn located(&self) -> String {
        let prefix = match (&self.file, self.pos) {
            (Some(f), Some(p)) => format!("{}:{}:{}: ", display_path(f), p.line, p.col),
            (Some(f), None) => format!("{}: ", display_path(f)),
            (None, Some(p)) => format!("{}:{}: ", p.line, p.col),
            (None, None) => String::new(),
        };
        format!("{}{}", prefix, self)
    }
    pub fn parse(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Parse, message).with_code(error_codes::PARSE_GENERIC)
    }
    pub fn unbound(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unbound, message).with_code(error_codes::UNBOUND_SYMBOL)
    }
    pub fn arity(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Arity, message).with_code(error_codes::ARITY_MISMATCH)
    }
    pub fn type_err(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Type, message).with_code(error_codes::TYPE_MISMATCH)
    }
    /// A self-identifying type error: which operation (`who`), what it `expected`,
    /// and the actual tag + printed form of what arrived. Threads the heap to
    /// render the offending value, e.g. `first: expected number, got string ("x")`.
    pub fn wrong_type(
        heap: &crate::core::heap::Heap,
        who: &str,
        expected: &str,
        got: Value,
    ) -> Self {
        let mut error = Self::type_err(format!(
            "{}: expected {}, got {} ({})",
            who,
            expected,
            crate::core::value::tag(got).name(),
            crate::syntax::printer::print(heap, got),
        ));
        error.rejected_tag = Some(crate::core::value::tag(got));
        error
    }
    pub fn runtime(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Runtime, message).with_code(error_codes::RUNTIME_GENERIC)
    }
    /// Construct the error raised by `(throw value)`, carrying the value. User
    /// throws **don't** carry a code — the user controls the payload shape; if
    /// they want one, they throw a map with `:code` themselves.
    pub fn thrown(value: Value, heap: &crate::core::heap::Heap) -> Self {
        if let Some(rebuilt) = Self::from_error_map(value, heap) {
            return rebuilt;
        }
        LispError(Box::new(LispErrorData {
            kind: ErrorKind::User,
            message: match Self::thrown_headline(value, heap) {
                Some(headline) => ErrorMessage::text(headline),
                None => ErrorMessage::thrown(value, heap),
            },
            trace: Vec::new(),
            control: None,
            payload: Some(value),
            pos: None,
            file: None,
            code: None,
            hint: None,
            rejected_tag: None,
            uncalled: None,
            pos_pinned: false,
        }))
    }

    /// The headline for a thrown `{:kind <keyword> :message <string> …}` map whose kind
    /// is not a built-in one (`:contract`, or a library's own): `contract: <message>`
    /// rather than the whole map printed, which buried the sentence a reader needs among
    /// `:blame`/`:expected`/`:got`. Only the rendering changes — the map stays the
    /// payload, so a `catch` still binds exactly what was thrown.
    fn thrown_headline(value: Value, heap: &crate::core::heap::Heap) -> Option<String> {
        use crate::core::value::symbol_name_ref;
        let Value::Map(map) = value else { return None };
        let keys = error_keys();
        let key = |field: Value| heap.map_get(map, field);
        let Value::Keyword(kind) = key(keys.kind)? else {
            return None;
        };
        let Value::Str(message) = key(keys.message)? else {
            return None;
        };
        Some(format!(
            "{}: {}",
            symbol_name_ref(kind),
            heap.string(message)
        ))
    }

    /// The inverse of [`to_value_map`](Self::to_value_map), for a **rethrow**: when
    /// `(throw e)` is handed the map a `catch` bound for a built-in error, rebuild the
    /// error it describes — kind, message, position, hint, trace — so it renders and
    /// propagates as the original did (`arity error: f: expected 1 argument …` with its
    /// `at` lines) instead of as `error: {:kind :arity, …}`, a printed map. The map
    /// stays the payload, so a later `catch` binds exactly what was thrown (the
    /// "throw shape == catch shape" contract). `finally` (ADR-306) rethrows this way,
    /// which is what made the map dump a defect rather than a curiosity. `None` for
    /// anything that is not a `{:kind <keyword> :message <string> …}` map — a user's
    /// own map with those two keys reads as an error of that kind, which is the
    /// shape's meaning.
    fn from_error_map(value: Value, heap: &crate::core::heap::Heap) -> Option<Self> {
        use crate::core::value::{intern, symbol_name_ref};
        let Value::Map(map) = value else { return None };
        let keys = error_keys();
        let key = |field: Value| heap.map_get(map, field);
        let Value::Keyword(kind_sym) = key(keys.kind)? else {
            return None;
        };
        let kind = match symbol_name_ref(kind_sym) {
            "parse" => ErrorKind::Parse,
            "unbound" => ErrorKind::Unbound,
            "arity" => ErrorKind::Arity,
            "type" => ErrorKind::Type,
            "runtime" => ErrorKind::Runtime,
            "user" => ErrorKind::User,
            // The language's own raises (ADR-501) render as a plain `error: <message>`.
            "error" | "assert" | "match" => ErrorKind::User,
            "interrupted" => ErrorKind::Interrupted,
            _ => return None,
        };
        let Value::Str(message_id) = key(keys.message)? else {
            return None;
        };
        let string_of = |v: Option<Value>| match v {
            Some(Value::Str(id)) => Some(heap.string(id).to_string()),
            _ => None,
        };
        let int_of = |v: Option<Value>| match v {
            Some(Value::Int(n)) => u32::try_from(n).ok(),
            _ => None,
        };
        let pos_of = |line: Option<Value>, col: Option<Value>| {
            Some(Pos {
                line: int_of(line)?,
                col: int_of(col).unwrap_or(0),
            })
        };
        let trace = match key(keys.trace) {
            Some(list) => heap
                .list_to_vec(list)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|frame| {
                    let Value::Map(frame) = frame else {
                        return None;
                    };
                    let field = |field: Value| heap.map_get(frame, field);
                    Some(TraceFrame {
                        name: string_of(field(keys.function)).map(|n| symbol_name_ref(intern(&n))),
                        file: string_of(field(keys.file)).map(|path| source_file(&path)),
                        pos: pos_of(field(keys.line), field(keys.col)),
                    })
                })
                .collect(),
            None => Vec::new(),
        };
        Some(LispError(Box::new(LispErrorData {
            kind,
            message: ErrorMessage::text(heap.string(message_id).to_string()),
            trace,
            control: None,
            payload: Some(value),
            pos: pos_of(key(keys.line), key(keys.col)),
            file: string_of(key(keys.file)),
            code: None,
            hint: string_of(key(keys.hint)),
            rejected_tag: None,
            uncalled: None,
            pos_pinned: false,
        })))
    }

    /// What a `catch` binds for this error — the one rule all three catch sites (the
    /// `%try` builtin, the VM's inline `TryCatch`, the node walker's) share:
    ///
    /// - a user `(throw v)` → `v` verbatim, the "throw shape == catch shape" contract;
    /// - a built-in error → [`to_value_map`](Self::to_value_map)'s structured map;
    /// - a **contract violation** (`E0080`, raised by `%contract-raise`) → the policy's
    ///   own map, enriched with the `:code`, `:file`/`:line`/`:col` and `:trace` every
    ///   built-in error carries. The code is what tells it apart: a user
    ///   `throw` never carries one, so a map a program throws itself — even one of kind
    ///   `:contract` — still comes back exactly as thrown.
    pub fn caught_value(&self, heap: &mut crate::core::heap::Heap) -> Value {
        match self.payload {
            Some(Value::Map(map))
                if self
                    .code
                    .is_some_and(|code| error_codes::raised_map_code(code).is_some()) =>
            {
                let mut located = Vec::with_capacity(5);
                self.push_located_fields(heap, &mut located);
                let mut entries = heap.map_entries(map);
                entries.retain(|(key, _)| {
                    !located.iter().any(|(field, _)| {
                        matches!((field, key), (Value::Keyword(field), Value::Keyword(key)) if field == key)
                    })
                });
                entries.extend(located);
                heap.map_from_pairs(entries)
            }
            Some(value) => value,
            None => self.to_value_map(heap),
        }
    }

    /// Project the structured fields into a Brood map for `catch` consumption.
    /// Shape: `{:kind <keyword> :message <string> [:code <string>]
    /// [:file <string> :line <int> :col <int>] [:hint <string>]}` — every
    /// optional field is omitted when absent, so the agent's pattern match
    /// stays simple. Used by `try_catch` when the error carries no user
    /// payload (i.e. it's a built-in error). See `docs/archive/llm-native.md` §4.
    pub fn to_value_map(&self, heap: &mut crate::core::heap::Heap) -> Value {
        let keys = error_keys();
        // A map the language raised (`%raise`, `%contract-raise`) names its own kind — `:error`,
        // `:assert`, `:match`, `:contract` — so a description (a death reason, `%try-described`)
        // says what the `catch` of the same raise binds, not the rendering kind behind it.
        let raised_kind = match self.payload {
            Some(Value::Map(map))
                if self
                    .code
                    .is_some_and(|code| error_codes::raised_map_code(code).is_some()) =>
            {
                heap.map_get(map, keys.kind)
                    .filter(|kind| matches!(kind, Value::Keyword(_)))
            }
            _ => None,
        };
        let kind_kw = raised_kind
            .unwrap_or_else(|| Value::keyword(crate::core::value::intern(self.kind.tag_name())));
        let msg_str = heap.alloc_string(self.message());
        let mut entries: Vec<(Value, Value)> = Vec::with_capacity(8);
        entries.push((keys.kind, kind_kw));
        entries.push((keys.message, msg_str));
        if let Some(hint) = &self.hint {
            let hint_str = heap.alloc_string(hint);
            entries.push((keys.hint, hint_str));
        }
        self.push_located_fields(heap, &mut entries);
        heap.map_from_pairs(entries)
    }

    /// The fields that say where an error came from — `:code`, `:file`, `:line`, `:col` and
    /// `:trace`, each omitted when absent — onto `entries`: the part of
    /// [`to_value_map`](Self::to_value_map) a [`caught_value`](Self::caught_value) of a raised
    /// map adds to it, built without the rest of the map.
    fn push_located_fields(
        &self,
        heap: &mut crate::core::heap::Heap,
        entries: &mut Vec<(Value, Value)>,
    ) {
        let keys = error_keys();
        if let Some(code) = self.code {
            let code_str = heap.alloc_string(code);
            entries.push((keys.code, code_str));
        }
        if let Some(file) = &self.file {
            let file_str = heap.alloc_string(file);
            entries.push((keys.file, file_str));
        }
        if let Some(pos) = self.pos {
            entries.push((keys.line, Value::int(pos.line as i64)));
            entries.push((keys.col, Value::int(pos.col as i64)));
        }
        if !self.trace.is_empty() {
            // Each entry is a small map `{[:fn <string>] [:file <string>]
            // [:line <int> :col <int>]}` — same omitted-when-absent convention as
            // the outer error map, innermost frame first. Like the fields above,
            // the intermediate values need no rooting: allocation never collects
            // (the GC fires only at eval safepoints, which this never crosses).
            let items: Vec<Value> = self
                .trace
                .iter()
                .map(|frame| {
                    let mut fields: Vec<(Value, Value)> = Vec::with_capacity(4);
                    if let Some(name) = frame.name {
                        let name_str = heap.alloc_string(name);
                        fields.push((keys.function, name_str));
                    }
                    if let Some(file) = &frame.file {
                        let file_str = heap.alloc_string(file);
                        fields.push((keys.file, file_str));
                    }
                    if let Some(pos) = frame.pos {
                        fields.push((keys.line, Value::int(pos.line as i64)));
                        fields.push((keys.col, Value::int(pos.col as i64)));
                    }
                    heap.map_from_pairs(fields)
                })
                .collect();
            let trace_list = heap.list(items);
            entries.push((keys.trace, trace_list));
        }
    }
}

impl fmt::Display for LispError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.kind.label(), self.message())
    }
}

impl std::error::Error for LispError {}

/// The result of evaluating something: a [`Value`](crate::core::value::Value) or a [`LispError`].
pub type LispResult = Result<crate::core::value::Value, LispError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_signal_is_distinct_from_errors() {
        // A suspend rides the error channel but reports as a control signal, so
        // error-handling natives (`%try`, `binding`, `%isolate`) re-raise it.
        let s = LispError::suspend(None);
        assert!(s.is_control());
        assert!(matches!(
            s.control,
            Some(Control::Suspend { deadline: None })
        ));
        // Real errors are never control signals.
        assert!(!LispError::new(ErrorKind::Runtime, "boom").is_control());
        assert!(!LispError::type_err("nope").is_control());
        assert!(!LispError::unbound("x").is_control());
    }

    /// A throw of a value that needs no heap to print defers its message, and the message
    /// reads as the eager rendering did — while the heap lives, and after it is gone, which
    /// is where an uncaught error is reported from. A heap value is still printed when thrown.
    #[test]
    fn a_thrown_immediate_reads_as_printed_after_its_heap_is_gone() {
        use crate::core::value::{intern, sym};
        let mut heap = crate::core::heap::Heap::new();
        let thrown = [
            (Value::int(42), "42"),
            (Value::int(-7), "-7"),
            (Value::float(1.5), "1.5"),
            (Value::keyword(intern("not-found")), ":not-found"),
            (sym("oops"), "oops"),
            (Value::boolean(false), "false"),
            (Value::nil(), "nil"),
        ];
        let mut errors: Vec<(LispError, &str)> = thrown
            .iter()
            .map(|(value, printed)| (LispError::thrown(*value, &heap), *printed))
            .collect();
        for (error, printed) in &errors {
            assert!(
                error.message.deferred.is_some(),
                "{printed} was printed eagerly"
            );
            assert_eq!(error.message(), *printed);
            assert_eq!(
                error.message(),
                crate::syntax::printer::display(&heap, error.payload.unwrap())
            );
        }
        // Debug prints the text, read or not: tests match on it (`format!("{error:?}")`).
        let unread = LispError::thrown(Value::keyword(intern("unread")), &heap);
        assert!(
            format!("{unread:?}").contains(r#"message: ":unread""#),
            "{unread:?}"
        );
        let text = heap.alloc_string("boom");
        // The tag test that decides deferral names the kinds the heap-free printer prints.
        for value in thrown.iter().map(|(value, _)| *value).chain([text]) {
            assert_eq!(
                crate::syntax::printer::prints_without_heap(value),
                crate::syntax::printer::display_immediate(value).is_some(),
                "{value:?}"
            );
        }
        errors.push((LispError::thrown(text, &heap), "boom"));
        drop(heap);
        for (error, printed) in &errors {
            assert_eq!(error.message(), *printed);
            assert_eq!(error.to_string(), format!("error: {printed}"));
            assert_eq!(error.clone().message(), *printed);
            assert!(
                format!("{error:?}").contains(&format!("message: {printed:?}")),
                "{error:?}"
            );
        }
    }

    /// A std file's own text that does not parse stays at that text; a runtime error raised in
    /// std, and a parse error std code raises, move to the program's own code (ADR-740).
    #[test]
    fn a_parse_error_in_std_is_not_relocated_to_the_program() {
        let at_line = |line| Pos { line, col: 7 };
        let parse = LispError::parse("`#` is a dispatch character")
            .with_pos(at_line(36))
            .or_file("std/editor/display.blsp")
            .relocated_out_of_std(Some("src/main.blsp"), Some(at_line(3)));
        assert_eq!(parse.file.as_deref(), Some("std/editor/display.blsp"));
        assert_eq!(parse.pos, Some(at_line(36)));
        let runtime = LispError::runtime("<: expected number")
            .with_pos(at_line(36))
            .or_file("std/editor/display.blsp")
            .relocated_out_of_std(Some("src/main.blsp"), Some(at_line(3)));
        assert_eq!(runtime.file.as_deref(), Some("src/main.blsp"));
        // a parse error std CODE raised — `std/regex.blsp` rejecting the program's pattern —
        // has run std code (a frame in that file), so it moves to the program as `runtime` did
        let mut raised = LispError::parse("regex: {1,99999} repeats more than 1000 times")
            .with_pos(at_line(360))
            .or_file("std/regex.blsp");
        raised.trace.push(TraceFrame {
            name: Some("regex/regex-repeat"),
            file: Some(source_file("std/regex.blsp")),
            pos: Some(at_line(395)),
        });
        let raised = raised.relocated_out_of_std(Some("src/main.blsp"), Some(at_line(3)));
        assert_eq!(raised.file.as_deref(), Some("src/main.blsp"));
        assert_eq!(raised.pos, Some(at_line(3)));
    }
}
