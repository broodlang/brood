//! The tenure census (`BROOD_GC_CENSUS=1`, ADR-965): what a minor collection has just moved into
//! the old generation, so a program whose old generation fills with what dies soon after can find
//! which of its structures live just long enough to be tenured (womanblend's game: about 2 000
//! objects a minor in steady play, what makes a major due every few minutes after ADR-936).
//!
//! A collection copies its survivors to the END of the old generation's slabs, so what it tenured
//! is each slab's run past its length before the collection ([`OldLengths`]). The census reads
//! that run and prints one line a tenuring minor to stderr: how many of each kind, the commonest
//! keys of the tenured map nodes (a map's keys name the structure it is), the names of the
//! tenured functions, and the commonest lengths of the tenured vectors. Release-capable; nothing
//! is read unless the variable is set.

use super::*;
use crate::core::value::symbol_name_ref;
use std::collections::HashMap;

/// How many of the commonest keys, names and lengths a census line lists.
const LISTED: usize = 12;

/// How many of a map node's keys its shape names.
const SHAPE_KEYS: usize = 6;

/// Whether `BROOD_GC_CENSUS` is set (to anything but empty or `0`): read once.
pub(super) fn census_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::diagnostics::debug_flags::is_armed(&ON, "BROOD_GC_CENSUS")
}

/// The old generation's slab lengths before a collection: where what it tenures begins.
#[derive(Clone, Copy, Default)]
pub(super) struct OldLengths {
    pairs: usize,
    vectors: usize,
    maps: usize,
    strings: usize,
    closures: usize,
    envs: usize,
}

impl OldLengths {
    pub(super) fn of(old: &Slabs) -> OldLengths {
        OldLengths {
            pairs: old.pairs.len(),
            vectors: old.vectors.len(),
            maps: old.maps.len(),
            strings: old.strings.len(),
            closures: old.closures.len(),
            envs: old.envs.len(),
        }
    }
}

/// What the old generation `old` gained past `before`: the census line's words, without its
/// `[gc-census]` head.
pub(super) fn tenured(old: &Slabs, before: &OldLengths) -> String {
    let fresh = |len: usize, from: usize| len.saturating_sub(from);
    let maps = old.maps.get(before.maps..).unwrap_or(&[]);
    let mut keys: HashMap<String, usize> = HashMap::new();
    let mut shapes: HashMap<String, usize> = HashMap::new();
    for node in maps {
        let mut node_keys: Vec<String> = node.data.iter().map(|(key, _)| key_name(key)).collect();
        for key in &node_keys {
            *keys.entry(key.clone()).or_default() += 1;
        }
        node_keys.sort();
        node_keys.dedup();
        *shapes.entry(shape_of(&node_keys)).or_default() += 1;
    }
    let mut names: HashMap<String, usize> = HashMap::new();
    for closure in old.closures.get(before.closures..).unwrap_or(&[]) {
        let name = closure.name.map_or_else(
            || "fn".to_string(),
            |symbol| symbol_name_ref(symbol).to_string(),
        );
        *names.entry(name).or_default() += 1;
    }
    let mut lengths: HashMap<String, usize> = HashMap::new();
    for vector in old.vectors.get(before.vectors..).unwrap_or(&[]) {
        *lengths
            .entry(vector.as_slice().len().to_string())
            .or_default() += 1;
    }
    format!(
        "pairs={} vectors={} maps={} strings={} closures={} envs={} | keys {} | shapes {} | fns {} | vector lengths {}",
        fresh(old.pairs.len(), before.pairs),
        fresh(old.vectors.len(), before.vectors),
        maps.len(),
        fresh(old.strings.len(), before.strings),
        fresh(old.closures.len(), before.closures),
        fresh(old.envs.len(), before.envs),
        commonest(keys),
        commonest(shapes),
        commonest(names),
        commonest(lengths),
    )
}

