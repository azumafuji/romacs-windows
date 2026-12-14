//! Build Lisp values from the shared scanner without holding a heap borrow
//! across allocation. A leaf cannot collect or enter Lisp, so its temporary
//! values remain valid until it returns, including across native quit polls.
use super::{ArrayType, Config, Fault, Leaf, ObjectType, Parsed};
use crate::{Value, Vm, data};
use romacs_json::scanner::{Error, ErrorKind, Event, EventKind, NumberKind, ScanStep, Scanner};
use romacs_json::strings::DecodeStop;
use std::hash::BuildHasher;
use std::ops::Range;

/// A string, a borrowed stack slice, a zero-copy single-chunk buffer slice,
/// or a copied multi-chunk buffer window.
pub(super) enum Input<'b> {
    String(Value),
    Slice(&'b [u8]),
    BufferChunk { index: usize, start: usize, end: usize },
    Buffer(Vec<u8>),
}

/// Stack prefix size for `json-parse-buffer`: avoids both heap allocation and
/// per-token piece-tree lookups for typical NDJSON/LSP values.
pub(super) const INLINE_BUF: usize = 512;

/// Borrow the contiguous GNU-internal bytes starting at `start` up to `end`
/// from the single piece holding `start`.
pub(super) fn contiguous_slice(
    text: crate::text_access::TextRef<'_>,
    start: usize,
    end: usize,
) -> &[u8] {
    if start >= end {
        return &[];
    }
    let mut cur = text.store_text().cursor();
    if let Some((bytes, off)) = cur.internal_bytes_at(start) {
        let lo = start - off;
        let hi = (end - off).min(bytes.len());
        return bytes.get(lo..hi).unwrap_or(&[]);
    }
    let Some((slice, _)) = cur.chunks_in(start..end).next() else {
        return &[];
    };
    match slice {
        romacs_store::Slice::Utf8(s) => s.as_bytes(),
        romacs_store::Slice::Verbatim(b) => b,
        romacs_store::Slice::Raw(b) if !text.multibyte() => b,
        romacs_store::Slice::Raw(b) => &b[..b.iter().take_while(|&&c| c < 0x80).count()],
    }
}

impl Input<'_> {
    fn bytes<'a>(&'a self, vm: &'a Vm) -> Option<&'a [u8]> {
        match self {
            Self::String(value) => match vm.object_if(*value) {
                Some(data::Object::String(text) | data::Object::RawString(text)) => {
                    Some(text.bytes())
                }
                Some(data::Object::Bytes(bytes)) => Some(bytes),
                _ => None,
            },
            Self::Slice(bytes) => Some(bytes),
            Self::BufferChunk { index, start, end } => {
                let text = vm.text_at(*index).ok()?;
                Some(contiguous_slice(text, *start, *end))
            }
            Self::Buffer(bytes) => Some(bytes),
        }
    }

    fn slice<'a>(&'a self, vm: &'a Vm, span: Range<usize>) -> Option<&'a [u8]> {
        self.bytes(vm)?.get(span)
    }
}

pub(super) enum ParseResult {
    Done(Value, usize),
    Incomplete,
}

type Scanned<T> = std::result::Result<T, Error>;

enum StepErr {
    Scan(Error),
    Fault(Fault),
}

impl From<Error> for StepErr {
    fn from(error: Error) -> Self { Self::Scan(error) }
}

impl From<Fault> for StepErr {
    fn from(fault: Fault) -> Self { Self::Fault(fault) }
}

type Stepped<T> = std::result::Result<T, StepErr>;

/// Whitespace one step skips: a longer run takes several, polled as any.
const SPACE_RUN: usize = 1 << 12;
/// Byte chunk between quit polls when copying plain long strings or counting error lines.
const TOKEN_POLL_BYTES: usize = 16 * 1024;
/// Digits threshold above which `BigInt` parsing runs chunked + polled.
const BIGINT_POLL_DIGITS: usize = 4096;

