//! Lisp regexp and literal search commands. Buffer searches stay in byte
//! coordinates until they need to report positions or publish match data.
use super::{Fault, PatternId, SearchBuffer, SearchResult, Translation, chunked, place_registers, register, syntax};
use crate::{Primitive, Value, Vm, coordinates::{ByteOffset, text_count}};
use romacs_regex::{self as regex, MatchRegisters};

#[derive(Clone, Copy)]
enum Subject {
    String(Value),
    Buffer(usize),
    Literal(usize),
}

struct Prepared {
    id: PatternId,
    source: Option<syntax::SyntaxSource>,
}

struct BufferSearch {
    buffer: SearchBuffer,
    looking: bool,
    count: i64,
    limit: usize,
}

struct Outcome {
    point: usize,
    position: Option<usize>,
    failed: bool,
}

impl Vm {
    /// A cached pattern independent of syntax and category tables needs
    /// no syntax prepared for either a string or a buffer.
    fn prepare_search(&mut self, pattern: Value, subject: Subject, posix: bool, multibyte: bool) -> SearchResult<Prepared> {
        let folded = self.regexp_case_fold()?;
        let key = if folded { Translation::Standard } else { Translation::None };
        let literal = matches!(subject, Subject::Literal(_));
        if !literal && let Some(id) = self.regexp_plain_hit(pattern, posix, key, multibyte) {
            return Ok(Prepared { id, source: None });
        }
        let source = match subject {
            Subject::String(string) => self.regexp_syntax(Some(string))?,
            Subject::Buffer(index) | Subject::Literal(index) => self.regexp_syntax_of(index, None)?,
        };
        let id = if literal {
            self.regexp_compiled_literal(pattern, multibyte, posix, folded, &source)?
        } else {
            self.regexp_compiled_string(pattern, multibyte, posix, folded, &source)?
        };
        Ok(Prepared { id, source: Some(source) })
    }

    /// `string-match` counts from the end for a negative start.
    pub(super) fn regexp_string_match(&mut self, &[pattern, string, start, inhibit]: &[Value; 4], posix: bool) -> SearchResult<Value> {
        if !self.regexp_stringp(pattern) {
            return Err(Fault::Wrong("stringp", pattern));
        }
        let view = self.str_view(string).ok_or_else(|| Fault::Wrong("stringp", string))?;
        let chars = view.chars;
        let from = if start == Value::NIL { 0 } else { Self::regexp_int(start)? };
        let from = if from < 0 { text_count(chars) + from } else { from };
        let Some(from) = usize::try_from(from).ok().filter(|&from| from <= chars) else {
            return Err(Fault::Signal("args-out-of-range", vec![string, start]));
        };
        let prepared = self.prepare_search(pattern, Subject::String(string), posix, view.is_multibyte())?;
        let save = inhibit == Value::NIL && !self.regexp_preserve();
        let armed = self.arm_regexp_quit();
        let found = prepared.find_in_string(self, string, from, chars, save)?;
        self.regexp_quit(armed)?;
        if regex::take_matcher_overflow() {
            return Err(Fault::Text("error", regex::MATCHER_OVERFLOW_MESSAGE.into()));
        }
        let Some((at, registers)) = found else { return Ok(Value::NIL) };
        if save { self.regexp_save(&registers, false); }
        Ok(Value::integer(at)?)
    }

    /// For `looking-at`, BOUND means INHIBIT-MODIFY. The other primitives
    /// move point after the search according to NOERROR.
    pub(super) fn regexp_buffer_search(&mut self, p: Primitive, posix: bool, &[pattern, bound, noerror, repeat]: &[Value; 4]) -> SearchResult<Value> {
        use Primitive::{SearchBackward, SearchForward};
        let search = BufferSearch::new(self, p, pattern, bound, repeat)?;
        let SearchBuffer { index, point, multibyte, .. } = search.buffer;
        if search.count == 0 {
            return Ok(Value::integer(self.regexp_buffer_char(index, point)?)?);
        }
        let subject = if matches!(p, SearchForward | SearchBackward) { Subject::Literal(index) } else { Subject::Buffer(index) };
        let prepared = self.prepare_search(pattern, subject, posix, multibyte)?;
        if search.looking && self.looking_at_fastmap_rejects(index, prepared.id, point, search.buffer.accessible.end)? {
            return Ok(Value::NIL);
        }
        let save = (!search.looking || bound == Value::NIL) && !self.regexp_preserve();
        let Outcome { mut point, position, failed } = search.run(self, &prepared, save)?;
        if search.looking {
            return Ok(if failed { Value::NIL } else { Value::TRUE });
        }
        if failed {
            if noerror == Value::NIL { return Err(Fault::Signal("search-failed", vec![pattern])); }
            if noerror == Value::TRUE { return Ok(Value::NIL); }
            point = search.limit;
        }
        // A legacy primitive entered with no park holds its claim.
        self.put_point(index, ByteOffset(point)).map_err(|_| Fault::Internal("point".into()))?;
        Ok(position.map_or(Ok(Value::NIL), Value::integer)?)
    }
}

