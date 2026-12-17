//! A Brood value written as a drawing kernel reads it (ADR-987): the bytes `brood_gpu_table::data`
//! describes and reads. A frame writes one, so it is one walk with nothing looked up but names.

use std::collections::HashMap;
use std::sync::Arc;

use brood_gpu_table::data::{self, Lent};

use crate::core::blob::SharedBlob;
use crate::core::heap::Heap;
use crate::core::value::{Symbol, Value, intern, symbol_name_ref};
use crate::error::LispError;
use crate::host::numbers::{each_item, item_count};

/// The bytes a value held, lent with its message.
#[derive(Default)]
pub struct LentBytes(Vec<Arc<SharedBlob>>);

impl PartialEq for LentBytes {
    fn eq(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self
                .0
                .iter()
                .zip(&other.0)
                .all(|(one, other)| Arc::ptr_eq(one, other) || one.as_bytes() == other.as_bytes())
    }
}

impl Lent for LentBytes {
    fn bytes(&self, index: u32) -> Option<&[u8]> {
        self.0.get(index as usize).map(|blob| blob.as_bytes())
    }

    fn digest(&self, index: u32) -> Option<[u8; 32]> {
        self.0.get(index as usize).map(|blob| blob.digest())
    }
}

/// `value`'s message, and the bytes it lends. An error names what a kernel cannot be handed: a function, a process and the
/// like.
pub(crate) fn written(
    heap: &Heap,
    who: &str,
    value: Value,
) -> Result<(Vec<u8>, LentBytes), LispError> {
    let mut writer = Writer {
        heap,
        who,
        out: Vec::with_capacity(4096),
        names: HashMap::new(),
        lent: LentBytes::default(),
    };
    writer.value(value)?;
    Ok((writer.out, writer.lent))
}

/// The value a kernel's answer says ([`data::Answer`]); no answer is nil.
pub(crate) fn answered(heap: &mut Heap, message: &[u8]) -> Result<Value, LispError> {
    if message.is_empty() {
        return Ok(Value::nil());
    }
    let (read, value) = data::read(message, &())
        .map_err(|why| LispError::runtime(format!("a kernel's answer is not one: {why}")))?;
    Ok(built(heap, &read, value))
}

fn built(heap: &mut Heap, read: &data::Heap, value: data::Value) -> Value {
    match value {
        data::Value::Nil => Value::nil(),
        data::Value::Bool(flag) => Value::boolean(flag),
        data::Value::Int(number) => Value::int(number),
        data::Value::Float(number) => Value::float(number),
        data::Value::Keyword(name) => Value::Keyword(intern(data::symbol_name_ref(name))),
        data::Value::Sym(name) => Value::Sym(intern(data::symbol_name_ref(name))),
        data::Value::Str(text) => heap.alloc_string(read.string(text)),
        data::Value::Bytes(bytes) => heap.alloc_bytes(SharedBlob::new(read.bytes(bytes))),
        data::Value::Vector(items) => {
            let items = read
                .vector(items)
                .iter()
                .map(|item| built(heap, read, *item))
                .collect();
            heap.alloc_vector(items)
        }
        data::Value::Map(map) => {
            let entries = read
                .map_entries(map)
                .map(|(key, value)| (built(heap, read, key), built(heap, read, value)))
                .collect();
            heap.map_from_pairs(entries)
        }
    }
}

struct Writer<'a> {
    heap: &'a Heap,
    who: &'a str,
    out: Vec<u8>,
    names: HashMap<Symbol, u32>,
    lent: LentBytes,
}

