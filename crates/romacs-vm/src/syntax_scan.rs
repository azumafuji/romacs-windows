//! GNU syntax.c's scanning engine: `forw_comment`, `back_comment`,
//! `Fforward_comment`, `scan_lists` and `scan_sexps_forward`, transcribed
//! over a character view of the accessible buffer and a per-position
//! syntax lookup. Nothing here touches the VM, so a scan cannot collect.
//!
//! GNU calls Lisp from the middle of a scan in two places: just-in-time
//! `internal--syntax-propertize` when `parse-sexp-lookup-properties` is set
//! (`parse_sexp_propertize`), and `syntax-ppss` from `find_defun_start` when
//! `comment-use-syntax-ppss` is set. Here such a point stops the scan with a
//! [`Halt`] naming the call and the state the scan stopped in; the primitive
//! performs the call and the scan goes on from that state, so the calls
//! happen in GNU's order and with GNU's arguments, and no position is read
//! twice: what was read before a call keeps the syntax it had then.
//!
//! The syntax of a position is always looked up at that exact position,
//! which is what `gl_state`'s interval bookkeeping arranges in GNU.
use self::forward::{comment_pair, string_part, symbol_part, token, Part, Token};
use std::collections::BTreeMap;

pub(crate) const SWHITESPACE: i32 = 0;
pub(crate) const SPUNCT: i32 = 1;
pub(crate) const SWORD: i32 = 2;
pub(crate) const SSYMBOL: i32 = 3;
pub(crate) const SOPEN: i32 = 4;
pub(crate) const SCLOSE: i32 = 5;
pub(crate) const SQUOTE: i32 = 6;
pub(crate) const SSTRING: i32 = 7;
pub(crate) const SMATH: i32 = 8;
pub(crate) const SESCAPE: i32 = 9;
pub(crate) const SCHARQUOTE: i32 = 10;
pub(crate) const SCOMMENT: i32 = 11;
pub(crate) const SENDCOMMENT: i32 = 12;
pub(crate) const SCOMMENT_FENCE: i32 = 14;
pub(crate) const SSTRING_FENCE: i32 = 15;
/// `Smax`: no syntax, or a syntax whose two-character power is used up.
pub(crate) const SMAX: i32 = 16;
/// Comment style and string terminator of fence-delimited constructs.
pub(crate) const ST_COMMENT_STYLE: i32 = 256 + 1;
pub(crate) const ST_STRING_STYLE: i32 = 256 + 2;

/// syntax.c `syntax_code_spec`: the designator character of each class.
pub(crate) const SYNTAX_CODE_SPEC: [u8; 16] = *b" .w_()'\"$\\/<>@!|";

#[inline]
pub(crate) fn comstart_first(s: i32) -> bool { (s >> 16) & 1 != 0 }
#[inline]
pub(crate) fn comstart_second(s: i32) -> bool { (s >> 17) & 1 != 0 }
#[inline]
fn comend_first(s: i32) -> bool { (s >> 18) & 1 != 0 }
#[inline]
fn comend_second(s: i32) -> bool { (s >> 19) & 1 != 0 }
#[inline]
pub(crate) fn comstartend_first(s: i32) -> bool { s & 0x50000 != 0 }
#[inline]
pub(crate) fn prefix(s: i32) -> bool { (s >> 20) & 1 != 0 }
#[inline]
fn nested(s: i32) -> bool { (s >> 22) & 1 != 0 }
/// `SYNTAX_FLAGS_COMMENT_STYLE`: FLAGS of the main delimiter character.
fn comment_style(flags: i32, other: i32) -> i32 {
    ((flags >> 21) & 1) | ((flags >> 22) & 2) | ((other >> 22) & 2)
}

/// `syntax_multibyte`: the class of C, whose syntax is SYNTAX.
#[inline]
fn class_of(c: u32, syntax: i32, multibyte_symbol: bool) -> i32 {
    if c < 128 || !multibyte_symbol { syntax & 0xff } else { SSYMBOL }
}

