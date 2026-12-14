//! String concatenation, including byte widening and text property ranges.
use super::{Fault, HashSet, Leaf, Out, Value};
use crate::prim::leaf::ConcatPart;
use crate::quit::{KERNEL_CHUNK, POLL_STEPS, Stopped};

defsubr! { name = "concat", gnu = "fns.c:737", effect = Pure,
fn concat(cx; rest args) {
    if let Some(result) = cx.concat_ascii(args) { return Ok(result); }
    concat_fallback(cx, args)
}}

fn concat_fallback(cx: &mut Leaf<'_>, args: &[Value]) -> Out {
    let mut encoded_parts = Vec::new();
    let mut capacity = 0usize;
    let mut extra = 0usize;
    let mut multibyte = false;
    for (index, &arg) in args.iter().enumerate() {
        if index != 0 && index.is_multiple_of(POLL_STEPS as usize) {
            cx.quittable(Leaf::native_poll)?;
        }
        if let Some(part) = cx.concat_part(arg) {
            multibyte |= part.multibyte && !part.ascii;
            capacity = capacity.saturating_add(part.bytes.len());
            if !part.multibyte && !part.ascii {
                extra = extra.saturating_add(part.bytes.len());
            }
        } else if arg != Value::NIL {
            let values = if cx.pair(arg).is_some() {
                concat_list_chars(cx, arg)?
            } else {
                cx.vector_values(arg).map_err(|_| Fault::Wrong("sequencep", arg))?
            };
            let encoded = encode_concat_chars(cx, &values)?;
            capacity = capacity.saturating_add(encoded.bytes.len());
            multibyte |= encoded.needs_multibyte;
            encoded_parts.push((index, encoded));
        }
    }
    let size = if multibyte { capacity.saturating_add(extra) } else { capacity };
    build_string(cx, size, multibyte, |out, cx, poll| out.append(cx, args, &encoded_parts, poll))
}

/// A Lisp string with its properties, or text supplied by a native renderer.
pub(super) enum Fragment {
    String(Value),
    Text((Vec<u8>, bool)),
}

/// Join native labels and Lisp strings without allocating a Lisp object for
/// every label. A multibyte ASCII key makes the whole description multibyte.
pub(super) fn join(cx: &mut Leaf<'_>, parts: &[Fragment], separator: &[u8]) -> Out {
    let mut multibyte = false;
    let mut size = parts.len().saturating_sub(1).saturating_mul(separator.len());
    for part in parts {
        let (len, multi) = match part {
            Fragment::String(v) => {
                let s = cx.string_ref(*v).ok_or_else(|| Fault::Wrong("stringp", *v))?;
                (s.bytes().len(), s.is_multibyte())
            }
            Fragment::Text((bytes, multi)) => (bytes.len(), *multi),
        };
        size = size.saturating_add(len);
        multibyte |= multi;
    }
    let separator = plain(separator, false);
    build_string(cx, size, multibyte, |out, cx, poll| {
        let stopped = || poll && cx.concat_stop_due();
        for (i, part) in parts.iter().enumerate() {
            if i != 0 { out.push(&separator, stopped)?; }
            let piece = match part {
                Fragment::String(v) => string_part(cx, *v),
                Fragment::Text((bytes, multi)) => plain(bytes, *multi),
            };
            out.push(&piece, stopped)?;
        }
        Ok(())
    })
}

fn string_part<'a>(cx: &'a Leaf<'_>, value: Value) -> ConcatPart<'a> {
    cx.concat_part(value).expect("validated string argument")
}

fn plain(bytes: &[u8], multibyte: bool) -> ConcatPart<'_> {
    let (chars, utf8) = crate::data::LispString::encoding(bytes, multibyte);
    ConcatPart { bytes, chars, multibyte, ascii: bytes.is_ascii(), utf8, properties: None }
}

fn build_string(cx: &mut Leaf<'_>, size: usize, multibyte: bool,
                append: impl Fn(&mut ConcatOutput, &Leaf<'_>, bool) -> Result<(), Stopped>) -> Out {
    let build = |cx: &Leaf<'_>, poll| {
        let mut out = ConcatOutput::new(size, multibyte);
        append(&mut out, cx, poll)?;
        Ok::<_, Stopped>(out.finish())
    };
    let string = if let Ok(string) = build(cx, true) {
        string
    } else {
        cx.quittable(Leaf::native_poll)?;
        build(cx, false).unwrap_or_else(|_| unreachable!())
    };
    Ok(cx.concat_result(string))
}

