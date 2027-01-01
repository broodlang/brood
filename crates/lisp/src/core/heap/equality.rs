//! Value equality, comparison, hashing (child of heap).
use super::*;
use crate::core::hashing::StructureHasher;

/// How many leading elements of a list (or a range) feed its hash; past this only
/// the length does. Bounds hashing a range — which must agree with the equal list —
/// at O(prefix) however long it is.
const LIST_HASH_PREFIX: usize = 256;

/// A set or map whose hash visited at least this many nodes is remembered
/// ([`HashMemo`]). Small keys — a tuple, a set of a few ints — never are, so the common
/// key pays one counter increment per node and nothing else.
const HASH_MEMO_MIN_WORK: u64 = 64;

thread_local! {
    /// Nodes the structural hash has visited on this thread — the memo's measure of work.
    /// Thread-local, not a heap field, so a process pays nothing for it (`process_floor`);
    /// only differences across one hash, which runs on one thread, are read.
    static HASH_WORK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The hash work counter's current value ([`HASH_WORK`]).
fn hash_work() -> u64 {
    HASH_WORK.with(|work| work.get())
}

/// Remembered set and map hashes for one heap, valid for one collection epoch.
///
/// Without it a set nested `n` deep hashed in O(n) — every level re-walks everything below
/// it — so building `#{#{#{…}}}` one level at a time was quadratic: 15 s at depth 20 000.
/// With it each level's hash is computed once and every level above finds it.
#[derive(Default)]
pub(crate) struct HashMemo {
    /// `gc_runs` when the entries were recorded; a collection moves handles, so the
    /// memo empties when it no longer matches.
    epoch: u64,
    /// Raw LOCAL handle (epoch stamp included) → the order-insensitive entry hash.
    entries: std::collections::HashMap<u64, u64>,
}

/// Order two floats as a TOTAL order, for `value_cmp` — which is a sort key, not an
/// IEEE predicate: `partial_cmp(...).unwrap_or(Equal)` would make `NaN` compare **equal to
/// everything**, silently turning `sort` into a no-op (KI-75).
///
/// NaN sorts LAST and is equal only to itself, which is Rust's `f64::total_cmp` and Java's
/// `Double.compare`. That deliberately disagrees with `<`/`<=`/`>`, which stay IEEE (every
/// comparison against NaN is false) — they answer a different question. `compare` promises a
/// total order because `sort` needs one; `<` promises IEEE because arithmetic needs that.
fn float_total_cmp(x: f64, y: f64) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (x.is_nan(), y.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => x.partial_cmp(&y).expect("neither operand is NaN"),
    }
}

/// How every exact number orders against `f` where `f` is no finite number, else `None`: below
/// NaN, which sorts LAST as in [`float_total_cmp`], and inside ±∞. The one place this is
/// answered: the ratio arm once had its own answer, `Equal` for NaN, and one NaN left a list
/// of ratios unsorted (KI-495).
fn any_exact_number_cmp(f: f64) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    if f.is_nan() || f == f64::INFINITY {
        Some(Ordering::Less)
    } else if f == f64::NEG_INFINITY {
        Some(Ordering::Greater)
    } else {
        None
    }
}

/// The least magnitude past which an `i64` may round when it becomes an `f64`.
pub(crate) const EXACT_INT_LIMIT: f64 = 9_007_199_254_740_992.0; // 2^53

/// Whether `rounded` — an integer turned into an `f64` — and `float` leave the integer's own
/// order undecided. Rounding to the nearest `f64` never carries a number past another `f64`,
/// so a rounded compare that finds the two apart is right; only a tie can be false, and only
/// where integers round. The one test the interpreter and the native code both make.
pub(crate) fn rounded_tie(rounded: f64, float: f64) -> bool {
    rounded == float && float.abs() >= EXACT_INT_LIMIT
}

/// Order an integer against a float **exactly**, NaN last.
fn int_cmp_float(integer: i64, float: f64) -> std::cmp::Ordering {
    let rounded = integer as f64;
    if rounded_tie(rounded, float) {
        // A tie, so `float` is a whole number no larger than 2^63, which an `i128` holds.
        return i128::from(integer).cmp(&(float as i128));
    }
    float_total_cmp(rounded, float)
}

/// Order a bignum against a float for `value_cmp`'s heterogeneous numeric
/// fallback, **exactly**. A `NaN` float sorts LAST (so the bignum is `Less`), matching
/// `float_total_cmp`; ±∞ is beyond any finite bignum. Otherwise both
/// sides convert to `BigDecimal` — every finite `f64` is a dyadic rational, so
/// its decimal form is exact, as is the bignum's — and we compare in base 10.
/// This avoids the precision loss of the old `BigInt::to_f64` path, which could
/// misorder a bignum that lies inside f64's range but isn't exactly representable
/// (e.g. between 2^53 and 2^1024) against a near-equal float.
fn bigint_cmp_float(b: &num_bigint::BigInt, f: f64) -> std::cmp::Ordering {
    bigdecimal_cmp_float(&bigdecimal::BigDecimal::from(b.clone()), f)
}

/// Feed an integer to a hash by value: short ones by their `i64`, long ones by sign and digits.
fn hash_integer<H: std::hash::Hasher>(integer: &num_bigint::BigInt, h: &mut H) {
    use std::hash::Hash as _;
    if let Ok(small) = i64::try_from(integer) {
        small.hash(h);
        return;
    }
    (integer.sign() == num_bigint::Sign::Minus).hash(h);
    for digits in integer.iter_u64_digits() {
        digits.hash(h);
    }
}

/// Order two fractions in lowest terms: short ones by cross-multiplying, which `i128` holds.
fn ratio_cmp(
    left: &num_rational::BigRational,
    right: &num_rational::BigRational,
) -> std::cmp::Ordering {
    let small = |ratio: &num_rational::BigRational| {
        Some((
            i128::from(i64::try_from(ratio.numer()).ok()?),
            i128::from(i64::try_from(ratio.denom()).ok()?),
        ))
    };
    match (small(left), small(right)) {
        (Some((left_top, left_bottom)), Some((right_top, right_bottom))) => {
            (left_top * right_bottom).cmp(&(right_top * left_bottom))
        }
        _ => left.cmp(right),
    }
}

/// A decimal's canonical form, `mantissa · 10⁻ˢᶜᵃˡᵉ` with no trailing zero in the mantissa, when
/// its digits fit an `i64`: what `normalized` answers, without writing the digits out.
fn small_decimal(decimal: &bigdecimal::BigDecimal) -> Option<(i64, i64)> {
    let (digits, mut scale) = decimal.as_bigint_and_scale();
    let mut mantissa = i64::try_from(digits.as_ref()).ok()?;
    if mantissa == 0 {
        return Some((0, 0));
    }
    while mantissa % 10 == 0 {
        mantissa /= 10;
        scale = scale.checked_sub(1)?;
    }
    Some((mantissa, scale))
}

/// Numeric equality of two decimals (`1.5M` = `1.50M`).
fn decimal_equal(left: &bigdecimal::BigDecimal, right: &bigdecimal::BigDecimal) -> bool {
    if let (Some(left), Some(right)) = (small_decimal(left), small_decimal(right)) {
        return left == right;
    }
    let ((left_digits, left_scale), (right_digits, right_scale)) =
        (left.as_bigint_and_scale(), right.as_bigint_and_scale());
    if left_scale == right_scale {
        return left_digits == right_digits;
    }
    left.normalized() == right.normalized()
}

/// Order two `mantissa · 10⁻ˢᶜᵃˡᵉ` whose digits fit an `i64` and whose scales are near enough
/// for `i128`; `None` when they are not.
fn small_decimal_cmp(
    left: (&num_bigint::BigInt, i64),
    right: (&num_bigint::BigInt, i64),
) -> Option<std::cmp::Ordering> {
    let mut left_digits = i128::from(i64::try_from(left.0).ok()?);
    let mut right_digits = i128::from(i64::try_from(right.0).ok()?);
    let gap = left.1.checked_sub(right.1)?;
    let factor = 10i128.pow(
        u32::try_from(gap.unsigned_abs())
            .ok()
            .filter(|gap| *gap <= 18)?,
    );
    if gap < 0 {
        left_digits *= factor;
    } else {
        right_digits *= factor;
    }
    Some(left_digits.cmp(&right_digits))
}

/// Order two decimals by value.
fn decimal_cmp(
    left: &bigdecimal::BigDecimal,
    right: &bigdecimal::BigDecimal,
) -> std::cmp::Ordering {
    let ((left_digits, left_scale), (right_digits, right_scale)) =
        (left.as_bigint_and_scale(), right.as_bigint_and_scale());
    small_decimal_cmp((&left_digits, left_scale), (&right_digits, right_scale))
        .unwrap_or_else(|| left.cmp(right))
}