/// Whether `forw_comment` only steps over a character of syntax S: no
/// comment delimiter, no first half of a two-character one, no escape.
/// After such a character the next is read with nothing pending.
pub(crate) fn comment_plain(s: i32) -> bool {
    !matches!(s & 0xff, SCOMMENT | SENDCOMMENT | SCOMMENT_FENCE | SESCAPE | SCHARQUOTE) && !comstartend_first(s)
}

/// A character position (1-based, like GNU's charpos) and its byte offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct Pos {
    pub char: i64,
    pub byte: usize,
}

/// The accessible text of a buffer.
pub(crate) trait Text {
    /// `FETCH_CHAR_AS_MULTIBYTE`; 0 outside the text.
    fn char_at(&self, at: Pos) -> u32;
    /// `inc_both` and `dec_both`.
    fn inc(&self, at: Pos) -> Pos;
    fn dec(&self, at: Pos) -> Pos;
    /// `CHAR_TO_BYTE`, clipped to the buffer.
    fn pos(&self, charpos: i64) -> Pos;
    /// `SYNTAX_WITH_FLAGS` of the character at AT, honoring its
    /// `syntax-table` property when `parse-sexp-lookup-properties` is set.
    fn syntax(&self, at: Pos) -> i32;
    /// The character at AT and its syntax, as `char_at` and `syntax` give
    /// them: a text that decodes a character once overrides it.
    fn read(&self, at: Pos) -> (u32, i32) {
        (self.char_at(at), self.syntax(at))
    }
    /// `SYNTAX_WITH_FLAGS` of character C in the buffer's own syntax table.
    fn table_syntax(&self, c: u32) -> i32;
    /// Pass the ASCII characters from AT, before character position LIMIT,
    /// whose syntax the table alone gives and that PLAIN accepts, given
    /// each as (byte, syntax).  A text may pass fewer than there are, or
    /// none (as here): the scanner reads the rest one at a time.
    fn pass(&self, at: Pos, _limit: i64, _plain: impl Fn(u8, i32) -> bool) -> Passed {
        Passed { to: at, last: None, before: None }
    }
    /// Whether the scan should stop for a quit poll (`Halt::Poll`): asked
    /// once a step; a text whose scans no quit reaches never says so.
    fn stop_due(&self) -> bool {
        false
    }
    /// Whether the scan should stop for a quit poll now, uncounted: for a
    /// loop that counts its own steps (`Scanner::poll_counted`).
    fn stop_uncounted(&self) -> bool {
        false
    }
}

/// What `Text::pass` passed: where it ended, and the syntax of the last
/// character it passed and of the one before that, if any.
pub(crate) struct Passed {
    pub to: Pos,
    pub last: Option<i32>,
    pub before: Option<i32>,
}

/// How to find a safe place to start decoding a comment backwards.
/// `comment-use-syntax-ppss` takes precedence over the column-zero rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum CommentOrigin {
    #[default]
    Beginning,
    Defun,
    Ppss,
}

impl CommentOrigin {
    pub(crate) fn from_flags(column_zero: bool, ppss: bool) -> Self {
        if ppss { Self::Ppss } else if column_zero { Self::Defun } else { Self::Beginning }
    }
}

/// GNU keeps at most this many active levels across a partial parse.
const LEVELS: usize = 100;

/// The variables a scan reads.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Options {
    pub ignore_comments: bool,
    pub comment_end_can_be_escaped: bool,
    pub multibyte_syntax_as_symbol: bool,
    pub comment_start: CommentOrigin,
    /// `syntax-propertize--done` when `parse-sexp-lookup-properties` is set,
    /// `i64::MAX` where the live ZV, which GNU reads, leaves nothing pending;
    /// that ZV, which a propertizer may move, where not the scan's own.
    pub propertize_done: Option<i64>,
    pub propertize_zv: Option<i64>,
}

/// GNU's `find_start_*` cache, valid for the buffer being scanned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct DefunStart {
    pub pos: i64,
    pub value: i64,
    pub begv: i64,
    pub modiff: u64,
}

