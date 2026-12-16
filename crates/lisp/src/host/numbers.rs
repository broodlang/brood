//! The shapes numbers take at a native boundary — a WASM component's
//! `list<float64|float32|s32|u32>` parameter (ADR-806) and a native kernel's input (ADR-807) —
//! and the shape a result comes back in.
//!
//! In: a vector or proper list whose items are numbers, or are themselves vectors or lists,
//! flattened depth first to any depth, a `{:records … :keys …}` among them included (ADR-910); or a map `{:records rs :keys ks}`, each record (a map
//! or a `defrecord` value) in `rs` contributing the value under each key in `ks`, in order, a
//! number or a vector of numbers. Out: the flat floats, or `count` vectors of `size`.
//!
//! These shapes exist because the Brood around a fast crossing was the cost (ADR-810): b3d's
//! 176-joint pose is a vector of `{:translation [3] :rotation [4] :scale [3]}` maps, and
//! gathering it into one list in Brood took ~260 µs and splitting the 2 816 floats back into
//! matrices ~100 µs, against a 28 µs kernel. Both now happen here.

use crate::core::heap::Heap;
use crate::core::value::Value;
use crate::error::LispError;

/// The items of `v`, a vector or proper list, appended to `out`.
fn push_items(heap: &Heap, who: &str, v: Value, out: &mut Vec<Value>) -> Result<(), LispError> {
    match v {
        Value::Nil => Ok(()),
        Value::Vector(id) => {
            out.extend_from_slice(heap.vector(id));
            Ok(())
        }
        Value::Pair(_) => {
            let mut cur = v;
            loop {
                match cur {
                    Value::Pair(id) => {
                        let cell = heap.pair(id);
                        out.push(cell.0);
                        cur = cell.1;
                    }
                    Value::Nil => return Ok(()),
                    other => {
                        return Err(LispError::wrong_type(heap, who, "proper list", other));
                    }
                }
            }
        }
        other => Err(LispError::wrong_type(heap, who, "vector or list", other)),
    }
}

/// The items of a numeric array argument `v`: its own items, with each item that is a vector
/// or list replaced by that collection's items, flattened the same way to any depth, and each
/// `{:records … :keys …}` by its records' values; or, for a `{:records … :keys …}` itself, each
/// record's values under the keys, in order, each flattened one level. Whether
/// each item is a number is the caller's check, made in its own element type.
pub(crate) fn flat_items(heap: &Heap, who: &str, v: Value) -> Result<Vec<Value>, LispError> {
    if let Value::Map(id) = v {
        return record_items(heap, who, id);
    }
    let mut top = Vec::new();
    push_items(heap, who, v, &mut top)?;
    if !top
        .iter()
        .any(|item| matches!(item, Value::Vector(_) | Value::Pair(_) | Value::Map(_)))
    {
        return Ok(top);
    }
    let mut out = Vec::with_capacity(top.len() * 4);
    for item in top {
        push_flat(heap, who, item, &mut out)?;
    }
    Ok(out)
}

/// `item` onto `out`, depth first: a vector's or list's items, each flattened the same way; a
/// `{:records … :keys …}` map's values, as `record_items` reads them; else the item itself. To any depth, so a structured input — b3d's hair locks, each a
/// length-prefixed run of `[x y z]` points and lists of shape indices — crosses as the vectors
/// it is already held in, with no gathering in Brood (ADR-910).
fn push_flat(heap: &Heap, who: &str, item: Value, out: &mut Vec<Value>) -> Result<(), LispError> {
    let mut pending = vec![item];
    let mut items = Vec::new();
    while let Some(next) = pending.pop() {
        match next {
            Value::Vector(_) | Value::Pair(_) => {
                items.clear();
                push_items(heap, who, next, &mut items)?;
                pending.extend(items.iter().rev());
            }
            // a `{:records … :keys …}` inside, as it reads at the top (b3d-hair's pose
            // amid its other inputs)
            Value::Map(id) => out.extend(record_items(heap, who, id)?),
            number => out.push(number),
        }
    }
    Ok(())
}

