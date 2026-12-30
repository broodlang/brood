use super::*;
use crate::core::value::Value;

#[test]
fn singletons_and_named_unions() {
    assert_eq!(
        Ty::NUMBER,
        Ty::of(Tag::Int)
            .union(Ty::of(Tag::Float))
            .union(Ty::of(Tag::Decimal))
            .union(Ty::of(Tag::Ratio))
    );
    assert_eq!(Ty::LIST, Ty::of(Tag::Nil).union(Ty::of(Tag::Pair)));
    assert!(Ty::of(Tag::Int).contains_tag(Tag::Int));
    assert!(!Ty::of(Tag::Int).contains_tag(Tag::Float));
}

#[test]
fn subtyping_is_set_inclusion() {
    assert!(Ty::of(Tag::Int).is_subtype(&Ty::NUMBER)); // int ⊆ number
    assert!(Ty::NUMBER.is_subtype(&Ty::ANY)); // number ⊆ any
    assert!(!Ty::NUMBER.is_subtype(&Ty::of(Tag::Int))); // number ⊄ int
    // ⊥ is a subtype of everything; everything is a subtype of ⊤.
    assert!(Ty::NEVER.is_subtype(&Ty::of(Tag::Str)));
    assert!(Ty::of(Tag::Str).is_subtype(&Ty::ANY));
    assert!(Ty::of(Tag::Int).is_subtype(&Ty::of(Tag::Int))); // reflexive
}

#[test]
fn intersection_and_disjointness() {
    assert_eq!(Ty::NUMBER.intersect(Ty::of(Tag::Int)), Ty::of(Tag::Int));
    assert_eq!(Ty::NUMBER.intersect(Ty::of(Tag::Str)), Ty::NEVER);
    assert!(Ty::NUMBER.is_disjoint(&Ty::LIST));
    assert!(!Ty::NUMBER.is_disjoint(&Ty::of(Tag::Float)));
}

#[test]
fn negation_and_difference() {
    assert_eq!(Ty::NEVER.negate(), Ty::ANY);
    assert_eq!(Ty::ANY.negate(), Ty::NEVER);
    let not_nil = Ty::of(Tag::Nil).negate();
    assert!(!not_nil.contains_tag(Tag::Nil));
    assert!(not_nil.contains_tag(Tag::Int));
    // number \ int = float ∪ decimal ∪ ratio  (ratio joined NUMBER with ADR-196)
    assert_eq!(
        Ty::NUMBER.difference(Ty::of(Tag::Int)),
        Ty::of(Tag::Float)
            .union(Ty::of(Tag::Decimal))
            .union(Ty::of(Tag::Ratio))
    );
}

#[test]
fn of_value_bridges_runtime_values() {
    // These Value variants are heap-free, so no Heap is needed. Int/bool carry
    // their *singleton* (B0 — literal-singleton precision), a subtype of the
    // flat tag; `nil` (no singleton refinement) stays flat.
    assert_eq!(Ty::of_value(Value::int(1)), Ty::int_lit(1));
    assert_eq!(Ty::of_value(Value::nil()), Ty::of(Tag::Nil));
    assert_eq!(Ty::of_value(Value::boolean(true)), Ty::bool_lit(true));
    // …and each singleton is still a subtype of its flat tag / of number.
    assert!(Ty::of_value(Value::int(1)).is_subtype(&Ty::of(Tag::Int)));
    assert!(Ty::of_value(Value::int(1)).is_subtype(&Ty::NUMBER));
    assert!(Ty::of_value(Value::boolean(true)).is_subtype(&Ty::of(Tag::Bool)));
}

#[test]
fn display_is_readable() {
    assert_eq!(Ty::NEVER.to_string(), "never");
    assert_eq!(Ty::ANY.to_string(), "any");
    assert_eq!(Ty::NUMBER.to_string(), "number");
    assert_eq!(Ty::LIST.to_string(), "list");
    assert_eq!(Ty::of(Tag::Int).to_string(), "int");
    assert_eq!(
        Ty::of(Tag::Int).union(Ty::of(Tag::Str)).to_string(),
        "int | string"
    );
}

#[test]
fn tested_by_maps_predicates_to_the_type_they_assert() {
    assert_eq!(Ty::tested_by("int?"), Some(Ty::of(Tag::Int)));
    assert_eq!(Ty::tested_by("number?"), Some(Ty::NUMBER));
    assert_eq!(Ty::tested_by("list?"), Some(Ty::LIST));
    assert_eq!(Ty::tested_by("nil?"), Some(Ty::of(Tag::Nil)));
    // fn? covers Brood closures and Rust builtins both.
    assert_eq!(
        Ty::tested_by("fn?"),
        Some(Ty::of(Tag::Fn).union(Ty::of(Tag::Native)))
    );
    // Non-tag predicates and unknown names don't narrow.
    assert_eq!(Ty::tested_by("empty?"), None);
    assert_eq!(Ty::tested_by("zero?"), None);
    assert_eq!(Ty::tested_by("frobnicate?"), None);
}

#[test]
fn single_tag_display_matches_tag_name() {
    // Contract point #9: a singleton Ty prints as its `type-of` / `Tag::name`
    // spelling, so a type named in a message reads the same as `type-of`
    // returns. (Locks errors / type-of / Ty against name drift.)
    for tag in ALL_TAGS {
        assert_eq!(Ty::of(tag).to_string(), tag.name());
    }
}

#[test]
fn tag_universe_is_consistent() {
    // Guards contract point #1: the bits, ALL_TAGS, and the universe size all
    // agree. `bit` is the `#[repr(u8)]` discriminant, so this also catches a
    // tag missing from (or misordered in) ALL_TAGS — the gap a plain
    // exhaustive match can't, since Rust can't enumerate enum variants.
    for (i, tag) in ALL_TAGS.iter().enumerate() {
        // ALL_TAGS is in discriminant/bit order, densely from 0.
        assert_eq!(
            bit(*tag),
            i as u32,
            "{} is out of order in ALL_TAGS",
            tag.name()
        );
        // Every atom's bit is inside the universe...
        assert!(bit(*tag) < TAG_COUNT);
        // ...so every singleton is a subtype of ANY (none falls outside ⊤).
        assert!(Ty::of(*tag).is_subtype(&Ty::ANY));
    }
    assert_eq!(
        UNIVERSE.count_ones(),
        TAG_COUNT,
        "universe must cover every atom"
    );
}

#[test]
fn pure_dynamic_is_consistent_with_every_inhabited_type() {
    let d = GradualTy::dynamic();
    assert!(d.is_dynamic());
    for t in [
        Ty::of(Tag::Int),
        Ty::NUMBER,
        Ty::of(Tag::Str),
        Ty::LIST,
        Ty::ANY,
    ] {
        assert!(
            d.consistent_with(t.clone()),
            "dynamic() should be consistent with {t}"
        );
    }
}

#[test]
fn bounded_dynamic_still_discriminates() {
    // dynamic(number) defers within numbers but is still caught against string.
    let dnum = GradualTy::dynamic_within(Ty::NUMBER);
    assert!(dnum.consistent_with(Ty::of(Tag::Int)));
    assert!(dnum.consistent_with(Ty::of(Tag::Float)));
    assert!(!dnum.consistent_with(Ty::of(Tag::Str)));
}

#[test]
fn static_gradual_is_plain_subtyping() {
    // Flag clear → consistent_with is exactly set inclusion.
    assert!(GradualTy::stat(Ty::of(Tag::Int)).consistent_with(Ty::NUMBER));
    assert!(!GradualTy::stat(Ty::NUMBER).consistent_with(Ty::of(Tag::Int)));
}

#[test]
fn composes_with_set_operations() {
    let g = GradualTy::dynamic_within(Ty::of(Tag::Int)).union(GradualTy::stat(Ty::of(Tag::Str)));
    assert_eq!(g.bound, Ty::of(Tag::Int).union(Ty::of(Tag::Str)));
    assert!(g.is_dynamic()); // dynamic propagates through the union
}

#[test]
fn static_union_stays_static() {
    let g = GradualTy::stat(Ty::of(Tag::Int)).union(GradualTy::stat(Ty::of(Tag::Str)));
    assert!(!g.is_dynamic());
}

#[test]
fn dynamic_vs_never_is_the_degenerate_case() {
    // Nothing inhabits NEVER, so even dynamic() can't be used there...
    assert!(!GradualTy::dynamic().consistent_with(Ty::NEVER));
    // ...while a *static* NEVER (⊥) is a subtype of every type.
    assert!(GradualTy::stat(Ty::NEVER).consistent_with(Ty::of(Tag::Int)));
}

// ---- the set algebra obeys the lattice laws, over a representative sample ----

// Deliberately **flat** types only — no refined (element-typed / arrow)
// types. `negate` widens a refinement (see `Ty::negate`, the doc at
// ~line 291), so double-negation and De Morgan are exact *only* for flat
// types and would fail here for a refined one. That widening is intentional
// (advisory soundness), so it's excluded from the laws and pinned on its own
// in `negate_of_a_refined_type_is_a_sound_overapproximation` /
// `double_negation_widens_a_refined_type`.
fn sample_tys() -> Vec<Ty> {
    let mut v = vec![Ty::NEVER, Ty::ANY, Ty::NUMBER, Ty::LIST];
    for t in ALL_TAGS {
        v.push(Ty::of(t));
    }
    v.push(Ty::of(Tag::Int).union(Ty::of(Tag::Str)));
    v.push(Ty::NUMBER.union(Ty::of(Tag::Nil)));
    v
}

#[test]
fn lattice_laws_hold() {
    // `Ty` is no longer `Copy` (the arrow refinement), so the by-value set
    // ops `.clone()` their operands here; the sample is all flat, so this is
    // exactly the pre-Step-5 algebra.
    let s = sample_tys();
    for a in &s {
        assert_eq!(a.clone().union(Ty::NEVER), *a, "∪⊥ identity");
        assert_eq!(a.clone().intersect(Ty::ANY), *a, "∩⊤ identity");
        assert_eq!(a.clone().union(a.clone()), *a, "∪ idempotent");
        assert_eq!(a.clone().intersect(a.clone()), *a, "∩ idempotent");
        assert_eq!(a.clone().union(a.clone().negate()), Ty::ANY, "complement ∪");
        assert_eq!(
            a.clone().intersect(a.clone().negate()),
            Ty::NEVER,
            "complement ∩"
        );
        assert_eq!(a.clone().negate().negate(), *a, "double negation");
        for b in &s {
            assert_eq!(
                a.clone().union(b.clone()),
                b.clone().union(a.clone()),
                "∪ commutes"
            );
            assert_eq!(
                a.clone().intersect(b.clone()),
                b.clone().intersect(a.clone()),
                "∩ commutes"
            );
            // subtyping IS set inclusion: a ⊆ b ⟺ a ∩ b = a
            assert_eq!(
                a.is_subtype(b),
                a.clone().intersect(b.clone()) == *a,
                "subtype ⟺ inclusion"
            );
            // disjoint IS empty intersection
            assert_eq!(
                a.is_disjoint(b),
                a.clone().intersect(b.clone()).is_never(),
                "disjoint ⟺ ∅"
            );
            // De Morgan
            assert_eq!(
                a.clone().union(b.clone()).negate(),
                a.clone().negate().intersect(b.clone().negate()),
                "De Morgan"
            );
        }
    }
}

// A tuple shape refines the VECTOR member only; a term that also admits a `pair` has
// unknown elements. Reporting the tuple's elements for the whole term is the accepting
// direction of unsound — it produced a checker false positive (see `check/tests.rs`,
// `a_tuple_shape_does_not_leak_onto_a_pair_member_through_first`).
#[test]
fn elem_of_a_tuple_shape_unioned_with_a_bare_pair_is_unknown() {
    let t = Ty::tuple_of(vec![Ty::int_lit(0)]).union(Ty::of(Tag::Pair));
    assert_eq!(t.elem_ty(), None, "{t}");
    // vector-only: the tuple's elements ARE the elements
    assert_eq!(
        Ty::tuple_of(vec![Ty::int_lit(0)]).elem_ty(),
        Some(Ty::int_lit(0))
    );
    // an explicit elem refinement is scoped to every seq member, so it still answers
    assert_eq!(
        Ty::list_of(Ty::of(Tag::Int)).elem_ty(),
        Some(Ty::of(Tag::Int))
    );
}

// `bytes` and `map` answer for their elements by KIND rather than by a refinement — an
// octet, and a `[key value]` entry. Both derivations speak for the whole term, so both
// require that the term admit exactly ONE collection: a value that may be a map or a list
// has unknown elements, the same reason a tuple beside a `pair` does.
#[test]
fn a_derived_element_type_needs_the_term_to_admit_one_collection() {
    assert_eq!(
        Ty::of(Tag::Bytes).elem_ty(),
        Some(Ty::int_in(Range::new(Some(0), Some(255))))
    );
    assert_eq!(
        Ty::map_of(Ty::of(Tag::Str), Ty::of(Tag::Int)).elem_ty(),
        Some(Ty::tuple_of(vec![Ty::of(Tag::Str), Ty::of(Tag::Int)]))
    );
    // a map the checker knows nothing about declines: an unrefined map type covers a
    // NOMINAL record too, and a record may implement Seqable — walking as whatever that
    // impl yields rather than as entries
    assert_eq!(Ty::of(Tag::Map).elem_ty(), None);
    // two collections in one term: neither derivation may speak. (A refinement the type
    // CARRIES is a different matter — it was put on the sequence members deliberately,
    // and a demand like "a seqable of numbers" is exactly that shape.)
    let bytes_or_vector = Ty::of(Tag::Bytes).union(Ty::of(Tag::Vector));
    assert_eq!(bytes_or_vector.elem_ty(), None, "{bytes_or_vector}");
    // …and the derivations must not reach the RENDERER, which speaks only for the
    // element-refinement-bearing kinds: `bytes` is `bytes`, not `bytes<int>`
    assert_eq!(Ty::of(Tag::Bytes).to_string(), "bytes");
    assert_eq!(Ty::of(Tag::Map).to_string(), "map");
}

// A union with `nil` WIDENS a tuple away — `nil | (tuple 1)` is `nil | vector<1>`. Pinned
// because `infer::provably_non_empty` leans on it: `nil` is the empty case, so reading "has
// a first element" off a tuple shape is only sound while a shape cannot survive beside a
// nil. It also keeps that function's vector gate honest — the gate cannot fire today, and
// this test is what would tell us the day the union starts preserving the shape.
#[test]
fn a_union_with_nil_widens_a_tuple_shape_away() {
    let t = Ty::tuple_of(vec![Ty::int_lit(1)]).union(Ty::of(Tag::Nil));
    assert_eq!(t.to_string(), "nil | vector<1>");
    assert!(t.tuple_elems().is_none(), "{t}");
    // …and the record shape, which does NOT widen, is why that case needs its own gate
    let r = Ty::of(Tag::Map).union(Ty::of(Tag::Nil));
    assert!(!r.is_subtype(&Ty::of(Tag::Map)), "{r}");
}

#[test]
fn subtyping_is_reflexive_and_transitive() {
    let s = sample_tys();
    for a in &s {
        assert!(a.is_subtype(a));
        for b in &s {
            for c in &s {
                if a.is_subtype(b) && b.is_subtype(c) {
                    assert!(a.is_subtype(c), "subtype transitivity");
                }
            }
        }
    }
}

// ---- structured (arrow) types — Step 5+, ADR-078 ----

fn arr(params: Vec<Ty>, ret: Ty) -> Ty {
    Ty::arrow(Sig::new(params, ret))
}

#[test]
fn arrow_renders_as_an_arrow() {
    assert_eq!(
        arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int)).to_string(),
        "(int) -> int"
    );
    assert_eq!(
        arr(vec![Ty::of(Tag::Int), Ty::of(Tag::Str)], Ty::NUMBER).to_string(),
        "(int, string) -> number"
    );
    // A bare "any function" (no refinement) prints as the one word the language has.
    // Not `fn | native`, which names a kind no Brood program can observe:
    // `(type-of inc)` is `:fn` and `(fn? inc)` is true for a builtin and a closure
    // alike. See `the_two_function_members_render_as_the_one_word_the_language_has`.
    assert_eq!(Ty::of_tags(&[Tag::Fn, Tag::Native]).to_string(), "fn");
}

#[test]
fn arrow_subtyping_is_contravariant_then_covariant() {
    // (number) -> int  <:  (int) -> number
    //   params contravariant: int ⊆ number ✓     result covariant: int ⊆ number ✓
    let wide_in_narrow_out = arr(vec![Ty::NUMBER], Ty::of(Tag::Int));
    let narrow_in_wide_out = arr(vec![Ty::of(Tag::Int)], Ty::NUMBER);
    assert!(wide_in_narrow_out.is_subtype(&narrow_in_wide_out));
    assert!(!narrow_in_wide_out.is_subtype(&wide_in_narrow_out));
    // an unrefined "any function" is not a subtype of a specific arrow
    let any_fn = Ty::of_tags(&[Tag::Fn, Tag::Native]);
    assert!(!any_fn.is_subtype(&narrow_in_wide_out));
    // ...but a specific arrow *is* a subtype of "any function"
    assert!(narrow_in_wide_out.is_subtype(&any_fn));
}

#[test]
fn arrow_arity_matters_for_subtyping() {
    let unary = arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int));
    let binary = arr(vec![Ty::of(Tag::Int), Ty::of(Tag::Int)], Ty::of(Tag::Int));
    assert!(!unary.is_subtype(&binary));
    assert!(!binary.is_subtype(&unary));
}

#[test]
fn union_keeps_a_lone_arrow_but_widens_two() {
    let f = arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int));
    let g = arr(vec![Ty::of(Tag::Str)], Ty::of(Tag::Str));
    // int ∪ (int -> int): only one side contributes functions → arrow survives.
    let mixed = Ty::of(Tag::Int).union(f.clone());
    assert!(mixed.contains_tag(Tag::Int));
    assert_eq!(mixed.as_arrow(), f.as_arrow());
    // two distinct arrows can't be ONE arrow — the union keeps both terms, and the
    // single-arrow accessor reports none for it (an *intersection* of arrows is what
    // `overload_of` is for; this is a union).
    let widened = f.clone().union(g);
    assert!(widened.contains_tag(Tag::Fn));
    assert_eq!(widened.as_arrow(), None);
}