/// Order a `BigDecimal` against a float **exactly** — the shared kernel of the
/// bignum-vs-float and decimal-vs-float `value_cmp` arms. `NaN` sorts LAST (so the
/// left-hand value is `Less`), matching `float_total_cmp`; ±∞ is beyond any finite
/// value. Otherwise compare in base 10: every finite f64 is a dyadic rational,
/// so its `BigDecimal` form is exact — no rounding either side.
fn bigdecimal_cmp_float(b: &bigdecimal::BigDecimal, f: f64) -> std::cmp::Ordering {
    if let Some(order) = any_exact_number_cmp(f) {
        return order;
    }
    // Finite f64 always converts (only NaN/∞ fail, handled above).
    b.cmp(&bigdecimal::BigDecimal::try_from(f).expect("finite f64 → BigDecimal"))
}

/// Order a `BigRational` against a float **exactly** — the ratio-vs-float `value_cmp`
/// arm. Every finite `f64` is a dyadic rational, so `from_float` is exact.
fn ratio_cmp_float(r: &num_rational::BigRational, f: f64) -> std::cmp::Ordering {
    if let Some(order) = any_exact_number_cmp(f) {
        return order;
    }
    r.cmp(&num_rational::BigRational::from_float(f).expect("finite f64 → BigRational"))
}

/// Convert an exact `BigDecimal` to the equal `BigRational` (lossless — a decimal
/// `mantissa · 10⁻ˢᶜᵃˡᵉ` is exactly `mantissa / 10ˢᶜᵃˡᵉ`), or `None` when the scale
/// does not fit the `pow` exponent. Used only by the rare ratio-vs-decimal ordering
/// arm; `BigRational::new` reduces the result.
///
/// The exponent is converted with `try_from`, never `as u32`: an `as` cast silently
/// truncates, and a scale of `4294967297` wrapped to `1` — so a decimal that is
/// effectively zero was compared as `1/10`, and `(< (decimal/of "1e-4294967297") 1/10)`
/// answered **false**. Callers must screen the magnitude first
/// ([`ratio_cmp_bigdecimal`]): `10ˢᶜᵃˡᵉ` is a `scale`-digit bignum, so a large scale
/// is an unbounded allocation even when it does fit a `u32`.
fn bigdecimal_to_ratio(d: &bigdecimal::BigDecimal) -> Option<num_rational::BigRational> {
    use num_bigint::BigInt;
    let (mantissa, scale) = d.as_bigint_and_exponent(); // value = mantissa · 10^(-scale)
    let mag = u32::try_from(scale.checked_abs().unwrap_or(i64::MAX)).ok()?;
    let pow = BigInt::from(10).pow(mag);
    Some(if scale >= 0 {
        crate::core::ratio::reduced(mantissa, pow)
    } else {
        num_rational::BigRational::from_integer(mantissa * pow)
    })
}

/// Bounds on `log₁₀ x` for a nonzero big integer, from its **bit length** alone —
/// no bignum division, so it is O(1). `2^(b-1) ≤ |x| < 2^b` gives
/// `(b-1)·log₁₀2 ≤ log₁₀|x| < b·log₁₀2`; the constants are rounded outward so each
/// side is a true bound. Zero has no logarithm — callers screen it off.
fn log10_bounds(x: &num_bigint::BigInt) -> (i128, i128) {
    let b = x.magnitude().bits() as i128;
    let lo = ((b - 1) * 30102) / 100_000; // 0.30102 < log₁₀2 → a valid lower bound
    let hi = (b * 30104) / 100_000 + 1; // 0.30104 > log₁₀2 → a valid upper bound
    (lo, hi)
}

/// Order a `BigRational` against a `BigDecimal` — the ratio-vs-decimal `value_cmp`
/// arms. Exact, but **without materialising `10ˢᶜᵃˡᵉ` when the two are orders of
/// magnitude apart**. That power is a `scale`-digit bignum, so the naive conversion
/// made `(< 1/2 (decimal/of "1e-1000000000"))` allocate without bound (190MB and still
/// climbing after 20s, never finishing) — and unlike the arithmetic path, an
/// ordering has no error channel to raise on, so the fix has to be to *not need*
/// the power.
///
/// Signs decide first; then an O(1) magnitude screen from bit lengths. Only when
/// the two are within about a factor of ten does it fall back to the exact
/// conversion — and in that band the scale is pinned to the operands' own digit
/// counts, so the cost is proportional to values the caller already holds.
fn ratio_cmp_bigdecimal(
    r: &num_rational::BigRational,
    d: &bigdecimal::BigDecimal,
) -> std::cmp::Ordering {
    use num_traits::{Signed, Zero};
    use std::cmp::Ordering;
    let (m, scale) = d.as_bigint_and_exponent(); // value = m · 10^(-scale)
    let (n, den) = (r.numer(), r.denom()); // den > 0 (BigRational invariant)

    // Signs first — this also covers a zero on either side.
    let sign = |x: &num_bigint::BigInt| {
        if x.is_zero() {
            0i8
        } else if x.is_negative() {
            -1
        } else {
            1
        }
    };
    let (sr, sd) = (sign(n), sign(&m));
    if sr != sd {
        return sr.cmp(&sd);
    }
    if sr == 0 {
        return Ordering::Equal;
    }

    // Same nonzero sign: compare magnitudes, then flip for a negative pair.
    // log₁₀|r| ∈ [nlo - dhi, nhi - dlo]; log₁₀|d| ∈ [mlo - scale, mhi - scale].
    let (nlo, nhi) = log10_bounds(n);
    let (dlo, dhi) = log10_bounds(den);
    let (mlo, mhi) = log10_bounds(&m);
    let scale = scale as i128;
    let (rlo, rhi) = (nlo - dhi, nhi - dlo);
    let (dec_lo, dec_hi) = (mlo - scale, mhi - scale);
    let mag = if rlo > dec_hi {
        Ordering::Greater
    } else if dec_lo > rhi {
        Ordering::Less
    } else {
        match bigdecimal_to_ratio(d) {
            Some(x) => r.abs().cmp(&x.abs()),
            // Comparable magnitudes AND a scale past u32 — that needs a ratio of
            // over four billion digits (a couple of GB of bignum) to reach, so this
            // is unreachable in practice. Fall back to the (deterministic) bound
            // comparison rather than allocating unboundedly or panicking.
            None => rhi.cmp(&dec_hi),
        }
    };
    if sr < 0 { mag.reverse() } else { mag }
}

/// Tag ranks for `value_cmp`'s heterogeneous fallback. The order is mostly
/// aesthetic — what matters is that it's *fixed* so a heterogeneous sort is
/// reproducible. Numbers come first (most common), then strings/keywords/
/// symbols (text), then collections, then everything else.
fn tag_rank(v: Value) -> u8 {
    match v.unpack() {
        ValueRef::Nil => 0,
        ValueRef::Bool(_) => 1,
        ValueRef::Int(_)
        | ValueRef::BigInt(_)
        | ValueRef::Float(_)
        | ValueRef::Decimal(_)
        | ValueRef::Ratio(_) => 2,
        ValueRef::Str(_) => 3,
        ValueRef::Keyword(_) => 4,
        ValueRef::Sym(_) => 5,
        ValueRef::Pair(_) => 6,
        // A range sorts among lists (it is one, lazily).
        ValueRef::Range(_) => 6,
        // A lazy seq-view sorts among lists too (it is one, lazily).
        ValueRef::SeqView(_) => 6,
        ValueRef::Vector(_) => 7,
        ValueRef::Map(_) => 8,
        // A set sorts among collections, just past maps (its own rank so a
        // heterogeneous set-vs-map fallback never needs a same-rank tiebreak).
        ValueRef::Set(_) => 19,
        // A failure is not a collection; it sorts after every collection kind.
        ValueRef::Failure(_) => 24,
        // A record is not a collection either (ADR-542); it sorts after a failure.
        ValueRef::Record { .. } => 25,
        ValueRef::Opaque { .. } => 26,
        ValueRef::Fn(_) => 9,
        ValueRef::Native(_) => 10,
        ValueRef::Macro(_) => 11,
        ValueRef::Ref(_) => 12,
        ValueRef::Pid { .. } => 13,
        ValueRef::Rope(_) => 14,
        ValueRef::Socket(_) => 15,
        ValueRef::Subprocess(_) => 16,
        ValueRef::Table(_) => 18,
        ValueRef::Bytes(_) => 20,
    }
}

impl Heap {
    // ===== Value equality, comparison, and hashing =============================

