//! Delimiters, quoting and nesting in GNU's forward and backward comment scans.
use super::{
    CommentOrigin, Forw, ForwAt, Pos, R, SCHARQUOTE, SCOMMENT, SCOMMENT_FENCE, SENDCOMMENT,
    SESCAPE, SMAX, SOPEN, SSTRING, SSTRING_FENCE, ST_COMMENT_STYLE, ST_STRING_STYLE,
    Scanner, Text, comend_first, comend_second, comment_plain, comment_style, comstart_first,
    comstart_second, nested,
};

pub(super) enum Forward {
    Advance(ForwAt),
    Found,
    Limit(i32),
}

impl Forw {
    /// Skip ordinary characters up to the last one before a property stop.
    #[inline]
    pub(super) fn read<T: Text>(&mut self, scanner: &Scanner<'_, T>, stop: i64, style: i32) -> Forward {
        let passed = scanner.text.pass(self.from, scanner.plain_limit(stop), |_, syntax| comment_plain(syntax));
        if let Some(last) = passed.last {
            self.syntax = last;
            self.code = last & 0xff;
            self.from = passed.to;
        }
        if self.from.char == stop {
            let pending = matches!(self.code, SESCAPE | SCHARQUOTE) || comend_first(self.syntax)
                || self.nesting > 0 && comstart_first(self.syntax);
            return Forward::Limit(if pending { self.syntax } else { SMAX });
        }
        self.prev_syntax = self.syntax;
        self.syntax = scanner.text.syntax(self.from);
        self.code = self.syntax & 0xff;
        let escapes = scanner.options.comment_end_can_be_escaped;
        if self.code == SENDCOMMENT && comment_style(self.syntax, 0) == style
            && self.ends_nesting() && !(escapes && matches!(self.prev_syntax & 0xff, SESCAPE | SCHARQUOTE))
        {
            return Forward::Found;
        }
        if self.code == SCOMMENT_FENCE && style == ST_COMMENT_STYLE { return Forward::Found; }
        if self.nesting > 0 && self.code == SCOMMENT && nested(self.syntax) && comment_style(self.syntax, 0) == style {
            self.nesting += 1;
        }
        let quoted = escapes && matches!(self.code, SESCAPE | SCHARQUOTE);
        Forward::Advance(if quoted { ForwAt::EscapeSkipped } else { ForwAt::Incomment })
    }

    /// GNU counts the nested end before consulting the escape flag.
    fn ends_nesting(&mut self) -> bool {
        if !nested(self.syntax) { return self.nesting < 0; }
        if self.nesting <= 0 { return false; }
        self.nesting -= 1;
        self.nesting == 0
    }

    #[inline]
    pub(super) fn check_end(&mut self, text: &impl Text, stop: i64, style: i32) -> Option<Forward> {
        if self.from.char < stop && comend_first(self.syntax) {
            let other = text.syntax(self.from);
            let paired = if nested(self.syntax) || nested(other) { self.nesting > 0 } else { self.nesting < 0 };
            if paired && comend_second(other) && comment_style(self.syntax, other) == style {
                self.syntax = SMAX;
                self.nesting -= 1;
                if self.nesting <= 0 { return Some(Forward::Found); }
                return Some(Forward::Advance(ForwAt::NestedChecks));
            }
        }
        self.check_nesting(text, stop, style)
    }

    #[inline]
    pub(super) fn check_nesting(&mut self, text: &impl Text, stop: i64, style: i32) -> Option<Forward> {
        if self.nesting > 0 && self.from.char < stop && comstart_first(self.syntax) {
            let other = text.syntax(self.from);
            if comment_style(other, self.syntax) == style && comstart_second(other)
                && (nested(self.syntax) || nested(other))
            {
                self.syntax = SMAX;
                self.nesting += 1;
                return Some(Forward::Advance(ForwAt::Read));
            }
        }
        None
    }
}

pub(super) struct Backward {
    nested: bool,
    style: i32,
    syntax: i32,
    nesting: i64,
    pub(super) start: Option<Pos>,
    string: Option<i32>,
    ambiguous: bool,
}

pub(super) enum Walk { More, Stop, Found, Decode }

impl Backward {
    pub(super) fn new(nested: bool, style: i32) -> Self {
        Self { nested, style, syntax: 0, nesting: 1, start: None, string: None, ambiguous: false }
    }

    /// A character in two adjacent potential delimiters needs a forward
    /// decode. Until then keep only the syntax immediately to its right.
    #[inline]
    pub(super) fn step<T: Text>(&mut self, scanner: &Scanner<'_, T>, from: Pos, stop: i64) -> R<Walk> {
        let previous = self.syntax;
        let ch = scanner.text.char_at(from).cast_signed();
        let syntax = scanner.text.syntax(from);
        self.syntax = syntax;
        let mut code = syntax & 0xff;
        let opener = comstart_first(syntax) && comstart_second(previous)
            && self.style == comment_style(previous, syntax)
            && (nested(previous) || nested(syntax)) == self.nested;
        let mut closer = comend_first(syntax) && comend_second(previous);
        let starts = opener || code == SCOMMENT;
        if from.char > stop && (closer || starts) {
            let left = scanner.text.syntax(scanner.text.dec(from));
            if ((starts || self.nested) && comend_second(syntax) && comend_first(left))
                || ((closer || self.nested) && comstart_second(syntax)
                    && self.style == comment_style(syntax, previous) && comstart_first(left))
            {
                return Ok(Walk::Decode);
            }
        }
        if opener && self.start.is_none() { closer = false; }
        if closer {
            code = SENDCOMMENT;
        } else if opener {
            code = SCOMMENT;
        } else if code == SCOMMENT && (self.style != comment_style(syntax, 0) || nested(syntax) != self.nested) {
            return Ok(Walk::More);
        }
        if (scanner.options.comment_end_can_be_escaped || code != SENDCOMMENT) && scanner.char_quoted(from)? {
            return Ok(Walk::More);
        }
        Ok(match code {
            SSTRING_FENCE => self.quote(ST_STRING_STYLE),
            SCOMMENT_FENCE => self.quote(ST_COMMENT_STYLE),
            SSTRING => self.quote(ch),
            SCOMMENT => self.open(from),
            SENDCOMMENT => self.close(closer && nested(previous), ch),
            SOPEN if scanner.options.comment_start == CommentOrigin::Defun
                && (from.char == stop || scanner.text.char_at(scanner.text.dec(from)) == u32::from(b'\n')) => Walk::Stop,
            _ => Walk::More,
        })
    }

    fn quote(&mut self, delimiter: i32) -> Walk {
        match self.string {
            None => self.string = Some(delimiter),
            Some(open) if open == delimiter => self.string = None,
            Some(_) => self.ambiguous = true,
        }
        Walk::More
    }

    fn open(&mut self, from: Pos) -> Walk {
        if self.string.is_some() || self.ambiguous { return Walk::Decode; }
        if self.nested {
            self.nesting -= 1;
            if self.nesting <= 0 { return Walk::Found; }
        } else {
            self.start = Some(from);
        }
        Walk::More
    }

    fn close(&mut self, second_nested: bool, ch: i32) -> Walk {
        if comment_style(self.syntax, 0) == self.style && (second_nested || nested(self.syntax)) == self.nested {
            if !self.nested { return Walk::Stop; }
            self.nesting += 1;
        } else if self.start.is_some() || ch != i32::from(b'\n') {
            self.ambiguous = true;
        }
        Walk::More
    }
}