/// Why a scan stopped short of a result.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Halt {
    /// `(scan-error MESSAGE POS1 POS2)`.
    ScanError(&'static str, i64, i64),
    /// Call `internal--syntax-propertize` with the first position (the
    /// argument of `parse_sexp_propertize` is the second).
    Propertize(i64, i64),
    /// Call `syntax-ppss` at this position.
    Ppss(i64),
    /// Poll quit (`Vm::native_poll`), then go on: a stop where the scan
    /// has changed nothing.
    Poll,
}
pub(crate) type R<T> = Result<T, Halt>;

/// Where `forw_comment` goes on: the code after each update that can stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum ForwAt { Read, EscapeSkipped, Incomment, NestedChecks }

impl ForwAt {
    pub(crate) const ALL: [ForwAt; 4] = [ForwAt::Read, ForwAt::EscapeSkipped, ForwAt::Incomment, ForwAt::NestedChecks];
}

/// `forw_comment`'s whole state between two steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct Forw { pub at: ForwAt, pub from: Pos, pub nesting: i64, pub syntax: i32, pub code: i32, pub prev_syntax: i32 }

/// `forw_comment` stopped for Lisp, at FORW.
pub(crate) struct CommentHalt { pub halt: Halt, pub forw: Forw }
impl From<CommentHalt> for Halt {
    fn from(stopped: CommentHalt) -> Self {
        stopped.halt
    }
}

/// struct `lisp_parse_state`, as `parse-partial-sexp` reads and returns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParseState {
    pub depth: i64,
    pub instring: i32,
    pub incomment: i64,
    pub comstyle: i32,
    pub quoted: bool,
    pub mindepth: i64,
    pub thislevelstart: i64,
    pub prevlevelstart: i64,
    pub location: i64,
    pub comstr_start: i64,
    /// Fixnum elements of OLDSTATE's open-paren list as Some; on return,
    /// every element is Some.
    pub levelstarts: Vec<Option<i64>>,
    pub prev_syntax: i32,
    /// The deepest depth the scan reached, as `mindepth` is the shallowest.
    pub maxdepth: i64,
    /// What the list form drops at END. A scan always records it; a scan
    /// started from a state that carries it continues exactly.
    pub continuation: Option<Continuation>,
}
impl ParseState {
    fn finish_levels(&mut self, levels: &[Level], in_symbol: bool, symbol_prev: i64, spent: bool) {
        let (top, parents) = levels.split_last().expect("a current level");
        self.thislevelstart = top.prev;
        self.prevlevelstart = parents.last().map_or(-1, |level| level.last);
        self.levelstarts = parents.iter().map(|level| Some(level.last)).collect();

        let top_prev = if in_symbol { symbol_prev } else { top.prev };
        self.continuation = Some(Continuation { in_symbol, top_last: top.last, top_prev, spent });
    }
}

impl Default for ParseState {
    /// `internalize_parse_state` (Qnil, ...).
    fn default() -> Self {
        Self {
            depth: 0, instring: -1, incomment: 0, comstyle: 0, quoted: false, mindepth: 0,
            thislevelstart: -1, prevlevelstart: -1, location: 0, comstr_start: -1,
            levelstarts: Vec::new(), prev_syntax: SMAX, maxdepth: 0, continuation: None,
        }
    }
}

/// What a scan stopped at END knows beyond `parse-partial-sexp`'s value.
/// A scan resumed from a state with a continuation reaches what one scan
/// that never stopped would, unless the character before END can start a
/// two-character comment: the scan read it by its own class, not knowing
/// whether the next one completes the comment, and no state undoes that.
/// One resumed from Lisp's list resumes as GNU's does, which differs in
/// three more places:
/// - inside a symbol, GNU starts a new symbol at END, and the list form
///   counts the symbol complete there, which the continuation does not:
///   a symbol a comment start ends is never complete;
/// - GNU resets the current level's `last` and `prev`, so element 2 and
///   the innermost start of the levels opened later forget the symbol,
///   string or list that began before END;
/// - after an escape in a comment, with `comment-end-can-be-escaped`, GNU
///   reads the escaped character instead of skipping it.
///
/// One state no continuation resumes: a nested comment whose nesting an
/// escaped end used up (`forw_comment` decrements before it tests the
/// escape, and from 0 never ends the comment). The list reads it as
/// outside any comment; `spent` marks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Continuation {
    pub in_symbol: bool,
    pub top_last: i64,
    pub top_prev: i64,
    pub spent: bool,
}

