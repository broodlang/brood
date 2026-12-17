//! Native numeric kernels through one narrow C ABI (ADR-807, feature `native-kernels`).
//!
//! A project's hot numeric code — b3d's skeleton pass, ~5 600 floats each way — can live in a
//! C-ABI library the PROJECT builds from its own tree, and be called as
//!
//! ```c
//! int32_t name(const double *in, size_t in_count, double *out, size_t out_count);
//! ```
//!
//! No Brood value crosses: the kernel reads `in_count` doubles and writes `out_count`, so it
//! needs nothing of `Value`, the heap or the GC, and nothing it does can corrupt them except
//! by writing outside `out` — which is what any native code can do, and why the two defences
//! below exist. A nonzero return is the kernel's own error code, raised as a Brood error.
//!
//! What it is not (docs/interop.md keeps WASM as THE extension ABI): it loads a library from a
//! fetched package — a path under a `_deps` directory — only when the caller names that package
//! as allowed, which `native/open` does from the project's own `:native-from` (ADR-991) — and it
//! has no callbacks, handles, strings or
//! structs: two arrays of doubles, which is all a kernel needs and all this can get wrong.
//!
//! The defences are the grammar libraries' (ADR-660), minus vetting, which has no corpus to run
//! for a kernel — only the package knows its valid inputs:
//!
//! - **Attribution.** Every call is bracketed by a [`crate::cli_support::ForeignCode`] mark
//!   naming the library, so the fatal-signal record names it (` :kernel {…}`), and the handler
//!   writes its quarantine in the same breath.
//! - **Quarantine.** Kept by the library's SHA-256 under
//!   `$XDG_STATE_HOME/brood/kernel-verdicts`. A quarantined library is refused at load and
//!   says why; new bytes (a rebuilt kernel) are a new library. `native/forget` clears one.
//!
//! A loaded library is an opaque int token owned by the process that opened it, closed with
//! it (`close_process_kernels`), as a WASM instance is. A call is offload-safe — token, name
//! and numbers in, numbers out — so a long one runs on the ADR-144 pool.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use crate::error::LispError;
use crate::host::owned::OwnedTable;

/// The one kernel signature.
type KernelFn = unsafe extern "C" fn(*const f64, usize, *mut f64, usize) -> i32;

/// The same signature writing BYTES (ADR-807 amended): `int32_t name(const double *in, size_t
/// in_count, uint8_t *out, size_t out_count)`, for a kernel whose answer is an image or other
/// bytes, which as doubles cost more to turn into Brood values than to compute (a 256 × 128
/// RGBA map: 131k doubles, tens of milliseconds, where the kernel takes well under one).
type BytesKernelFn = unsafe extern "C" fn(*const f64, usize, *mut u8, usize) -> i32;

/// The most doubles one call may ask for back: 1 GiB of output. A count past it is a
/// mistake in the caller, refused before the allocation rather than an OOM.
const MAX_OUT_COUNT: usize = 1 << 27;

struct Kernel {
    library: libloading::Library,
    /// The crash mark of this library: leaked, since the signal handler may read it any time.
    mark: &'static crate::cli_support::ForeignCode,
    /// Each entry point looked up so far, by name.
    entries: Mutex<HashMap<String, KernelFn>>,
    path: String,
}

static REGISTRY: LazyLock<Mutex<OwnedTable<Arc<Kernel>>>> =
    LazyLock::new(|| Mutex::new(OwnedTable::default()));

/// Every mark ever built, kept reachable for the process's life (LeakSanitizer reports a
/// leaked box nothing points at), as the grammar marks are.
static MARKS: LazyLock<Mutex<Vec<&'static crate::cli_support::ForeignCode>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

fn registry() -> std::sync::MutexGuard<'static, OwnedTable<Arc<Kernel>>> {
    crate::core::sync::lock(&REGISTRY)
}

fn kernel_err(who: &str, message: impl std::fmt::Display) -> LispError {
    LispError::runtime(format!("{who}: {message}"))
}