#[test]
fn intersect_narrows_to_the_known_arrow() {
    let f = arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int));
    let any_fn = Ty::of_tags(&[Tag::Fn, Tag::Native]); // unrefined
    // refined ∩ any-function → keep the refinement (narrowing via fn? guard).
    assert_eq!(f.clone().intersect(any_fn).as_arrow(), f.as_arrow());
}

#[test]
fn disjointness_ignores_arrow_mismatch() {
    // Two incompatible arrows are still both functions — NOT disjoint, so the
    // advisory checker never raises a false positive off an arrow mismatch.
    let f = arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int));
    let g = arr(vec![Ty::of(Tag::Str)], Ty::of(Tag::Str));
    assert!(!f.is_disjoint(&g));
    // a function and a non-function are disjoint (tags don't overlap).
    assert!(f.is_disjoint(&Ty::of(Tag::Int)));
}

// ---- overloaded arrows (intersection of arrows) — ADR-116 ----

#[test]
fn intersect_of_two_distinct_arrows_builds_an_overload() {
    let f = arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int));
    let g = arr(vec![Ty::of(Tag::Bool)], Ty::of(Tag::Bool));
    // (int -> int) and (bool -> bool): two distinct sigs → a real overload,
    // not the old "widen to any function" behavior.
    let overloaded = f.clone().intersect(g.clone());
    assert_eq!(overloaded.as_arrow(), None);
    let sigs = overloaded.overload_sigs().expect("expected an overload");
    assert_eq!(sigs.len(), 2);
    assert!(sigs.contains(f.as_arrow().unwrap()));
    assert!(sigs.contains(g.as_arrow().unwrap()));
}

#[test]
fn intersect_of_identical_arrows_collapses_to_a_single_arrow() {
    let f = arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int));
    let f_again = arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int));
    // Same backward-compatible collapse `merge_intersect` already gave —
    // two equal sigs are just one, no overload needed.
    let same = f.clone().intersect(f_again);
    assert_eq!(same.as_arrow(), f.as_arrow());
    assert_eq!(same.overload_sigs(), None);
}

#[test]
fn intersect_with_any_function_keeps_the_others_candidates_unchanged() {
    let f = arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int));
    let g = arr(vec![Ty::of(Tag::Bool)], Ty::of(Tag::Bool));
    let overloaded = f.clone().intersect(g.clone());
    let any_fn = Ty::of_tags(&[Tag::Fn, Tag::Native]); // unrefined
    // any_fn ∩ overloaded and overloaded ∩ any_fn both keep the overload
    // untouched (one side contributes zero candidates).
    assert_eq!(
        any_fn.clone().intersect(overloaded.clone()).overload_sigs(),
        overloaded.overload_sigs()
    );
    assert_eq!(
        overloaded.clone().intersect(any_fn).overload_sigs(),
        overloaded.overload_sigs()
    );
}

#[test]
fn intersect_accumulates_three_distinct_arrows() {
    // (and (int->int) (bool->bool) (string->string)) — folding the
    // pairwise `intersect` the `(and A B C)` grammar already does.
    let f = arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int));
    let g = arr(vec![Ty::of(Tag::Bool)], Ty::of(Tag::Bool));
    let h = arr(vec![Ty::of(Tag::Str)], Ty::of(Tag::Str));
    let acc = f.clone().intersect(g.clone()).intersect(h.clone());
    let sigs = acc.overload_sigs().expect("expected an overload");
    assert_eq!(sigs.len(), 3);
    for expected in [f, g, h] {
        assert!(sigs.contains(expected.as_arrow().unwrap()));
    }
}

#[test]
fn overload_renders_each_arm_joined_by_and() {
    let f = arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int));
    let g = arr(vec![Ty::of(Tag::Bool)], Ty::of(Tag::Bool));
    // The arms are a set, kept in canonical (rendering) order — so `f ∩ g` and `g ∩ f`
    // are one `Ty` and print the same.
    assert_eq!(
        f.clone().intersect(g.clone()).to_string(),
        "(bool) -> bool and (int) -> int"
    );
    assert_eq!(f.clone().intersect(g.clone()), g.intersect(f));
}

#[test]
fn overload_subtyping_is_conservative_but_sound() {
    let f = arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int));
    let g = arr(vec![Ty::of(Tag::Bool)], Ty::of(Tag::Bool));
    let overloaded = f.clone().intersect(g.clone());
    // A value satisfying the overload also satisfies each arm on its own.
    assert!(overloaded.is_subtype(&f));
    assert!(overloaded.is_subtype(&g));
    // A single arrow is NOT a subtype of an overload requiring a second,
    // unrelated arm it doesn't carry.
    assert!(!f.is_subtype(&overloaded));
    // The overload is (trivially) a subtype of itself and of "any function".
    assert!(overloaded.is_subtype(&overloaded));
    let any_fn = Ty::of_tags(&[Tag::Fn, Tag::Native]);
    assert!(overloaded.is_subtype(&any_fn));
}

#[test]
fn overload_is_disjoint_only_on_tags_like_every_other_refinement() {
    let f = arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int));
    let g = arr(vec![Ty::of(Tag::Bool)], Ty::of(Tag::Bool));
    let h = arr(vec![Ty::of(Tag::Str)], Ty::of(Tag::Str));
    let overloaded = f.intersect(g);
    // Still both functions — never disjoint off a refinement mismatch.
    assert!(!overloaded.is_disjoint(&h));
}

// ---- structured (element) types — Step 5+, ADR-078 slice 2 ----

#[test]
fn sequence_types_render_with_element() {
    assert_eq!(Ty::vector_of(Ty::of(Tag::Int)).to_string(), "vector<int>");
    assert_eq!(Ty::list_of(Ty::NUMBER).to_string(), "list<number>");
    assert_eq!(
        Ty::vector_of(Ty::of(Tag::Int).union(Ty::of(Tag::Str))).to_string(),
        "vector<int | string>"
    );
    // a bare vector (no element refinement) still prints as its tag
    assert_eq!(Ty::of(Tag::Vector).to_string(), "vector");
    // `nil | list<E>` (the shape a `(map …)`/`(seq/filter …)` result carries)
    // names the nil rather than hiding it.
    assert_eq!(
        Ty::list_of(Ty::of(Tag::Int))
            .union(Ty::of(Tag::Nil))
            .to_string(),
        "nil | list<int>"
    );
}

// ---- record/shape types — Step 5+, ADR-115 ----

fn rec(fields: &[(&str, Ty, bool)]) -> Ty {
    Ty::record_of(field_map(fields))
}

/// The `(record &open …)` counterpart — a shape that admits keys it doesn't declare.
fn rec_open(fields: &[(&str, Ty, bool)]) -> Ty {
    Ty::record_of_open(field_map(fields))
}

fn field_map(fields: &[(&str, Ty, bool)]) -> BTreeMap<value::Symbol, (Ty, bool)> {
    let mut m = BTreeMap::new();
    for (name, ty, required) in fields {
        m.insert(value::intern(name), (ty.clone(), *required));
    }
    m
}

#[test]
fn record_renders_as_a_field_shape() {
    let r = rec(&[
        ("name", Ty::of(Tag::Str), true),
        ("age", Ty::of(Tag::Int), false),
    ]);
    // Sorted by field name, `?` marks the optional field.
    assert_eq!(r.to_string(), "{age?: int, name: string}");
    // A bare record with no fields renders as an empty shape.
    assert_eq!(rec(&[]).to_string(), "{}");
}

#[test]
fn record_subtyping_is_width_and_depth_but_conservative() {
    // Depth: a narrower field type is a subtype when both sides agree the
    // field is required.
    let narrow = rec(&[("a", Ty::of(Tag::Int), true)]);
    let wide = rec(&[("a", Ty::NUMBER, true)]);
    assert!(narrow.is_subtype(&wide));
    assert!(!wide.is_subtype(&narrow));

    // Width: extra fields are fine when the supertype is **open** — that is what open
    // means. Into a CLOSED supertype they are not (ADR-264): `{a: int}` closed says
    // `:b` is absent, and a value carrying `:b` is not one of its values.
    let two_fields = rec(&[("a", Ty::of(Tag::Int), true), ("b", Ty::of(Tag::Str), true)]);
    let one_field = rec(&[("a", Ty::of(Tag::Int), true)]);
    let one_field_open = rec_open(&[("a", Ty::of(Tag::Int), true)]);
    assert!(two_fields.is_subtype(&one_field_open));
    assert!(!two_fields.is_subtype(&one_field));
    // Closed IS a subtype of open with the same fields — it promises more.
    assert!(one_field.is_subtype(&one_field_open));
    assert!(!one_field_open.is_subtype(&one_field));
    // Not the reverse on width either — `one_field` doesn't declare `b` at all.
    assert!(!one_field.is_subtype(&two_fields));
    assert!(!one_field_open.is_subtype(&two_fields));

    // A required field in `other` must also be required in `self` — an
    // optional field isn't guaranteed present, so it can't satisfy a
    // required one.
    let a_optional = rec(&[("a", Ty::of(Tag::Int), false)]);
    let a_required = rec(&[("a", Ty::of(Tag::Int), true)]);
    assert!(!a_optional.is_subtype(&a_required));
    // The reverse holds: a required field trivially satisfies "optional".
    assert!(a_required.is_subtype(&a_optional));

    // Absence is now *reasoned about*, not declined (ADR-264): a CLOSED `{}` carries no
    // `:a`, and `{a?: int}` reads `:a` as `int | nil`, so the subtype relation holds —
    // where the old open-only rule had to refuse it as unprovable.
    let bare = rec(&[]);
    assert!(bare.is_subtype(&a_optional));
    // An OPEN `{}` still isn't: it may carry an `:a` of any type at all.
    assert!(!rec_open(&[]).is_subtype(&a_optional));
}

#[test]
fn record_is_a_subtype_of_map_with_keyword_keys() {
    // A closed record IS a map with keyword keys, so it satisfies a
    // `map<keyword, any>` annotation (config maps / option bags), e.g.
    // `(config/window-mode {:fullscreen :maximized})`.
    let r = rec(&[("fullscreen", Ty::of_value(value::kw("maximized")), true)]);
    let map_kw_any = Ty::map_of(Ty::of(Tag::Keyword), Ty::ANY);
    assert!(r.is_subtype(&map_kw_any));
    assert!(rec(&[]).is_subtype(&map_kw_any)); // an empty record too

    // Depth still bites: each field value must fit V. A string-valued field
    // fits `map<keyword, string>` but not `map<keyword, int>`.
    let str_rec = rec(&[("k", Ty::of(Tag::Str), true)]);
    assert!(str_rec.is_subtype(&Ty::map_of(Ty::of(Tag::Keyword), Ty::of(Tag::Str))));
    assert!(!str_rec.is_subtype(&Ty::map_of(Ty::of(Tag::Keyword), Ty::of(Tag::Int))));
}

#[test]
fn record_union_widens_on_field_mismatch_but_keeps_a_match() {
    let a = rec(&[("a", Ty::of(Tag::Int), true)]);
    let a_again = rec(&[("a", Ty::of(Tag::Int), true)]);
    let b = rec(&[("b", Ty::of(Tag::Str), true)]);

    // Identical field maps survive a union unchanged.
    assert_eq!(a.clone().union(a_again).record_fields(), a.record_fields());
    // Distinct field maps are kept as two terms (ADR-262); the accessor reports no
    // single declared shape for the union, as it did when the union widened.
    assert!(a.union(b).record_fields().is_none());
}

#[test]
fn record_disjointness_needs_a_required_conflicting_field() {
    // Two records are disjoint when they both constrain a field, it's
    // *required* on at least one side (so any value must carry it), and the
    // field types are disjoint — no value can be `a: int` and `a: string`
    // at once. Sound, mirroring the tuple case (only ever adds a genuine
    // disjoint verdict).
    let a = rec(&[("a", Ty::of(Tag::Int), true)]);
    let b = rec(&[("a", Ty::of(Tag::Str), true)]);
    assert!(a.is_disjoint(&b));
    // NOT disjoint when the conflicting field is optional on *both* sides —
    // a value omitting `a` satisfies both.
    let ao = rec_open(&[("a", Ty::of(Tag::Int), false)]);
    let bo = rec_open(&[("a", Ty::of(Tag::Str), false)]);
    assert!(!ao.is_disjoint(&bo));
    // When only one side mentions the field, it depends on the OTHER side's kind
    // (ADR-264). Open: the extra field is permitted, so they overlap.
    let just_b_open = rec_open(&[("b", Ty::of(Tag::Str), true)]);
    assert!(!rec_open(&[("a", Ty::of(Tag::Int), true)]).is_disjoint(&just_b_open));
    // Closed: `{a: int}` says `:b` is absent and `{b: string}` requires it — no value
    // is both. This is the discrimination a tagged union is made of.
    let just_b = rec(&[("b", Ty::of(Tag::Str), true)]);
    assert!(a.is_disjoint(&just_b));
    // NOT disjoint when the shared field's types overlap (`int ⊆ number`).
    let anum = rec(&[("a", Ty::NUMBER, true)]);
    assert!(!a.is_disjoint(&anum));
}

#[test]
fn negate_of_a_refined_type_is_a_sound_overapproximation() {
    // ¬(vector<int>) must be a *superset* of the true complement, so it has
    // to KEEP the `vector` tag — vectors holding a non-int element are in the
    // complement. The earlier impl dropped the tag (a subset), which could
    // manufacture a false `is_disjoint`.
    let nvi = Ty::vector_of(Ty::of(Tag::Int)).negate();
    assert!(nvi.contains_tag(Tag::Vector), "must keep the refined tag");
    // ...so it is NOT disjoint from another vector type — no false positive.
    assert!(!nvi.is_disjoint(&Ty::vector_of(Ty::of(Tag::Str))));
    assert!(!nvi.is_disjoint(&Ty::of(Tag::Vector)));
    // and it still admits the obviously-complement tags.
    assert!(nvi.contains_tag(Tag::Int));
    // Same widening for an arrow refinement: keep both function tags.
    let narr = arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int)).negate();
    assert!(narr.contains_tag(Tag::Fn) && narr.contains_tag(Tag::Native));
    // Flat negate is unchanged (exact): ¬int still excludes int.
    assert!(!Ty::of(Tag::Int).negate().contains_tag(Tag::Int));
}

#[test]
fn double_negation_round_trips_a_refined_type() {
    // A term subtracts (ADR-288), so the complement is exact and `¬¬` restores it; an
    // inexact `¬(vector int)` widened to `any` would teach a guard's else branch nothing.
    let vi = Ty::vector_of(Ty::of(Tag::Int));
    let once = vi.clone().negate();
    assert_ne!(once, Ty::ANY, "¬(vector<int>) is no longer everything");
    assert_eq!(once.clone().negate(), vi, "¬¬ restores the type");

    // The subtraction is what makes `T ∩ ¬T` empty — the property the widening destroyed.
    assert!(vi.clone().intersect(once).is_never(), "T ∩ ¬T is empty");
    assert!(
        Ty::tuple_of(vec![Ty::of(Tag::Int)])
            .intersect(Ty::tuple_of(vec![Ty::of(Tag::Int)]).negate())
            .is_never()
    );

    // …and a DIFFERENT structural type is not removed by it.
    assert!(
        !Ty::vector_of(Ty::of(Tag::Str))
            .intersect(Ty::vector_of(Ty::of(Tag::Int)).negate())
            .is_never()
    );

    // The empty vector is vacuously a `vector<string>`, so `vector<int>` is NOT inside
    // `¬vector<string>` — the two share `[]`. Exactness cuts both ways.
    assert!(!vi.is_subtype(&Ty::vector_of(Ty::of(Tag::Str)).negate()));
}

#[test]
fn element_type_is_covariant_under_subtyping() {
    // vector<int> <: vector<number>  (int ⊆ number; immutable seqs are covariant)
    assert!(Ty::vector_of(Ty::of(Tag::Int)).is_subtype(&Ty::vector_of(Ty::NUMBER)));
    assert!(!Ty::vector_of(Ty::NUMBER).is_subtype(&Ty::vector_of(Ty::of(Tag::Int))));
    // a specific element type <: an unrefined vector ("any elements")
    assert!(Ty::vector_of(Ty::of(Tag::Int)).is_subtype(&Ty::of(Tag::Vector)));
    // ...but "any elements" is NOT a subtype of a specific element type
    assert!(!Ty::of(Tag::Vector).is_subtype(&Ty::vector_of(Ty::of(Tag::Int))));
    // different containers don't subtype (tags differ)
    assert!(!Ty::vector_of(Ty::of(Tag::Int)).is_subtype(&Ty::list_of(Ty::of(Tag::Int))));
}

#[test]
fn element_refinement_widens_on_a_union_mismatch_but_keeps_a_match() {
    let vi = Ty::vector_of(Ty::of(Tag::Int));
    let vs = Ty::vector_of(Ty::of(Tag::Str));
    // vector<int> ∪ vector<string> keeps both terms (ADR-262), and the *accessor*
    // reports no single element type for the union — which is what every consumer
    // saw when the union widened, so none of them changed. See
    // `a_union_of_two_tuple_shapes_keeps_both` for what the terms now buy.
    let u = vi.clone().union(vs);
    assert!(u.contains_tag(Tag::Vector));
    assert_eq!(u.elem_ty(), None);
    // vector<int> ∪ vector<int> → vector<int> (agree → kept)
    assert_eq!(vi.clone().union(vi.clone()).elem_ty(), vi.elem_ty());
    // int ∪ vector<int> → only the vector side contributes elements → kept
    let mixed = Ty::of(Tag::Int).union(vi.clone());
    assert!(mixed.contains_tag(Tag::Int) && mixed.contains_tag(Tag::Vector));
    assert_eq!(mixed.elem_ty(), vi.elem_ty());
}

