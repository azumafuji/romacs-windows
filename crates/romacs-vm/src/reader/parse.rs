//! The reader's grammar: characters from its input kinds, tokens and forms.
//! It is orchestration (`crate::brand`): it holds plain data only (positions,
//! tokens, the indices of what it has read so far in `external_roots`), and
//! its raw work runs in leaves (`build`). So nothing it holds goes stale when
//! a stream's Lisp or `char-from-name` collects, and the compiler says so.
use super::build;
use crate::brand::{Gc, Mx, Plain};
use crate::lstring::MAX_5_BYTE_CHAR;
use crate::{Result, Vm};
use std::collections::BTreeMap;

#[path = "input.rs"]
mod input;
pub(super) use input::Input;
use input::Lookahead;
#[path = "escape.rs"]
mod escape;

const NESTING_LIMIT: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sequence {
    List,
    Vector,
    Record,
    CharTable { sub: bool },
    PropertyString,
}

// Also include vertical tab, which Rust's ASCII whitespace excludes.
fn whitespace(c: u32) -> bool {
    matches!(c, 9..=13 | 32)
}

/// Whether C, read at a form's start, begins an atom (`form_inner`'s
/// last arm): no other syntax starts with it.
fn atom_start(c: u32) -> bool {
    !delimiter(c) && !matches!(c, 35 | 46 | 63)
}
fn delimiter(c: u32) -> bool {
    // Whitespace (9-13, 32) and ( ) [ ] " ; ' ` , as bits.
    const DELIMITERS: u128 = {
        let mut bits = 0u128;
        let codes = [9, 10, 11, 12, 13, 32, 40, 41, 91, 93, 34, 59, 39, 96, 44];
        let mut i = 0;
        while i < codes.len() {
            bits |= 1 << codes[i];
            i += 1;
        }
        bits
    };
    c < 128 && DELIMITERS >> c & 1 == 1
}

/// The key text a token's bytes hold: always UTF-8, as only
/// `symkey::push_char_bytes` writes them.
fn key_text(token: &[u8]) -> Result<&str> {
    std::str::from_utf8(token).map_err(|_| "reader token is not key text".into())
}
/// One read: orchestration over the VM. Lisp (a function stream, `\N{NAME}`
/// by name) runs only under GC, the permission; a read without one refuses it.
struct Reader<'a, 'r, 'm, 'b, 'g> {
    m: &'r mut Mx<'m, 'b, Vm>,
    gc: Option<Gc<'g, 'b>>,
    input: Input<'a>,
    unibyte: bool,
    /// Whether symbols may take a shorthand (`build::shorthands`): read at
    /// the start and again whenever Lisp has run.
    shorthands: bool,
    /// The symbol token being read, as key text's UTF-8 bytes
    /// (`symkey::push_char_bytes`), its buffer kept from one to the next.
    token: Vec<u8>,
    /// The string literal being read, its buffer kept from one to the next.
    literal: Vec<u32>,
    /// Roots of the elements read so far in each open sequence, innermost last.
    items: Vec<usize>,
    at: usize,
    lookahead: Lookahead,
    error: Option<String>,
    labels: BTreeMap<i64, usize>,
    /// The root of a `(CONDITION . DATA)` the read failed with, when known.
    signal: Option<usize>,
    /// Elements read, counted for the poll between them (`Reader::poll`).
    steps: crate::quit::Steps,
    /// `read-positioning-symbols`'s: where the stream starts, from which a
    /// symbol's position counts (lread.c `locate_syms`); None for a plain read.
    locate: Option<usize>,
    #[cfg(test)]
    collect_subforms: bool,
}

