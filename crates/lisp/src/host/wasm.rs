//! WASM component interop (ADR-071/145): the embedded `wasmtime` host.
//!
//! A package ships native code as a **WebAssembly component** — hash-pinned
//! `.wasm` data, never kernel code — and the runtime instantiates it
//! **sandboxed**: linear memory only (it cannot touch the Brood heap or
//! segfault the runtime), deny-by-default capabilities (no WASI wired in this
//! slice — pure compute), and **fuel-metered** calls (a runaway guest traps to
//! a catchable Brood error instead of wedging a scheduler worker).
//!
//! The boundary **marshals, never shares handles** (docs/interop.md): args
//! lower Brood → component values guided by the export's WIT type, results
//! lift back — scalars, strings, lists, tuples, options, records, results.
//! An instance is *mutable state*, so it follows the language's rule for
//! mutable state: an **opaque handle behind primitives** (an int token in
//! this slice), never a `Value` you can `send`. The token is a random 62-bit
//! capability, not a counter — holding it is the authority to use the
//! instance, so a process can only reach an instance it was handed, never one
//! it guessed. An instance is **owned by the process that loaded it** and is
//! closed when that process retires (`close_process_instances`, beside the
//! socket and subprocess sweeps), so a crashed loader cannot strand gigabytes
//! of linear memory for the runtime's life. Calls serialize per instance
//! (a `Store` is single-threaded); different instances run concurrently —
//! including on the ADR-144 offload pool (`%wasm-call` is offload-safe:
//! handle + name + data args all cross as messages).
//!
//! Mechanism only — loading policy (paths, manifests, `use-native` binding)
//! lives in `std/wasm.blsp` and the package manager.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use wasmtime::component::{Component, Func, Linker, ResourceAny, ResourceTable, Type, Val};
use wasmtime::{Config, Engine, ResourceLimiter, Store};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use crate::core::heap::Heap;
use crate::core::value::{self, Value};
use crate::error::{LispError, LispResult};
use crate::host::owned::OwnedTable;

mod lists; // numeric lists by memory copy (ADR-806)

/// Fuel budget per call — generous for real compute (hundreds of millions of
/// abstract ops) while still bounding a runaway guest to well under a second.
const FUEL_PER_CALL: u64 = 2_000_000_000;

/// Per-instance space cap, summed over EVERY linear memory and table the guest
/// owns. Fuel meters *instructions*, not space — without this a component that
/// declares a huge `memory`/`table` or runs one `memory.grow` could OOM the host
/// for ~1 fuel unit. 256 MiB is generous for a codec/parser (the intended use)
/// while keeping one guest from exhausting host RAM; a real consumer that needs
/// more sets it deliberately later.
///
/// **This is a whole-store budget, not a per-memory one, and it must stay that
/// way.** `wasmtime`'s off-the-shelf `StoreLimits::memory_size` applies to each
/// memory *individually* and leaves `table_elements` unlimited, so a component
/// declaring 20 core instances of a 256 MiB memory sailed through it at 5.1 GB
/// RSS, and a single `(table 100000000 funcref)` — never charged at all — at
/// 851 MB. Both are one `%wasm-load` away, and a host OOM is a SIGKILL no Brood
/// `try` can catch. Hence [`GuestBudget`] below rather than `StoreLimits`.
const MAX_GUEST_BYTES: usize = 256 * 1024 * 1024;
/// Cap the source handed to `Component::new` — compiling/validating an
/// arbitrarily large blob is unmetered CPU + memory at load time.
const MAX_COMPONENT_BYTES: usize = 64 * 1024 * 1024;
/// How many compiled components [`COMPILED`] keeps. A caller reloads a handful of
/// distinct components, not hundreds; each entry pins its machine code for as
/// long as it stays cached, so the bound is small.
const COMPILED_CACHE_ENTRIES: usize = 4;
/// How many linear memories / tables one component may own. The byte budget
/// already bounds their total *size*; these bound the per-object bookkeeping
/// (and the multi-GiB virtual reservation wasmtime makes per memory), which the
/// budget cannot see. Far above anything a real component declares — wasmtime's
/// own default is 10 000 each.
const MAX_GUEST_MEMORIES: usize = 128;
const MAX_GUEST_TABLES: usize = 128;
/// wasmtime charges one pointer of host storage per table element.
const TABLE_ELEM_BYTES: usize = std::mem::size_of::<usize>();

/// A whole-store space budget: every memory and table growth in this instance is
/// charged against one [`MAX_GUEST_BYTES`] pot. See that constant for why the
/// stock `StoreLimits` is not enough.
#[derive(Default)]
struct GuestBudget {
    /// Bytes currently charged across all of this store's memories and tables.
    used: usize,
    /// The delta the most recent approval charged, so a growth wasmtime then
    /// fails for its own reasons can be refunded (`*_grow_failed`).
    pending: usize,
}

impl GuestBudget {
    /// Charge a growth from `current` to `desired` bytes; false = deny.
    fn charge(&mut self, current: usize, desired: usize) -> bool {
        // Memories and tables only ever grow, so a `desired < current` callback
        // (which wasmtime does not make today) charges nothing rather than
        // crediting the pot back with bytes it never took.
        let delta = desired.saturating_sub(current);
        if self.used.saturating_add(delta) > MAX_GUEST_BYTES {
            return false;
        }
        self.used += delta;
        self.pending = delta;
        true
    }

    /// Un-charge the last approval (wasmtime calls this only right after the
    /// matching `*_growing` returned true, so `pending` is always the one to
    /// give back).
    fn refund(&mut self) {
        self.used = self.used.saturating_sub(std::mem::take(&mut self.pending));
    }
}

