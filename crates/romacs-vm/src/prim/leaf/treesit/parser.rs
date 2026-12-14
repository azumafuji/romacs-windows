//! The parser registry, included ranges and per-parser notifier lists.
use super::{Fault, Kind, Leaf, Out, R, RefCell, Value, native, ts};
use std::rc::Rc;

impl Leaf<'_> {
    /// `treesit_check_parser`: a parser that is not deleted.
    pub(crate) fn ts_check_parser(&mut self, parser: Value) -> R<()> {
        if self.ts_parser(parser)?.deleted {
            return Err(self.ts_signal("treesit-parser-deleted", &[parser]));
        }
        Ok(())
    }
    pub(super) fn ts_registry(&self, base: Value) -> R<&ts::Registry> {
        Ok(&self.ts_text(base)?.treesit)
    }
    pub(super) fn ts_registry_mut(&mut self, base: Value) -> R<&mut ts::Registry> {
        Ok(&mut self.ts_text_mut(base)?.treesit)
    }

    /// BASE's parser of LANGUAGE and TAG for BUFFER, one to reuse, if any.
    fn ts_reused_parser(&self, base: Value, buffer: Value, language: Value, tag: Value) -> Option<Value> {
        self.ts_registry(base).ok()?.parsers.iter().map(|(p, _)| *p).find(|&p| {
            self.ts_parser(p).is_ok_and(|p| p.tag == tag && p.language == language && p.buffer == buffer)
        })
    }
    pub(crate) fn ts_parser_create(&mut self, language: Value, buffer: Value, no_reuse: Value, tag: Value) -> Out {
        self.check_symbol(language)?;
        self.check_symbol(tag)?;
        let buffer = self.ts_buffer_arg(buffer)?;
        let base = self.ts_base(buffer);
        if tag == Value::TRUE {
            let predicate = [self.intern("not"), Value::TRUE];
            let predicate = self.list(&predicate);
            return Err(self.ts_wrong(predicate, Value::TRUE));
        }
        self.ts_check_size(base)?;
        let remapped = self.ts_remap(language)?;
        self.check_symbol(remapped)?;
        if no_reuse == Value::NIL && let Some(parser) = self.ts_reused_parser(base, buffer, language, tag) {
            return Ok(parser);
        }
        let lang = self.ts_language(remapped)?;
        let mut native = native::Parser::new();
        native.set_language(&lang);
        let tracking = self.variable_or_nil("treesit-languages-require-line-column-tracking")?;
        let tracks = self.ts_list_values(tracking).contains(&remapped);
        let region = self.ts_region(buffer)?;
        let text = self.ts_text(buffer)?;
        let linecols = tracks.then(|| {
            let beg = ts::linecol_of_pos(text, region.begv_byte, ts::BOB_LINECOL);
            (beg, ts::linecol_of_pos(text, region.zv_byte, beg))
        });
        let core = Rc::new(RefCell::new(ts::Core::new((region.begv_byte, region.zv_byte), linecols)));
        let parser = self.ts_allocate(ts::Object::Parser(ts::Parser {
            buffer,
            language,
            tag,
            embed_level: Value::NIL,
            notifiers: Value::NIL,
            last_set_ranges: Value::NIL,
            native: Rc::new(RefCell::new(native)),
            core: core.clone(),
            timestamp: 0,
            deleted: false,
            within_reparse: false,
        }));
        let text = self.ts_text_mut(base)?;
        if tracks && text.ts_linecols[0].bytepos == 0 {
            text.ts_linecols = [ts::BOB_LINECOL; 3];
        }
        text.treesit.parsers.insert(0, (parser, core));
        Ok(parser)
    }

    pub(crate) fn ts_parser_delete(&mut self, parser: Value) -> Out {
        self.ts_check_parser(parser)?;
        let base = self.ts_base(self.ts_parser(parser)?.buffer);
        if let Ok(registry) = self.ts_registry_mut(base) {
            registry.parsers.retain(|(p, _)| *p != parser);
        }
        self.ts_parser_mut(parser).deleted = true;
        Ok(Value::NIL)
    }

    pub(crate) fn ts_parser_list(&mut self, buffer: Value, language: Value, tag: Value) -> Out {
        let buffer = self.ts_buffer_arg(buffer)?;
        let base = self.ts_base(buffer);
        let parsers: Vec<Value> = self.ts_registry(base)?.parsers.iter().map(|(p, _)| *p).filter(|&p| {
            self.ts_parser(p).is_ok_and(|p| (language == Value::NIL || p.language == language) && (tag == Value::TRUE || p.tag == tag) && p.buffer == buffer)
        }).collect();
        Ok(self.list(&parsers))
    }

    pub(crate) fn ts_parser_field(&mut self, parser: Value, field: fn(&ts::Parser) -> Value) -> Out {
        self.ts_check_parser(parser)?;
        Ok(field(self.ts_parser(parser)?))
    }

    pub(crate) fn ts_parser_set_embed_level(&mut self, parser: Value, level: Value) -> Out {
        self.ts_check_parser(parser)?;
        if level != Value::NIL {
            match self.kind(level) {
                Kind::Integer if level.integer_value().unwrap_or(0) < 0 => return Err(Fault::Range1(level)),
                Kind::Integer | Kind::Bignum | Kind::Float => {}
                _ => return Err(Fault::Wrong("numberp", level)),
            }
        }
        self.ts_parser_mut(parser).embed_level = level;
        Ok(level)
    }

    pub(crate) fn ts_tracking(&mut self, buffer: Value) -> Out {
        let buffer = if buffer == Value::NIL { self.current_buffer()? } else { buffer };
        if !self.lifecycle_buffer_p(buffer) { return Err(Fault::Wrong("bufferp", buffer)); }
        Ok(Value::from_bool(self.ts_linecols(buffer)[0].bytepos != 0))
    }

    pub(crate) fn ts_parser_tracking(&mut self, parser: Value) -> Out {
        Ok(Value::from_bool(self.ts_parser(parser)?.core.borrow().linecols.is_some()))
    }

    /// treesit-parse-string's `BVAR (buffer, ts_parser_list) = Qnil`: the
    /// temporary buffer forgets PARSER, so its edits no longer reach it.
    pub(crate) fn ts_detach(&mut self, parser: Value) -> Out {
        let base = self.ts_base(self.ts_parser(parser)?.buffer);
        if let Ok(registry) = self.ts_registry_mut(base) {
            registry.parsers.clear();
        }
        Ok(Value::NIL)
    }

    /// `treesit_sync_visible_region` for PARSER, and its ranges' fix-up.
    pub(super) fn ts_sync_visible(&mut self, parser: Value) -> R<()> {
        let p = self.ts_parser(parser)?;
        let (buffer, core) = (p.buffer, p.core.clone());
        if !self.lifecycle_live_p(buffer) {
            return Ok(());
        }
        let region = self.ts_region(buffer)?;
        let text = self.ts_text(buffer)?;
        let linecols = (text.ts_linecols[0].bytepos != 0).then(|| {
            let caches = text.ts_linecols;
            (ts::linecol_of_pos(text, region.begv_byte, caches[0]), ts::linecol_of_pos(text, region.zv_byte, caches[2]))
        });
        let had_tree = core.borrow().tree.is_some();
        core.borrow_mut().sync_visible(region.begv_byte, region.zv_byte, linecols);
        if !had_tree {
            return Ok(());
        }
        // Clip the ranges last set to the accessible region (GNU fixes the
        // character ranges, then sets the byte ones).
        let ranges = self.ts_parser(parser)?.last_set_ranges;
        if ranges == Value::NIL {
            return Ok(());
        }
        let (begv, zv) = (self.ts_char(buffer, region.begv_byte)?, self.ts_char(buffer, region.zv_byte)?);
        let (mut head, mut previous, mut tail) = (ranges, Value::NIL, ranges);
        while let Some((range, next)) = self.pair(tail) {
            let (b, e) = self.pair(range).map_or((0, 0), |(b, e)| (b.integer_value().unwrap_or(0), e.integer_value().unwrap_or(0)));
            if e <= begv {
                head = self.pair(head).map_or(Value::NIL, |(_, rest)| rest);
            } else if b >= zv {
                if previous == Value::NIL { head = Value::NIL; } else { self.setcdr(previous, Value::NIL)?; }
                break;
            } else {
                if b < begv { self.setcar(range, Value::expect_fixnum(begv))?; }
                if e > zv { self.setcdr(range, Value::expect_fixnum(zv))?; }
            }
            previous = tail;
            tail = next;
        }
        if head == Value::NIL {
            let zero = self.cons(Value::expect_fixnum(begv), Value::expect_fixnum(begv));
            head = self.cons(zero, Value::NIL);
        }
        self.ts_parser_mut(parser).last_set_ranges = head;
        let bytes = self.ts_byte_ranges(parser, head)?;
        self.ts_parser(parser)?.native.borrow_mut().set_included_ranges(&bytes);
        Ok(())
    }
    /// `treesit_make_ts_ranges`: RANGES (characters) as offsets from the
    /// parser's visible beginning.
    fn ts_byte_ranges(&self, parser: Value, ranges: Value) -> R<Vec<(u32, u32)>> {
        let p = self.ts_parser(parser)?;
        let (buffer, beg) = (p.buffer, p.core.borrow().visible.0);
        self.ts_list_values(ranges).into_iter().filter_map(|r| self.pair(r)).map(|(b, e)| {
            let b = self.ts_byte(buffer, b.integer_value().unwrap_or(1))? - beg;
            let e = self.ts_byte(buffer, e.integer_value().unwrap_or(1))? - beg;
            Ok((ts::relative(b), ts::relative(e)))
        }).collect()
    }

    pub(crate) fn ts_set_included_ranges(&mut self, parser: Value, ranges: Value) -> Out {
        self.ts_check_parser(parser)?;
        if ranges != Value::NIL && self.pair(ranges).is_none() { return Err(Fault::Wrong("consp", ranges)); }
        let last = self.ts_parser(parser)?.last_set_ranges;
        if self.equal(last, ranges).unwrap_or(false) {
            return Ok(Value::NIL);
        }
        self.ts_check_ranges(ranges)?;
        let buffer = self.ts_parser(parser)?.buffer;
        self.ts_check_size(buffer)?;
        self.ts_sync_visible(parser)?;
        self.ts_parser_mut(parser).last_set_ranges = ranges;
        let bytes = self.ts_byte_ranges(parser, ranges)?;
        if !self.ts_parser(parser)?.native.borrow_mut().set_included_ranges(&bytes) {
            return Err(self.ts_message("treesit-range-invalid", "Something went wrong when setting ranges", &[ranges]));
        }
        let mut core = self.ts_parser(parser)?.core.borrow_mut();
        core.need_reparse = true;
        // A reparse on its thread read the old ranges.
        core.ahead = None;
        Ok(Value::NIL)
    }
    /// `treesit_check_range_argument`, in the current buffer.
    fn ts_check_ranges(&mut self, ranges: Value) -> R<()> {
        let buffer = self.current_buffer()?;
        let region = self.ts_region(buffer)?;
        let (begv, zv) = (self.ts_char(buffer, region.begv_byte)?, self.ts_char(buffer, region.zv_byte)?);
        let mut last = begv;
        let mut tail = ranges;
        while tail != Value::NIL {
            let Some((range, next)) = self.pair(tail) else { return Err(Fault::Wrong("listp", ranges)) };
            let Some((b, e)) = self.pair(range) else { return Err(Fault::Wrong("consp", range)) };
            let b = b.integer_value().filter(|_| self.kind(b) == Kind::Integer).ok_or_else(|| Fault::Wrong("fixnump", b))?;
            let e = e.integer_value().filter(|_| self.kind(e) == Kind::Integer).ok_or_else(|| Fault::Wrong("fixnump", e))?;
            if !(last <= b && b <= e && e <= zv) {
                return Err(self.ts_message("treesit-range-invalid", "RANGE is either overlapping, out-of-order or out-of-range", &[ranges]));
            }
            last = e;
            tail = next;
        }
        Ok(())
    }
    pub(crate) fn ts_included_ranges(&mut self, parser: Value) -> Out {
        self.ts_check_parser(parser)?;
        self.ts_sync_visible(parser)?;
        Ok(self.ts_parser(parser)?.last_set_ranges)
    }

    pub(crate) fn ts_notifiers(&mut self, parser: Value) -> Out {
        self.ts_check_parser(parser)?;
        let mut functions = self.ts_list_values(self.ts_parser(parser)?.notifiers);
        functions.reverse();
        Ok(self.list(&functions))
    }
    pub(crate) fn ts_add_notifier(&mut self, parser: Value, function: Value) -> Out {
        self.ts_check_parser(parser)?;
        self.check_symbol(function)?;
        let functions = self.ts_parser(parser)?.notifiers;
        if !self.ts_list_values(functions).contains(&function) {
            let functions = self.cons(function, functions);
            self.ts_parser_mut(parser).notifiers = functions;
        }
        Ok(Value::NIL)
    }
    pub(crate) fn ts_remove_notifier(&mut self, parser: Value, function: Value) -> Out {
        self.ts_check_parser(parser)?;
        self.check_symbol(function)?;
        let functions: Vec<Value> = self.ts_list_values(self.ts_parser(parser)?.notifiers).into_iter().filter(|&f| f != function).collect();
        let functions = self.list(&functions);
        self.ts_parser_mut(parser).notifiers = functions;
        Ok(Value::NIL)
    }
}
