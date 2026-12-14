//! Place wildcard fields in the fourteen slots of an X Logical Font Description.
//! Bit i in a field's mask allows it in slot i. A wildcard can fill several slots.
use super::font::{SLANT, WEIGHT, WIDTH, style_value};
use super::{Leaf, Value};

pub(super) const REGISTRY: usize = 12;
pub(super) const ENCODING: usize = 13;
const FIELDS: usize = 14;

const SYMBOL: u16 = 1 | 2 | 1 << 5 | 1 << 12;
const EMPTY: u16 = 1 | 1 << 5;
const LARGE_NUMBER: u16 = 1 << 7 | 1 << 8 | 1 << 9 | 1 << 11;
const REGISTRY_ENCODING: u16 = 1 << 12 | 1 << 13;

/// Positions allowed by the value itself. Weight, slant and width names can
/// overlap, so try them in order at positions still open to this field.
fn positions(cx: &mut Leaf<'_>, value: Value, first: bool, last: bool, open: u16) -> u16 {
    if value == Value::NIL {
        return open;
    }
    if let Some(number) = value.integer_value() {
        return match number {
            _ if last => 1 << ENCODING,
            0 => 1 << 6 | LARGE_NUMBER,
            ..=48 => 1 << 6,
            _ => LARGE_NUMBER,
        };
    }
    let name = cx.symbol_name(value).unwrap_or_default();
    if name.is_empty() {
        return EMPTY;
    }
    if first {
        return 1;
    }
    if last {
        return if name.ends_with('*') {
            REGISTRY_ENCODING
        } else {
            1 << ENCODING
        };
    }
    for (field, slot) in [(2, WEIGHT), (3, SLANT), (4, WIDTH)] {
        let bit = 1 << field;
        if open & bit != 0 && style_value(cx, slot, &name, false).is_some() {
            return bit;
        }
    }
    if matches!(name.as_str(), "c" | "m" | "p" | "d") {
        1 << 10
    } else {
        SYMBOL
    }
}

/// Each preceding field must end before its successor. Unless it is a
/// wildcard, it must also be able to sit immediately before that successor.
fn constrain_previous(fields: &[Value], masks: &mut [u16], mut next: u16) -> Option<()> {
    for (&value, mask) in fields.iter().zip(masks).rev() {
        let last = u16::BITS - 1 - next.leading_zeros();
        *mask &= (1 << last) - 1;
        if value != Value::NIL {
            *mask &= u16::MAX << next.trailing_zeros().saturating_sub(1);
        }
        if *mask == 0 {
            return None;
        }
        next = *mask;
    }
    Some(())
}

/// `font_expand_wildcards`: tighten the possible positions, then choose the
/// first one for each field. Only a wildcard can account for a gap.
pub(super) fn expand_wildcards(cx: &mut Leaf<'_>, fields: &[Value]) -> Option<[Value; FIELDS]> {
    let count = fields.len();
    if !(1..=FIELDS).contains(&count) {
        return None;
    }
    let mut masks = [0; FIELDS];
    let mut first = 0;
    for (i, &value) in fields.iter().enumerate() {
        let last = FIELDS - count + i;
        let open = ((2_u16 << last) - 1) & (u16::MAX << first);
        let mask = open & positions(cx, value, i == 0, i + 1 == count, open);
        if mask == 0 {
            return None;
        }
        if mask & (1 << first) == 0 || mask & (1 << last) == 0 {
            constrain_previous(&fields[..i], &mut masks[..i], mask)?;
        }
        masks[i] = mask;
        first = mask.trailing_zeros() + 1;
    }
    let mut result = [Value::NIL; FIELDS];
    let mut next = 0;
    for (i, &value) in fields.iter().enumerate() {
        let slot = usize::try_from(masks[i].trailing_zeros()).ok()?;
        if next < slot {
            if i == 0 || fields[i - 1] != Value::NIL {
                return None;
            }
            next = slot;
        }
        *result.get_mut(next)? = value;
        next += 1;
    }
    if fields[count - 1] != Value::NIL && next < REGISTRY {
        return None;
    }
    if let Some(n) = result[ENCODING].integer_value() {
        result[ENCODING] = cx.intern(&n.to_string());
    }
    Some(result)
}

/// On the second pass the family absorbs any surplus dashes.
pub(super) fn boundaries(name: &[u8], mut surplus: usize) -> ([usize; FIELDS + 1], usize) {
    let mut offsets = [0; FIELDS + 1];
    let mut count = usize::from(name == b"*" || name.starts_with(b"*-"));
    for at in memchr::memchr_iter(b'-', name) {
        if surplus > 0 && count == 2 {
            surplus -= 1;
            continue;
        }
        offsets[count] = at + 1;
        count += 1;
        if count == FIELDS {
            break;
        }
    }
    offsets[count] = name.len();
    (offsets, count)
}