/// `kernel-verdicts` under brood's state directory, beside the crash records.
fn verdict_dir() -> Option<PathBuf> {
    crate::cli_support::brood_state_dir().map(|dir| dir.join("kernel-verdicts"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The quarantine record of the library with `hash`, if one was written.
fn quarantine_of(hash: &str) -> Option<String> {
    std::fs::read_to_string(verdict_dir()?.join(format!("{hash}.blsp"))).ok()
}

/// The fetched package `path` (canonical) lies in, and the project that fetched it: what follows
/// the OUTERMOST `_deps` directory, and what holds it. `None` for a path under no `_deps`.
/// A library lying in `_deps` itself is of no package, named "".
fn fetched_package(path: &Path) -> Option<(String, PathBuf)> {
    let mut project = PathBuf::new();
    let mut components = path.components();
    while let Some(component) = components.next() {
        if component.as_os_str() == "_deps" {
            let package = match (components.next(), components.next()) {
                (Some(package), Some(_)) => package.as_os_str().to_string_lossy().into_owned(),
                _ => String::new(),
            };
            return Some((package, project));
        }
        project.push(component);
    }
    None
}

/// Open the kernel library at `path` (absolute, or relative to the working directory) for
/// process `owner`; the token. `allowed` names the fetched packages whose libraries may load.
pub fn open(path: &str, allowed: &[String], owner: u64) -> Result<u64, LispError> {
    let who = "%native-open";
    let canonical =
        std::fs::canonicalize(path).map_err(|e| kernel_err(who, format!("{path}: {e}")))?;
    if let Some((package, project)) = fetched_package(&canonical)
        && (package.is_empty() || !allowed.contains(&package))
    {
        let cure = if package.is_empty() {
            "it lies in `_deps` itself, in no package".to_string()
        } else {
            format!(
                "`{package}` is a fetched package this project has not allowed to run native \
                     code. To allow it, add `:native-from [{package}]` to {} and run `nest \
                     native build {package}`",
                project.join("project.blsp").display()
            )
        };
        return Err(kernel_err(
            who,
            format!("{}: not loaded: {cure}", canonical.display()),
        ));
    }
    let bytes = std::fs::read(&canonical).map_err(|e| kernel_err(who, format!("{path}: {e}")))?;
    let hash = sha256_hex(&bytes);
    if let Some(record) = quarantine_of(&hash) {
        return Err(kernel_err(
            who,
            format!(
                "{}: quarantined — it crashed a runtime ({}). Rebuild it (new bytes are a new \
                 library), or clear the verdict with native/forget",
                canonical.display(),
                record.trim()
            ),
        ));
    }
    let display = canonical.display().to_string();
    let about = format!(
        ":library \"{}\" :sha256 \"{hash}\"",
        crate::cli_support::literal_safe(&display, 300)
    );
    let mut mark = crate::cli_support::ForeignCode::new(format!(" :kernel {{{about}}}"));
    if let Some(dir) = verdict_dir() {
        mark = mark.with_crash_file(
            &dir.join(format!("{hash}.blsp")),
            format!(
                "{{:verdict :quarantined :by :crash :reason \"it crashed a runtime\" {about} \
                 :brood \"{}\"",
                env!("CARGO_PKG_VERSION")
            ),
            "}\n".to_string(),
        );
    }
    let mark: &'static _ = Box::leak(Box::new(mark));
    crate::core::sync::lock(&MARKS).push(mark);
    let library = {
        let _marked = crate::cli_support::enter_foreign_code(Some(mark));
        // SAFETY: loading runs the library's initialisers, native code this process did not
        // build. That is the risk this module exists to take (ADR-807): the library comes from
        // the project's own tree or a package it allows by name (ADR-991), is refused once quarantined, and the load is marked so a
        // crash in an initialiser names and quarantines it like a crash in a call.
        unsafe { libloading::Library::new(&canonical) }
    }
    .map_err(|error| kernel_err(who, format!("{display}: {}", loader_said(&error))))?;
    let kernel = Arc::new(Kernel {
        library,
        mark,
        entries: Mutex::new(HashMap::new()),
        path: display,
    });
    let mut table = registry();
    let token = loop {
        let mut raw = [0u8; 8];
        getrandom::fill(&mut raw).map_err(|e| kernel_err(who, e))?;
        let token = u64::from_le_bytes(raw) & ((1u64 << 62) - 1);
        if token != 0 && !table.contains_key(&token) {
            break token;
        }
    };
    table.insert(token, owner, kernel);
    Ok(token)
}

fn kernel(who: &str, token: u64) -> Result<Arc<Kernel>, LispError> {
    registry()
        .get(&token)
        .cloned()
        .ok_or_else(|| kernel_err(who, "no such kernel library (already closed?)"))
}

/// Entry point `name` of kernel library `token`, looked up once and kept, with the library
/// held for as long as the answer is.
fn entry_of(who: &str, token: u64, name: &str) -> Result<(Arc<Kernel>, KernelFn), LispError> {
    let kernel = kernel(who, token)?;
    let entry = {
        let mut entries = crate::core::sync::lock(&kernel.entries);
        match entries.get(name) {
            Some(entry) => *entry,
            None => {
                let symbol = std::ffi::CString::new(name)
                    .map_err(|_| kernel_err(who, format!("`{name}` is not a symbol name")))?;
                // SAFETY: the symbol is read as the one kernel signature, which is the contract
                // a kernel library is built to (ADR-807); `kernel` (and so the library) outlives
                // every use of the pointer, held by this call's `Arc`.
                let entry: KernelFn = unsafe {
                    *kernel
                        .library
                        .get::<KernelFn>(symbol.as_bytes_with_nul())
                        .map_err(|error| {
                            kernel_err(
                                who,
                                format!("`{name}` in {}: {}", kernel.path, loader_said(&error)),
                            )
                        })?
                };
                entries.insert(name.to_string(), entry);
                entry
            }
        }
    };
    Ok((kernel, entry))
}

/// What the loader said: libloading's error (`dlsym failed`) and the reasons under it (the
/// loader's own `undefined symbol: …`), which its `Display` leaves out: a caller tells a library
/// built before a kernel from one that will not load by them (b3d's `call-built`).
fn loader_said(error: &libloading::Error) -> String {
    let mut said = error.to_string();
    let mut under = std::error::Error::source(error);
    while let Some(reason) = under {
        said.push_str(": ");
        said.push_str(&reason.to_string());
        under = reason.source();
    }
    said
}

fn checked(who: &str, name: &str, kernel: &Kernel, status: i32) -> Result<(), LispError> {
    if status != 0 {
        return Err(kernel_err(
            who,
            format!("`{name}` in {} returned {status}", kernel.path),
        ));
    }
    Ok(())
}

/// Call entry point `name` of kernel library `token` on `input`, asking `out_count` doubles
/// back.
pub fn call(
    token: u64,
    name: &str,
    input: &[f64],
    out_count: usize,
) -> Result<Vec<f64>, LispError> {
    let who = "%native-call";
    if out_count > MAX_OUT_COUNT {
        return Err(kernel_err(
            who,
            format!("asked for {out_count} doubles back, more than {MAX_OUT_COUNT}"),
        ));
    }
    let (kernel, entry) = entry_of(who, token, name)?;
    let mut out = vec![0.0f64; out_count];
    let status = {
        let _marked = crate::cli_support::enter_foreign_code(Some(kernel.mark));
        // SAFETY: `input` is `input.len()` readable doubles and `out` `out_count` writable
        // ones, the counts passed beside them; the kernel may touch nothing else. One that does
        // is native code misbehaving, which the mark attributes and quarantines.
        unsafe { entry(input.as_ptr(), input.len(), out.as_mut_ptr(), out_count) }
    };
    checked(who, name, &kernel, status)?;
    Ok(out)
}

/// Call entry point `name` of kernel library `token` on `input`, asking `out_count` BYTES back
/// (the entry point built to [`BytesKernelFn`]).
pub fn call_bytes(
    token: u64,
    name: &str,
    input: &[f64],
    out_count: usize,
) -> Result<Vec<u8>, LispError> {
    let who = "%native-call";
    if out_count > MAX_OUT_COUNT * 8 {
        return Err(kernel_err(
            who,
            format!(
                "asked for {out_count} bytes back, more than {}",
                MAX_OUT_COUNT * 8
            ),
        ));
    }
    let (kernel, entry) = entry_of(who, token, name)?;
    // SAFETY: the caller asked for bytes, so the entry point is built to the bytes signature,
    // which differs from the doubles one only in its out pointer's type; both are a pointer
    // and a count, passed the same way.
    let entry: BytesKernelFn = unsafe { std::mem::transmute::<KernelFn, BytesKernelFn>(entry) };
    let mut out = vec![0u8; out_count];
    let status = {
        let _marked = crate::cli_support::enter_foreign_code(Some(kernel.mark));
        // SAFETY: `input` is `input.len()` readable doubles and `out` `out_count` writable
        // bytes, the counts passed beside them; the kernel may touch nothing else.
        unsafe { entry(input.as_ptr(), input.len(), out.as_mut_ptr(), out_count) }
    };
    checked(who, name, &kernel, status)?;
    Ok(out)
}

/// An entry point that draws on a window's GPU (ADR-987, `brood_gpu_table::Entry`), its library held
/// open for as long as this is.
#[cfg(feature = "gui-gpu")]
pub struct Drawing {
    entry: brood_gpu_table::Entry,
    /// `None`: an entry point of this program's own, in a test.
    kernel: Option<Arc<Kernel>>,
}

#[cfg(feature = "gui-gpu")]
impl Drawing {
    /// `name` of library `token`.
    pub fn find(token: u64, name: &str) -> Result<Drawing, String> {
        let (kernel, entry) =
            entry_of("gui/kernel", token, name).map_err(|error| error.to_string())?;
        // SAFETY: the caller says the entry point is a drawing one, which is the contract such a
        // library is built to, and what the table's version, its first field, is checked for.
        let entry = unsafe { std::mem::transmute::<KernelFn, brood_gpu_table::Entry>(entry) };
        Ok(Drawing {
            entry,
            kernel: Some(kernel),
        })
    }

    #[cfg(test)]
    pub(crate) fn of(entry: brood_gpu_table::Entry) -> Drawing {
        Drawing {
            entry,
            kernel: None,
        }
    }

    /// Whether its library, opened as `token`, still is.
    pub fn is_open(&self, token: u64) -> bool {
        self.kernel.is_none() || registry().contains_key(&token)
    }

    /// One frame, marked as the library's while it runs.
    ///
    /// # Safety
    /// As [`brood_gpu_table::Entry`]: `kept` is this entry's own slot, and `table` null or a live
    /// host's that outlives what is kept in it.
    pub unsafe fn call(
        &self,
        table: *const brood_gpu_table::Table,
        kept: &mut *mut std::ffi::c_void,
        data: &[u8],
        lent: &[brood_gpu_table::Handle],
    ) -> i32 {
        let _marked = self
            .kernel
            .as_ref()
            .map(|kernel| crate::cli_support::enter_foreign_code(Some(kernel.mark)));
        // SAFETY: the caller's promise, and each pointer good for the count beside it.
        unsafe {
            (self.entry)(
                table,
                kept,
                data.as_ptr(),
                data.len(),
                lent.as_ptr(),
                lent.len(),
            )
        }
    }
}

pub fn close(token: u64) -> Result<(), LispError> {
    registry()
        .remove(&token)
        .map(drop)
        .ok_or_else(|| kernel_err("%native-close", "no such kernel library (already closed?)"))
}

/// Close every kernel library process `pid` still holds — the scheduler's retirement sweep,
/// beside the WASM instances'.
pub fn close_process_kernels(pid: u64) {
    let closed = registry().remove_owned_by(pid);
    drop(closed);
}

/// Clear the quarantine of the library at `path`; true when there was one.
pub fn forget(path: &str) -> Result<bool, LispError> {
    let bytes =
        std::fs::read(path).map_err(|e| kernel_err("%native-forget", format!("{path}: {e}")))?;
    let Some(dir) = verdict_dir() else {
        return Ok(false);
    };
    Ok(std::fs::remove_file(dir.join(format!("{}.blsp", sha256_hex(&bytes)))).is_ok())
}
