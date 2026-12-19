//! syntax.c's scanning primitives over the current buffer: the character
//! view `crate::syntax_scan` reads, the variables a scan obeys, argument
//! checks, and parse states as Lisp lists. The view borrows the VM
//! immutably, so nothing allocates or collects while the engine runs.
use super::{Fault, Leaf, Value, Vm, data};
use crate::coordinates::{ByteOffset, CharOffset};
use crate::syntax_index::{Context, Decline, Suspension, SyntaxIndex};
use crate::syntax_scan::{self as scan, Halt, ParseState, Pos, Scanner};
use std::collections::BTreeMap;

mod memory;
mod state;
pub(crate) mod view;
use view::{Body, View, buffer_text, cons_code, entry_code};
#[cfg(test)]
use view::{PASSED, READS};

/// No `syntax-ppss` answer yet, as on every scan that never stops: one
/// map for all of them.
static UNANSWERED: BTreeMap<i64, i64> = BTreeMap::new();

/// Syntax entries and parse-state look-behind carry the low signed
/// 32-bit syntax word of a Lisp fixnum, including class and comment flags.
fn syntax_word(code: i64) -> i32 {
    crate::repr::low_word(code.cast_unsigned()).cast_signed()
}

/// A scanning primitive: `crate::prims::syntax_scan` keeps it and its
/// arguments in the continuation registers between reruns.
#[derive(Clone, Copy)]
pub(crate) enum Op { ForwardComment, ScanLists, ScanSexps, ParsePartialSexp, BackwardPrefixChars }
impl Op {
    pub(crate) fn code(self) -> i64 { self as i64 }
    pub(crate) fn of(code: Value) -> Self {
        [Op::ForwardComment, Op::ScanLists, Op::ScanSexps, Op::ParsePartialSexp, Op::BackwardPrefixChars]
            [code.saved_index()]
    }
}

/// A paren query of `crate::prims::show_paren`: is the paren after a
/// position unescaped, is that character an unescaped paren, or which
/// paren is near point, also just inside it (INSIDE) or at the code's edge
/// of its line (PERIPHERY).
#[derive(Clone, Copy)]
pub(crate) enum NearParen { Unescaped(Value), Categorize(Value), Locate { inside: bool, periphery: bool } }

/// What a scan asks for next.
pub(crate) enum Outcome {
    Done(Value),
    /// Call `internal--syntax-propertize` with the first position, then
    /// require `syntax-propertize--done` past the second.
    /// Both stops carry the scan's memory for its rerun: a vector of the
    /// start's BEGV, ZV and point, then where the scan stopped
    /// (`MEMORY_STATE`).
    Propertize(i64, i64, Value),
    Ppss(i64, Value),
}

enum Result_ { Comment(Pos, bool), Lists(Option<i64>), Parse(ParseState), Prefix(Pos) }

/// What a stopped scan goes on from.
enum Kept { Parse(Box<scan::Suspended>), Scan(Box<scan::Scan>) }

type ParseArgs = (i64, i64, i64, bool, i32, ParseState);

/// A scan's checked arguments and options, unchanged across quit polls.
struct ScanArgs<'a> {
    op: Op,
    args: &'a [Value],
    parse: Option<ParseArgs>,
    flags: i64,
    options: scan::Options,
}

impl ScanArgs<'_> {
    /// Run while the text is borrowed. The caller releases it before polling.
    fn step(&self, scanner: &mut Scanner<'_, View<'_>>, point: Pos, listing: &mut Listing, kept: Option<Kept>)
        -> std::result::Result<Result_, (Halt, Option<Kept>)> {
        let view = scanner.text;
        let (op, args) = (self.op, self.args);
        let scan_stopped = |stopped: scan::Stopped<Box<scan::Scan>>| (stopped.halt, stopped.suspended.map(Kept::Scan));
        let parse_stopped = |stopped: scan::Stopped| (stopped.halt, stopped.suspended.map(Kept::Parse));
        match (op, kept) {
            (Op::ForwardComment, Some(Kept::Scan(scan))) => scanner.comments(*scan).map(|(at, found)| Result_::Comment(at, found)).map_err(scan_stopped),
            (Op::ForwardComment, _) => {
                let count = args[0].integer_value().expect("checked");
                scanner.forward_comment(point, count).map(|(at, found)| Result_::Comment(at, found)).map_err(scan_stopped)
            }
            (Op::ScanLists | Op::ScanSexps, kept) => ListCall::of(op, args, kept).run(view, scanner, listing)
                .map(Result_::Lists).map_err(scan_stopped),
            (Op::ParsePartialSexp, kept) => {
                let (from, to, target, stopbefore, commentstop, mut state) = self.parse.clone().expect("checked");
                if let Some(Kept::Parse(suspended)) = kept {
                    scanner.resume(*suspended, to, target, stopbefore, commentstop).map(Result_::Parse).map_err(parse_stopped)
                } else {
                    scanner.parse(&mut state, scan::Text::pos(view, from), to, target, stopbefore, commentstop)
                        .map(|()| Result_::Parse(state)).map_err(parse_stopped)
                }
            }
            (Op::BackwardPrefixChars, _) => scanner.backward_prefix_chars(point).map(Result_::Prefix).map_err(|halt| (halt, None)),
        }
    }
}