    /// A `u64` hash of `v` consistent with [`Heap::equal`]: two values that
    /// `equal` agrees on must hash to the same number. Used by the CHAMP map
    /// (ADR-040) to drive trie navigation — top 4 bits pick the root slot,
    /// next 4 the child, …
    ///
    /// Subtle bits the consistency proof rides on:
    /// - `Float(0.0)` and `Float(-0.0)` hash the same (they compare equal).
    /// - `NaN` ≠ `NaN` per IEEE-754, so two `NaN` keys won't be `equal` and
    ///   needn't hash the same — but a single canonical bit pattern still
    ///   keeps the trie well-typed; pick `u64::MAX` so any NaN routes to one
    ///   leaf where it'll fail the `equal` check anyway.
    /// - Maps are insertion-order-independent: the hash XORs each entry's
    ///   `(k, v)` hash so order doesn't matter (XOR is commutative).
    /// - Pair / Vector hashes feed children into a `StructureHasher` so
    ///   structure matters; lists with the same `equal` shape hash the same
    ///   regardless of which `Cons` cells they're built from.
    /// - Region bits in handles are ignored — `hash_value` works on
    ///   *structure*, so a LOCAL pair and its PRELUDE-retagged twin land at
    ///   the same key.
    pub fn hash_value(&self, v: Value) -> u64 {
        use std::hash::Hasher;
        // Fast path for immediate scalars — the overwhelmingly common table/map key
        // (a `sieve` int, a counter, an id, a `persistent-map` key). Building a fresh
        // SipHash `StructureHasher` (128-bit init + finalize) to hash one integer is
        // ~40 ns of pure overhead paid on *every* table/map op; a splitmix64 finalize
        // is a handful of cycles. The hash is internal (buckets/trie slots resolve
        // exact equality with `equal`), so any well-distributed deterministic function
        // is correct — this only re-distributes, and equal scalars still hash equal.
        // A distinct per-type salt keeps `Int(0)`/`Bool(false)`/`Nil` from colliding.
        // Compound values fall through to the unchanged `StructureHasher` path.
        match v.unpack() {
            ValueRef::Int(i) => return Self::hash_int(i),
            ValueRef::Bool(b) => return Self::mix64(b as u64 ^ 0xD1B5_4A32_D192_ED03),
            ValueRef::Nil => return Self::mix64(0xA0761D6478BD642F),
            // A keyword is the most common map key in the language — every record field
            // and every map literal — and a symbol is the next. `value::symbol_hash` is
            // already a well-distributed `u64` of the SPELLING (KI-166), so one mix64
            // finishes the job without the SipHash path.
            ValueRef::Sym(s) => {
                return Self::mix64(crate::core::value::symbol_hash(s) ^ 0x2F72_B4C1_0E33_9A57);
            }
            ValueRef::Keyword(s) => {
                return Self::hash_keyword(s);
            }
            _ => {}
        }
        let mut h = StructureHasher::new();
        self.hash_value_into(v, &mut h);
        h.finish()
    }

    /// The structural hash of a keyword, heap-free: the exact value
    /// [`hash_value`](Self::hash_value) computes for `Value::Keyword`, which delegates here.
    /// By the spelling alone, so it is the same for as long as the process lives, and native
    /// code carries it as a constant beside a key written in the source.
    #[inline]
    pub fn hash_keyword(name: crate::core::value::Symbol) -> u64 {
        Self::mix64(crate::core::value::symbol_hash(name) ^ 0x8E1B_6A93_C705_D2F1)
    }

    /// The structural hash of an `Int`, heap-free — the exact value
    /// [`hash_value`](Self::hash_value) computes for `Value::Int` (that fast path
    /// delegates here). Public for `table`'s dense→hashed migration, which hashes
    /// int keys without a heap in scope.
    #[inline]
    pub fn hash_int(i: i64) -> u64 {
        Self::mix64(i as u64 ^ 0x9E37_79B9_7F4A_7C15)
    }