struct Encoded {
    bytes: Vec<u8>,
    chars: usize,
    needs_multibyte: bool,
    utf8: bool,
}

impl Encoded {
    fn as_part(&self) -> ConcatPart<'_> {
        ConcatPart {
            bytes: &self.bytes, chars: self.chars, multibyte: true,
            ascii: self.bytes.len() == self.chars, utf8: self.utf8, properties: None,
        }
    }
}

fn concat_list_chars(cx: &mut Leaf<'_>, list: Value) -> std::result::Result<Vec<Value>, Fault> {
    let mut values = Vec::new();
    let mut seen = HashSet::default();
    let mut tail = list;
    while let Some((car, cdr)) = cx.pair(tail) {
        // Concat diagnoses the first repeated cons, with the original list.
        if !seen.insert(tail.0) { return Err(Fault::Circular(list)); }
        if values.len() == POLL_STEPS as usize {
            // Precedence is already settled for every cons before the first poll.
            cx.quittable(Leaf::native_poll)?;
            return cx.list_elements_into(tail, values).map_err(|fault| match fault {
                Fault::Circular(_) => Fault::Circular(list),
                other => other,
            });
        }
        values.push(car);
        tail = cdr;
    }
    if tail != Value::NIL { return Err(Fault::Wrong("listp", tail)); }
    Ok(values)
}

fn encode_concat_chars(cx: &mut Leaf<'_>, values: &[Value]) -> std::result::Result<Encoded, Fault> {
    let capacity = if values.len() > POLL_STEPS as usize { values.len() } else { 0 };
    let mut out = Encoded { bytes: Vec::with_capacity(capacity), chars: values.len(), needs_multibyte: false, utf8: true };
    for (index, chunk) in values.chunks(POLL_STEPS as usize).enumerate() {
        if index != 0 { cx.quittable(Leaf::native_poll)?; }
        for &value in chunk {
            let code = value.integer_value().and_then(|n| u32::try_from(n).ok())
                .filter(|&c| c <= crate::lstring::MAX_CHAR).ok_or_else(|| Fault::Wrong("characterp", value))?;
            out.needs_multibyte |= (128..=crate::lstring::MAX_5_BYTE_CHAR).contains(&code);
            out.utf8 &= char::from_u32(code).is_some();
            let mut encoded = [0; 5];
            let n = crate::lstring::char_string(code, &mut encoded);
            out.bytes.extend_from_slice(&encoded[..n]);
        }
    }
    Ok(out)
}

/// The byte copy and its encoding facts. Its quit budget spans parts and
/// property boundaries, including a long sequence of short raw strings.
struct ConcatOutput {
    bytes: Vec<u8>,
    properties: crate::data::StringProperties,
    multibyte: bool,
    utf8: bool,
    chars: usize,
    budget: usize,
}

impl ConcatOutput {
    fn new(capacity: usize, multibyte: bool) -> Self {
        Self {
            bytes: Vec::with_capacity(capacity), properties: crate::data::StringProperties::default(),
            multibyte, utf8: true, chars: 0, budget: KERNEL_CHUNK,
        }
    }

    fn finish(self) -> crate::data::LispString {
        use crate::data::LispString;
        let mut string = if self.multibyte {
            LispString::from_multibyte(self.bytes, self.chars, self.utf8)
        } else {
            LispString::from_bytes(self.bytes, false)
        };
        let len = string.bytes().len();
        string.properties = self.properties.into_for_len(len);
        string
    }