/// A scan the text's summaries serve (`crate::syntax_index`), and whether
/// the plain scanner checks it.
struct Served {
    context: Context,
    check: bool,
}

/// A forward list scan's use of the summaries over the runs of one call:
/// SERVED once they serve it. Its runs are the scanner's alone where
/// HANDOVER, until the quit probe's countdown first ends (`View::stop_now`)
/// LEFT steps on, which FIRED records: a scan that ends sooner never
/// consults them. A stop for Lisp before then keeps the steps left, so the
/// rerun goes on counting them (`MEMORY_HANDOVER`). Under
/// `romacs-syntax-summaries-check`, MISMATCH says how a run's two scans
/// ended apart.
/// SUSPENSION carries a leaf read across a stop for Lisp: the id of the
/// stop the run resumes from, and the id a new one may take
/// (`MEMORY_SUSPENSION`).
#[derive(Default)]
struct Listing {
    served: Option<Served>,
    handover: bool,
    left: u32,
    fired: bool,
    mismatch: Option<String>,
    suspension: Suspension,
}
impl Listing {
    /// What a stopped scan's memory keeps of it (`MEMORY_HANDOVER`).
    fn memory(&self) -> i64 {
        if self.handover { i64::from(self.left) } else { -1 }
    }
    /// The id a stopped scan's memory keeps of the leaf read it carries
    /// (`MEMORY_SUSPENSION`): -1 for none.
    fn suspension_memory(&self) -> i64 {
        match self.suspension.fresh.filter(|_| self.suspension.stored) {
            Some(id) => i64::try_from(id).unwrap_or(-1),
            None => -1,
        }
    }
}

/// A list scan's run: where it goes on from, if it stopped before, its
/// FROM, COUNT and DEPTH, and its mode.
struct ListCall {
    resume: Option<scan::Scan>,
    args: (i64, i64, i64),
    sexpflag: bool,
}
type ListRun = std::result::Result<Option<i64>, scan::Stopped<Box<scan::Scan>>>;
impl ListCall {
    /// The run of OP with ARGS, going on from KEPT where it stopped.
    fn of(op: Op, args: &[Value], kept: Option<Kept>) -> Self {
        let int = |v: Value| v.integer_value().expect("checked");
        let depth = if let Op::ScanLists = op { int(args[2]) } else { 0 };
        let resume = match kept { Some(Kept::Scan(scan)) => Some(*scan), _ => None };
        Self { resume, args: (int(args[0]), int(args[1]), depth), sexpflag: matches!(op, Op::ScanSexps) }
    }
    /// The run over VIEW: folded over its summaries where LISTING serves
    /// it (`indexed_lists`), else the scanner's alone, which a first run
    /// LISTING arms stops at the quit probe's first countdown to hand over.
    /// A plain scan's start first asks for a pending stop, GNU's `maybe_quit`
    /// before `scan_lists`' setup (an indexed one asks on its own entry, and
    /// counts it): every list scan asks, short ones too, so the probe is
    /// `Vm::entry_stop_due`'s few loads before the full one.
    fn run(&self, view: &View<'_>, scanner: &mut Scanner<'_, View<'_>>, listing: &mut Listing) -> ListRun {
        let Listing { served, handover, left, fired, mismatch, suspension } = listing;
        match served {
            Some(served) => indexed_lists(view, scanner, served, self, (mismatch, suspension)),
            None if self.resume.is_none() && view.entry_stop_due() => Err(Halt::Poll.into()),
            None => {
                if *handover { view.arm_handover(*left); }
                let run = self.plain(scanner);
                (*fired, *left) = view.take_handover();
                run
            }
        }
    }
    /// The run by the scanner alone.
    fn plain(&self, scanner: &mut Scanner<'_, View<'_>>) -> ListRun {
        match self.resume {
            Some(scan) => scanner.lists(scan, self.sexpflag),
            None => scanner.scan_lists(self.args.0, self.args.1, self.args.2, self.sexpflag),
        }
    }
}

/// CALL folded over the summaries of VIEW's text in SERVED's context.
/// Under `romacs-syntax-summaries-check` the scanner runs it too, and
/// where the two end apart MISMATCH says how.
fn indexed_lists(view: &View<'_>, scanner: &mut Scanner<'_, View<'_>>, served: &Served, call: &ListCall,
                 (mismatch, suspension): (&mut Option<String>, &mut Suspension)) -> ListRun {
    let Body::Multibyte(text, _) = &view.body else { unreachable!("served only in a multibyte buffer") };
    let run = text.syntax.borrow_mut().scan_lists_carried(scanner, (text.len_chars(), served.context.clone()), call.resume, call.args,
                                                          call.sexpflag, suspension);
    if served.check {
        let plain = call.plain(scanner);
        let (index, scanner) = (run.as_ref().map_err(|stopped| &stopped.halt), plain.as_ref().map_err(|stopped| &stopped.halt));
        if index != scanner && !matches!(index, Err(Halt::Poll)) && !matches!(scanner, Err(Halt::Poll)) {
            *mismatch = Some(format!("romacs-syntax-summaries-check: list scan {:?}: index {index:?}, scanner {scanner:?}", call.args));
        }
    }
    run
}

