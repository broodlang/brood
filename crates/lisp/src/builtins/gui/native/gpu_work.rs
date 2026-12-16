//! A GPU program's work (ADR-984) read from the map a frame carries.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::core::heap::Heap;
use crate::core::value::{self, Value};
use crate::host::gui::gpu_program::{
    Bound, Buffer, Format, Number, Pass, Program, Shape, Texture, Work, find, given_name,
};
use crate::syntax::printer::print;

/// `{:program p :textures [[w h format] …] :buffers [bytes …] :passes [pass …] :show n}`, whose
/// shape is checked here and whose sense `Work::refusal` checks.
pub(super) fn gpu_work(
    heap: &Heap,
    given: Value,
    num: &dyn Fn(Value) -> f32,
) -> Result<Work, String> {
    let Value::Map(map) = given else {
        return Err(format!(
            "its work is a map {{:program :textures :buffers :passes :show}}, not {}",
            print(heap, given)
        ));
    };
    known_keys(
        heap,
        map,
        "a work",
        &["program", "textures", "buffers", "passes", "show"],
    )?;
    let get = |key: &str| heap.map_get(map, value::kw(key));
    let program = match get("program") {
        Some(Value::Int(id)) => u32::try_from(id).ok().and_then(find),
        _ => None,
    }
    .ok_or("its :program is what gui/program returned")?;
    let textures = items(heap, get("textures"), ":textures")?
        .iter()
        .map(|texture| texture_spec(heap, *texture))
        .collect::<Result<_, _>>()?;
    let mut buffers: Vec<Buffer> = items(heap, get("buffers"), ":buffers")?
        .iter()
        .map(|buffer| buffer_spec(heap, *buffer))
        .collect::<Result<_, String>>()?;
    // (the uniforms passes state as values, each once however many passes state it)
    let stated = buffers.len();
    let passes = items(heap, get("passes"), ":passes")?
        .iter()
        .enumerate()
        .map(|(index, pass)| {
            pass_spec(
                heap,
                *pass,
                num,
                &mut |shape, value| {
                    let bytes = packed(heap, shape, value, num)?;
                    let known = buffers[stated..].iter().position(
                        |held| matches!(held, Buffer::Stated(held) if held[..] == bytes[..]),
                    );
                    Ok(stated
                        + known.unwrap_or_else(|| {
                            buffers.push(Buffer::Stated(Arc::from(bytes)));
                            buffers.len() - 1 - stated
                        }))
                },
                &program,
            )
            .map_err(|why| format!("pass {index}: {why}"))
        })
        .collect::<Result<_, _>>()?;
    Ok(Work {
        program,
        textures,
        buffers,
        passes,
        show: get("show").map_or(Ok(0), |show| index(heap, show, ":show"))?,
    })
}

fn known_keys(heap: &Heap, map: value::MapId, what: &str, keys: &[&str]) -> Result<(), String> {
    for (key, _) in heap.map_entries(map) {
        let known = matches!(key, Value::Keyword(name)
            if keys.contains(&value::symbol_name_ref(name)));
        if !known {
            let names: Vec<String> = keys.iter().map(|name| format!(":{name}")).collect();
            return Err(format!(
                "{what} has no {}; it takes {}",
                print(heap, key),
                names.join(" ")
            ));
        }
    }
    Ok(())
}

fn items(heap: &Heap, given: Option<Value>, what: &str) -> Result<Vec<Value>, String> {
    match given {
        None | Some(Value::Nil) => Ok(Vec::new()),
        Some(Value::Vector(id)) => Ok(heap.vector(id).to_vec()),
        Some(other) => Err(format!("{what} is a vector, not {}", print(heap, other))),
    }
}

fn index(heap: &Heap, given: Value, what: &str) -> Result<usize, String> {
    match given {
        Value::Int(number) if (0..=i64::from(u32::MAX)).contains(&number) => Ok(number as usize),
        other => Err(format!(
            "{what} is a whole number from 0, not {}",
            print(heap, other)
        )),
    }
}