impl Prepared {
    /// Nothing can move or change the borrowed string during the match.
    fn find_in_string(&self, vm: &Vm, string: Value, from: usize, chars: usize, save: bool)
        -> SearchResult<Option<(usize, MatchRegisters)>> {
        let input = vm.regexp_subject(string)?;
        // Use the string's cursor so increasing starts never reread a prefix.
        if !input.bytewise && from < chars {
            let rest = vm.str_view_from(string, from).map_or(0, |view| view.bytes.len());
            input.remember(input.bytes.len() - rest, from);
        }
        let compiled = vm.regexp_cached(self.id)?;
        let byte = input.byte(from);
        // GNU at_dot compares text pointers. A standalone string can never
        // contain the buffer's point.
        let range = (input.bytes.len() - byte).cast_signed();
        let found = if let Some(source) = self.source {
            regex::re_search(compiled, &input.bytes, byte, range, &syntax::VmSyntax::new(vm, source), usize::MAX)
        } else {
            regex::re_search(compiled, &input.bytes, byte, range, &regex::DefaultSyntaxLookup, usize::MAX)
        };
        let Some((at, mut registers)) = found else { return Ok(None) };
        if save && !input.bytewise {
            place_registers(&mut registers, |byte| Ok(input.character(byte)))?;
        }
        Ok(Some((input.character(at), registers)))
    }
}

impl BufferSearch {
    fn new(vm: &mut Vm, p: Primitive, pattern: Value, bound: Value, repeat: Value) -> SearchResult<Self> {
        use Primitive::{LookingAt, ReSearchBackward, SearchBackward};
        let looking = p == LookingAt;
        let count = if !looking && repeat != Value::NIL { Vm::regexp_int(repeat)? } else { 1 };
        let count = if matches!(p, ReSearchBackward | SearchBackward) { -count } else { count };
        if !vm.regexp_stringp(pattern) { return Err(Fault::Wrong("stringp", pattern)); }
        let buffer = vm.regexp_search_buffer()?;
        let limit = if looking || bound == Value::NIL {
            if looking || count > 0 { buffer.accessible.end } else { buffer.accessible.start }
        } else {
            vm.regexp_bound(&buffer, bound, count > 0)?
        };
        Ok(Self { buffer, looking, count, limit })
    }

    /// Complete the quit check before publishing any registers. A failed
    /// repetition can still publish the last successful match, even on overflow.
    fn run(&self, vm: &mut Vm, prepared: &Prepared, save: bool) -> SearchResult<Outcome> {
        let SearchBuffer { index, point: origin, multibyte, .. } = self.buffer;
        let (low, high) = (self.buffer.accessible.start, self.buffer.accessible.end);
        let armed = vm.arm_regexp_quit();
        let mut point = origin;
        let (mut matched, failed, overflow) = {
            let compiled = vm.regexp_cached(prepared.id)?;
            let store = vm.buffer_store_text(index);
            let lookup = prepared.source.map(|source| syntax::VmSyntax::new(vm, source));
            let syntax: &dyn regex::SyntaxLookup = match &lookup { Some(s) => s, None => &regex::DefaultSyntaxLookup };
            let rebase = |base| { if let Some(s) = &lookup { s.set_base(base); } };
            let mut search = chunked::ChunkSearch::new(store, low, high, origin);
            let query = chunked::Query { pat: compiled, syntax, rebase: &rebase };
            let (matched, failed) = search.run_repeat(query, self.looking, self.count, self.limit, &mut point);
            (matched, failed, search.overflow)
        };
        if save && let Some(registers) = &mut matched {
            vm.place_buffer_registers(index, multibyte, registers)?;
        }
        let position = if failed || self.looking {
            None
        } else if save && let Some(registers) = &matched {
            register(if self.count > 0 { registers.end[0] } else { registers.start[0] })
        } else {
            Some(vm.regexp_buffer_char(index, point)?)
        };
        vm.regexp_quit(armed)?;
        if save && let Some(registers) = &matched {
            vm.regexp_save(registers, true);
        }
        if overflow {
            return Err(Fault::Text("error", regex::MATCHER_OVERFLOW_MESSAGE.into()));
        }
        Ok(Outcome { point, position, failed })
    }
}