#[test]
fn element_disjointness_is_tags_only() {
    // vector<int> and vector<string> overlap (both vectors) — not disjoint, so
    // no false positive off an element mismatch.
    assert!(!Ty::vector_of(Ty::of(Tag::Int)).is_disjoint(&Ty::vector_of(Ty::of(Tag::Str))));
    // a vector and an int are disjoint (tags don't overlap).
    assert!(Ty::vector_of(Ty::of(Tag::Int)).is_disjoint(&Ty::of(Tag::Int)));
}

// ---- keyword-literal (singleton) types — ADR, keyword-only slice ----

/// `(or :a :b)` as a `Ty` — the union of two keyword singletons.
fn kw_union(names: &[&str]) -> Ty {
    names
        .iter()
        .map(|n| Ty::keyword_lit(value::intern(n)))
        .reduce(|a, b| a.union(b))
        .unwrap()
}

#[test]
fn keyword_literal_renders_as_its_value() {
    assert_eq!(
        Ty::keyword_lit(value::intern("maximized")).to_string(),
        ":maximized"
    );
    // a union keeps both (set-union is exact, not a widening); rendered sorted.
    assert_eq!(kw_union(&["a", "b"]).to_string(), ":a | :b");
    // mixed with another tag: the literals plus the open tag.
    assert_eq!(
        kw_union(&["maximized", "fullscreen"])
            .union(Ty::of(Tag::Nil))
            .to_string(),
        ":fullscreen | :maximized | nil"
    );
}

#[test]
fn keyword_literal_union_is_exact_but_open_keyword_widens() {
    // {:a} ∪ {:b} = {:a, :b} — exact, both kept.
    let u = kw_union(&["a", "b"]);
    let mut want = BTreeSet::new();
    want.insert(value::intern("a"));
    want.insert(value::intern("b"));
    assert_eq!(u.as_lit(), Some(&want));
    // {:a} ∪ keyword(any) → any keyword (open side wins).
    let widened = Ty::keyword_lit(value::intern("a")).union(Ty::of(Tag::Keyword));
    assert!(widened.contains_tag(Tag::Keyword));
    assert_eq!(widened.as_lit(), None);
}

#[test]
fn keyword_literal_subtyping() {
    let ab = kw_union(&["a", "b"]);
    // :a <: (:a | :b)
    assert!(Ty::keyword_lit(value::intern("a")).is_subtype(&ab));
    // (:a | :b) <: keyword(any)
    assert!(ab.is_subtype(&Ty::of(Tag::Keyword)));
    // :c ⊄ (:a | :b)
    assert!(!Ty::keyword_lit(value::intern("c")).is_subtype(&ab));
    // any keyword ⊄ a specific literal set
    assert!(!Ty::of(Tag::Keyword).is_subtype(&ab));
}

#[test]
fn keyword_literal_disjointness_is_precise() {
    let ab = kw_union(&["a", "b"]);
    // :c is provably not one of (:a | :b) → disjoint → the checker can warn.
    assert!(Ty::keyword_lit(value::intern("c")).is_disjoint(&ab));
    // :a overlaps → not disjoint.
    assert!(!Ty::keyword_lit(value::intern("a")).is_disjoint(&ab));
    // any keyword could be :a → NOT provably disjoint (no false positive).
    assert!(!Ty::of(Tag::Keyword).is_disjoint(&ab));
    // a non-keyword is disjoint by tags as before.
    assert!(ab.is_disjoint(&Ty::of(Tag::Int)));
    // sharing another tag (nil) means not disjoint even if keywords differ.
    let c_or_nil = Ty::keyword_lit(value::intern("c")).union(Ty::of(Tag::Nil));
    let ab_or_nil = ab.clone().union(Ty::of(Tag::Nil));
    assert!(!c_or_nil.is_disjoint(&ab_or_nil));
}

#[test]
fn keyword_literal_intersection() {
    // (:a | :b) ∩ (:b | :c) = {:b}
    let inter = kw_union(&["a", "b"]).intersect(kw_union(&["b", "c"]));
    let mut want = BTreeSet::new();
    want.insert(value::intern("b"));
    assert_eq!(inter.as_lit(), Some(&want));
    // (:a) ∩ (:b) = never (empty literal set clears the keyword tag).
    let empty = Ty::keyword_lit(value::intern("a")).intersect(Ty::keyword_lit(value::intern("b")));
    assert!(empty.is_never());
    // (:a | :b) ∩ keyword(any) = (:a | :b) (narrower wins).
    let narrowed = kw_union(&["a", "b"]).intersect(Ty::of(Tag::Keyword));
    assert_eq!(narrowed.as_lit(), kw_union(&["a", "b"]).as_lit());
}

// ---- int-literal (singleton) types — ADR-117 ----

/// `(or 1 2)` as a `Ty` — the union of two int singletons.
fn int_union(ns: &[i64]) -> Ty {
    ns.iter()
        .map(|&n| Ty::int_lit(n))
        .reduce(|a, b| a.union(b))
        .unwrap()
}

#[test]
fn int_literal_renders_as_its_value() {
    assert_eq!(Ty::int_lit(5).to_string(), "5");
    // a union keeps both (set-union is exact, not a widening); rendered sorted.
    assert_eq!(int_union(&[404, 200]).to_string(), "200 | 404");
    // mixed with another tag: the literals plus the open tag.
    assert_eq!(
        int_union(&[404, 200]).union(Ty::of(Tag::Nil)).to_string(),
        "200 | 404 | nil"
    );
}

#[test]
fn int_literal_union_is_exact_but_open_int_widens() {
    // {5} ∪ {6} = {5, 6} — exact, both kept.
    let u = int_union(&[5, 6]);
    let mut want = BTreeSet::new();
    want.insert(5);
    want.insert(6);
    assert_eq!(u.as_lit_int(), Some(&want));
    // {5} ∪ int(any) → any int (open side wins).
    let widened = Ty::int_lit(5).union(Ty::of(Tag::Int));
    assert!(widened.contains_tag(Tag::Int));
    assert_eq!(widened.as_lit_int(), None);
}

#[test]
fn int_literal_subtyping() {
    let ab = int_union(&[5, 6]);
    // 5 <: (5 | 6)
    assert!(Ty::int_lit(5).is_subtype(&ab));
    // (5 | 6) <: int(any)
    assert!(ab.is_subtype(&Ty::of(Tag::Int)));
    // 7 ⊄ (5 | 6)
    assert!(!Ty::int_lit(7).is_subtype(&ab));
    // any int ⊄ a specific literal set
    assert!(!Ty::of(Tag::Int).is_subtype(&ab));
}

#[test]
fn int_literal_disjointness_is_precise() {
    let ab = int_union(&[5, 6]);
    // 7 is provably not one of (5 | 6) → disjoint → the checker can warn.
    assert!(Ty::int_lit(7).is_disjoint(&ab));
    // 5 overlaps → not disjoint.
    assert!(!Ty::int_lit(5).is_disjoint(&ab));
    // any int could be 5 → NOT provably disjoint (no false positive).
    assert!(!Ty::of(Tag::Int).is_disjoint(&ab));
    // a non-int is disjoint by tags as before.
    assert!(ab.is_disjoint(&Ty::of(Tag::Keyword)));
    // sharing another tag (nil) means not disjoint even if ints differ.
    let seven_or_nil = Ty::int_lit(7).union(Ty::of(Tag::Nil));
    let ab_or_nil = ab.clone().union(Ty::of(Tag::Nil));
    assert!(!seven_or_nil.is_disjoint(&ab_or_nil));
}

#[test]
fn int_literal_intersection() {
    // (5 | 6) ∩ (6 | 7) = {6}
    let inter = int_union(&[5, 6]).intersect(int_union(&[6, 7]));
    let mut want = BTreeSet::new();
    want.insert(6);
    assert_eq!(inter.as_lit_int(), Some(&want));
    // (5) ∩ (6) = never (empty literal set clears the int tag).
    let empty = Ty::int_lit(5).intersect(Ty::int_lit(6));
    assert!(empty.is_never());
    // (5 | 6) ∩ int(any) = (5 | 6) (narrower wins).
    let narrowed = int_union(&[5, 6]).intersect(Ty::of(Tag::Int));
    assert_eq!(narrowed.as_lit_int(), int_union(&[5, 6]).as_lit_int());
}

#[test]
fn keyword_and_int_literals_coexist_on_one_ty() {
    // (or :ok 5) — two independent literal-bearing tags on the same Ty,
    // with zero special-casing needed (different tag bits / fields).
    let mixed = Ty::keyword_lit(value::intern("ok")).union(Ty::int_lit(5));
    assert!(mixed.contains_tag(Tag::Keyword));
    assert!(mixed.contains_tag(Tag::Int));
    let mut want_kw = BTreeSet::new();
    want_kw.insert(value::intern("ok"));
    assert_eq!(mixed.as_lit(), Some(&want_kw));
    let mut want_int = BTreeSet::new();
    want_int.insert(5);
    assert_eq!(mixed.as_lit_int(), Some(&want_int));
    assert_eq!(mixed.to_string(), ":ok | 5");
    // Subtyping: :ok <: (or :ok 5), and 5 <: (or :ok 5).
    assert!(Ty::keyword_lit(value::intern("ok")).is_subtype(&mixed));
    assert!(Ty::int_lit(5).is_subtype(&mixed));
    // A different keyword or int is not a subtype.
    assert!(!Ty::keyword_lit(value::intern("no")).is_subtype(&mixed));
    assert!(!Ty::int_lit(6).is_subtype(&mixed));
}

// ---- bool-literal (singleton) types — ADR-120 ----

fn bool_union(bs: &[bool]) -> Ty {
    bs.iter()
        .map(|&b| Ty::bool_lit(b))
        .reduce(|a, b| a.union(b))
        .unwrap()
}

#[test]
fn bool_literal_renders_as_its_value() {
    assert_eq!(Ty::bool_lit(true).to_string(), "true");
    assert_eq!(Ty::bool_lit(false).to_string(), "false");
    // Both values IS `bool` — the domain is finite, so the two spellings are one type
    // (canonicalised; see `two_spellings_of_the_same_set_are_one_type`).
    assert_eq!(bool_union(&[true, false]).to_string(), "bool");
}

#[test]
fn bool_literal_union_is_exact_but_open_bool_widens() {
    // A union of literals keeps both, exactly — unlike every structural refinement,
    // which widens on mismatch.
    let mut want = BTreeSet::new();
    want.insert(true);
    let u = bool_union(&[true, true]);
    assert_eq!(u.as_lit_bool(), Some(&want));

    // …and once the set covers bool's whole (finite) domain it IS `bool`: the refinement
    // is dropped, so the two spellings do not survive as different types.
    assert_eq!(bool_union(&[true, false]).as_lit_bool(), None);
    assert_eq!(bool_union(&[true, false]), Ty::of(Tag::Bool));

    let widened = Ty::bool_lit(true).union(Ty::of(Tag::Bool));
    assert!(widened.contains_tag(Tag::Bool));
    assert_eq!(widened.as_lit_bool(), None);
}

#[test]
fn bool_literal_subtyping() {
    let t = Ty::bool_lit(true);
    let both = bool_union(&[true, false]);
    assert!(t.is_subtype(&both));
    assert!(both.is_subtype(&Ty::of(Tag::Bool)));
    assert!(!Ty::bool_lit(false).is_subtype(&t));
    assert!(!Ty::of(Tag::Bool).is_subtype(&t));
}

#[test]
fn bool_literal_disjointness_is_precise() {
    let t = Ty::bool_lit(true);
    let f = Ty::bool_lit(false);
    assert!(t.is_disjoint(&f));
    assert!(!Ty::of(Tag::Bool).is_disjoint(&t));
    assert!(t.is_disjoint(&Ty::of(Tag::Int)));
}

#[test]
fn bool_literal_intersection() {
    let both = bool_union(&[true, false]);
    let inter = both.clone().intersect(Ty::bool_lit(true));
    assert_eq!(inter.as_lit_bool(), Ty::bool_lit(true).as_lit_bool());
    let empty = Ty::bool_lit(true).intersect(Ty::bool_lit(false));
    assert!(empty.is_never());
}

// ---- string-literal (singleton) types — ADR-120 ----

fn str_union(ss: &[&str]) -> Ty {
    ss.iter()
        .map(|&s| Ty::str_lit(s))
        .reduce(|a, b| a.union(b))
        .unwrap()
}

#[test]
fn str_literal_renders_as_its_value() {
    assert_eq!(Ty::str_lit("hi").to_string(), "\"hi\"");
    assert_eq!(str_union(&["b", "a"]).to_string(), "\"a\" | \"b\"");
}

#[test]
fn str_literal_union_is_exact_but_open_str_widens() {
    let u = str_union(&["a", "b"]);
    let mut want = BTreeSet::new();
    want.insert("a".to_string());
    want.insert("b".to_string());
    assert_eq!(u.as_lit_str(), Some(&want));
    let widened = Ty::str_lit("a").union(Ty::of(Tag::Str));
    assert!(widened.contains_tag(Tag::Str));
    assert_eq!(widened.as_lit_str(), None);
}

#[test]
fn str_literal_subtyping() {
    let ab = str_union(&["a", "b"]);
    assert!(Ty::str_lit("a").is_subtype(&ab));
    assert!(ab.is_subtype(&Ty::of(Tag::Str)));
    assert!(!Ty::str_lit("c").is_subtype(&ab));
    assert!(!Ty::of(Tag::Str).is_subtype(&ab));
}

#[test]
fn str_literal_disjointness_is_precise() {
    let ab = str_union(&["a", "b"]);
    assert!(Ty::str_lit("c").is_disjoint(&ab));
    assert!(!Ty::str_lit("a").is_disjoint(&ab));
    assert!(!Ty::of(Tag::Str).is_disjoint(&ab));
    assert!(ab.is_disjoint(&Ty::of(Tag::Int)));
}

#[test]
fn str_literal_intersection() {
    let inter = str_union(&["a", "b"]).intersect(str_union(&["b", "c"]));
    let mut want = BTreeSet::new();
    want.insert("b".to_string());
    assert_eq!(inter.as_lit_str(), Some(&want));
    let empty = Ty::str_lit("a").intersect(Ty::str_lit("b"));
    assert!(empty.is_never());
}

#[test]
fn of_value_makes_a_keyword_singleton() {
    let t = Ty::of_value(value::kw("maximized"));
    assert_eq!(t.to_string(), ":maximized");
    assert!(t.is_subtype(&Ty::of(Tag::Keyword)));
}

#[test]
fn inferred_type_size_is_bounded_ki13() {
    // Building a list-of-list-of-… far past the cap must WIDEN (drop the deep refinement),
    // never retain the whole tree — otherwise `==`/`Hash`/`is_subtype` (recursive over the
    // `Arc` refinement DAG) go superlinear and inference hangs (KI-13). `bounded` runs in
    // every `seq_of`, so after many nestings the type stays within `MAX_TY_NODES`.
    let mut t = Ty::of(Tag::Int);
    for _ in 0..2000 {
        t = Ty::list_of(t);
    }
    assert!(
        t.node_count(MAX_TY_NODES * 8) <= MAX_TY_NODES,
        "a deeply nested inferred type must stay within MAX_TY_NODES, got {}",
        t.node_count(MAX_TY_NODES * 8)
    );
}

// ---- a union keeps its terms (ADR-262) ----
// One term carries one refinement per slot, so `(or (tuple int) (tuple string))` had
// no representation at all: both refinements were widened away and the type became
// bare `vector`. Sound, and it made the tagged-union idiom — the shape most Brood
// code returns — invisible to every check.

#[test]
fn a_union_of_two_tuple_shapes_keeps_both() {
    // Two positions differ, so the union is NOT a product and the terms stay apart
    // (one differing position merges exactly — see `tuples_of_one_arity_merge_by_position`).
    let a = Ty::tuple_of(vec![Ty::of(Tag::Int), Ty::of(Tag::Int)]);
    let b = Ty::tuple_of(vec![Ty::of(Tag::Str), Ty::of(Tag::Str)]);
    let u = a.clone().union(b.clone());
    assert_eq!(u.to_string(), "(tuple int, int) | (tuple string, string)");
    // Each alternative is still a subtype of the union…
    assert!(a.is_subtype(&u) && b.is_subtype(&u));
    // …and a shape neither admits is provably outside it.
    let c = Ty::tuple_of(vec![Ty::of(Tag::Int), Ty::of(Tag::Str)]);
    assert!(!c.is_subtype(&u));
    assert!(c.is_disjoint(&u));
}

#[test]
fn a_union_of_two_record_shapes_keeps_both() {
    let a = rec(&[("a", Ty::of(Tag::Int), true)]);
    let b = rec(&[("b", Ty::of(Tag::Str), true)]);
    let u = a.clone().union(b.clone());
    assert!(a.is_subtype(&u) && b.is_subtype(&u));
    // A record conflicting with *both* alternatives is disjoint from the union.
    let c = rec(&[("a", Ty::of(Tag::Str), true), ("b", Ty::of(Tag::Int), true)]);
    assert!(c.is_disjoint(&u));
    // …while one that satisfies an alternative is not.
    assert!(!a.is_disjoint(&u));
}

#[test]
fn a_union_still_merges_when_one_term_can_hold_it() {
    // Nothing that already had an exact single-term union pays for the new machinery:
    // agreeing refinements merge, and a side that contributes no refined member
    // carries the other's refinement through.
    let vi = Ty::vector_of(Ty::of(Tag::Int));
    assert_eq!(vi.clone().union(vi.clone()).elem_ty(), vi.elem_ty());
    let mixed = Ty::of(Tag::Int).union(vi.clone());
    assert_eq!(mixed.elem_ty(), vi.elem_ty());
    // Literal sets were always exact, and stay one term.
    let kw = kw_union(&["a", "b"]);
    assert_eq!(kw.to_string(), ":a | :b");
    assert!(kw.as_lit().is_some());
}

