//! **Every relation and operation on types, checked against the values a type holds.**
//!
//! The lattice laws (`types/tests.rs`) compare the relations with each other, so a rule that is
//! too permissive everywhere obeys them all. Here a type is written as a [`Shape`], which says by
//! itself, with none of the checker's code, whether a value belongs to it. Random pairs of shapes
//! are then handed to the checker, and what it answers is held against some hundred values:
//!
//! - `A ⊆ B`: no value of `A` is outside `B`;
//! - `A` disjoint from `B`: no value is in both;
//! - `A ∪ B`, `A ∩ B`, `A ∖ B`, `¬A`: every value that belongs there is there (each may be wider
//!   than the exact set, never narrower);
//! - the type of one value is inside `A` only when the value is, and disjoint from it only when
//!   the value is not.
//!
//! A finite set of values cannot prove a rule, but it refutes a wrong one. `arrow_subtyping_is_sound`
//! does the same for functions, which have no place here.

use std::collections::{BTreeMap, BTreeSet};

use brood::core::value::{Tag, intern};
use brood::types::{Range, Ty};

/// A value of the model.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Item {
    Nil,
    Bool(bool),
    Int(i64),
    Text(&'static str),
    Keyword(&'static str),
    Vector(Vec<Item>),
    /// Never empty: the empty list is `nil`.
    List(Vec<Item>),
    Set(BTreeSet<Item>),
    Map(BTreeMap<&'static str, Item>),
}

/// A type of the model.
#[derive(Clone, Debug)]
enum Shape {
    Any,
    Never,
    Kind(Tag),
    Exactly(Item),
    Between(Option<i64>, Option<i64>),
    VectorOf(Box<Shape>),
    ListOf(Box<Shape>),
    SetOf(Box<Shape>),
    MapOf(Box<Shape>, Box<Shape>),
    Tuple(Vec<Shape>),
    Listed(Vec<Shape>),
    /// Field, its type, whether it is required; then whether other keys may be there.
    Record(BTreeMap<&'static str, (Shape, bool)>, bool),
    Sized(Box<Shape>, i64, Option<i64>),
    Either(Box<Shape>, Box<Shape>),
    /// `μX. body`, and the `X` in it. One binder at a time.
    Recursive(Box<Shape>),
    Itself,
}

impl Shape {
    /// Does `item` belong here? `whole` is what [`Shape::Itself`] stands for.
    fn holds(&self, item: &Item, whole: Option<&Shape>) -> bool {
        let each =
            |items: &[Item], shape: &Shape| items.iter().all(|inner| shape.holds(inner, whole));
        match (self, item) {
            (Shape::Any, _) => true,
            (Shape::Never, _) => false,
            (Shape::Kind(tag), _) => *tag == item.tag(),
            (Shape::Exactly(only), _) => only == item,
            (Shape::Between(low, high), Item::Int(number)) => {
                low.is_none_or(|low| low <= *number) && high.is_none_or(|high| *number <= high)
            }
            (Shape::VectorOf(element), Item::Vector(items))
            | (Shape::ListOf(element), Item::List(items)) => each(items, element),
            (Shape::SetOf(element), Item::Set(items)) => {
                items.iter().all(|inner| element.holds(inner, whole))
            }
            (Shape::MapOf(key, value), Item::Map(entries)) => entries.iter().all(|(name, held)| {
                key.holds(&Item::Keyword(name), whole) && value.holds(held, whole)
            }),
            (Shape::Tuple(places), Item::Vector(items))
            | (Shape::Listed(places), Item::List(items)) => {
                places.len() == items.len()
                    && places
                        .iter()
                        .zip(items)
                        .all(|(place, held)| place.holds(held, whole))
            }
            // A key that is not there reads as nil, in Brood and so in a record's type.
            (Shape::Record(fields, open), Item::Map(entries)) => {
                fields
                    .iter()
                    .all(|(name, (shape, required))| match entries.get(name) {
                        Some(held) => shape.holds(held, whole),
                        None => !required || shape.holds(&Item::Nil, whole),
                    })
                    && (*open
                        || entries
                            .iter()
                            .all(|(name, held)| fields.contains_key(name) || *held == Item::Nil))
            }
            (Shape::Sized(shape, low, high), _) => {
                shape.holds(item, whole)
                    && item
                        .count()
                        .is_none_or(|count| *low <= count && high.is_none_or(|high| count <= high))
            }
            (Shape::Either(left, right), _) => left.holds(item, whole) || right.holds(item, whole),
            (Shape::Recursive(body), _) => body.holds(item, Some(self)),
            (Shape::Itself, _) => whole.is_some_and(|whole| whole.holds(item, None)),
            _ => false,
        }
    }

    /// May the checker's type hold more than the shape? Two ranges that do not meet join to the
    /// one spanning both (ADR-350), and a recursive type joined with another takes it into its
    /// own recursion. An optional field may hold a nil, since a key that is not there reads as one.
    fn may_be_wider(&self) -> bool {
        match self {
            Shape::Between(..) | Shape::Sized(..) | Shape::Recursive(_) => true,
            Shape::VectorOf(inner) | Shape::ListOf(inner) | Shape::SetOf(inner) => {
                inner.may_be_wider()
            }
            Shape::MapOf(left, right) | Shape::Either(left, right) => {
                left.may_be_wider() || right.may_be_wider()
            }
            Shape::Tuple(places) | Shape::Listed(places) => places.iter().any(Shape::may_be_wider),
            Shape::Record(fields, _) => fields
                .values()
                .any(|(shape, required)| !required || shape.may_be_wider()),
            _ => false,
        }
    }

    /// The checker's type for this shape.
    fn ty(&self) -> Ty {
        let each = |shapes: &[Shape]| shapes.iter().map(Shape::ty).collect::<Vec<Ty>>();
        match self {
            Shape::Any => Ty::ANY,
            Shape::Never => Ty::NEVER,
            Shape::Kind(tag) => Ty::of(*tag),
            Shape::Exactly(item) => item.ty(),
            Shape::Between(low, high) => Ty::int_in(Range {
                lo: *low,
                hi: *high,
            }),
            Shape::VectorOf(element) => Ty::vector_of(element.ty()),
            Shape::ListOf(element) => Ty::list_of(element.ty()),
            Shape::SetOf(element) => Ty::set_of(element.ty()),
            Shape::MapOf(key, value) => Ty::map_of(key.ty(), value.ty()),
            Shape::Tuple(places) => Ty::tuple_of(each(places)),
            Shape::Listed(places) => Ty::list_shape_of(each(places)),
            Shape::Record(fields, open) => {
                let fields = fields
                    .iter()
                    .map(|(name, (shape, required))| (intern(name), (shape.ty(), *required)))
                    .collect();
                if *open {
                    Ty::record_of_open(fields)
                } else {
                    Ty::record_of(fields)
                }
            }
            Shape::Sized(shape, low, high) => shape.ty().with_len(Range {
                lo: Some(*low),
                hi: *high,
            }),
            Shape::Either(left, right) => left.ty().union(right.ty()),
            Shape::Recursive(body) => Ty::mu(body.ty()),
            Shape::Itself => Ty::rec_ref(),
        }
    }
}

impl Item {
    fn tag(&self) -> Tag {
        match self {
            Item::Nil => Tag::Nil,
            Item::Bool(_) => Tag::Bool,
            Item::Int(_) => Tag::Int,
            Item::Text(_) => Tag::Str,
            Item::Keyword(_) => Tag::Keyword,
            Item::Vector(_) => Tag::Vector,
            Item::List(_) => Tag::Pair,
            Item::Set(_) => Tag::Set,
            Item::Map(_) => Tag::Map,
        }
    }

    /// The length a sized type constrains.
    fn count(&self) -> Option<i64> {
        match self {
            Item::Nil => Some(0),
            Item::Text(text) => Some(text.len() as i64),
            Item::Set(items) => Some(items.len() as i64),
            Item::Map(entries) => Some(entries.len() as i64),
            Item::Vector(items) | Item::List(items) => Some(items.len() as i64),
            _ => None,
        }
    }

    /// The type holding this value and no other. A set has no such type; see [`Item::is_single`].
    fn ty(&self) -> Ty {
        let each = |items: &[Item]| items.iter().map(Item::ty).collect::<Vec<Ty>>();
        match self {
            Item::Nil => Ty::of(Tag::Nil),
            Item::Bool(value) => Ty::bool_lit(*value),
            Item::Int(value) => Ty::int_lit(*value),
            Item::Text(value) => Ty::str_lit(value),
            Item::Keyword(name) => Ty::keyword_lit(intern(name)),
            Item::Vector(items) => Ty::tuple_of(each(items)),
            Item::List(items) => Ty::list_shape_of(each(items)),
            Item::Set(items) => Ty::set_of(items.iter().map(Item::ty).fold(Ty::NEVER, Ty::union)),
            Item::Map(entries) => Ty::record_of(
                entries
                    .iter()
                    .map(|(name, held)| (intern(name), (held.ty(), true)))
                    .collect(),
            ),
        }
    }

    /// Does [`Item::ty`] hold this value alone?
    fn is_single(&self) -> bool {
        match self {
            Item::Set(items) => items.is_empty(),
            Item::Vector(items) | Item::List(items) => items.iter().all(Item::is_single),
            Item::Map(entries) => entries.values().all(Item::is_single),
            _ => true,
        }
    }
}

/// A small deterministic generator (SplitMix64), so a failure repeats.
struct Dice(u64);

impl Dice {
    fn below(&mut self, sides: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (mixed ^ (mixed >> 31)) % sides
    }

    fn pick<'a, T>(&mut self, options: &'a [T]) -> &'a T {
        &options[self.below(options.len() as u64) as usize]
    }
}

const NAMES: [&str; 3] = ["a", "b", "c"];

fn atoms() -> Vec<Item> {
    let mut out = vec![Item::Nil, Item::Bool(true), Item::Bool(false)];
    out.extend([0, 1, 2, 7].map(Item::Int));
    out.extend(["", "x"].map(Item::Text));
    out.extend(NAMES[..2].iter().map(|name| Item::Keyword(name)));
    out
}

/// The values every answer is held against: every atom, and the collections of up to three of
/// them, two deep.
fn universe() -> Vec<Item> {
    let atoms = atoms();
    let mut dice = Dice(7);
    let mut out: BTreeSet<Item> = atoms.iter().cloned().collect();
    out.extend([
        Item::Vector(vec![]),
        Item::Set(BTreeSet::new()),
        Item::Map(BTreeMap::new()),
    ]);
    for atom in &atoms {
        out.insert(Item::Vector(vec![atom.clone()]));
        out.insert(Item::List(vec![atom.clone()]));
        out.insert(Item::Map(BTreeMap::from([("a", atom.clone())])));
    }
    for depth in 0..2 {
        let inner: Vec<Item> = out.iter().cloned().collect();
        for _ in 0..(40 + 40 * depth) {
            let items: Vec<Item> = (0..1 + dice.below(3))
                .map(|_| dice.pick(&inner).clone())
                .collect();
            out.insert(match dice.below(4) {
                0 => Item::List(items),
                1 => Item::Vector(items),
                2 => Item::Set(items.into_iter().collect()),
                _ => Item::Map(NAMES.into_iter().zip(items).collect()),
            });
        }
    }
    out.into_iter().collect()
}

/// A random shape. `inside` a recursive body, [`Shape::Itself`] may stand in a slot.
fn shape(dice: &mut Dice, depth: u32, inside: bool, in_slot: bool) -> Shape {
    if inside && in_slot && dice.below(4) == 0 {
        return Shape::Itself;
    }
    if depth == 0 || dice.below(5) == 0 {
        return match dice.below(8) {
            0 => Shape::Any,
            1 => Shape::Kind(*dice.pick(&[Tag::Vector, Tag::Pair, Tag::Map, Tag::Set])),
            2 | 3 => {
                Shape::Kind(*dice.pick(&[Tag::Nil, Tag::Bool, Tag::Int, Tag::Str, Tag::Keyword]))
            }
            4 => {
                let low = dice.below(3) as i64;
                *dice.pick(&[
                    (Some(low), None),
                    (None, Some(low)),
                    (Some(low), Some(low + 1)),
                ])
            }
            .into_between(),
            5 if dice.below(6) == 0 => Shape::Never,
            _ => Shape::Exactly(dice.pick(&atoms()).clone()),
        };
    }
    let slot = |dice: &mut Dice| shape(dice, depth - 1, inside, true);
    match dice.below(12) {
        0 => Shape::VectorOf(Box::new(slot(dice))),
        1 => Shape::ListOf(Box::new(slot(dice))),
        2 => Shape::SetOf(Box::new(slot(dice))),
        3 => Shape::MapOf(Box::new(shape(dice, 0, false, false)), Box::new(slot(dice))),
        4 => Shape::Tuple((0..dice.below(3)).map(|_| slot(dice)).collect()),
        5 => Shape::Listed((0..1 + dice.below(2)).map(|_| slot(dice)).collect()),
        6 | 7 => Shape::Record(
            NAMES[..1 + dice.below(2) as usize]
                .iter()
                .map(|name| (*name, (slot(dice), dice.below(2) == 0)))
                .collect(),
            dice.below(2) == 0,
        ),
        8 if !inside => {
            let low = dice.below(3) as i64;
            let high = (dice.below(2) == 0).then_some(low + dice.below(2) as i64);
            Shape::Sized(Box::new(shape(dice, depth - 1, false, false)), low, high)
        }
        9 if !inside => Shape::Recursive(Box::new(Shape::Either(
            Box::new(shape(dice, 0, false, false)),
            Box::new(shape(dice, depth, true, false)),
        ))),
        _ => Shape::Either(
            Box::new(shape(dice, depth - 1, inside, in_slot)),
            Box::new(shape(dice, depth - 1, inside, in_slot)),
        ),
    }
}

trait IntoBetween {
    fn into_between(self) -> Shape;
}

impl IntoBetween for (Option<i64>, Option<i64>) {
    fn into_between(self) -> Shape {
        Shape::Between(self.0, self.1)
    }
}

/// What went wrong, by the kind of claim, each with its shortest examples.
#[derive(Default)]
struct Wrong(BTreeMap<&'static str, Vec<String>>);

impl Wrong {
    fn note(&mut self, claim: &'static str, example: String) {
        self.0.entry(claim).or_default().push(example);
    }

    fn report(mut self) -> String {
        let mut out = String::new();
        for (claim, examples) in &mut self.0 {
            examples.sort_by_key(String::len);
            examples.dedup();
            out += &format!("\n{claim} ({}):\n", examples.len());
            for example in examples.iter().take(14) {
                out += &format!("  {example}\n");
            }
        }
        out
    }
}

#[test]
fn every_relation_agrees_with_the_values_a_type_holds() {
    // `BROOD_MODEL_ROUNDS=1000000 BROOD_MODEL_SEED=3` searches further than the suite does.
    let given = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(default)
    };
    let rounds = given("BROOD_MODEL_ROUNDS", 6_000);
    let items = universe();
    let singles: Vec<(usize, Ty)> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.is_single())
        .map(|(index, item)| (index, item.ty()))
        .collect();
    let mut dice = Dice(given("BROOD_MODEL_SEED", 20_261_227));
    let mut wrong = Wrong::default();
    let (mut inclusions, mut apart) = (0u64, 0u64);
    for _ in 0..rounds {
        let left = shape(&mut dice, 2, false, false);
        // Half the pairs are related, or the relations would hardly ever hold.
        let right = if dice.below(2) == 0 {
            Shape::Either(
                Box::new(left.clone()),
                Box::new(shape(&mut dice, 1, false, false)),
            )
        } else {
            shape(&mut dice, 2, false, false)
        };
        let (left_ty, right_ty) = (left.ty(), right.ty());
        // Whether each value is in the type, or `None` where the type may be wider than its shape
        // and what it does with the value is not known.
        let held = |shape: &Shape| -> Vec<Option<bool>> {
            let wider = shape.may_be_wider();
            let belongs = |item: &Item| match shape.holds(item, None) {
                false if wider && !item.is_single() => None,
                holds => Some(holds),
            };
            items.iter().map(belongs).collect()
        };
        let (mut in_left, mut in_right) = (held(&left), held(&right));
        let pair = format!("{left_ty}   AND   {right_ty}\n      {left:?}\n      {right:?}\n     ");

        for (shape, ty, inside) in [
            (&left, &left_ty, &mut in_left),
            (&right, &right_ty, &mut in_right),
        ] {
            for (index, single) in &singles {
                let belongs = inside[*index] == Some(true);
                if belongs && single.is_disjoint(ty) {
                    let claim = "a value of a type was found to be outside it";
                    wrong.note(claim, format!("{single} in {ty}   SHAPE {shape:?}"));
                } else if !belongs && shape.may_be_wider() && !single.is_disjoint(ty) {
                    inside[*index] = None;
                } else if !belongs && single.is_subtype(ty) {
                    let claim = "a value outside a type was found inside it";
                    wrong.note(claim, format!("{single} in {ty}   SHAPE {shape:?}"));
                }
            }
        }
        if left_ty.is_subtype(&right_ty) {
            inclusions += 1;
            if let Some(index) = (0..items.len())
                .find(|&index| in_left[index] == Some(true) && in_right[index] == Some(false))
            {
                wrong.note(
                    "A ⊆ B claimed, with a value of A outside B",
                    format!("{pair}   VALUE {}", items[index].ty()),
                );
            }
        }
        if left_ty.is_disjoint(&right_ty) {
            apart += 1;
            if let Some(index) = (0..items.len())
                .find(|&index| in_left[index] == Some(true) && in_right[index] == Some(true))
            {
                wrong.note(
                    "A and B claimed disjoint, with a value in both",
                    format!("{pair}   VALUE {}", items[index].ty()),
                );
            }
        }
        let union = left_ty.clone().union(right_ty.clone());
        let meet = left_ty.clone().intersect(right_ty.clone());
        let less = left_ty.clone().difference(right_ty.clone());
        let not = left_ty.clone().negate();
        for (index, single) in &singles {
            let (here, there) = (in_left[*index], in_right[*index]);
            let (yes, no) = (Some(true), Some(false));
            for (claim, belongs, result) in [
                (
                    "a value is lost by A ∪ B",
                    here == yes || there == yes,
                    &union,
                ),
                (
                    "a value is lost by A ∩ B",
                    here == yes && there == yes,
                    &meet,
                ),
                (
                    "a value is lost by A ∖ B",
                    here == yes && there == no,
                    &less,
                ),
                ("a value is lost by ¬A", here == no, &not),
            ] {
                if belongs && single.is_disjoint(result) {
                    wrong.note(claim, format!("{pair}   VALUE {single}   RESULT {result}"));
                }
            }
        }
    }
    assert!(
        inclusions > rounds / 10 && apart > rounds / 10,
        "too few relations held to say anything: {inclusions} inclusions, {apart} disjoint pairs"
    );
    assert!(wrong.0.is_empty(), "{}", wrong.report());
}
