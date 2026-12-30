//! Exact fractions in less time: the greatest common divisor that keeps them reduced, and the
//! arithmetic over it.
//!
//! `num_bigint` finds a common divisor one bit at a time, each step over the whole number: a
//! fraction of two 80 000-digit numbers took 1.7 s to reduce, in one native call that nothing
//! can interrupt, and every sum of fractions reduces its result (KI-488). Lehmer's method
//! takes about 60 bits at a step: it runs Euclid's algorithm on the leading 128 bits of both
//! numbers for as long as the quotients are sure to be those of the whole numbers, then
//! applies all those steps to the whole numbers at once.

use num_bigint::{BigInt, BigUint, Sign};
use num_rational::BigRational;
use num_traits::{One, Zero};

/// `numerator / denominator` in lowest terms, over a positive denominator. The denominator is
/// not zero.
pub(crate) fn reduced(numerator: BigInt, denominator: BigInt) -> BigRational {
    let (numerator, denominator) = without_common_divisor(numerator, denominator);
    if denominator.sign() == Sign::Minus {
        BigRational::new_raw(-numerator, -denominator)
    } else {
        BigRational::new_raw(numerator, denominator)
    }
}

pub(crate) fn add(left: BigRational, right: BigRational) -> BigRational {
    let ((left_top, left_bottom), (right_top, right_bottom)) = (left.into(), right.into());
    if left_bottom == right_bottom {
        return reduced(left_top + right_top, left_bottom);
    }
    reduced(
        left_top * &right_bottom + right_top * &left_bottom,
        left_bottom * right_bottom,
    )
}

pub(crate) fn subtract(left: BigRational, right: BigRational) -> BigRational {
    add(left, -right)
}

pub(crate) fn multiply(left: BigRational, right: BigRational) -> BigRational {
    // Each is in lowest terms, so what can go is shared across them, and is smaller there.
    let ((left_top, left_bottom), (right_top, right_bottom)) = (left.into(), right.into());
    let (left_top, right_bottom) = without_common_divisor(left_top, right_bottom);
    let (right_top, left_bottom) = without_common_divisor(right_top, left_bottom);
    BigRational::new_raw(left_top * right_top, left_bottom * right_bottom)
}

/// `left / right`; `right` is not zero.
pub(crate) fn divide(left: BigRational, right: BigRational) -> BigRational {
    let (top, bottom): (BigInt, BigInt) = right.into();
    let inverse = if top.sign() == Sign::Minus {
        BigRational::new_raw(-bottom, -top)
    } else {
        BigRational::new_raw(bottom, top)
    };
    multiply(left, inverse)
}

fn without_common_divisor(left: BigInt, right: BigInt) -> (BigInt, BigInt) {
    let divisor = common_divisor(left.magnitude(), right.magnitude());
    if divisor.is_one() || divisor.is_zero() {
        return (left, right);
    }
    let divisor = BigInt::from(divisor);
    (left / &divisor, right / &divisor)
}

/// The greatest number that divides both; the other one when one is zero.
fn common_divisor(left: &BigUint, right: &BigUint) -> BigUint {
    if let (Ok(left), Ok(right)) = (u128::try_from(left), u128::try_from(right)) {
        return BigUint::from(small_common_divisor(left, right));
    }
    let (mut large, mut small) = if left >= right {
        (left.clone(), right.clone())
    } else {
        (right.clone(), left.clone())
    };
    loop {
        // One step of Euclid's own: it brings two numbers of different lengths together, and
        // is the only one there is when the leading bits settle no quotient.
        if small.is_zero() {
            return large;
        }
        let rest = &large % &small;
        (large, small) = (small, rest);
        if let (Ok(large), Ok(small)) = (u128::try_from(&large), u128::try_from(&small)) {
            return BigUint::from(small_common_divisor(large, small));
        }
        let mut large_words = large.to_u64_digits();
        let mut small_words = small.to_u64_digits();
        while let Some(steps) = leading_steps(&large_words, &small_words) {
            steps.apply(&mut large_words, &mut small_words);
        }
        (large, small) = (from_words(&large_words), from_words(&small_words));
    }
}

fn small_common_divisor(mut large: u128, mut small: u128) -> u128 {
    while small != 0 {
        // The machine divides 64 bits by 64 itself; a wider division is a call.
        if let (Ok(mut narrow), Ok(mut divisor)) = (u64::try_from(large), u64::try_from(small)) {
            while divisor != 0 {
                (narrow, divisor) = (divisor, narrow % divisor);
            }
            return u128::from(narrow);
        }
        (large, small) = (small, large % small);
    }
    large
}