impl ResourceLimiter for GuestBudget {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(self.charge(current, desired))
    }

    fn memory_grow_failed(&mut self, _e: wasmtime::Error) -> wasmtime::Result<()> {
        self.refund();
        Ok(())
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(self.charge(
            current.saturating_mul(TABLE_ELEM_BYTES),
            desired.saturating_mul(TABLE_ELEM_BYTES),
        ))
    }

    fn table_grow_failed(&mut self, _e: wasmtime::Error) -> wasmtime::Result<()> {
        self.refund();
        Ok(())
    }

    fn tables(&self) -> usize {
        MAX_GUEST_TABLES
    }

    fn memories(&self) -> usize {
        MAX_GUEST_MEMORIES
    }
}

/// What a loader grants a guest (ADR-453). WASI is wired into an instance only when its
/// loader passes grants at all; without them a component that imports any of WASI fails to
/// instantiate, which is the deny-by-default ADR-145 shipped. With them the guest gets
/// clocks and randomness, plus exactly what is listed here — and never the network.
#[derive(Default)]
pub struct Grants {
    /// `(host path, guest path, writable)` — each a directory the guest may open files
    /// under, read-only unless `writable`.
    pub dirs: Vec<(String, String, bool)>,
    /// Environment variables the guest sees, and nothing else of the host's.
    pub env: Vec<(String, String)>,
    /// The guest's `argv`.
    pub args: Vec<String>,
    /// The guest's stdout and stderr go to the host's; otherwise they are discarded.
    pub stdio: bool,
}

impl Grants {
    fn context(&self) -> Result<WasiCtx, LispError> {
        let mut builder = WasiCtxBuilder::new();
        for (host, guest, writable) in &self.dirs {
            let perms = if *writable {
                FsPerms::ReadWrite
            } else {
                FsPerms::ReadOnly
            };
            builder
                .preopened_dir(host, guest, perms)
                .map_err(|e| wasm_err("%wasm-load", format!("cannot grant `{host}`: {e:#}")))?;
        }
        builder.envs(&self.env).args(&self.args);
        if self.stdio {
            builder.inherit_stdout().inherit_stderr();
        }
        Ok(builder.build())
    }
}

/// The store's host data: the resource limiter fuel can't provide, and the WASI context —
/// empty, and never linked, for an instance loaded without grants.
struct HostState {
    limits: GuestBudget,
    wasi: WasiCtx,
    table: ResourceTable,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// One callable export, resolved at load: the function and its WIT parameter and result
/// types.
struct Export {
    func: Func,
    params: Box<[Type]>,
    results: Box<[Type]>,
    /// Set when every parameter is a numeric list and the result one or none: the call
    /// copies the lists instead of building a `Val` per element (ADR-806).
    lists: Option<lists::Shape>,
}

struct WasmInst {
    store: Store<HostState>,
    /// Canonical name → export. A top-level function is its own name; a function of an
    /// exported interface is `interface#function` (`brood:sqlite/db#[method]connection.query`).
    exports: HashMap<String, Export>,
    /// The bare `function` of an interface export, when no other export shares it — what a
    /// caller types (`[method]connection.query`).
    aliases: HashMap<String, String>,
    /// The guest resources the host holds (`own<T>` results), by token. A token is
    /// unguessable, like an instance's, and lives only as long as its instance.
    resources: HashMap<u64, ResourceAny>,
}

/// A fresh store with the memory/table limiter armed and `wasi` as its WASI context.
fn new_store(engine: &Engine, wasi: WasiCtx) -> Store<HostState> {
    let mut store = Store::new(
        engine,
        HostState {
            limits: GuestBudget::default(),
            wasi,
            table: ResourceTable::new(),
        },
    );
    store.limiter(|s| &mut s.limits);
    store
}

/// The live instances, indexed by the pid that loaded each one (whose retirement closes
/// it). The owner sits outside the instance's own lock so the retirement sweep never
/// waits on a guest call in flight.
static REGISTRY: LazyLock<Mutex<OwnedTable<Arc<Mutex<WasmInst>>>>> =
    LazyLock::new(|| Mutex::new(OwnedTable::default()));

/// The registry lock, poison-tolerant: a panic while another thread held it
/// must not turn every future wasm op into a hard panic (the "must Err, never
/// panic" bar). The map is plain data, so a poisoned guard is still usable.
fn reg() -> std::sync::MutexGuard<'static, OwnedTable<Arc<Mutex<WasmInst>>>> {
    crate::core::sync::lock(&REGISTRY)
}

/// A fresh, unguessable token: 62 random bits (positive as a Brood int), never 0 and
/// never one `taken` says is live. Sequential ids let any process reach any instance —
/// or any resource of an instance it holds — by counting from 1.
fn fresh_token(who: &str, taken: impl Fn(u64) -> bool) -> Result<u64, LispError> {
    loop {
        let mut raw = [0u8; 8];
        getrandom::fill(&mut raw).map_err(|e| wasm_err(who, e))?;
        let token = u64::from_le_bytes(raw) & ((1u64 << 62) - 1);
        if token != 0 && !taken(token) {
            return Ok(token);
        }
    }
}

/// Lock one instance, poison-tolerant (see [`reg`]).
fn lock_inst(inst: &Arc<Mutex<WasmInst>>) -> std::sync::MutexGuard<'_, WasmInst> {
    crate::core::sync::lock(inst)
}

/// Compiled components, keyed by the BLAKE3 of their source bytes, least
/// recently used first, at most [`COMPILED_CACHE_ENTRIES`].
///
/// `Component::new` compiles the whole component with Cranelift — seconds on a
/// small ARM board — and a caller reloads the same bytes on purpose: to give back
/// linear memory (it never shrinks) and to recover from a trap (a trapped store is
/// poisoned). Only the compiled code is shared. Every load still builds a new
/// `Store`, so the instance's memories, tables, globals and fuel start fresh.
/// The key is a cryptographic hash, not `Hash`: the source is untrusted, and a
/// collision would hand one caller another component's code.
struct CompiledCache {
    entries: VecDeque<([u8; 32], Component)>,
}

