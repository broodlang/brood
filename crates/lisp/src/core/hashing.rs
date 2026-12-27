//! The hasher for the runtime's hot internal tables.
//!
//! `std`'s default `RandomState` is SipHash-1-3: built to resist collision attacks on
//! untrusted keys, and several times slower than it needs to be on the short keys the
//! kernel hashes most — symbol spellings, packed slab indices, heap addresses. On bedit's
//! warm start it was about 3% of the main thread (the symbol interner, the source-position
//! maps, the GC's visited sets), and more on a build from source.
//!
//! `foldhash`'s `fast::RandomState` keeps the property that matters: it is seeded per
//! process, so a symbol name read from untrusted input (`reflect/read-string` interns what
//! it reads) cannot be chosen to collide. It is not a cryptographic hash, and nothing here
//! needs one.
//!
//! Use these for a table on a hot path. A map built once, or one whose iteration order
//! leaks into output, gains nothing from switching.

/// A `HashMap` with the fast seeded hasher. Build with `FastMap::default()`.
pub type FastMap<K, V> = std::collections::HashMap<K, V, foldhash::fast::RandomState>;

/// A `HashSet` with the fast seeded hasher. Build with `FastSet::default()`.
pub type FastSet<T> = std::collections::HashSet<T, foldhash::fast::RandomState>;

/// The hasher behind a value's structural hash: SipHash-1-3 under a zero key, written out
/// here because a map's iteration order follows from it (ADR-1016). `DefaultHasher` is this
/// algorithm today and promises nothing about tomorrow, so an upgraded Rust could reorder
/// every map keyed by strings. It keeps `DefaultHasher`'s strength against chosen keys,
/// which a map read from a request needs and a faster multiply-and-mix hash does not have.
#[derive(Clone)]
pub struct StructureHasher {
    state: [u64; 4],
    /// The bytes not yet mixed in, lowest first, and how many there are (under eight).
    pending: u64,
    pending_bytes: u32,
    length: u64,
}

impl StructureHasher {
    #[allow(clippy::new_without_default)]
    pub fn new() -> StructureHasher {
        StructureHasher {
            state: [
                0x736f_6d65_7073_6575,
                0x646f_7261_6e64_6f6d,
                0x6c79_6765_6e65_7261,
                0x7465_6462_7974_6573,
            ],
            pending: 0,
            pending_bytes: 0,
            length: 0,
        }
    }

    #[inline]
    fn round(state: &mut [u64; 4]) {
        let [mut v0, mut v1, mut v2, mut v3] = *state;
        v0 = v0.wrapping_add(v1);
        v1 = v1.rotate_left(13) ^ v0;
        v0 = v0.rotate_left(32);
        v2 = v2.wrapping_add(v3);
        v3 = v3.rotate_left(16) ^ v2;
        v0 = v0.wrapping_add(v3);
        v3 = v3.rotate_left(21) ^ v0;
        v2 = v2.wrapping_add(v1);
        v1 = v1.rotate_left(17) ^ v2;
        v2 = v2.rotate_left(32);
        *state = [v0, v1, v2, v3];
    }

    #[inline]
    fn mix(&mut self, word: u64) {
        self.state[3] ^= word;
        Self::round(&mut self.state);
        self.state[0] ^= word;
    }

    /// Take in the low `bytes` bytes of `word`; the rest of it is zero.
    #[inline]
    fn take(&mut self, word: u64, bytes: u32) {
        self.length = self.length.wrapping_add(u64::from(bytes));
        self.pending |= word << (8 * self.pending_bytes);
        let held = self.pending_bytes + bytes;
        if held < 8 {
            self.pending_bytes = held;
            return;
        }
        let used = 8 - self.pending_bytes;
        self.mix(self.pending);
        self.pending_bytes = held - 8;
        self.pending = if used < 8 { word >> (8 * used) } else { 0 };
    }
}

impl std::hash::Hasher for StructureHasher {
    fn write(&mut self, bytes: &[u8]) {
        let mut words = bytes.chunks_exact(8);
        for word in &mut words {
            let mut whole = [0u8; 8];
            whole.copy_from_slice(word);
            self.take(u64::from_le_bytes(whole), 8);
        }
        let rest = words.remainder();
        if !rest.is_empty() {
            let mut partial = [0u8; 8];
            partial[..rest.len()].copy_from_slice(rest);
            self.take(u64::from_le_bytes(partial), rest.len() as u32);
        }
    }

    #[inline]
    fn write_u8(&mut self, byte: u8) {
        self.take(u64::from(byte), 1);
    }

    #[inline]
    fn write_u64(&mut self, word: u64) {
        self.take(word, 8);
    }

    fn finish(&self) -> u64 {
        let mut last = self.clone();
        last.mix((self.length << 56) | self.pending);
        last.state[2] ^= 0xff;
        for _ in 0..3 {
            Self::round(&mut last.state);
        }
        last.state.iter().fold(0, |all, word| all ^ word)
    }
}

#[cfg(test)]
mod tests {
    use super::StructureHasher;
    use std::hash::Hasher;

    fn hash_of(parts: &[&[u8]]) -> u64 {
        let mut hasher = StructureHasher::new();
        for part in parts {
            hasher.write(part);
        }
        hasher.finish()
    }

    #[test]
    fn a_structure_hash_is_what_it_has_always_been() {
        // Fixed on purpose: a map's iteration order follows from these.
        let text: Vec<u8> = (0..=63).collect();
        let hashes: Vec<u64> = [0, 1, 7, 8, 9, 63]
            .iter()
            .map(|&length| hash_of(&[&text[..length]]))
            .collect();
        assert_eq!(hashes, EXPECTED, "{hashes:#x?}");
    }

    #[test]
    fn how_the_bytes_arrive_makes_no_difference() {
        let text: Vec<u8> = (0..40).map(|index| index * 7).collect();
        let whole = hash_of(&[&text]);
        for first in 0..=text.len() {
            for second in first..=text.len() {
                let parts = [&text[..first], &text[first..second], &text[second..]];
                assert_eq!(hash_of(&parts), whole, "{first} {second}");
            }
        }
    }

    const EXPECTED: [u64; 6] = [
        0xd1fb_a762_150c_532c,
        0x68a9_1412_8e01_e473,
        0x2f09_8ab0_c751_325a,
        0xead4_11e6_7ebe_2eea,
        0x7592_7f9d_9512_4362,
        0x385d_3e39_e5f3_7359,
    ];
}