fn from_words(words: &[u64]) -> BigUint {
    BigUint::new(
        words
            .iter()
            .flat_map(|word| [*word as u32, (*word >> 32) as u32])
            .collect(),
    )
}

/// Some of Euclid's steps taken together. With `even` they make of (`large`, `small`)
/// (`large_kept * large - small_taken * small`, `small_kept * small - large_taken * large`),
/// and the negative of both otherwise.
struct Steps {
    large_kept: u64,
    small_taken: u64,
    large_taken: u64,
    small_kept: u64,
    even: bool,
}

/// The steps that the leading 128 bits of both numbers settle, or `None` when they settle
/// none, which is also the answer once `small` is shorter by a word or more.
fn leading_steps(large: &[u64], small: &[u64]) -> Option<Steps> {
    let length = large.len();
    if length < 3 || small.len() + 1 < length {
        return None;
    }
    let shift = large[length - 1].leading_zeros();
    let leading = |words: &[u64]| {
        let word = |index: usize| u128::from(words.get(index).copied().unwrap_or(0));
        let two = word(length - 1) << 64 | word(length - 2);
        if shift == 0 {
            two
        } else {
            two << shift | word(length - 3) >> (64 - shift)
        }
    };
    let (mut top, mut next) = (leading(large), leading(small));
    // How much of each whole number is in `top` and in `next`, without the signs, which
    // alternate. A quotient is sure while the rest it leaves is past what the bits left out
    // could change (Collins's condition), which also keeps the factors within 64 bits.
    let (mut large_before, mut large_now, mut large_after) = (0u128, 1u128, 0u128);
    let (mut small_before, mut small_now, mut small_after) = (0u128, 0u128, 1u128);
    let mut even = false;
    while next >= small_after && top - next >= small_now + small_after {
        let quotient = top / next;
        (top, next) = (next, top - quotient * next);
        (large_before, large_now, large_after) =
            (large_now, large_after, large_now + quotient * large_after);
        (small_before, small_now, small_after) =
            (small_now, small_after, small_now + quotient * small_after);
        even = !even;
    }
    if small_before == 0 {
        return None;
    }
    let factor = |value: u128| u64::try_from(value).ok();
    Some(Steps {
        large_kept: factor(large_before)?,
        small_taken: factor(small_before)?,
        large_taken: factor(large_now)?,
        small_kept: factor(small_now)?,
        even,
    })
}

impl Steps {
    fn apply(&self, large: &mut Vec<u64>, small: &mut Vec<u64>) {
        small.resize(large.len(), 0);
        let mut next_large = Difference::default();
        let mut next_small = Difference::default();
        for (large_word, small_word) in large.iter_mut().zip(small.iter_mut()) {
            let of_large = [self.large_kept, self.large_taken].map(|factor| (factor, *large_word));
            let of_small = [self.small_taken, self.small_kept].map(|factor| (factor, *small_word));
            (*large_word, *small_word) = if self.even {
                (
                    next_large.word(of_large[0], of_small[0]),
                    next_small.word(of_small[1], of_large[1]),
                )
            } else {
                (
                    next_large.word(of_small[0], of_large[0]),
                    next_small.word(of_large[1], of_small[1]),
                )
            };
        }
        for words in [large, small] {
            let length = words
                .iter()
                .rposition(|word| *word != 0)
                .map_or(0, |last| last + 1);
            words.truncate(length);
        }
    }
}

/// `factor * number - other factor * other number`, a word at a time from the lowest.
#[derive(Default)]
struct Difference {
    carried: u64,
    other_carried: u64,
    borrowed: bool,
}

