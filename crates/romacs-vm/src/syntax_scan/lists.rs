//! `Fforward_comment`, `Fbackward_prefix_chars` and `scan_lists`. Forward,
//! each is a loop over [`ScanAt`]'s labels: every update that can stop for
//! Lisp names the label it goes on at, and goes there, so that a resumed
//! scan runs the code an unstopped one does. Backward, a scan stops for
//! propertization at its start only, and after it for `syntax-ppss` in
//! `back_comment`'s decode.
use super::forward::{comment_pair, string_part, symbol_part, token, Part, Token};
use super::{
    class_of, comend_second, comment_style, comstart_first, nested, prefix, CommentHalt, Halt, Pos, Scan, ScanAt,
    Scanner, Stopped, Text, R, SCHARQUOTE, SCLOSE, SCOMMENT, SCOMMENT_FENCE, SENDCOMMENT, SESCAPE, SMATH, SOPEN, SQUOTE,
    SSTRING, SSTRING_FENCE, SSYMBOL, SWHITESPACE, SWORD, ST_COMMENT_STYLE,
};

mod backward;

/// Whether a forward list scan at Top, past a character of syntax S, is
/// at Top again: no first half of a comment starter, and a prefix or a
/// class its dispatch passes over, or a word (WORDS: inside a list, or not
/// by sexps).
fn top_plain(s: i32, words: bool) -> bool {
    !comstart_first(s) && match token(s, s & 0xff) { Token::Other => true, Token::Word => words, _ => false }
}

type Motion<T> = Result<T, Stopped<Box<Scan>>>;

impl Scan {
    #[cold]
    fn stopped(&self, halt: Halt) -> Stopped<Box<Self>> {
        Stopped { halt, suspended: Some(Box::new(*self)) }
    }

    #[cold]
    fn comment_stopped(&mut self, CommentHalt { halt, forw }: CommentHalt) -> Stopped<Box<Self>> {
        self.at = ScanAt::Comment;
        self.forw = Some(forw);
        self.stopped(halt)
    }

    fn decode_stop(&self, halt: Halt) -> Stopped<Box<Self>> {
        let suspended = matches!(halt, Halt::Ppss(_)).then(|| Box::new(Self { at: ScanAt::Decode, ..*self }));
        Stopped { halt, suspended }
    }

    fn set_opening(&mut self, other: i32) -> bool {
        let Some(comment) = comment_pair(self.syntax, other) else { return false };
        self.code = SCOMMENT;
        self.comstyle = comment.style;
        self.comnested = comment.nested;
        true
    }

    fn set_closing(&mut self, syntax: i32, code: i32) {
        self.comstyle = if code == SENDCOMMENT { comment_style(syntax, 0) } else { 0 };
        self.comnested = nested(syntax);
    }
}