    /// splitmix64 finalizer: a fast, well-distributed `u64 -> u64` avalanche mix.
    #[inline]
    fn mix64(mut z: u64) -> u64 {
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn hash_value_into<H: std::hash::Hasher>(&self, v: Value, h: &mut H) {
        // Deep-car-nesting guard — see `WALKER_RED_ZONE`. Scalars never recurse,
        // so skip the check for them (the common map/table key).
        if matches!(
            v.unpack(),
            ValueRef::Nil
                | ValueRef::Bool(_)
                | ValueRef::Int(_)
                | ValueRef::Float(_)
                | ValueRef::Sym(_)
                | ValueRef::Keyword(_)
        ) {
            return self.hash_value_into_grown(v, h);
        }
        crate::stack::maybe_grow(WALKER_RED_ZONE, WALKER_STACK_CHUNK, || {
            self.hash_value_into_grown(v, h)
        })
    }

    /// The order-insensitive entry hash of set or map `id`, by `compute`, remembered when
    /// it took real work ([`HashMemo`]). Only LOCAL handles: a shared region's handles move
    /// on that region's own schedule, not this heap's collections.
    fn collection_hash(&self, id: MapId, compute: impl FnOnce() -> u64) -> u64 {
        if id.region() != crate::core::value::LOCAL {
            return compute();
        }
        if let Some(memo) = self.hash_memo.get() {
            let mut memo = memo.borrow_mut();
            if memo.epoch != self.gc_runs {
                memo.entries.clear();
                memo.epoch = self.gc_runs;
            } else if let Some(&found) = memo.entries.get(&id.0) {
                return found;
            }
        }
        let before = hash_work();
        let acc = compute();
        if hash_work().wrapping_sub(before) >= HASH_MEMO_MIN_WORK {
            let memo = self.hash_memo.get_or_init(|| {
                Box::new(std::cell::RefCell::new(HashMemo {
                    epoch: self.gc_runs,
                    entries: Default::default(),
                }))
            });
            let mut memo = memo.borrow_mut();
            if memo.epoch != self.gc_runs {
                memo.entries.clear();
                memo.epoch = self.gc_runs;
            }
            memo.entries.insert(id.0, acc);
        }
        acc
    }

    fn hash_value_into_grown<H: std::hash::Hasher>(&self, v: Value, h: &mut H) {
        use std::hash::{Hash, Hasher};
        HASH_WORK.update(|work| work.wrapping_add(1));
        // A leading byte tags the variant so a `Sym(0)` and an `Int(0)` never
        // collide on the *exact* same hash by accident.
        match v.unpack() {
            ValueRef::Nil => 0u8.hash(h),
            ValueRef::Bool(b) => {
                1u8.hash(h);
                b.hash(h);
            }
            ValueRef::Int(i) => {
                2u8.hash(h);
                i.hash(h);
            }
            ValueRef::BigInt(id) => {
                // A distinct tag byte (17) from Int's (2) so a BigInt never
                // collides with an Int — they're numerically disjoint by the
                // normalize invariant, so equal values still hash equal. Hash
                // the value's own digits so two equal bignums (different handles) hash
                // the same.
                17u8.hash(h);
                hash_integer(self.bigint(id), h);
            }
            ValueRef::Bytes(id) => {
                // Distinct fresh tag byte (21) + the raw bytes, so two
                // equal byte values hash the same and never collide with another type.
                21u8.hash(h);
                self.bytes(id).as_bytes().hash(h);
            }
            ValueRef::Decimal(id) => {
                // Distinct fresh tag byte (22). CRITICAL: numerically equal decimals
                // (`1.5M` / `1.50M`) must hash equal, but BigDecimal's representation
                // (and hash) differs by scale. The canonical form has no trailing zeros; a
                // decimal of many digits may have a short one (`1.000…0M`), so it is asked
                // again once written out, and the digits are hashed one way for each length.
                22u8.hash(h);
                let decimal = self.decimal(id);
                if let Some(canonical) = small_decimal(decimal) {
                    canonical.hash(h);
                } else {
                    let normalized = decimal.normalized();
                    match small_decimal(&normalized) {
                        Some(canonical) => canonical.hash(h),
                        None => normalized.to_string().hash(h),
                    }
                }
            }
            ValueRef::Ratio(id) => {
                // Distinct fresh tag byte (23). A `BigRational` is always reduced with
                // a positive denominator, so its two parts are canonical — equal
                // ratios hash the same, and a ratio never collides with an int/decimal
                // (each carries its own tag byte and a ratio is never integer-valued).
                23u8.hash(h);
                let ratio = self.ratio(id);
                hash_integer(ratio.numer(), h);
                hash_integer(ratio.denom(), h);
            }
            ValueRef::Float(f) => {
                3u8.hash(h);
                if f.is_nan() {
                    u64::MAX.hash(h);
                } else if f == 0.0 {
                    // 0.0 and -0.0 compare equal; canonicalise to +0.0 bits.
                    0u64.hash(h);
                } else {
                    f.to_bits().hash(h);
                }
            }
            // The SPELLING's hash, never the interned id: an id records when a name was
            // first seen in this process, so feeding it here made the hash of any value
            // CONTAINING a symbol depend on boot order too (KI-166).
            ValueRef::Sym(s) => {
                4u8.hash(h);
                crate::core::value::symbol_hash(s).hash(h);
            }
            ValueRef::Keyword(s) => {
                5u8.hash(h);
                crate::core::value::symbol_hash(s).hash(h);
            }
            ValueRef::Str(id) => {
                6u8.hash(h);
                self.string(id).hash(h);
            }
            // A list hashes its first `LIST_HASH_PREFIX` elements and then only its
            // LENGTH — so that a range, which must hash like the list it equals,
            // can do so in O(1) whatever its length (`(range 0 9223372036854775807)`
            // as a key walked 2^63 elements and never returned). Two long lists that
            // differ only past the prefix share a hash; `equal` tells them apart.
            ValueRef::Pair(id) => {
                7u8.hash(h);
                // Walk the cdr spine iteratively (matches `equal`'s loop).
                let mut cur = id;
                let mut length: u128 = 0;
                loop {
                    let (car, cdr) = self.pair(cur);
                    if length < LIST_HASH_PREFIX as u128 {
                        self.hash_value_into(car, h);
                    }
                    length += 1;
                    match cdr.unpack() {
                        ValueRef::Pair(next) => cur = next,
                        other => {
                            // Marker so a 1-pair `(a . b)` doesn't hash the
                            // same as a 2-pair `(a b)` (whose cdr ends Nil).
                            0xFFu8.hash(h);
                            self.hash_value_into(other, h);
                            length.hash(h);
                            break;
                        }
                    }
                }
            }
            // A range hashes byte-for-byte like the proper list it stands in for
            // (it must — `(= (range 5) (list 0 1 2 3 4))`, so they share a hash):
            // the same `7u8` list tag, its first `LIST_HASH_PREFIX` `Int` elements
            // hashed via the same path, then the `0xFF` + `Nil` end-marker a proper
            // list emits and the exact length — O(prefix), never O(length).
            ValueRef::Range(id) => {
                7u8.hash(h);
                let (lo, _, step) = self.range_parts(id);
                let length = self.range_len_exact(id);
                let mut i = lo;
                for _ in 0..length.min(LIST_HASH_PREFIX as i128) {
                    self.hash_value_into(Value::int(i), h);
                    // Past the last element the next step may leave i64; the
                    // bounded loop above has already stopped by then.
                    i = i.wrapping_add(step);
                }
                0xFFu8.hash(h);
                self.hash_value_into(Value::nil(), h);
                (length as u128).hash(h);
            }
            // A lazy seq-view cannot be realised here (no evaluator to run its
            // transducer), so it hashes to a single sentinel bucket — consistent
            // with `equal`'s identity fallback below (two views are `equal` only
            // when the same handle, and same handle ⇒ same hash). The prelude
            // realises a view before it can reach a hash-keyed map in normal use;
            // this is the safe, never-panic fallback for an escaped raw view.
            ValueRef::SeqView(_) => {
                0x5E_u8.hash(h);
            }
            ValueRef::Vector(id) => {
                8u8.hash(h);
                let xs = self.vector(id);
                (xs.len() as u64).hash(h);
                for &x in xs.iter() {
                    self.hash_value_into(x, h);
                }
            }
            ValueRef::Map(id) => {
                9u8.hash(h);
                // Order-insensitive: XOR each entry's hash into an
                // accumulator (XOR is commutative — works regardless of
                // CHAMP trie shape). Mix in size so `{}` ≠ `{a a}` even
                // if the per-entry hash ever conspired to 0.
                let size = self.map_size(id);
                let acc = self.collection_hash(id, || {
                    let mut acc: u64 = 0;
                    self.fold_entries(id, &mut |k, vv| {
                        let mut sub = StructureHasher::new();
                        self.hash_value_into(k, &mut sub);
                        self.hash_value_into(vv, &mut sub);
                        acc ^= sub.finish();
                    });
                    acc
                });
                (size as u64).hash(h);
                acc.hash(h);
            }
            // A failure hashes over its fields like a map, under its own tag byte
            // (24) so a failure never hashes equal to the map with the same entries.
            ValueRef::Failure(id) => {
                24u8.hash(h);
                let mut acc = 0u64;
                let mut size = 0usize;
                self.fold_entries(id, &mut |k, val| {
                    size += 1;
                    let mut e = StructureHasher::new();
                    self.hash_value_into_grown(k, &mut e);
                    self.hash_value_into_grown(val, &mut e);
                    acc ^= e.finish();
                });
                (size as u64).hash(h);
                acc.hash(h);
            }
            // A record hashes its identity and then its fields, under its own tag byte
            // (25), so it never hashes equal to a map, or to another record type with
            // the same fields (ADR-542).
            ValueRef::Record {
                id: rid,
                fields: id,
            }
            | ValueRef::Opaque {
                id: rid,
                fields: id,
            } => {
                let kind: u8 = if matches!(v, Value::Record { .. }) {
                    25
                } else {
                    26
                };
                kind.hash(h);
                crate::core::value::symbol_hash(rid).hash(h);
                let mut acc = 0u64;
                let mut size = 0usize;
                self.fold_entries(id, &mut |k, val| {
                    size += 1;
                    let mut e = StructureHasher::new();
                    self.hash_value_into_grown(k, &mut e);
                    self.hash_value_into_grown(val, &mut e);
                    acc ^= e.finish();
                });
                (size as u64).hash(h);
                acc.hash(h);
            }
            ValueRef::Set(id) => {
                // Order-insensitive like Map (XOR the per-element hashes), but a
                // distinct tag byte (18) and **keys only** (a set's backing values are
                // all `true`) — so a set never hashes the same as the map with the same
                // keys, matching that a set is never `equal` to a map (ADR-060). (Was
                // 23, which `Ratio` above also claims as its own "distinct fresh" byte;
                // harmless — the two are never `equal` — but the stated invariant was
                // false, so the set moved to the unused 18.)
                18u8.hash(h);
                let size = self.map_size(id);
                let acc = self.collection_hash(id, || {
                    let mut acc: u64 = 0;
                    self.fold_entries(id, &mut |k, _vv| {
                        let mut sub = StructureHasher::new();
                        self.hash_value_into(k, &mut sub);
                        acc ^= sub.finish();
                    });
                    acc
                });
                (size as u64).hash(h);
                acc.hash(h);
            }
            // `=` is handle identity, but the HANDLE moves (a collection, `promote`,
            // the freeze, the shared-code collector) while a map's trie keeps the
            // hash its key had at insert — so hash the closure's move-stable
            // `identity` instead, which every move carries (see `Closure::identity`).
            ValueRef::Fn(id) => {
                10u8.hash(h);
                self.closure(id).identity.hash(h);
            }
            ValueRef::Macro(id) => {
                11u8.hash(h);
                self.closure(id).identity.hash(h);
            }
            ValueRef::Native(id) => {
                12u8.hash(h);
                id.0.hash(h);
            }
            ValueRef::Ref(id) => {
                13u8.hash(h);
                id.hash(h);
            }
            ValueRef::Pid { node, id } => {
                14u8.hash(h);
                // Normalize the node stamp for LOCAL pids — `nonode` (pre-node-start)
                // and the current node name are the same runtime — so a pid captured
                // before `node-start` hashes (and compares: see `equal`) the same as
                // the identical process's post-node-start `(self)`. Both stamps map
                // to one sentinel, so a pid-keyed map entry survives the node coming
                // up. Remote pids hash by their real node.
                if crate::dist::is_local(node) {
                    u32::MAX.hash(h);
                } else {
                    node.hash(h);
                }
                id.hash(h);
            }
            ValueRef::Rope(id) => {
                15u8.hash(h);
                // Hash by text content so two ropes with equal text hash equal,
                // consistent with `equal` below. Materialise the whole string:
                // hashing chunk-by-chunk would frame each chunk (str's Hash adds
                // a terminator), so equal text under different chunk boundaries
                // could hash differently — breaking the equal⇒same-hash contract.
                // Only paid when a rope is actually used as a map key (rare).
                self.rope(id).to_string().hash(h);
            }
            ValueRef::Socket(id) => {
                16u8.hash(h);
                id.hash(h);
            }
            ValueRef::Subprocess(id) => {
                19u8.hash(h);
                id.hash(h);
            }
            ValueRef::Table(id) => {
                // Identity-hashed (tag 20; a table is shared mutable state addressed
                // by its registry handle, like a socket — compared by identity).
                20u8.hash(h);
                id.hash(h);
            }
        }
    }

    /// Structural equality (the basis of `=`). Functions/macros/natives compare
    /// by identity (same handle).
    ///
    /// Floats compare by IEEE value, so `-0.0 = 0.0` is true and `nan = nan` is
    /// false — the least-surprising arithmetic semantics (not bitwise equality).
    /// Structural equality of a range against a list spine, element by element,
    /// without materialising the range. Both must run out together.
    fn range_eq_list(&self, rid: VecId, mut lst: Value) -> bool {
        let (lo, hi, step) = self.range_parts(rid);
        let mut i = lo;
        loop {
            let in_range = if step > 0 { i < hi } else { i > hi };
            match (in_range, lst.unpack()) {
                (false, ValueRef::Nil) => return true,
                (true, ValueRef::Pair(p)) => {
                    let (car, cdr) = self.pair(p);
                    if !self.equal(Value::int(i), car) {
                        return false;
                    }
                    match i.checked_add(step) {
                        Some(next) => {
                            i = next;
                            lst = cdr;
                        }
                        // The next step leaves i64, so the range ends HERE — exactly
                        // where `range_to_vec`/the Range hash arm break. Wrapping `i`
                        // instead kept `i < hi` true and made a range compare unequal
                        // to its own list form (a wrong answer in release, a panic
                        // under debug-assertions), so the list must simply run out too.
                        None => return matches!(cdr.unpack(), ValueRef::Nil),
                    }
                }
                // One ran out before the other (or the list is improper).
                _ => return false,
            }
        }
    }

    /// Structural equality of two ranges. An arithmetic sequence is fixed by its
    /// first element, length, and (for length ≥ 2) its step — so this is O(1).
    /// The EXACT lengths: the saturating `range_len` made two ranges longer than
    /// `i64::MAX` compare equal when one had an element the other lacked.
    fn range_eq_range(&self, x: VecId, y: VecId) -> bool {
        let (lo1, _, s1) = self.range_parts(x);
        let (lo2, _, s2) = self.range_parts(y);
        let n1 = self.range_len_exact(x);
        let n2 = self.range_len_exact(y);
        n1 == n2 && (n1 == 0 || lo1 == lo2) && (n1 < 2 || s1 == s2)
    }

    pub fn equal(&self, a: Value, b: Value) -> bool {
        // Fast path: identical immediates/handles (and the common scalar pairs)
        // never need the guard; only compound shapes recurse. Checking here
        // keeps the per-call cost of the deep-nesting guard off the hot
        // scalar-compare path (map/table lookups hash to scalars mostly).
        match (a.unpack(), b.unpack()) {
            (ValueRef::Int(x), ValueRef::Int(y)) => return x == y,
            (ValueRef::Sym(x), ValueRef::Sym(y)) => return x == y,
            (ValueRef::Keyword(x), ValueRef::Keyword(y)) => return x == y,
            (ValueRef::Nil, ValueRef::Nil) => return true,
            (ValueRef::Bool(x), ValueRef::Bool(y)) => return x == y,
            (ValueRef::Float(x), ValueRef::Float(y)) => return x == y,
            // The same heap cell is equal to itself: a value is immutable, so identity is
            // exact for every compound kind, and it makes `=` O(1) on a value handed back
            // from a cache (a memo key, a retained frame, a span band) instead of a walk
            // of its whole structure. Scalars were answered above, so a NaN float stays
            // unequal to itself; a structure holding one compares equal to the same
            // structure, as in every Lisp with an identity fast path.
            (ValueRef::Pair(x), ValueRef::Pair(y)) if x == y => return true,
            (ValueRef::Vector(x), ValueRef::Vector(y)) if x == y => return true,
            (ValueRef::Map(x), ValueRef::Map(y)) if x == y => return true,
            (ValueRef::Set(x), ValueRef::Set(y)) if x == y => return true,
            (ValueRef::Str(x), ValueRef::Str(y)) if x == y => return true,
            (ValueRef::Rope(x), ValueRef::Rope(y)) if x == y => return true,
            (ValueRef::Bytes(x), ValueRef::Bytes(y)) if x == y => return true,
            _ => {}
        }
        // Deep-car-nesting guard — see `WALKER_RED_ZONE`.
        crate::stack::maybe_grow(WALKER_RED_ZONE, WALKER_STACK_CHUNK, || {
            self.equal_grown(a, b)
        })
    }

    fn equal_grown(&self, a: Value, b: Value) -> bool {
        use Value::*; // Stage 1: -> use ValueRef::*; (matched via .unpack())
        match (a.unpack(), b.unpack()) {
            (Nil, Nil) => true,
            // A range equals the list it stands in for (and another range),
            // compared element-wise without materialising either.
            (Range(x), Range(y)) => self.range_eq_range(x, y),
            (Range(x), Pair(_)) => self.range_eq_list(x, b),
            (Pair(_), Range(y)) => self.range_eq_list(y, a),
            // A lazy seq-view can't be realised here (no evaluator for its
            // transducer), so it compares only by handle identity — the safe,
            // never-panic fallback. The prelude `=` realises a view first, so a
            // structural compare against a list/another view goes through the
            // realised lists; this arm only catches an escaped raw view.
            (SeqView(x), SeqView(y)) => x == y,
            (Bool(x), Bool(y)) => x == y,
            (Int(x), Int(y)) => x == y,
            // Two bignums compare by value. An Int vs a BigInt is never equal —
            // the normalize invariant keeps their ranges disjoint — so those
            // mixed pairs fall through to `_ => false`.
            (BigInt(x), BigInt(y)) => self.bigint(x) == self.bigint(y),
            // Two decimals are equal iff their values are numerically equal —
            // `1.5M` == `1.50M` (the canonical form hashed above, so equality and hashing
            // agree). A decimal is its own type, so a Decimal vs an Int/Float falls
            // through to `_ => false`.
            (Decimal(x), Decimal(y)) => decimal_equal(self.decimal(x), self.decimal(y)),
            // Two ratios are equal iff numerically equal — both are reduced with a
            // positive denominator, so their parts are (`BigRational`'s own `==` divides
            // them out). A ratio is its own type (and is never integer-valued), so a
            // Ratio vs anything else is `_ => false`.
            (Ratio(x), Ratio(y)) => {
                let (left, right) = (self.ratio(x), self.ratio(y));
                left.numer() == right.numer() && left.denom() == right.denom()
            }
            (Bytes(x), Bytes(y)) => self.bytes(x).as_bytes() == self.bytes(y).as_bytes(),
            (Float(x), Float(y)) => x == y,
            (Sym(x), Sym(y)) => x == y,
            (Keyword(x), Keyword(y)) => x == y,
            (Str(x), Str(y)) => self.string(x) == self.string(y),
            // Walk the `cdr` spine iteratively so comparing long lists doesn't
            // recurse their length deep; recursion stays bounded by `car` nesting.
            (Pair(x), Pair(y)) => {
                let (mut x, mut y) = (x, y);
                loop {
                    // A shared tail (one list consed onto another) ends the walk here.
                    if x == y {
                        break true;
                    }
                    let (a0, a1) = self.pair(x);
                    let (b0, b1) = self.pair(y);
                    if !self.equal(a0, b0) {
                        break false;
                    }
                    match (a1.unpack(), b1.unpack()) {
                        (Pair(nx), Pair(ny)) => {
                            x = nx;
                            y = ny;
                        }
                        _ => break self.equal(a1, b1),
                    }
                }
            }
            (Vector(x), Vector(y)) => {
                let xs = self.vector(x);
                let ys = self.vector(y);
                xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(&p, &q)| self.equal(p, q))
            }
            // Maps: CHAMP is *canonical* under structural equality, so two
            // equal maps have identical trie shapes — same `data_map` /
            // `node_map` / `is_collision` bits at every node. Recurse
            // structurally; collision leaves fall back to set-equality on
            // their entries (their internal order isn't canonical).
            (Map(x), Map(y)) => self.map_equal(x, y),
            // Two sets are equal iff they hold the same elements. Backed by the same
            // canonical CHAMP as maps (element→`true`), so this reduces to map
            // equality on the underlying trie. A set is never equal to a map — that
            // mixed pair falls through to `_ => false` (distinct kinds, ADR-060).
            (Set(x), Set(y)) => self.map_equal(x, y),
            // Two failures are equal iff they carry the same fields (same CHAMP).
            (Failure(x), Failure(y)) => self.map_equal(x, y),
            // Two records are equal iff they are the same record type with the same
            // fields; a record never equals a map (ADR-542).
            (Record { id: a, fields: x }, Record { id: b, fields: y })
            | (Opaque { id: a, fields: x }, Opaque { id: b, fields: y }) => {
                a == b && self.map_equal(x, y)
            }
            (Fn(x), Fn(y)) => x == y,
            (Macro(x), Macro(y)) => x == y,
            (Native(x), Native(y)) => x == y,
            (Ref(x), Ref(y)) => x == y,
            // Pids are equal by node identity + local id (same process, anywhere).
            // Node identity is *normalized for local pids*: a pid captured BEFORE
            // `node-start` is stamped `nonode`, while the same process's `(self)`
            // afterwards carries the node name — both mean "this runtime" (exactly
            // as `dist::is_local` already treats them for routing), so they must
            // compare equal or every pre-node-start captured pid (a subscriber
            // list, a registry, a pid-keyed marker) silently stops matching the
            // moment the node comes up.
            (Pid { node: n1, id: i1 }, Pid { node: n2, id: i2 }) => {
                i1 == i2 && (n1 == n2 || (crate::dist::is_local(n1) && crate::dist::is_local(n2)))
            }
            // Ropes compare by text content (ropey's PartialEq walks chunks; no
            // full materialisation). Distinct handles to equal text are `=`.
            (Rope(x), Rope(y)) => self.rope(x) == self.rope(y),
            // Sockets are identity values — equal iff the same registry handle.
            (Socket(x), Socket(y)) => x == y,
            // Subprocesses are identity values — equal iff the same registry handle.
            (Subprocess(x), Subprocess(y)) => x == y,
            // Tables are shared mutable state — equal iff the same registry handle
            // (the same store), like a pid. Two distinct tables never compare equal,
            // even with equal contents (identity, not value).
            (Table(x), Table(y)) => x == y,
            _ => false,
        }
    }

