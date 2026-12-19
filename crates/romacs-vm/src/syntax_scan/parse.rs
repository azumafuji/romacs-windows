//! The partial parser's transitions. A step either goes directly to a label
//! or consumes one character before the scanner checks properties and quit.
use super::{
    At, CommentHalt, Forw, Halt, LEVELS, Level, Locals, ParseState, Part, Pos, R, SCHARQUOTE,
    SENDCOMMENT, SESCAPE, SMAX, SPUNCT, SSTRING, SSTRING_FENCE, ST_COMMENT_STYLE,
    ST_STRING_STYLE, SWHITESPACE, Scanner, Stopped, Suspended, Text, Token, comment_style,
    comstart_first, comstartend_first, nested, string_part, symbol_part, token,
};
use Step::{Advance, Go};

pub(super) enum Step {
    Go(At),
    Advance(At),
}

pub(super) struct Parser<'a> {
    pub(super) state: &'a mut ParseState,
    pub(super) at: At,
    pub(super) locals: Locals,
    pub(super) forw: Option<Forw>,
    pub(super) end: i64,
    pub(super) targetdepth: i64,
    pub(super) stopbefore: bool,
    pub(super) commentstop: i32,
}

impl Parser<'_> {
    pub(super) fn suspend(self, halt: Halt) -> Stopped {
        let saved = Suspended { at: self.at, locals: self.locals, state: self.state.clone(), forw: self.forw };
        Stopped { halt, suspended: Some(Box::new(saved)) }
    }

    pub(super) fn finish(self) {
        let (state, locals) = (self.state, self.locals);
        state.depth = locals.depth;
        state.mindepth = locals.mindepth;
        state.location = locals.from.char;
        state.prev_syntax = if comstartend_first(locals.prev_from_syntax) || state.quoted {
            locals.prev_from_syntax
        } else {
            SMAX
        };
        state.maxdepth = locals.maxdepth;
        state.finish_levels(&locals.levels, locals.in_symbol, locals.symbol_prev, locals.spent);
    }

    #[inline]
    pub(super) fn advance(&mut self, text: &impl Text) -> i64 {
        let locals = &mut self.locals;
        locals.prev_from = locals.from;
        locals.prev_prev_from_syntax = locals.prev_from_syntax;
        locals.prev_from_syntax = text.syntax(locals.from);
        locals.from = text.inc(locals.from);
        locals.from.char
    }

    /// The same history as one advance per plain ASCII character. A pass
    /// stops short of an update that could call Lisp.
    #[inline]
    fn pass<T: Text>(&mut self, scanner: &Scanner<'_, T>, plain: impl Fn(u8, i32) -> bool) {
        let locals = &mut self.locals;
        let passed = scanner.text.pass(locals.from, scanner.plain_limit(self.end), plain);
        if let Some(last) = passed.last {
            locals.prev_prev_from_syntax = passed.before.unwrap_or(locals.prev_from_syntax);
            locals.prev_from = Pos { char: passed.to.char - 1, byte: passed.to.byte - 1 };
            locals.prev_from_syntax = last;
            locals.from = passed.to;
        }
    }

    #[inline]
    pub(super) fn step<T: Text>(&mut self, scanner: &Scanner<'_, T>) -> R<Step> {
        Ok(match self.at {
            At::Begin => if self.opens_comment(scanner) { Advance(At::CommentStarted) } else { Go(At::Top) },
            At::Top => {
                self.pass(scanner, |_, s| matches!(s & 0xff, SWHITESPACE | SPUNCT | SENDCOMMENT) && !comstart_first(s));
                if self.locals.from.char >= self.end { Go(At::Done) } else { Advance(At::TopDispatch) }
            }
            At::TopDispatch => self.dispatch(scanner),
            At::Quoted => self.quoted(At::Symbol),
            At::Symbol => self.symbol(scanner),
            At::SymbolToComment | At::SymbolQuoted => {
                self.locals.in_symbol = false;
                self.locals.symbol_prev = self.level().prev;
                if self.at == At::SymbolQuoted {
                    self.quoted(At::Symbol)
                } else {
                    self.locals.prev_from_syntax = SMAX;
                    Go(At::Comment)
                }
            }
            At::SkipEscapedInComment => self.quoted(At::CommentEscaped),
            At::CommentEscaped | At::CommentStarted => {
                self.locals.prev_from_syntax = SMAX;
                Go(if self.at == At::CommentEscaped { At::InComment } else { At::Comment })
            }
            At::Comment => Go(if self.commentstop != 0 { At::Done } else { At::InComment }),
            At::InComment => self.comment(scanner)?,
            At::CommentEnded => {
                self.state.incomment = 0;
                self.state.comstyle = 0;
                self.locals.prev_from_syntax = SMAX;
                self.boundary(At::Top)
            }
            At::InString | At::QuotedInString => self.string(scanner),
            At::StringEnded => self.boundary(At::Top),
            At::Stop => {
                self.locals.from = self.locals.prev_from;
                self.locals.prev_from_syntax = self.locals.prev_prev_from_syntax;
                Go(At::Done)
            }
            At::EndQuoted => { self.state.quoted = true; Go(At::Done) }
            At::Done => Go(At::Done),
        })
    }

    fn level(&mut self) -> &mut Level {
        let current = self.locals.levels.len() - 1;
        &mut self.locals.levels[current]
    }

    fn quoted(&self, next: At) -> Step {
        if self.locals.from.char >= self.end { Go(At::EndQuoted) } else { Advance(next) }
    }

    fn boundary(&self, next: At) -> Step {
        Go(if self.commentstop == -1 { At::Done } else { next })
    }

    fn opens_comment<T: Text>(&mut self, scanner: &Scanner<'_, T>) -> bool {
        let locals = &self.locals;
        locals.from.char < self.end && scanner.two_char_comment_start(
            self.state, locals.prev_from_syntax, locals.prev_from, locals.from,
        )
    }

    #[inline]
    fn dispatch<T: Text>(&mut self, scanner: &Scanner<'_, T>) -> Step {
        if self.opens_comment(scanner) { return Advance(At::CommentStarted); }
        let syntax = self.locals.prev_from_syntax;
        let start = self.locals.prev_from;
        let kind = token(syntax, syntax & 0xff);
        match kind {
            Token::Escape | Token::Word | Token::Open if self.stopbefore => Go(At::Stop),
            Token::Escape | Token::Word => {
                self.level().last = start.char;
                Go(if kind == Token::Escape { At::Quoted } else { At::Symbol })
            }
            Token::CommentFence | Token::Comment => {
                let fence = kind == Token::CommentFence;
                self.state.comstyle = if fence { ST_COMMENT_STYLE } else { comment_style(syntax, 0) };
                self.state.incomment = if !fence && nested(syntax) { 1 } else { -1 };
                self.state.comstr_start = start.char;
                Go(At::Comment)
            }
            Token::Open => self.open(),
            Token::Close => self.close(),
            Token::String | Token::StringFence => {
                self.state.comstr_start = self.locals.from.char - 1;
                if self.stopbefore { return Go(At::Stop); }
                self.level().last = start.char;
                self.state.instring = if kind == Token::String {
                    scanner.text.char_at(start).cast_signed()
                } else { ST_STRING_STYLE };
                self.boundary(At::InString)
            }
            _ => Go(At::Top),
        }
    }

    #[inline]
    fn open(&mut self) -> Step {
        self.locals.depth += 1;
        self.locals.maxdepth = self.locals.maxdepth.max(self.locals.depth);
        self.level().last = self.locals.prev_from.char;
        let empty = Level { last: -1, prev: -1 };
        if self.locals.levels.len() < LEVELS {
            self.locals.levels.push(empty);
        } else {
            *self.level() = empty;
        }
        self.after_delimiter()
    }

    #[inline]
    fn close(&mut self) -> Step {
        self.locals.depth -= 1;
        self.locals.mindepth = self.locals.mindepth.min(self.locals.depth);
        if self.locals.levels.len() > 1 { self.locals.levels.pop(); }
        let level = self.level();
        level.prev = level.last;
        self.after_delimiter()
    }

    fn after_delimiter(&self) -> Step {
        Go(if self.targetdepth == self.locals.depth { At::Done } else { At::Top })
    }

    #[inline]
    fn symbol<T: Text>(&mut self, scanner: &Scanner<'_, T>) -> Step {
        if self.locals.from.char < self.end && !comstart_first(self.locals.prev_from_syntax) {
            self.pass(scanner, |_, s| matches!(symbol_part(s & 0xff), Part::Body) && !comstart_first(s));
        }
        if self.opens_comment(scanner) { return Advance(At::SymbolToComment); }
        let at_end = self.locals.from.char >= self.end;
        if !at_end {
            match symbol_part(scanner.text.syntax(self.locals.from) & 0xff) {
                Part::Escape => return Advance(At::SymbolQuoted),
                Part::Body => return Advance(At::Symbol),
                Part::End => {}
            }
        }
        self.locals.in_symbol = at_end;
        self.locals.symbol_prev = self.level().prev;
        let level = self.level();
        level.prev = level.last;
        Go(At::Top)
    }

    #[inline]
    fn comment<T: Text>(&mut self, scanner: &Scanner<'_, T>) -> R<Step> {
        let locals = &mut self.locals;
        let result = if let Some(saved) = self.forw.take() {
            scanner.forw_run(saved, self.end, self.state.comstyle)
        } else {
            let prev = if locals.from.char == scanner.begv.char { 0 } else { locals.prev_from_syntax };
            scanner.forw_comment(locals.from, self.end, self.state.incomment, self.state.comstyle, prev)
        };
        let (found, out, nesting, last) = result.map_err(|CommentHalt { halt, forw }| {
            self.forw = Some(forw);
            halt
        })?;
        locals.from = out;
        locals.prev_from_syntax = last;
        if found { return Ok(Advance(At::CommentEnded)); }
        locals.spent = nesting == 0;
        self.state.incomment = nesting;
        Ok(Go(if matches!(last & 0xff, SESCAPE | SCHARQUOTE) { At::EndQuoted } else { At::Done }))
    }

    #[inline]
    fn string<T: Text>(&mut self, scanner: &Scanner<'_, T>) -> Step {
        if self.at == At::QuotedInString { return self.quoted(At::InString); }
        let delimiter = self.state.instring;
        self.pass(scanner, |byte, s| !(matches!(s & 0xff, SCHARQUOTE | SESCAPE | SSTRING_FENCE)
            || (s & 0xff == SSTRING && i32::from(byte) == delimiter)));
        let from = self.locals.from;
        if from.char >= self.end { return Go(At::Done); }
        let (ch, code) = (scanner.text.char_at(from), scanner.text.syntax(from) & 0xff);
        match string_part(ch, code, delimiter.cast_unsigned(), delimiter == ST_STRING_STYLE) {
            Part::Body => Advance(At::InString),
            Part::Escape => Advance(At::QuotedInString),
            Part::End => {
                self.state.instring = -1;
                let level = self.level();
                level.prev = level.last;
                Advance(At::StringEnded)
            }
        }
    }
}
