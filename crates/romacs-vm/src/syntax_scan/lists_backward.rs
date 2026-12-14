//! Tracked backward leaf reading for `SyntaxIndex` (`crate::syntax_index::backward`).
//!
//! Runs backward `scan_lists` toward a leaf boundary `target > begv`, tracking
//! `low`, `assigned`, and the [`BwdBoundary`] precondition needed at `target - 1`
//! so clean leaves can be summarized and composed right-to-left in the B-tree.

use super::super::{
    class_of, comend_first, comend_second, comment_style, comstart_first, comstart_second, nested,
    prefix, Halt, Pos, R, SCHARQUOTE, SCLOSE, SCOMMENT, SCOMMENT_FENCE, SENDCOMMENT, SESCAPE,
    SMATH, SOPEN, SQUOTE, SSTRING, SSTRING_FENCE, SSYMBOL, SWORD, ST_COMMENT_STYLE,
    ST_STRING_STYLE, Scan, ScanAt, Scanner, Stopped, Text,
};
use crate::syntax_summary::lists::backward::{BwdBoundary, BwdLeafStep, LocalBoundary};

enum BwdSexp {
    Reached,
    End,
    Done,
}

struct LeafCommentState {
    string_style: i32,
    string_lossage: bool,
    comment_lossage: bool,
    other_comstart: bool,
    comstart_pos: Option<Pos>,
    nesting: i64,
    syntax: i32,
}

impl Default for LeafCommentState {
    fn default() -> Self {
        Self {
            string_style: -1,
            string_lossage: false,
            comment_lossage: false,
            other_comstart: false,
            comstart_pos: None,
            nesting: 1,
            syntax: 0,
        }
    }
}

enum LeafCommentResult {
    Resolved(bool, Pos, BwdBoundary),
    NeedTopLevel(Pos),
    Fallback,
}

enum CommentStep {
    Continue,
    Bail,
    Finish(Option<Pos>, BwdBoundary),
    NestedFound(Pos),
}