impl CompiledCache {
    /// The component compiled from source hashing to `key`, marked most recently used.
    fn get(&mut self, key: &[u8; 32]) -> Option<Component> {
        let position = self
            .entries
            .iter()
            .position(|(entry_key, _)| entry_key == key)?;
        let entry = self.entries.remove(position)?;
        let component = entry.1.clone();
        self.entries.push_back(entry);
        Some(component)
    }

    /// Remember `component` under `key`, evicting the least recently used entry
    /// past the bound. A key already present (two loads of the same bytes compiled
    /// at once) keeps the entry it has.
    fn insert(&mut self, key: [u8; 32], component: Component) {
        if self.entries.iter().any(|(entry_key, _)| *entry_key == key) {
            return;
        }
        while self.entries.len() >= COMPILED_CACHE_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back((key, component));
    }
}

static COMPILED: LazyLock<Mutex<CompiledCache>> = LazyLock::new(|| {
    Mutex::new(CompiledCache {
        entries: VecDeque::with_capacity(COMPILED_CACHE_ENTRIES),
    })
});

/// The compiled form of `source`: from [`COMPILED`] when these exact bytes were
/// compiled before, else compiled now and remembered. A source that fails to
/// compile is not remembered, so it fails the same way every time.
fn compiled_component(engine: &Engine, source: &[u8]) -> Result<Component, LispError> {
    let key = *blake3::hash(source).as_bytes();
    if let Some(component) = crate::core::sync::lock(&COMPILED).get(&key) {
        return Ok(component);
    }
    // Compile outside the lock: it takes seconds, and a load of some other
    // component must not wait behind it.
    let component = Component::new(engine, source).map_err(|e| wasm_err("%wasm-load", e))?;
    crate::core::sync::lock(&COMPILED).insert(key, component.clone());
    Ok(component)
}

/// The shared engine: fuel metering on, Cranelift, built once.
fn engine() -> &'static Engine {
    static E: OnceLock<Engine> = OnceLock::new();
    E.get_or_init(|| {
        let mut cfg = Config::new();
        cfg.consume_fuel(true);
        // Never RESERVE more address space for one linear memory than the whole store is
        // ever allowed to use. wasmtime's default is a 4 GiB reservation per memory (so
        // a bounds check is a guard-page fault rather than a branch), which is free on a
        // machine with unlimited address space and fatal on one without: a component with
        // eight small memories asked for 32 GiB of `mmap` and was DENIED — reported to
        // Brood as the sandbox refusing a module it is documented to allow. That is how
        // `tests/wasm_sandbox_limits_test.blsp` came to be listed in CLAUDE.md as a test
        // that "fails under the address-space cap", i.e. a standing exception that would
        // have hidden a real sandbox regression.
        //
        // `MAX_GUEST_BYTES` is the honest bound: `GuestBudget` denies any growth past it,
        // summed over every memory, so a reservation larger than that can never be used.
        // Memories stay movable (the wasmtime default), so a guest that grows within the
        // budget is reallocated rather than trapped.
        cfg.memory_reservation(MAX_GUEST_BYTES as u64);
        Engine::new(&cfg).expect("wasm engine")
    })
}

/// A wasmtime failure as a catchable Brood error.
///
/// The **alternate** formatter is deliberate: `wasmtime::Error` is an
/// `anyhow::Error`, whose plain `Display` prints only the outermost context —
/// for a trap that is the useless `"error while executing at wasm backtrace: …"`,
/// with the actual cause (`all fuel consumed by WebAssembly`, `wasm trap: call
/// stack exhausted`, `out of bounds memory access`) hidden one link down the
/// source chain. `{e:#}` walks the chain, so a Brood `catch` can tell a runaway
/// guest apart from a buggy one.
fn wasm_err(who: &str, e: impl std::fmt::Display) -> LispError {
    LispError::runtime(format!("{who}: {e}"))
}

fn trap_err(who: &str, e: wasmtime::Error) -> LispError {
    LispError::runtime(format!("{who}: {e:#}"))
}