    /// Structural equality between two closures — used *only* to dedup a
    /// hot-reload redefinition that didn't actually change the code (a
    /// save-without-change, or `nest format` rewriting the whole file) so it
    /// doesn't append a duplicate into the append-only RUNTIME region
    /// (docs/live-editing.md Stage 5). Deliberately **conservative**: it bails
    /// (returns `false`) on any closure that captured a *local* scope
    /// (`env.is_some()`), handling only the common top-level case where `env`
    /// resolves to the global per-process. Soundness rests on the asymmetry — a
    /// false "not equal" merely keeps today's behaviour (append, i.e. the leak),
    /// while a false "equal" would skip a real redefinition; identical params,
    /// body, optionals, rest, name and doc with no captured scope means the two
    /// closures are behaviourally identical, so "equal" is never false-positive.
    pub(crate) fn closures_structurally_equal(&self, a: ClosureId, b: ClosureId) -> bool {
        let ca = self.closure(a);
        let cb = self.closure(b);
        if ca.env.is_some() || cb.env.is_some() {
            return false;
        }
        ca.name == cb.name
            && ca.doc == cb.doc
            && ca.arms.len() == cb.arms.len()
            && ca.arms.iter().zip(cb.arms.iter()).all(|(aa, ab)| {
                aa.params == ab.params
                    && aa.rest == ab.rest
                    && aa.optionals.len() == ab.optionals.len()
                    && aa.body.len() == ab.body.len()
                    && aa
                        .optionals
                        .iter()
                        .zip(ab.optionals.iter())
                        .all(|((sa, da), (sb, db))| sa == sb && self.equal(*da, *db))
                    && aa
                        .body
                        .iter()
                        .zip(ab.body.iter())
                        .all(|(&x, &y)| self.equal(x, y))
            })
    }