pub(crate) struct Scanner<'a, T: Text> {
    pub text: &'a T,
    pub begv: Pos,
    pub zv: Pos,
    pub options: Options,
    /// The defun start `syntax-ppss` gave, by the position asked: the
    /// answer to the call the scan stopped for.
    pub ppss: &'a BTreeMap<i64, i64>,
    pub defun_start: Option<DefunStart>,
    pub modiff: u64,
}

/// Labels of `scan_sexps_forward`: GNU's gotos, and the code after each step
/// that can stop for Lisp (`Step::Advance` names the label it goes on at).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum At {
    Top, Comment, InComment, Quoted, Symbol, InString, QuotedInString, Stop, EndQuoted, Done,
    /// The start: a two-character comment starter may span FROM.
    Begin,
    /// The start of an exact continuation inside a comment, an escape pending.
    SkipEscapedInComment,
    /// After the escaped character's step.
    CommentEscaped,
    /// After a two-character comment starter's second step.
    CommentStarted,
    /// After Top's step: the dispatch on the character stepped over.
    TopDispatch,
    /// After the step into a comment starter that ends a symbol.
    SymbolToComment,
    /// After an escape's step inside a symbol.
    SymbolQuoted,
    /// After the step past a string's end.
    StringEnded,
    /// After the step past a comment's end.
    CommentEnded,
}
impl At {
    pub(crate) const ALL: [At; 19] = [
        At::Top, At::Comment, At::InComment, At::Quoted, At::Symbol, At::InString, At::QuotedInString, At::Stop,
        At::EndQuoted, At::Done, At::Begin, At::SkipEscapedInComment, At::CommentEscaped, At::CommentStarted,
        At::TopDispatch, At::SymbolToComment, At::SymbolQuoted, At::StringEnded, At::CommentEnded,
    ];
}

/// A level of `scan_sexps_forward`: the start of its last sexp, and of the one
/// before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Level { pub last: i64, pub prev: i64 }

/// `scan_sexps_forward`'s locals between two steps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Locals {
    pub from: Pos,
    pub prev_from: Pos,
    pub prev_from_syntax: i32,
    pub prev_prev_from_syntax: i32,
    pub depth: i64,
    pub mindepth: i64,
    pub maxdepth: i64,
    pub levels: Vec<Level>,
    pub in_symbol: bool,
    pub symbol_prev: i64,
    pub spent: bool,
}

/// A parse stopped for Lisp, to go on at AT: GNU's scan calls Lisp and goes
/// on, so what it read before is not read again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Suspended { pub at: At, pub locals: Locals, pub state: ParseState, pub forw: Option<Forw> }

/// A scan's stop: HALT, and where it goes on, unless it stopped before
/// reading anything.
pub(crate) struct Stopped<S = Box<Suspended>> { pub halt: Halt, pub suspended: Option<S> }
impl<S> From<Halt> for Stopped<S> {
    fn from(halt: Halt) -> Self {
        Self { halt, suspended: None }
    }
}

/// Where `scan_lists` and `forward_comment` go on. Forward, the code after
/// each update that can stop: the loop's top, the two-character comment
/// check after its step, the dispatch on the character stepped over, and
/// inside a symbol, a comment or a string. Backward, `back_comment`'s
/// decode, which asks `syntax-ppss`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum ScanAt { #[default] Top, Stepped, Dispatch, Symbol, Comment, String, Decode }
impl ScanAt {
    pub(crate) const ALL: [ScanAt; 7] = [
        ScanAt::Top, ScanAt::Stepped, ScanAt::Dispatch, ScanAt::Symbol, ScanAt::Comment, ScanAt::String, ScanAt::Decode,
    ];
}

