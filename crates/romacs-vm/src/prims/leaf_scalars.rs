//! Small GNU scalar primitives, sharing only existing numeric/marker substrates.
use super::{Fault, Leaf, Value};

pub(super) fn number(cx: &Leaf<'_>, value: Value) -> std::result::Result<f64, Fault> {
    Ok(cx.number(value)?.to_f64())
}

defsubr! { name = "atan", gnu = "floatfns.c:103", effect = Pure,
fn atan(cx, y: Value; optional x: Value) {
    let y = number(cx, y)?;
    let result = if x == Value::NIL { y.atan() } else { y.atan2(number(cx, x)?) };
    Ok(cx.float(result))
}}

defsubr! { name = "exp", gnu = "floatfns.c:210", effect = Pure,
fn exp(cx, arg: Value) {
    let result = number(cx, arg)?.exp();
    Ok(cx.float(result))
}}

defsubr! { name = "number-to-string", gnu = "data.c:3067", effect = Reads,
fn number_to_string(cx, arg: Value) {
    // A fixnum's digits, formatted on the stack and copied once into the
    // string's inline bytes.
    if let Some(n) = arg.integer_value() {
        let mut digits = [0; 20];
        return Ok(cx.make_string(crate::data::StrBytes::from_slice(decimal(n, &mut digits)), false));
    }
    let text = if let Some(n) = cx.bignum_ref(arg) { n.to_string() } else {
        let n = cx.float_value(arg).map_err(|_| Fault::Wrong("numberp", arg))?;
        let symbol = cx.intern("float-output-format");
        let format = cx.variable_value(symbol)?.and_then(|v| cx.string_text(v).ok());
        float_text(n, format.as_deref())
    };
    Ok(cx.make_string(text.into_bytes(), false))
}}

/// N in decimal, written backwards from the end of DIGITS: an i64 takes
/// at most 20 characters with its sign.
fn decimal(n: i64, digits: &mut [u8; 20]) -> &[u8] {
    let mut at = digits.len();
    let mut rest = n.unsigned_abs();
    loop {
        at -= 1;
        digits[at] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 { break; }
    }
    if n < 0 {
        at -= 1;
        digits[at] = b'-';
    }
    &digits[at..]
}

fn float_text(n: f64, custom: Option<&str>) -> String {
    if n.is_nan() {
        let payload = n.to_bits() & 0x0007_ffff_ffff_ffff;
        return format!(
            "{}{payload}.0e+NaN",
            if n.is_sign_negative() { "-" } else { "" }
        );
    }
    if n.is_infinite() {
        return crate::numbers::print_float(n);
    }
    if let Some(format) = custom
        .map(|s| s.split_once('\0').map_or(s, |(first, _)| first))
        .and_then(|s| s.strip_prefix("%."))
    {
        let Some(mode) = format.chars().next_back() else { return crate::numbers::print_float(n) };
        let digits = &format[..format.len() - mode.len_utf8()];
        let precision = if digits.is_empty() { Ok(0) } else { digits.parse::<usize>() };
        if digits.bytes().all(|b| b.is_ascii_digit()) && matches!(mode, 'f' | 'e' | 'g')
            && let Ok(p) = precision
            && p <= 15 && (p != 0 || mode == 'f' || digits.is_empty())
        {
            let mut out = crate::numbers::decimal::float_field(n, mode, p, false);
            if !(out.contains(['.', 'e']) || (p == 0 && mode == 'f' && !digits.is_empty())) {
                out.push_str(".0");
            }
            return out;
        }
    }
    crate::numbers::print_float(n)
}

#[cfg(test)]
mod tests {
    #[test]
    fn decimal_writes_every_i64_as_display_does() {
        for n in [0, 1, -1, 9, 10, -10, 1_000_000, i64::from(i32::MAX), (1 << 61) - 1, -(1 << 61), i64::MAX, i64::MIN] {
            let mut digits = [0; 20];
            assert_eq!(super::decimal(n, &mut digits), n.to_string().as_bytes(), "{n}");
        }
    }
}