impl<T: Text> Scanner<'_, T> {
    /// Whether `before` and `after` (syntaxes around a leaf cut) avoid
    /// splitting a two-character comment ender (`comend_first` + `comend_second`).
    pub(crate) fn bwd_cut_safe(before: i32, after: i32) -> bool {
        !(comend_first(before) && comend_second(after))
    }

    /// Whether `'\n'` has `SENDCOMMENT` syntax in the buffer's base syntax table.
    pub(crate) fn has_newline_sendcomment(&self) -> bool {
        (self.text.table_syntax('\n' as u32) & 0xff) == SENDCOMMENT
    }

    /// First offset `at` in `nominal..=hi` (`0 < at < total`) immediately after
    /// an unquoted non-nested `SENDCOMMENT` newline with no 2-char comment flags,
    /// scanning ASCII chunks with `Text::pass` to avoid per-char rope lookups.
    #[expect(clippy::cast_possible_wrap, clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "validated buffer offsets fit in positive i64 and usize")]
    pub(crate) fn find_line_end_cut(&self, nominal: usize, hi: usize, total: usize) -> Option<usize> {
        let start = nominal.max(1);
        let limit = hi.min(total.saturating_sub(1));
        if start > limit { return None; }
        let mut p = self.text.pos(start as i64);
        let lim = limit as i64;
        while p.char <= lim {
            let passed = self.text.pass(p, lim + 1, |b, _| b != b'\n');
            p = passed.to;
            if p.char > lim { return None; }
            if self.text.char_at(p) == '\n' as u32 {
                let s1 = self.text.syntax(p);
                let plain_nl = (s1 & 0xff) == SENDCOMMENT
                    && !nested(s1)
                    && !comend_first(s1)
                    && !comstart_first(s1)
                    && !comstart_second(s1);
                if plain_nl && (p.char < 2 || !matches!(self.text.syntax(self.text.dec(p)) & 0xff, SESCAPE | SCHARQUOTE)) {
                    return Some(p.char as usize);
                }
            }
            p = self.text.inc(p);
        }
        None
    }

    /// Whether 1-based position `pos_at` satisfies local `boundary` for backward
    /// list summaries (`pos_at <= begv` always satisfies every boundary).
    pub(crate) fn satisfies_bwd_boundary(
        &self,
        pos_at: i64,
        boundary: LocalBoundary,
        multibyte_symbol: bool,
    ) -> bool {
        if pos_at <= self.begv.char { return true; }
        let p1 = self.text.pos(pos_at - 1);
        let (c1, s1) = self.text.read(p1);
        let code1 = s1 & 0xff;
        if matches!(code1, SESCAPE | SCHARQUOTE | SMATH) { return false; }
        if comend_first(s1) && pos_at < self.zv.char && comend_second(self.text.syntax(self.text.pos(pos_at))) {
            return false;
        }
        let unquoted = || {
            pos_at - 1 <= self.begv.char
                || !matches!(self.text.syntax(self.text.dec(p1)) & 0xff, SESCAPE | SCHARQUOTE)
        };
        match boundary {
            LocalBoundary::Safe => true,
            LocalBoundary::NoSymbol => {
                !matches!(class_of(c1, s1, multibyte_symbol), SWORD | SSYMBOL | SQUOTE) && unquoted()
            }
            LocalBoundary::Newline => {
                c1 == '\n' as u32
                    && !matches!(class_of(c1, s1, multibyte_symbol), SWORD | SSYMBOL | SQUOTE)
                    && unquoted()
            }
            LocalBoundary::SendCommentNewline(style) => {
                c1 == '\n' as u32
                    && code1 == SENDCOMMENT
                    && comment_style(s1, 0) == style
                    && !nested(s1)
                    && !comend_first(s1)
                    && !comstart_first(s1)
                    && !comstart_second(s1)
                    && unquoted()
            }
        }
    }

    /// Run backward `scan_lists` from `scan` toward leaf boundary `target`
    /// (`target > self.begv.char`), stopping at `ScanAt::Top` once
    /// `from.char <= target`.
    pub(crate) fn lists_backward_leaf(
        &mut self,
        scan: Scan,
        sexpflag: bool,
        target: i64,
    ) -> Result<BwdLeafStep, Stopped<Box<Scan>>> {
        let mut s = scan;
        let stop = self.begv.char;
        let symbol = sexpflag && self.options.multibyte_syntax_as_symbol;
        let mut req = Some(BwdBoundary::SAFE);
        if s.at == ScanAt::Decode {
            req = None;
            let (found, start) = self.back_decode(s.from, s.comnested, s.comstyle, None)
                .map_err(|halt| Stopped { suspended: matches!(halt, Halt::Ppss(_)).then(|| Box::new(s)), halt })?;
            if found { s.from = start; }
            s.at = ScanAt::Top;
        }
        while s.count < 0 {
            match self.bwd_leaf_sexp(&mut s, sexpflag, symbol, (stop, target), &mut req)? {
                BwdSexp::Reached => {
                    return Ok(BwdLeafStep::Reached { scan: s, boundary: req.filter(|_| s.from.char == target) });
                }
                BwdSexp::End => {
                    if s.depth != 0 { return Err(Halt::ScanError("Unbalanced parentheses", s.last_good, s.from.char).into()); }
                    return Ok(BwdLeafStep::Done(None));
                }
                BwdSexp::Done => s.count += 1,
            }
        }
        Ok(BwdLeafStep::Done(Some(s.from.char)))
    }

    fn bwd_leaf_sexp(
        &mut self,
        s: &mut Scan,
        sexpflag: bool,
        symbol: bool,
        (stop, target): (i64, i64),
        req: &mut Option<BwdBoundary>,
    ) -> Result<BwdSexp, Stopped<Box<Scan>>> {
        loop {
            if let Err(halt) = self.poll() {
                return Err(Stopped { halt, suspended: Some(Box::new(*s)) });
            }
            if s.from.char <= target { return Ok(BwdSexp::Reached); }
            if s.from.char <= stop { return Ok(BwdSexp::End); }
            s.from = self.text.dec(s.from);
            let (c, syntax) = self.text.read(s.from);
            let mut code = class_of(c, syntax, symbol);
            if s.depth == s.min_depth { (s.last_good, s.assigned) = (s.from.char, Some(s.from.char)); }
            let (mut comstyle, mut comnested) = (if code == SENDCOMMENT { comment_style(syntax, 0) } else { 0 }, nested(syntax));
            if s.from.char > stop && comend_second(syntax) && self.prev_char_comend_first(s.from)? && self.options.ignore_comments {
                s.from = self.text.dec(s.from);
                if s.from.char < target { *req = None; }
                code = SENDCOMMENT;
                let other = self.text.syntax(s.from);
                comstyle = comment_style(other, syntax);
                comnested |= nested(other);
            }
            if code != SENDCOMMENT && self.char_quoted(s.from)? {
                s.from = self.text.dec(s.from);
                if s.from.char < target { *req = None; }
                code = SWORD;
            } else if prefix(syntax) {
                continue;
            }
            if self.bwd_leaf_dispatch(s, (c, code, comstyle, comnested), (sexpflag, symbol), (stop, target), req)? {
                return Ok(BwdSexp::Done);
            }
        }
    }

    fn bwd_leaf_dispatch(
        &mut self,
        s: &mut Scan,
        (c, code, comstyle, comnested): (u32, i32, i32, bool),
        (sexpflag, symbol): (bool, bool),
        (stop, target): (i64, i64),
        req: &mut Option<BwdBoundary>,
    ) -> Result<bool, Stopped<Box<Scan>>> {
        let mut open = false;
        match code {
            SWORD | SSYMBOL | SESCAPE | SCHARQUOTE => {
                if s.depth != 0 || !sexpflag { return Ok(false); }
                return Ok(self.bwd_leaf_symbol(s, symbol, (stop, target), req)?);
            }
            SMATH => {
                if !sexpflag { return Ok(false); }
                if s.from.char == target { *req = None; }
                if s.from.char > self.begv.char {
                    let temp = self.text.dec(s.from);
                    if s.from.char != stop && c == self.text.char_at(temp) { s.from = temp; }
                }
                if s.mathexit { s.mathexit = false; open = true; }
                else { s.mathexit = true; s.depth += 1; if s.depth == 0 { return Ok(true); } }
            }
            SCLOSE => { s.depth += 1; if s.depth == 0 { return Ok(true); } }
            SOPEN => open = true,
            SENDCOMMENT => {
                if !self.options.ignore_comments { return Ok(false); }
                self.bwd_leaf_comment(s, comnested, comstyle, (stop, target), req)?;
            }
            SCOMMENT_FENCE | SSTRING_FENCE | SSTRING => {
                return Ok(self.bwd_leaf_string(s, (c, code), (sexpflag, symbol), (stop, target), req)?);
            }
            _ => {}
        }
        if open {
            s.depth -= 1;
            s.low = s.low.min(s.depth);
            if s.depth == 0 { return Ok(true); }
            if s.depth < s.min_depth {
                return Err(Halt::ScanError("Containing expression ends prematurely", s.last_good, s.from.char).into());
            }
        }
        Ok(false)
    }

    fn bwd_leaf_symbol(
        &mut self,
        s: &mut Scan,
        symbol: bool,
        (stop, target): (i64, i64),
        req: &mut Option<BwdBoundary>,
    ) -> R<bool> {
        while s.from.char > stop {
            self.poll()?;
            let mut temp = self.text.dec(s.from);
            let at_edge = s.from.char == target;
            if self.class(temp, symbol) == SENDCOMMENT {
                if at_edge { *req = req.and_then(|r| r.merge(BwdBoundary::NO_SYMBOL)); }
                return Ok(true);
            }
            let quoted = self.char_quoted(temp)?;
            if quoted {
                s.from = self.text.dec(s.from);
                temp = self.text.dec(temp);
            }
            if !quoted && !matches!(self.class(temp, symbol), SWORD | SSYMBOL | SQUOTE) {
                if at_edge { *req = req.and_then(|r| r.merge(BwdBoundary::NO_SYMBOL)); }
                return Ok(true);
            }
            s.from = self.text.dec(s.from);
            if s.from.char < target { *req = None; }
        }
        Ok(true)
    }

    fn bwd_leaf_string(
        &mut self,
        s: &mut Scan,
        (c, code): (u32, i32),
        (sexpflag, symbol): (bool, bool),
        (stop, target): (i64, i64),
        req: &mut Option<BwdBoundary>,
    ) -> R<bool> {
        loop {
            self.poll()?;
            if s.from.char == stop { return Err(Halt::ScanError("Unbalanced parentheses", s.last_good, s.from.char)); }
            s.from = self.text.dec(s.from);
            if s.from.char < target { *req = None; }
            if !self.char_quoted(s.from)? && (code != SSTRING || self.text.char_at(s.from) == c)
                && self.class(s.from, symbol) == code
            {
                break;
            }
        }
        Ok(code != SCOMMENT_FENCE && s.depth == 0 && sexpflag)
    }

    fn bwd_leaf_comment(
        &mut self,
        s: &mut Scan,
        comnested: bool,
        comstyle: i32,
        (stop, target): (i64, i64),
        req: &mut Option<BwdBoundary>,
    ) -> Result<(), Stopped<Box<Scan>>> {
        let mut expected_top = None;
        if req.is_some() {
            match self.back_comment_in_leaf(s.from, target, comnested, comstyle)? {
                LeafCommentResult::Resolved(found, start, bound) => {
                    if found { s.from = start; }
                    *req = req.and_then(|r| r.merge(bound));
                    return Ok(());
                }
                LeafCommentResult::NeedTopLevel(pos) => expected_top = Some(pos),
                LeafCommentResult::Fallback => {}
            }
        }
        let (found, start) = self.back_comment(s.from, stop, comnested, comstyle).map_err(|halt| Stopped {
            suspended: matches!(halt, Halt::Ppss(_)).then(|| Box::new(Scan {
                at: ScanAt::Decode, comnested, comstyle, ..*s
            })),
            halt,
        })?;
        if found { s.from = start; }
        if expected_top.is_some_and(|cand| found && start == cand) {
            *req = req.and_then(|r| r.merge(BwdBoundary::TOP_LEVEL));
        } else {
            *req = None;
        }
        Ok(())
    }

    fn back_comment_in_leaf(
        &mut self,
        comment_end: Pos,
        target: i64,
        comnested: bool,
        comstyle: i32,
    ) -> R<LeafCommentResult> {
        let mut from = comment_end;
        let mut st = LeafCommentState::default();
        let mut steps = 0u32;
        while from.char > target {
            self.poll_counted(&mut steps)?;
            from = self.text.dec(from);
            match self.step_leaf_comment(&mut st, from, target, comnested, comstyle)? {
                CommentStep::Continue => {}
                CommentStep::Bail => return Ok(LeafCommentResult::Fallback),
                CommentStep::Finish(pos, bound) => return self.finish_leaf_comment(comment_end, pos, bound),
                CommentStep::NestedFound(pos) => {
                    return Ok(LeafCommentResult::Resolved(pos.char != comment_end.char, pos, BwdBoundary::SAFE));
                }
            }
        }
        if !comnested && self.satisfies_bwd_boundary(target, LocalBoundary::SendCommentNewline(comstyle), false) {
            return self.finish_leaf_comment(comment_end, st.comstart_pos, BwdBoundary::send_comment_newline(comstyle));
        }
        if !comnested
            && (self.options.comment_use_syntax_ppss || !self.options.open_paren_in_column_0_is_defun_start)
            && let Some(pos) = st.comstart_pos
            && st.string_style == -1
            && !st.string_lossage
            && !st.comment_lossage
            && !st.other_comstart
        {
            return Ok(LeafCommentResult::NeedTopLevel(pos));
        }
        Ok(LeafCommentResult::Fallback)
    }

    fn step_leaf_comment(
        &self,
        st: &mut LeafCommentState,
        from: Pos,
        target: i64,
        comnested: bool,
        comstyle: i32,
    ) -> R<CommentStep> {
        let prev_syntax = st.syntax;
        let (raw_c, syntax) = self.text.read(from);
        #[expect(clippy::cast_possible_wrap, reason = "Emacs character codes fit in positive i32")]
        let c = raw_c as i32;
        st.syntax = syntax;
        let mut code = syntax & 0xff;
        let com2start = comstart_first(syntax) && comstart_second(prev_syntax)
            && comstyle == comment_style(prev_syntax, syntax)
            && (nested(prev_syntax) || nested(syntax)) == comnested;
        let mut com2end = comend_first(syntax) && comend_second(prev_syntax);
        let is_comstart = com2start || code == SCOMMENT;
        if com2end || is_comstart {
            if from.char == target { return Ok(CommentStep::Bail); }
            let next_syntax = self.text.syntax(self.text.dec(from));
            if ((is_comstart || comnested) && comend_second(syntax) && comend_first(next_syntax))
                || ((com2end || comnested) && comstart_second(syntax)
                    && comstyle == comment_style(syntax, prev_syntax) && comstart_first(next_syntax))
            {
                return Ok(CommentStep::Bail);
            }
        }
        if com2start && st.comstart_pos.is_none() { com2end = false; }
        if !com2start && comstart_first(syntax) && comstart_second(prev_syntax) {
            st.other_comstart = true;
        }
        if com2end { code = SENDCOMMENT; }
        else if com2start { code = SCOMMENT; }
        else if code == SCOMMENT && (comstyle != comment_style(syntax, 0) || nested(syntax) != comnested) {
            st.other_comstart = true;
            return Ok(CommentStep::Continue);
        }
        if (self.options.comment_end_can_be_escaped || code != SENDCOMMENT) && self.char_quoted(from)? {
            return Ok(if from.char == target { CommentStep::Bail } else { CommentStep::Continue });
        }
        Ok(self.apply_leaf_comment_code(st, (from, target), (c, code, syntax, prev_syntax), (com2end, comnested, comstyle)))
    }

    fn apply_leaf_comment_code(
        &self,
        st: &mut LeafCommentState,
        (from, target): (Pos, i64),
        (mut c, code, syntax, prev_syntax): (i32, i32, i32, i32),
        (com2end, comnested, comstyle): (bool, bool, i32),
    ) -> CommentStep {
        match code {
            SSTRING_FENCE | SCOMMENT_FENCE | SSTRING => {
                if code == SSTRING_FENCE { c = ST_STRING_STYLE; }
                if code == SCOMMENT_FENCE { c = ST_COMMENT_STYLE; }
                if st.string_style == -1 { st.string_style = c; }
                else if st.string_style == c { st.string_style = -1; }
                else { st.string_lossage = true; }
            }
            SCOMMENT => {
                if st.string_style != -1 || st.comment_lossage || st.string_lossage { return CommentStep::Bail; }
                if comnested { st.nesting -= 1; if st.nesting <= 0 { return CommentStep::NestedFound(from); } }
                else { st.comstart_pos = Some(from); }
            }
            SENDCOMMENT => {
                if comment_style(syntax, 0) == comstyle
                    && ((com2end && nested(prev_syntax)) || nested(syntax)) == comnested
                {
                    if comnested { st.nesting += 1; }
                    else { return CommentStep::Finish(st.comstart_pos, BwdBoundary::SAFE); }
                } else if st.comstart_pos.is_some() || c != '\n' as i32 {
                    st.comment_lossage = true;
                }
            }
            SOPEN if self.options.open_paren_in_column_0_is_defun_start && !self.options.comment_use_syntax_ppss
                && self.text.char_at(self.text.dec(from)) == '\n' as u32 =>
            {
                let b = if from.char == target { BwdBoundary::NEWLINE } else { BwdBoundary::SAFE };
                return CommentStep::Finish(st.comstart_pos, b);
            }
            _ => {}
        }
        CommentStep::Continue
    }

    fn finish_leaf_comment(
        &self,
        comment_end: Pos,
        comstart_pos: Option<Pos>,
        boundary: BwdBoundary,
    ) -> R<LeafCommentResult> {
        let start = comstart_pos.unwrap_or(comment_end);
        self.update_forward(if comstart_pos.is_some() { start.char - 1 } else { start.char })?;
        Ok(LeafCommentResult::Resolved(start.char != comment_end.char, start, boundary))
    }
}
