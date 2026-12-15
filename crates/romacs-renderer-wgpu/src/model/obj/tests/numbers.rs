use super::*;
use std::fmt::Write as _;

fn decimal_sample(next: &mut impl FnMut(u64) -> u64) -> String {
    let mut text = String::new();
    if next(3) == 0 {
        text.push(if next(2) == 0 { '-' } else { '+' });
    }
    for _ in 0..next(4) {
        text.push('0');
    }
    let int_len = next(8);
    for _ in 0..int_len {
        text.push(char::from(b'0' + u8::try_from(next(10)).unwrap()));
    }
    let frac_len = match next(4) {
        0 => 0,
        1 => next(20),
        2 => next(900),
        _ => 700 + next(400),
    };
    if frac_len > 0 || int_len == 0 {
        text.push('.');
        for i in 0..frac_len.max(1) {
            // Runs of zeros and nines probe rounding at the cut.
            let digit = match next(5) {
                0 => 0,
                1 => 9,
                _ => u8::try_from(next(10)).unwrap(),
            };
            let digit = if i + 1 == frac_len && next(4) == 0 {
                5
            } else {
                digit
            };
            text.push(char::from(b'0' + digit));
        }
    }
    if next(3) == 0 {
        text.push(if next(2) == 0 { 'e' } else { 'E' });
        if next(2) == 0 {
            text.push('-');
        }
        for _ in 0..next(3) {
            text.push('0');
        }
        text.push_str(&next(12).to_string());
    }
    text
}

/// The parser's numbers are Rust's correctly rounded `f64` of the whole
/// text, also for long digit runs (pseudo-random, reproducible).
#[test]
fn numbers_match_the_correctly_rounded_value_of_the_whole_text() {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let mut checked = 0;
    for _ in 0..3000 {
        let text = decimal_sample(&mut next);
        let expected: f64 = text.parse().unwrap();
        match parse_number(&text, 1) {
            Ok(value) => {
                assert_eq!(value.to_bits(), expected.to_bits(), "{text}");
                checked += 1;
            }
            Err(ObjError::NumberOutOfBounds { .. }) => assert!(expected.abs() > 1e6, "{text}"),
            Err(e) => panic!("{text}: {e}"),
        }
    }
    assert!(checked > 1000, "{checked}");
    // Exponents far beyond any digit count saturate to the same value.
    assert_eq!(parse_number("1e-99999999999999999999", 1), Ok(0.0));
    assert_eq!(
        parse_number("-0.5e-000000000000000000000000000001", 1).map(f64::to_bits),
        Ok((-0.05f64).to_bits())
    );
    assert_eq!(
        parse_number("0e99999999999999999999", 1).map(f64::to_bits),
        Ok(0.0f64.to_bits())
    );
    assert_eq!(parse_number("-0", 1).map(f64::to_bits), Ok((-0.0f64).to_bits()));
    assert_eq!(
        parse_number("1e99999999999999999999", 1),
        Err(ObjError::NumberOutOfBounds { line: 1 })
    );
}

/// The exact decimal expansion of `k * 2^-1075` (every binary64 halfway
/// point is one), from exact integer arithmetic.
fn exact_binary_fraction(k: u64) -> String {
    // k * 5^1075 in base 10^9 limbs, least significant first.
    let mut limbs: Vec<u64> = vec![
        k % 1_000_000_000,
        k / 1_000_000_000 % 1_000_000_000,
        k / 1_000_000_000_000_000_000,
    ];
    for _ in 0..1075 {
        let mut carry = 0u64;
        for limb in &mut limbs {
            let v = *limb * 5 + carry;
            *limb = v % 1_000_000_000;
            carry = v / 1_000_000_000;
        }
        if carry > 0 {
            limbs.push(carry);
        }
    }
    let mut digits = String::new();
    for limb in limbs.iter().rev() {
        write!(digits, "{limb:09}").unwrap();
    }
    let digits = digits.trim_start_matches('0');
    let digits = format!("{digits:0>1076}");
    let (int, frac) = digits.split_at(digits.len() - 1075);
    format!("{int}.{frac}")
}

/// Significant digits of a decimal text (no sign or exponent).
fn significant_digits(text: &str) -> usize {
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    digits.trim_start_matches('0').trim_end_matches('0').len()
}

/// SOL-REVIEW-3 NIT 1: halfway points, subnormals and sticky tails beyond
/// [`MAX_SIGNIFICANT`] digits round as the whole text does. The longest
/// binary64 midpoint, `(2^54 - 3) * 2^-1075`, has 768 significant digits.
#[test]
fn halfway_subnormal_and_sticky_tail_vectors_round_exactly() {
    let longest = exact_binary_fraction((1 << 54) - 3);
    assert_eq!(significant_digits(&longest), 768);
    assert!(significant_digits(&longest) < MAX_SIGNIFICANT);
    let below_one = "0.99999999999999994448884876874217297881841659545898437500";
    let above_one = "1.00000000000000011102230246251565404236316680908203125";
    let mut vectors = vec![
        longest.clone(),
        // Ties to even: down to 1, up to 2^-1074, ...
        above_one.to_owned(),
        below_one.to_owned(),
        exact_binary_fraction(1),
        exact_binary_fraction(3),
        // The smallest subnormal, the largest one, and the smallest normal.
        exact_binary_fraction(2),
        exact_binary_fraction((1 << 53) - 2),
        exact_binary_fraction(1 << 53),
        "4.9406564584124654e-324".to_owned(),
        "2.4703282292062327e-324".to_owned(),
        "2.4703282292062328e-324".to_owned(),
    ];
    // A nonzero digit far past the kept prefix breaks each tie upward; a
    // tail of zeros does not; one short of the midpoint rounds down.
    for midpoint in [longest, above_one.to_owned(), exact_binary_fraction(1)] {
        let zeros = "0".repeat(MAX_SIGNIFICANT + 50);
        vectors.push(format!("{midpoint}{zeros}1"));
        vectors.push(format!("{midpoint}{zeros}"));
        let mut short = midpoint.clone().into_bytes();
        let last = short.iter().rposition(|b| (b'1'..=b'9').contains(b)).unwrap();
        short[last] -= 1;
        vectors.push(format!("{}{}9", String::from_utf8(short).unwrap(), zeros));
        vectors.push(format!("-{midpoint}{zeros}1"));
    }
    for text in &vectors {
        let expected: f64 = text.parse().unwrap();
        assert_eq!(
            parse_number(text, 1).map(f64::to_bits),
            Ok(expected.to_bits()),
            "{}…",
            &text[..text.len().min(40)]
        );
    }
    // The sticky tail changes the result (the vectors are not vacuous).
    let tie = exact_binary_fraction(1);
    let zeros = "0".repeat(MAX_SIGNIFICANT + 50);
    assert_eq!(parse_number(&tie, 1), Ok(0.0));
    assert_eq!(parse_number(&format!("{tie}{zeros}1"), 1), Ok(f64::from_bits(1)));
}