impl<T: Text> Scanner<'_, T> {
    /// `Fforward_comment` after its argument checks: final point and value.
    pub(crate) fn forward_comment(&mut self, from: Pos, count: i64) -> Result<(Pos, bool), Stopped<Box<Scan>>> {
        // A stop here has read nothing: the scan starts again.
        self.setup(from.char, count)?;
        self.comments(Scan { from, count, ..Scan::default() })
    }

    /// `forward_comment` from SCAN: its start after the setup, or where a
    /// stop for Lisp left it.
    pub(crate) fn comments(&mut self, scan: Scan) -> Result<(Pos, bool), Stopped<Box<Scan>>> {
        if scan.count > 0 { self.comments_forward(scan) } else { self.comments_backward(scan) }
    }

    fn comments_forward(&mut self, mut scan: Scan) -> Motion<(Pos, bool)> {
        let stop = self.zv.char;
        while scan.count > 0 {
            match scan.at {
                ScanAt::Top => {
                    if scan.from.char == stop { return Ok((scan.from, false)); }
                    scan.c = self.text.char_at(scan.from);
                    scan.syntax = self.text.syntax(scan.from);
                    scan.code = scan.syntax & 0xff;
                    scan.comnested = nested(scan.syntax);
                    scan.comstyle = comment_style(scan.syntax, 0);
                    scan.at = ScanAt::Stepped;
                }
                ScanAt::Stepped => {
                    scan.at = ScanAt::Dispatch;
                    if scan.from.char >= stop || !comstart_first(scan.syntax)
                        || !scan.set_opening(self.text.syntax(scan.from)) { continue; }
                }
                ScanAt::Dispatch => {
                    scan.at = match scan.code {
                        SWHITESPACE => ScanAt::Top,
                        SENDCOMMENT if scan.c == u32::from(b'\n') => ScanAt::Top,
                        SCOMMENT_FENCE => { scan.comstyle = ST_COMMENT_STYLE; ScanAt::Comment }
                        SCOMMENT => ScanAt::Comment,
                        _ => return Ok((self.text.dec(scan.from), false)),
                    };
                    continue;
                }
                _ => {
                    if !self.comment_body(&mut scan)? { return Ok((scan.from, false)); }
                    // Count the comment before the update that can stop.
                    scan.count -= 1;
                    scan.at = ScanAt::Top;
                }
            }
            scan.from = self.text.inc(scan.from);
            if let Err(halt) = self.update_forward(scan.from.char).and_then(|()| self.poll()) {
                return Err(scan.stopped(halt));
            }
        }
        Ok((scan.from, true))
    }

    /// The comment's body, stopping on its last delimiter or at ZV.
    #[inline]
    fn comment_body(&self, scan: &mut Scan) -> Motion<bool> {
        let stop = self.zv.char;
        let result = if let Some(saved) = scan.forw.take() {
            self.forw_run(saved, stop, scan.comstyle)
        } else {
            self.forw_comment(scan.from, stop, i64::from(scan.comnested), scan.comstyle, 0)
        };
        let (found, out, _, _) = match result {
            Ok(body) => body,
            Err(halt) => return Err(scan.comment_stopped(halt)),
        };
        scan.from = out;
        Ok(found)
    }

    /// Look for a two-character comment end. `forward-comment` checks
    /// quoting on its first character, `scan-lists` checks the ignore flag.
    #[inline]
    fn paired_end(&self, scan: &mut Scan, syntax: i32, check_quote: bool) -> R<bool> {
        if scan.from.char <= self.begv.char || !comend_second(syntax) || !self.prev_char_comend_first(scan.from)? {
            return Ok(false);
        }
        if !check_quote && !self.options.ignore_comments { return Ok(false); }
        let first = self.text.dec(scan.from);
        if check_quote && self.char_quoted(first)? { return Ok(false); }
        scan.from = first;
        let other = self.text.syntax(first);
        scan.comstyle = comment_style(other, syntax);
        scan.comnested |= nested(other);
        Ok(true)
    }

    fn comments_backward(&mut self, mut scan: Scan) -> Motion<(Pos, bool)> {
        let stop = self.begv.char;
        let mut steps = 0;
        while scan.count < 0 {
            let ended = if scan.at == ScanAt::Decode {
                // A stopped `syntax-ppss` decode starts again.
                scan.at = ScanAt::Top;
                self.back_decode(scan.from, scan.comnested, scan.comstyle)
            } else {
                self.poll_counted(&mut steps)?;
                if scan.from.char <= stop { return Ok((self.begv, false)); }
                scan.from = self.text.dec(scan.from);
                let quoted = self.char_quoted(scan.from)?;
                scan.mark = scan.from;
                let syntax = self.text.syntax(scan.from);
                let mut code = syntax & 0xff;
                scan.set_closing(syntax, code);
                if self.paired_end(&mut scan, syntax, true)? { code = SENDCOMMENT; }
                match code {
                    SCOMMENT_FENCE => {
                        let Some(start) = self.backward_comment_fence(scan.from, stop)? else {
                            return Ok((self.text.inc(scan.from), false));
                        };
                        Ok((true, start))
                    }
                    SWHITESPACE if !quoted => continue,
                    SENDCOMMENT if quoted && self.options.comment_end_can_be_escaped => Ok((false, scan.from)),
                    SENDCOMMENT => self.back_comment(scan.from, stop, scan.comnested, scan.comstyle),
                    _ => return Ok((self.text.inc(scan.from), false)),
                }
            };
            let (found, start) = ended.map_err(|halt| scan.decode_stop(halt))?;
            if found {
                scan.from = start;
                scan.count += 1;
            } else if self.text.char_at(scan.mark) != u32::from(b'\n') {
                // Back past both characters of a paired end.
                if self.text.syntax(scan.mark) & 0xff != SENDCOMMENT { scan.from = self.text.inc(scan.from); }
                return Ok((self.text.inc(scan.from), false));
            }
        }
        Ok((scan.from, true))
    }

    fn backward_comment_fence(&self, mut from: Pos, stop: i64) -> R<Option<Pos>> {
        while from.char > stop {
            self.poll()?;
            from = self.text.dec(from);
            if self.text.syntax(from) & 0xff == SCOMMENT_FENCE && !self.char_quoted(from)? {
                return Ok(Some(from));
            }
        }
        Ok(None)
    }

    /// `Fbackward_prefix_chars`: the new point. It stops at its start only.
    pub(crate) fn backward_prefix_chars(&mut self, point: Pos) -> R<Pos> {
        if point.char <= self.begv.char { return Ok(point); }
        self.setup(point.char, -1)?;
        let mut opoint = point;
        let mut pos = self.text.dec(point);
        while !self.char_quoted(pos)? && {
            let syntax = self.text.syntax(pos);
            syntax & 0xff == SQUOTE || prefix(syntax)
        } {
            // Backward, a poll stops where the scan starts again.
            self.poll()?;
            opoint = pos;
            if pos.char <= self.begv.char { break; }
            pos = self.text.dec(pos);
        }
        Ok(opoint)
    }

    /// `scan_lists`: the position reached, or None between groupings.
    pub(crate) fn scan_lists(&mut self, from0: i64, count: i64, depth: i64, sexpflag: bool) -> Result<Option<i64>, Stopped<Box<Scan>>> {
        let scan = self.start_lists(from0, count, depth)?;
        self.lists(scan, sexpflag)
    }

    /// The start of `scan_lists` from FROM0 with COUNT and DEPTH, after its
    /// setup, which can stop for Lisp before it reads anything.
    pub(crate) fn start_lists(&self, from0: i64, count: i64, depth: i64) -> Result<Scan, Stopped<Box<Scan>>> {
        let from = self.text.pos(from0.clamp(self.begv.char, self.zv.char));
        // A stop here has read nothing: the scan starts again.
        self.setup(from.char, count)?;
        let min_depth = if depth > 0 { 0 } else { depth };
        Ok(Scan { from, count, depth, min_depth, last_good: from0, ..Scan::default() })
    }

    /// `scan_lists` from SCAN: its start after the setup, or where a stop
    /// for Lisp left it.
    pub(crate) fn lists(&mut self, mut scan: Scan, sexpflag: bool) -> Motion<Option<i64>> {
        let symbol = sexpflag && self.options.multibyte_syntax_as_symbol;
        if scan.count > 0 { return self.lists_forward(scan, symbol, sexpflag); }
        if scan.at == ScanAt::Decode {
            let ended = self.back_decode(scan.from, scan.comnested, scan.comstyle);
            scan.back_to_comment(ended)?;
        }
        scan.at = ScanAt::Top;
        while scan.count < 0 {
            // Backward, a poll stops where the scan starts again.
            self.poll().map_err(|halt| scan.stopped(halt))?;
            if scan.from.char <= self.begv.char { return scan.limit(); }
            if self.backward_item(&mut scan, symbol, sexpflag)? { scan.count += 1; }
        }
        Ok(Some(scan.from.char))
    }

    fn lists_forward(&self, mut scan: Scan, symbol: bool, sexpflag: bool) -> Motion<Option<i64>> {
        while scan.count > 0 {
            match scan.at {
                ScanAt::Top | ScanAt::Stepped | ScanAt::Dispatch => {
                    if scan.at == ScanAt::Top {
                        self.pass_list_prefix(&mut scan, sexpflag);
                        if scan.from.char >= self.zv.char { return scan.limit(); }
                        self.update_list(&scan)?;
                        scan.read_head(self.text, symbol);
                        scan.from = self.text.inc(scan.from);
                        self.update_list(&scan)?;
                    }
                    if scan.at == ScanAt::Stepped && self.list_opener(&mut scan) {
                        scan.at = ScanAt::Dispatch;
                        scan.from = self.text.inc(scan.from);
                        self.update_list(&scan)?;
                    }
                    self.dispatch_list(&mut scan, sexpflag)?;
                }
                ScanAt::Symbol => self.forward_symbol(&mut scan, symbol)?,
                ScanAt::Comment => {
                    if scan.forw.is_none() { self.update_list(&scan)?; }
                    if self.comment_body(&mut scan)? {
                        scan.at = ScanAt::Top;
                        scan.from = self.text.inc(scan.from);
                        self.update_list(&scan)?;
                    } else {
                        if scan.depth != 0 { return Err(scan.unbalanced().into()); }
                        scan.done();
                    }
                }
                ScanAt::String | ScanAt::Decode => self.forward_string(&mut scan, symbol, sexpflag)?,
            }
        }
        Ok(Some(scan.from.char))
    }

    /// Keep the resume label at the next operation, including stops before
    /// reading a character at Top, Symbol or String.
    #[inline]
    fn update_list(&self, scan: &Scan) -> Motion<()> {
        self.update_forward(scan.from.char).and_then(|()| self.poll()).map_err(|halt| scan.stopped(halt))
    }

    #[inline]
    fn pass_list_prefix(&self, scan: &mut Scan, sexpflag: bool) {
        let words = scan.depth != 0 || !sexpflag;
        let passed = self.text.pass(scan.from, self.plain_limit(self.zv.char), |_, s| top_plain(s, words));
        if passed.last.is_some() {
            scan.note_floor(passed.to.char - 1);
            scan.from = passed.to;
        }
    }

    #[inline]
    fn list_opener(&self, scan: &mut Scan) -> bool {
        if scan.from.char >= self.zv.char || !comstart_first(scan.syntax) { return false; }
        scan.c = self.text.char_at(scan.from);
        let other = self.text.syntax(scan.from);
        self.options.ignore_comments && scan.set_opening(other)
    }

    #[inline]
    fn dispatch_list(&self, scan: &mut Scan, sexpflag: bool) -> R<()> {
        scan.at = ScanAt::Top;
        let counted = match token(scan.syntax, scan.code) {
            kind @ (Token::Escape | Token::Word) => {
                if kind == Token::Escape {
                    if scan.from.char == self.zv.char { return Err(scan.unbalanced()); }
                    scan.from = self.text.inc(scan.from);
                }
                if scan.depth == 0 && sexpflag { scan.at = ScanAt::Symbol; }
                false
            }
            kind @ (Token::CommentFence | Token::Comment) => {
                if kind == Token::CommentFence { scan.comstyle = ST_COMMENT_STYLE; }
                if self.options.ignore_comments { scan.at = ScanAt::Comment; }
                false
            }
            Token::Math if sexpflag => {
                if scan.from.char != self.zv.char && scan.c == self.text.char_at(scan.from) {
                    scan.from = self.text.inc(scan.from);
                }
                scan.math()?
            }
            Token::Open => scan.enter(),
            Token::Close => scan.leave()?,
            Token::String | Token::StringFence => {
                scan.c = self.text.char_at(self.text.dec(scan.from));
                scan.at = ScanAt::String;
                false
            }
            _ => false,
        };
        if counted { scan.done(); }
        Ok(())
    }

    #[inline]
    fn forward_symbol(&self, scan: &mut Scan, symbol: bool) -> Motion<()> {
        while scan.from.char < self.zv.char {
            self.update_list(scan)?;
            match symbol_part(self.class(scan.from, symbol)) {
                Part::Escape => {
                    scan.from = self.text.inc(scan.from);
                    if scan.from.char == self.zv.char { return Err(scan.unbalanced().into()); }
                }
                Part::Body => {}
                Part::End => break,
            }
            scan.from = self.text.inc(scan.from);
        }
        scan.done();
        Ok(())
    }

    #[inline]
    fn forward_string(&self, scan: &mut Scan, symbol: bool, sexpflag: bool) -> Motion<()> {
        scan.at = ScanAt::String;
        loop {
            if scan.from.char >= self.zv.char { return Err(scan.unbalanced().into()); }
            self.update_list(scan)?;
            let (ch, syntax) = self.text.read(scan.from);
            match string_part(ch, class_of(ch, syntax, symbol), scan.c, scan.code != SSTRING) {
                Part::End => break,
                Part::Escape => scan.from = self.text.inc(scan.from),
                Part::Body => {}
            }
            scan.from = self.text.inc(scan.from);
        }
        scan.from = self.text.inc(scan.from);
        scan.at = ScanAt::Top;
        if scan.depth == 0 && sexpflag { scan.done(); }
        Ok(())
    }

    /// Whether this backward step completes a list or sexp.
    #[inline]
    fn backward_item(&mut self, scan: &mut Scan, symbol: bool, sexpflag: bool) -> Motion<bool> {
        scan.from = self.text.dec(scan.from);
        let (ch, syntax) = self.text.read(scan.from);
        let mut code = class_of(ch, syntax, symbol);
        if scan.depth == scan.min_depth { scan.last_good = scan.from.char; }
        if code == SENDCOMMENT || comend_second(syntax) {
            scan.set_closing(syntax, code);
            if self.paired_end(scan, syntax, false)? { code = SENDCOMMENT; }
        }
        if code != SENDCOMMENT && self.char_quoted(scan.from)? {
            scan.from = self.text.dec(scan.from);
            code = SWORD;
        } else if prefix(syntax) {
            return Ok(false);
        }
        Ok(match code {
            SWORD | SSYMBOL | SESCAPE | SCHARQUOTE if scan.depth == 0 && sexpflag => {
                self.backward_symbol(scan, symbol)?;
                true
            }
            SMATH if sexpflag => {
                if scan.from.char > self.begv.char {
                    let before = self.text.dec(scan.from);
                    if ch == self.text.char_at(before) { scan.from = before; }
                }
                scan.math()?
            }
            SCLOSE => scan.enter(),
            SOPEN => scan.leave()?,
            SENDCOMMENT if self.options.ignore_comments => {
                let ended = self.back_comment(scan.from, self.begv.char, scan.comnested, scan.comstyle);
                scan.back_to_comment(ended)?;
                false
            }
            SCOMMENT_FENCE | SSTRING_FENCE | SSTRING => {
                self.backward_string(scan, symbol, ch, code)?;
                code != SCOMMENT_FENCE && scan.depth == 0 && sexpflag
            }
            _ => false,
        })
    }

    #[inline]
    fn backward_symbol(&self, scan: &mut Scan, symbol: bool) -> R<()> {
        while scan.from.char > self.begv.char {
            self.poll()?;
            let before = self.text.dec(scan.from);
            if self.class(before, symbol) == SENDCOMMENT { break; }
            if self.char_quoted(before)? {
                scan.from = before;
            } else if !matches!(self.class(before, symbol), SWORD | SSYMBOL | SQUOTE) {
                break;
            }
            scan.from = self.text.dec(scan.from);
        }
        Ok(())
    }

    #[inline]
    fn backward_string(&self, scan: &mut Scan, symbol: bool, ch: u32, code: i32) -> R<()> {
        loop {
            self.poll()?;
            if scan.from.char == self.begv.char { return Err(scan.unbalanced()); }
            scan.from = self.text.dec(scan.from);
            if !self.char_quoted(scan.from)? && (code != SSTRING || self.text.char_at(scan.from) == ch)
                && self.class(scan.from, symbol) == code {
                return Ok(());
            }
        }
    }
}