/// Whether `given`, what follows a resource's own shape, is nothing, or `:kept`.
fn kept(given: &[Value]) -> Option<bool> {
    match given {
        [] => Some(false),
        [Value::Keyword(name)] if value::symbol_name_ref(*name) == "kept" => Some(true),
        _ => None,
    }
}

/// Bytes, or `[size :kept]`.
fn buffer_spec(heap: &Heap, given: Value) -> Result<Buffer, String> {
    match given {
        Value::Bytes(id) => return Ok(Buffer::Stated(Arc::from(heap.bytes(id).as_bytes()))),
        Value::Vector(id) => {
            if let [Value::Int(size), rest @ ..] = heap.vector(id)
                && kept(rest) == Some(true)
                && let Ok(size) = usize::try_from(*size)
            {
                return Ok(Buffer::Kept(size));
            }
        }
        _ => {}
    }
    Err(format!(
        "a buffer is bytes, or [size :kept], not {}",
        print(heap, given)
    ))
}

/// `[width height format]`, or with `:kept` after it.
fn texture_spec(heap: &Heap, given: Value) -> Result<Texture, String> {
    let read = || {
        let Value::Vector(id) = given else {
            return None;
        };
        let [
            Value::Int(width),
            Value::Int(height),
            Value::Keyword(format),
            rest @ ..,
        ] = heap.vector(id)
        else {
            return None;
        };
        let named = value::symbol_name_ref(*format);
        let (_, format) = Format::ALL.iter().find(|(name, _)| *name == named)?;
        Some(Texture {
            width: u32::try_from(*width).ok()?,
            height: u32::try_from(*height).ok()?,
            format: *format,
            kept: kept(rest)?,
        })
    };
    read().ok_or_else(|| {
        let formats: Vec<String> = Format::ALL
            .iter()
            .map(|(name, _)| format!(":{name}"))
            .collect();
        format!(
            "a texture is [width height format], or [width height format :kept], its format one of {}, not {}",
            formats.join(" "),
            print(heap, given)
        )
    })
}

/// `{:draw [vertex fragment] :to n}` with `:clear [r g b a]`, `:vertices` (3), `:instances` (1), or
/// `{:compute entry :groups [x y z]}`; either with `:bind {name resource}`. `uniform` keeps a
/// uniform's value and answers the buffer it is in.
fn pass_spec(
    heap: &Heap,
    given: Value,
    num: &dyn Fn(Value) -> f32,
    uniform: &mut Uniform<'_>,
    program: &Program,
) -> Result<Pass, String> {
    const SHAPE: &str =
        "a pass is {:draw [vertex fragment] :to n} or {:compute entry :groups [x y z]}";
    let Value::Map(map) = given else {
        return Err(format!("{SHAPE}, not {}", print(heap, given)));
    };
    let get = |key: &str| heap.map_get(map, value::kw(key));
    let name = |given: Value| match given {
        Value::Str(id) => Ok(heap.string(id).to_string()),
        other => Err(format!(
            "an entry point is named by a string, not {}",
            print(heap, other)
        )),
    };
    let bind = bindings(heap, get("bind"), uniform, program)?;
    let count = |key: &str, default: u32| {
        get(key).map_or(Ok(default), |given| {
            index(heap, given, &format!(":{key}")).map(|number| number as u32)
        })
    };
    if let Some(entry) = get("compute") {
        known_keys(heap, map, "a compute pass", &["compute", "groups", "bind"])?;
        let groups = items(heap, get("groups"), ":groups")?;
        let [across, down, deep] = groups[..] else {
            return Err(":groups is [x y z], the workgroups each way".to_string());
        };
        let side = |given| index(heap, given, "a count of :groups").map(|number| number as u32);
        return Ok(Pass::Compute {
            entry: name(entry)?,
            groups: [side(across)?, side(down)?, side(deep)?],
            bind,
        });
    }
    known_keys(
        heap,
        map,
        "a draw pass",
        &["draw", "to", "clear", "vertices", "instances", "bind"],
    )?;
    let entries = items(heap, get("draw"), ":draw")?;
    let [vertex, fragment] = entries[..] else {
        return Err(SHAPE.to_string());
    };
    let clear = match get("clear") {
        None | Some(Value::Nil) => None,
        Some(given) => {
            let channels = items(heap, Some(given), ":clear")?;
            let channels: Vec<f32> = channels.iter().map(|channel| num(*channel)).collect();
            match channels[..] {
                [r, g, b, a] if channels.iter().all(|channel| channel.is_finite()) => {
                    Some([r, g, b, a])
                }
                _ => return Err(format!(":clear is [r g b a], not {}", print(heap, given))),
            }
        }
    };
    Ok(Pass::Draw {
        vertex: name(vertex)?,
        fragment: name(fragment)?,
        to: count("to", 0)? as usize,
        clear,
        vertices: count("vertices", 3)?,
        instances: count("instances", 1)?,
        bind,
    })
}