/// Instantiate a component from source bytes (a compiled `.wasm` component or
/// WAT text — `wasmtime` accepts both), owned by process `owner`. Returns the
/// registry token. The compiled code comes from [`COMPILED`] when these bytes
/// were loaded before; the instance and its store are always new. With `grants`,
/// WASI preview 2 is linked and the guest sees what they list (see [`Grants`]).
pub fn load(src: &[u8], owner: u64, grants: Option<&Grants>) -> Result<u64, LispError> {
    if src.len() > MAX_COMPONENT_BYTES {
        return Err(wasm_err(
            "%wasm-load",
            format!(
                "component is {} bytes, over the {MAX_COMPONENT_BYTES}-byte load cap",
                src.len()
            ),
        ));
    }
    let engine = engine();
    let component = compiled_component(engine, src)?;
    let wasi = match grants {
        Some(grants) => grants.context()?,
        None => WasiCtx::builder().build(),
    };
    let mut store = new_store(engine, wasi);
    // Instantiation may run start functions — meter it like a call.
    store
        .set_fuel(FUEL_PER_CALL)
        .map_err(|e| wasm_err("%wasm-load", e))?;
    let mut linker: Linker<HostState> = Linker::new(engine);
    if grants.is_some() {
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|e| wasm_err("%wasm-load", format!("{e:#}")))?;
    }
    let instance = linker
        .instantiate(&mut store, &component)
        .map_err(|e| trap_err("%wasm-load", e))?;
    // Resolve every function export now — top-level, and one level into each exported
    // interface: types via the component type, callables via the instance.
    use wasmtime::component::types::ComponentItem;
    let mut found: Vec<(
        Option<String>,
        String,
        wasmtime::component::types::ComponentFunc,
    )> = Vec::new();
    for (name, item) in component.component_type().exports(engine) {
        match item.ty {
            ComponentItem::ComponentFunc(func) => found.push((None, name.to_string(), func)),
            ComponentItem::ComponentInstance(interface) => {
                for (function, inner) in interface.exports(engine) {
                    if let ComponentItem::ComponentFunc(func) = inner.ty {
                        found.push((Some(name.to_string()), function.to_string(), func));
                    }
                }
            }
            _ => {}
        }
    }
    let mut exports = HashMap::new();
    let mut bare_counts: HashMap<String, usize> = HashMap::new();
    for (interface, function, signature) in found {
        let (key, func) = match &interface {
            None => (
                function.clone(),
                instance.get_func(&mut store, function.as_str()),
            ),
            Some(interface) => {
                let func = instance
                    .get_export_index(&mut store, None, interface)
                    .and_then(|index| {
                        instance.get_export_index(&mut store, Some(&index), &function)
                    })
                    .and_then(|index| instance.get_func(&mut store, index));
                *bare_counts.entry(function.clone()).or_default() += 1;
                (format!("{interface}#{function}"), func)
            }
        };
        if let Some(func) = func {
            let params: Box<[Type]> = signature.params().map(|(_, ty)| ty).collect();
            let results: Box<[Type]> = signature.results().collect();
            let lists = crate::diagnostics::debug_flags::wasm_fast_lists()
                .then(|| lists::Shape::of(&params, &results))
                .flatten();
            let export = Export {
                func,
                params,
                results,
                lists,
            };
            exports.insert(key, export);
        }
    }
    let aliases = exports
        .keys()
        .filter_map(|key| {
            let (_, bare) = key.split_once('#')?;
            (bare_counts.get(bare) == Some(&1) && !exports.contains_key(bare))
                .then(|| (bare.to_string(), key.clone()))
        })
        .collect();
    let mut registry = reg();
    let id = fresh_token("%wasm-load", |token| registry.contains_key(&token))?;
    let inst = WasmInst {
        store,
        exports,
        aliases,
        resources: HashMap::new(),
    };
    registry.insert(id, owner, Arc::new(Mutex::new(inst)));
    Ok(id)
}

/// The exported functions of instance `id`: `(name, arity)` pairs, by canonical name —
/// an interface's function as `interface#function`.
pub fn exports(id: u64) -> Result<Vec<(String, usize)>, LispError> {
    let inst = instance("%wasm-exports", id)?;
    let inst = lock_inst(&inst);
    let mut out: Vec<(String, usize)> = inst
        .exports
        .iter()
        .map(|(name, export)| (name.clone(), export.params.len()))
        .collect();
    out.sort();
    Ok(out)
}

/// Drop instance `id` (idempotent). The store — and everything the guest
/// owns — is freed when the last in-flight call releases it.
pub fn close(id: u64) {
    reg().remove(&id);
}

/// Drop guest resource `token` of instance `id`, running the guest's destructor. True if
/// the instance held it, false if it was already dropped or moved into the guest.
pub fn release(id: u64, token: u64) -> Result<bool, LispError> {
    let inst = instance("%wasm-release", id)?;
    let mut inst = lock_inst(&inst);
    let inst = &mut *inst;
    let Some(resource) = inst.resources.remove(&token) else {
        return Ok(false);
    };
    // A destructor is guest code: meter it like a call.
    inst.store
        .set_fuel(FUEL_PER_CALL)
        .map_err(|e| wasm_err("%wasm-release", e))?;
    resource
        .resource_drop(&mut inst.store)
        .map_err(|e| trap_err("%wasm-release", e))?;
    Ok(true)
}

/// Close every instance process `pid` still owns — called from the scheduler's
/// retirement path beside `net::close_process_sockets`, the same
/// resource-dies-with-its-owner rule. Without it an instance outlived its loader for
/// the runtime's life: twenty processes that each loaded a 3200-page memory and died
/// left 10 GB of address space mapped. A no-op for a process that closed its own.
pub fn close_process_instances(pid: u64) {
    // Drop the entries outside the registry lock: the last `Arc` frees a whole store.
    let closed = reg().remove_owned_by(pid);
    drop(closed);
}

/// Look up instance `id`. `who` is the *calling* primitive, so a stale handle
/// handed to `%wasm-exports` doesn't report itself as a `%wasm-call` failure.
fn instance(who: &str, id: u64) -> Result<Arc<Mutex<WasmInst>>, LispError> {
    reg().get(&id).cloned().ok_or_else(|| {
        LispError::runtime(format!("{who}: no such wasm instance (already closed?)"))
    })
}

