//! A Brood value as a kernel reads it: what `:data` crosses as when it is anything but bytes, and
//! what a kernel answers ([`Answer`]).
//!
//! [`read`] gives a [`Heap`] of the message's parts and its [`Value`], spelled as brood's own Rust
//! spells them, so code that read a value there reads one here. Numbers of every exact kind but an
//! int come as floats, a list, range or other sequence as a vector, a record as the map of its
//! fields. Nothing large is copied: text stays where it is in the message, and bytes are the program's
//! own, lent for the call ([`Lent`]) with the digest brood keeps of them.
//!
//! The message, each number little-endian: a tag, then
//! 0 nil, 1 false, 2 true, 3 an i64, 4 an f64, 5 a keyword and 6 a symbol (a u32: the name's index
//! among those met so far, and where it is the next one, its text as a string's), 7 a string (a u32
//! of bytes, then UTF-8), 8 bytes (a u32: which of the
//! lent ones), 9 a vector (a u32 of items, then each), 10 a
//! map (a u32 of entries, then each key and value), 11 bytes held here (a u32, then them). Written by brood's `host/kernel_data.rs`.

use std::collections::HashMap;
use std::sync::{PoisonError, RwLock};

/// How deep a value may nest.
const DEEPEST: usize = 256;

/// A name met anywhere in this library: the same name is the same symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Symbol(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    start: u32,
    count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Keyword(Symbol),
    Sym(Symbol),
    Str(StrId),
    Bytes(BytesId),
    Vector(VecId),
    Map(MapId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StrId(Part);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BytesId(Held);

/// Where bytes are: lent beside the message, or in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    Lent(u32),
    Here(Part),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VecId(Part);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapId(Part);

impl Value {
    #[must_use]
    pub fn nil() -> Value {
        Value::Nil
    }
}

/// The bytes lent with a message, by their number in it.
pub trait Lent {
    fn bytes(&self, index: u32) -> Option<&[u8]>;

    /// The BLAKE3 digest of the bytes at `index`: kept with them, so a program may ask for it every
    /// frame to see whether they are the ones it has.
    fn digest(&self, index: u32) -> Option<[u8; 32]>;
}

/// No bytes: a message of nothing but numbers, names and text.
impl Lent for () {
    fn bytes(&self, _: u32) -> Option<&[u8]> {
        None
    }

    fn digest(&self, _: u32) -> Option<[u8; 32]> {
        None
    }
}

#[derive(Default)]
struct Names {
    numbers: HashMap<&'static str, Symbol>,
    texts: Vec<&'static str>,
}

static NAMES: RwLock<Option<Names>> = RwLock::new(None);

/// The symbol named `name`, kept for the program's life (the names are the program's own, few).
#[must_use]
pub fn intern(name: &str) -> Symbol {
    let names = NAMES.read().unwrap_or_else(PoisonError::into_inner);
    if let Some(symbol) = names.as_ref().and_then(|names| names.numbers.get(name)) {
        return *symbol;
    }
    drop(names);
    let mut names = NAMES.write().unwrap_or_else(PoisonError::into_inner);
    let names = names.get_or_insert_default();
    if let Some(symbol) = names.numbers.get(name) {
        return *symbol;
    }
    let text: &'static str = Box::leak(name.into());
    let symbol = Symbol(names.texts.len() as u32);
    names.texts.push(text);
    names.numbers.insert(text, symbol);
    symbol
}

/// The keyword `:name`.
#[must_use]
pub fn kw(name: &str) -> Value {
    Value::Keyword(intern(name))
}

#[must_use]
pub fn symbol_name_ref(symbol: Symbol) -> &'static str {
    let names = NAMES.read().unwrap_or_else(PoisonError::into_inner);
    names
        .as_ref()
        .and_then(|names| names.texts.get(symbol.0 as usize))
        .copied()
        .unwrap_or("")
}

/// The parts of one message.
pub struct Heap<'a> {
    message: &'a [u8],
    lent: &'a dyn Lent,
    items: Vec<Value>,
    entries: Vec<(Value, Value)>,
}

fn range(part: Part) -> std::ops::Range<usize> {
    part.start as usize..part.start as usize + part.count as usize
}

impl<'a> Heap<'a> {
    #[must_use]
    pub fn vector(&self, id: VecId) -> &[Value] {
        self.items.get(range(id.0)).unwrap_or(&[])
    }