/// Keeps a uniform's value, packed by its shape: the index of the buffer that holds it.
type Uniform<'a> = dyn FnMut(&Shape, Value) -> Result<usize, String> + 'a;

/// What a program names `given`: a keyword's own name, its hyphens the text's underscores.
fn spelled(given: Value) -> Option<String> {
    match given {
        Value::Keyword(name) => Some(value::symbol_name_ref(name).replace('-', "_")),
        _ => None,
    }
}

/// The names a program or a struct has, as a package writes them.
fn written<'a>(names: impl Iterator<Item = &'a String>) -> String {
    let names: Vec<String> = names
        .map(|name| format!(":{}", name.replace('_', "-")))
        .collect();
    names.join(" ")
}

fn bindings(
    heap: &Heap,
    given: Option<Value>,
    uniform: &mut Uniform<'_>,
    program: &Program,
) -> Result<BTreeMap<u32, Bound>, String> {
    let map = match given {
        None | Some(Value::Nil) => return Ok(BTreeMap::new()),
        Some(Value::Map(map)) => map,
        Some(other) => {
            return Err(format!(
                ":bind is a map of the program's names to resources, not {}",
                print(heap, other)
            ));
        }
    };
    let mut bind = BTreeMap::new();
    for (key, resource) in heap.map_entries(map) {
        let Some((binding, shape)) = spelled(key).and_then(|name| program.names.get(&name)) else {
            return Err(format!(
                "the program has no {}; it has {}",
                print(heap, key),
                written(program.names.keys())
            ));
        };
        let named = |why: String| format!("{}: {why}", print(heap, key));
        let bound = match (bound(heap, resource), shape) {
            (Some(bound), _) => bound.map_err(named)?,
            (None, Some(shape)) => Bound::Buffer(uniform(shape, resource).map_err(named)?),
            (None, None) => {
                return Err(named(format!(
                    "a resource is [:texture n], [:buffer n], :smooth, :nearest or the name of a picture it is given, not {}",
                    print(heap, resource)
                )));
            }
        };
        if bind.insert(*binding, bound).is_some() {
            return Err(named(format!(
                "another name here has the same @binding({binding})"
            )));
        }
    }
    Ok(bind)
}