/// Call export `name` of instance `id` — its canonical name, or an interface function's
/// bare name when that is unambiguous. Marshals `args` by the export's WIT
/// parameter types, refuels, calls, lifts the results. One call at a time per
/// instance (the store is single-threaded); a trap — including out-of-fuel —
/// is a catchable error.
pub fn call(heap: &mut Heap, id: u64, name: &str, args: &[Value]) -> LispResult {
    let inst = instance("%wasm-call", id)?;
    let mut inst = lock_inst(&inst);
    let inst = &mut *inst;
    let key = inst.aliases.get(name).map(String::as_str).unwrap_or(name);
    let (func, param_tys, result_count, lists) = match inst.exports.get(key) {
        Some(export) => (
            export.func,
            export.params.clone(),
            export.results.len(),
            export.lists.clone(),
        ),
        None => {
            return Err(LispError::runtime(format!(
                "%wasm-call: no export `{name}` in this component (see %wasm-exports)"
            )));
        }
    };
    if args.len() != param_tys.len() {
        return Err(LispError::runtime(format!(
            "%wasm-call: `{name}` takes {} argument(s), got {}",
            param_tys.len(),
            args.len()
        )));
    }
    if let Some(shape) = lists {
        let store = &mut inst.store;
        store
            .set_fuel(FUEL_PER_CALL)
            .map_err(|e| wasm_err("%wasm-call", e))?;
        return lists::call(heap, store, func, &shape, name, args);
    }
    let mut boundary = Boundary {
        resources: &mut inst.resources,
        moved: Vec::new(),
    };
    let mut lowered = Vec::with_capacity(args.len());
    for (v, t) in args.iter().zip(param_tys.iter()) {
        lowered.push(lower(heap, name, *v, t, &mut boundary)?);
    }
    // An `own<T>` argument belongs to the guest from here, whether or not the call
    // succeeds: a trapped store is poisoned and holds nothing the host can drop.
    for token in std::mem::take(&mut boundary.moved) {
        boundary.resources.remove(&token);
    }
    let store = &mut inst.store;
    store
        .set_fuel(FUEL_PER_CALL)
        .map_err(|e| wasm_err("%wasm-call", e))?;
    let mut results = vec![Val::Bool(false); result_count];
    func.call(&mut *store, &lowered, &mut results)
        .map_err(|e| trap_err(&format!("%wasm-call `{name}`"), e))?;
    match results.len() {
        0 => Ok(Value::nil()),
        1 => lift(heap, name, &results[0], &mut boundary),
        _ => {
            let vals: Result<Vec<Value>, LispError> = results
                .iter()
                .map(|r| lift(heap, name, r, &mut boundary))
                .collect();
            Ok(heap.alloc_vector(vals?))
        }
    }
}

/// What a call's marshalling needs beyond the heap: the instance's resource table, to turn
/// a token into the guest resource it names and a returned resource into a token, and the
/// tokens of `own<T>` arguments, which move into the guest.
struct Boundary<'a> {
    resources: &'a mut HashMap<u64, ResourceAny>,
    moved: Vec<u64>,
}

impl Boundary<'_> {
    fn resource(&self, heap: &Heap, who: &str, v: Value) -> Result<ResourceAny, LispError> {
        let token = int_arg(heap, who, v)? as u64;
        self.resources.get(&token).copied().ok_or_else(|| {
            LispError::runtime(format!(
                "{who}: no such resource {token} in this instance (released, or moved into the guest?)"
            ))
        })
    }

    fn hold(&mut self, who: &str, resource: ResourceAny) -> LispResult {
        let resources = &*self.resources;
        let token = fresh_token(who, |token| resources.contains_key(&token))?;
        self.resources.insert(token, resource);
        Ok(Value::Int(token as i64))
    }
}

fn int_arg(heap: &Heap, who: &str, v: Value) -> Result<i64, LispError> {
    match v {
        Value::Int(n) => Ok(n),
        other => Err(LispError::wrong_type(heap, who, "integer", other)),
    }
}

fn range_err(who: &str, ty: &str, n: i64) -> LispError {
    LispError::runtime(format!(
        "{who}: {n} does not fit the component's `{ty}` parameter"
    ))
}