    #[must_use]
    pub fn bytes(&self, id: BytesId) -> &'a [u8] {
        match id.0 {
            Held::Lent(index) => self.lent.bytes(index),
            Held::Here(part) => self.message.get(range(part)),
        }
        .unwrap_or(&[])
    }

    /// The BLAKE3 digest of the bytes at `id`: the one brood keeps of lent bytes (see
    /// [`Lent::digest`]), worked out here for the few held in the message itself.
    #[must_use]
    pub fn digest(&self, id: BytesId) -> [u8; 32] {
        match id.0 {
            Held::Lent(index) => self.lent.digest(index),
            Held::Here(_) => None,
        }
        .unwrap_or_else(|| *blake3::hash(self.bytes(id)).as_bytes())
    }

    #[must_use]
    pub fn string(&self, id: StrId) -> &'a str {
        // (checked as it was read)
        std::str::from_utf8(self.message.get(range(id.0)).unwrap_or(&[])).unwrap_or("")
    }

    /// A map's entries: the keywords' first, in no order a program should count on.
    pub fn map_entries(&self, id: MapId) -> impl ExactSizeIterator<Item = (Value, Value)> + '_ {
        self.entries_of(id).iter().copied()
    }

    fn entries_of(&self, id: MapId) -> &[(Value, Value)] {
        self.entries.get(range(id.0)).unwrap_or(&[])
    }

    #[must_use]
    pub fn map_get(&self, id: MapId, key: Value) -> Option<Value> {
        let entries = self.entries_of(id);
        if let Value::Keyword(wanted) = key {
            return entries
                .binary_search_by(|(key, _)| order(key).cmp(&order(&Value::Keyword(wanted))))
                .ok()
                .map(|at| entries[at].1);
        }
        entries
            .iter()
            .find(|(found, _)| self.same(*found, key))
            .map(|(_, value)| *value)
    }

    fn same(&self, one: Value, other: Value) -> bool {
        match (one, other) {
            (Value::Str(one), Value::Str(other)) => self.string(one) == self.string(other),
            _ => one == other,
        }
    }

    /// `value` as Brood prints it, for a refusal to show.
    #[must_use]
    pub fn print(&self, value: Value) -> String {
        let mut out = String::new();
        self.print_into(value, &mut out);
        out
    }

    fn print_into(&self, value: Value, out: &mut String) {
        use std::fmt::Write as _;
        // (writing to a `String` cannot fail)
        let _ = match value {
            Value::Nil => write!(out, "nil"),
            Value::Bool(flag) => write!(out, "{flag}"),
            Value::Int(number) => write!(out, "{number}"),
            Value::Float(number) => write!(out, "{number:?}"),
            Value::Keyword(name) => write!(out, ":{}", symbol_name_ref(name)),
            Value::Sym(name) => write!(out, "{}", symbol_name_ref(name)),
            Value::Str(text) => write!(out, "{:?}", self.string(text)),
            Value::Bytes(bytes) => write!(out, "#<{} bytes>", self.bytes(bytes).len()),
            Value::Vector(items) => {
                out.push('[');
                for (index, item) in self.vector(items).iter().enumerate() {
                    if index > 0 {
                        out.push(' ');
                    }
                    self.print_into(*item, out);
                }
                write!(out, "]")
            }
            Value::Map(map) => {
                out.push('{');
                for (index, (key, value)) in self.map_entries(map).enumerate() {
                    if index > 0 {
                        out.push_str(", ");
                    }
                    self.print_into(key, out);
                    out.push(' ');
                    self.print_into(value, out);
                }
                write!(out, "}}")
            }
        };
    }
}

/// Where a key stands in its map: the keywords in their order, then the rest.
fn order(key: &Value) -> (bool, u32) {
    match key {
        Value::Keyword(Symbol(number)) => (false, *number),
        _ => (true, 0),
    }
}

/// The value `message` holds, whole, its bytes among `lent`.
pub fn read<'a>(message: &'a [u8], lent: &'a dyn Lent) -> Result<(Heap<'a>, Value), String> {
    if u32::try_from(message.len()).is_err() {
        return Err("a value of 4 GiB or more".to_string());
    }
    let mut reader = Reader {
        heap: Heap {
            message,
            lent,
            items: Vec::new(),
            entries: Vec::new(),
        },
        at: 0,
        names: Vec::new(),
        open: Vec::new(),
    };
    let value = reader.value(0)?;
    if reader.at != message.len() {
        return Err(format!(
            "a value followed by {} bytes more",
            message.len() - reader.at
        ));
    }
    Ok((reader.heap, value))
}