/// `{:records rs :keys ks}`: each record's value under each key, in order, flattened as any item is.
/// A record missing a key is an error naming the record's position and the key — a kernel fed
/// a short array reads garbage, so the boundary refuses it.
fn record_items(
    heap: &Heap,
    who: &str,
    spec: crate::core::value::MapId,
) -> Result<Vec<Value>, LispError> {
    let field = |name: &str| heap.map_get(spec, Value::Keyword(crate::core::value::intern(name)));
    let (Some(records), Some(keys)) = (field("records"), field("keys")) else {
        return Err(LispError::runtime(format!(
            "{who}: a map argument is {{:records rs :keys ks}} — the records, and the keys whose \
             values each contributes in order"
        )));
    };
    let mut rows = Vec::new();
    push_items(heap, who, records, &mut rows)?;
    let mut names = Vec::new();
    push_items(heap, who, keys, &mut names)?;
    let mut out = Vec::with_capacity(rows.len() * names.len() * 4);
    for (index, row) in rows.iter().enumerate() {
        let fields = match *row {
            Value::Map(id) => id,
            Value::Record { fields, .. } => fields,
            other => {
                return Err(LispError::wrong_type(
                    heap,
                    who,
                    "a map or record in :records",
                    other,
                ));
            }
        };
        for &name in &names {
            let Some(value) = heap.map_get(fields, name) else {
                return Err(LispError::runtime(format!(
                    "{who}: record {index} of :records has no {}",
                    crate::syntax::printer::print(heap, name)
                )));
            };
            push_flat(heap, who, value, &mut out)?;
        }
    }
    Ok(out)
}

/// A result's requested shape: an int `n` (that many floats, flat), or `[count size]` (`count`
/// vectors of `size` floats). The total, and the row size when there is one.
#[cfg(feature = "native-kernels")]
pub(crate) fn out_shape(
    heap: &Heap,
    who: &str,
    v: Value,
) -> Result<(usize, Option<usize>), LispError> {
    let count = |n: Value| match n {
        Value::Int(n) if n >= 0 => Ok(n as usize),
        other => Err(LispError::wrong_type(
            heap,
            who,
            "a count that is not negative",
            other,
        )),
    };
    match v {
        Value::Vector(id) => match heap.vector(id) {
            &[rows, size] => {
                let (rows, size) = (count(rows)?, count(size)?);
                if size == 0 {
                    return Err(LispError::runtime(format!("{who}: a row size of 0")));
                }
                let total = rows.checked_mul(size).ok_or_else(|| {
                    LispError::runtime(format!("{who}: {rows} rows of {size} overflow"))
                })?;
                Ok((total, Some(size)))
            }
            _ => Err(LispError::wrong_type(
                heap,
                who,
                "an int, or [count size]",
                v,
            )),
        },
        other => Ok((count(other)?, None)),
    }
}

/// `floats` as a Brood value: one flat vector of floats (`size` `None`), or vectors of `size`
/// floats each (`floats.len()` a multiple of it: the caller sized the output so).
#[cfg(feature = "native-kernels")]
pub(crate) fn shaped_floats(heap: &mut Heap, floats: Vec<f64>, size: Option<usize>) -> Value {
    let Some(size) = size else {
        return heap.alloc_vector(floats.into_iter().map(Value::Float).collect());
    };
    let rows: Vec<Vec<Value>> = floats
        .chunks(size)
        .map(|row| row.iter().map(|&f| Value::Float(f)).collect())
        .collect();
    let rows = rows.into_iter().map(|row| heap.alloc_vector(row)).collect();
    heap.alloc_vector(rows)
}

/// A vector result as vectors of `size` items each — `wasm/call-shaped`'s answer. Its length
/// must be a multiple of `size`, or the shape is the caller's mistake and an error.
#[cfg(feature = "wasm")]
pub(crate) fn chunked(
    heap: &mut Heap,
    who: &str,
    v: Value,
    size: usize,
) -> crate::error::LispResult {
    let Value::Vector(id) = v else {
        return Err(LispError::wrong_type(
            heap,
            who,
            "a list result to shape",
            v,
        ));
    };
    let items = heap.vector(id).to_vec();
    if size == 0 || !items.len().is_multiple_of(size) {
        return Err(LispError::runtime(format!(
            "{who}: a result of {} items does not split into rows of {size}",
            items.len()
        )));
    }
    let rows = items
        .chunks(size)
        .map(|row| row.to_vec())
        .collect::<Vec<_>>();
    let rows = rows.into_iter().map(|row| heap.alloc_vector(row)).collect();
    Ok(heap.alloc_vector(rows))
}