impl Scan {
    fn unbalanced(&self) -> Halt {
        Halt::ScanError("Unbalanced parentheses", self.last_good, self.from.char)
    }

    fn limit(&self) -> Motion<Option<i64>> {
        if self.depth == 0 { Ok(None) } else { Err(self.unbalanced().into()) }
    }

    fn note_floor(&mut self, position: i64) {
        if self.depth == self.min_depth {
            self.last_good = position;
            self.assigned = Some(position);
        }
    }

    #[inline]
    fn read_head(&mut self, text: &impl Text, symbol: bool) {
        (self.c, self.syntax) = text.read(self.from);
        self.code = class_of(self.c, self.syntax, symbol);
        self.comnested = nested(self.syntax);
        self.comstyle = comment_style(self.syntax, 0);
        self.note_floor(self.from.char);
        self.at = ScanAt::Stepped;
    }

    fn done(&mut self) {
        self.count -= 1;
        self.at = ScanAt::Top;
    }

    fn enter(&mut self) -> bool {
        self.depth += 1;
        self.depth == 0
    }

    fn leave(&mut self) -> R<bool> {
        self.depth -= 1;
        self.low = self.low.min(self.depth);
        if self.depth != 0 && self.depth < self.min_depth {
            return Err(Halt::ScanError("Containing expression ends prematurely", self.last_good, self.from.char));
        }
        Ok(self.depth == 0)
    }

    fn math(&mut self) -> R<bool> {
        self.mathexit = !self.mathexit;
        if self.mathexit { Ok(self.enter()) } else { self.leave() }
    }

    /// A backward list scan keeps its nesting and comment delimiter while
    /// `syntax-ppss` runs. An interrupted decode starts again at FROM.
    fn back_to_comment(&mut self, ended: R<(bool, Pos)>) -> Motion<()> {
        let (found, start) = ended.map_err(|halt| Stopped {
            suspended: matches!(halt, Halt::Ppss(_)).then(|| Box::new(Self {
                at: ScanAt::Decode, from: self.from, count: self.count, depth: self.depth,
                min_depth: self.min_depth, mathexit: self.mathexit, last_good: self.last_good,
                comnested: self.comnested, comstyle: self.comstyle, ..Self::default()
            })),
            halt,
        })?;
        if found { self.from = start; }
        Ok(())
    }
}