#[test]
fn a_union_absorbs_a_term_another_already_covers() {
    let vi = Ty::vector_of(Ty::of(Tag::Int));
    let v = Ty::of(Tag::Vector); // any vector
    // vector<int> ⊆ vector, so the union is just `vector` — one term, not two.
    assert_eq!(vi.clone().union(v.clone()).to_string(), "vector");
    assert_eq!(v.union(vi).to_string(), "vector");
}

#[test]
fn a_union_of_many_shapes_collapses_at_the_cap() {
    // Beyond `MAX_TY_TERMS` the terms merge by the old widening union, so a runaway
    // fixpoint can't grow a type without limit (the KI-13 property).
    let mut u = Ty::NEVER;
    for i in 0..12 {
        u = u.union(Ty::tuple_of(vec![Ty::int_lit(i)]));
    }
    assert!(
        u.alt_terms().is_none_or(|t| t.len() <= MAX_TY_TERMS),
        "terms must stay capped: {u}"
    );
    // Still a supertype of what went in — collapsing only ever widens.
    assert!(Ty::tuple_of(vec![Ty::int_lit(0)]).is_subtype(&u));
}

#[test]
fn a_refinement_accessor_reports_nothing_for_a_union() {
    // A refinement that holds for one term does not hold for the union, so every
    // accessor reports `None` there — exactly what a widened type reported before,
    // which is why no consumer had to change.
    let u = Ty::tuple_of(vec![Ty::of(Tag::Int), Ty::of(Tag::Int)])
        .union(Ty::tuple_of(vec![Ty::of(Tag::Str), Ty::of(Tag::Str)]));
    assert_eq!(u.tuple_elems(), None);
    assert_eq!(u.elem_ty(), None);
    let r = rec(&[("a", Ty::of(Tag::Int), true)]).union(rec(&[("b", Ty::of(Tag::Str), true)]));
    assert_eq!(r.record_fields(), None);
}

#[test]
fn union_equality_ignores_term_order() {
    // `A ∪ B` and `B ∪ A` are the same set — and every memo keyed on a `Ty` depends
    // on them comparing (and hashing) equal.
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let a = Ty::tuple_of(vec![Ty::of(Tag::Int)]);
    let b = Ty::tuple_of(vec![Ty::of(Tag::Str)]);
    let ab = a.clone().union(b.clone());
    let ba = b.union(a);
    assert_eq!(ab, ba);
    let hash = |t: &Ty| {
        let mut h = DefaultHasher::new();
        t.hash(&mut h);
        h.finish()
    };
    assert_eq!(hash(&ab), hash(&ba));
}

#[test]
fn negating_a_union_is_the_intersection_of_the_negations() {
    // De Morgan, and the flat case stays exact.
    let u = Ty::of(Tag::Int).union(Ty::of(Tag::Str));
    let n = u.clone().negate();
    assert!(n.is_disjoint(&u));
    assert!(!n.contains_tag(Tag::Int) && !n.contains_tag(Tag::Str));
    assert!(n.contains_tag(Tag::Nil));
}

#[test]
fn term_equality_distinguishes_every_refinement_slot() {
    // The compile-time half is the destructuring in `term_eq`/`hash_term` (a new slot
    // fails to compile until it is listed); this is the behavioural half — each slot
    // must actually *participate*, so a listed-but-unused field can't slip through
    // either. Two types differing only in slot N must compare unequal.
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let hash = |t: &Ty| {
        let mut h = DefaultHasher::new();
        t.hash(&mut h);
        h.finish()
    };
    let variants: Vec<(&str, Ty)> = vec![
        ("tags", Ty::of(Tag::Int)),
        (
            "arrow",
            Ty::arrow(Sig::new(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int))),
        ),
        (
            "overload",
            Ty::overload_of(vec![
                Sig::new(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int)),
                Sig::new(vec![Ty::of(Tag::Bool)], Ty::of(Tag::Bool)),
            ]),
        ),
        ("elem", Ty::vector_of(Ty::of(Tag::Int))),
        ("map_kv", Ty::map_of(Ty::of(Tag::Keyword), Ty::of(Tag::Int))),
        ("fields", rec(&[("a", Ty::of(Tag::Int), true)])),
        ("tuple", Ty::tuple_of(vec![Ty::of(Tag::Int)])),
        ("lit", Ty::keyword_lit(value::intern("a"))),
        ("lit_int", Ty::int_lit(5)),
        ("lit_bool", Ty::bool_lit(true)),
        ("lit_str", Ty::str_lit("s")),
    ];
    for (i, (name_a, a)) in variants.iter().enumerate() {
        for (name_b, b) in variants.iter().skip(i + 1) {
            assert_ne!(a, b, "`{name_a}` and `{name_b}` must not compare equal");
            assert_ne!(
                hash(a),
                hash(b),
                "`{name_a}` and `{name_b}` must not hash the same"
            );
        }
    }
}

// ---- algebraic properties, over a cross-product of representative types ----
//
// The tests above check one relation at a time against a hand-picked expectation.
// These check the relations *against each other*, over every pair (and triple) of a
// deliberately awkward corpus — flat unions, refined terms of every kind, multi-term
// unions, closed and open shapes. That is the shape of test that catches the bugs a
// per-case test cannot: `is_disjoint` and `intersect` answer the same question through
// completely separate code, and a review of this change found a defect (an open shape
// hiding a `map<K,V>` refinement) that exactly this cross-check would have flagged.
//
// A fixed corpus rather than a generator: deterministic, no dependency, and every
// failure names two concrete types you can paste into a REPL.
fn property_corpus() -> Vec<Ty> {
    vec![
        Ty::NEVER,
        Ty::ANY,
        Ty::of(Tag::Int),
        Ty::of(Tag::Str),
        Ty::of(Tag::Nil),
        Ty::NUMBER,
        Ty::LIST,
        Ty::of(Tag::Int).union(Ty::of(Tag::Str)),
        Ty::of(Tag::Nil).negate(),
        Ty::int_lit(5),
        Ty::int_lit(5).union(Ty::int_lit(6)),
        Ty::keyword_lit(value::intern("ok")),
        Ty::bool_lit(true),
        Ty::str_lit("x"),
        Ty::vector_of(Ty::of(Tag::Int)),
        Ty::vector_of(Ty::of(Tag::Str)),
        Ty::list_of(Ty::NUMBER),
        Ty::tuple_of(vec![Ty::of(Tag::Int)]),
        Ty::tuple_of(vec![Ty::of(Tag::Str)]),
        Ty::tuple_of(vec![Ty::of(Tag::Int), Ty::of(Tag::Str)]),
        Ty::map_of(Ty::of(Tag::Keyword), Ty::of(Tag::Int)),
        rec(&[("a", Ty::of(Tag::Int), true)]),
        rec(&[("a", Ty::of(Tag::Str), true)]),
        rec(&[("b", Ty::of(Tag::Int), true)]),
        rec(&[("a", Ty::of(Tag::Int), false)]),
        rec(&[]),
        rec_open(&[("a", Ty::of(Tag::Int), true)]),
        rec_open(&[]),
        // multi-term unions — the representation ADR-262 added
        Ty::tuple_of(vec![Ty::of(Tag::Int)]).union(Ty::tuple_of(vec![Ty::of(Tag::Str)])),
        rec(&[("a", Ty::of(Tag::Int), true)]).union(rec(&[("b", Ty::of(Tag::Str), true)])),
        Ty::vector_of(Ty::of(Tag::Int)).union(Ty::of(Tag::Nil)),
        Ty::vector_of(Ty::of(Tag::Int))
            .union(Ty::vector_of(Ty::of(Tag::Str)))
            .union(Ty::of(Tag::Int)),
        // a product covered only by SEVERAL alternatives together (the rule above)
        Ty::tuple_of(vec![Ty::of(Tag::Int).union(Ty::of(Tag::Str))]),
        // negative STRUCTURAL atoms (ADR-288) — the half a tag flip cannot express
        Ty::vector_of(Ty::of(Tag::Int)).negate(),
        Ty::tuple_of(vec![Ty::of(Tag::Int)]).negate(),
        rec(&[("a", Ty::of(Tag::Int), true)]).negate(),
        Ty::vector_of(Ty::of(Tag::Str)).intersect(Ty::vector_of(Ty::of(Tag::Int)).negate()),
        // negative literal atoms — the complement half of the lattice
        Ty::keyword_lit(value::intern("ok")).negate(),
        Ty::int_lit(5).negate(),
        Ty::keyword_lit(value::intern("ok"))
            .negate()
            .intersect(Ty::of(Tag::Keyword)),
        arr(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int)),
        // an intersection of arrows — the shape ADR-292's rule decides
        Ty::overload_of(vec![
            Sig::new(vec![Ty::of(Tag::Int)], Ty::of(Tag::Int)),
            Sig::new(vec![Ty::of(Tag::Bool)], Ty::of(Tag::Bool)),
        ]),
        // the callable type every callback parameter infers (ADR-272)
        Ty::of(Tag::Fn)
            .union(Ty::of(Tag::Native))
            .union(Ty::of(Tag::Keyword)),
        // ---- the STRUCTURED half: the refinements the flat corpus above never exercises.
        // lengths and intervals
        src_ty("(len string 3 3)"),
        src_ty("(len (vector int) 2 7)"),
        src_ty("(len (vector int) 2 2)"),
        src_ty("(int 0 _)"),
        src_ty("(int 0 10)"),
        Ty::str_lit("abc"),
        Ty::str_lit("abc").union(Ty::str_lit("x")),
        src_ty("(not \"x\")").intersect(src_ty("(not (len string 3 3))")),
        // list shapes — two positions, and the one-position shape that has no spelling
        src_ty("(list :ok int)"),
        Ty::list_shape_of(vec![Ty::of(Tag::Int)]),
        // a positional shape on a MIXED term
        src_ty("(or (tuple int) string)"),
        src_ty("(or (vector string) (len (vector int) 2 2) (len string 7 7))"),
        // a record shape and a uniform `map<K, V>` on one term
        src_ty("(and (record &open :a int) (map keyword int))"),
        rec(&[("a", Ty::of(Tag::Int), true), ("b", Ty::of(Tag::Str), true)]),
        src_ty("(map string int)"),
        // arrows with optional and rest parameters
        src_ty("(int &optional string -> int)"),
        src_ty("(int & any -> int)"),
        src_ty("(int string & any -> int)"),
        src_ty("(& any -> any)"),
        src_ty("(int -> any)"),
        src_ty("(any -> int)"),
        // recursive types — two different μs, and one under a constructor
        src_ty(JSON_SRC),
        src_ty(&format!("(vector {JSON_SRC})")),
        src_ty("(rec X (or nil int (vector X)))"),
    ]
}

/// A json-like recursive type, the shape `(type-alias json …)` produces.
const JSON_SRC: &str = "(rec X (or nil bool number string (vector X) (map string X)))";

/// A type written the way a `sig` writes it.
fn src_ty(src: &str) -> Ty {
    let mut heap = crate::core::heap::Heap::new();
    let form = crate::syntax::reader::read_one(&mut heap, src)
        .unwrap_or_else(|e| panic!("`{src}` does not parse: {e:?}"));
    super::check::annot::parse_type(&heap, form)
        .unwrap_or_else(|| panic!("`{src}` is not a type expression"))
}

// ---- the lattice LAWS over the whole corpus ----
//
// The relations are separate code paths that must agree with each other; each law below
// is one way they can drift. Violations are collected rather than failed one at a time, so a regression
// reads as the whole list of pairs it broke.

/// Every pair `(a, b)` of the corpus, with the operations already applied.
fn law_violations() -> Vec<String> {
    let corpus = property_corpus();
    let mut bad = Vec::new();
    let mut note = |message: String| {
        if bad.len() < 60 {
            bad.push(message);
        }
    };
    for a in &corpus {
        if !a.is_subtype(a) {
            note(format!("REFLEXIVE: `{a}` ⊄ itself"));
        }
        for depth in 0..3 {
            let widened = a.widened_below(depth);
            if !a.is_subtype(&widened) {
                note(format!(
                    "WIDEN: `{a}` ⊄ its widening below {depth}, `{widened}`"
                ));
            }
        }
        for b in &corpus {
            let (a_in_b, b_in_a) = (a.is_subtype(b), b.is_subtype(a));
            let union = a.clone().union(b.clone());
            let inter = a.clone().intersect(b.clone());
            if !a.is_subtype(&union) || !b.is_subtype(&union) {
                note(format!(
                    "UPPER: `{a}` ∪ `{b}` = `{union}` is not an upper bound"
                ));
            }
            if !inter.is_subtype(a) || !inter.is_subtype(b) {
                note(format!(
                    "LOWER: `{a}` ∩ `{b}` = `{inter}` is not a lower bound"
                ));
            }
            if union != b.clone().union(a.clone()) {
                note(format!("COMMUTE∪: `{a}` ∪ `{b}`"));
            }
            if inter != b.clone().intersect(a.clone()) {
                note(format!("COMMUTE∩: `{a}` ∩ `{b}`"));
            }
            if a_in_b && b_in_a && a != b {
                note(format!("CANON: `{a}` and `{b}` are one set, unequal"));
            }
            if a_in_b && inter != *a {
                note(format!(
                    "ABSORB∩: `{a}` ⊆ `{b}` but `{a}` ∩ `{b}` = `{inter}`"
                ));
            }
            if a_in_b && union != *b {
                note(format!(
                    "ABSORB∪: `{a}` ⊆ `{b}` but `{a}` ∪ `{b}` = `{union}`"
                ));
            }
            if inter.is_never() && inter != Ty::NEVER {
                note(format!("EMPTY: `{a}` ∩ `{b}` is empty but not `never`"));
            }
            if a.is_disjoint(b) && !inter.is_never() {
                note(format!("DISJOINT: `{a}` ⟂ `{b}` but ∩ = `{inter}`"));
            }
            if a_in_b {
                for c in &corpus {
                    if b.is_subtype(c) && !a.is_subtype(c) {
                        note(format!("TRANSITIVE: `{a}` ⊆ `{b}` ⊆ `{c}`"));
                    }
                }
            }
        }
    }
    bad
}

#[test]
fn the_lattice_laws_hold_over_the_structured_corpus() {
    let bad = law_violations();
    assert!(bad.is_empty(), "lattice law violations: {bad:#?}");
}

#[test]
fn a_term_may_be_covered_by_several_alternatives_at_once() {
    // The completeness direction of cross-term subtyping. `int | vector<int>`
    // merges into ONE term (the union is exact), and it fits inside the three-way union
    // only because its `int` half and its `vector` half land in DIFFERENT alternatives.
    // Requiring a single alternative to cover the whole term rejected it — a false
    // positive on any call passing such a value.
    let ints = Ty::of(Tag::Int);
    let vec_int = Ty::vector_of(ints.clone());
    let vec_str = Ty::vector_of(Ty::of(Tag::Str));

    let left = ints.clone().union(vec_int.clone());
    let right = vec_str.clone().union(vec_int.clone()).union(ints.clone());
    assert!(
        left.is_subtype(&right),
        "`{left}` is contained in `{right}` — its int half and its vector half are in          different alternatives"
    );

    // …and the sound direction still holds: a half that nothing covers is rejected.
    let unrelated = vec_str.union(Ty::of(Tag::Str));
    assert!(
        !left.is_subtype(&unrelated),
        "`{left}` is NOT contained in `{unrelated}` — nothing there admits an int"
    );

    // The projection is per tag, not per term, so a refinement that only part of the
    // union satisfies cannot leak: vector<int> is not covered by vector<string> alone.
    assert!(!vec_int.is_subtype(&Ty::vector_of(Ty::of(Tag::Str))));
}

#[test]
fn disjointness_agrees_with_intersection() {
    // The strongest cross-check available: two independent implementations of "do
    // these share a value". `is_disjoint` walks tags, literal sets and field readings;
    // `intersect` builds the actual intersection. They must not disagree.
    //
    // Only the *sound* direction is asserted as a law — claiming disjoint when the
    // intersection is inhabited would be a false positive, the one unacceptable class.
    // The converse (an empty intersection that `is_disjoint` won't confirm) is mere
    // incompleteness, so it is reported rather than failed, and the corpus is kept at
    // zero of them so a regression is visible.
    let corpus = property_corpus();
    let mut incomplete = Vec::new();
    for a in &corpus {
        for b in &corpus {
            let inter = a.clone().intersect(b.clone());
            if a.is_disjoint(b) {
                assert!(
                    inter.is_never(),
                    "UNSOUND: `{a}` and `{b}` reported disjoint, but their intersection \
                     is `{inter}`"
                );
            } else if inter.is_never() {
                incomplete.push(format!("{a} ∩ {b}"));
            }
        }
    }
    assert!(
        incomplete.is_empty(),
        "intersection is empty but `is_disjoint` says otherwise (incomplete, not \
         unsound) — new entries here mean the two answers drifted: {incomplete:#?}"
    );
}

#[test]
fn subtyping_agrees_with_the_other_relations() {
    let corpus = property_corpus();
    for a in &corpus {
        // Reflexive.
        assert!(a.is_subtype(a), "`{a}` is not a subtype of itself");
        for b in &corpus {
            let union = a.clone().union(b.clone());
            let inter = a.clone().intersect(b.clone());
            // A union is an upper bound; an intersection is a lower bound.
            assert!(a.is_subtype(&union), "`{a}` ⊄ `{a}` ∪ `{b}` = `{union}`");
            assert!(inter.is_subtype(a), "`{a}` ∩ `{b}` = `{inter}` ⊄ `{a}`");
            // Sharing a subtype means not disjoint — a non-empty `a` inside `b`
            // is a value they both contain.
            if a.is_subtype(b) && !a.is_never() {
                assert!(
                    !a.is_disjoint(b),
                    "`{a}` ⊆ `{b}` yet they are reported disjoint"
                );
            }
        }
    }
}