/// How a structured value crosses a native kernel's boundary as doubles, and how its doubles
/// come back (ADR-910): data the caller writes, read here once per call. In, it writes a Brood
/// value — a lock's map, a list of points — straight into the doubles a kernel reads, with no
/// gathering in Brood; out, it reads the kernel's doubles back into vectors, maps, ints and nil
/// natively, with no splitting in Brood. The same layout reads both ways:
///
/// - `:number` — a number (in: an int or a float; out: a float)
/// - `:int` — a whole number (out: an int)
/// - `:bool` — 1 or 0 (in: the value's truthiness; out: whether it is not 0)
/// - `:flat` — in only: the value flattened as `native/call`'s input is (`flat_items`)
/// - `:bytes` — in only: a bytes value, its byte count and then its bytes as they are, eight to
///   a double (little-endian, the last padded with zeros): an image, a glTF buffer, or doubles a
///   layout wrote once (`native/written`), crossing with no per-number walk
/// - `[:list layout]` — a count, then that many items each by `layout` (in: a vector, a list
///   or nil; out: a vector)
/// - `[:maybe layout]` — 0 for nil, else 1 and the value by `layout`
/// - `[:tuple layout …]` — a vector's items in order, each by its own layout, no count
/// - `[:fixed n layout]` — exactly `n` items by `layout`, no count
/// - `[:keys [key layout] …]` — a map's (or a record's) values under the keys in order, a
///   missing key read as nil (out: a map of them)
#[cfg(feature = "native-kernels")]
#[derive(Debug)]
pub(crate) enum Layout {
    Number,
    Int,
    Bool,
    Flat,
    Bytes,
    List(Box<Layout>),
    Maybe(Box<Layout>),
    Tuple(Vec<Layout>),
    Fixed(usize, Box<Layout>),
    Keys(Vec<(Value, Layout)>),
}

#[cfg(feature = "native-kernels")]
impl Layout {
    /// The layout `spec` describes (see the type).
    pub(crate) fn parse(heap: &Heap, who: &str, spec: Value) -> Result<Layout, LispError> {
        let refused = |spec: Value| {
            LispError::wrong_type(
                heap,
                who,
                "a layout (:number :int :bool :flat :bytes, or [:list l] [:maybe l] [:tuple l …] \
                 [:fixed n l] [:keys [k l] …])",
                spec,
            )
        };
        match spec {
            Value::Keyword(name) if crate::symbol_is!(name, "number") => Ok(Layout::Number),
            Value::Keyword(name) if crate::symbol_is!(name, "int") => Ok(Layout::Int),
            Value::Keyword(name) if crate::symbol_is!(name, "bool") => Ok(Layout::Bool),
            Value::Keyword(name) if crate::symbol_is!(name, "flat") => Ok(Layout::Flat),
            Value::Keyword(name) if crate::symbol_is!(name, "bytes") => Ok(Layout::Bytes),
            Value::Vector(id) => {
                let parts = heap.vector(id).to_vec();
                let Some((&Value::Keyword(head), rest)) = parts.split_first() else {
                    return Err(refused(spec));
                };
                let inner = |part: Value| Layout::parse(heap, who, part).map(Box::new);
                match rest {
                    [part] if crate::symbol_is!(head, "list") => Ok(Layout::List(inner(*part)?)),
                    [part] if crate::symbol_is!(head, "maybe") => Ok(Layout::Maybe(inner(*part)?)),
                    [Value::Int(count), part]
                        if *count >= 0 && crate::symbol_is!(head, "fixed") =>
                    {
                        Ok(Layout::Fixed(*count as usize, inner(*part)?))
                    }
                    parts if crate::symbol_is!(head, "tuple") => parts
                        .iter()
                        .map(|&part| Layout::parse(heap, who, part))
                        .collect::<Result<Vec<_>, _>>()
                        .map(Layout::Tuple),
                    entries if crate::symbol_is!(head, "keys") => entries
                        .iter()
                        .map(|&entry| match entry {
                            Value::Vector(entry_id) => match heap.vector(entry_id) {
                                &[key @ Value::Keyword(_), part] => {
                                    Ok((key, Layout::parse(heap, who, part)?))
                                }
                                _ => Err(refused(entry)),
                            },
                            _ => Err(refused(entry)),
                        })
                        .collect::<Result<Vec<_>, _>>()
                        .map(Layout::Keys),
                    _ => Err(refused(spec)),
                }
            }
            _ => Err(refused(spec)),
        }
    }

