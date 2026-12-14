//! GNU `string-to-number`: data.c:3092 and lread.c:4500.
//! An integer outside the fixnum range is a bignum, as `make_bignum_str` makes it.
use crate::prim::Fault;
use crate::Value;

fn radix(base: Value) -> Result<u32, Fault> {
    if base == Value::NIL { return Ok(10); }
    let n = base.integer_value().ok_or_else(|| Fault::Wrong("fixnump", base))?;
    u32::try_from(n).ok().filter(|n| (2..=16).contains(n)).ok_or_else(|| Fault::Range1(base))
}

/// Continue to the end of the digits even on overflow. A decimal
/// fraction or exponent can still make this a float.
fn magnitude(bytes: &[u8], radix: u32) -> (usize, Option<u64>) {
    let mut n = Some(0u64);
    for (i, &byte) in bytes.iter().enumerate() {
        let Some(digit) = char::from(byte).to_digit(radix) else { return (i, n) };
        n = n.and_then(|m| m.checked_mul(u64::from(radix))?.checked_add(u64::from(digit)));
    }
    (bytes.len(), n)
}

defsubr! { name = "string-to-number", gnu = "data.c:3092", effect = Pure,
    fn string_to_number(cx, string: Value; optional base: Value) {
        // GNU checks the string before it checks the radix.
        let view = cx.string_ref(string).ok_or_else(|| Fault::Wrong("stringp", string))?;
        let radix = radix(base)?;
        let mut bytes = view.bytes();
        while let [b' ' | b'\t', tail @ ..] = bytes { bytes = tail; }
        let negative = bytes.first() == Some(&b'-');
        let digits = match bytes {
            [b'+' | b'-', tail @ ..] => tail,
            _ => bytes,
        };
        let (end, small) = magnitude(digits, radix);
        if radix == 10 && let Some((n, _)) = crate::numbers::decimal::float_prefix(digits, end) {
            return Ok(cx.float(if negative { -n } else { n }));
        }
        if let Some(n) = small {
            let n = i128::from(n);
            if let Some(value) = Value::fixnum(if negative { -n } else { n }) {
                return Ok(value);
            }
        }
        let n = num_bigint::BigInt::parse_bytes(&digits[..end], radix).expect("radix digits");
        Ok(cx.bigint(if negative { -n } else { n }))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn string_to_number_preserves_nan_payload_bits_before_printing() {
        for (source, bits) in [
            ("(string-to-number \"1.0e+NaN\")", 0x7ff8_0000_0000_0001),
            ("(string-to-number \"-1.0e+NaN\")", 0xfff8_0000_0000_0001),
            ("(string-to-number \".5e+NaN\")", 0x7fff_ffff_ffff_fffe),
            ("(string-to-number \"-.5e+NaN\")", 0xffff_ffff_ffff_fffe),
            ("(string-to-number \"18446744073709551617.0e+NaN\")", 0x7ff8_0000_0000_0001),
        ] {
            let mut vm = crate::Vm::new();
            let value = vm.eval_source_raw(source).unwrap();
            assert_eq!(vm.number(value).unwrap().to_bits(), bits);
        }
    }
}
