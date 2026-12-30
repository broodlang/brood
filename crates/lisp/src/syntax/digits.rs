//! Long numbers from text, in less than the square of their length (KI-483).
//!
//! `num_bigint` reads digits a word at a time and multiplies the whole number so far at each
//! step: 2 million digits took 3.8 s, inside one native call that nothing can interrupt, and
//! a number that long fits in a web request. Here a long run of digits is cut in two, each
//! part read, and the parts put together with one multiplication, for which the library has
//! fast methods. Short numbers, which is all of them in practice, go straight to the library.

use bigdecimal::BigDecimal;
use num_bigint::{BigInt, BigUint, Sign};
use num_rational::BigRational;

/// Up to this many digits the library's own reading is the faster one.
const SHORT: usize = 2048;

/// The sign of `text` and the digits after it.
fn signed(text: &str) -> (Sign, &str) {
    match text.strip_prefix('-') {
        Some(digits) => (Sign::Minus, digits),
        None => (Sign::Plus, text.strip_prefix('+').unwrap_or(text)),
    }
}

fn all_digits(digits: &str, radix: u32) -> bool {
    !digits.is_empty()
        && digits
            .bytes()
            .all(|digit| char::from(digit).is_digit(radix))
}

/// Whether `text` is an integer in base `radix`: digits, with a sign before them or not. What
/// [`integer`] reads, asked without reading it.
pub(crate) fn is_integer(text: &str, radix: u32) -> bool {
    all_digits(signed(text).1, radix)
}

/// The integer `text` spells in base `radix` (2 to 36), or `None` when it is not one.
pub(crate) fn integer(text: &str, radix: u32) -> Option<BigInt> {
    let (sign, digits) = signed(text);
    if !all_digits(digits, radix) {
        return None;
    }
    let magnitude = magnitude(digits.as_bytes(), radix, &mut Vec::new())?;
    Some(BigInt::from_biguint(sign, magnitude))
}

/// The number the ASCII `digits` spell. `powers[level]` is `radix` to the `SHORT << level`:
/// each is the square of the one before, made when a cut of that size first needs it.
fn magnitude(digits: &[u8], radix: u32, powers: &mut Vec<BigUint>) -> Option<BigUint> {
    if digits.len() <= SHORT {
        return BigUint::parse_bytes(digits, radix);
    }
    // The largest cut that leaves something in front of it.
    let level = ((digits.len() - 1) / SHORT).ilog2() as usize;
    while powers.len() <= level {
        let next = match powers.last() {
            Some(power) => power * power,
            None => BigUint::from(radix).pow(SHORT as u32),
        };
        powers.push(next);
    }
    let (high, low) = digits.split_at(digits.len() - (SHORT << level));
    let high = magnitude(high, radix, powers)?;
    let low = magnitude(low, radix, powers)?;
    Some(high * &powers[level] + low)
}

/// The decimal `text` spells (`-1.50`, `2e10`), or `None` when it is not one. The library
/// takes `_` between digits, which no number of Brood's does.
pub(crate) fn decimal(text: &str) -> Option<BigDecimal> {
    if text.contains('_') {
        return None;
    }
    long_decimal(text).or_else(|| text.parse().ok())
}

/// `text` cut at its `/`, when it spells a fraction: an integer over digits that are not all
/// zero, as the reader has it.
fn ratio_parts(text: &str) -> Option<(&str, &str)> {
    let (numerator, denominator) = text.split_once('/')?;
    let over_zero = denominator.bytes().all(|digit| digit == b'0');
    (is_integer(numerator, 10) && all_digits(denominator, 10) && !over_zero)
        .then_some((numerator, denominator))
}

/// Whether [`ratio`] reads `text`, asked without reading it.
pub(crate) fn is_ratio(text: &str) -> bool {
    ratio_parts(text).is_some()
}

/// The fraction `text` spells (`-3/4`), in lowest terms, or `None` when it is not one.
pub(crate) fn ratio(text: &str) -> Option<BigRational> {
    let (numerator, denominator) = ratio_parts(text)?;
    Some(crate::core::ratio::reduced(
        integer(numerator, 10)?,
        integer(denominator, 10)?,
    ))
}