/// Lower one Brood value to a component value of the expected WIT type.
fn lower(
    heap: &mut Heap,
    who: &str,
    v: Value,
    ty: &Type,
    boundary: &mut Boundary,
) -> Result<Val, LispError> {
    Ok(match ty {
        Type::Bool => Val::Bool(!matches!(v, Value::Nil | Value::Bool(false))),
        Type::S8 => {
            let n = int_arg(heap, who, v)?;
            Val::S8(i8::try_from(n).map_err(|_| range_err(who, "s8", n))?)
        }
        Type::U8 => {
            let n = int_arg(heap, who, v)?;
            Val::U8(u8::try_from(n).map_err(|_| range_err(who, "u8", n))?)
        }
        Type::S16 => {
            let n = int_arg(heap, who, v)?;
            Val::S16(i16::try_from(n).map_err(|_| range_err(who, "s16", n))?)
        }
        Type::U16 => {
            let n = int_arg(heap, who, v)?;
            Val::U16(u16::try_from(n).map_err(|_| range_err(who, "u16", n))?)
        }
        Type::S32 => {
            let n = int_arg(heap, who, v)?;
            Val::S32(i32::try_from(n).map_err(|_| range_err(who, "s32", n))?)
        }
        Type::U32 => {
            let n = int_arg(heap, who, v)?;
            Val::U32(u32::try_from(n).map_err(|_| range_err(who, "u32", n))?)
        }
        Type::S64 => Val::S64(int_arg(heap, who, v)?),
        Type::U64 => {
            let n = int_arg(heap, who, v)?;
            Val::U64(u64::try_from(n).map_err(|_| range_err(who, "u64", n))?)
        }
        Type::Float32 => Val::Float32(number_arg(heap, who, v)? as f32),
        Type::Float64 => Val::Float64(number_arg(heap, who, v)?),
        Type::Char => match v {
            Value::Str(id) => {
                let s = heap.string(id).to_string();
                let mut chars = s.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => Val::Char(c),
                    _ => {
                        return Err(LispError::runtime(format!(
                            "{who}: a `char` parameter takes a 1-character string"
                        )));
                    }
                }
            }
            other => return Err(LispError::wrong_type(heap, who, "1-char string", other)),
        },
        Type::String => match v {
            Value::Str(id) => Val::String(heap.string(id).to_string()),
            other => return Err(LispError::wrong_type(heap, who, "string", other)),
        },
        Type::List(l) => {
            let elem = l.ty();
            // Fast path: a `list<u8>` parameter accepts a Brood `bytes` value directly
            // (the byte-oriented calls — hashing, compression, codecs, binary parsing —
            // pass bytes, not an int vector). Lower each octet to `u8` in one pass; a
            // vector/list of ints still lowers via the generic path below.
            if matches!(elem, Type::U8)
                && let Value::Bytes(id) = v
            {
                let out = heap
                    .bytes(id)
                    .as_bytes()
                    .iter()
                    .map(|&b| Val::U8(b))
                    .collect();
                return Ok(Val::List(out));
            }
            // A numeric list takes the one shape every native boundary takes for numbers
            // (`host::numbers`): nested vectors flatten one level, as on the copying path.
            let items = if matches!(elem, Type::Float64 | Type::Float32 | Type::S32 | Type::U32) {
                crate::host::numbers::flat_items(heap, who, v)?
            } else {
                seq_items(heap, who, v)?
            };
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(lower(heap, who, item, &elem, boundary)?);
            }
            Val::List(out)
        }
        Type::Tuple(t) => {
            let tys: Vec<Type> = t.types().collect();
            let items = seq_items(heap, who, v)?;
            if items.len() != tys.len() {
                return Err(LispError::runtime(format!(
                    "{who}: a {}-tuple parameter got {} element(s)",
                    tys.len(),
                    items.len()
                )));
            }
            let mut out = Vec::with_capacity(tys.len());
            for (item, t) in items.into_iter().zip(tys.iter()) {
                out.push(lower(heap, who, item, t, boundary)?);
            }
            Val::Tuple(out)
        }
        Type::Option(o) => {
            // `option<option<T>>` is ambiguous through Brood: `nil` is the only
            // "none", so an outer None and an inner None collapse. Reject it
            // rather than silently mis-marshal (a `some(none)` would be
            // unreachable). A caller that needs it should use a `result`/variant.
            if matches!(o.ty(), Type::Option(_)) {
                return Err(LispError::runtime(format!(
                    "{who}: nested `option<option<…>>` is not representable (nil is the only \
                     none, so the two levels collapse) — use a result/variant"
                )));
            }
            match v {
                Value::Nil => Val::Option(None),
                some => Val::Option(Some(Box::new(lower(heap, who, some, &o.ty(), boundary)?))),
            }
        }
        // The three named shapes, each spelled the way `lift` hands it back, so a value a
        // component returned can be passed back in: an enum is a keyword, a variant a
        // tagged vector (`[:case payload]`, or `[:case]` / `:case` without a payload), a
        // record a map keyed by keywords.
        Type::Enum(e) => {
            let name = keyword_arg(heap, who, "enum", v)?;
            if !e.names().any(|n| n == name) {
                return Err(LispError::runtime(format!(
                    "{who}: :{name} is not a case of this enum ({})",
                    e.names().collect::<Vec<_>>().join(", ")
                )));
            }
            Val::Enum(name.to_string())
        }
        Type::Variant(variant) => {
            let (tag, payload) = match v {
                Value::Keyword(_) => (v, None),
                _ => {
                    let items = seq_items(heap, who, v)?;
                    match items.as_slice() {
                        [tag] => (*tag, None),
                        [tag, payload] => (*tag, Some(*payload)),
                        _ => {
                            return Err(LispError::runtime(format!(
                                "{who}: a variant is [:case payload], [:case] or :case"
                            )));
                        }
                    }
                }
            };
            let name = keyword_arg(heap, who, "variant case", tag)?;
            let Some(case) = variant.cases().find(|c| c.name == name) else {
                return Err(LispError::runtime(format!(
                    "{who}: :{name} is not a case of this variant ({})",
                    variant
                        .cases()
                        .map(|c| c.name)
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            };
            let lowered = match (&case.ty, payload) {
                (Some(ty), Some(p)) => Some(Box::new(lower(heap, who, p, ty, boundary)?)),
                (None, None) => None,
                (Some(_), None) => {
                    return Err(LispError::runtime(format!(
                        "{who}: variant case :{name} takes a payload"
                    )));
                }
                (None, Some(_)) => {
                    return Err(LispError::runtime(format!(
                        "{who}: variant case :{name} takes no payload"
                    )));
                }
            };
            Val::Variant(name.to_string(), lowered)
        }
        Type::Record(record) => {
            let Value::Map(map) = v else {
                return Err(LispError::wrong_type(heap, who, "map (a WIT record)", v));
            };
            let mut fields = Vec::new();
            for field in record.fields() {
                let key = Value::Keyword(value::intern(field.name));
                let field_value = match (heap.map_get(map, key), &field.ty) {
                    (Some(found), ty) => lower(heap, who, found, ty, boundary)?,
                    (None, Type::Option(_)) => Val::Option(None),
                    (None, _) => {
                        return Err(LispError::runtime(format!(
                            "{who}: the record is missing :{}",
                            field.name
                        )));
                    }
                };
                fields.push((field.name.to_string(), field_value));
            }
            Val::Record(fields)
        }
        // A resource is passed by its token. A borrow lends it for the call; an owned one
        // moves into the guest, so its token stops naming anything once the call is made.
        Type::Borrow(_) => Val::Resource(boundary.resource(heap, who, v)?),
        Type::Own(_) => {
            let resource = boundary.resource(heap, who, v)?;
            boundary.moved.push(int_arg(heap, who, v)? as u64);
            Val::Resource(resource)
        }
        other => {
            return Err(LispError::runtime(format!(
                "{who}: unsupported WIT parameter type {other:?} (this slice marshals \
                 scalars, strings, lists, tuples, options, enums, variants, records and \
                 resources)"
            )));
        }
    })
}

/// The name of a keyword argument, for an enum or variant case.
fn keyword_arg(heap: &Heap, who: &str, what: &str, v: Value) -> Result<&'static str, LispError> {
    match v {
        Value::Keyword(k) => Ok(value::symbol_name_ref(k)),
        other => Err(LispError::wrong_type(
            heap,
            who,
            &format!("keyword ({what})"),
            other,
        )),
    }
}

