//! Early and background trees, lazy parsing and the guard across Lisp notifiers.
use super::{Fault, Leaf, Out, R, RefCell, Value, data, native, ts};
use std::rc::Rc;

impl Leaf<'_> {
    /// A tree for PARSER's parse that another parser of its buffer already
    /// has: one with the same grammar that sees all of the same accessible
    /// text and has parsed it since the last edit, so a copy replaces the
    /// parse. c-ts-mode's `for-each` parser is why: until it finds a `FOR_EACH`
    /// tail it sees what the primary sees, and would parse every C file, and
    /// then every edit, a second time. A FIRST parse takes only a tree parsed
    /// from nothing, as its own would be; a reparse takes the twin's, which
    /// can differ from its own only where error recovery chose another parse
    /// of the same text (VM2-TREESIT-TWIN). Only parsers seeing all of the
    /// accessible text qualify, so the parsers of embedded ranges, however
    /// many, pay nothing here.
    /// A tree whose edits carried no points (a parser that does not track
    /// line and column) is not the same to one that does.
    fn ts_twin_tree(&self, parser: Value, first: bool) -> Option<native::Tree> {
        let p = self.ts_parser(parser).ok()?;
        let (core, native) = (p.core.borrow(), p.native.borrow());
        let length = (core.visible.1 - core.visible.0) as u32;
        if !native.sees_all(length) {
            return None;
        }
        let parsers = &self.ts_registry(self.ts_base(p.buffer)).ok()?.parsers;
        parsers.iter().find_map(|(other, other_core)| {
            if *other == parser {
                return None;
            }
            let c = other_core.borrow();
            let tree = c.tree.as_ref().filter(|tree| (!first || tree.parsed_from_scratch()) && !c.need_reparse && c.visible == core.visible
                && c.linecols.is_some() == core.linecols.is_some())?;
            let o = self.ts_parser(*other).ok().filter(|o| o.buffer == p.buffer)?;
            let n = o.native.borrow();
            (n.language() == native.language() && n.sees_all(length)).then(|| {
                let mut copy = tree.duplicate();
                if c.linecols != core.linecols {
                    copy.forget_revision();
                }
                copy
            })
        })
    }

    /// `romacs--treesit-parse-early`: start the first parse of the current
    /// buffer's accessible text for LANGUAGE, t when it started; LANGUAGE nil
    /// abandons one. Nothing starts in a buffer with parsers.
    pub(crate) fn ts_parse_early(&mut self, language: Value) -> Out {
        let buffer = self.ts_buffer_arg(Value::NIL)?;
        let base = self.ts_base(buffer);
        if language == Value::NIL {
            self.ts_registry_mut(base)?.early = None;
            return Ok(Value::NIL);
        }
        self.check_symbol(language)?;
        self.ts_check_size(base)?;
        if self.vm.treesit_shared(buffer).map_err(Fault::Error)? {
            return Ok(Value::NIL);
        }
        let registry = self.ts_registry(base)?;
        if !registry.parsers.is_empty() || registry.early.is_some() {
            return Ok(Value::NIL);
        }
        let remapped = self.ts_remap(language)?;
        let Ok((lang, _)) = self.ts_load(remapped)? else { return Ok(Value::NIL) };
        let Some(slot) = ts::EarlySlot::take() else { return Ok(Value::NIL) };
        let region = self.ts_region(buffer)?;
        let visible = (region.begv_byte, region.zv_byte);
        let frozen = self.ts_text(base)?.frozen();
        let early = ts::Early::start(slot, lang, frozen, visible, self.vm.process_jobs.wake());
        let started = early.is_some();
        self.ts_registry_mut(base)?.early = early;
        Ok(Value::from_bool(started))
    }
    /// `romacs--treesit-parsing-p`: whether the current buffer's early parse
    /// has not given a tree yet, so that asking for one would wait.
    pub(crate) fn ts_parsing_p(&mut self) -> Out {
        let buffer = self.current_buffer()?;
        let Some(data::Object::Buffer(_)) = self.vm.object_if(buffer) else { return Ok(Value::NIL) };
        let pending = self.vm.treesit_early_pending(buffer).map_err(Fault::Error)?
            || self.vm.treesit_ahead_running(buffer).map_err(Fault::Error)?;
        Ok(Value::from_bool(pending))
    }
    /// The tree of the early parse of PARSER's buffer, which only a first
    /// parse uses: a parser that sees what that parse saw waits for it, and
    /// any other leaves it unused, its tree released. Second, whether the
    /// tree went through edits, so that it needs a parse to catch up.
    fn ts_early_tree(&mut self, parser: Value) -> Option<(native::Tree, bool)> {
        let p = self.ts_parser(parser).ok()?;
        let (buffer, core, native) = (p.buffer, p.core.clone(), p.native.clone());
        let base = self.ts_base(buffer);
        let early = self.ts_registry_mut(base).ok()?.early.take()?;
        ts::note_early_landed();
        let (core, native) = (core.borrow(), native.borrow());
        let visible = core.visible;
        if native.language().as_ref() != Some(&early.language) || !native.sees_all((visible.1 - visible.0) as u32) {
            return None;
        }
        let (tree, region, edited) = early.finish(self.ts_buffer_text(base)?)?;
        // Edits without points are no use to a parser tracking line and column.
        (region == visible && !(edited && core.linecols.is_some())).then_some((tree, edited))
    }

    /// Wait for the thread parses PARSER's next tree comes from (its own
    /// reparse on a thread, and its buffer's early parse when it has no tree
    /// yet), in slices a C-g ends as it ends a process wait: the quit goes
    /// through the asker, and the parses run on for the next ask.
    fn ts_wait_threads(&mut self, parser: Value) -> R<()> {
        let p = self.ts_parser(parser)?;
        // A killed buffer's parser uses no thread's tree: nothing to wait for.
        if !self.lifecycle_live_p(p.buffer) {
            return Ok(());
        }
        let (core, base, native) = (p.core.clone(), self.ts_base(p.buffer), p.native.clone());
        // With no parse thread to wait for, the native parser owns the
        // input poll. It keeps an inhibited press pending at its source.
        if core.borrow().ahead.is_none() && (core.borrow().tree.is_some() || self.ts_registry(base)?.early.is_none()) {
            return self.vm.worker_quit().map_or(Ok(()), Err);
        }
        let slice = crate::quit::QUIT_SLICE;
        loop {
            let (first, length) = { let c = core.borrow(); (c.tree.is_none(), c.visible.1 - c.visible.0) };
            // HOST(pure): waits on a thread of this process, no outside peer (rule 5)
            let ahead = core.borrow_mut().ahead.as_mut().is_none_or(|ahead| ahead.wait(slice));
            // Only an early parse this parser can take is worth its wait.
            let early = !first || {
                let native = native.borrow();
                let (language, sees_all) = (native.language(), native.sees_all(u32::try_from(length).unwrap_or(u32::MAX)));
                // HOST(pure): waits on a thread of this process, no outside peer (rule 5)
                !self.ts_registry_mut(base)?.early.as_mut().is_some_and(|early| early.pending_for(language.as_ref(), sees_all) && !early.wait(slice))
            };
            // A press during the slice that got the tree quits too.
            if self.vm.quit_input_pending() {
                match self.vm.maybe_quit() {
                    None => {}
                    Some(crate::threaded::Escape::Signal(condition, data)) => return Err(Fault::Signal(condition, data)),
                    Some(escape) => {
                        self.vm.mutator.propagated_escape = Some(escape);
                        return Err(Fault::Escape);
                    }
                }
            }
            // A worker's interrupt or termination, as its process waits take
            // it, the slice that got the tree included.
            if let Some(quit) = self.vm.worker_quit() {
                return Err(quit);
            }
            if ahead && early {
                return Ok(());
            }
        }
    }
    /// Select a current tree, or the nearest old tree to reparse.
    fn ts_reparse_source(
        &mut self,
        parser: Value,
        first: bool,
        ahead: Option<(native::Tree, bool)>,
    ) -> (Option<native::Tree>, Option<native::Tree>) {
        if let Some((tree, false)) = ahead {
            return (Some(tree), None);
        }
        if let Some(twin) = self.ts_twin_tree(parser, first) {
            return (Some(twin), None);
        }
        let source = match ahead {
            None if first => self.ts_early_tree(parser),
            other => other,
        };
        match source {
            Some((tree, false)) => (Some(tree), None),
            Some((tree, true)) => (None, Some(tree)),
            None => (None, None),
        }
    }

    /// Fast path: parser is clean, live, unclipped and its visible region is unchanged.
    fn ts_reparse_clean(&self, parser: Value) -> bool {
        let Ok(p) = self.ts_parser(parser) else { return false };
        if p.within_reparse || p.last_set_ranges != Value::NIL || !self.lifecycle_live_p(p.buffer) { return false; }
        let len = self.ts_buffer_text(self.ts_base(p.buffer)).map_or(0, |t| t.len_bytes());
        if u32::try_from(len).is_err() { return false; }
        let Ok(region) = self.ts_region(p.buffer) else { return false };
        let c = p.core.borrow();
        !c.need_reparse && c.tree.is_some() && c.visible == (region.begv_byte, region.zv_byte)
    }

    /// `treesit_ensure_parsed` up to its notifiers: the changed ranges when it
    /// parsed, None when no parse was due. A parse leaves the parser
    /// `within_reparse` for its notifiers (`ts_reparse_done`); an error, not.
    pub(crate) fn ts_reparse(&mut self, parser: Value) -> R<Option<Value>> {
        if self.ts_reparse_clean(parser) || self.ts_parser(parser)?.within_reparse {
            return Ok(None);
        }
        let buffer = self.ts_parser(parser)?.buffer;
        self.ts_check_size(self.ts_base(buffer))?;
        self.ts_sync_visible(parser)?;
        let core = self.ts_parser(parser)?.core.clone();
        if !core.borrow().need_reparse { return Ok(None); }
        self.ts_parser_mut(parser).within_reparse = true;
        let parsed = self.ts_reparse_within(parser, buffer, &core);
        if parsed.is_err() { self.ts_parser_mut(parser).within_reparse = false; }
        parsed.map(Some)
    }
    /// `ts_reparse` past its checks, PARSER of BUFFER `within_reparse`.
    fn ts_reparse_within(&mut self, parser: Value, buffer: Value, core: &Rc<RefCell<ts::Core>>) -> R<Value> {
        self.ts_wait_threads(parser)?;
        // A copy of the old tree to parse from and compare with (its subtrees
        // shared, its included ranges copied), and the
        // core keeps its own until the new one replaces it.
        let (old, visible) = { let c = core.borrow(); (c.tree.as_ref().map(native::Tree::duplicate), c.visible) };
        let ahead = core.borrow_mut().ahead.take();
        let mut new = self.ts_reparse_tree(parser, buffer, visible, old.as_ref(), ahead)?;
        // A large edit's reparse (a yank) tells nothing of what a typed
        // key's will take (`Vm::treesit_parse_now').
        let limit = self.vm.treesit_show_limit();
        if self.ts_buffer_text(self.ts_base(buffer)).is_some_and(|text| i64::try_from(text.unshown.edited()).unwrap_or(i64::MAX) > limit) {
            new.forget_reparse_checks();
        }
        let changed = old.as_ref().map(|old| {
            let included = self.ts_parser(parser).map(|p| p.native.borrow().included_ranges())?;
            Ok(new.compare(old, included))
        }).transpose()?;
        {
            let mut c = core.borrow_mut();
            c.tree = Some(new);
            c.need_reparse = false;
            c.waiting_slot = false;
        }
        self.ts_parser_mut(parser).timestamp += 1;
        self.ts_reparse_ranges(buffer, visible.0, changed)
    }

    fn ts_reparse_tree(&mut self, parser: Value, buffer: Value, visible: (i64, i64),
                       old: Option<&native::Tree>, ahead: Option<ts::ahead::Ahead>) -> R<native::Tree> {
        // A reparse a frame started on a thread: its tree, waited for, is
        // this parse's if the text has not changed since it began, and the
        // nearest old tree if it has.
        // A killed buffer's parser parses as it always has: no thread's,
        // twin's or early tree, all of the text the buffer had, is used.
        let live = self.lifecycle_live_p(buffer);
        let (done, behind) = if live {
            let ahead = ahead.and_then(|ahead| ahead.finish(self.ts_buffer_text(self.ts_base(buffer))?))
                .filter(|(_, region, _)| *region == visible)
                .map(|(tree, _, edited)| (tree, edited));
            self.ts_reparse_source(parser, old.is_none(), ahead)
        } else {
            (None, None)
        };
        match done {
            Some(tree) => Some(tree),
            // A thread's tree that fell behind the text is newer than the old one.
            None => self.ts_parse_visible(parser, visible, behind.as_ref().or(old))?,
        }.ok_or_else(|| self.ts_signal("treesit-parse-error", &[buffer]))
    }

    fn ts_parse_visible(&mut self, parser: Value, visible: (i64, i64), old: Option<&native::Tree>) -> R<Option<native::Tree>> {
        let p = self.ts_parser(parser)?;
        let (buffer, native) = (p.buffer, p.native.clone());
        loop {
            let text = self.ts_buffer_text(buffer).filter(|_| self.lifecycle_live_p(buffer)).map(|t| &**t);
            let reader = ts::Reader::new(text, ((visible.0 - 1) as usize, (visible.1 - 1) as usize));
            if let Ok(tree) = native.borrow_mut().parse_until(old, &reader, &self.native_stop()) {
                return Ok(tree);
            }
            // Leave the parser ready for its next caller if the poll quits.
            self.ts_parser_mut(parser).within_reparse = false;
            self.native_poll()?;
            self.ts_parser_mut(parser).within_reparse = true;
        }
    }

    fn ts_reparse_ranges(&mut self, buffer: Value, visible_beg: i64, changed: Option<Vec<(u32, u32)>>) -> R<Value> {
        let Some(changed) = changed else {
            let region = self.ts_region(buffer)?;
            let (begv, zv) = (self.ts_char(buffer, region.begv_byte)?, self.ts_char(buffer, region.zv_byte)?);
            let whole = self.cons(Value::expect_fixnum(begv), Value::expect_fixnum(zv));
            return Ok(self.cons(whole, Value::NIL));
        };
        let mut pairs = Vec::with_capacity(changed.len());
        for (b, e) in changed {
            let (b, e) = (self.ts_char(buffer, visible_beg + i64::from(b))?, self.ts_char(buffer, visible_beg + i64::from(e))?);
            pairs.push(self.cons(Value::expect_fixnum(b), Value::expect_fixnum(e)));
        }
        Ok(self.list(&pairs))
    }
    pub(crate) fn ts_reparse_done(&mut self, parser: Value) {
        if self.ts_parser(parser).is_ok() {
            self.ts_parser_mut(parser).within_reparse = false;
        }
    }
}
