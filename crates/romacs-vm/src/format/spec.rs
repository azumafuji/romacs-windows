//! Parse one conversion and apply field width, sign, padding and precision.
use crate::{Result, numbers::decimal};
use num_bigint::{BigInt, Sign};
use std::{iter::{Copied, Peekable}, slice::Iter};

type Codes<'a> = Peekable<Copied<Iter<'a, u32>>>;

#[derive(Clone, Default)]
pub(super) struct FormatSpec {
    pub argument: Option<usize>,
    pub conversion: char,
    left: bool,
    positive_sign: &'static str,
    alternate: bool,
    zero: bool,
    width: usize,
    precision: Option<usize>,
}

fn digits(chars: &mut Codes<'_>) -> Result<usize> {
    let mut number = 0usize;
    while let Some(code @ 48..=57) = chars.peek().copied() {
        chars.next();
        number = number.checked_mul(10).and_then(|n| n.checked_add((code - 48) as usize))
            .filter(|&n| n <= 1 << 20).ok_or("format width or precision exceeds supported limit")?;
    }
    Ok(number)
}

impl FormatSpec {
    pub fn parse(chars: &mut Codes<'_>) -> Result<Self> {
        let mut result = Self::default();
        let mut field = chars.clone();
        let argument = digits(&mut field)?;
        if field.next_if_eq(&36).is_some() {
            result.argument = Some(argument.checked_sub(1).ok_or("Invalid format field number")?);
            *chars = field;
        }
        loop {
            match chars.peek() {
                Some(45) => result.left = true,
                Some(43) => result.positive_sign = "+",
                Some(32) => if result.positive_sign.is_empty() { result.positive_sign = " "; },
                Some(35) => result.alternate = true,
                Some(48) => result.zero = true,
                _ => break,
            }
            chars.next();
        }
        result.width = digits(chars)?;
        if chars.next_if_eq(&46).is_some() { result.precision = Some(digits(chars)?); }
        result.conversion = chars.next().and_then(char::from_u32).ok_or("incomplete format specifier")?;
        if !matches!(result.conversion, '%' | 's' | 'S' | 'c' | 'd' | 'i' | 'b' | 'B' | 'o' | 'x' | 'X' | 'e' | 'f' | 'g') {
            return Err("unsupported format specifier".into());
        }
        Ok(result)
    }