fn number_arg(heap: &Heap, who: &str, v: Value) -> Result<f64, LispError> {
    match v {
        Value::Int(n) => Ok(n as f64),
        Value::Float(f) => Ok(f),
        other => Err(LispError::wrong_type(heap, who, "number", other)),
    }
}

/// Lift one component value back to Brood.
fn lift(heap: &mut Heap, who: &str, v: &Val, boundary: &mut Boundary) -> LispResult {
    Ok(match v {
        Val::Bool(b) => Value::Bool(*b),
        Val::S8(n) => Value::Int(*n as i64),
        Val::U8(n) => Value::Int(*n as i64),
        Val::S16(n) => Value::Int(*n as i64),
        Val::U16(n) => Value::Int(*n as i64),
        Val::S32(n) => Value::Int(*n as i64),
        Val::U32(n) => Value::Int(*n as i64),
        Val::S64(n) => Value::Int(*n),
        Val::U64(n) => match i64::try_from(*n) {
            Ok(n) => Value::Int(n),
            Err(_) => {
                return Err(LispError::runtime(format!(
                    "{who}: a u64 result ({n}) exceeds the integer range"
                )));
            }
        },
        Val::Float32(f) => Value::Float(*f as f64),
        Val::Float64(f) => Value::Float(*f),
        Val::Char(c) => heap.alloc_string(&c.to_string()),
        Val::String(s) => heap.alloc_string(s),
        // A `list<u8>` result lifts to a Brood `bytes` value — the byte-oriented
        // return (a hash, compressed output, an encoded frame). Detected from the
        // element vals (all `u8`), so no result-type threading is needed. An EMPTY
        // list is ambiguous (`list<u8>` vs `list<s32>` both lower to `[]`), so it
        // stays an empty vector; a caller needing empty bytes builds one explicitly.
        Val::List(items) if !items.is_empty() && items.iter().all(|i| matches!(i, Val::U8(_))) => {
            let bytes: Vec<u8> = items
                .iter()
                .map(|i| match i {
                    Val::U8(b) => *b,
                    _ => unreachable!("guarded all-u8 above"),
                })
                .collect();
            heap.alloc_bytes(crate::core::blob::SharedBlob::new(&bytes))
        }
        Val::List(items) | Val::Tuple(items) => {
            let vals: Result<Vec<Value>, LispError> =
                items.iter().map(|i| lift(heap, who, i, boundary)).collect();
            heap.alloc_vector(vals?)
        }
        Val::Option(o) => match o {
            None => Value::nil(),
            Some(inner) => lift(heap, who, inner, boundary)?,
        },
        Val::Result(r) => match r {
            Ok(ok) => match ok {
                None => Value::nil(),
                Some(inner) => lift(heap, who, inner, boundary)?,
            },
            Err(err) => {
                let payload = match err {
                    None => Value::nil(),
                    Some(inner) => lift(heap, who, inner, boundary)?,
                };
                let msg = crate::syntax::printer::print(heap, payload);
                return Err(LispError::runtime(format!(
                    "{who}: the component returned an error: {msg}"
                )));
            }
        },
        Val::Enum(name) => Value::Keyword(value::intern(name)),
        Val::Record(fields) => {
            let mut pairs = Vec::with_capacity(fields.len());
            for (k, fv) in fields {
                let key = Value::Keyword(value::intern(k));
                pairs.push((key, lift(heap, who, fv, boundary)?));
            }
            heap.map_from_pairs(pairs)
        }
        Val::Variant(name, payload) => {
            let tag = Value::Keyword(value::intern(name));
            match payload {
                None => heap.alloc_vector(vec![tag]),
                Some(inner) => {
                    let p = lift(heap, who, inner, boundary)?;
                    heap.alloc_vector2(tag, p)
                }
            }
        }
        // An `own<T>` the guest hands back: the host holds it under a fresh token until
        // `%wasm-release`, or until it is passed back as an `own<T>` argument.
        Val::Resource(resource) => boundary.hold(who, *resource)?,
        other => {
            return Err(LispError::runtime(format!(
                "{who}: unsupported WIT result type {other:?} in this slice"
            )));
        }
    })
}