impl Writer<'_> {
    fn count(&mut self, count: usize) -> Result<(), LispError> {
        let count = u32::try_from(count).map_err(|_| {
            LispError::runtime(format!("{}: a value too large for a kernel", self.who))
        })?;
        self.out.extend(count.to_le_bytes());
        Ok(())
    }

    fn block(&mut self, bytes: &[u8]) -> Result<(), LispError> {
        self.count(bytes.len())?;
        self.out.extend_from_slice(bytes);
        Ok(())
    }

    fn name(&mut self, tag: u8, name: Symbol) -> Result<(), LispError> {
        self.out.push(tag);
        let next = self.names.len() as u32;
        let index = *self.names.entry(name).or_insert(next);
        self.out.extend(index.to_le_bytes());
        if index == next {
            self.block(symbol_name_ref(name).as_bytes())?;
        }
        Ok(())
    }

    fn map(&mut self, map: crate::core::value::MapId) -> Result<(), LispError> {
        let entries = self.heap.map_entries(map);
        self.out.push(10);
        self.count(entries.len())?;
        for (key, value) in entries {
            self.value(key)?;
            self.value(value)?;
        }
        Ok(())
    }

    fn value(&mut self, value: Value) -> Result<(), LispError> {
        let heap = self.heap;
        match value {
            Value::Nil => self.out.push(0),
            Value::Bool(flag) => self.out.push(1 + u8::from(flag)),
            Value::Int(number) => {
                self.out.push(3);
                self.out.extend(number.to_le_bytes());
            }
            Value::Float(_) | Value::BigInt(_) | Value::Ratio(_) | Value::Decimal(_) => {
                let number = crate::builtins::numeric::num_to_f64(heap, self.who, value)?;
                self.out.push(4);
                self.out.extend(number.to_le_bytes());
            }
            Value::Keyword(name) => self.name(5, name)?,
            Value::Sym(name) => self.name(6, name)?,
            Value::Str(text) => {
                self.out.push(7);
                self.block(heap.string(text).as_bytes())?;
            }
            Value::Bytes(bytes) => {
                self.out.push(8);
                self.count(self.lent.0.len())?;
                self.lent.0.push(heap.bytes(bytes).clone());
            }
            Value::Map(map) => self.map(map)?,
            Value::Record { fields, .. } => self.map(fields)?,
            Value::Vector(_) | Value::Pair(_) => {
                self.out.push(9);
                self.count(item_count(heap, self.who, value)?)?;
                let who = self.who;
                each_item(heap, who, value, |item| self.value(item))?;
            }
            other => {
                return Err(LispError::wrong_type(
                    heap,
                    self.who,
                    "data for a kernel (numbers, names, text, bytes, vectors and maps of them)",
                    other,
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_read_back_as_it_was_written() {
        let mut interpreter = crate::Interp::new();
        let value = interpreter
            .eval_str(
                "{:name \"Amy\" :draws [{:mesh 3 :on true} {:mesh 4 :on false}] \
                  :half 1/2 :raw (string/->bytes \"abc\") :list (list 1 2.5 nil 'draws) 7 :seven}",
            )
            .expect("a value");
        let (bytes, lent) = written(&interpreter.heap, "a test", value).expect("data");
        let (heap, read) = data::read(&bytes, &lent).expect("it reads");
        let data::Value::Map(map) = read else {
            panic!("a map, not {read:?}")
        };
        let printed = |key| heap.print(heap.map_get(map, key).expect("it is there"));
        assert_eq!(printed(data::kw("name")), "\"Amy\"");
        assert_eq!(printed(data::kw("half")), "0.5");
        assert_eq!(printed(data::kw("list")), "[1 2.5 nil draws]");
        assert_eq!(printed(data::Value::Int(7)), ":seven");
        let Some(data::Value::Vector(draws)) = heap.map_get(map, data::kw("draws")) else {
            panic!("the draws")
        };
        let meshes: Vec<_> = heap
            .vector(draws)
            .iter()
            .map(|draw| match draw {
                data::Value::Map(draw) => heap.map_get(*draw, data::kw("mesh")),
                _ => None,
            })
            .collect();
        assert_eq!(
            meshes,
            [Some(data::Value::Int(3)), Some(data::Value::Int(4))]
        );
        let Some(data::Value::Bytes(raw)) = heap.map_get(map, data::kw("raw")) else {
            panic!("the bytes")
        };
        assert_eq!(heap.bytes(raw), b"abc");
        assert_eq!(heap.digest(raw), *blake3::hash(b"abc").as_bytes());
        let function = interpreter.eval_str("(fn (x) x)").expect("a function");
        let why = written(&interpreter.heap, "a test", function)
            .err()
            .expect("no data");
        assert!(why.to_string().contains("data for a kernel"), "{why}");
    }
    #[test]
    fn a_kernels_answer_is_a_value_of_the_programs() {
        let mut interpreter = crate::Interp::new();
        let answer = data::Answer::Map(vec![
            ("places", data::Answer::Bytes(vec![1, 2])),
            (
                "draws",
                data::Answer::Vector(vec![data::Answer::Int(3), data::Answer::Nil]),
            ),
        ]);
        let value = answered(&mut interpreter.heap, &answer.written()).expect("an answer");
        let wanted = interpreter
            .eval_str("{:places (bytes 1 2) :draws [3 nil]}")
            .expect("a value");
        assert!(interpreter.heap.equal(value, wanted));
    }
}