fn syntax(position: usize) -> Error {
    Error {
        kind: ErrorKind::Syntax,
        position,
    }
}

fn count_value(cx: &mut Leaf<'_>, count: usize) -> Value {
    i64::try_from(count)
        .ok()
        .and_then(Value::fixnum)
        .unwrap_or_else(|| cx.bigint(num_bigint::BigInt::from(count)))
}

fn quoted_span(event: Event) -> Range<usize> {
    event.start.saturating_add(1)..event.end.saturating_sub(1)
}

/// Only symbols can be shared this way. Hash table keys are independently
/// allocated mutable Lisp strings. Memoize the raw spelling by span, with a
/// byte comparison on every hit; alternate spellings intern the same symbol.
#[derive(Default)]
struct Keys {
    seed: foldhash::fast::RandomState,
    symbols: crate::HashMap<u64, (Range<usize>, Value)>,
    name: Vec<u8>,
}

struct Parser<'l, 'a, 'b> {
    cx: &'l mut Leaf<'a>,
    input: Input<'b>,
    multibyte: bool,
    conf: Config,
    scanner: Scanner,
    values: Vec<Value>,
    containers: Vec<usize>,
    keys: Keys,
}

impl Parser<'_, '_, '_> {
    /// json_signal_error: (ERROR LINE nil POSITION) at the cursor the
    /// scanner reached. A multibyte caller's position counts characters.
    fn fail(&mut self, Error { kind, position }: Error) -> Fault {
        let name = match kind {
            ErrorKind::Eof => "json-end-of-file",
            ErrorKind::Syntax => "json-parse-error",
            ErrorKind::Trailing => "json-trailing-content",
            ErrorKind::Utf8 => "json-utf8-decode-error",
            ErrorKind::Escape => "json-escape-sequence-error",
            ErrorKind::Surrogate => "json-invalid-surrogate-error",
            ErrorKind::Depth => "json-object-too-deep",
            ErrorKind::NumberRange => "json-number-out-of-range-error",
        };
        let total = self.input.bytes(self.cx.vm).map_or(0, |b| position.min(b.len()));
        let (mut line, mut chars, mut at) = (1usize, 0usize, 0usize);
        while at < total {
            if at > 0 && let Err(fault) = self.cx.native_poll() {
                return fault;
            }
            let end = (at + TOKEN_POLL_BYTES).min(total);
            if let Some(slice) = self.input.slice(self.cx.vm, at..end) {
                line += slice.iter().filter(|&&c| c == b'\n').count();
                chars += if self.multibyte {
                    slice.iter().filter(|&&c| c & 0xc0 != 0x80).count()
                } else {
                    slice.len()
                };
            }
            at = end;
        }
        let condition = self.cx.intern(name);
        let line = count_value(self.cx, line);
        let position = count_value(self.cx, chars);
        let data = self.cx.cons(position, Value::NIL);
        let data = self.cx.cons(Value::NIL, data);
        Fault::Signal(condition, self.cx.cons(line, data))
    }

    fn string(&mut self, event: Event, escaped: bool) -> Stepped<Value> {
        let span = quoted_span(event);
        let mut bytes = Vec::new();
        bytes
            .try_reserve(span.len())
            .map_err(|_| Fault::Error("Memory exhausted".into()))?;
        if !escaped && span.len() > TOKEN_POLL_BYTES {
            let mut at = span.start;
            while at < span.end {
                if at > span.start { self.cx.native_poll()?; }
                let end = (at + TOKEN_POLL_BYTES).min(span.end);
                let chunk = self.input.slice(self.cx.vm, at..end).ok_or_else(|| syntax(event.end))?;
                bytes.extend_from_slice(chunk);
                at = end;
            }
        } else {
            loop {
                let stop = self.cx.native_stop();
                let outcome = {
                    let inside = self.input.slice(self.cx.vm, span.clone()).ok_or_else(|| syntax(event.end))?;
                    copy_string_until(inside, escaped, span.start, &mut bytes, &mut || stop.due())?
                };
                if outcome == DecodeStop::Ok { break; }
                self.cx.native_poll()?;
            }
        }
        Ok(self.cx.make_string(bytes, true))
    }

    fn key(&mut self, event: Event, escaped: bool) -> Stepped<Value> {
        if self.conf.object == ObjectType::HashTable {
            return self.string(event, escaped);
        }
        let span = quoted_span(event);
        let (hash, hit, raw_len) = {
            let input = self.input.bytes(self.cx.vm).ok_or_else(|| syntax(event.end))?;
            let raw = input.get(span.clone()).ok_or_else(|| syntax(event.end))?;
            let hash = self.keys.seed.hash_one(raw);
            let hit = self
                .keys
                .symbols
                .get(&hash)
                .filter(|(old, _)| input.get(old.clone()) == Some(raw))
                .map(|&(_, symbol)| symbol);
            (hash, hit, raw.len())
        };
        if let Some(symbol) = hit {
            return Ok(symbol);
        }
        self.keys.name.clear();
        self.keys
            .name
            .try_reserve(raw_len.saturating_add(1))
            .map_err(|_| Fault::Error("Memory exhausted".into()))?;
        if self.conf.object == ObjectType::Plist {
            self.keys.name.push(b':');
        }
        loop {
            let stop = self.cx.native_stop();
            let outcome = {
                let raw = self.input.slice(self.cx.vm, span.clone()).ok_or_else(|| syntax(event.end))?;
                copy_string_until(raw, escaped, span.start, &mut self.keys.name, &mut || stop.due())?
            };
            if outcome == DecodeStop::Ok { break; }
            self.cx.native_poll()?;
        }
        let name = std::str::from_utf8(&self.keys.name).map_err(|_| syntax(event.end))?;
        let symbol = self.cx.intern(name);
        self.keys.symbols.insert(hash, (span, symbol));
        Ok(symbol)
    }

    fn number(&mut self, event: Event, kind: NumberKind) -> Stepped<Value> {
        let len = event.end.saturating_sub(event.start);
        if kind == NumberKind::Integer && len > BIGINT_POLL_DIGITS {
            let mut copy = Vec::new();
            copy.try_reserve(len)
                .map_err(|_| Fault::Error("Memory exhausted".into()))?;
            let slice = self
                .input
                .slice(self.cx.vm, event.start..event.end)
                .ok_or_else(|| syntax(event.end))?;
            copy.extend_from_slice(slice);
            let integer = parse_bigint_polled(self.cx, &copy, event.end)?;
            return Ok(self.cx.bigint(integer));
        }
        let bytes = self
            .input
            .slice(self.cx.vm, event.start..event.end)
            .ok_or_else(|| syntax(event.end))?;
        if kind == NumberKind::Integer {
            if let Some(value) = fixnum(bytes) {
                return Ok(value);
            }
            let integer =
                num_bigint::BigInt::parse_bytes(bytes, 10).ok_or_else(|| syntax(event.end))?;
            return Ok(self.cx.bigint(integer));
        }
        let text = std::str::from_utf8(bytes).map_err(|_| syntax(event.end))?;
        let value: f64 = text.parse().map_err(|_| syntax(event.end))?;
        if !value.is_finite() {
            return Err(StepErr::Scan(Error {
                kind: ErrorKind::NumberRange,
                position: event.end,
            }));
        }
        Ok(self.cx.float(value))
    }

    fn array(&mut self, start: usize) -> Value {
        match self.conf.array {
            ArrayType::Array if start == self.values.len() => self.cx.json_empty_vector(),
            ArrayType::Array => self.cx.vector(&self.values[start..]),
            ArrayType::List => self.values[start..]
                .iter()
                .rev()
                .fold(Value::NIL, |tail, &item| self.cx.cons(item, tail)),
        }
    }

    fn object(&mut self, start: usize, position: usize) -> Scanned<Value> {
        let (members, rest) = self.values[start..].as_chunks::<2>();
        if !rest.is_empty() {
            return Err(syntax(position));
        }
        Ok(match self.conf.object {
            ObjectType::HashTable => {
                let table = self
                    .cx
                    .vm
                    .table_from_json(members)
                    .map_err(|_| syntax(position))?;
                self.cx
                    .vm
                    .allocate_object(data::Object::HashTable(Box::new(table)))
            }
            ObjectType::Alist => members
                .iter()
                .rev()
                .fold(Value::NIL, |tail, &[key, value]| {
                    let pair = self.cx.cons(key, value);
                    self.cx.cons(pair, tail)
                }),
            ObjectType::Plist => members
                .iter()
                .rev()
                .fold(Value::NIL, |tail, &[key, value]| {
                    let tail = self.cx.cons(value, tail);
                    self.cx.cons(key, tail)
                }),
        })
    }

    fn add(&mut self, event: Event) -> Stepped<()> {
        let value = match event.kind {
            EventKind::ArrayStart | EventKind::ObjectStart => {
                self.containers.push(self.values.len());
                return Ok(());
            }
            EventKind::ArrayEnd | EventKind::ObjectEnd => {
                let start = self
                    .containers
                    .pop()
                    .filter(|&start| start <= self.values.len())
                    .ok_or_else(|| syntax(event.end))?;
                let result = if event.kind == EventKind::ArrayEnd {
                    self.array(start)
                } else {
                    self.object(start, event.end)?
                };
                self.values.truncate(start);
                result
            }
            EventKind::Key(flags) => self.key(event, flags.escaped)?,
            EventKind::String(flags) => self.string(event, flags.escaped)?,
            EventKind::Number(kind) => self.number(event, kind)?,
            EventKind::True => Value::TRUE,
            EventKind::False => self.conf.false_,
            EventKind::Null => self.conf.null,
        };
        self.values.push(value);
        Ok(())
    }

    fn advance(&mut self) -> Stepped<bool> {
        loop {
            let stop = self.cx.native_stop();
            let scan = {
                let at = self.scanner.position();
                let input = self.input.bytes(self.cx.vm).ok_or_else(|| syntax(at))?;
                // Only a long run, maybe past a `:` or `,`, takes the bounded skip:
                // a short one is `next_until`'s.
                let p = at + usize::from(matches!(input.get(at), Some(b':' | b',')));
                if matches!(input.get(p), Some(b' ' | b'\n' | b'\t' | b'\r'))
                    && input.get(p..p + SPACE_RUN).is_some_and(|run| run.iter().all(u8::is_ascii_whitespace))
                    && self.scanner.skip_space_within(input, SPACE_RUN)
                {
                    return Ok(true);
                }
                self.scanner.next_until(input, &mut || stop.due())?
            };
            match scan {
                ScanStep::Event(event) => {
                    self.add(event)?;
                    return Ok(true);
                }
                ScanStep::Done => return Ok(false),
                ScanStep::Stopped => self.cx.native_poll()?,
            }
        }
    }

    fn finish(&mut self, whole: bool) -> Scanned<(Value, usize)> {
        if whole {
            let input = self
                .input
                .bytes(self.cx.vm)
                .ok_or_else(|| syntax(self.scanner.position()))?;
            self.scanner.finish(input)?;
        }
        let position = self.scanner.position();
        match self.values.as_slice() {
            [value] if self.containers.is_empty() => Ok((*value, position)),
            _ => Err(syntax(position)),
        }
    }

    /// The whitespace after the value, a bounded skip at a time, polled.
    fn skip_suffix(&mut self, steps: &mut super::super::quit_poll::Steps) -> Parsed<()> {
        loop {
            let at = self.scanner.position();
            let Some(input) = self.input.bytes(self.cx.vm) else { return Err(self.fail(syntax(at))) };
            if !self.scanner.skip_suffix_within(input, SPACE_RUN) { return Ok(()); }
            if steps.tick() {
                self.cx.native_poll()?;
            }
        }
    }

    fn parse(&mut self, whole: bool, truncated: bool) -> Parsed<ParseResult> {
        let mut steps = super::super::quit_poll::Steps::default();
        loop {
            if steps.tick() {
                self.cx.native_poll()?;
            }
            match self.advance() {
                Ok(true) => {}
                Ok(false) => {
                    if whole { self.skip_suffix(&mut steps)?; }
                    return match self.finish(whole) {
                        Ok((value, used)) => {
                            if truncated && !is_prefix_settled(self.input.bytes(self.cx.vm).unwrap_or(&[]), used) {
                                Ok(ParseResult::Incomplete)
                            } else {
                                Ok(ParseResult::Done(value, used))
                            }
                        }
                        Err(error) => self.handle_error(error, truncated),
                    };
                }
                Err(StepErr::Scan(error)) => return self.handle_error(error, truncated),
                Err(StepErr::Fault(fault)) => return Err(fault),
            }
        }
    }

    fn handle_error(&mut self, error: Error, truncated: bool) -> Parsed<ParseResult> {
        if truncated {
            let len = self.input.bytes(self.cx.vm).map_or(0, <[u8]>::len);
            if error.kind == ErrorKind::Eof || error.position >= len {
                return Ok(ParseResult::Incomplete);
            }
        }
        Err(self.fail(error))
    }
}