fn syntax_count(n: u64) -> Value {
    Value::integer(n.cast_signed()).expect("count")
}

impl Leaf<'_> {
    /// `forward-comment-function', which replaces `forward-comment' when set.
    pub(crate) fn forward_comment_function(&mut self) -> std::result::Result<Value, Fault> {
        let function = self.vm.forward_comment_function().map_err(Fault::Error)?;
        Ok(if function == Value::UNBOUND { Value::NIL } else { function })
    }
    fn fixnum(v: Value) -> std::result::Result<i64, Fault> {
        v.integer_value().ok_or_else(|| Fault::Wrong("fixnump", v))
    }
    fn scan_error(&mut self, message: &str, a: i64, b: i64) -> Fault {
        let condition = self.intern("scan-error");
        let text = self.string(message);
        let b = self.cons(Value::integer(b).expect("buffer position"), Value::NIL);
        let a = self.cons(Value::integer(a).expect("buffer position"), b);
        Fault::Signal(condition, self.cons(text, a))
    }
    /// The buffer's (BEGV, ZV, point) as engine positions.
    fn syntax_bounds(&self, index: usize) -> std::result::Result<(Pos, Pos, Pos), Fault> {
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        // The text's own ends are known without a search for them,
        // which would also displace the one position it remembers.
        let at = |byte: ByteOffset| -> std::result::Result<Pos, Fault> {
            let before = if byte.0 == 0 {
                0
            } else if byte.0 == text.len_bytes() {
                text.len_chars()
            } else {
                text.char_of_byte(byte).map_err(Fault::Error)?.0
            };
            Ok(Pos { char: CharOffset(before).position(), byte: byte.0 })
        };
        let range = text.accessible();
        Ok((at(range.start)?, at(range.end)?, at(text.point())?))
    }
    fn state_at(&self, index: usize) -> &crate::bytes::BufferState {
        match &self.vm.objects[index] {
            data::Object::Buffer(b) => &b.state,
            data::Object::ByteBuffer(b) => &b.state,
            _ => unreachable!("buffer_index validates"),
        }
    }
    fn buffer_state_mut(&mut self, index: usize) -> &mut crate::bytes::BufferState {
        match self.vm.objects.entry_mut(index) {
            data::Object::Buffer(b) => &mut b.state,
            data::Object::ByteBuffer(b) => &mut b.state,
            _ => unreachable!("buffer_index validates"),
        }
    }
    /// The current buffer's `CHARS_MODIFF`.
    pub(crate) fn syntax_chars_modiff(&mut self) -> std::result::Result<i64, Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        Ok(self.state_at(index).modification.chars_modiff.cast_signed())
    }
    pub(crate) fn syntax_set_point(&mut self, charpos: i64) -> std::result::Result<(), Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let offset = CharOffset::from_position(charpos).ok_or_else(|| Fault::Error("invalid buffer position".into()))?;
        let at = text.byte_of_char(offset).map_err(Fault::Error)?;
        self.vm.put_point(index, at)
    }
    /// paren.el's paren near point (`crate::syntax_scan::near_paren`) in the
    /// current buffer, read through the scan's view: t or nil for
    /// `Unescaped`, else (DIR . OUTSIDE) or nil.
    pub(crate) fn near_paren(&mut self, query: NearParen) -> super::super::Out {
        use crate::syntax_scan::near_paren::{self as near, Bounds, Line};
        let line = match query {
            NearParen::Locate { periphery: true, .. } => {
                let edge = |leaf: &mut Self, end| leaf.line_field_position(Value::NIL, end)
                    .map(|v| v.integer_value().expect("line position"));
                Some(Line { bol: edge(self, false)?, eol: edge(self, true)? })
            }
            _ => None,
        };
        let (_, options) = self.syntax_options(None)?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let (begv, zv, point) = self.syntax_bounds(index)?;
        let table = self.vm.buffer_syntax_table(index);
        self.vm.flatten_table(table);
        let view = View::new(self.vm, index, table, options.propertize_done.is_some(), false);
        let bounds = Bounds { begv, zv };
        let paren = match query {
            NearParen::Unescaped(pos) => {
                let unescaped = near::unescaped(&view, bounds, self.fix_position(pos)?);
                return Ok(if unescaped { Value::TRUE } else { Value::NIL });
            }
            NearParen::Categorize(pos) => near::categorize(&view, bounds, self.fix_position(pos)?),
            NearParen::Locate { inside, .. } => near::locate(&view, bounds, point.char, inside, line),
        };
        let Some((dir, outside)) = paren else { return Ok(Value::NIL) };
        Ok(self.cons(Value::expect_fixnum(dir), Value::expect_fixnum(outside)))
    }

    /// `parse_sexp_propertize`'s check after `internal--syntax-propertize` ARG
    /// for CHARPOS: ARG, at most the ZV before the call, bounds it as that ZV.
    pub(crate) fn syntax_propertize_check(&mut self, (arg, charpos): (i64, i64), chars_modiff: i64) -> std::result::Result<(), Fault> {
        if self.syntax_chars_modiff()? != chars_modiff {
            return Err(Fault::Error("internal--syntax-propertize modified the buffer!".into()));
        }
        let done = self.variable_or_nil("syntax-propertize--done")?.integer_value().unwrap_or(-1);
        if done <= charpos && done < arg {
            return Err(Fault::Error("internal--syntax-propertize did not move syntax-propertize--done".into()));
        }
        Ok(())
    }

    /// Run scanning primitive OP on ARGS. ANSWERS is an alist of the
    /// defun start `syntax-ppss` gave the call the last run stopped for.
    /// MEMORY is nil on a scan's first run, else what its last stop returned.
    pub(crate) fn syntax_scan(&mut self, op: Op, args: &[Value], answers: Value, memory: Value) -> std::result::Result<Outcome, Fault> {
        // A rerun takes the inputs GNU's scan read once from the first run:
        // its start, coerced positions, initial parse state and variables.
        let memory = if memory == Value::NIL { None } else { Some(self.vector_values(memory)?) };
        let saved = memory.as_deref();
        let call = self.scan_arguments(op, args, saved)?;
        let mut answered = BTreeMap::new();
        let mut tail = answers;
        while let Some((answer, rest)) = self.pair(tail) {
            let (pos, value) = self.pair(answer).expect("saved syntax-ppss answer");
            answered.insert(pos.integer_value().expect("position"), value.integer_value().expect("position"));
            tail = rest;
        }
        let ppss = if answers == Value::NIL { &UNANSWERED } else { &answered };
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let table = self.vm.buffer_syntax_table(index);
        // The scan reads the table through its flat view, kept between calls.
        self.vm.flatten_table(table);
        if memory.is_none()
            && let Some(value) = self.initial_summary(call.parse.as_ref(), (index, table), call.options)?
        {
            return Ok(Outcome::Done(value));
        }
        let mut listing = self.listing(op, args, (index, table), call.options, saved.map(memory::handover))?;
        listing.suspension = self.vm.scan_ids.suspension(saved.map(memory::suspension), Value::MAX_FIXNUM as u64);
        self.run_syntax_scan(&call, (index, table), ppss, saved, listing)
    }

    fn comment_stop(&self, stop: Value) -> i32 {
        let syntax_table = self.vm.syntax_table_symbol();
        if stop == Value::NIL { 0 } else if stop == syntax_table { -1 } else { 1 }
    }

    fn scan_arguments<'a>(&mut self, op: Op, args: &'a [Value], memory: Option<&[Value]>)
        -> std::result::Result<ScanArgs<'a>, Fault> {
        // Argument checks, in GNU's order.
        let mut parse = None;
        match (op, memory) {
            (Op::ParsePartialSexp, Some(memory)) => {
                let target = if args[2] == Value::NIL { i64::MIN } else { memory::int(args[2]) };
                let commentstop = self.comment_stop(args[5]);
                let (from, to, state) = memory::initial_parse(memory);
                parse = Some((from, to, target, args[3] != Value::NIL, commentstop, state));
            }
            (Op::ForwardComment, _) => { Self::fixnum(args[0])?; }
            (Op::ScanLists, _) => { for &arg in &args[..3] { Self::fixnum(arg)?; } }
            (Op::ScanSexps, _) => { for &arg in &args[..2] { Self::fixnum(arg)?; } }
            (Op::ParsePartialSexp, None) => {
                let target = if args[2] == Value::NIL { i64::MIN } else { Self::fixnum(args[2])? };
                let (to, from) = (self.fix_position(args[1])?, self.fix_position(args[0])?);
                if to < from { return Err(Fault::Error("End position is smaller than start position".into())); }
                let index = self.vm.buffer_index().map_err(Fault::Error)?;
                let (begv, zv, _) = self.syntax_bounds(index)?;
                if !(begv.char <= from && to <= zv.char) {
                    let buffer = self.vm.buffer_cell();
                    let data = self.cons(args[1], Value::NIL);
                    let data = self.cons(args[0], data);
                    let data = self.cons(buffer, data);
                    return Err(Fault::Signal(self.intern("args-out-of-range"), data));
                }
                let state = self.internalize_parse_state(args[4])?;
                let commentstop = self.comment_stop(args[5]);
                parse = Some((from, to, target, args[3] != Value::NIL, commentstop, state));
            }
            (Op::BackwardPrefixChars, _) => {}
        }
        let (flags, options) = self.syntax_options(memory.map(memory::flags))?;
        Ok(ScanArgs { op, args, parse, flags, options })
    }

    fn run_syntax_scan(&mut self, call: &ScanArgs<'_>, (index, table): (usize, Value), ppss: &BTreeMap<i64, i64>,
                       memory: Option<&[Value]>, mut listing: Listing) -> std::result::Result<Outcome, Fault> {
        let options = call.options;
        let properties = options.propertize_done.is_some();
        let bounds = self.syntax_bounds(index)?;
        let (cached, modiff) = {
            let state = self.state_at(index);
            (self.vm.scan_ids.defun_start(state.defun_start), state.modification.modiff)
        };
        // A rerun scans in the first run's bounds, whatever the call did
        // to point or the restriction, and goes on where it stopped.
        let ((begv, zv, point), mut kept) = match memory {
            None => (bounds, None),
            Some(memory) => {
                let view = View::new(self.vm, index, table, properties, false);
                memory::restore(call.op, memory, |c| scan::Text::pos(&view, c))
            }
        };
        // A scan stopped for a quit poll (`Halt::Poll`) has changed nothing:
        // the poll quits, or the scan goes on where it stopped (backward,
        // from its start).
        let mut defun_start = cached;
        let result = loop {
            let result = {
                let view = View::new(self.vm, index, table, properties, true);
                let mut scanner = Scanner { text: &view, begv, zv, options, ppss, defun_start, modiff };
                let result = call.step(&mut scanner, point, &mut listing, kept.take());
                defun_start = scanner.defun_start;
                result
            };
            match result {
                Err((Halt::Poll, stopped)) => kept = stopped,
                result => break result,
            }
            self.vm.native_poll()?;
            self.take_over(&mut listing, call.op, call.args, (index, table), options)?;
        };
        self.settle_listing(&mut listing)?;
        let written = defun_start.filter(|&cache| Some(cache) != cached);
        let save = |leaf: &mut Self, kept| {
            leaf.vector(&memory::save(call, (begv, zv, point), &listing, kept))
        };
        let result = match result {
            Ok(result) => result,
            Err((Halt::ScanError(message, a, b), _)) => return Err(self.scan_error(message, a, b)),
            Err((Halt::Propertize(arg, charpos), kept)) => return Ok(Outcome::Propertize(arg, charpos, save(self, kept))),
            Err((Halt::Ppss(pos), kept)) => return Ok(Outcome::Ppss(pos, save(self, kept))),
            Err((Halt::Poll, _)) => unreachable!("polled above"),
        };
        if let Some(cache) = written {
            let stamped = self.vm.scan_ids.stamp_defun(cache);
            self.buffer_state_mut(index).defun_start = Some(stamped);
        }
        self.finish_syntax_scan(index, result)
    }

    /// What a list scan's run settles once it ends or stops: a leaf read
    /// it stored for the rerun takes its id from the VM's counter, even
    /// where the run then fails, so no later stop is given that id; and a
    /// check's mismatch is the error.
    fn settle_listing(&mut self, listing: &mut Listing) -> std::result::Result<(), Fault> {
        self.vm.scan_ids.settle(listing.suspension);
        match listing.mismatch.take() {
            Some(mismatch) => Err(Fault::Error(mismatch)),
            None => Ok(()),
        }
    }

    fn finish_syntax_scan(&mut self, index: usize, result: Result_) -> std::result::Result<Outcome, Fault> {
        let set_point = |leaf: &mut Self, at: Pos| leaf.vm.put_point(index, ByteOffset(at.byte));
        Ok(Outcome::Done(match result {
            Result_::Comment(at, found) => {
                set_point(self, at)?;
                if found { Value::TRUE } else { Value::NIL }
            }
            Result_::Lists(at) => at.map_or(Value::NIL, |at| Value::integer(at).expect("buffer position")),
            Result_::Parse(state) => {
                self.syntax_set_point(state.location)?;
                self.externalize_parse_state(&state)
            }
            Result_::Prefix(at) => {
                set_point(self, at)?;
                Value::NIL
            }
        }))
    }

    /// Whether the summaries of the current buffer's text serve a scan
    /// from FROM to TO, PLAIN for STOPBEFORE or COMMENTSTOP: a long
    /// enough span of a multibyte text whose `syntax-table` properties, if
    /// honoured, are propertized past TO, so that no scan of it would stop
    /// for Lisp. Counts the reason when they do not; when they do, gives
    /// the summaries the property changes since they last served.
    fn served(&mut self, index: usize, table: Value, (from, to): (i64, i64), plain: bool, options: scan::Options)
        -> std::result::Result<Option<Served>, Fault> {
        if !matches!(self.vm.objects[index], data::Object::Buffer(_)) { return Ok(None); }
        let decline = if !SyntaxIndex::pays(to - from) {
            Some(Decline::Short)
        } else if plain {
            Some(Decline::Arguments)
        } else if self.vm.summary_variables().map_err(Fault::Error)?[0] {
            Some(Decline::Inhibited)
        } else if options.propertize_done.is_some_and(|done| done <= to) {
            // update_forward stops for Lisp at `syntax-propertize--done' and
            // past it, short of ZV, and forw_comment updates at TO itself.
            Some(Decline::Properties)
        } else {
            None
        };
        if let Some(decline) = decline {
            buffer_text(&self.vm.objects[index]).syntax.borrow_mut().stats.declined[decline as usize] += 1;
            return Ok(None);
        }
        let [_, check] = self.vm.summary_variables().map_err(Fault::Error)?;
        self.served_context((index, table), options, check)
    }

    /// The context the summaries of the buffer at INDEX serve a scan in,
    /// under TABLE and OPTIONS, the property changes since they last
    /// served taken.
    fn served_context(&mut self, (index, table): (usize, Value), options: scan::Options, check: bool)
        -> std::result::Result<Option<Served>, Fault> {
        // Summaries hold no Values: only taking property changes needs the
        // entry, and so the barrier.
        if buffer_text(&self.vm.objects[index]).has_syntax_changes() {
            let data::Object::Buffer(buffer) = self.vm.objects.entry_mut(index) else { unreachable!("a multibyte buffer") };
            buffer.sync_syntax_properties();
        }
        let properties = options.propertize_done.is_some();
        // A `syntax-table' property may name a table or a mutable cons cell.
        let prop_writes = if properties {
            let text = buffer_text(&self.vm.objects[index]);
            let generation = text.syntax_unset_cache().1;
            if text.syntax.borrow().watched_prop_gen != generation {
                let stop = self.native_stop();
                if view::watch_syntax_properties(text, &self.vm.store_pool, &mut self.vm.conses, &stop).is_err() {
                    self.native_poll()?;
                    return Ok(None);
                }
                text.syntax.borrow_mut().watched_prop_gen = generation;
            }
            (self.vm.char_table_writes(), self.vm.conses.watch.stores(crate::list_index::Kind::Syntax as usize))
        } else {
            (0, 0)
        };
        let context = Context {
            table: self.vm.char_table_serial(table),
            writes: self.vm.char_table_versions(table),
            descriptor_writes: self.vm.conses.watch.stores(crate::list_index::Kind::SyntaxTable as usize),
            prop_writes,
            escaped_ends: options.comment_end_can_be_escaped,
            properties,
        };
        Ok(Some(Served { context, check }))
    }

    /// How a scan, OP's with ARGS, uses the summaries of the buffer at
    /// INDEX: a forward list scan once it hands over, its first run
    /// `POLL_STEPS` steps on, a rerun after a stop for Lisp the steps its
    /// memory kept, SAVED, on (-1: at once, `lists_served`). A first run
    /// whose count no text before ZV can use up, over a span that pays,
    /// reads to ZV or to an error: it is served at once.
    fn listing(&mut self, op: Op, args: &[Value], (index, table): (usize, Value), options: scan::Options, saved: Option<i64>)
        -> std::result::Result<Listing, Fault> {
        let count = match op {
            Op::ScanLists | Op::ScanSexps => args[1].integer_value().filter(|&count| count != 0),
            _ => None,
        };
        let Some(count) = count.filter(|_| matches!(self.vm.objects[index], data::Object::Buffer(_))) else {
            return Ok(Listing::default());
        };
        let left = match saved {
            None if SyntaxIndex::pays(count.saturating_abs()) && self.unbound_count(args, index)? => None,
            None => Some(super::quit_poll::POLL_STEPS),
            Some(left) => u32::try_from(left).ok(),
        };
        Ok(match left {
            Some(left) => Listing { handover: true, left, ..Listing::default() },
            None => Listing { served: self.lists_served(op, args, index, table, options)?, ..Listing::default() },
        })
    }

    /// Whether a forward list scan with ARGS in the buffer at INDEX has a
    /// count larger than the characters from its start to ZV, which pay.
    fn unbound_count(&mut self, args: &[Value], index: usize) -> std::result::Result<bool, Fault> {
        let (Some(from), Some(count)) = (args[0].integer_value(), args[1].integer_value()) else { return Ok(false) };
        let (begv, zv, _) = self.syntax_bounds(index)?;
        let span = if count > 0 { zv.char - from.clamp(begv.char, zv.char) } else { from.clamp(begv.char, zv.char) - begv.char };
        Ok(count.unsigned_abs() > u64::try_from(span).unwrap_or(0) && SyntaxIndex::pays(span))
    }

    /// After a run's poll: a first run that handed over is served from
    /// now on, where the summaries serve it.
    fn take_over(&mut self, listing: &mut Listing, op: Op, args: &[Value], (index, table): (usize, Value), options: scan::Options)
        -> std::result::Result<(), Fault> {
        if std::mem::take(&mut listing.fired) {
            listing.handover = false;
            listing.served = self.lists_served(op, args, index, table, options)?;
        }
        Ok(())
    }

    /// Whether the summaries of the buffer at INDEX serve a forward list
    /// scan, OP's with ARGS: one in a multibyte buffer, not inhibited.
    /// Every run of the scan asks, a rerun after a stop for Lisp included,
    /// so that each takes the property changes Lisp made.
    fn lists_served(&mut self, op: Op, args: &[Value], index: usize, table: Value, options: scan::Options)
        -> std::result::Result<Option<Served>, Fault> {
        let directed = matches!(op, Op::ScanLists | Op::ScanSexps) && args[1].integer_value().is_some_and(|count| count != 0);
        if !directed || !matches!(self.vm.objects[index], data::Object::Buffer(_)) { return Ok(None); }
        let [inhibited, check] = self.vm.summary_variables().map_err(Fault::Error)?;
        if inhibited {
            buffer_text(&self.vm.objects[index]).syntax.borrow_mut().stats.list_declined[Decline::Inhibited as usize] += 1;
            return Ok(None);
        }
        self.served_context((index, table), options, check)
    }

    /// The variables a scan obeys, from SAVED (a rerun's flags) or read
    /// now, as flags and as the engine's options.
    fn syntax_options(&mut self, saved: Option<i64>) -> std::result::Result<(i64, scan::Options), Fault> {
        // `crate::regexp::SCAN_VARIABLES': six flags, then `syntax-propertize--done'.
        let [flag_values @ .., done] = self.vm.scan_variables().map_err(Fault::Error)?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let zv = self.syntax_bounds(index)?.1.char;
        let set = |value: Value| value != Value::NIL && value != Value::UNBOUND;
        let flags = saved.unwrap_or_else(|| {
            flag_values.iter().enumerate().fold(0, |flags, (bit, &value)| if set(value) { flags | 1 << bit } else { flags })
        });
        let flag = |bit: usize| flags & (1 << bit) != 0;
        let options = scan::Options {
            ignore_comments: flag(1),
            comment_end_can_be_escaped: flag(2),
            multibyte_syntax_as_symbol: flag(3),
            comment_start: scan::CommentOrigin::from_flags(flag(4), flag(5)),
            propertize_zv: Some(zv),
            propertize_done: flag(0).then(|| match done.integer_value().unwrap_or(-1) { done if done < zv => done, _ => i64::MAX }),
        };
        Ok((flags, options))
    }

    /// The summaries' parse of SPAN (character positions) of the buffer at
    /// INDEX under TABLE, from STATE into STATE: false, STATE as it was,
    /// where they do not serve it (`SyntaxIndex::parse_checked`). A poll
    /// runs with the summaries borrowed by nothing, then the parse again.
    fn summarized(&mut self, index: usize, table: Value, served: &Served, options: scan::Options,
                  span: (i64, i64, i64), state: &mut ParseState) -> std::result::Result<bool, Fault> {
        let (begv, zv, _) = self.syntax_bounds(index)?;
        let ppss = BTreeMap::new();
        loop {
            {
                let view = View::new(self.vm, index, table, options.propertize_done.is_some(), true);
                let Body::Multibyte(text, _) = &view.body else { return Ok(false) };
                let mut scanner = Scanner { text: &view, begv, zv, options, ppss: &ppss, defun_start: None, modiff: 0 };
                let parsed = text.syntax.borrow_mut().parse_checked(&mut scanner, text.len_chars(), served.context.clone(), span, state, served.check);
                match parsed {
                    Err(Halt::Poll) => {}
                    Err(_) => return Err(Fault::Error("syntax summaries: a served parse stopped for Lisp".into())),
                    Ok(checked) => return checked.map_err(Fault::Error),
                }
            }
            self.vm.native_poll()?;
        }
    }

    fn initial_summary(&mut self, parse: Option<&ParseArgs>,
                       (index, table): (usize, Value), options: scan::Options) -> std::result::Result<Option<Value>, Fault> {
        if let Some((from, to, target, stopbefore, commentstop, state)) = parse {
            let plain = *stopbefore || *commentstop != 0;
            if let Some(served) = self.served(index, table, (*from, *to), plain, options)? {
                let mut state = state.clone();
                if self.summarized(index, table, &served, options, (*from, *to, *target), &mut state)? {
                    self.syntax_set_point(state.location)?;
                    return Ok(Some(self.externalize_parse_state(&state)));
                }
            }
        }
        Ok(None)
    }

    fn syntax_declines(&mut self, reasons: &[Decline], counts: &[u64]) -> Value {
        let mut declined = Value::NIL;
        for &decline in reasons.iter().rev() {
            let name = self.intern(decline.name());
            let pair = self.cons(name, syntax_count(counts[decline as usize]));
            declined = self.cons(pair, declined);
        }
        declined
    }

    /// An alist of NAMES and their counts.
    fn syntax_alist(&mut self, counts: &[(&str, u64)]) -> Value {
        let mut alist = Value::NIL;
        for &(name, count) in counts.iter().rev() {
            let name = self.intern(name);
            let pair = self.cons(name, syntax_count(count));
            alist = self.cons(pair, alist);
        }
        alist
    }

    /// `romacs-syntax-summaries-stats` of the current buffer.
    pub(crate) fn syntax_summaries_stats(&mut self) -> super::super::Out {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let data::Object::Buffer(_) = &self.vm.objects[index] else { return Ok(Value::NIL) };
        let (stats, leaves, bytes, unsafe_cuts) = {
            let summaries = buffer_text(&self.vm.objects[index]).syntax.borrow();
            (summaries.stats, summaries.leaves(), summaries.storage_bytes(), summaries.unsafe_cuts())
        };
        let int = syntax_count;
        let declined = self.syntax_declines(&Decline::PARSE, &stats.declined);
        let list_declined = self.syntax_declines(&Decline::LISTS, &stats.list_declined);
        let folds = self.syntax_alist(&[("excursion", stats.folds[0]), ("exact", stats.folds[1])]);
        let [parse, exact, excursion] = stats.evictions;
        let evictions = self.syntax_alist(&[("parse", parse), ("exact", exact), ("excursion", excursion)]);
        let unsafe_cuts = unsafe_cuts.iter().rev().fold(Value::NIL, |tail, cuts| {
            let cuts = cuts.map_or(Value::NIL, syntax_count);
            self.cons(cuts, tail)
        });
        let items = [
            ("served", int(stats.served)), ("declined", declined), ("leaves", int(leaves as u64)),
            ("list-served", int(stats.list_served)), ("list-declined", list_declined),
            ("folds", folds), ("skipped", int(stats.skipped)), ("reused", int(stats.skipped)),
            ("evictions", evictions),
            ("leaf-scans", int(stats.leaf_scans)), ("plain-leaves", int(stats.plain_leaves)),
            ("composed", int(stats.composed)), ("joins", int(stats.joins)), ("context-switches", int(stats.switches)),
            ("context-evictions", int(stats.context_evictions)), ("context-invalidations", int(stats.context_invalidations)),
            ("unsafe-cuts", unsafe_cuts),
            ("log-overflows", int(stats.log_overflows)),
            ("bytes", int(bytes as u64)), ("char-table-writes", int(self.vm.char_table_writes())),
        ];
        let mut plist = Value::NIL;
        for (key, value) in items.into_iter().rev() {
            let key = self.intern(&format!(":{key}"));
            plist = self.cons(value, plist);
            plist = self.cons(key, plist);
        }
        Ok(plist)
    }

    /// The current buffer's syntax table, its flat view made current
    /// (`crate::char_table::flat`) for the readers this call makes of it.
    fn syntax_table_to_read(&mut self) -> std::result::Result<Value, Fault> {
        let table = self.vm.current_syntax_table()?;
        self.vm.flatten_table(table);
        Ok(table)
    }
    /// `Fchar_syntax`.
    pub fn char_syntax(&mut self, character: Value) -> super::super::Out {
        let table = self.syntax_table_to_read()?;
        self.char_syntax_with(table, character)
    }
    /// `Fchar_syntax` under `with-syntax-table` TABLE.
    pub fn char_syntax_with(&mut self, table: Value, character: Value) -> super::super::Out {
        let mut c = Self::syntax_character(character)?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        if matches!(self.vm.objects[index], data::Object::ByteBuffer(_)) && (128..256).contains(&c) {
            c += crate::lstring::BYTE8_OFFSET;
        }
        let code = entry_code(self.vm, &self.vm.char_table_reader(table), c).to_le_bytes()[0];
        let spec = scan::SYNTAX_CODE_SPEC.get(usize::from(code)).copied().unwrap_or(b' ');
        Ok(Value::expect_fixnum(spec))
    }
    /// `Fmatching_paren`.
    pub fn matching_paren(&mut self, character: Value) -> super::super::Out {
        let c = Self::syntax_character(character)?;
        let table = self.syntax_table_to_read()?;
        let entry = self.vm.char_table_reader(table).get(c).map_err(Fault::Error)?;
        Ok(match cons_code(self.vm, entry) & 0xff {
            scan::SOPEN | scan::SCLOSE => self.pair(entry).map_or(Value::NIL, |(_, matching)| matching),
            _ => Value::NIL,
        })
    }
    fn syntax_character(v: Value) -> std::result::Result<u32, Fault> {
        v.integer_value().and_then(|value| u32::try_from(value).ok())
            .filter(|&code| code <= crate::lstring::MAX_CHAR).ok_or_else(|| Fault::Wrong("characterp", v))
    }
}

impl crate::table::Table<data::Object> {
    /// Drop every buffer's leaf read kept for a list scan's rerun
    /// (`syntax_index::forward`): one belongs to a live stop for Lisp, and
    /// an image holds none. How many there were.
    pub(crate) fn forget_kept_reads(&self) -> usize {
        self.iter().filter(|object| match object {
            data::Object::Buffer(buffer) => {
                let text: &crate::text::Text = buffer;
                text.syntax.borrow_mut().forget_kept_read()
            }
            _ => false,
        }).count()
    }
}

#[cfg(test)]
mod record_tests;

#[cfg(test)]
mod tests;