#[test]
fn union_and_intersection_are_commutative_as_sets() {
    // `A ∪ B` and `B ∪ A` are one set, and every memo keyed on a `Ty` depends on them
    // comparing *and hashing* equal — which the term representation makes a real
    // question rather than a syntactic given.
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let hash = |t: &Ty| {
        let mut h = DefaultHasher::new();
        t.hash(&mut h);
        h.finish()
    };
    let corpus = property_corpus();
    for a in &corpus {
        for b in &corpus {
            let (ab, ba) = (a.clone().union(b.clone()), b.clone().union(a.clone()));
            assert_eq!(ab, ba, "`{a}` ∪ `{b}` ≠ `{b}` ∪ `{a}`");
            assert_eq!(hash(&ab), hash(&ba), "`{ab}` and `{ba}` hash differently");
            let (ab, ba) = (
                a.clone().intersect(b.clone()),
                b.clone().intersect(a.clone()),
            );
            assert_eq!(ab, ba, "`{a}` ∩ `{b}` ≠ `{b}` ∩ `{a}`");
        }
    }
}

#[test]
fn a_complement_shares_nothing_with_what_it_negates() {
    // Exact for flat types; for a refined one the complement widens (it keeps the
    // refined tag), so the law is asserted where it must hold and the widening is
    // pinned separately by `negate_of_a_refined_type_is_a_sound_overapproximation`.
    for a in property_corpus().iter().filter(|t| t.is_flat()) {
        let n = a.clone().negate();
        assert!(
            a.clone().intersect(n.clone()).is_never(),
            "`{a}` ∩ ¬`{a}` = `{}` is not empty",
            a.clone().intersect(n)
        );
    }
}

#[test]
fn a_record_shape_answers_for_every_key() {
    // The reading that makes closedness composable: declared-required is the type,
    // declared-optional adds `nil` (it may be absent), and undeclared is the shape's
    // remainder — `nil` closed, `any` open.
    let closed = rec(&[
        ("a", Ty::of(Tag::Int), true),
        ("b", Ty::of(Tag::Str), false),
    ]);
    let (a, b, z) = (value::intern("a"), value::intern("b"), value::intern("zzz"));
    assert_eq!(closed.record_field_ty(a), Some(Ty::of(Tag::Int)));
    assert_eq!(
        closed.record_field_ty(b),
        Some(Ty::of(Tag::Str).union(Ty::of(Tag::Nil)))
    );
    assert_eq!(closed.record_field_ty(z), Some(Ty::of(Tag::Nil)));
    assert_eq!(
        rec_open(&[("a", Ty::of(Tag::Int), true)]).record_field_ty(z),
        Some(Ty::ANY)
    );
}

#[test]
fn a_field_read_over_a_union_of_shapes_is_the_union_of_the_readings() {
    // `{ok: int} | {error: string}` — `:ok` is `int` in one term and `nil` in the
    // other, so the union answers `int | nil`. This is what a closed shape buys.
    let ok = rec(&[("ok", Ty::of(Tag::Int), true)]);
    let err = rec(&[("error", Ty::of(Tag::Str), true)]);
    assert_eq!(
        ok.clone()
            .union(err.clone())
            .record_field_ty(value::intern("ok")),
        Some(Ty::of(Tag::Int).union(Ty::of(Tag::Nil)))
    );
    // The two alternatives are provably disjoint — each says the other's key is absent.
    assert!(ok.is_disjoint(&err));
}

#[test]
fn intersecting_record_shapes_is_exact() {
    // A guard narrows by intersection, so shapes must intersect precisely rather than
    // widening away the fact the guard established.
    let both = rec_open(&[("x", Ty::NUMBER, true)]).intersect(rec_open(&[
        ("x", Ty::of(Tag::Int), true),
        ("y", Ty::of(Tag::Str), true),
    ]));
    assert_eq!(
        both.record_field_ty(value::intern("x")),
        Some(Ty::of(Tag::Int))
    );
    // Contradictory shapes intersect to nothing at all — not to "some map".
    assert!(
        rec(&[("x", Ty::of(Tag::Int), true)])
            .intersect(rec(&[("y", Ty::of(Tag::Str), true)]))
            .is_never()
    );
}

#[test]
fn an_open_shape_renders_its_openness() {
    assert_eq!(
        rec(&[("a", Ty::of(Tag::Int), true)]).to_string(),
        "{a: int}"
    );
    assert_eq!(
        rec_open(&[("a", Ty::of(Tag::Int), true)]).to_string(),
        "{a: int, ...}"
    );
}

#[test]
fn a_union_is_never_flat() {
    // `is_flat` asks whether a type is exactly its tag set. A union's *head* term can
    // be refinement-free while the alternatives do the describing, so answering from
    // the head alone would answer about one term while reading as if it answered about
    // the type.
    assert!(
        !Ty::of(Tag::Int)
            .union(Ty::tuple_of(vec![Ty::of(Tag::Str)]))
            .is_flat()
    );
    assert!(Ty::of(Tag::Int).union(Ty::of(Tag::Str)).is_flat());
}

#[test]
fn an_open_shape_does_not_hide_a_map_kv_refinement() {
    // An intersection can carry both refinements. For a key the shape doesn't declare,
    // an OPEN shape says only `any`, while `map<K,V>` says `V | nil` — the sharper of
    // the two must win, or intersecting with a shape would lose precision.
    let both = Ty::map_of(Ty::of(Tag::Keyword), Ty::of(Tag::Int)).intersect(rec_open(&[(
        "a",
        Ty::of(Tag::Str),
        true,
    )]));
    assert_eq!(
        both.record_field_ty(value::intern("zzz")),
        Some(Ty::of(Tag::Int).union(Ty::of(Tag::Nil)))
    );
    assert_eq!(
        both.record_field_ty(value::intern("a")),
        Some(Ty::of(Tag::Str))
    );
    // A CLOSED shape's undeclared key is `nil` — it is absent, whatever a uniform
    // value type would say about the keys that ARE present.
    assert_eq!(
        Ty::map_of(Ty::of(Tag::Keyword), Ty::of(Tag::Int))
            .intersect(rec(&[("a", Ty::of(Tag::Str), true)]))
            .record_field_ty(value::intern("zzz")),
        Some(Ty::of(Tag::Nil))
    );
}

#[test]
fn an_intersection_of_element_and_tuple_types_is_a_lower_bound() {
    // Both were widening merges before the property tests went in: `vector<int> ∩
    // vector<string>` came out as plain `vector` — not even a subtype of either side —
    // and `(tuple int) ∩ (tuple string)` as `vector`, while `is_disjoint` (correctly)
    // called the same pair disjoint. Two answers to one question, contradicting.
    let vi = Ty::vector_of(Ty::of(Tag::Int));
    let vs = Ty::vector_of(Ty::of(Tag::Str));
    let both = vi.clone().intersect(vs);
    assert!(both.is_subtype(&vi), "`{both}` is not a lower bound");
    assert_eq!(both.elem_ty(), Some(Ty::NEVER)); // only the empty vector
    // A tuple's arity IS its shape, so no vector satisfies both.
    assert!(
        Ty::tuple_of(vec![Ty::of(Tag::Int)])
            .intersect(Ty::tuple_of(vec![Ty::of(Tag::Str)]))
            .is_never()
    );
    assert!(
        Ty::tuple_of(vec![Ty::of(Tag::Int)])
            .intersect(Ty::tuple_of(vec![Ty::of(Tag::Int), Ty::of(Tag::Int)]))
            .is_never()
    );
}

#[test]
fn to_source_round_trips_through_the_annotation_parser() {
    // The quick-fix that writes an inferred signature into a `(sig …)` must write the
    // type it showed. Anything that renders must parse back to an equal type — and
    // anything that cannot be written faithfully must decline (`None`) rather than
    // approximate, which is the whole contract.
    let mut interp = crate::Interp::new();
    for ty in property_corpus() {
        let Some(src) = ty.to_source() else { continue };
        let form = crate::syntax::reader::read_one(&mut interp.heap, &src)
            .unwrap_or_else(|e| panic!("`{src}` (from `{ty}`) does not parse: {e:?}"));
        let back = super::check::annot::parse_type(&interp.heap, form)
            .unwrap_or_else(|| panic!("`{src}` (from `{ty}`) is not a type expression"));
        assert_eq!(
            back, ty,
            "`{ty}` rendered as `{src}`, which reads back as `{back}`"
        );
    }
}

/// The members a range speaks for are written apart from the rest of the term they ride in.
#[test]
fn a_range_inside_a_wider_term_is_written() {
    let mut interp = crate::Interp::new();
    let nil = Ty::of(Tag::Nil);
    let from_zero = Ty::int_in(Range::at_least(0));
    let two_long = Ty::vector_of(Ty::of(Tag::Int)).with_len(Range::point(2));
    let short_list = Ty::list_of(Ty::of(Tag::Str)).with_len(Range::new(Some(1), Some(3)));
    for (ty, expected) in [
        (nil.clone().union(from_zero.clone()), "(or nil (int 0 _))"),
        (
            nil.clone().union(short_list.clone()),
            "(or nil (len (list string) 1 3))",
        ),
        (
            two_long.clone().union(Ty::of(Tag::Sym)),
            "(or symbol (len (vector int) 2 2))",
        ),
        (nil.clone().negate(), "(not nil)"),
        (
            Ty::list_of(nil.clone().negate()),
            "(len (list (not nil)) 1 _)",
        ),
        (
            nil.clone().union(Ty::bool_lit(false)).negate(),
            "(not (or false nil))",
        ),
        (
            Ty::list_shape_of(vec![Ty::of(Tag::Int)]),
            "(len (list int) 1 1)",
        ),
    ] {
        let source = ty.to_source();
        assert_eq!(source.as_deref(), Some(expected), "{ty}");
        let form = crate::syntax::reader::read_one(&mut interp.heap, expected).expect("reads");
        let back = super::check::annot::parse_type(&interp.heap, form).expect("a type");
        assert!(
            back.is_subtype(&ty) && ty.is_subtype(&back),
            "`{ty}` is written `{expected}`, which reads back as `{back}`"
        );
    }
}

/// A member that leaves a value out is written apart from the rest too. This declined, and what
/// was shown instead was the display form, which no `sig` can read.
#[test]
fn a_member_that_leaves_a_value_out_is_written_beside_others() {
    let mut interp = crate::Interp::new();
    let nil = Ty::of(Tag::Nil);
    let but = |tag: Tag, value: Ty| Ty::of(tag).intersect(value.negate());
    let keyword = |name: &str| Ty::keyword_lit(value::intern(name));
    let no_empty = but(Tag::Str, Ty::str_lit(""));
    for (ty, expected) in [
        (
            nil.clone().union(no_empty.clone()),
            r#"(or nil (and string (not "")))"#,
        ),
        (
            no_empty.clone().union(but(Tag::Int, Ty::int_lit(3))),
            r#"(or (and int (not 3)) (and string (not "")))"#,
        ),
        (
            nil.clone()
                .union(Ty::of(Tag::Sym))
                .union(but(Tag::Keyword, keyword("a").union(keyword("b")))),
            "(or nil symbol (and keyword (not (or :a :b))))",
        ),
        // a value named, beside one left out
        (
            Ty::int_lit(7).union(no_empty.clone()),
            r#"(or 7 (and string (not "")))"#,
        ),
        // nearly everything, which is written by what it leaves out: what the fuzzer found
        (
            nil.clone().union(no_empty.clone()).negate(),
            r#"(not (or nil (and string (not ""))))"#,
        ),
    ] {
        let source = ty.to_source();
        assert_eq!(source.as_deref(), Some(expected), "{ty}");
        let form = crate::syntax::reader::read_one(&mut interp.heap, expected).expect("reads");
        let back = super::check::annot::parse_type(&interp.heap, form).expect("a type");
        assert!(
            back.is_subtype(&ty) && ty.is_subtype(&back),
            "`{ty}` is written `{expected}`, which reads back as `{back}`"
        );
    }
}

#[test]
fn to_source_declines_what_it_cannot_write() {
    // `macro` has no spelling in the grammar, and neither does a LONE `native` — the
    // `fn` alias covers the two function members TOGETHER, which is the only form the
    // grammar can express and the only form the language can produce (`type-of` reports
    // `:fn` for both). Half of it would be a widening if written as `fn`, so it declines.
    assert_eq!(Ty::of(Tag::Macro).to_source(), None);
    assert_eq!(Ty::of(Tag::Native).to_source(), None);
    // …and a type carrying one declines as a whole rather than dropping it.
    assert_eq!(Ty::of(Tag::Int).union(Ty::of(Tag::Macro)).to_source(), None);
}

#[test]
fn a_bool_literal_complement_is_exact() {
    // Bool is the one literal kind with a finite domain, so its complement is a set
    // this lattice can hold: `¬{false}` is `{true}`, not "any bool". That is what makes
    // *truthy* — `¬(nil ∪ false)` — sayable, and with it the `(if x …)` guard
    // biconditional rather than one-sided.
    assert_eq!(
        Ty::bool_lit(false).negate().as_lit_bool().map(|s| s.len()),
        Some(1)
    );
    assert!(
        Ty::bool_lit(false)
            .negate()
            .is_disjoint(&Ty::bool_lit(false))
    );
    assert!(
        !Ty::bool_lit(false)
            .negate()
            .is_disjoint(&Ty::bool_lit(true))
    );
    // The truthy type itself: everything but `nil` and `false`.
    let truthy = Ty::of(Tag::Nil).union(Ty::bool_lit(false)).negate();
    assert!(truthy.is_disjoint(&Ty::of(Tag::Nil)));
    assert!(truthy.is_disjoint(&Ty::bool_lit(false)));
    assert!(!truthy.is_disjoint(&Ty::bool_lit(true)));
    assert!(!truthy.is_disjoint(&Ty::of(Tag::Int)));
    // …and negating it back gives falsy, which is why the guard can narrow both ways.
    let falsy = truthy.clone().negate();
    assert!(falsy.is_disjoint(&Ty::of(Tag::Int)));
    assert!(!falsy.is_disjoint(&Ty::of(Tag::Nil)));
    assert!(!falsy.is_disjoint(&Ty::bool_lit(false)));
    // Negating BOTH bool literals removes the tag: no bool is neither true nor false.
    let both = Ty::bool_lit(true).union(Ty::bool_lit(false));
    assert!(!both.negate().contains_tag(Tag::Bool));
}

#[test]
fn a_literal_complement_is_exact_for_every_literal_kind() {
    // The negative half of the lattice. `¬:ok` is "anything but the keyword :ok", held
    // as an exclusion because the keyword domain is infinite — not the `any` it widened
    // to before. That exactness is what lets an equality test narrow its else branch.
    let ok = Ty::keyword_lit(value::intern("ok"));
    let err = Ty::keyword_lit(value::intern("err"));
    assert_eq!(
        ok.clone().union(err.clone()).intersect(ok.clone().negate()),
        err,
        "(:ok | :err) minus :ok is :err"
    );
    assert_eq!(
        Ty::int_lit(5)
            .union(Ty::int_lit(6))
            .intersect(Ty::int_lit(5).negate()),
        Ty::int_lit(6)
    );
    assert_eq!(
        Ty::str_lit("a")
            .union(Ty::str_lit("b"))
            .intersect(Ty::str_lit("a").negate()),
        Ty::str_lit("b")
    );

    // A complement keeps its own tag — `¬:ok` still admits every OTHER keyword, which
    // is the property that makes narrowing sound rather than merely narrow.
    let other = Ty::keyword_lit(value::intern("other"));
    assert!(other.is_subtype(&ok.clone().negate()));
    assert!(!ok.is_subtype(&ok.clone().negate()));
    assert!(Ty::of(Tag::Str).is_subtype(&ok.clone().negate()));

    // Double negation returns the literal exactly.
    assert_eq!(
        ok.clone().negate().negate().intersect(Ty::of(Tag::Keyword)),
        ok
    );

    // Bool stays positive: its domain is finite, so `¬false` is `{true}` rather than an
    // exclusion (`LitSet::Out` may assume an infinite complement).
    assert_eq!(
        Ty::bool_lit(false).negate().intersect(Ty::of(Tag::Bool)),
        Ty::bool_lit(true)
    );
}

#[test]
fn two_spellings_of_the_same_set_are_one_type() {
    // `Ty` derives equality and hashing from its slots, so two representations of the
    // same set are a real defect, not a cosmetic one: `bool <: (or false true)` came out
    // FALSE for two identical sets — a spurious warning waiting to happen — and a
    // fixpoint that iterates until a type stops changing would never settle between them.
    //
    // Bool is the only tag this can happen to: its domain is finite, so a positive set
    // can cover it. The general case is an exclusion that excludes nothing.
    let both = Ty::bool_lit(true).union(Ty::bool_lit(false));
    assert_eq!(both, Ty::of(Tag::Bool), "`{both}` should BE `bool`");
    assert!(Ty::of(Tag::Bool).is_subtype(&both));
    assert!(both.is_subtype(&Ty::of(Tag::Bool)));
    assert_eq!(both.to_source().as_deref(), Some("bool"));

    // The same set reached by complement rather than union.
    let neither = Ty::bool_lit(true)
        .negate()
        .union(Ty::bool_lit(false).negate())
        .intersect(Ty::of(Tag::Bool));
    assert_eq!(neither, Ty::of(Tag::Bool));

    // …and an exclusion that excludes nothing is "every value of the tag".
    let all_keywords = Ty::keyword_lit(value::intern("a"))
        .negate()
        .union(Ty::keyword_lit(value::intern("a")))
        .intersect(Ty::of(Tag::Keyword));
    assert_eq!(all_keywords, Ty::of(Tag::Keyword));
}