    fn sign(&self, negative: bool) -> &'static str {
        if negative { "-" } else { self.positive_sign }
    }

    fn pad_number(&self, prefix: &str, body: &str, integer: bool) -> String {
        if prefix.is_empty() && self.width <= body.len() { return body.to_owned(); }
        let padding = self.width.saturating_sub(prefix.len() + body.len());
        let zeros = self.zero && !self.left && (!integer || self.precision.is_none())
            && body.as_bytes().first().is_some_and(u8::is_ascii_hexdigit);
        if self.left { format!("{prefix}{body}{}", " ".repeat(padding)) }
        else if zeros { format!("{prefix}{}{body}", "0".repeat(padding)) }
        else { format!("{}{prefix}{body}", " ".repeat(padding)) }
    }

    fn radix(&self) -> u32 {
        match self.conversion { 'b' | 'B' => 2, 'o' => 8, 'x' | 'X' => 16, _ => 10 }
    }

    pub fn integer(&self, number: &BigInt) -> String {
        let raw = number.to_str_radix(self.radix());
        self.integer_digits(raw.strip_prefix('-').unwrap_or(&raw), number.sign() == Sign::Minus)
    }

    /// `integer` for a fixnum, which needs no bignum to print.
    pub fn fixnum(&self, number: i64) -> String {
        let radix = u64::from(self.radix());
        // Base 2 of the largest magnitude, the longest of all.
        let mut digits = [0u8; 64];
        let (mut left, mut at) = (number.unsigned_abs(), digits.len());
        loop {
            at -= 1;
            digits[at] = b"0123456789abcdef"[usize::try_from(left % radix).expect("a radix digit fits in usize")];
            left /= radix;
            if left == 0 { break; }
        }
        self.integer_digits(std::str::from_utf8(&digits[at..]).expect("ASCII digits"), number < 0)
    }

    /// RAW, a magnitude's digits in this conversion's radix, as a field.
    fn integer_digits(&self, raw: &str, negative: bool) -> String {
        let nonzero = raw != "0";
        let mut body = if self.precision == Some(0) && !nonzero { String::new() } else { raw.to_owned() };
        let zeros = self.precision.unwrap_or(0).saturating_sub(body.len());
        body.insert_str(0, &"0".repeat(zeros));
        if self.conversion == 'X' { body.make_ascii_uppercase(); }
        let mut prefix = self.sign(negative).to_owned();
        if self.alternate {
            match self.conversion {
                'b' | 'B' | 'x' | 'X' if nonzero => { prefix.push('0'); prefix.push(self.conversion); }
                'o' if !body.starts_with('0') => body.insert(0, '0'),
                _ => {}
            }
        }
        self.pad_number(&prefix, &body, true)
    }

    pub fn truncated_float(&self, number: &BigInt) -> String {
        let mut spec = self.clone();
        if matches!(self.conversion, 'd' | 'i') && number.sign() == Sign::NoSign && self.precision == Some(0) {
            spec.precision = Some(1);
        }
        spec.integer(number)
    }

    pub fn float(&self, number: f64) -> String {
        let body = if number.is_nan() { "nan".into() }
            else if number.is_infinite() { "inf".into() }
            else { decimal::float_field(number.abs(), self.conversion, self.precision.unwrap_or(6), self.alternate) };
        self.pad_number(self.sign(number.is_sign_negative()), &body, false)
    }

    pub fn integer_float(&self, number: &BigInt) -> String {
        let raw = number.to_str_radix(10);
        let digits = raw.strip_prefix('-').unwrap_or(&raw);
        let body = decimal::integer_field(digits, self.conversion, self.precision.unwrap_or(6), self.alternate);
        self.pad_number(self.sign(number.sign() == Sign::Minus), &body, false)
    }

    pub(crate) fn text(&self, text: Vec<u8>, multibyte: bool, rule: Option<&crate::width_rule::WidthRule>) -> Vec<u8> {
        self.text_field(text, multibyte, rule).0
    }

    /// Whether a field width or precision makes the text's columns count:
    /// only then is a width rule needed.
    pub(crate) fn counts_columns(&self) -> bool { self.width > 0 || self.precision.is_some() }

    /// `text`, and how many bytes of padding come before the text: where
    /// GNU's field starts for the text's properties (editfns.c:3787, 3797).
    /// RULE counts the columns (`lisp_string_width`), given when
    /// `counts_columns`.
    pub(crate) fn text_field(&self, mut text: Vec<u8>, multibyte: bool, rule: Option<&crate::width_rule::WidthRule>) -> (Vec<u8>, usize) {
        let Some(rule) = rule.filter(|_| self.counts_columns()) else { return (text, 0) };
        if self.precision == Some(0) { text.clear(); }
        let mut at = 0;
        let mut columns = 0;
        while at < text.len() {
            let (code, bytes) = if multibyte { crate::lstring::string_char(&text[at..]) } else { (u32::from(text[at]), 1) };
            let width = rule.width(code);
            if self.precision.is_some_and(|limit| columns + width > limit) { break; }
            columns += width;
            at += bytes;
        }
        text.truncate(at);
        let leading = if self.left { 0 } else { self.width.saturating_sub(columns) };
        (self.pad_text(text, columns), leading)
    }

    pub(crate) fn character(&self, text: Vec<u8>, code: u32, rule: Option<&crate::width_rule::WidthRule>) -> Vec<u8> {
        if code >= 128 { return self.text(text, true, rule); }
        let text = if self.precision == Some(0) { Vec::new() } else { text };
        let columns = text.len();
        self.pad_text(text, columns)
    }

    fn pad_text(&self, mut text: Vec<u8>, columns: usize) -> Vec<u8> {
        let padding = self.width.saturating_sub(columns);
        if self.left { text.extend(std::iter::repeat_n(b' ', padding)); }
        else { text.splice(0..0, std::iter::repeat_n(b' ', padding)); }
        text
    }
}