/// What a kernel answers the program that asked: any plain Brood value.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Keyword(&'static str),
    Str(String),
    Bytes(Vec<u8>),
    Vector(Vec<Answer>),
    /// A map, its keys keywords.
    Map(Vec<(&'static str, Answer)>),
}

impl Answer {
    /// The answer as the message [`read`] reads.
    #[must_use]
    pub fn written(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write(&mut out, &mut Vec::new());
        out
    }

    fn write(&self, out: &mut Vec<u8>, names: &mut Vec<&'static str>) {
        match self {
            Answer::Nil => out.push(0),
            Answer::Bool(flag) => out.push(1 + u8::from(*flag)),
            Answer::Int(number) => {
                out.push(3);
                out.extend(number.to_le_bytes());
            }
            Answer::Float(number) => {
                out.push(4);
                out.extend(number.to_le_bytes());
            }
            Answer::Keyword(name) => write_name(name, out, names),
            Answer::Str(text) => {
                out.push(7);
                write_block(text.as_bytes(), out);
            }
            Answer::Bytes(bytes) => {
                out.push(11);
                write_block(bytes, out);
            }
            Answer::Vector(items) => {
                out.push(9);
                out.extend((items.len() as u32).to_le_bytes());
                for item in items {
                    item.write(out, names);
                }
            }
            Answer::Map(entries) => {
                out.push(10);
                out.extend((entries.len() as u32).to_le_bytes());
                for (key, value) in entries {
                    write_name(key, out, names);
                    value.write(out, names);
                }
            }
        }
    }
}

fn write_block(bytes: &[u8], out: &mut Vec<u8>) {
    out.extend((bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn write_name(name: &'static str, out: &mut Vec<u8>, names: &mut Vec<&'static str>) {
    out.push(5);
    let met = names.iter().position(|met| *met == name);
    out.extend((met.unwrap_or(names.len()) as u32).to_le_bytes());
    if met.is_none() {
        names.push(name);
        write_block(name.as_bytes(), out);
    }
}

struct Reader<'a> {
    heap: Heap<'a>,
    at: usize,
    names: Vec<Symbol>,
    /// the items read so far of the vectors and maps still open
    open: Vec<Value>,
}

impl<'a> Reader<'a> {
    fn taken(&mut self, count: usize) -> Result<&'a [u8], String> {
        let end = self.at.saturating_add(count);
        let taken = self
            .heap
            .message
            .get(self.at..end)
            .ok_or_else(|| format!("a value cut short at byte {}", self.heap.message.len()))?;
        self.at = end;
        Ok(taken)
    }

    fn word<const SIZE: usize>(&mut self) -> Result<[u8; SIZE], String> {
        let word = self.taken(SIZE)?;
        word.try_into().map_err(|_| "a value cut short".to_string())
    }

    fn count(&mut self) -> Result<u32, String> {
        self.word().map(u32::from_le_bytes)
    }

    fn part(&mut self) -> Result<Part, String> {
        let count = self.count()?;
        let start = self.at as u32;
        self.taken(count as usize)?;
        Ok(Part { start, count })
    }

    fn text(&mut self) -> Result<StrId, String> {
        let id = self.part()?;
        std::str::from_utf8(&self.heap.message[range(id)])
            .map_err(|error| format!("text that is not UTF-8: {error}"))?;
        Ok(StrId(id))
    }

    fn name(&mut self) -> Result<Symbol, String> {
        let index = self.count()? as usize;
        if index == self.names.len() {
            let text = self.text()?;
            self.names.push(intern(self.heap.string(text)));
        }
        self.names
            .get(index)
            .copied()
            .ok_or_else(|| format!("name {index} of {}", self.names.len()))
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > DEEPEST {
            return Err(format!("a value nested deeper than {DEEPEST}"));
        }
        let [tag] = self.word()?;
        Ok(match tag {
            0 => Value::Nil,
            1 => Value::Bool(false),
            2 => Value::Bool(true),
            3 => Value::Int(i64::from_le_bytes(self.word()?)),
            4 => Value::Float(f64::from_le_bytes(self.word()?)),
            5 => Value::Keyword(self.name()?),
            6 => Value::Sym(self.name()?),
            7 => Value::Str(self.text()?),
            8 => {
                let index = self.count()?;
                if self.heap.lent.bytes(index).is_none() {
                    return Err(format!("bytes {index}, which were not lent"));
                }
                Value::Bytes(BytesId(Held::Lent(index)))
            }
            11 => Value::Bytes(BytesId(Held::Here(self.part()?))),
            9 => {
                let count = self.count()?;
                let first = self.open.len();
                for _ in 0..count {
                    let item = self.value(depth + 1)?;
                    self.open.push(item);
                }
                let start = self.heap.items.len() as u32;
                self.heap.items.extend(self.open.drain(first..));
                Value::Vector(VecId(Part { start, count }))
            }
            10 => {
                let count = self.count()?;
                let first = self.open.len();
                for _ in 0..count {
                    let key = self.value(depth + 1)?;
                    let value = self.value(depth + 1)?;
                    self.open.extend([key, value]);
                }
                let start = self.heap.entries.len();
                let pairs = self.open[first..].as_chunks::<2>().0;
                self.heap
                    .entries
                    .extend(pairs.iter().map(|&[key, value]| (key, value)));
                self.open.truncate(first);
                self.heap.entries[start..].sort_by_key(|(key, _)| order(key));
                Value::Map(MapId(Part {
                    start: start as u32,
                    count,
                }))
            }
            other => return Err(format!("a value of an unknown kind ({other})")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `{:b [1 :a 2.5] "key" :b}`
    fn message() -> Vec<u8> {
        let mut out = vec![10, 2, 0, 0, 0];
        out.extend([5, 0, 0, 0, 0, 1, 0, 0, 0, b'b']);
        out.extend([9, 3, 0, 0, 0, 3]);
        out.extend(1i64.to_le_bytes());
        out.extend([5, 1, 0, 0, 0, 1, 0, 0, 0, b'a', 4]);
        out.extend(2.5f64.to_le_bytes());
        out.extend([7, 3, 0, 0, 0, b'k', b'e', b'y', 5, 0, 0, 0, 0]);
        out
    }

    #[test]
    fn a_message_is_read_as_its_value() {
        let message = message();
        let (heap, value) = read(&message, &()).expect("a good message");
        let Value::Map(map) = value else {
            panic!("a map, not {value:?}")
        };
        let Some(Value::Vector(items)) = heap.map_get(map, kw("b")) else {
            panic!("a vector")
        };
        assert_eq!(
            heap.vector(items),
            [Value::Int(1), kw("a"), Value::Float(2.5)]
        );
        assert_eq!(heap.map_get(map, kw("nothing of it")), None);
        assert_eq!(heap.print(value), "{:b [1 :a 2.5], \"key\" :b}");
    }

    #[test]
    fn an_answer_is_read_as_its_value() {
        let answer = Answer::Map(vec![
            (
                "draws",
                Answer::Vector(vec![Answer::Int(2), Answer::Keyword("draws")]),
            ),
            ("raw", Answer::Bytes(b"abc".to_vec())),
        ]);
        let message = answer.written();
        let (heap, value) = read(&message, &()).expect("a good message");
        assert_eq!(heap.print(value), "{:draws [2 :draws], :raw #<3 bytes>}");
        let Value::Map(map) = value else {
            panic!("a map, not {value:?}")
        };
        let Some(Value::Bytes(raw)) = heap.map_get(map, kw("raw")) else {
            panic!("the bytes")
        };
        assert_eq!(heap.digest(raw), *blake3::hash(b"abc").as_bytes());
    }

    #[test]
    fn a_message_cut_short_or_wrong_is_refused_wherever_it_is() {
        let good = message();
        for end in 0..good.len() {
            assert!(read(&good[..end], &()).is_err(), "cut at {end}");
        }
        for at in 0..good.len() {
            let mut wrong = good.clone();
            wrong[at] ^= 0xff;
            // (any answer, but never a panic)
            if let Ok((heap, value)) = read(&wrong, &()) {
                let _ = heap.print(value);
            }
        }
        assert!(
            read(&[9u8, 1, 0, 0, 0].repeat(400), &()).is_err(),
            "too deep"
        );
        assert!(read(&[0, 0], &()).is_err(), "two values");
    }
}