#[test]
fn the_two_function_members_render_as_the_one_word_the_language_has() {
    // `Fn`/`Native` is an implementation detail the LANGUAGE does not have: `(type-of
    // inc)` is `:fn`, `(fn? inc)` is true for a builtin and a closure alike, and the
    // grammar's `fn` already parses to both members. Only the renderers spelled them
    // apart, so a warning read `expects keyword | fn | native` — naming a kind no Brood
    // program can observe or write down — and `to_source` DECLINED on `Tag::Native`, so
    // the callable type inferred for every callback parameter (ADR-272) had no faithful
    // annotation and the declare-sig surfaces could not offer it.
    let callable = Ty::of(Tag::Fn).union(Ty::of(Tag::Native));
    assert_eq!(callable.to_string(), "fn");
    assert_eq!(callable.to_source().as_deref(), Some("fn"));

    // …including inside a wider union, which is the shape a callback parameter has
    // (a keyword is a function of a map, ADR-272).
    let with_keyword = callable.clone().union(Ty::of(Tag::Keyword));
    assert_eq!(with_keyword.to_string(), "keyword | fn");
    let source = with_keyword
        .to_source()
        .expect("a callable param must be writable");
    assert_eq!(source, "(or fn keyword)");

    // …and it round-trips: what the tool offers is what the checker meant.
    let mut interp = crate::Interp::new();
    let form = crate::syntax::reader::read_one(&mut interp.heap, &source).expect("parses");
    let back = super::check::annot::parse_type(&interp.heap, form).expect("is a type");
    assert_eq!(
        back, with_keyword,
        "`{source}` must read back as what it rendered"
    );
}

#[test]
fn a_product_can_be_covered_by_several_alternatives_together() {
    // The one shape where splitting a refinement across a union is sound. A 1-tuple holds
    // exactly one value, so `(int|string)` lands in `(int)` or in `(string)` — between
    // them they cover it, though neither does alone. This was the documented remaining
    // incompleteness in cross-term subtyping, and it costs a FALSE POSITIVE: the checker
    // warns about a call that is fine.
    let i = Ty::of(Tag::Int);
    let s = Ty::of(Tag::Str);
    let joined = Ty::tuple_of(vec![i.clone().union(s.clone())]);
    let split = Ty::tuple_of(vec![i.clone()]).union(Ty::tuple_of(vec![s.clone()]));
    assert!(
        joined.is_subtype(&split),
        "`{joined}` is covered by `{split}` — a 1-tuple holds one value, which lands in one \
         alternative or the other"
    );

    // …and the two neighbours it must NOT be confused with, both correctly false.
    //
    // A **vector** is arbitrary-length, so it can hold one element outside the first
    // alternative and another outside the second and escape both: `[1 "a"]` is a
    // `vector<int|string>` and is neither a `vector<int>` nor a `vector<string>`.
    let vjoined = Ty::vector_of(i.clone().union(s.clone()));
    let vsplit = Ty::vector_of(i.clone()).union(Ty::vector_of(s.clone()));
    assert!(
        !vjoined.is_subtype(&vsplit),
        "a mixed vector belongs to neither alternative — the fixed arity is what makes the \
         product case different"
    );

    // A **2-tuple** is not covered componentwise, which is the classic error: each
    // component is covered, and `(int, string)` still belongs to neither alternative.
    let two = Ty::tuple_of(vec![i.clone().union(s.clone()), i.clone().union(s.clone())]);
    let two_split =
        Ty::tuple_of(vec![i.clone(), i.clone()]).union(Ty::tuple_of(vec![s.clone(), s.clone()]));
    assert!(
        !two.is_subtype(&two_split),
        "componentwise coverage is not product coverage — `(int, string)` is in neither"
    );

    // A differing arity shares no value, so it contributes nothing to the covering.
    let one = Ty::tuple_of(vec![i.clone()]);
    let pair = Ty::tuple_of(vec![i.clone(), i.clone()]);
    assert!(!one.is_subtype(&pair));
    assert!(!pair.is_subtype(&one));
}

#[test]
fn an_intersection_of_arrows_satisfies_a_requirement_together() {
    // A function that maps `int → int` AND `bool → bool` does map `int|bool → int|bool`,
    // and neither conjunct says so alone: an arrow's domain is CONTRAVARIANT, so
    // `(int → int)` is not below `(int|bool → int|bool)` — `int|bool ⊄ int`. Only the two
    // together cover it, which is the whole reason the arrow rule exists (ADR-292).
    let i = Ty::of(Tag::Int);
    let s = Ty::of(Tag::Str);
    let b = Ty::of(Tag::Bool);
    let both = Ty::overload_of(vec![
        Sig::new(vec![i.clone()], i.clone()),
        Sig::new(vec![b.clone()], b.clone()),
    ]);
    let either = i.clone().union(b.clone());
    assert!(
        both.is_subtype(&arr(vec![either.clone()], either.clone())),
        "`{both}` handles int|bool and returns int|bool — together"
    );

    // The three that must stay FALSE. Getting these wrong trades incompleteness for
    // unsoundness, which is the only trade this lattice never makes.
    assert!(
        !both.is_subtype(&arr(vec![either.clone()], i.clone())),
        "the bool arm returns a bool for a bool input, which is not an int"
    );
    assert!(
        !both.is_subtype(&arr(vec![s.clone()], s.clone())),
        "neither arm accepts a string at all"
    );
    assert!(
        !both.is_subtype(&arr(vec![either], s.clone())),
        "covering the domain does not license a narrower result"
    );

    // The rest of the arrow relation, unchanged and still right.
    let ii = arr(vec![i.clone()], i.clone());
    let is = arr(vec![i.clone()], s.clone());
    assert!(
        arr(vec![i.clone().union(b.clone())], s.clone()).is_subtype(&is),
        "contravariance: a function taking more is usable where less is wanted"
    );
    assert!(ii.clone().intersect(ii.clone().negate()).is_never());
    assert!(
        !ii.clone()
            .intersect(arr(vec![b.clone()], b.clone()).negate())
            .is_never()
    );
    // A result split across a union is NOT covered — an arrow is like a vector, not like a
    // tuple: the same function may return an int for one input and a string for another.
    assert!(!arr(vec![i.clone()], i.clone().union(s)).is_subtype(&is.union(ii)));
}

#[test]
fn a_union_of_nested_sequence_elements_merges_into_the_wider_one() {
    // `s<E₁> ⊆ s<E₂>` for every sequence kind when `E₁ ⊆ E₂`, so the union of the two
    // sequence parts is the wider side's — exactly, and as ONE term (`elem_union_exact`).
    let nil = Ty::of(Tag::Nil);
    let int = Ty::of(Tag::Int);
    let a = nil.clone().union(Ty::list_of(Ty::int_lit(3)));
    let b = Ty::list_of(int.clone());
    let merged = a.clone().union(b.clone());
    assert_eq!(
        merged,
        nil.clone().union(Ty::list_of(int.clone())),
        "{merged}"
    );
    assert_eq!(b.clone().union(a.clone()), merged, "commutative");
    assert_eq!(
        merged.elem_ty(),
        Some(int.clone()),
        "one term, so the element reads"
    );
    // Both inputs sit inside the answer, and nothing outside it got in.
    assert!(a.is_subtype(&merged) && b.is_subtype(&merged));
    assert!(!Ty::list_of(Ty::of(Tag::Str)).is_subtype(&merged));
    assert!(
        !Ty::vector_of(int.clone()).is_subtype(&merged),
        "the kinds do not widen"
    );
    // An absent refinement is "any element": `list<int> ∪ list` is `list`.
    assert_eq!(
        Ty::list_of(int.clone()).union(Ty::of(Tag::Pair)),
        Ty::of(Tag::Pair)
    );
    // NOT exact when the narrower-element side has a kind the other lacks —
    // `vector<3> ∪ list<int>` keeps two alternatives (a `vector<int>` is in neither).
    let two = Ty::vector_of(Ty::int_lit(3)).union(b.clone());
    assert!(!Ty::vector_of(int.clone()).is_subtype(&two), "{two}");
    // …and not when the elements are incomparable: `list<int> ∪ list<string>` is not
    // `list<int | string>` (a mixed list is in the latter only).
    let mixed = b.union(Ty::list_of(Ty::of(Tag::Str)));
    assert!(
        !Ty::list_of(int.union(Ty::of(Tag::Str))).is_subtype(&mixed),
        "{mixed}"
    );
}

#[test]
fn tuples_of_one_arity_merge_by_position() {
    // Exact when they differ in one position: `A×B ∪ C×B = (A∪C)×B`.
    let int = Ty::of(Tag::Int);
    let a = Ty::tuple_of(vec![Ty::int_lit(34), int.clone()]);
    let b = Ty::tuple_of(vec![Ty::int_lit(92), int.clone()]);
    let merged = a.clone().union(b.clone());
    assert_eq!(
        merged,
        Ty::tuple_of(vec![Ty::int_lit(34).union(Ty::int_lit(92)), int.clone()]),
        "{merged}"
    );
    assert!(a.is_subtype(&merged) && b.is_subtype(&merged));
    assert!(!Ty::tuple_of(vec![Ty::int_lit(1), int.clone()]).is_subtype(&merged));
    // Differing in two positions is NOT exact: the terms are kept, and a combination
    // neither side had is outside the union.
    let c = Ty::tuple_of(vec![Ty::int_lit(1), Ty::of(Tag::Str)]);
    let two = a.clone().union(c.clone());
    assert!(
        !Ty::tuple_of(vec![Ty::int_lit(1), int.clone()]).is_subtype(&two),
        "{two}"
    );
    // Past the term cap the WIDENING keeps the arity and every position — eight
    // `[<literal> int]` branches are `(tuple int, int)`, not a bare `vector`.
    let eight = (0..8)
        .map(|k| Ty::tuple_of(vec![Ty::int_lit(k), int.clone()]))
        .fold(Ty::NEVER, Ty::union);
    assert_eq!(eight.tuple_elems().map(|e| e.len()), Some(2), "{eight}");
    assert!(
        eight.is_subtype(&Ty::tuple_of(vec![int.clone(), int.clone()])),
        "{eight}"
    );
    assert!(!eight.is_subtype(&Ty::tuple_of(vec![int.clone(), Ty::of(Tag::Str)])));
}

// ---- list shapes: the positional list, the sibling of the vector tuple ----

#[test]
fn a_list_shape_is_a_non_empty_list_of_exactly_its_positions() {
    let int = Ty::of(Tag::Int);
    let string = Ty::of(Tag::Str);
    let shape = Ty::list_shape_of(vec![int.clone(), string.clone()]);
    assert_eq!(shape.to_string(), "(list int, string)");
    // The pair tag alone: never `nil`, and inside `list<int | string>` (every element is
    // one of the two) but not inside `list<int>`.
    assert!(!shape.is_subtype(&Ty::of(Tag::Nil)));
    assert!(shape.is_subtype(&Ty::of(Tag::Pair)));
    assert!(shape.is_subtype(&Ty::list_of(int.clone().union(string.clone()))));
    assert!(!shape.is_subtype(&Ty::list_of(int.clone())));
    // Elements: the union of the positions; positions: exact.
    assert_eq!(shape.elem_ty(), Some(int.clone().union(string.clone())));
    assert_eq!(
        shape.positional_elems(),
        Some(vec![int.clone(), string.clone()])
    );
    // A uniform list is not a shape (it has no arity), and a shape with `nil` beside it
    // has no positional answer (the empty list has no first).
    assert!(Ty::list_of(int.clone()).positional_elems().is_none());
    assert!(
        shape
            .clone()
            .union(Ty::of(Tag::Nil))
            .positional_elems()
            .is_none()
    );
    // Two arities share no value; two shapes of one arity intersect by position.
    let one = Ty::list_shape_of(vec![int.clone()]);
    assert!(shape.is_disjoint(&one));
    assert!(shape.clone().intersect(one.clone()).is_never());
    let narrowed = shape
        .clone()
        .intersect(Ty::list_shape_of(vec![Ty::int_lit(3), string.clone()]));
    assert_eq!(
        narrowed.positional_elems(),
        Some(vec![Ty::int_lit(3), string.clone()])
    );
    // Shapes of one arity merge by position (exact when one position differs), and a
    // union with a different arity keeps both terms.
    let merged = shape
        .clone()
        .union(Ty::list_shape_of(vec![Ty::of(Tag::Float), string.clone()]));
    assert_eq!(
        merged.positional_elems(),
        Some(vec![int.clone().union(Ty::of(Tag::Float)), string.clone()])
    );
    let two_arities = shape.clone().union(one.clone());
    assert!(shape.is_subtype(&two_arities) && one.is_subtype(&two_arities));
    assert!(!Ty::list_shape_of(vec![string.clone()]).is_subtype(&two_arities));
    // The annotation grammar reads it back: `(list T U …)`.
    assert_eq!(parse_ty("(list int string)"), shape);
    assert_eq!(
        parse_ty("(list int)"),
        Ty::list_of(int.clone()).union(Ty::of(Tag::Nil)),
        "a `(list E)` may be empty"
    );
}

#[test]
fn a_positional_shape_over_the_node_cap_degrades_to_its_element_union() {
    // A quoted list wider than the budget is `list<int>`, not a bare `pair`: the shape
    // goes, the element bound it stood for stays. (Sized from the cap, which a hundred
    // once exceeded and 256 does not.)
    let long = Ty::list_shape_of((0..(MAX_TY_NODES * 2) as i64).map(Ty::int_lit).collect());
    assert!(long.positional_elems().is_none(), "{long}");
    assert!(long.is_subtype(&Ty::list_of(Ty::of(Tag::Int))), "{long}");
    assert!(!long.is_subtype(&Ty::list_of(Ty::of(Tag::Str))), "{long}");
}

/// The annotation grammar's reading of `src`.
fn parse_ty(src: &str) -> Ty {
    let mut interp = crate::Interp::new();
    let form = crate::syntax::reader::read_one(&mut interp.heap, src).expect("parses");
    super::check::annot::parse_type(&interp.heap, form).expect("is a type")
}

// ---- recursive types (ADR-349): μX. …, unrolled coinductively ----

/// `μX. nil | vector<X>` — a nested list of nothing, the smallest recursive shape.
fn nested_vectors() -> Ty {
    Ty::mu(Ty::of(Tag::Nil).union(Ty::vector_of(Ty::rec_ref())))
}

/// A JSON value: `μX. nil | bool | number | string | vector<X> | map<string, X>`.
fn json_ty() -> Ty {
    let base = Ty::of(Tag::Nil)
        .union(Ty::of(Tag::Bool))
        .union(Ty::NUMBER)
        .union(Ty::of(Tag::Str));
    Ty::mu(
        base.union(Ty::vector_of(Ty::rec_ref()))
            .union(Ty::map_of(Ty::of(Tag::Str), Ty::rec_ref())),
    )
}

#[test]
fn a_recursive_type_renders_and_reads_back_as_its_binder() {
    let t = nested_vectors();
    assert!(t.is_recursive());
    assert_eq!(t.to_string(), "(rec X nil | vector<X>)");
    assert_eq!(
        t.to_source().as_deref(),
        Some("(rec X (or nil (vector X)))")
    );
    assert_eq!(parse_ty("(rec X (or nil (vector X)))"), t);
    assert_eq!(parse_ty("(rec json (or nil (vector json)))"), t);
    // A body with no self-reference is not recursive.
    assert!(!Ty::mu(Ty::of(Tag::Int)).is_recursive());
    assert_eq!(parse_ty("(rec X int)"), Ty::of(Tag::Int));
}

#[test]
fn a_recursive_type_unrolls_to_itself_one_level_down() {
    let t = nested_vectors();
    let once = t.unroll();
    assert!(!once.is_recursive());
    // The element of the unrolling IS the recursive type, not a placeholder.
    let elem = once.clone().intersect(Ty::of(Tag::Vector)).elem_ty();
    assert_eq!(elem, Some(t.clone()), "{once}");
    // …and the accessors read through the binder the same way.
    assert_eq!(
        t.clone().intersect(Ty::of(Tag::Vector)).elem_ty(),
        Some(t.clone())
    );
    let json = json_ty();
    let (k, v) = json
        .clone()
        .intersect(Ty::of(Tag::Map))
        .map_kv()
        .expect("a map");
    assert_eq!(k, Ty::of(Tag::Str));
    assert_eq!(v, json);
}

#[test]
fn recursive_subtyping_is_coinductive() {
    let t = nested_vectors();
    // Reflexive, and equal to its own unrolling in both directions.
    assert!(t.is_subtype(&t));
    assert!(t.unroll().is_subtype(&t));
    assert!(t.is_subtype(&t.unroll()));
    // Inside a wider recursive type, and not inside a narrower one.
    let wider = Ty::mu(
        Ty::of(Tag::Nil)
            .union(Ty::of(Tag::Int))
            .union(Ty::vector_of(Ty::rec_ref())),
    );
    assert!(t.is_subtype(&wider));
    assert!(!wider.is_subtype(&t));
    // A finite value of the shape is inside it; one that is not is not.
    let two_deep = Ty::vector_of(Ty::vector_of(Ty::of(Tag::Nil)));
    assert!(two_deep.is_subtype(&t), "{two_deep} ⊆ {t}");
    assert!(!Ty::vector_of(Ty::of(Tag::Int)).is_subtype(&t));
    // Disjointness through the binder: a string shares nothing with it, an int
    // shares nothing either, a vector may.
    assert!(t.is_disjoint(&Ty::of(Tag::Str)));
    assert!(!t.is_disjoint(&Ty::of(Tag::Vector)));
    assert!(!json_ty().is_disjoint(&Ty::map_of(Ty::of(Tag::Str), Ty::of(Tag::Int))));
    // A dangling self-reference is an unknown set: inside nothing but `any`, disjoint
    // from nothing, and it absorbs nothing in a union.
    let dangling = Ty::rec_ref();
    assert!(dangling.is_subtype(&Ty::ANY));
    assert!(!dangling.is_subtype(&Ty::of(Tag::Int)));
    assert!(!Ty::of(Tag::Int).is_subtype(&dangling));
    assert!(!dangling.is_disjoint(&Ty::of(Tag::Int)));
    let kept = dangling.clone().union(Ty::of(Tag::Int));
    assert!(Ty::of(Tag::Int).is_subtype(&kept) && dangling.is_subtype(&kept));
}