/// The resource `given` names, or `None` when it is not one: then it is a uniform's value.
fn bound(heap: &Heap, given: Value) -> Option<Result<Bound, String>> {
    match given {
        Value::Keyword(name) => match value::symbol_name_ref(name) {
            "smooth" => Some(Ok(Bound::Smooth)),
            "nearest" => Some(Ok(Bound::Nearest)),
            name => given_name(name).map(|name| Ok(Bound::Given(name))),
        },
        Value::Vector(id) => match heap.vector(id)[..] {
            [Value::Keyword(kind), at] => match value::symbol_name_ref(kind) {
                "texture" => Some(index(heap, at, "a texture").map(Bound::Texture)),
                "buffer" => Some(index(heap, at, "a buffer").map(Bound::Buffer)),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

/// `given` in the bytes `shape` lays out: a number, a vector of them (a matrix's column by
/// column), a vector of an array's items, or a map of a struct's members, every one of them.
fn packed(
    heap: &Heap,
    shape: &Shape,
    given: Value,
    num: &dyn Fn(Value) -> f32,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    pack(heap, shape, given, num, &mut bytes, 0)?;
    // (a struct ends where its widest member would start again: at most 16 bytes on)
    bytes.resize(bytes.len().next_multiple_of(16), 0);
    Ok(bytes)
}

fn pack(
    heap: &Heap,
    shape: &Shape,
    given: Value,
    num: &dyn Fn(Value) -> f32,
    bytes: &mut Vec<u8>,
    at: usize,
) -> Result<(), String> {
    let mut put = |at: usize, word: [u8; 4]| {
        if bytes.len() < at + 4 {
            bytes.resize(at + 4, 0);
        }
        bytes[at..at + 4].copy_from_slice(&word);
    };
    let several = |count: usize, what: &str| -> Result<Vec<Value>, String> {
        match given {
            Value::Vector(id) if heap.vector(id).len() == count => Ok(heap.vector(id).to_vec()),
            other => Err(format!("wants {count} {what}, not {}", print(heap, other))),
        }
    };
    match shape {
        Shape::Scalar(kind) => put(at, word(heap, *kind, given, num)?),
        Shape::Vector(count, kind) => {
            for (slot, number) in several(*count, "numbers")?.into_iter().enumerate() {
                put(at + slot * 4, word(heap, *kind, number, num)?);
            }
        }
        Shape::Matrix {
            columns,
            rows,
            stride,
        } => {
            let numbers = several(columns * rows, "numbers, column by column")?;
            for (slot, number) in numbers.into_iter().enumerate() {
                let place = at + slot / rows * stride + slot % rows * 4;
                put(place, word(heap, Number::Float, number, num)?);
            }
        }
        Shape::Array { count, stride, of } => {
            for (slot, item) in several(*count, "items")?.into_iter().enumerate() {
                pack(heap, of, item, num, bytes, at + slot * stride)
                    .map_err(|why| format!("item {slot}: {why}"))?;
            }
        }
        Shape::Struct(members) => {
            let Value::Map(map) = given else {
                return Err(format!(
                    "wants a map of {}, not {}",
                    written(members.iter().map(|(name, _, _)| name)),
                    print(heap, given)
                ));
            };
            let mut stated: BTreeMap<String, Value> = BTreeMap::new();
            for (key, item) in heap.map_entries(map) {
                let name = spelled(key)
                    .filter(|name| members.iter().any(|(member, _, _)| member == name))
                    .ok_or_else(|| {
                        format!(
                            "has no {}; it takes {}",
                            print(heap, key),
                            written(members.iter().map(|(name, _, _)| name))
                        )
                    })?;
                stated.insert(name, item);
            }
            for (name, offset, of) in members {
                let shown = name.replace('_', "-");
                let item = stated
                    .get(name)
                    .ok_or_else(|| format!(":{shown} is missing"))?;
                pack(heap, of, *item, num, bytes, at + offset)
                    .map_err(|why| format!(":{shown} {why}"))?;
            }
        }
    }
    Ok(())
}

fn word(
    heap: &Heap,
    kind: Number,
    given: Value,
    num: &dyn Fn(Value) -> f32,
) -> Result<[u8; 4], String> {
    let wrong = |what: &str| format!("wants {what}, not {}", print(heap, given));
    match (kind, given) {
        (Number::Float, Value::Int(_) | Value::Float(_) | Value::Ratio(_) | Value::Decimal(_))
            if num(given).is_finite() =>
        {
            Ok(num(given).to_le_bytes())
        }
        (Number::Float, _) => Err(wrong("a number")),
        (Number::Signed, Value::Int(number)) => i32::try_from(number)
            .map(i32::to_le_bytes)
            .map_err(|_| wrong("a 32-bit whole number")),
        (Number::Unsigned, Value::Int(number)) => u32::try_from(number)
            .map(u32::to_le_bytes)
            .map_err(|_| wrong("a whole number from 0 to 4294967295")),
        _ => Err(wrong("a whole number")),
    }
}