/// True when a prefix parse ending at `used` cannot be changed by bytes past
/// `bytes.len()`: either at least one delimiter byte followed `used`, or the
/// value ended with a self-delimiting `}`, `]` or `"`.
fn is_prefix_settled(bytes: &[u8], used: usize) -> bool {
    used < bytes.len() || matches!(bytes.get(used.saturating_sub(1)), Some(b'}' | b']' | b'"'))
}

/// Pure scanner pre-pass over a partial window: true when `buf` already holds
/// one settled JSON value or a definite error strictly before `buf.len()`.
pub(super) fn scan_prefix_complete(cx: &mut Leaf<'_>, buf: &[u8]) -> Parsed<bool> {
    let mut scanner = Scanner::new(10_000);
    let mut steps = super::super::quit_poll::Steps::default();
    loop {
        if steps.tick() {
            cx.native_poll()?;
        }
        let at = scanner.position();
        let at = at + usize::from(matches!(buf.get(at), Some(b':' | b',')));
        if matches!(buf.get(at), Some(b' ' | b'\n' | b'\t' | b'\r'))
            && buf.get(at..at + SPACE_RUN).is_some_and(|run| run.iter().all(u8::is_ascii_whitespace))
            && scanner.skip_space_within(buf, SPACE_RUN)
        {
            continue;
        }
        let stop = cx.native_stop();
        match scanner.next_until(buf, &mut || stop.due()) {
            Ok(ScanStep::Event(_)) => {}
            Ok(ScanStep::Done) => return Ok(is_prefix_settled(buf, scanner.position())),
            Ok(ScanStep::Stopped) => cx.native_poll()?,
            Err(error) => return Ok(error.kind != ErrorKind::Eof && error.position < buf.len()),
        }
    }
}