/// [`decimal`] for a text with more digits than the library should be handed; `None` for any
/// other, and for one not of the plain shape, which the library then judges.
fn long_decimal(text: &str) -> Option<BigDecimal> {
    if text.len() <= SHORT {
        return None;
    }
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i64>().ok()?),
        None => (text, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = integer(&[whole, fraction].concat(), 10)?;
    let scale = i64::try_from(fraction.len()).ok()?.checked_sub(exponent)?;
    Some(BigDecimal::new(digits, scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Digits that repeat nowhere near a cut, `length` of them.
    fn digits(length: usize, radix: u32) -> String {
        let mut state = 7u64;
        (0..length)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                char::from_digit((state >> 33) as u32 % radix, radix).expect("a digit")
            })
            .collect()
    }

    #[test]
    fn a_long_number_reads_as_the_library_reads_it() {
        for radix in [2, 3, 10, 16, 36] {
            for length in [
                1,
                SHORT - 1,
                SHORT,
                SHORT + 1,
                2 * SHORT,
                2 * SHORT + 1,
                9000,
                20000,
            ] {
                for sign in ["", "-", "+"] {
                    let text = format!("{sign}{}", digits(length, radix));
                    assert_eq!(
                        integer(&text, radix),
                        BigInt::parse_bytes(text.as_bytes(), radix),
                        "base {radix}, {length} digits, sign {sign:?}"
                    );
                    assert!(is_integer(&text, radix));
                }
            }
        }
        let zeros = format!("{}1{}", "0".repeat(5000), "0".repeat(5000));
        assert_eq!(integer(&zeros, 10), zeros.parse().ok());
    }

    #[test]
    fn what_is_not_a_number_is_none() {
        let long = "7".repeat(3 * SHORT);
        for text in ["", "-", "+", "--1", "+-1", "1_000", " 1", "1.5", "é"] {
            assert_eq!(integer(text, 10), None, "{text:?}");
            assert!(!is_integer(text, 10), "{text:?}");
        }
        for text in [format!("{long}x"), format!("{long}_1"), format!("--{long}")] {
            assert_eq!(integer(&text, 10), None);
            assert_eq!(decimal(&text), None);
        }
        assert_eq!(integer("12", 2), None);
        assert_eq!(decimal("1_000.5"), None);
    }

    #[test]
    fn a_ratio_reads_in_lowest_terms() {
        for (text, spelled) in [
            ("1/2", "1/2"),
            ("+6/4", "3/2"),
            ("-6/4", "-3/2"),
            ("0/7", "0"),
            ("8/2", "4"),
        ] {
            assert_eq!(
                ratio(text).map(|read| read.to_string()).as_deref(),
                Some(spelled)
            );
        }
        for text in [
            "1/0", "1/00", "1/-2", "1/+2", "/2", "1/", "1", "1/2/3", "1.5/2", "1_0/2",
        ] {
            assert_eq!(ratio(text), None, "{text:?}");
        }
        let long = digits(3 * SHORT, 10);
        assert_eq!(ratio(&format!("{long}0/{long}")), "10".parse().ok());
    }

    #[test]
    fn a_long_decimal_reads_as_the_library_reads_it() {
        let long = digits(3 * SHORT, 10);
        for text in [
            format!("1.{long}"),
            format!("-{long}.5"),
            format!("{long}.{long}e-20"),
            format!("0.{long}E+7"),
            format!(".{long}"),
            "1.50".to_string(),
        ] {
            let library: BigDecimal = text.parse().expect("a decimal");
            let read = decimal(&text).expect("a decimal");
            assert_eq!(
                read.as_bigint_and_exponent(),
                library.as_bigint_and_exponent()
            );
        }
    }

    /// Four times the digits is sixteen times the work when each step costs the whole
    /// number so far. In processor time and by ratio: a slow machine is slow at both, and a
    /// busy one makes the longer run wait more often.
    #[test]
    fn the_time_does_not_grow_with_the_square() {
        let (short, long) = ("7".repeat(200_000), "7".repeat(800_000));
        let best = |text: &str| {
            (0..3)
                .map(|_| {
                    let began = crate::process::cputime::thread_cpu_ns();
                    std::hint::black_box(integer(text, 10));
                    crate::process::cputime::thread_cpu_ns() - began
                })
                .min()
                .expect("three runs")
        };
        let (short, long) = (best(&short), best(&long));
        assert!(
            long <= short * 12,
            "{short} ns, and {long} for four times the digits"
        );
    }
}