    /// Equality between two CHAMP maps — canonical-form recursion. Two
    /// equal maps have the same node shape (same bitmaps, same children
    /// in slot order), so a structural walk bails on the first mismatch.
    /// Collision leaves fall back to set-equality on their entries (their
    /// internal order isn't canonical — two equally-content collision
    /// leaves can hold their entries in different positions).
    fn map_equal(&self, x: MapId, y: MapId) -> bool {
        let nx = self.map_node(x);
        let ny = self.map_node(y);
        if nx.size != ny.size {
            return false;
        }
        if nx.is_collision != ny.is_collision {
            return false;
        }
        if nx.is_collision {
            // Set-equality on entries. Collision leaves are tiny (entries
            // share the full 64-bit hash — astronomically rare), so O(n²)
            // is fine.
            if nx.data.len() != ny.data.len() {
                return false;
            }
            return nx.data.iter().all(|(k, v)| {
                ny.data
                    .iter()
                    .any(|(k2, v2)| self.equal(*k, *k2) && self.equal(*v, *v2))
            });
        }
        // Branch: same bitmaps → same slot occupancy → same shapes.
        if nx.data_map != ny.data_map || nx.node_map != ny.node_map {
            return false;
        }
        for ((k1, v1), (k2, v2)) in nx.data.iter().zip(ny.data.iter()) {
            if !self.equal(*k1, *k2) || !self.equal(*v1, *v2) {
                return false;
            }
        }
        for (&c1, &c2) in nx.children.iter().zip(ny.children.iter()) {
            if !self.map_equal(c1, c2) {
                return false;
            }
        }
        true
    }