fn copy_string_until(
    inside: &[u8],
    escaped: bool,
    start: usize,
    output: &mut Vec<u8>,
    stop: &mut impl FnMut() -> bool,
) -> Scanned<DecodeStop> {
    if escaped {
        romacs_json::strings::decode_string_until(inside, output, stop)
            .map_err(|error| syntax(start.saturating_add(error.position)))
    } else {
        output.extend_from_slice(inside);
        Ok(DecodeStop::Ok)
    }
}

fn pow10_polled(cx: &mut Leaf<'_>, mut exp: usize) -> Parsed<num_bigint::BigInt> {
    let mut result = num_bigint::BigInt::from(1u8);
    let mut base = num_bigint::BigInt::from(10u8);
    while exp > 0 {
        cx.native_poll()?;
        if exp & 1 == 1 {
            result *= &base;
        }
        exp >>= 1;
        if exp > 0 {
            base = &base * &base;
        }
    }
    Ok(result)
}

fn parse_unsigned_bigint_polled(
    cx: &mut Leaf<'_>,
    digits: &[u8],
    err_pos: usize,
) -> Stepped<num_bigint::BigInt> {
    if digits.len() <= 2048 {
        cx.native_poll()?;
        return num_bigint::BigInt::parse_bytes(digits, 10)
            .ok_or_else(|| StepErr::Scan(syntax(err_pos)));
    }
    let mid = digits.len() / 2;
    let hi = parse_unsigned_bigint_polled(cx, &digits[..mid], err_pos)?;
    let lo = parse_unsigned_bigint_polled(cx, &digits[mid..], err_pos)?;
    let scale = pow10_polled(cx, digits.len() - mid)?;
    cx.native_poll()?;
    Ok(hi * scale + lo)
}