    /// `value` written onto `out` by this layout.
    pub(crate) fn write(
        &self,
        heap: &Heap,
        who: &str,
        value: Value,
        out: &mut Vec<f64>,
    ) -> Result<(), LispError> {
        match self {
            Layout::Number | Layout::Int => out.push(layout_number(heap, who, value)?),
            Layout::Bool => out.push(if crate::eval::truthy(value) { 1.0 } else { 0.0 }),
            Layout::Flat => {
                for item in flat_items(heap, who, value)? {
                    out.push(layout_number(heap, who, item)?);
                }
            }
            Layout::Bytes => {
                let Value::Bytes(id) = value else {
                    return Err(LispError::wrong_type(heap, who, "bytes", value));
                };
                let bytes = heap.bytes(id).as_bytes();
                out.push(bytes.len() as f64);
                let (whole, rest) = bytes.as_chunks::<8>();
                out.extend(whole.iter().map(|chunk| f64::from_le_bytes(*chunk)));
                if !rest.is_empty() {
                    let mut last = [0u8; 8];
                    last[..rest.len()].copy_from_slice(rest);
                    out.push(f64::from_le_bytes(last));
                }
            }
            Layout::List(each) => {
                out.push(item_count(heap, who, value)? as f64);
                each.write_items(heap, who, value, out)?;
            }
            Layout::Maybe(inner) => {
                if matches!(value, Value::Nil) {
                    out.push(0.0);
                } else {
                    out.push(1.0);
                    inner.write(heap, who, value, out)?;
                }
            }
            Layout::Tuple(parts) => {
                exactly(who, item_count(heap, who, value)?, parts.len())?;
                let mut parts = parts.iter();
                each_item(heap, who, value, |item| {
                    // (`exactly` matched the counts: a part for every item)
                    let part = parts.next().expect("a part for every item");
                    part.write(heap, who, item, out)
                })?;
            }
            Layout::Fixed(count, each) => {
                exactly(who, item_count(heap, who, value)?, *count)?;
                each.write_items(heap, who, value, out)?;
            }
            Layout::Keys(entries) => {
                let fields = match value {
                    Value::Map(id) => id,
                    Value::Record { fields, .. } => fields,
                    other => return Err(LispError::wrong_type(heap, who, "map or record", other)),
                };
                for (key, part) in entries {
                    let field = heap.map_get(fields, *key).unwrap_or(Value::Nil);
                    part.write(heap, who, field, out)?;
                }
            }
        }
        Ok(())
    }

    /// Each item of the collection `value`, written by this layout, in place (no copy of the
    /// items first: a list of points is most of what crosses).
    fn write_items(
        &self,
        heap: &Heap,
        who: &str,
        value: Value,
        out: &mut Vec<f64>,
    ) -> Result<(), LispError> {
        match self {
            Layout::Number | Layout::Int => each_item(heap, who, value, |item| {
                out.push(layout_number(heap, who, item)?);
                Ok(())
            }),
            _ => each_item(heap, who, value, |item| self.write(heap, who, item, out)),
        }
    }

    /// The value this layout reads from `doubles` at `*at`, moving `*at` past it.
    pub(crate) fn read(
        &self,
        heap: &mut Heap,
        who: &str,
        doubles: &[f64],
        at: &mut usize,
    ) -> Result<Value, LispError> {
        let short = || LispError::runtime(format!("{who}: the layout reads past the output"));
        let next = |at: &mut usize| -> Result<f64, LispError> {
            let double = *doubles.get(*at).ok_or_else(short)?;
            *at += 1;
            Ok(double)
        };
        let whole = |double: f64| -> Result<usize, LispError> {
            if double >= 0.0 && double.fract() == 0.0 && double <= doubles.len() as f64 {
                Ok(double as usize)
            } else {
                Err(LispError::runtime(format!(
                    "{who}: {double} is not a count the output holds"
                )))
            }
        };
        Ok(match self {
            Layout::Number => Value::Float(next(at)?),
            Layout::Int => {
                let double = next(at)?;
                if double.fract() != 0.0 || !double.is_finite() {
                    return Err(LispError::runtime(format!(
                        "{who}: {double} is not a whole number"
                    )));
                }
                Value::Int(double as i64)
            }
            Layout::Bool => Value::Bool(next(at)? != 0.0),
            Layout::Flat | Layout::Bytes => {
                return Err(LispError::runtime(format!(
                    "{who}: :flat and :bytes write an input; they cannot read an output"
                )));
            }
            Layout::List(each) => {
                let count = whole(next(at)?)?;
                each.read_items(heap, who, doubles, at, count)?
            }
            Layout::Maybe(inner) => {
                if next(at)? == 0.0 {
                    Value::Nil
                } else {
                    inner.read(heap, who, doubles, at)?
                }
            }
            Layout::Tuple(parts) => {
                let mut items = Vec::with_capacity(parts.len());
                for part in parts {
                    items.push(part.read(heap, who, doubles, at)?);
                }
                heap.alloc_vector(items)
            }
            Layout::Fixed(count, each) => each.read_items(heap, who, doubles, at, *count)?,
            Layout::Keys(entries) => {
                let mut pairs = Vec::with_capacity(entries.len());
                for (key, part) in entries {
                    pairs.push((*key, part.read(heap, who, doubles, at)?));
                }
                heap.map_from_pairs(pairs)
            }
        })
    }