/// The locals of `scan_lists` or `forward_comment` between two steps, the
/// depths only `scan_lists`'s. A scan stopped for Lisp goes on from them:
/// GNU's scan calls Lisp and goes on, so what it read before is not read
/// again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct Scan {
    pub at: ScanAt,
    pub from: Pos,
    pub count: i64,
    pub depth: i64,
    pub min_depth: i64,
    pub mathexit: bool,
    pub last_good: i64,
    /// The character the step read, its syntax and class, and the style
    /// and nesting of the comment it starts or ends.
    pub c: u32,
    pub syntax: i32,
    pub code: i32,
    pub comstyle: i32,
    pub comnested: bool,
    /// A string's opener; backward, the last character of a comment end.
    pub mark: Pos,
    /// The comment scan it stopped in.
    pub forw: Option<Forw>,
    /// The lowest depth a forward list scan reached since it set it, for a
    /// summary of how far a span falls (`crate::syntax_summary::lists`).
    /// A stop for Lisp does not keep it.
    pub low: i64,
    /// Where a forward list scan last set `last_good` at its floor since it
    /// was cleared, the value it stored notwithstanding: a leaf's summary
    /// records this, not a change of `last_good` (`crate::syntax_index`).
    /// A stop for Lisp does not keep it.
    pub assigned: Option<i64>,
}
impl Scan {
    /// The position a forward scan has read to: a comment scan's own,
    /// where it stopped in one, else FROM.
    pub(crate) fn reached(&self) -> Pos {
        self.forw.map_or(self.from, |forw| forw.from)
    }
}