fn parse_bigint_polled(
    cx: &mut Leaf<'_>,
    bytes: &[u8],
    err_pos: usize,
) -> Stepped<num_bigint::BigInt> {
    let (neg, digits) = bytes
        .strip_prefix(b"-")
        .map_or((false, bytes), |rest| (true, rest));
    let n = parse_unsigned_bigint_polled(cx, digits, err_pos)?;
    Ok(if neg { -n } else { n })
}

fn fixnum(bytes: &[u8]) -> Option<Value> {
    let (negative, digits) = bytes
        .strip_prefix(b"-")
        .map_or((false, bytes), |digits| (true, digits));
    if digits.is_empty() {
        return None;
    }
    let mut n: i64 = 0;
    for &digit in digits {
        let digit = digit.wrapping_sub(b'0');
        if digit > 9 {
            return None;
        }
        n = n.checked_mul(10)?.checked_add(i64::from(digit))?;
    }
    Value::fixnum(if negative { -n } else { n })
}

pub(super) fn parse(
    cx: &mut Leaf<'_>,
    input: Input<'_>,
    multibyte: bool,
    conf: Config,
    whole: bool,
) -> Parsed<(Value, usize)> {
    match run_parser(cx, input, multibyte, conf, whole, false)? {
        ParseResult::Done(value, used) => Ok((value, used)),
        ParseResult::Incomplete => unreachable!("untruncated parse never returns Incomplete"),
    }
}