    /// `count` items read by this layout from `doubles` at `*at`, as a vector: floats straight
    /// off the slice when each is a number.
    fn read_items(
        &self,
        heap: &mut Heap,
        who: &str,
        doubles: &[f64],
        at: &mut usize,
        count: usize,
    ) -> Result<Value, LispError> {
        if let Layout::Number = self {
            let numbers = doubles.get(*at..*at + count).ok_or_else(|| {
                LispError::runtime(format!("{who}: the layout reads past the output"))
            })?;
            *at += count;
            return Ok(
                heap.alloc_vector(numbers.iter().map(|&double| Value::Float(double)).collect())
            );
        }
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            items.push(self.read(heap, who, doubles, at)?);
        }
        Ok(heap.alloc_vector(items))
    }
}

/// A number a layout writes: an int or a float, as a double.
#[cfg(feature = "native-kernels")]
fn layout_number(heap: &Heap, who: &str, value: Value) -> Result<f64, LispError> {
    match value {
        Value::Int(integer) => Ok(integer as f64),
        Value::Float(float) => Ok(float),
        other => Err(LispError::wrong_type(heap, who, "number", other)),
    }
}

/// How many items the collection `value` (a vector, a proper list or nil) holds.
#[cfg(feature = "native-kernels")]
pub(crate) fn item_count(heap: &Heap, who: &str, value: Value) -> Result<usize, LispError> {
    let mut count = 0;
    each_item(heap, who, value, |_| {
        count += 1;
        Ok(())
    })?;
    Ok(count)
}

/// `visit` on each item of the collection `value` (a vector, a proper list or nil), in order,
/// in place.
#[cfg(feature = "native-kernels")]
pub(crate) fn each_item(
    heap: &Heap,
    who: &str,
    value: Value,
    mut visit: impl FnMut(Value) -> Result<(), LispError>,
) -> Result<(), LispError> {
    match value {
        Value::Nil => Ok(()),
        Value::Vector(id) => heap.vector(id).iter().try_for_each(|&item| visit(item)),
        Value::Pair(_) => {
            let mut cursor = value;
            loop {
                match cursor {
                    Value::Pair(id) => {
                        let (item, rest) = heap.pair(id);
                        visit(item)?;
                        cursor = rest;
                    }
                    Value::Nil => return Ok(()),
                    other => return Err(LispError::wrong_type(heap, who, "proper list", other)),
                }
            }
        }
        other => Err(LispError::wrong_type(heap, who, "vector or list", other)),
    }
}

/// `have` items where a layout reads exactly `want`: refused.
#[cfg(feature = "native-kernels")]
fn exactly(who: &str, have: usize, want: usize) -> Result<(), LispError> {
    if have == want {
        Ok(())
    } else {
        Err(LispError::runtime(format!(
            "{who}: {have} items where the layout reads {want}"
        )))
    }
}

/// The doubles `native/call`'s input stands for: `{:layout l :value v}`, `v` written by layout
/// `l`; else `flat_items`' shapes, each a number.
#[cfg(feature = "native-kernels")]
pub(crate) fn input_doubles(heap: &Heap, who: &str, input: Value) -> Result<Vec<f64>, LispError> {
    if let Value::Map(id) = input
        && let Some(spec) = heap.map_get(id, Value::Keyword(crate::core::value::intern("layout")))
    {
        let value = heap
            .map_get(id, Value::Keyword(crate::core::value::intern("value")))
            .unwrap_or(Value::Nil);
        let mut out = Vec::with_capacity(1024);
        Layout::parse(heap, who, spec)?.write(heap, who, value, &mut out)?;
        return Ok(out);
    }
    flat_items(heap, who, input)?
        .into_iter()
        .map(|item| match item {
            Value::Float(float) => Ok(float),
            Value::Int(integer) => Ok(integer as f64),
            other => Err(LispError::wrong_type(heap, who, "number", other)),
        })
        .collect()
}