impl Reader<'_, '_, '_, '_, '_> {
    /// Whitespace and comments, each comment through its newline.
    #[inline]
    fn space(&mut self) {
        if self.peek().is_some_and(|c| c == 59 || whitespace(c)) {
            self.space_run();
        }
    }
    #[inline(never)]
    fn space_run(&mut self) {
        loop {
            self.run(whitespace, |_| {});
            if self.peek() != Some(59) {
                break;
            }
            self.run(|c| c != 10, |_| {});
            if self.peek().is_none() || self.next().is_err() {
                break;
            }
        }
    }
    /// lread.c `#:' / `#_': what makes the following name empty.
    fn empty_symbol_follows(c: u32) -> bool {
        c <= 32 || c == 0xa0 || b"\"';#()[]`,".iter().any(|&b| u32::from(b) == c)
    }
    /// A symbol token from FIRST up to a delimiter, backslash escapes
    /// taken literally, left in `self.token`; true when any character was
    /// escaped.
    fn symbol_token(&mut self, first: u32) -> Result<bool> {
        // Raw-byte and non-Unicode characters keep their codes (symkey.rs).
        let mut token = std::mem::take(&mut self.token);
        token.clear();
        let mut escaped = first == 92;
        crate::symkey::push_char_bytes(&mut token, if escaped { self.next()? } else { first });
        loop {
            self.run(|c| c != 92 && !delimiter(c), |c| crate::symkey::push_char_bytes(&mut token, c));
            if self.peek() != Some(92) {
                break;
            }
            self.next()?;
            escaped = true;
            crate::symkey::push_char_bytes(&mut token, self.next()?);
        }
        // A function stream is given the delimiter back at once, as GNU's
        // read unreads it (its calls are seen). Another stream keeps it as
        // the lookahead, which the next peek takes and `finish` gives back.
        if matches!(self.input, Input::Function { .. }) {
            self.unread_lookahead()?;
        }
        if self.unibyte && !token.is_ascii() {
            token = crate::symkey::unibyte_key(key_text(&token)?).into_bytes();
        }
        self.token = token;
        Ok(escaped)
    }
    /// The atom (a symbol or number) starting at FIRST, rooted.
    fn atom(&mut self, first: u32) -> Result<usize> {
        let start = self.at - 1;
        let escaped = self.symbol_token(first)?;
        let name = key_text(&self.token)?;
        let atom = self.m.leaf((name, escaped, self.shorthands), build::atom);
        let root = self.built(atom)?;
        self.located(root, start)
    }
    /// The atom rooted at ROOT, read at START: a symbol, with its position
    /// while positioning symbols.
    fn located(&mut self, root: usize, start: usize) -> Result<usize> {
        let Some(base) = self.locate else { return Ok(root) };
        self.m.leaf((root, base + start), build::position_symbol)
    }
    /// lread.c `read_char_literal`: what may follow `?C`.
    fn char_literal_follows(c: u32) -> bool {
        c <= 32 || b"\"';()[]#?`,.".iter().any(|&b| u32::from(b) == c)
    }
    fn dot_follows(next: Option<u32>) -> bool {
        next.is_none_or(|c| {
            c <= 32 || c == 160 || [34, 39, 59, 40, 91, 35, 63, 96, 44].contains(&c)
        })
    }
    fn dot_token(&mut self) -> bool {
        if self.peek() != Some(46) {
            return false;
        }
        match self.get() {
            Ok(c) => {
                if let Some(c) = c
                    && let Err(e) = self.unget(c) {
                    self.error = Some(e);
                }
                Self::dot_follows(c)
            }
            Err(e) => {
                self.error = Some(e);
                false
            }
        }
    }
    /// A failure's text, its GNU condition (rooted, when known) recorded as
    /// terminal: no subsequent parse or callback runs.
    fn fail(&mut self, (text, signal): (String, Option<usize>)) -> String {
        if signal.is_some() {
            self.signal = signal;
        }
        text
    }
    fn syntax(&mut self, datum: &str) -> String {
        let failure = self.m.leaf(datum, build::syntax);
        self.fail(failure)
    }
    /// What a leaf built: its root, or its failure recorded.
    fn built(&mut self, built: build::Built) -> Result<usize> {
        built.map_err(|failure| self.fail(failure))
    }
    /// GNU lread.c `read_bool_vector`: `#&LENGTH"BYTES"`, a unibyte string of
    /// exactly ceil(LENGTH/8) bytes (or one more, as Emacs 19 printed it).
    fn bool_vector(&mut self, depth: usize) -> Result<usize> {
        let mut length: usize = 0;
        loop {
            match self.peek() {
                Some(c @ 48..=57) => {
                    self.next()?;
                    length = length.checked_mul(10).and_then(|n| n.checked_add((c - 48) as usize))
                        .filter(|&n| n <= isize::MAX as usize / 8).ok_or_else(|| self.syntax("#&"))?;
                }
                Some(34) => break,
                _ => { self.next()?; return Err(self.syntax("#&")); }
            }
        }
        let string = self.form_inner(depth + 1)?;
        let built = self.m.leaf((length, string), build::bool_vector);
        self.built(built)
    }
    /// GNU's `maybe_quit` between sequence elements, for a read
    /// under the permission (Lisp's `read` and the loader): a quit fails the
    /// read with its escape, and what was read of the form is dropped. It
    /// leaves the symbols already interned, as a GNU read that fails partway
    /// does, and publishes nothing else; a stream read so far stays read, as
    /// at any other failure. A read of Romacs's own text, without the
    /// permission, never stops.
    fn poll(&mut self) -> Result<()> {
        if self.gc.is_none() || !self.m.leaf((), |vm, ()| vm.inside_quit_scope(Vm::native_poll_text).is_err()) { return Ok(()); }
        self.signal = self.m.leaf((), build::pending_signal);
        Err("Quit".into())
    }
    /// A record or char-table requires its opener immediately. GNU
    /// reports a wrong character with the prefix but leaves it unread.
    fn opener(&mut self, expected: u32, prefix: &str) -> Result<()> {
        let c = self.peek();
        if c == Some(expected) {
            self.next()?;
            return Ok(());
        }
        self.unread_lookahead()?;
        let mut datum = prefix.to_owned();
        if let Some(c) = c.and_then(char::from_u32) {
            datum.push(c);
        }
        Err(self.syntax(&datum))
    }
    /// GNU lread.c:2942 `read_integer`: scan all ASCII alphanumerics,
    /// poisoning the entire integer on an out-of-base digit. Punctuation is
    /// left unread, even when it is not an ordinary Lisp token delimiter.
    fn radix_integer(&mut self, radix: u32) -> Result<usize> {
        let mut token = String::new();
        if let Some(sign @ ('+' | '-')) = self.peek().and_then(char::from_u32) {
            self.next()?;
            token.push(sign);
        }
        let start = token.len();
        let mut valid = true;
        while let Some(c) = self.peek().and_then(char::from_u32).filter(char::is_ascii_alphanumeric) {
            self.next()?;
            valid &= c.is_digit(radix);
            token.push(c);
        }
        self.unread_lookahead()?;
        if token.len() == start || !valid {
            return Err(self.syntax(&format!("integer, radix {radix}")));
        }
        self.m.leaf((token.as_str(), radix), build::radix_integer)
    }
    fn numbered_dispatch(&mut self, first: u32, depth: usize) -> Result<usize> {
        let mut number = i64::from(first - 48);
        let mut prefix = format!("#{number}");
        while let Some(c) = self.peek().and_then(char::from_u32).filter(char::is_ascii_digit) {
            let code = self.next()?;
            prefix.push(c);
            number = number
                .checked_mul(10)
                .and_then(|n| n.checked_add(i64::from(code - 48)))
                .ok_or_else(|| self.syntax(&prefix))?;
        }
        match self.next()? {
            114 | 82 => {
                let Some(radix) = u32::try_from(number).ok().filter(|n| (2..=36).contains(n)) else {
                    return Err(self.syntax(&format!("integer, radix {number}")));
                };
                self.radix_integer(radix)
            }
            61 => {
                let slot = self.m.leaf((), build::label);
                self.labels.insert(number, slot);
                let value = self.form(depth + 1)?;
                let built = self.m.leaf((slot, value), build::labelled);
                self.built(built)
            }
            35 => match self.labels.get(&number).copied() {
                Some(slot) => Ok(self.m.leaf(slot, build::reference)),
                None => Err(self.syntax("undefined numbered reference")),
            },
            _ => Err(self.syntax("#")),
        }
    }
    /// `(HEAD FORM)` of the form that follows: a quote, backquote, comma or `#`'.
    fn prefix(&mut self, head: crate::Known, depth: usize) -> Result<usize> {
        let value = self.form(depth + 1)?;
        Ok(self.m.leaf(value, move |vm, value| build::prefixed(vm, head, value)))
    }
    /// A sequence's elements while they are plain atoms held
    /// in hand, each with the whitespace before it, read without a
    /// character's `peek` and `next` and rooted onto `items`. A plain atom
    /// is ASCII with no backslash, begins as an atom does (`atom_start`) and
    /// ends at a delimiter that is held too. Stops at anything else, which
    /// the sequence loop reads. Poll at the same interval on both paths.
    fn atoms_held(&mut self) -> Result<()> {
        if self.error.is_some() || self.locate.is_some() {
            return Ok(());
        }
        // A whitespace lookahead (an atom's delimiter) is taken, as `next`
        // would take it; any other stops the loop.
        match self.lookahead {
            Lookahead::Empty => {}
            Lookahead::Character(c) if whitespace(c) => {
                self.lookahead = Lookahead::Empty;
                self.at += 1;
            }
            _ => return Ok(()),
        }
        while let Some(taken) = self.input.plain_atom(&mut self.token) {
            self.at += taken;
            if self.steps.tick() { self.poll()?; }
            let name = key_text(&self.token)?;
            let atom = self.m.leaf((name, false, self.shorthands), build::atom);
            let atom = self.built(atom)?;
            self.items.push(atom);
        }
        Ok(())
    }
    /// The next form, rooted: its index in `external_roots`.
    fn form(&mut self, depth: usize) -> Result<usize> {
        #[cfg(test)]
        if self.collect_subforms {
            self.m.leaf((), |vm, ()| { vm.byte_string(b"unreachable reader stress allocation"); });
        }
        let root = self.form_inner(depth)?;
        if depth > 0 {
            self.lookahead.clear_end();
        }
        #[cfg(test)]
        if self.collect_subforms && let Some(gc) = self.gc.as_mut() {
            crate::threaded::collect_now(self.m, gc.by_ref());
        }
        Ok(root)
    }
    fn form_inner(&mut self, depth: usize) -> Result<usize> {
        if depth > NESTING_LIMIT {
            return Err("reader nesting limit exceeded".into());
        }
        let opening = loop {
            self.space();
            let c = self.next()?;
            if c != 35 || self.peek() != Some(33) {
                break c;
            }
            // #! skips a line without nesting another form.
            self.run(|c| c != 10, |_| {});
        };
        match opening {
            40 => self.sequence(Sequence::List, depth),
            91 => self.sequence(Sequence::Vector, depth),
            41 => Err(self.syntax(")")),
            93 => Err(self.syntax("]")),
            // A dot token where no list can take it: top level, a tail
            // position, a list start, a vector, a record (lread.c:4140).
            46 if Self::dot_follows(self.peek()) => {
                self.unread_lookahead()?;
                Err(self.syntax("."))
            },
            39 => self.prefix(crate::Known::Quote, depth),
            96 => self.prefix(crate::Known::Backquote, depth),
            44 => {
                let splice = self.peek() == Some(64);
                if splice {
                    self.next()?;
                }
                self.prefix(if splice { crate::Known::CommaAt } else { crate::Known::Comma }, depth)
            }
            35 => self.hash_form(depth),
            63 => self.character_literal(),
            34 => self.string_form(),
            first => self.atom(first),
        }
    }

    /// A dot can follow only a nonempty list. A closer in place of its
    /// tail signals the closer itself (lread.c `RE_list_dot`).
    fn dotted_tail(&mut self, depth: usize) -> Result<usize> {
        self.next()?;
        self.space();
        if let Some(closer @ (41 | 93)) = self.peek() {
            self.next()?;
            return Err(self.syntax(if closer == 41 { ")" } else { "]" }));
        }
        let root = self.form(depth + 1)?;
        self.space();
        if self.next()? != 41 {
            return Err("dotted list requires one tail".into());
        }
        Ok(root)
    }

    /// The elements of every delimited form share one stack of roots.
    /// Only lists and vectors inherit GNU's symbol positioning.
    fn sequence(&mut self, kind: Sequence, depth: usize) -> Result<usize> {
        let base = self.items.len();
        let locate = self.locate;
        if !matches!(kind, Sequence::List | Sequence::Vector) {
            self.locate = None;
        }
        let end = match kind {
            Sequence::Vector | Sequence::CharTable { .. } => 93,
            _ => 41,
        };
        let inline = depth < NESTING_LIMIT;
        // A stress read must reach the collection in each nested form.
        #[cfg(test)]
        let inline = inline && !self.collect_subforms;
        if inline { self.atoms_held()?; }
        let tail = loop {
            self.space();
            if self.peek() == Some(end) {
                self.next()?;
                break None;
            }
            if kind == Sequence::List && self.items.len() > base && self.dot_token() {
                break Some(self.dotted_tail(depth)?);
            }
            if self.steps.tick() { self.poll()?; }
            if inline && self.peek().is_some_and(atom_start) {
                let first = self.next()?;
                let atom = self.atom(first)?;
                self.lookahead.clear_end();
                self.items.push(atom);
                self.atoms_held()?;
            } else {
                let item = self.form(depth + 1)?;
                self.items.push(item);
            }
        };
        self.locate = locate;
        let roots = &self.items[base..];
        let built = match kind {
            Sequence::List | Sequence::Vector => Ok(self.m.leaf((kind == Sequence::Vector, roots, tail), build::sequence)),
            Sequence::Record => self.m.leaf(roots, build::record),
            Sequence::CharTable { sub } => self.m.leaf((sub, roots), build::char_table),
            Sequence::PropertyString => self.m.leaf(roots, build::property_string),
        };
        self.items.truncate(base);
        self.built(built)
    }

    /// A form after `#`.
    fn hash_form(&mut self, depth: usize) -> Result<usize> {
        match self.next()? {
            39 => self.prefix(crate::Known::Function, depth),
            115 => {
                self.opener(40, "#s")?;
                self.sequence(Sequence::Record, depth)
            }
            94 => {
                let sub = self.peek() == Some(94);
                if sub { self.next()?; }
                self.opener(91, if sub { "#^^" } else { "#^" })?;
                self.sequence(Sequence::CharTable { sub }, depth)
            }
            40 => self.sequence(Sequence::PropertyString, depth),
            38 => self.bool_vector(depth),
            98 | 66 => self.radix_integer(2),
            111 | 79 => self.radix_integer(8),
            120 | 88 => self.radix_integer(16),
            c @ 48..=57 => self.numbered_dispatch(c, depth),
            35 => {
                let symbol = self.m.leaf(("", true), build::symbol);
                self.built(symbol)
            }
            58 => self.explicit_symbol(false),
            95 => self.explicit_symbol(true),
            _ => Err("unsupported # reader syntax".into()),
        }
    }

    /// #:X uninterned, #_X without shorthand: always a symbol, even
    /// when the name is empty or spells a number.
    fn explicit_symbol(&mut self, interned: bool) -> Result<usize> {
        let start = self.at;
        if self.peek().is_some_and(|c| !Self::empty_symbol_follows(c)) {
            let first = self.next()?;
            self.symbol_token(first)?;
        } else {
            self.token.clear();
        }
        let name = key_text(&self.token)?;
        let symbol = self.m.leaf((name, interned), build::symbol);
        let root = self.built(symbol)?;
        self.located(root, start)
    }
    /// A string literal, its opening quote read.
    fn string_form(&mut self) -> Result<usize> {
        let mut s = std::mem::take(&mut self.literal);
        s.clear();

        let mut unicode = false;
        let mut push = |c| {
            unicode |= (128..=MAX_5_BYTE_CHAR).contains(&c);
            s.push(c);
        };
        loop {
            self.run(|c| c != 34 && c != 92, &mut push);
            match self.next()? {
                34 => break,
                92 if matches!(self.peek(), Some(10 | 32)) => {
                    self.next()?;
                }
                92 if self.peek() == Some(115) => {
                    self.next()?;
                    push(32);
                }
                92 => push(escape::string(self.escape()?)?),
                c => push(c),
            }
        }
        // GNU read_string_literal: multibyte only for a character
        // above 127 that is not a raw byte, whatever the source.
        let string = self.m.leaf((s.as_slice(), unicode), build::string_literal);
        self.literal = s;
        Ok(string)
    }
    fn character_literal(&mut self) -> Result<usize> {
        if matches!(self.peek(), Some(9 | 32)) {
            let c = self.next()?;
            return self.m.leaf(i64::from(c), build::integer);
        }
        let n = if self.peek() == Some(92) {
            self.next()?;
            self.escape()?
        } else {
            self.next()?
        };
        let following = self.peek();
        self.unread_lookahead()?;
        if following.is_some_and(|c| !Self::char_literal_follows(c)) {
            return Err("invalid character literal".into());
        }
        self.m.leaf(i64::from(escape::character(n)), build::integer)
    }
}