    /// A total structural ordering for `(sort coll)`'s non-numeric fallback.
    /// **Not** Brood-visible as `<`/`compare` — that's a separate decision; this
    /// is just enough to give the sort builtin a defined order on heterogeneous
    /// values without throwing.
    ///
    /// Within a kind, ordering is the natural one: ints by `<`, floats by IEEE,
    /// mixed numerics by promotion (same compromise as `prim_lt`); strings/
    /// symbols/keywords by their text; pairs/vectors lexicographically;
    /// `nil` < `false` < `true`. Across kinds we use a fixed tag order
    /// (`tag_rank`) so a heterogeneous list still has *some* total order — the
    /// alternative is the current "throws on a vector" trap. Maps, fns,
    /// natives, macros, refs, pids fall through to a tag-rank compare (sorting
    /// them by content isn't well-defined here).
    pub fn value_cmp(&self, a: Value, b: Value) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        // Fast path + deep-car-nesting guard, mirroring `equal`/`hash_value_into`:
        // the cons *spine* is walked iteratively below, but a nest built in the
        // CAR (`(fold (fn (acc x) (list acc)) nil (range 200000))`) recurses one
        // native frame per level, and the reader's 256-level cap can't see a value
        // built at runtime; unguarded it would abort on a guard page. Scalars never
        // recurse, so the check stays off the hot sort/compare path.
        match (a.unpack(), b.unpack()) {
            (ValueRef::Int(x), ValueRef::Int(y)) => return x.cmp(&y),
            (ValueRef::Nil, ValueRef::Nil) => return Ordering::Equal,
            (ValueRef::Bool(x), ValueRef::Bool(y)) => return x.cmp(&y),
            (ValueRef::Float(x), ValueRef::Float(y)) => return float_total_cmp(x, y),
            _ => {}
        }
        crate::stack::maybe_grow(WALKER_RED_ZONE, WALKER_STACK_CHUNK, || {
            self.value_cmp_grown(a, b)
        })
    }

    fn value_cmp_grown(&self, a: Value, b: Value) -> std::cmp::Ordering {
        use Value::*;
        use std::cmp::Ordering; // Stage 1: -> use ValueRef::*; (matched via .unpack())
        match (a.unpack(), b.unpack()) {
            (Nil, Nil) => Ordering::Equal,
            (Bool(x), Bool(y)) => x.cmp(&y),
            (Int(x), Int(y)) => x.cmp(&y),
            (Float(x), Float(y)) => float_total_cmp(x, y),
            // EXACT, as every cross-type numeric arm is: a bare `(x as f64)` made two different
            // integers past 2^53 compare EQUAL to one float (KI-75).
            (Int(x), Float(y)) => int_cmp_float(x, y),
            (Float(x), Int(y)) => int_cmp_float(y, x).reverse(),
            // Bignums: compare by value, with the other operand promoted. A
            // BigInt is always outside the i64 range, so a BigInt vs an Int is
            // ordered by the bignum's sign (it's strictly larger/smaller in
            // magnitude than any i64) — `BigInt::cmp` after promotion gives that
            // for free.
            (BigInt(x), BigInt(y)) => self.bigint(x).cmp(self.bigint(y)),
            (BigInt(_) | Int(_), BigInt(_) | Int(_)) => self.bigint_of(a).cmp(&self.bigint_of(b)),
            (BigInt(x), Float(y)) => bigint_cmp_float(self.bigint(x), y),
            (Float(x), BigInt(y)) => bigint_cmp_float(self.bigint(y), x).reverse(),
            // Decimals order by value; against an Int/BigInt promote both to
            // BigDecimal; against a Float compare exactly in base 10 (the f64 is
            // an exact decimal — so ordering is precise, unlike the arithmetic
            // tower's deliberate float contagion).
            (Decimal(x), Decimal(y)) => decimal_cmp(self.decimal(x), self.decimal(y)),
            (Decimal(x), Int(y)) => decimal_cmp(self.decimal(x), &bigdecimal::BigDecimal::from(y)),
            (Int(x), Decimal(y)) => decimal_cmp(&bigdecimal::BigDecimal::from(x), self.decimal(y)),
            (Decimal(x), BigInt(y)) => self
                .decimal(x)
                .cmp(&bigdecimal::BigDecimal::from(self.bigint(y).clone())),
            (BigInt(x), Decimal(y)) => {
                bigdecimal::BigDecimal::from(self.bigint(x).clone()).cmp(self.decimal(y))
            }
            (Decimal(x), Float(y)) => bigdecimal_cmp_float(self.decimal(x), y),
            (Float(x), Decimal(y)) => bigdecimal_cmp_float(self.decimal(y), x).reverse(),
            // Ratios order by value; against an Int/BigInt promote the integer to a
            // ratio; against a Float compare exactly (every finite f64 is a dyadic
            // rational); against a Decimal promote the (exact) decimal to a ratio.
            (Ratio(x), Ratio(y)) => ratio_cmp(self.ratio(x), self.ratio(y)),
            (Ratio(x), Int(y)) => self.ratio(x).cmp(&num_rational::BigRational::from_integer(
                num_bigint::BigInt::from(y),
            )),
            (Int(x), Ratio(y)) => {
                num_rational::BigRational::from_integer(num_bigint::BigInt::from(x))
                    .cmp(self.ratio(y))
            }
            (Ratio(x), BigInt(y)) => self.ratio(x).cmp(&num_rational::BigRational::from_integer(
                self.bigint(y).clone(),
            )),
            (BigInt(x), Ratio(y)) => {
                num_rational::BigRational::from_integer(self.bigint(x).clone()).cmp(self.ratio(y))
            }
            (Ratio(x), Float(y)) => ratio_cmp_float(self.ratio(x), y),
            (Float(x), Ratio(y)) => ratio_cmp_float(self.ratio(y), x).reverse(),
            (Ratio(x), Decimal(y)) => ratio_cmp_bigdecimal(self.ratio(x), self.decimal(y)),
            (Decimal(x), Ratio(y)) => {
                ratio_cmp_bigdecimal(self.ratio(y), self.decimal(x)).reverse()
            }
            (Str(x), Str(y)) => self.string(x).cmp(self.string(y)),
            // Symbols/keywords sort by spelling so it's stable and human-meaningful.
            // Borrowed spellings (`symbol_name_ref`, no allocation) — a `sort` over keyword
            // keys makes O(n log n) of these compares. The same id is the same spelling.
            (Sym(x), Sym(y)) | (Keyword(x), Keyword(y)) => {
                if x == y {
                    return Ordering::Equal;
                }
                crate::core::value::symbol_name_ref(x).cmp(crate::core::value::symbol_name_ref(y))
            }
            // Element-wise over the borrowed slices: `value_cmp` takes `&self`, so nothing
            // below can move or free either vector while they are borrowed.
            (Vector(x), Vector(y)) => {
                let xs: &[Value] = self.vector(x);
                let ys: &[Value] = self.vector(y);
                for (xv, yv) in xs.iter().zip(ys.iter()) {
                    match self.value_cmp(*xv, *yv) {
                        Ordering::Equal => continue,
                        o => return o,
                    }
                }
                xs.len().cmp(&ys.len())
            }
            // Maps by CONTENT: the tag-rank compare at the bottom ranks every map alike, so
            // falling through would make all maps `Equal` and `sort` over maps a silent
            // no-op (the NaN-sort shape, KI-75). The order must be deterministic AND total.
            //
            // Size first — cheap, and it settles most pairs without touching entries. Then
            // the entries in KEY order: a CHAMP's iteration order is an artifact of key
            // hashes, so the pairs must be sorted here or the answer would depend on
            // insertion history and two `equal` maps could compare non-`Equal`.
            // Failures compare by their fields, exactly as maps do — one arm, since
            // the two share the entry-walking CHAMP underneath.
            // Two records of different types order by their ids' spelling; of one type,
            // by their fields as maps do.
            (Record { id: a, .. }, Record { id: b, .. })
            | (Opaque { id: a, .. }, Opaque { id: b, .. })
                if a != b =>
            {
                crate::core::value::symbol_name_ref(a).cmp(crate::core::value::symbol_name_ref(b))
            }
            (Map(x), Map(y))
            | (Failure(x), Failure(y))
            | (Record { fields: x, .. }, Record { fields: y, .. })
            | (Opaque { fields: x, .. }, Opaque { fields: y, .. }) => {
                let (sx, sy) = (self.map_size(x), self.map_size(y));
                if sx != sy {
                    return sx.cmp(&sy);
                }
                let mut xs = self.map_entries(x);
                let mut ys = self.map_entries(y);
                xs.sort_by(|a, b| self.value_cmp(a.0, b.0));
                ys.sort_by(|a, b| self.value_cmp(a.0, b.0));
                for ((xk, xv), (yk, yv)) in xs.iter().zip(ys.iter()) {
                    match self.value_cmp(*xk, *yk) {
                        Ordering::Equal => {}
                        o => return o,
                    }
                    match self.value_cmp(*xv, *yv) {
                        Ordering::Equal => {}
                        o => return o,
                    }
                }
                Ordering::Equal
            }
            // Sets, for the same reason and by the same rule — a set is a map underneath
            // (`equal` sends both to `map_equal`), and it had the same hole: every set
            // compared `Equal` to every other, so `(sort sets)` was a silent no-op. Elements
            // sorted before comparison, since set iteration order is a hash artifact too.
            (Set(x), Set(y)) => {
                let (sx, sy) = (self.map_size(x), self.map_size(y));
                if sx != sy {
                    return sx.cmp(&sy);
                }
                let mut xs = self.set_elems(x);
                let mut ys = self.set_elems(y);
                xs.sort_by(|a, b| self.value_cmp(*a, *b));
                ys.sort_by(|a, b| self.value_cmp(*a, *b));
                for (xv, yv) in xs.iter().zip(ys.iter()) {
                    match self.value_cmp(*xv, *yv) {
                        Ordering::Equal => {}
                        o => return o,
                    }
                }
                Ordering::Equal
            }
            // Lists: walk the cons spine like equal(). Empty list < non-empty.
            (Nil, Pair(_)) => Ordering::Less,
            (Pair(_), Nil) => Ordering::Greater,
            (Pair(x), Pair(y)) => {
                let (mut x, mut y) = (x, y);
                loop {
                    let (a0, a1) = self.pair(x);
                    let (b0, b1) = self.pair(y);
                    match self.value_cmp(a0, b0) {
                        Ordering::Equal => {}
                        o => return o,
                    }
                    match (a1.unpack(), b1.unpack()) {
                        (Pair(nx), Pair(ny)) => {
                            x = nx;
                            y = ny;
                        }
                        _ => return self.value_cmp(a1, b1),
                    }
                }
            }
            _ => tag_rank(a).cmp(&tag_rank(b)),
        }
    }
}

#[cfg(test)]
mod hash_memo_tests {
    use super::*;

    fn nested_sets(heap: &mut Heap, depth: usize) -> Value {
        (0..depth).fold(Value::int(0), |inner, _| heap.set_from_elems(vec![inner]))
    }

    /// Building a set of a set of a set… hashes each new element; without the memo that
    /// re-walked every level below, so the work was quadratic in the depth (~4.5 million
    /// nodes here), with it linear — a level re-walks only down to the nearest remembered
    /// one, at most `HASH_MEMO_MIN_WORK` below (~33 a level measured).
    #[test]
    fn building_nested_sets_hashes_each_level_once() {
        let mut heap = Heap::new();
        let before = hash_work();
        let top = nested_sets(&mut heap, 3000);
        heap.hash_value(top);
        let work = hash_work() - before;
        assert!(work < 3000 * 100, "{work} hash steps for 3000 levels");
    }

    /// A remembered hash is the hash: two structurally equal nested sets, one hashed
    /// through the memo and one fresh, agree — and after a collection moves the set to a
    /// new handle, it still hashes the same.
    #[test]
    fn a_remembered_hash_matches_a_fresh_one_and_survives_a_collection() {
        let mut heap = Heap::new();
        let first = nested_sets(&mut heap, 200);
        let first_hash = heap.hash_value(first);
        let mut other = Heap::new();
        let second = nested_sets(&mut other, 200);
        assert_eq!(first_hash, other.hash_value(second));
        assert!(
            heap.hash_memo
                .get()
                .is_some_and(|memo| !memo.borrow().entries.is_empty())
        );
        let mut roots = [first];
        heap.collect(&mut roots, &mut []);
        assert_eq!(heap.hash_value(roots[0]), first_hash);
    }
}

