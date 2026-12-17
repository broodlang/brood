//! Native numeric kernels (ADR-807, feature `native-kernels`): open a C-ABI library from the
//! project's own tree, call `int32_t name(const double *in, size_t, double *out, size_t)`,
//! close it. `crate::host::native` is the mechanism; the `native/*` policy is
//! `std/native.blsp`.

use crate::core::heap::Heap;
use crate::core::value::{EnvId, Value};
use crate::error::{LispError, LispResult};

use super::args::{arg, expect_int, expect_string};

/// Every primitive this file contributes: name, arity, signature, arglist, docstring.
pub(super) fn register(primitives: &mut super::Primitives) {
    use super::signature_types::*;
    use crate::core::value::Arity;
    use crate::types::Sig;
    primitives.def(
        "%native-open",
        Arity::exact(2),
        Sig::new(vec![string, any], int),
        &[],
        "",
        native_open,
    );
    primitives.def(
        "%native-call",
        Arity::exact(4),
        Sig::new(vec![int, string, any, any], any),
        &[],
        "",
        native_call,
    );
    primitives.def(
        "%native-written",
        Arity::exact(2),
        Sig::new(vec![any, any], bytes_ty),
        &[],
        "",
        native_written,
    );
    primitives.def(
        "%native-close",
        Arity::exact(1),
        Sig::new(vec![int], nil_ty),
        &[],
        "",
        native_close,
    );
    primitives.def(
        "%native-forget",
        Arity::exact(1),
        Sig::new(vec![string], bool_ty),
        &[],
        "",
        native_forget,
    );
}

/// `(%native-open path allowed)` — load the kernel library at `path`; the token, owned by the
/// calling process and closed when it exits. Refused under a `_deps` directory unless its package
/// is one of `allowed` (a list or vector of names), and while the library's bytes are quarantined.
pub(super) fn native_open(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let path = expect_string(heap, "%native-open", arg(args, 0))?;
    let allowed = heap
        .seq_items(arg(args, 1))?
        .into_iter()
        .map(|name| expect_string(heap, "%native-open", name))
        .collect::<Result<Vec<_>, _>>()?;
    crate::host::native::open(&path, &allowed, crate::process::self_pid())
        .map(|token| Value::Int(token as i64))
}

/// `(%native-call token name input out)` — call entry point `name` on `input` (`host::numbers`'
/// shapes: numbers, nested vectors of numbers, `{:records … :keys …}`, or `{:layout l :value
/// v}`), asking `out` doubles back: an int for a flat vector of floats, `[count size]` for
/// `count` vectors of `size`, `[:layout n l]` for `n` doubles read back by layout `l`; or
/// `[:bytes n]`, `n` bytes, answered as a bytes value.
pub(super) fn native_call(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let who = "%native-call";
    let token = expect_int(heap, who, arg(args, 0))? as u64;
    let name = expect_string(heap, who, arg(args, 1))?;
    let input = crate::host::numbers::input_doubles(heap, who, arg(args, 2))?;
    // `[:bytes n]`: the kernel writes `n` bytes, answered as a bytes value (ADR-807 amended)
    if let Some(count) = bytes_wanted(heap, who, arg(args, 3))? {
        let out = crate::host::native::call_bytes(token, &name, &input, count)?;
        return Ok(heap.alloc_bytes(crate::core::blob::SharedBlob::new(&out)));
    }
    // `[:layout n l]`: `n` doubles, read back by layout `l` (ADR-910)
    if let Some((count, layout)) = layout_wanted(heap, who, arg(args, 3))? {
        let out = crate::host::native::call(token, &name, &input, count)?;
        return layout.read(heap, who, &out, &mut 0);
    }
    let (out_count, row_size) = crate::host::numbers::out_shape(heap, who, arg(args, 3))?;
    let out = crate::host::native::call(token, &name, &input, out_count)?;
    Ok(crate::host::numbers::shaped_floats(heap, out, row_size))
}

/// `(%native-written layout value)` — the doubles layout `layout` writes for `value`, as a
/// bytes value (little-endian, eight bytes a double): what a kernel reads again every call kept
/// once, then passed by `:bytes` with no per-number walk.
pub(super) fn native_written(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let who = "%native-written";
    let layout = crate::host::numbers::Layout::parse(heap, who, arg(args, 0))?;
    let mut doubles = Vec::with_capacity(1024);
    layout.write(heap, who, arg(args, 1), &mut doubles)?;
    let bytes: Vec<u8> = doubles
        .iter()
        .flat_map(|double| double.to_le_bytes())
        .collect();
    Ok(heap.alloc_bytes(crate::core::blob::SharedBlob::new(&bytes)))
}

/// The double count and layout of an `out` of `[:layout n layout]`, or None for any other `out`.
fn layout_wanted(
    heap: &Heap,
    who: &str,
    out: Value,
) -> Result<Option<(usize, crate::host::numbers::Layout)>, LispError> {
    let Value::Vector(id) = out else {
        return Ok(None);
    };
    match heap.vector(id) {
        &[Value::Keyword(tag), count, spec] if crate::symbol_is!(tag, "layout") => match count {
            Value::Int(n) if n >= 0 => Ok(Some((
                n as usize,
                crate::host::numbers::Layout::parse(heap, who, spec)?,
            ))),
            other => Err(LispError::wrong_type(
                heap,
                who,
                "a double count that is not negative",
                other,
            )),
        },
        _ => Ok(None),
    }
}

/// The byte count of an `out` of `[:bytes n]`, or None for any other `out` (the doubles' shapes).
fn bytes_wanted(heap: &Heap, who: &str, out: Value) -> Result<Option<usize>, LispError> {
    let Value::Vector(id) = out else {
        return Ok(None);
    };
    match heap.vector(id) {
        &[Value::Keyword(tag), count] if tag == crate::core::value::intern("bytes") => {
            match count {
                Value::Int(n) if n >= 0 => Ok(Some(n as usize)),
                other => Err(LispError::wrong_type(
                    heap,
                    who,
                    "a byte count that is not negative",
                    other,
                )),
            }
        }
        _ => Ok(None),
    }
}

/// `(%native-close token)` — close a kernel library.
pub(super) fn native_close(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let token = expect_int(heap, "%native-close", arg(args, 0))? as u64;
    crate::host::native::close(token).map(|()| Value::nil())
}

/// `(%native-forget path)` — clear the quarantine of the library at `path`; true when there
/// was one.
pub(super) fn native_forget(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let path = expect_string(heap, "%native-forget", arg(args, 0))?;
    crate::host::native::forget(&path).map(Value::Bool)
}