/// The items of a vector or proper list — the sequence shapes a WIT `list`
/// parameter accepts.
fn seq_items(heap: &Heap, who: &str, v: Value) -> Result<Vec<Value>, LispError> {
    match v {
        Value::Nil => Ok(Vec::new()),
        Value::Vector(id) => Ok(heap.vector(id).to_vec()),
        Value::Pair(_) => {
            let mut out = Vec::new();
            let mut cur = v;
            loop {
                match cur {
                    Value::Pair(id) => {
                        let cell = heap.pair(id);
                        let (car, cdr) = (cell.0, cell.1);
                        out.push(car);
                        cur = cdr;
                    }
                    Value::Nil => break,
                    other => {
                        return Err(LispError::wrong_type(
                            heap,
                            who,
                            "proper list or vector",
                            other,
                        ));
                    }
                }
            }
            Ok(out)
        }
        other => Err(LispError::wrong_type(heap, who, "list or vector", other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A component whose `bump` counts calls in a global AND in linear memory,
    /// returning `global + 1000 * memory-word` — so a first call on a fresh
    /// instance is 1001 and anything else means state leaked between instances.
    const COUNTER_WAT: &str = r#"(component
      (core module $m
        (memory 1)
        (global $count (mut i32) (i32.const 0))
        (func (export "bump") (result i32)
          (global.set $count (i32.add (global.get $count) (i32.const 1)))
          (i32.store (i32.const 0) (i32.add (i32.load (i32.const 0)) (i32.const 1)))
          (i32.add (global.get $count) (i32.mul (i32.load (i32.const 0)) (i32.const 1000)))))
      (core instance $i (instantiate $m))
      (func $bump (result s32) (canon lift (core func $i "bump")))
      (export "bump" (func $bump)))"#;

    /// A distinct, trivially valid component per `index` (the export name differs).
    fn numbered_wat(index: usize) -> String {
        format!(
            r#"(component
              (core module $m (func (export "f") (result i32) i32.const {index}))
              (core instance $i (instantiate $m))
              (func $f (result s32) (canon lift (core func $i "f")))
              (export "f{index}" (func $f)))"#
        )
    }

    fn bump(id: u64) -> i32 {
        let instance = instance("test", id).expect("live instance");
        let mut instance = lock_inst(&instance);
        let instance = &mut *instance;
        let func = instance.exports.get("bump").expect("bump export").func;
        instance.store.set_fuel(FUEL_PER_CALL).expect("fuel");
        let mut results = [Val::Bool(false)];
        func.call(&mut instance.store, &[], &mut results)
            .expect("bump call");
        match results[0] {
            Val::S32(value) => value,
            ref other => panic!("bump returned {other:?}"),
        }
    }

    fn cache_holds(source: &[u8]) -> bool {
        let key = *blake3::hash(source).as_bytes();
        crate::core::sync::lock(&COMPILED)
            .entries
            .iter()
            .any(|(entry_key, _)| *entry_key == key)
    }

    /// `twice(xs: list<float64>) -> list<float64>` beside a scalar export.
    const LISTS_WAT: &str = r#"(component
      (core module $m
        (memory (export "mem") 1)
        (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 1024)
        (func (export "twice") (param i32 i32) (result i32) i32.const 16)
        (func (export "one") (result i32) i32.const 1))
      (core instance $i (instantiate $m))
      (func $twice (param "xs" (list float64)) (result (list float64))
        (canon lift (core func $i "twice") (memory (core memory $i "mem"))
          (realloc (core func $i "realloc"))))
      (func $one (result s32) (canon lift (core func $i "one")))
      (export "twice" (func $twice))
      (export "one" (func $one)))"#;

    /// Numeric lists cross by copy (ADR-806): a list-of-floats export is given the copy's
    /// shape at load, which is what `call` takes the fast path on, and a scalar one is not.
    /// This is the check that the fast path is TAKEN; `cli/tests/wasm_fast_lists.rs` checks
    /// that it answers as the general path does. (That test once asked the copy to run 3x
    /// faster instead: 13x on a desktop, 2.93x on a shared CI runner, a red on an unrelated
    /// branch.)
    #[test]
    fn a_numeric_list_export_takes_the_copy_and_a_scalar_one_does_not() {
        if !crate::diagnostics::debug_flags::wasm_fast_lists() {
            return; // BROOD_NO_WASM_FAST_LISTS asks for the general path
        }
        let id = load(LISTS_WAT.as_bytes(), 0, None).expect("load");
        let instance = instance("test", id).expect("live instance");
        let instance = lock_inst(&instance);
        assert!(
            instance
                .exports
                .get("twice")
                .expect("twice")
                .lists
                .is_some(),
            "list<float64> -> list<float64> was not given the copy's shape"
        );
        assert!(instance.exports.get("one").expect("one").lists.is_none());
        drop(instance);
        close(id);
    }

    #[test]
    fn reloading_the_same_source_reuses_the_compiled_component_but_not_its_state() {
        let source = COUNTER_WAT.as_bytes();
        let first = load(source, 0, None).expect("first load");
        assert_eq!(bump(first), 1001);
        assert_eq!(bump(first), 2002);
        let second = load(source, 0, None).expect("second load");
        assert_ne!(first, second);
        // A fresh store: the global and the linear memory both start over.
        assert_eq!(bump(second), 1001);
        // And the first instance is untouched by the second.
        assert_eq!(bump(first), 3003);
        close(first);
        close(second);
    }

    #[test]
    fn a_source_that_fails_to_compile_is_not_cached_and_fails_again() {
        let source = b"(component (bogus";
        assert!(load(source, 0, None).is_err());
        assert!(!cache_holds(source));
        assert!(load(source, 0, None).is_err());
    }

    #[test]
    fn the_cache_is_bounded_and_evicts_the_least_recently_used() {
        let engine = engine();
        let component = Component::new(engine, numbered_wat(0)).expect("compile");
        let mut cache = CompiledCache {
            entries: VecDeque::new(),
        };
        let key = |index: u8| [index; 32];
        for index in 0..COMPILED_CACHE_ENTRIES as u8 {
            cache.insert(key(index), component.clone());
        }
        // Touch the oldest, so the next insert evicts the second-oldest instead.
        assert!(cache.get(&key(0)).is_some());
        cache.insert(key(100), component.clone());
        assert_eq!(cache.entries.len(), COMPILED_CACHE_ENTRIES);
        assert!(cache.get(&key(0)).is_some());
        assert!(cache.get(&key(1)).is_none());
        assert!(cache.get(&key(100)).is_some());
        // Inserting a key already present keeps one entry for it.
        cache.insert(key(100), component);
        assert_eq!(cache.entries.len(), COMPILED_CACHE_ENTRIES);
    }

    #[test]
    fn distinct_sources_past_the_bound_still_load() {
        let mut ids = Vec::new();
        for index in 0..COMPILED_CACHE_ENTRIES + 2 {
            ids.push(load(numbered_wat(index).as_bytes(), 0, None).expect("load"));
        }
        assert!(crate::core::sync::lock(&COMPILED).entries.len() <= COMPILED_CACHE_ENTRIES);
        for id in ids {
            close(id);
        }
    }
}