#[test]
fn a_fixpoint_ascent_folds_into_a_recursive_type_and_confirms_it() {
    // The rounds a JSON decoder's return climbs: F(⊥), F(F(⊥)), … — each nesting the
    // last as its vectors' element. Folding the second into the first gives the
    // candidate; the round after, computed ON the candidate, folds back to it.
    let base = Ty::of(Tag::Nil).union(Ty::NUMBER);
    let step = |x: &Ty| base.clone().union(Ty::vector_of(x.clone()));
    let t1 = step(&Ty::NEVER);
    let t2 = step(&t1);
    assert!(
        Ty::fold_recursive(&Ty::NEVER, &t1).is_none(),
        "a flat previous folds nothing"
    );
    let candidate = Ty::fold_recursive(&t1, &t2).expect("t1 nests inside t2");
    assert_eq!(candidate.to_string(), "(rec X nil | number | vector<X>)");
    let t3 = step(&candidate);
    assert_eq!(
        Ty::fold_recursive(&candidate, &t3).as_ref(),
        Some(&candidate),
        "the round on the candidate folds back to it: a post-fixpoint"
    );
    // Every finite round is inside the candidate (it is above the least fixpoint).
    assert!(t1.is_subtype(&candidate) && t2.is_subtype(&candidate) && t3.is_subtype(&candidate));
    // Unrelated growth does not fold: `t1` absent from a value.
    assert!(Ty::fold_recursive(&t1, &Ty::vector_of(Ty::of(Tag::Int))).is_none());
}

#[test]
fn set_operations_on_a_recursive_type_go_through_its_unrolling() {
    let t = nested_vectors();
    // Union with a flat type keeps the recursive type as a CLOSED alternative. (It used
    // to put the binder over the union, whose references then admitted `[1]` — a wider
    // type, and a different one from `int ∪ t`.)
    let with_int = t.clone().union(Ty::of(Tag::Int));
    assert!(t.is_subtype(&with_int) && Ty::of(Tag::Int).is_subtype(&with_int));
    assert!(!Ty::vector_of(Ty::of(Tag::Int)).is_subtype(&with_int));
    assert_eq!(with_int, Ty::of(Tag::Int).union(t.clone()));
    // Intersection narrows by the guard: `(vector? x)` on the recursive type is the
    // vector arm, whose elements are the type again.
    let narrowed = t.clone().intersect(Ty::of(Tag::Vector));
    assert!(!narrowed.is_recursive());
    assert_eq!(narrowed.elem_ty(), Some(t.clone()));
    // Negation excludes it, and the difference of the type with its vector arm is nil.
    assert!(t.is_disjoint(&t.clone().negate()));
    assert_eq!(t.clone().difference(Ty::of(Tag::Vector)), Ty::of(Tag::Nil));
    // Widening leaves a recursive type alone — it is finite already.
    assert_eq!(t.widened_below(0), t);
    // Equality and hashing see the binder.
    assert_ne!(t, t.body_for_display());
}

// ---- intervals: an int's range, a countable's length (ADR-350) ----

#[test]
fn an_int_interval_is_a_refinement_of_the_int_member() {
    let non_negative = Ty::int_in(Range::at_least(0));
    assert_eq!(non_negative.to_string(), "int[0..]");
    assert!(non_negative.is_subtype(&Ty::of(Tag::Int)));
    assert!(!Ty::of(Tag::Int).is_subtype(&non_negative));
    // A literal is a point: inside the interval, and a point interval IS a literal.
    assert!(Ty::int_lit(3).is_subtype(&non_negative));
    assert!(!Ty::int_lit(-1).is_subtype(&non_negative));
    assert_eq!(Ty::int_in(Range::point(3)), Ty::int_lit(3));
    // Meet, hull, disjointness.
    let small = Ty::int_in(Range::at_most(5));
    let both = non_negative.clone().intersect(small.clone());
    assert_eq!(both.to_string(), "int[0..5]");
    assert_eq!(both.int_range(), Some(Range::new(Some(0), Some(5))));
    assert!(Ty::int_in(Range::at_least(6)).is_disjoint(&small));
    assert!(
        Ty::int_in(Range::at_least(6))
            .intersect(small.clone())
            .is_never()
    );
    let hull = Ty::int_lit(0).union(Ty::int_in(Range::at_least(5)));
    assert_eq!(hull.to_string(), "int[0..]");
    // A literal set is filtered by an interval it meets.
    let filtered = Ty::int_lit(3)
        .union(Ty::int_lit(5))
        .union(Ty::int_lit(7))
        .intersect(Ty::int_in(Range::new(Some(4), Some(10))));
    assert_eq!(filtered.to_string(), "5 | 7");
    // Other members are untouched: an interval guard says nothing of a float.
    let guarded = Ty::ANY
        .difference(Ty::of(Tag::Int))
        .union(Ty::int_in(Range::at_most(4)));
    assert!(Ty::of(Tag::Float).is_subtype(&guarded));
    assert!(!Ty::int_lit(5).is_subtype(&guarded));
    assert!(Ty::int_lit(4).is_subtype(&guarded));
    // The grammar reads it back.
    assert_eq!(parse_ty("(int 0 _)"), non_negative);
    assert_eq!(non_negative.to_source().as_deref(), Some("(int 0 _)"));
}

#[test]
fn a_length_is_a_refinement_of_the_countable_members() {
    let three = Ty::vector_of(Ty::of(Tag::Int)).with_len(Range::point(3));
    assert_eq!(three.to_string(), "vector<int>[3]");
    assert!(three.is_subtype(&Ty::vector_of(Ty::of(Tag::Int))));
    assert!(!Ty::vector_of(Ty::of(Tag::Int)).is_subtype(&three));
    assert_eq!(three.count_range(), Some(Range::point(3)));
    // A tuple is its arity; a list is at least one; `nil` counts 0.
    assert_eq!(
        Ty::tuple_of(vec![Ty::of(Tag::Int), Ty::of(Tag::Str)]).count_range(),
        Some(Range::point(2))
    );
    assert_eq!(
        Ty::list_of(Ty::of(Tag::Int)).count_range(),
        Some(Range::at_least(1))
    );
    assert_eq!(
        Ty::LIST.count_range(),
        Some(Range::at_least(0)),
        "nil | pair counts 0 or more"
    );
    // A length of 0 is no list: `with_len` drops the pair member.
    let empty = Ty::LIST.with_len(Range::point(0));
    assert_eq!(empty, Ty::of(Tag::Nil));
    // Two lengths that do not meet are disjoint; the meet narrows.
    let two = Ty::vector_of(Ty::of(Tag::Int)).with_len(Range::point(2));
    assert!(two.is_disjoint(&three));
    let at_least_two = Ty::vector_of(Ty::of(Tag::Int)).with_len(Range::at_least(2));
    assert_eq!(at_least_two.clone().intersect(three.clone()), three);
    // Nothing else is touched: a length says nothing of an int member.
    let mixed = Ty::of(Tag::Int)
        .union(Ty::of(Tag::Vector))
        .with_len(Range::at_least(1));
    assert!(Ty::int_lit(0).is_subtype(&mixed));
    assert_eq!(mixed.to_string(), "int | vector[1..]");
    assert_eq!(parse_ty("(len (vector int) 3 3)"), three);
}

#[test]
fn an_interval_widens_to_its_infinity_when_it_moves() {
    let prev = Ty::int_in(Range::new(Some(0), Some(1)));
    let next = Ty::int_in(Range::new(Some(0), Some(2)));
    assert_eq!(next.widen_intervals_against(&prev).to_string(), "int[0..]");
    // A stationary interval is left alone; so is one nested in a matching shape.
    assert_eq!(next.widen_intervals_against(&next), next);
    let nested_prev = Ty::vector_of(prev.clone()).with_len(Range::point(1));
    let nested_next = Ty::vector_of(next.clone()).with_len(Range::new(Some(1), Some(2)));
    assert_eq!(
        nested_next
            .widen_intervals_against(&nested_prev)
            .to_string(),
        "vector<int[0..]>[1..]"
    );
}

// ---- C9: a record is a product too, and a small interval is its listing ----

#[test]
fn a_record_can_be_covered_by_several_alternatives_together() {
    // The tagged-union idiom's other half: `{a: int|string}` lands in `{a: int}` or in
    // `{a: string}` — the declared keys are a product's positions, exactly as a tuple's.
    let covered = |a: &str, b: &str| parse_ty(a).is_subtype(&parse_ty(b));
    assert!(covered(
        "(record :a (or int string))",
        "(or (record :a int) (record :a string))"
    ));
    assert!(covered(
        "(record :a (or int string) :b bool)",
        "(or (record :a int :b bool) (record :a string :b bool))"
    ));
    // …through a tuple, since the tuple rule asks `is_subtype` per position.
    assert!(covered(
        "(tuple (record :a (or int string)))",
        "(or (tuple (record :a int)) (tuple (record :a string)))"
    ));
    // A CLOSED shape fits open candidates (its absent keys fit `any`)…
    assert!(covered(
        "(record :a (or int string))",
        "(or (record &open :a int) (record &open :a string))"
    ));
    // …but an open one does not fit closed candidates: it may carry keys they forbid.
    assert!(!covered(
        "(record &open :a (or int string))",
        "(or (record :a int) (record :a string))"
    ));
    // Componentwise coverage is still not product coverage.
    assert!(!covered(
        "(record :a (or int string) :b (or int string))",
        "(or (record :a int :b int) (record :a string :b string))"
    ));
    // The undeclared remainder is NOT a position: infinitely many independent keys, so a
    // map holding `1` under one and `"a"` under another escapes both candidates.
    let i = Ty::of(Tag::Int);
    let s = Ty::of(Tag::Str);
    let rest_of = |rest: Ty| Ty::record_shape(BTreeMap::new(), rest);
    let mixed = rest_of(i.clone().union(s.clone()));
    let split = rest_of(i.clone()).union(rest_of(s.clone()));
    assert!(!mixed.is_subtype(&split), "{mixed} is not inside {split}");
    assert!(mixed.is_subtype(&split.union(rest_of(i.union(s)))));
    // A map<K, V> is not a product either (the vector neighbour, unchanged).
    assert!(!covered(
        "(map keyword (or int string))",
        "(or (map keyword int) (map keyword string))"
    ));
}

#[test]
fn a_small_interval_is_inside_the_literal_set_it_lists() {
    let covered = |a: &str, b: &str| parse_ty(a).is_subtype(&parse_ty(b));
    assert!(covered("(int 1 2)", "(or 1 2)"));
    assert!(covered("(int 1 2)", "(or 1 2 3)"));
    assert!(!covered("(int 1 3)", "(or 1 2)"));
    assert!(!covered("(int 0 _)", "(or 1 2)"));
    assert!(!covered("(int 1 1000)", "(or 1 2)"));
    // A `(not 5)` exclusion reads on the enumeration too.
    assert!(covered("(int 1 4)", "(and int (not 5))"));
    assert!(!covered("(int 1 5)", "(and int (not 5))"));
}

// C11 (ADR-365) — `(seqable T)`: the element-typed spelling of a polymorphic-sequence
// parameter. Bare `seqable` carries no element type, so `(sig min (seqable -> number))`
// left its body unverifiable, and what authors wrote instead was the longhand union —
// `stats/median` and `stats/percentile` both had it spelled out.
#[test]
fn a_seqable_of_is_the_three_sequence_shapes_and_the_empty_list() {
    let s = Ty::seqable_of(Ty::of(Tag::Int));
    // Exactly the longhand it replaces — `(list T)` is `nil | list<T>` (ADR-350).
    assert_eq!(
        s,
        Ty::list_of(Ty::of(Tag::Int))
            .union(Ty::of(Tag::Nil))
            .union(Ty::vector_of(Ty::of(Tag::Int)))
            .union(Ty::set_of(Ty::of(Tag::Int)))
    );
    // Refining NARROWS, as `(map K V) ⊆ map` does: it is a subtype of bare `seqable`, not
    // "all of seqable with elements".
    assert!(s.is_subtype(&Ty::SEQABLE), "{s} ⊄ seqable");
    assert!(!Ty::SEQABLE.is_subtype(&s));
    // Each member is in, with its elements…
    assert!(Ty::vector_of(Ty::of(Tag::Int)).is_subtype(&s));
    assert!(Ty::set_of(Ty::of(Tag::Int)).is_subtype(&s));
    assert!(Ty::list_of(Ty::of(Tag::Int)).is_subtype(&s));
    assert!(
        Ty::of(Tag::Nil).is_subtype(&s),
        "the empty list is a seqable"
    );
    // …and a member holding something else is not.
    assert!(!Ty::vector_of(Ty::of(Tag::Str)).is_subtype(&s));
    // `map` and `bytes` are in bare `seqable` and deliberately NOT here: their element
    // types are fixed by the kind (`[k v]` entries, octets), so neither is a collection
    // of an arbitrary `T`. Six terms would also overflow MAX_TY_TERMS, and the collapse
    // would widen away the element types the spelling exists to state.
    assert!(!Ty::of(Tag::Map).is_subtype(&s));
    assert!(!Ty::of(Tag::Bytes).is_subtype(&s));
    assert!(Ty::of(Tag::Map).is_subtype(&Ty::SEQABLE));
    assert!(Ty::of(Tag::Bytes).is_subtype(&Ty::SEQABLE));
    // The elements are readable as one type, which is what makes a body checkable.
    assert_eq!(s.elem_ty_union(), Some(Ty::of(Tag::Int)));
}

#[test]
fn a_seqable_of_is_recognised_back_for_display_and_source() {
    let s = Ty::seqable_of(Ty::of(Tag::Int));
    assert_eq!(s.as_seqable_of(), Some(Ty::of(Tag::Int)));
    assert_eq!(s.to_string(), "seqable<int>");
    assert_eq!(s.to_source().as_deref(), Some("(seqable int)"));
    // Anything less than the whole shape is the union it is, and says so. A missing
    // member, and members that disagree about their elements:
    let no_set = Ty::list_of(Ty::of(Tag::Int))
        .union(Ty::of(Tag::Nil))
        .union(Ty::vector_of(Ty::of(Tag::Int)));
    assert_eq!(no_set.as_seqable_of(), None, "{no_set}");
    let mixed = Ty::list_of(Ty::of(Tag::Int))
        .union(Ty::of(Tag::Nil))
        .union(Ty::vector_of(Ty::of(Tag::Str)))
        .union(Ty::set_of(Ty::of(Tag::Int)));
    assert_eq!(mixed.as_seqable_of(), None, "{mixed}");
    // Bare `seqable` is not an element-typed one (it admits map and bytes).
    assert_eq!(Ty::SEQABLE.as_seqable_of(), None);
    // A nested element type renders and re-reads too.
    let nested = Ty::seqable_of(Ty::vector_of(Ty::of(Tag::Str)));
    assert_eq!(
        nested.to_source().as_deref(),
        Some("(seqable (vector string))")
    );
}

/// C16 — a CLOSED record shape knows how many keys it has, the way a tuple
/// knows its arity: the shape declares every key the value carries, so `(count p)` over
/// `(record :x int :y int)` is exactly 2 where the length slot says `int[0..]`. An OPEN
/// shape declines (a value may carry keys it does not declare) and an OPTIONAL field may be
/// absent, so the bound is `[required, declared]`.
///
/// Read at the `count` CALL, never put in the type's `len`: a length there is a refinement
/// every RELATION consults, and giving a closed record one made a bare `map` — the unknown
/// shape, which must fit any shape under the gradual relation — stop being a consistent
/// subtype of it, since `[0, ∞)` does not fit `[2, 2]`. That is pinned below too, because it
/// is the reason this is not the obvious one-line change.
#[test]
fn a_closed_record_knows_its_field_count() {
    let field = |t: Ty, required: bool| (t, required);
    let closed = Ty::record_of(BTreeMap::from([
        (value::intern("x"), field(Ty::of(Tag::Int), true)),
        (value::intern("y"), field(Ty::of(Tag::Int), true)),
    ]));
    assert_eq!(
        closed.record_field_count(),
        Some(Range::point(2)),
        "{closed}"
    );
    // An optional field may be absent: [required, declared].
    let optional = Ty::record_of(BTreeMap::from([
        (value::intern("x"), field(Ty::of(Tag::Int), true)),
        (value::intern("y"), field(Ty::of(Tag::Int), false)),
    ]));
    assert_eq!(
        optional.record_field_count(),
        Some(Range::new(Some(1), Some(2))),
        "{optional}"
    );
    // An OPEN shape declines — a value may carry keys it does not declare.
    let open = Ty::record_shape(
        BTreeMap::from([(value::intern("x"), field(Ty::of(Tag::Int), true))]),
        Ty::ANY,
    );
    assert_eq!(open.record_field_count(), None, "{open}");
    assert_eq!(Ty::of(Tag::Map).record_field_count(), None);
    // …and beside another member the shape does not speak for the whole.
    let or_list = closed.clone().union(Ty::of(Tag::Pair));
    assert_eq!(or_list.record_field_count(), None, "{or_list}");
    // The count stays OUT of the length slot, so the gradual relation is unchanged: a bare
    // `map` still fits a closed record shape.
    assert_eq!(closed.count_range(), Some(Range::at_least(0)), "{closed}");
    assert!(Ty::of(Tag::Map).is_consistent_subtype(&closed));
}

// ---- lattice regressions, one per defect ----

/// The checker's warnings for a whole file, the way `brood --check` reports them.
fn checker_warnings(src: &str, strict: bool) -> Vec<String> {
    let interp = crate::Interp::new();
    let mut heap =
        crate::core::heap::Heap::with_regions(interp.heap.prelude_arc(), interp.heap.runtime_arc());
    heap.set_global(crate::core::value::EnvId::GLOBAL);
    let forms = crate::syntax::reader::read_all(&mut heap, src).expect("parse");
    super::check::check_file_mode(&mut heap, &forms, &[], strict)
        .into_iter()
        .map(|(_, message)| message)
        .collect()
}

const JSON_DEFTYPE: &str =
    "(type-alias json (or nil bool number string (vector json) (map string json)))\n";

