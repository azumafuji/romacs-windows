//! Decimal notation shared by the reader, printer, `string-to-number`,
//! `number-to-string` and `format`. Integer inputs keep every digit until rounding.

const NAN_PAYLOAD: u64 = 0x0007_ffff_ffff_ffff;

/// GNU's quiet NaN carries the low 51 bits of the leading integer.
/// A dot in place of its first digit contributes `digit_to_number`'s -2.
fn nan(whole: &[u8]) -> f64 {
    let payload = if whole.is_empty() {
        u64::MAX - 1
    } else {
        whole.iter().fold(0u64, |n, &c| n.wrapping_mul(10).wrapping_add(u64::from(c - b'0')))
    };
    f64::from_bits(0x7ff8_0000_0000_0000 | (payload & NAN_PAYLOAD))
}

fn digits_end(bytes: &[u8], mut at: usize) -> usize {
    while bytes.get(at).is_some_and(u8::is_ascii_digit) { at += 1; }
    at
}

/// Unsigned bytes after scanning WHOLE integer digits. The Lisp reader
/// requires a complete token, while `string-to-number` accepts a prefix.
/// A dot alone after an integer leaves it an integer unless an exponent follows.
pub(crate) fn float_prefix(bytes: &[u8], whole: usize) -> Option<(f64, usize)> {
    let fraction = if bytes.get(whole) == Some(&b'.') {
        digits_end(bytes, whole + 1)
    } else {
        whole
    };
    let has_fraction = fraction > whole + 1;
    if whole == 0 && !has_fraction { return None; }
    let mut end = fraction;
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let exponent = &bytes[end + 1..];
        if exponent.starts_with(b"+INF") { return Some((f64::INFINITY, end + 5)); }
        if exponent.starts_with(b"+NaN") { return Some((nan(&bytes[..whole]), end + 5)); }
        let signed = matches!(exponent.first(), Some(b'+' | b'-'));
        let start = end + 1 + usize::from(signed);
        let last = digits_end(bytes, start);
        if last > start { end = last; }
    }
    if end == fraction && !has_fraction { return None; }
    let text = std::str::from_utf8(&bytes[..end]).ok()?;
    Some((text.parse().ok()?, end))
}

/// The mantissa and exponent of a number already rounded to precision.
struct Decimal<'a> {
    mantissa: &'a str,
    exponent: isize,
}

impl<'a> Decimal<'a> {
    fn parse(raw: &'a str) -> Self {
        let (mantissa, power) = raw.split_once('e').expect("Rust scientific notation");
        Self {
            mantissa,
            exponent: power.parse().expect("Rust decimal exponent"),
        }
    }

    fn scientific(&self, alternate: bool) -> String {
        let digits = decimal_point(self.mantissa.to_owned(), alternate);
        format!("{digits}e{:+03}", self.exponent)
    }

    /// The # flag retains trailing zeroes except at a carry into scientific
    /// notation. Only that flag needs the exponent before rounding.
    fn general(&self, precision: usize, original: Option<isize>) -> String {
        let power = self.exponent;
        if power < -4 || (power >= 0 && power.unsigned_abs() >= precision) {
            let carry = power.unsigned_abs() == precision && original == Some(power - 1);
            let mut digits = self.mantissa.to_owned();
            if original.is_none() || carry {
                trim_fraction(&mut digits);
            }
            return format!("{}e{power:+03}", decimal_point(digits, original.is_some()));
        }
        let mut fixed = self.fixed();
        if original.is_none() {
            trim_fraction(&mut fixed);
        }
        decimal_point(fixed, original.is_some())
    }

    fn fixed(&self) -> String {
        let (sign, digits) = self
            .mantissa
            .strip_prefix('-')
            .map_or(("", self.mantissa), |d| ("-", d));
        let digits = digits.replace('.', "");
        let point = self.exponent + 1;
        if point <= 0 {
            return format!("{sign}0.{}{digits}", "0".repeat(point.unsigned_abs()));
        }
        let at = point.unsigned_abs();
        if at >= digits.len() {
            return format!("{sign}{digits}{}", "0".repeat(at - digits.len()));
        }
        format!("{sign}{}.{}", &digits[..at], &digits[at..])
    }
}