pub(super) fn parse_truncated(
    cx: &mut Leaf<'_>,
    input: Input<'_>,
    multibyte: bool,
    conf: Config,
) -> Parsed<ParseResult> {
    run_parser(cx, input, multibyte, conf, false, true)
}

fn run_parser(
    cx: &mut Leaf<'_>,
    input: Input<'_>,
    multibyte: bool,
    conf: Config,
    whole: bool,
    truncated: bool,
) -> Parsed<ParseResult> {
    Parser {
        cx,
        input,
        multibyte,
        conf,
        scanner: Scanner::new(10_000),
        values: Vec::with_capacity(16),
        containers: Vec::new(),
        keys: Keys::default(),
    }
    .parse(whole, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bigint_polled_quits_when_interrupted() {
        let mut vm = crate::Vm::new();
        let signal = std::sync::Arc::new(crate::QuitSignal::new());
        vm.share_quit_signal(signal.clone());
        vm.enter_busy();
        let quit = vm.intern("quit");
        let digits = vec![b'9'; 20_000];
        assert!(signal.interrupt());
        let mut leaf = Leaf { vm: &mut vm };
        let res = leaf.quittable(|cx| {
            parse_bigint_polled(cx, &digits, 0).map_err(|e| match e {
                StepErr::Fault(f) => f,
                StepErr::Scan(err) => Fault::Error(err.to_string()),
            })
        });
        assert!(matches!(res, Err(Fault::Signal(sym, _)) if sym == quit));
    }
}