impl<'a, 'r, 'm, 'b, 'g> Reader<'a, 'r, 'm, 'b, 'g> {
    #[inline]
    fn begin(m: &'r mut Mx<'m, 'b, Vm>, gc: Option<Gc<'g, 'b>>, input: Input<'a>, locate: Option<usize>) -> (Self, usize) {
        let stream = match &input {
            Input::String { root, .. } | Input::Buffer { root, .. } => Some(*root),
            _ => None,
        };
        let (mark, unibyte, shorthands) = m.leaf(stream, |vm, stream| {
            let unibyte = stream.is_some_and(|root| build::unibyte_source(vm, root));
            (vm.mutator.external_roots.len(), unibyte, build::shorthands(vm, ()))
        });
        let reader = Self {
            m,
            gc,
            input,
            locate,
            unibyte,
            shorthands,
            token: Vec::new(),
            items: Vec::new(),
            literal: Vec::new(),
            at: 0,
            lookahead: Lookahead::Empty,
            error: None,
            labels: BTreeMap::new(),
            signal: None,
            steps: crate::quit::Steps::default(),
            #[cfg(test)]
            collect_subforms: false,
        };
        (reader, mark)
    }
}

/// One read of INPUT, under GC when it may call Lisp: THEN gets what it read
/// (`super::Read`) at once, in a leaf, the read's roots already released, as
/// a request's value goes straight to its leaf, with where the form began
/// past whitespace and comments, which a read that failed has too.
pub(super) fn read_input<'b, B: Plain, R: Plain>(m: &mut Mx<'_, 'b, Vm>, gc: Option<Gc<'_, 'b>>, (input, locate): (Input<'_>, Option<usize>), b: B,
    then: impl FnOnce(&mut Vm, B, super::Read, usize) -> R + Copy + 'static) -> R {
    let initial_byte = match &input { Input::String { chunk, .. } => chunk.byte, _ => 0 };
    let (mut reader, mark) = Reader::begin(m, gc, input, locate);
    reader.space();
    let begin = reader.at;
    let result = if reader.peek().is_none() {
        Ok(None)
    } else {
        reader.form(0).map(|root| Some((root, begin, reader.at)))
    };
    let result = result.and_then(|r| {
        reader.finish()?;
        Ok(r)
    });
    let result = result.map_err(|message| reader.locate_error(initial_byte, message));
    // A buffer stream is left where the read reached, whatever its outcome.
    let result = match (reader.commit_buffer(), result) {
        (Err(e), Ok(_)) => Err(e),
        (_, result) => result,
    };
    // Where a string stream's read stopped, for the next read from there
    // (`read-from-string` with a start), unless Lisp may have changed it.
    let reached = match reader.input {
        Input::String { root, chunk, character, cacheable: true, .. } => Some((root, character, chunk.byte)),
        _ => None,
    };
    reader.m.leaf(((result, begin), reader.signal, (mark, reached), b), move |vm, ((result, begin), signal, (mark, reached), b)| {
        if let Some((root, character, byte)) = reached {
            vm.note_string_offset(vm.mutator.external_roots[root], character, byte);
        }
        let read = match result {
            Ok(found) => Ok(found.map(|(root, begin, end)| (vm.mutator.external_roots[root], begin, end))),
            Err(message) => {
                let signal = signal.and_then(|root| vm.cons_pair(vm.mutator.external_roots[root]).ok());
                Err((message, signal.or_else(|| vm.pending_eval_escape())))
            }
        };
        vm.mutator.external_roots.truncate(mark);
        then(vm, b, read, begin)
    })
}

#[cfg(test)]
#[path = "parse_tests.rs"]
mod tests;