fn trim_fraction(text: &mut String) {
    if text.contains('.') {
        text.truncate(text.trim_end_matches('0').trim_end_matches('.').len());
    }
}

fn decimal_point(mut number: String, alternate: bool) -> String {
    if alternate && !number.contains('.') {
        number.push('.');
    }
    number
}

/// The magnitude for a finite floating field. Precision is digits after
/// the point for f and e, significant digits for g.
pub(crate) fn float_field(n: f64, mode: char, precision: usize, alternate: bool) -> String {
    match mode {
        'f' => decimal_point(format!("{n:.precision$}"), alternate),
        'e' => Decimal::parse(&format!("{n:.precision$e}")).scientific(alternate),
        'g' => {
            let p = precision.max(1);
            let original = alternate.then(|| Decimal::parse(&format!("{n:e}")).exponent);
            Decimal::parse(&format!("{n:.*e}", p - 1)).general(p, original)
        }
        _ => unreachable!("not a floating field"),
    }
}

pub(crate) fn integer_field(digits: &str, mode: char, precision: usize, alternate: bool) -> String {
    if mode == 'f' {
        let point = if precision != 0 || alternate { "." } else { "" };
        return format!("{digits}{point}{}", "0".repeat(precision));
    }
    let significant = if mode == 'g' {
        precision.max(1)
    } else {
        precision + 1
    };
    let original = isize::try_from(digits.len() - 1).expect("a string fits in isize");
    let (rounded, carry) = rounded_integer(digits, significant);
    let mut mantissa = rounded;
    mantissa.insert(1, '.');
    let decimal = Decimal {
        mantissa: &mantissa,
        exponent: original + isize::from(carry),
    };
    if mode == 'g' {
        decimal.general(significant, alternate.then_some(original))
    } else {
        decimal.scientific(alternate)
    }
}

/// GNU dtoastr tries `DBL_DIG` significant digits, then more until the
/// result reads back exactly. Subnormal numbers start at one digit.
pub(crate) fn print_float(n: f64) -> String {
    if !n.is_finite() {
        let sign = if n.is_sign_negative() { "-" } else { "" };
        return if n.is_nan() {
            format!("{sign}{}.0e+NaN", n.to_bits() & NAN_PAYLOAD)
        } else {
            format!("{sign}1.0e+INF")
        };
    }
    let first = if n.abs() < f64::MIN_POSITIVE { 1 } else { 15 };
    for precision in first..=17 {
        let raw = format!("{n:.*e}", precision - 1);
        if raw.parse::<f64>().is_ok_and(|v| v.to_bits() == n.to_bits()) {
            let mut text = Decimal::parse(&raw).general(precision, None);
            if !text.contains(['.', 'e']) {
                text.push_str(".0");
            }
            return text;
        }
    }
    unreachable!("17 significant digits round-trip binary64")
}

/// Round decimal digits to nearest even and report a carry past the first digit.
fn rounded_integer(raw: &str, precision: usize) -> (String, bool) {
    let mut carry = false;
    let mut digits = raw.as_bytes()[..raw.len().min(precision)].to_vec();
    if raw.len() > precision {
        let tail = &raw.as_bytes()[precision..];
        let round = tail[0] > b'5'
            || (tail[0] == b'5'
                && (tail[1..].iter().any(|&c| c != b'0')
                    || !(digits[precision - 1] - b'0').is_multiple_of(2)));
        if round {
            let mut at = digits.len();
            while at != 0 && digits[at - 1] == b'9' {
                digits[at - 1] = b'0';
                at -= 1;
            }
            if at == 0 {
                digits[0] = b'1';
                carry = true;
            } else {
                digits[at - 1] += 1;
            }
        }
    }
    digits.resize(precision, b'0');
    (String::from_utf8(digits).unwrap(), carry)
}
