//! GNU Lisp lists at the `parse-partial-sexp` boundary.
use super::{Fault, Leaf, ParseState, Value, scan, syntax_word};

impl Leaf<'_> {
    /// Fcar and Fcdr together.
    fn syntax_car_cdr(&self, v: Value) -> std::result::Result<(Value, Value), Fault> {
        if v == Value::NIL { return Ok((Value::NIL, Value::NIL)); }
        self.pair(v).ok_or_else(|| Fault::Wrong("listp", v))
    }
    /// `internalize_parse_state`.
    pub(super) fn internalize_parse_state(&self, external: Value) -> std::result::Result<ParseState, Fault> {
        let mut state = ParseState::default();
        if external == Value::NIL { return Ok(state); }
        let mut rest = external;
        let mut next = |leaf: &Self, skip: usize| -> std::result::Result<Value, Fault> {
            for _ in 0..skip { rest = leaf.syntax_car_cdr(rest)?.1; }
            Ok(leaf.syntax_car_cdr(rest)?.0)
        };
        let fixnum = Value::integer_value;
        state.depth = fixnum(next(self, 0)?).unwrap_or(0);
        let instring = next(self, 3)?;
        state.instring = if instring == Value::NIL { -1 } else {
            fixnum(instring).filter(|c| (0..=i64::from(crate::lstring::MAX_CHAR)).contains(c))
                .map_or(scan::ST_STRING_STYLE, syntax_word)
        };
        let incomment = next(self, 1)?;
        state.incomment = if incomment == Value::NIL { 0 } else { fixnum(incomment).unwrap_or(-1) };
        state.quoted = next(self, 1)? != Value::NIL;
        let comstyle = next(self, 2)?;
        state.comstyle = if comstyle == Value::NIL { 0 } else {
            fixnum(comstyle).filter(|s| (0..=i64::from(scan::ST_COMMENT_STYLE)).contains(s))
                .map_or(scan::ST_COMMENT_STYLE, syntax_word)
        };
        state.comstr_start = fixnum(next(self, 1)?).unwrap_or(-1);
        let mut levels = next(self, 1)?;
        while levels != Value::NIL {
            let (start, tail) = self.syntax_car_cdr(levels)?;
            state.levelstarts.push(fixnum(start));
            levels = tail;
        }
        let prev = next(self, 1)?;
        state.prev_syntax = fixnum(prev).map_or(scan::SMAX, syntax_word);
        Ok(state)
    }
    /// `Fparse_partial_sexp`'s value.
    pub(super) fn externalize_parse_state(&mut self, state: &ParseState) -> Value {
        let int = Value::expect_fixnum;
        let opt = |n: i64| if n < 0 { Value::NIL } else { int(n) };
        let mut levels = Value::NIL;
        for start in state.levelstarts.iter().rev() { levels = self.cons(int(start.unwrap_or(-1)), levels); }
        let syntax_table = self.vm.syntax_table_symbol();
        let items = [
            int(state.depth),
            opt(state.prevlevelstart),
            opt(state.thislevelstart),
            match state.instring { -1 => Value::NIL, scan::ST_STRING_STYLE => Value::TRUE, c => int(i64::from(c)) },
            match state.incomment { 0 => Value::NIL, n if n < 0 => Value::TRUE, n => int(n) },
            if state.quoted { Value::TRUE } else { Value::NIL },
            int(state.mindepth),
            match state.comstyle { 0 => Value::NIL, scan::ST_COMMENT_STYLE => syntax_table, s => int(i64::from(s)) },
            if state.incomment != 0 || state.instring >= 0 { int(state.comstr_start) } else { Value::NIL },
            levels,
            if state.prev_syntax == scan::SMAX { Value::NIL } else { int(i64::from(state.prev_syntax)) },
        ];
        items.iter().rev().fold(Value::NIL, |tail, &item| self.cons(item, tail))
    }
}