#[test]
fn two_recursive_types_meet_without_diverging() {
    // `μ ∩ μ` re-meets its own pair one level down, so a naive meet recurses until the
    // stack overflows. The meet must terminate AND be a lower bound of both.
    // Neither operand inside the other (keywords on one side, strings on the other), so
    // no inclusion shortcut answers it: the meet itself must tie the knot.
    let json = src_ty(JSON_SRC);
    let other = src_ty("(rec X (or nil int keyword (vector X)))");
    assert!(!json.is_subtype(&other) && !other.is_subtype(&json));
    let meet = json.clone().intersect(other.clone());
    // Exact at the top, where the pair has not yet repeated; below the repeat it is an
    // operand — a SUPERSET of the true meet (the sound direction for an advisory checker,
    // and the one documented exception to the lower-bound law).
    assert!(Ty::of(Tag::Int).is_subtype(&meet), "`{meet}` lost `int`");
    assert!(
        !Ty::of(Tag::Str).is_subtype(&meet),
        "`{meet}` kept `string`"
    );
    assert!(
        !Ty::of(Tag::Keyword).is_subtype(&meet),
        "`{meet}` kept `keyword`"
    );
    assert_eq!(meet, other.clone().intersect(json.clone()));
    assert!(json.clone().intersect(json.clone()) == json);
    // …and the checker's entry points that reach it: a guard narrowing a `json`
    // parameter, an `(and json json)` sig, and an overload checked against a callback.
    for strict in [false, true] {
        for src in [
            "(sig json? (any -> (is json)))\n(defn json? (x) true)\n\
             (sig f (json -> int))\n(defn f (x) (if (json? x) 1 0))",
            "(sig f ((and json json) -> int))\n(defn f (x) 1)",
            "(sig pick (and (int -> json) (string -> json)))\n(defn pick (x) nil)\n\
             (sig take-fn (((or int string) -> json) -> int))\n(defn take-fn (g) 1)\n\
             (defn use-it () (take-fn pick))",
        ] {
            let warnings = checker_warnings(&format!("{JSON_DEFTYPE}{src}"), strict);
            assert!(
                warnings.is_empty(),
                "strict={strict}: {warnings:?} for {src}"
            );
        }
    }
}

#[test]
fn a_nominal_record_is_its_own_kind_never_a_map() {
    // ADR-542: a shape carrying an identity literal is a record's type, tagged `record`, so
    // it is no `map<K, V>` however its fields fit — the runtime agrees (`map?` is false).
    let identity = Ty::keyword_lit(value::intern("contract-test/c-pt"));
    let int_map = Ty::map_of(Ty::of(Tag::Keyword), Ty::of(Tag::Int));
    let point = rec(&[
        ("__id__", identity.clone(), true),
        ("x", Ty::int_lit(1), true),
        ("y", Ty::int_lit(2), true),
    ]);
    assert!(point.is_subtype(&Ty::of(Tag::Record)), "{point} ⊆ record");
    assert!(!point.is_subtype(&int_map), "{point} ⊄ {int_map}");
    assert!(point.is_disjoint(&Ty::of(Tag::Map)));
    // A map shape whose `__id__` holds no identity is a plain map, and that key an entry.
    let plain = rec(&[("__id__", Ty::of(Tag::Str), true)]);
    assert!(plain.is_subtype(&Ty::of(Tag::Map)));
    assert!(!plain.is_subtype(&int_map));
    // A nominal record is NOT inside a structural shape that omits its identity: the
    // structural one is a map's.
    let structural = rec(&[("x", Ty::of(Tag::Int), true), ("y", Ty::of(Tag::Int), true)]);
    assert!(!point.is_subtype(&structural));
}

#[test]
fn a_record_is_not_absorbed_by_a_shape_whose_map_values_exclude_it() {
    let record = rec(&[("a", Ty::of(Tag::Int), true), ("b", Ty::of(Tag::Str), true)]);
    let candidate = src_ty("(and (record &open :a int) (map keyword int))");
    let union = record.clone().union(candidate.clone());
    assert!(record.is_subtype(&union), "`{record}` ⊄ `{union}`");
    assert_eq!(union, candidate.union(record));
    let warnings = checker_warnings(
        "(sig f ((and (record &open :a int) (map keyword int)) bool -> int))\n\
         (defn f (m c) (let (x (if c {:a 1 :b \"s\"} m)) (%string-length (get x :b))))",
        false,
    );
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn a_projection_takes_its_own_members_length() {
    // The term-wide length is the HULL over every countable member; on the vector member
    // of `(tuple int int) | "abcdefg"` it read `vector[2..7]`, outside `(len (vector int)
    // 2 2)` though the only vector in the term is a 2-tuple.
    let mixed =
        Ty::tuple_of(vec![Ty::of(Tag::Int), Ty::of(Tag::Int)]).union(Ty::str_lit("abcdefg"));
    for term in mixed.terms_vec() {
        if term.tags & VECTOR_BIT != 0 {
            let vector = term.project_tag(VECTOR_BIT);
            assert!(
                vector.is_subtype(&src_ty("(len (vector int) 2 2)")),
                "`{vector}` from `{mixed}`"
            );
            assert_eq!(vector.len_eff(), Range::point(2), "`{vector}`");
        }
    }
    let warnings = checker_warnings(
        "(sig g ((or (vector string) (len (vector int) 2 2) (len string 7 7)) -> int))\n\
         (defn g (x) 1)\n(defn use-it (c) (g (if c [1 2] \"abcdefg\")))",
        false,
    );
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn a_variadic_arrow_still_requires_its_fixed_parameters() {
    let needs_two = src_ty("(int string & any -> int)")
        .as_arrow()
        .cloned()
        .unwrap();
    for narrower in ["(int -> int)", "(-> int)"] {
        let other = src_ty(narrower).as_arrow().cloned().unwrap();
        assert!(!needs_two.is_subtype(&other), "{needs_two} <: {narrower}");
    }
    let union = src_ty("(int string & any -> int)").union(src_ty("(int -> int)"));
    assert!(src_ty("(int -> int)").is_subtype(&union), "{union}");
}

#[test]
fn a_length_contradicting_a_tuple_arity_empties_the_member() {
    let meet = src_ty("(or (tuple int) string)").intersect(src_ty("(len (vector int) 2 2)"));
    assert_eq!(meet, Ty::NEVER, "{meet}");
}

#[test]
fn widening_a_subtraction_never_shrinks_the_type() {
    let t = Ty::vector_of(Ty::of(Tag::Int)).negate();
    for depth in 0..3 {
        let widened = t.widened_below(depth);
        assert!(
            t.is_subtype(&widened),
            "`{t}` ⊄ `{widened}` (depth {depth})"
        );
    }
}

#[test]
fn a_bare_pair_parameter_is_not_a_subtype_of_everything() {
    assert!(!Ty::of(Tag::Pair).is_consistent_subtype(&Ty::of(Tag::Str)));
    for strict in [false, true] {
        let warnings = checker_warnings(
            "(sig f (pair -> int))\n(defn f (xs) (%string-length xs))",
            strict,
        );
        assert_eq!(warnings.len(), 1, "strict={strict}: {warnings:?}");
    }
}

#[test]
fn a_literal_overlap_still_consults_the_subtraction() {
    let three = src_ty("(len string 3 3)");
    let a = src_ty("(not \"x\")").intersect(three.clone().negate());
    assert!(a.is_disjoint(&three), "`{a}` ⟂ `{three}`");
    assert!(a.is_subtype(&three.clone().negate()));
}

#[test]
fn a_rendering_declines_or_shows_what_it_cannot_drop() {
    // `to_source` never writes a wider type than the one it was given.
    let both = src_ty("(and (record &open :a int) (map keyword int))");
    assert_ne!(both.to_source().as_deref(), Some("(map keyword int)"));
    let one_int = Ty::list_shape_of(vec![Ty::of(Tag::Int)]).to_source();
    assert_eq!(one_int.as_deref(), Some("(len (list int) 1 1)"));
    let minus = src_ty("(not \"x\")").intersect(src_ty("(not (len string 3 3))"));
    let source = minus.to_source().unwrap_or_default();
    assert!(source.is_empty() || source.contains("\"x\""), "{source}");
    // `Display` keeps the shape and never prints nothing.
    let mixed = src_ty("(or (tuple int) string)");
    assert!(mixed.to_string().contains("(tuple int)"), "{mixed}");
    let empty = Ty {
        tuple: Some(Arc::new(vec![Ty::of(Tag::Int)])),
        ..Ty::NEVER
    };
    assert_eq!(empty.to_string(), "never");
    assert!(minus.to_string().contains("\"x\""), "{minus}");
}

#[test]
fn one_set_has_one_representation() {
    let (int, string, boolean, float) = (
        Ty::of(Tag::Int),
        Ty::of(Tag::Str),
        Ty::of(Tag::Bool),
        Ty::of(Tag::Float),
    );
    let tuples = [
        Ty::tuple_of(vec![int.clone(), string.clone()]),
        Ty::tuple_of(vec![int.clone(), boolean.clone()]),
        Ty::tuple_of(vec![float.clone(), string.clone()]),
    ];
    // DOCUMENTED EXCEPTION: a union of products has no cheap normal form. `A×B ∪ A×C`
    // merges exactly to `A×(B∪C)`, and which pair merges first depends on the order, so
    // `(int,string) ∪ (int,bool) ∪ (float,string)` is `(int, string|bool) | (float,
    // string)` one way and `(int|float, string) | (int, bool)` the other — one set, two
    // representations. Only mutual inclusion is asserted here; a disjoint normal form
    // (splitting every product until positions are pairwise disjoint) would fix it at a
    // cost in terms the cap does not allow.
    let forward = tuples[0]
        .clone()
        .union(tuples[1].clone())
        .union(tuples[2].clone());
    let backward = tuples[2]
        .clone()
        .union(tuples[1].clone())
        .union(tuples[0].clone());
    assert!(forward.is_subtype(&backward) && backward.is_subtype(&forward));
    assert_eq!(
        Ty::list_of(int.clone()).intersect(Ty::list_of(string.clone())),
        Ty::NEVER
    );
    assert_eq!(Ty::tuple_of(vec![Ty::NEVER]), Ty::NEVER);
    assert_eq!(rec(&[("a", Ty::NEVER, true)]), Ty::NEVER);
    let abc = Ty::str_lit("abc");
    assert_eq!(
        abc.clone()
            .intersect(Ty::tuple_of(vec![int.clone()]).negate()),
        abc
    );
    // A shape and an element type stating the same elements merge to that element type —
    // not to a bare `list` (the widening a `path/join` accumulator fell into).
    let shaped = Ty::list_shape_of(vec![string.clone()]);
    let uniform = Ty::of(Tag::Nil).union(Ty::list_of(string.clone()));
    assert_eq!(shaped.clone().union_term(uniform.clone()), uniform);
    assert_eq!(uniform.clone().union_term(shaped), uniform);
    let narrow = arr(vec![int.clone()], int.clone());
    let wide = arr(vec![int.clone()], Ty::ANY);
    assert_eq!(narrow.clone().intersect(wide.clone()), narrow);
    assert_eq!(wide.clone().intersect(narrow.clone()), narrow);
}

#[test]
fn two_uniform_maps_meet_exactly() {
    let meet = src_ty("(map (or keyword string) (or int string))")
        .intersect(src_ty("(map keyword (or int bool))"));
    assert_eq!(meet, src_ty("(map keyword int)"), "{meet}");
}

#[test]
fn a_deep_alias_chain_does_not_overflow_the_checker() {
    let mut src = String::new();
    for link in 1..20_000 {
        src.push_str(&format!("(type-alias p{link} p{})\n", link + 1));
    }
    src.push_str("(type-alias p20000 int)\n(sig deep (p1 -> int))\n(defn deep (x) x)\n");
    // Reaching the end at all is the assertion: this aborted the process (SIGABRT).
    let warnings = checker_warnings(&src, false);
    assert!(
        warnings.iter().all(|w| !w.contains("overflow")),
        "{warnings:?}"
    );
}

#[test]
fn a_recursive_relation_does_not_unroll_while_unrolling() {
    // The shape the caller-parameter fold builds for a reply-reading helper: a JSON-ish
    // base beside error records whose `data` is the whole type. Unrolling it for a
    // relation must not re-canonicalise its unions: that asks `⊆` of terms holding the
    // type, which unrolls it again — exponential in the alternatives, a hang. Asserted on the unrollings spent, not on time.
    let reply = parse_ty(
        "(rec X (or string (map string any) (record :error (or (record :code 1 :data string) (record :code \"b\") (record :code 2 :data X)))))",
    );
    assert!(!reply.is_subtype(&Ty::of(Tag::Map)), "a string is no map");
    let spent = super::rec_unrolls_spent();
    assert!(spent <= 8, "`⊆ map` spent {spent} unrollings");
    assert!(reply.is_subtype(&reply));
    let spent = super::rec_unrolls_spent();
    assert!(spent <= 8, "`⊆ itself` spent {spent} unrollings");
    assert!(reply.is_subtype(&reply.unroll()) && reply.unroll().is_subtype(&reply));
    let maps = reply.clone().intersect(Ty::of(Tag::Map));
    assert!(
        maps.is_subtype(&reply) && !maps.is_subtype(&Ty::of(Tag::Str)),
        "{maps}"
    );
}

#[test]
fn a_reference_beside_a_closed_recursive_type_stays_its_own_binders() {
    // `inner` is μY.(string | [Y Y]); `X` belongs to the OUTER binder. Their union took `inner`'s
    // binder for the whole, which captured `X`: μY.(string | [Y Y] | Y), and every value there is
    // was found to be one of that, the question resting on itself.
    let pair = Ty::tuple_of(vec![Ty::rec_ref(), Ty::rec_ref()]);
    let inner = Ty::mu(Ty::of(Tag::Str).union(pair));
    assert!(inner.is_recursive());
    for slot in [
        inner.clone().union(Ty::rec_ref()),
        Ty::rec_ref().union(inner.clone()),
    ] {
        let outer = Ty::mu(Ty::of(Tag::Int).union(Ty::tuple_of(vec![slot])));
        for inside in [Ty::of(Tag::Int), Ty::of(Tag::Str), inner.clone()] {
            let row = Ty::tuple_of(vec![inside]);
            assert!(row.is_subtype(&outer), "{row} is one of {outer}");
        }
        let stranger = Ty::tuple_of(vec![Ty::of(Tag::Keyword)]);
        assert!(
            !stranger.is_subtype(&outer),
            "{stranger} is none of {outer}"
        );
    }
}

#[test]
fn what_stands_beside_a_reference_in_a_recursive_type_is_in_it() {
    // μX.(vector | list<X | int[0..]>): unrolled for a relation, `X | int[0..]` kept the first
    // alternative and lost the second, so `(list 0)` was found to have no place in the type.
    let element = Ty::rec_ref().union(Ty::int_in(Range::at_least(0)));
    let nested = Ty::mu(Ty::of(Tag::Vector).union(Ty::list_of(element)));
    let numbers = Ty::list_shape_of(vec![Ty::int_lit(0)]);
    assert!(!numbers.is_disjoint(&nested), "{numbers} is in {nested}");
    assert!(numbers.is_subtype(&nested), "{numbers} is in {nested}");
}

#[test]
fn a_length_no_listed_string_has_leaves_no_string_behind() {
    // The strings went and their list stayed, so the complement still left them out.
    let at_least_two = Range {
        lo: Some(2),
        hi: None,
    };
    let sized = Ty::int_lit(7).union(Ty::str_lit("")).with_len(at_least_two);
    assert_eq!(sized, Ty::int_lit(7));
    assert!(!Ty::str_lit("").is_disjoint(&sized.negate()));
}

#[test]
fn a_record_too_short_for_an_alternative_is_not_covered_by_it() {
    let field = |ty: Ty| BTreeMap::from([(value::intern("a"), (ty, false))]);
    let two_entries = Ty::record_of_open(field(Ty::of(Tag::Bool))).with_len(Range {
        lo: Some(2),
        hi: None,
    });
    let empty = Ty::record_of(BTreeMap::new());
    assert!(!empty.is_subtype(&two_entries));
    let wider = two_entries
        .union(Ty::tuple_of(vec![Ty::int_lit(1)]))
        .union(Ty::tuple_of(vec![Ty::str_lit("x"), Ty::int_lit(1)]));
    assert!(!empty.is_subtype(&wider), "{empty} is in none of {wider}");
}

#[test]
fn the_length_of_a_recursive_type_is_not_that_of_what_is_inside_it() {
    // μX.(pair | vector<X>) of one element holds `[(1 2)]`; written into the body, the length
    // bound the inner list too.
    let nested = Ty::mu(Ty::of(Tag::Pair).union(Ty::vector_of(Ty::rec_ref())));
    let one = nested.with_len(Range::point(1));
    let pair = Ty::list_shape_of(vec![Ty::int_lit(1), Ty::int_lit(2)]);
    let holds_a_pair = Ty::tuple_of(vec![pair.clone()]);
    assert!(
        !holds_a_pair.is_disjoint(&one),
        "{holds_a_pair} is in {one}"
    );
    assert!(pair.is_disjoint(&one), "{pair} has two elements");
}

#[test]
fn two_recursive_types_in_a_union_keep_their_references_apart() {
    // Each side has a `vector<X>` (`list<X>`) of its own `X`. Compared tag by tag the two were one
    // spelling, so a side was absorbed and its values were lost.
    let of = |base: Ty| Ty::mu(base.union(Ty::vector_of(Ty::rec_ref())));
    let numbers = of(Ty::int_in(Range::at_least(1)));
    let bits = of(Ty::int_in(Range {
        lo: Some(0),
        hi: Some(1),
    }));
    let two = Ty::tuple_of(vec![Ty::int_lit(2)]);
    let ints = Ty::of(Tag::Int).union(Ty::of(Tag::Bool));
    let joined = ints.union(numbers).union(bits);
    assert!(!two.is_disjoint(&joined), "{two} is in {joined}");

    let left = Ty::mu(
        Ty::keyword_lit(value::intern("a"))
            .union(Ty::of(Tag::Set))
            .union(Ty::list_of(Ty::rec_ref())),
    );
    let right = Ty::mu(
        Ty::keyword_lit(value::intern("b"))
            .union(Ty::of(Tag::Map))
            .union(Ty::list_of(Ty::rec_ref())),
    );
    let of_a = Ty::list_shape_of(vec![Ty::keyword_lit(value::intern("a"))]);
    let joined = left.union(right);
    assert!(!of_a.is_disjoint(&joined), "{of_a} is in {joined}");
}