impl<T: Text> Scanner<'_, T> {
    /// How far a pass may go towards STOP: short of text still to be
    /// propertized, where `update_forward` stops, so the character before
    /// it is read one at a time.
    fn plain_limit(&self, stop: i64) -> i64 {
        let zv = self.options.propertize_zv.unwrap_or(self.zv.char);
        self.options.propertize_done.filter(|&done| done < zv).map_or(stop, |done| stop.min(done - 1))
    }
    /// A step's quit poll: `Halt::Poll` when the text asks to stop.
    #[inline]
    fn poll(&self) -> R<()> {
        if self.text.stop_due() { Err(Halt::Poll) } else { Ok(()) }
    }
    /// A quit poll for a loop that counts its steps in STEPS, a local the
    /// compiler keeps in a register: the text is asked once in 1024 steps.
    #[inline]
    fn poll_counted(&self, steps: &mut u32) -> R<()> {
        *steps = steps.wrapping_add(1);
        if steps.is_multiple_of(1024) && self.text.stop_uncounted() { Err(Halt::Poll) } else { Ok(()) }
    }
    /// `UPDATE_SYNTAX_TABLE_FORWARD` (CHARPOS): a stop for propertization
    /// where CHARPOS has reached `syntax-propertize--done`, short of ZV.
    pub(crate) fn update_forward(&self, charpos: i64) -> R<()> {
        // UPDATE_SYNTAX_TABLE_FORWARD's just-in-time parse_sexp_propertize.
        let zv = self.options.propertize_zv.unwrap_or(self.zv.char);
        let pending = self.options.propertize_done.is_some_and(|done| done <= charpos && done < zv);
        if pending { Err(Halt::Propertize(zv.min(charpos + 1), charpos)) } else { Ok(()) }
    }
    /// `SETUP_SYNTAX_TABLE` (FROM, COUNT).
    fn setup(&self, from: i64, count: i64) -> R<()> {
        if count > 0 {
            self.update_forward(from)
        } else if from > self.begv.char {
            self.update_forward(from - 1)
        } else {
            Ok(())
        }
    }
    fn class(&self, at: Pos, multibyte_symbol: bool) -> i32 {
        let (c, syntax) = self.text.read(at);
        class_of(c, syntax, multibyte_symbol)
    }
    fn char_quoted(&self, at: Pos) -> R<bool> {
        let mut pos = at;
        let mut quoted = false;
        while pos.char > self.begv.char {
            pos = self.text.dec(pos);
            let code = self.text.syntax(pos) & 0xff;
            if !(code == SCHARQUOTE || code == SESCAPE) { break; }
            quoted = !quoted;
        }
        self.update_forward(at.char)?;
        Ok(quoted)
    }
    fn prev_char_comend_first(&self, at: Pos) -> R<bool> {
        let pos = self.text.dec(at);
        let value = comend_first(self.text.syntax(pos));
        self.update_forward(pos.char + 1)?;
        Ok(value)
    }

    /// `forw_comment`: (found, position, incomment, last syntax).
    fn forw_comment(&self, from: Pos, stop: i64, nesting: i64, style: i32, prev_syntax: i32)
        -> Result<(bool, Pos, i64, i32), CommentHalt> {
        let nesting = if nesting <= 0 { -1 } else { nesting };
        // GNU's incomment flag: a known syntax before FROM is checked as the
        // first half of an ender or nested starter before FROM is read.
        let at = if prev_syntax != 0 && from.char < stop { ForwAt::Incomment } else { ForwAt::Read };
        self.forw_run(Forw { at, from, nesting, syntax: prev_syntax, code: prev_syntax & 0xff, prev_syntax }, stop, style)
    }

    /// `forw_comment` from FORW, which a stop for Lisp left: each label is the
    /// code after the update that stopped.
    fn forw_run(&self, mut forw: Forw, stop: i64, style: i32) -> Result<(bool, Pos, i64, i32), CommentHalt> {
        use comments::Forward;
        loop {
            // When no paired delimiter or escape consumes the next character,
            // read it here. Only an advance can suspend and needs a new label.
            let action = match forw.at {
                ForwAt::Read => None,
                ForwAt::EscapeSkipped => {
                    if forw.from.char == stop {
                        None
                    } else {
                        forw.syntax = SMAX;
                        forw.code = SMAX;
                        Some(Forward::Advance(ForwAt::Incomment))
                    }
                }
                ForwAt::Incomment => forw.check_end(self.text, stop, style),
                ForwAt::NestedChecks => forw.check_nesting(self.text, stop, style),
            };
            match action.unwrap_or_else(|| forw.read(self, stop, style)) {
                Forward::Found => return Ok((true, forw.from, forw.nesting, SMAX)),
                Forward::Limit(last) => return Ok((false, forw.from, forw.nesting, last)),
                Forward::Advance(next) => {
                    forw.at = next;
                    forw.from = self.text.inc(forw.from);
                    if let Err(halt) = self.update_forward(forw.from.char).and_then(|()| self.poll()) {
                        return Err(CommentHalt { halt, forw });
                    }
                }
            }
        }
    }

    /// `back_comment`: whether a comment ends at `COMMENT_END`, and where it starts.
    fn back_comment(&mut self, comment_end: Pos, stop: i64, comnested: bool, comstyle: i32) -> R<(bool, Pos)> {
        use comments::{Backward, Walk};
        let mut scan = Backward::new(comnested, comstyle);
        let mut from = comment_end;
        let mut steps = 0;
        while from.char != stop {
            // A poll stops where the scan starts again.
            self.poll_counted(&mut steps)?;
            from = self.text.dec(from);
            match scan.step(self, from, stop)? {
                Walk::More => {}
                Walk::Stop => break,
                Walk::Found => return Ok((from.char != comment_end.char, from)),
                Walk::Decode => return self.back_decode(comment_end, comnested, comstyle),
            }
        }
        let start = scan.start.unwrap_or(comment_end);
        self.update_forward(if scan.start.is_some() { start.char - 1 } else { start.char })?;
        Ok((start.char != comment_end.char, start))
    }

    /// An ambiguous backward scan restarts forward at a safe place.
    /// `find_defun_start` can stop for `syntax-ppss` before reading text.
    fn back_decode(&mut self, comment_end: Pos, comnested: bool, comstyle: i32) -> R<(bool, Pos)> {
        let mut from;
        let mut start = self.find_defun_start(comment_end)?;
        let mut adjusted = start.char > self.begv.char;
        loop {
            let mut state = ParseState::default();
            self.scan_sexps_forward(&mut state, start, comment_end.char, i64::MIN, false, 0)?;
            let mut next = comment_end.char;
            if !adjusted {
                adjusted = true;
                if let Some(cache) = &mut self.defun_start {
                    cache.value = match state.levelstarts.first() {
                        Some(first) => first.unwrap_or(-1),
                        None if state.thislevelstart >= 0 => state.thislevelstart,
                        None => cache.value,
                    };
                }
            }
            if state.incomment == if comnested { 1 } else { -1 } && state.comstyle == comstyle {
                from = self.text.pos(state.comstr_start);
            } else {
                from = comment_end;
                if state.incomment != 0 { next = state.comstr_start + 2; }
            }
            if next >= comment_end.char { break; }
            start = self.text.pos(next);
        }
        self.update_forward(from.char - 1)?;
        Ok((from.char != comment_end.char, from))
    }

    /// `find_defun_start`.
    fn find_defun_start(&mut self, pos: Pos) -> R<Pos> {
        // The call the scan stopped for is past the cache it missed.
        let answered = self.ppss.get(&pos.char).copied();
        if let (None, Some(cache)) = (answered, self.defun_start)
            && pos.char <= cache.pos + 1000 && pos.char >= cache.value
            && cache.begv == self.begv.char && cache.modiff == self.modiff {
            return Ok(self.text.pos(cache.value));
        }
        let value = if let Some(value) = answered {
            value
        } else if self.options.comment_start == CommentOrigin::Ppss {
            return Err(Halt::Ppss(pos.char));
        } else if self.options.comment_start == CommentOrigin::Beginning {
            self.begv.char
        } else {
            // Back to the start of the line, then line by line for an
            // open paren in column 0 in both the buffer's and the
            // property syntax.
            let mut point = self.line_start(pos, 1);
            while point.char > self.begv.char {
                self.poll()?;
                if self.text.table_syntax(self.text.char_at(point)) & 0xff == SOPEN {
                    self.setup(point.char + 1, -1)?;
                    if self.text.syntax(point) & 0xff == SOPEN { break; }
                }
                point = self.line_start(point, 2);
            }
            point.char
        };
        self.defun_start = Some(DefunStart { pos: pos.char, value, begv: self.begv.char, modiff: self.modiff });
        Ok(self.text.pos(value))
    }
    /// `scan_newline` backward by COUNT newlines: after the `COUNT`th newline
    /// before POS, or BEGV.
    fn line_start(&self, pos: Pos, count: usize) -> Pos {
        let mut at = pos;
        let mut seen = 0;
        while at.char > self.begv.char {
            let before = self.text.dec(at);
            if self.text.char_at(before) == '\n' as u32 {
                seen += 1;
                if seen == count { return at; }
            }
            at = before;
        }
        at
    }

    /// `in_2char_comment_start`.
    fn two_char_comment_start(&self, state: &mut ParseState, prev_from_syntax: i32, prev_from: Pos, from: Pos) -> bool {
        if !comstart_first(prev_from_syntax) { return false; }
        let syntax = self.text.syntax(from);
        let Some(comment) = comment_pair(prev_from_syntax, syntax) else { return false };
        state.comstyle = comment.style;
        state.incomment = if comment.nested { 1 } else { -1 };
        state.comstr_start = prev_from.char;
        true
    }

    /// `scan_sexps_forward`: parse from FROM to END in STATE. COMMENTSTOP 1
    /// stops at a comment start, -1 also at comment ends and string
    /// boundaries.
    pub(crate) fn scan_sexps_forward(&mut self, state: &mut ParseState, from: Pos, end: i64,
                                     targetdepth: i64, stopbefore: bool, commentstop: i32) -> R<()> {
        self.parse(state, from, end, targetdepth, stopbefore, commentstop).map_err(|stopped| stopped.halt)
    }

    /// `scan_sexps_forward`, stopping for Lisp so that `resume` goes on.
    pub(crate) fn parse(&mut self, state: &mut ParseState, from: Pos, end: i64,
                        targetdepth: i64, stopbefore: bool, commentstop: i32) -> Result<(), Stopped> {
        let mut prev_from = from;
        if from.char != self.begv.char { prev_from = self.text.dec(prev_from); }
        let start_quoted = state.quoted;
        let mut levels = vec![Level { last: -1, prev: -1 }];
        for start in &state.levelstarts {
            let level = levels.len() - 1;
            if let Some(start) = *start { levels[level].last = start; }
            if levels.len() < LEVELS { levels.push(Level { last: -1, prev: -1 }); }
            let level = levels.len() - 1;
            levels[level] = Level { last: -1, prev: -1 };
        }
        let level = levels.len() - 1;
        let exact = state.continuation;
        levels[level] = exact.map_or(Level { last: -1, prev: -1 }, |c| Level { last: c.top_last, prev: c.top_prev });
        state.quoted = false;
        // A stop here has read nothing: the rerun starts again.
        self.setup(from.char, 1)?;
        let at = if state.incomment != 0 {
            if start_quoted && exact.is_some() && self.options.comment_end_can_be_escaped {
                At::SkipEscapedInComment
            } else {
                At::InComment
            }
        } else if state.instring >= 0 {
            if start_quoted { At::QuotedInString } else { At::InString }
        } else if start_quoted {
            At::Quoted
        } else if exact.is_some_and(|c| c.in_symbol) {
            At::Symbol
        } else {
            At::Begin
        };
        let locals = Locals {
            from, prev_from, prev_from_syntax: state.prev_syntax, prev_prev_from_syntax: SMAX,
            depth: state.depth, mindepth: state.depth, maxdepth: state.depth, levels,
            in_symbol: false, symbol_prev: -1, spent: false,
        };
        self.run(state, at, locals, None, (end, targetdepth, stopbefore, commentstop))
    }

    /// Go on with the parse SUSPENDED stopped, to END as it was asked to:
    /// the state it ends in.
    pub(crate) fn resume(&mut self, suspended: Suspended, end: i64, targetdepth: i64, stopbefore: bool,
                         commentstop: i32) -> Result<ParseState, Stopped> {
        let Suspended { at, locals, mut state, forw } = suspended;
        self.run(&mut state, at, locals, forw, (end, targetdepth, stopbefore, commentstop))?;
        Ok(state)
    }

    /// `scan_sexps_forward`'s loop, from AT with LOCALS (and FORW, a comment
    /// scan it stopped in): every step that can stop for Lisp names the
    /// label it goes on at, and goes there, so that a resumed parse runs the
    /// code an unstopped one does.
    fn run(&mut self, state: &mut ParseState, at: At, locals: Locals, forw: Option<Forw>,
           (end, targetdepth, stopbefore, commentstop): (i64, i64, bool, i32)) -> Result<(), Stopped> {
        use parse::{Parser, Step};
        let mut parser = Parser { state, at, locals, forw, end, targetdepth, stopbefore, commentstop };
        while parser.at != At::Done {
            match parser.step(self) {
                Ok(Step::Go(next)) => parser.at = next,
                Ok(Step::Advance(next)) => {
                    // INC_FROM saves the next label before any stop for Lisp.
                    parser.at = next;
                    let reached = parser.advance(self.text);
                    if reached < end && let Err(halt) = self.update_forward(reached) {
                        return Err(parser.suspend(halt));
                    }
                    if let Err(halt) = self.poll() { return Err(parser.suspend(halt)); }
                }
                Err(halt) => return Err(parser.suspend(halt)),
            }
        }
        parser.finish();
        Ok(())
    }
}

mod comments;
mod forward;
mod parse;
mod lists;
pub(crate) mod near_paren;

#[cfg(test)]
#[path = "syntax_scan_tests.rs"]
pub(crate) mod tests;