#[cfg(test)]
mod bigint_cmp_float_tests {
    use super::bigint_cmp_float;
    use num_bigint::BigInt;
    use std::cmp::Ordering;

    #[test]
    fn exact_against_a_float_inside_f64_range() {
        // 2^70 is exactly representable as f64; 2^70 ± 1 are NOT (each rounds to
        // 2^70). The old `BigInt::to_f64` path rounded the bignum and so called
        // all three Equal; the exact BigDecimal comparison orders them correctly.
        let p70 = BigInt::from(2u8).pow(70);
        let one = BigInt::from(1);
        let f = 2f64.powi(70);
        assert_eq!(bigint_cmp_float(&p70, f), Ordering::Equal);
        assert_eq!(bigint_cmp_float(&(&p70 + &one), f), Ordering::Greater);
        assert_eq!(bigint_cmp_float(&(&p70 - &one), f), Ordering::Less);
    }

    /// NaN sorts LAST, so any real value is `Less` than it — an `Equal` here would turn
    /// `(sort [3.0 nan 1.0 2.0])` into a silent no-op (KI-75). `<`/`<=`/`>` stay IEEE —
    /// they answer a different question than a sort key does.
    #[test]
    fn nan_sorts_last_and_infinities_order_by_sign() {
        let b = BigInt::from(5);
        assert_eq!(bigint_cmp_float(&b, f64::NAN), Ordering::Less);
        assert_eq!(bigint_cmp_float(&b, f64::INFINITY), Ordering::Less);
        assert_eq!(bigint_cmp_float(&b, f64::NEG_INFINITY), Ordering::Greater);
    }

    /// The total order `float_total_cmp` promises, stated directly: NaN is greater than
    /// every real, equal to itself, and the ordinary floats are unaffected.
    #[test]
    fn float_total_cmp_is_a_total_order() {
        use super::float_total_cmp;
        assert_eq!(float_total_cmp(f64::NAN, 1.0), Ordering::Greater);
        assert_eq!(float_total_cmp(1.0, f64::NAN), Ordering::Less);
        assert_eq!(float_total_cmp(f64::NAN, f64::NAN), Ordering::Equal);
        assert_eq!(float_total_cmp(f64::NAN, f64::INFINITY), Ordering::Greater);
        assert_eq!(float_total_cmp(1.0, 2.0), Ordering::Less);
        assert_eq!(float_total_cmp(0.0, -0.0), Ordering::Equal);
    }

    /// The `Int` vs `Float` arm used a lossy `as f64` cast, so two DIFFERENT integers either
    /// side of 2^53 compared `Equal` (KI-75). Every other cross-type arm was already exact.
    #[test]
    fn int_vs_float_is_exact_past_2_53() {
        use super::bigdecimal_cmp_float;
        use bigdecimal::BigDecimal;
        // 2^53 = 9007199254740992 is representable; 2^53+1 is not.
        let above = BigDecimal::from(9007199254740993i64);
        let at = 9007199254740992.0f64;
        assert_eq!(bigdecimal_cmp_float(&above, at), Ordering::Greater);
        let at_int = BigDecimal::from(9007199254740992i64);
        assert_eq!(bigdecimal_cmp_float(&at_int, at), Ordering::Equal);
    }

    #[test]
    fn beyond_f64_range_orders_by_sign() {
        let huge = BigInt::from(2u8).pow(2000); // > f64::MAX
        assert_eq!(bigint_cmp_float(&huge, 1.0), Ordering::Greater);
        assert_eq!(bigint_cmp_float(&(-huge), 1.0), Ordering::Less);
    }

    /// Fractions compare, order and hash by their two parts as the library does by dividing, for
    /// a fraction from each place one is made (all of which reduce it); a bignum hashes by
    /// its digits and sign.
    #[test]
    fn fractions_and_bignums_answer_as_the_library_does() {
        let mut interp = crate::Interp::new();
        let mut fractions = Vec::new();
        for text in [
            "1/2",
            "2/4",
            "1/3",
            "2/3",
            "22/7",
            "355/113",
            "9223372036854775807/2",
            "9223372036854775806/9223372036854775807",
            "9223372036854775805/9223372036854775806",
            "9223372036854775809/2",
            "1/9223372036854775807",
            "1/9223372036854775808",
            "2/18446744073709551616",
            "123456789012345678901234567890/17",
            "123456789012345678901234567891/17",
        ] {
            for sign in ["", "-"] {
                for source in [
                    format!("{sign}{text}"),
                    format!("(string/->number \"{sign}{text}\")"),
                    format!("(/ {sign}{})", text.replace('/', " ")),
                ] {
                    let value = interp.eval_str(&source).expect("a fraction");
                    let crate::Value::Ratio(id) = value else {
                        panic!("{source} is no fraction");
                    };
                    fractions.push((value, interp.heap.ratio(id).clone()));
                }
            }
        }
        for (left, left_ratio) in &fractions {
            for (right, right_ratio) in &fractions {
                let case = format!("{left_ratio} and {right_ratio}");
                let equal = left_ratio == right_ratio;
                assert_eq!(interp.heap.equal(*left, *right), equal, "{case}");
                assert_eq!(
                    interp.heap.value_cmp(*left, *right),
                    left_ratio.cmp(right_ratio),
                    "{case}"
                );
                assert_eq!(
                    interp.heap.hash_value(*left) == interp.heap.hash_value(*right),
                    equal,
                    "{case}: the hashes"
                );
            }
        }
        let mut hash = |text: &str| {
            let value = interp.eval_str(text).expect("a bignum");
            interp.heap.hash_value(value)
        };
        let large = hash("123456789012345678901234567890");
        assert_eq!(large, hash("(+ 1 123456789012345678901234567889)"));
        assert_ne!(large, hash("-123456789012345678901234567890"));
        assert_ne!(large, hash("123456789012345678901234567891"));
    }

    /// The short ways to compare two decimals answer as the library's long ones, and equal
    /// decimals hash alike however many zeros each is written with.
    #[test]
    fn small_decimals_answer_as_the_library_does() {
        use super::{decimal_cmp, decimal_equal};
        use bigdecimal::BigDecimal;
        use std::str::FromStr;
        let mut decimals = Vec::new();
        for text in [
            "0",
            "0.00",
            "0e40",
            "1",
            "1.0",
            "1.000000000000000000000000000000",
            "10",
            "1e1",
            "1e18",
            "1e19",
            "1e40",
            "1e-18",
            "1e-19",
            "1e-40",
            "1.5",
            "1.50",
            "1.49",
            "9223372036854775807",
            "9223372036854775808",
            "9.223372036854775807",
            "9.2233720368547758070",
            "9223372036854775807e18",
            "9223372036854775807e19",
            "0.9223372036854775807",
            "123456789012345678901234567890.5",
            "123456789012345678901234567890.50",
            "123456789012345678901234567891.5",
            "1e-9223372036854775807",
        ] {
            decimals.push(BigDecimal::from_str(text).unwrap());
            decimals.push(-BigDecimal::from_str(text).unwrap());
        }
        let far = |decimal: &BigDecimal| decimal.fractional_digit_count().unsigned_abs() > 1000;
        let mut interp = crate::Interp::new();
        for left in &decimals {
            for right in &decimals {
                let equal = left.normalized() == right.normalized();
                assert_eq!(decimal_equal(left, right), equal, "{left:e} = {right:e}");
                // The library writes out every digit of the gap between the scales.
                if !far(left) && !far(right) {
                    assert_eq!(
                        decimal_cmp(left, right),
                        left.cmp(right),
                        "{left:e} {right:e}"
                    );
                }
                if equal {
                    let left_value = interp.heap.alloc_decimal(left.clone());
                    let right_value = interp.heap.alloc_decimal(right.clone());
                    assert_eq!(
                        interp.heap.hash_value(left_value),
                        interp.heap.hash_value(right_value),
                        "{left:e} and {right:e} are equal and hash apart"
                    );
                }
            }
        }
    }

    #[test]
    fn decimal_vs_float_is_exact() {
        use super::bigdecimal_cmp_float;
        use bigdecimal::BigDecimal;
        use std::str::FromStr;
        // The decimal 0.1 is exactly 1/10; the f64 `0.1` is slightly larger
        // (0.1000000000000000055…). Exact comparison must order them, not call
        // them equal (which the old `to_f64` round-trip did).
        let exact_tenth = BigDecimal::from_str("0.1").unwrap();
        assert_eq!(bigdecimal_cmp_float(&exact_tenth, 0.1_f64), Ordering::Less);
        // 0.5 is exactly representable, so they're equal.
        let half = BigDecimal::from_str("0.5").unwrap();
        assert_eq!(bigdecimal_cmp_float(&half, 0.5_f64), Ordering::Equal);
    }
}