    /// Each non-string argument has already been encoded. Read the
    /// strings in place, in argument order, until a poll stops the copy.
    fn append(&mut self, cx: &Leaf<'_>, args: &[Value], encoded: &[(usize, Encoded)], poll: bool)
        -> std::result::Result<(), Stopped> {
        let mut strings = encoded.iter().peekable();
        let mut steps = crate::quit::Steps::default();
        for (index, &arg) in args.iter().enumerate() {
            if steps.tick() && poll && cx.concat_stop_due() { return Err(Stopped); }
            if arg == Value::NIL { continue; }
            let part = if let Some((_, piece)) = strings.next_if(|(i, _)| *i == index) {
                piece.as_part()
            } else {
                string_part(cx, arg)
            };
            self.push(&part, || poll && cx.concat_stop_due())?;
        }
        Ok(())
    }

    fn push(&mut self, part: &ConcatPart<'_>, mut stop: impl FnMut() -> bool)
        -> std::result::Result<(), Stopped> {
        let at = self.bytes.len();
        self.chars += part.chars;
        let widen = self.multibyte && !part.multibyte && !part.ascii;
        let shrink = !self.multibyte && part.multibyte && !part.ascii;
        let mut copy = |dst: &mut Vec<_>, bytes: &[u8]| {
            let mut rest = bytes;
            while !rest.is_empty() {
                if self.budget == 0 {
                    if stop() { return Err(Stopped); }
                    self.budget = KERNEL_CHUNK;
                }
                let mut len = self.budget.min(rest.len());
                if shrink {
                    while len < rest.len() && rest[len] & 0xc0 == 0x80 { len += 1; }
                }
                let (chunk, tail) = rest.split_at(len);
                if widen {
                    crate::text::append_multibyte_octets(dst, chunk);
                } else if shrink {
                    let mut raw = chunk;
                    while !raw.is_empty() {
                        let (code, width) = crate::lstring::string_char(raw);
                        dst.push(romacs_regex::emacs_char::char_to_byte8(code));
                        raw = &raw[width..];
                    }
                } else {
                    dst.extend_from_slice(chunk);
                }
                rest = tail;
                self.budget = self.budget.saturating_sub(len);
            }
            Ok(())
        };
        if let Some(props) = part.properties.filter(|props| !props.is_empty()) && widen {
            // Widths come from the encoder's output at the property boundaries.
            // The same pass emits both the text and the mapped offsets.
            let mut widened = Vec::new();
            for (range, set) in props.runs().iter(0..part.bytes.len()) {
                let start = self.bytes.len();
                copy(&mut self.bytes, &part.bytes[range])?;
                if self.bytes.len() > start { widened.push((self.bytes.len() - start, set.clone())); }
            }
            self.properties.append_runs_at(at, romacs_store::Runs::from_runs(widened), props.has_uninterned_key());
        } else {
            copy(&mut self.bytes, part.bytes)?;
            if let Some(props) = part.properties {
                self.properties.append_at(at, props);
            }
        }
        self.utf8 &= if widen { self.bytes.len() - at == part.bytes.len() } else { part.utf8 };
        Ok(())
    }
}

// `concat' of the elements of a list with SEPARATOR between each two (nil
// for none): Fmapconcat's Fconcat over its results, which the prelude's
// `mapconcat' collects (lisp/vm/prelude.el). The parts are walked
// once; ASCII strings are joined without building the interleaved list.
defsubr! { name = "romacs--concat-list", gnu = "fns.c:3484", effect = Pure,
fn concat_list(cx, parts: Value; optional separator: Value) {
    let parts = cx.list_elements(parts)?;
    let separator = (separator != Value::NIL && cx.string_chars(separator) != Some(0)).then_some(separator);
    if let Some(result) = cx.concat_ascii_joined::<true>(&parts, separator)? { return Ok(result); }
    let Some(separator) = separator else { return concat(cx, &parts) };
    let mut joined = Vec::with_capacity(2 * parts.len());
    for (index, &part) in parts.iter().enumerate() {
        if index != 0 && index.is_multiple_of(POLL_STEPS as usize) {
            cx.quittable(Leaf::native_poll)?;
        }
        if index > 0 { joined.push(separator); }
        joined.push(part);
    }
    concat(cx, &joined)
}}

#[cfg(test)]
mod tests {
    use super::super::printed;
    use super::{Fault, Leaf, Value, concat};
    use crate::{Vm, prim::Body};

    #[test]
    fn widen_concat_runtime() {
        assert_eq!(printed("(concat \"a\" \"λ\" \"b\")"), "\"aλb\"");
    }

    #[test]
    fn widen_concat_long_list_and_cycle() {
        let mut vm = Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let mut list = Value::NIL;
        for _ in 0..10_000 { list = cx.cons(Value::integer(65).unwrap(), list); }
        let Body::Leaf(body) = concat::DESC.body else { panic!("expected leaf") };
        let result = body(&mut cx, &[list]).unwrap_or_else(|_| panic!("proper list concat"));
        assert_eq!(cx.string_bytes(result).unwrap_or_else(|_| panic!("string result")), vec![65; 10_000]);
        let cycle = cx.cons(Value::integer(65).unwrap(), Value::NIL);
        cx.setcdr(cycle, cycle).unwrap_or_else(|_| panic!("setcdr"));
        assert!(matches!(body(&mut cx, &[cycle]), Err(Fault::Circular(v)) if v == cycle));
    }
}