/// A map node's keys as one name, `{:a :b …}`: the first `SHAPE_KEYS` of them sorted, and how
/// many more. A small map is one node, so its shape is the map's.
fn shape_of(sorted_keys: &[String]) -> String {
    let shown: Vec<&str> = sorted_keys
        .iter()
        .take(SHAPE_KEYS)
        .map(String::as_str)
        .collect();
    let more = sorted_keys.len().saturating_sub(SHAPE_KEYS);
    if more > 0 {
        format!("{{{} +{more}}}", shown.join(" "))
    } else {
        format!("{{{}}}", shown.join(" "))
    }
}

/// A map key as the census names it: a keyword or symbol by its name, anything else by its kind.
fn key_name(key: &Value) -> String {
    match key {
        Value::Keyword(symbol) => format!(":{}", symbol_name_ref(*symbol)),
        Value::Sym(symbol) => format!("'{}", symbol_name_ref(*symbol)),
        Value::Int(_) => "<int>".to_string(),
        Value::Str(_) => "<string>".to_string(),
        Value::Vector(_) => "<vector>".to_string(),
        _ => "<other>".to_string(),
    }
}

/// The `LISTED` commonest of `counts`, most first (ties by name), as `name count, …`; `-` when
/// there are none.
fn commonest(counts: HashMap<String, usize>) -> String {
    let mut sorted: Vec<(String, usize)> = counts.into_iter().collect();
    sorted.sort_by(|(name_a, count_a), (name_b, count_b)| {
        count_b.cmp(count_a).then_with(|| name_a.cmp(name_b))
    });
    if sorted.is_empty() {
        return "-".to_string();
    }
    sorted
        .into_iter()
        .take(LISTED)
        .map(|(name, count)| format!("{name} {count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commonest_come_first_and_ties_by_name() {
        let counts: HashMap<String, usize> = [("b", 2), ("a", 2), ("c", 5)]
            .into_iter()
            .map(|(name, count)| (name.to_string(), count))
            .collect();
        assert_eq!(commonest(counts), "c 5, a 2, b 2");
        assert_eq!(commonest(HashMap::new()), "-");
    }

    /// What a real minor tenured, read past the old generation's lengths before it: the
    /// tenured map's keys and shape and the tenured vector's length, and nothing the old
    /// generation already held (the map tenured by the first minor is not counted again).
    #[test]
    fn a_census_reads_what_the_minor_just_tenured() {
        use crate::core::value::kw;
        let mut heap = Heap::new();
        let earlier = heap.map_from_pairs(vec![(kw("earlier"), Value::int(1))]);
        let mut roots = vec![earlier];
        heap.minor_collect_as(Minor::TenureAll, &mut roots, &mut []);
        let player =
            heap.map_from_pairs(vec![(kw("hp"), Value::int(10)), (kw("pos"), Value::int(2))]);
        let triple = heap.alloc_vector(vec![Value::int(1), Value::int(2), Value::int(3)]);
        roots.push(player);
        roots.push(triple);
        let before = OldLengths::of(heap.old());
        heap.minor_collect_as(Minor::TenureAll, &mut roots, &mut []);
        let line = tenured(heap.old(), &before);
        assert!(line.contains("maps=1 "), "one map node tenured: {line}");
        assert!(line.contains("vectors=1 "), "one vector tenured: {line}");
        assert!(line.contains("| keys :hp 1, :pos 1 |"), "its keys: {line}");
        assert!(
            line.contains("| shapes {:hp :pos} 1 |"),
            "its shape: {line}"
        );
        assert!(
            line.ends_with("vector lengths 3 1"),
            "the vector's length: {line}"
        );
        assert!(
            !line.contains(":earlier"),
            "the earlier tenured map: {line}"
        );
    }

    #[test]
    fn a_shape_names_its_first_keys_and_how_many_more() {
        let keys: Vec<String> = (0..8).map(|index| format!(":k{index}")).collect();
        assert_eq!(shape_of(&keys[..2]), "{:k0 :k1}");
        assert_eq!(shape_of(&keys), "{:k0 :k1 :k2 :k3 :k4 :k5 +2}");
    }
}