impl Difference {
    #[inline(always)]
    fn word(&mut self, (factor, word): (u64, u64), (other_factor, other_word): (u64, u64)) -> u64 {
        let product = u128::from(factor) * u128::from(word) + u128::from(self.carried);
        let other =
            u128::from(other_factor) * u128::from(other_word) + u128::from(self.other_carried);
        self.carried = (product >> 64) as u64;
        self.other_carried = (other >> 64) as u64;
        let (left, below) = (product as u64).overflowing_sub(other as u64);
        let (left, below_again) = left.overflowing_sub(u64::from(self.borrowed));
        self.borrowed = below || below_again;
        left
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A generator of numbers, the same ones every run.
    struct Numbers(u64);

    impl Numbers {
        fn word(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        /// A number of `words` words, of random bits or of long runs of equal ones, where
        /// the leading bits settle the least.
        fn number(&mut self, words: usize) -> BigUint {
            let runs = self.word().is_multiple_of(3);
            from_words(
                &(0..words)
                    .map(|_| match self.word() {
                        bits if !runs => bits,
                        bits if bits % 2 == 0 => 0,
                        _ => u64::MAX,
                    })
                    .collect::<Vec<_>>(),
            )
        }
    }

    /// Euclid's algorithm as it is written down.
    fn euclid(mut large: BigUint, mut small: BigUint) -> BigUint {
        while !small.is_zero() {
            (large, small) = (small.clone(), large % small);
        }
        large
    }

    #[test]
    fn the_common_divisor_is_euclids() {
        let mut numbers = Numbers(0x9E37_79B9_7F4A_7C15);
        for round in 0..4000 {
            let mut length = || (numbers.word() % 9) as usize;
            let (left, right, shared) = (length(), length(), length());
            let shared = numbers.number(shared);
            let left = numbers.number(left) * &shared;
            let right = numbers.number(right) * &shared;
            assert_eq!(
                common_divisor(&left, &right),
                euclid(left.clone(), right.clone()),
                "round {round}: {left} and {right}"
            );
        }
    }

    /// Neighbouring Fibonacci numbers: every quotient is 1, the most steps there can be.
    #[test]
    fn numbers_that_need_the_most_steps() {
        let (mut before, mut now) = (BigUint::one(), BigUint::one());
        for _ in 0..3000 {
            (before, now) = (now.clone(), before + now);
            assert!(common_divisor(&before, &now).is_one());
        }
        let shared = BigUint::from(3u8).pow(500);
        assert_eq!(
            common_divisor(&(&before * &shared), &(&now * &shared)),
            shared
        );
    }

    #[test]
    fn the_arithmetic_is_the_librarys() {
        let mut numbers = Numbers(0xD1B5_4A32_D192_ED03);
        let mut fraction = || {
            let (top, bottom) = (numbers.word() % 5, 1 + numbers.word() % 4);
            let top = BigInt::from(numbers.number(top as usize));
            let bottom = BigInt::from(numbers.number(bottom as usize) + 1u8);
            let top = if numbers.word().is_multiple_of(2) {
                top
            } else {
                -top
            };
            let library = BigRational::new(top.clone(), bottom.clone());
            assert_eq!(
                parts(&reduced(top.clone(), bottom.clone())),
                parts(&library)
            );
            assert_eq!(parts(&reduced(-top, -bottom)), parts(&library));
            library
        };
        for _ in 0..2000 {
            let (left, right) = (fraction(), fraction());
            let both = || (left.clone(), right.clone());
            let ours = |run: fn(BigRational, BigRational) -> BigRational| {
                let (left, right) = both();
                parts(&run(left, right))
            };
            assert_eq!(ours(add), parts(&(&left + &right)));
            assert_eq!(ours(subtract), parts(&(&left - &right)));
            assert_eq!(ours(multiply), parts(&(&left * &right)));
            if !right.is_zero() {
                assert_eq!(ours(divide), parts(&(&left / &right)));
            }
        }
    }

    /// Numerator and denominator as they stand: `==` on fractions reduces, and would hide
    /// one that is not in lowest terms.
    fn parts(fraction: &BigRational) -> (BigInt, BigInt) {
        (fraction.numer().clone(), fraction.denom().clone())
    }

    /// The library takes over 20 times as long at this size, on any machine.
    #[test]
    fn a_long_fraction_is_reduced_in_much_less_than_the_librarys_time() {
        let mut numbers = Numbers(7);
        let (top, bottom) = (numbers.number(1500).into(), numbers.number(1500).into());
        let timed = |reduce: fn(BigInt, BigInt) -> BigRational| {
            let (top, bottom): (BigInt, BigInt) = (BigInt::clone(&top), BigInt::clone(&bottom));
            let began = std::time::Instant::now();
            let fraction = std::hint::black_box(reduce(top, bottom));
            (began.elapsed(), parts(&fraction))
        };
        let (library, expected) = timed(BigRational::new);
        let (ours, found) = (0..3).map(|_| timed(reduced)).min().expect("three runs");
        assert_eq!(found, expected);
        assert!(
            ours * 4 < library,
            "{ours:?}, and the library's {library:?}"
        );
    }
}
