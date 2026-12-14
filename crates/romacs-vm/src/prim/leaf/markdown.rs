//! Markdown in buffers: a region parsed as one document, or a buffer by the
//! blocks its index (`crate::markdown::Index`) says hold a region; the runs
//! written as `face` properties, blocks, links and code returned as Lisp
//! values. Positions here are the buffer's; the module's are byte offsets
//! into the region's text.
#[path = "markdown_links.rs"]
mod markdown_links;

use markdown_links::{SliceMap, clipped_ranges, for_each_prop_run, min_opt};
use super::{Fault, Leaf};
use crate::buffer::PropertyEdit;
use crate::coordinates::CharOffset;
use crate::data;
use crate::markdown::{self, BlockKind, Kind, RunSet};
use crate::properties::Key;
use crate::store_val::store_key;
use crate::Value;
use std::collections::HashMap;
use std::ops::Range;

pub(super) type R<T> = std::result::Result<T, Fault>;

struct TextSlice {
    text: String,
    map: SliceMap,
}

impl Leaf<'_> {
    /// The current buffer's text from character position BEG to END, with
    /// its starting buffer byte offset and ASCII flag.
    fn markdown_text_slice(&mut self, beg: i64, end: i64) -> R<TextSlice> {
        let buffer = self.current_buffer()?;
        let char_offset = |p: i64| usize::try_from(p - 1).map(CharOffset).map_err(|_| Fault::Error("position out of range".into()));
        match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(text)) => {
                let a = text.byte_of_char(char_offset(beg)?).map_err(Fault::Error)?;
                let b = text.byte_of_char(char_offset(end)?).map_err(Fault::Error)?;
                // A placeholder reads as a letter of its width, never as the
                // character it borrows (a space or a symbol to the parser).
                let out = text.slice_standing_in(a..b, &crate::text::LETTER_STAND_INS).map_err(Fault::Error)?.into_owned();
                if out.len() != b.0 - a.0 {
                    return Err(Fault::Error("romacs-markdown: byte length mismatch".into()));
                }
                let chars = usize::try_from(end - beg).unwrap_or(usize::MAX);
                Ok(TextSlice { text: out, map: SliceMap { base: beg, base_byte: a.0, is_ascii: b.0 - a.0 == chars } })
            }
            _ => Err(Fault::Error("romacs-markdown: not a multibyte buffer".into())),
        }
    }

    /// The current buffer's text from character position BEG to END.
    pub(super) fn markdown_text(&mut self, beg: i64, end: i64) -> R<String> {
        Ok(self.markdown_text_slice(beg, end)?.text)
    }

    /// Fontify BEG..END of the current buffer, one Markdown document: its
    /// `face` properties become its runs' faces, each kind's from FACES (an
    /// alist of kind symbols to faces; a kind absent or nil gets none).
    /// With FROM, the text before it is unchanged since the last call, and
    /// only the blocks from the one before FROM's are written again. When
    /// `HIDE_LINKS` is non-nil, also sync `invisible` `romacs-markdown-link`
    /// on parser-owned labelled link syntax. The writes record no undo and
    /// run no hooks: the caller binds them off (`with-silent-modifications`),
    /// else this signals. Returns (START CHANGED . CODES).
    pub(crate) fn markdown_fontify(&mut self, beg: Value, end: Value, faces: Value, from: Value, hide_links: Value) -> R<Value> {
        let (beg, end) = self.validate_region(beg, end)?;
        let buffer = self.markdown_silent_buffer()?;
        let slice = self.markdown_text_slice(beg, end)?;
        let parsed = markdown::spans(&slice.text);
        let kept = match from.integer_value() {
            Some(position) if position > beg => Some(byte_of_char_fast(&slice.text, usize::try_from(position.min(end) - beg).unwrap_or(0), slice.map.is_ascii)),
            _ => None,
        };
        let restart = if parsed.body_start.is_none() { 0 } else { markdown::restart(&slice.text, &parsed.tops, kept.unwrap_or(0)) };
        let write = Write { range: restart..slice.text.len(), kept, mark_links: hide_links != Value::NIL };
        let Written { start, changed, codes } = self.markdown_write_runs(&slice, &parsed, write, faces, buffer)?;
        let tail = self.cons(changed, codes);
        Ok(self.cons(start, tail))
    }

    /// Fontify the blocks of the current buffer, a Markdown document, that
    /// hold BEG..END, as `markdown_fontify` does a region: the buffer's
    /// block index (`crate::markdown::Index`) says which, and resyncs what
    /// changed since; the text it found changed outside those blocks loses
    /// its `fontified`, so redisplay asks for it again. Returns (START END
    /// . CODES): from where the faces may have changed (BEG when none before
    /// it did, as JIT Lock redraws what lies before BEG only when START is
    /// earlier) to the end of the blocks written, and their code blocks.
    pub(crate) fn markdown_fontify_buffer(&mut self, beg: Value, end: Value, faces: Value) -> R<Value> {
        let (beg, end) = self.validate_region(beg, end)?;
        let buffer = self.markdown_silent_buffer()?;
        let shape = self.buffer_shape()?;
        let to_offset = |p: i64| usize::try_from(p - 1).unwrap_or(0);
        let (blocks, text, base_byte, byte_len, parsed) = self.markdown_synced(buffer, |index, body, read| {
            let blocks = index.blocks(to_offset(beg), to_offset(end));
            let text = read(blocks.clone());
            let base_byte = body.byte_of_char(CharOffset(blocks.start)).map_or(0, |b| b.0);
            let end_byte = body.byte_of_char(CharOffset(blocks.end)).map_or(base_byte, |b| b.0);
            let parsed = markdown::spans_with(&text, blocks.start == 0, &|label| index.defines(label));
            let written = blocks.start.max(to_offset(shape.begv))..blocks.end.min(to_offset(shape.zv));
            ((blocks, text, base_byte, end_byte.saturating_sub(base_byte), parsed), written)
        })?;
        if text.len() != byte_len {
            return Err(Fault::Error("romacs-markdown: byte length mismatch".into()));
        }
        let lo = i64::try_from(blocks.start).map_err(|_| Fault::Error("position out of range".into()))? + 1;
        let hi = i64::try_from(blocks.end).map_err(|_| Fault::Error("position out of range".into()))? + 1;
        let is_ascii = byte_len == blocks.end - blocks.start;
        let slice = TextSlice { text, map: SliceMap { base: lo, base_byte, is_ascii } };
        // Narrowed, only the accessible text is written.
        let write_from = byte_of_char_fast(&slice.text, usize::try_from((shape.begv - lo).max(0)).unwrap_or(0), is_ascii);
        let write_to = byte_of_char_fast(&slice.text, usize::try_from((shape.zv.min(hi) - lo).max(0)).unwrap_or(0), is_ascii);
        let write = Write { range: write_from..write_to.max(write_from), kept: None, mark_links: true };
        let recoloured = recoloured_before(&parsed, &write, byte_of_char_fast(&slice.text, usize::try_from(beg - lo).unwrap_or(0), is_ascii));
        let Written { start, changed, codes } = self.markdown_write_runs(&slice, &parsed, write, faces, buffer)?;
        let start = bounds_start(beg, start, changed, recoloured)?;
        let end_value = Value::integer(hi.min(shape.zv)).map_err(Fault::Error)?;
        let tail = self.cons(end_value, codes);
        Ok(self.cons(start, tail))
    }

    /// Sync the block index, then invalidate the damaged text except what F
    /// is already fontifying. A navigation query can discover damage too.
    fn markdown_synced<T>(&mut self, buffer: Value, f: impl FnOnce(&markdown::Index, &crate::text::TextBody, &dyn Fn(Range<usize>) -> String)
        -> (T, Range<usize>)) -> R<T> {
        let Some(data::Object::Buffer(body)) = self.vm.object_if(buffer) else {
            return Err(Fault::Error("romacs-markdown: not a multibyte buffer".into()));
        };
        let read = |r: Range<usize>| -> String {
            let a = body.byte_of_char(CharOffset(r.start));
            let b = body.byte_of_char(CharOffset(r.end));
            match (a, b) {
                (Ok(a), Ok(b)) => body.slice_standing_in(a..b, &crate::text::LETTER_STAND_INS).map(std::borrow::Cow::into_owned).unwrap_or_default(),
                _ => String::new(),
            }
        };
        let mut index = body.markdown.borrow_mut();
        let was_built = index.built();
        let changed = index.sync(body.len_chars(), &mut |r| read(r)).filter(|_| was_built);
        let (result, written) = f(&index, body, &read);
        drop(index);
        if let Some(d) = changed {
            self.markdown_unfontify(buffer, d.start..d.end.min(written.start))?;
            self.markdown_unfontify(buffer, d.start.max(written.end)..d.end)?;
        }
        Ok(result)
    }

    /// Drop JIT Lock's derived mark, including outside a narrowed view.
    /// This is cache invalidation; it runs no edit hooks and records no undo.
    fn markdown_unfontify(&mut self, buffer: Value, range: std::ops::Range<usize>) -> R<()> {
        if range.is_empty() { return Ok(()); }
        let Some(key) = self.vm.property_key("fontified") else { return Ok(()) };
        let data::Object::Buffer(body) = self.object_mut(buffer)? else { unreachable!() };
        let begin = body.byte_of_char(crate::coordinates::CharOffset(range.start)).map_err(Fault::Error)?;
        let end = body.byte_of_char(crate::coordinates::CharOffset(range.end)).map_err(Fault::Error)?;
        if body.prop_remove(begin.0..end.0, &[crate::store_val::store_key(key)]) {
            // All windows sharing this text must reconsider its cached rows.
            body.state.record_change(false);
            body.state.modification.keep_unmodified();
            self.vm.display_state.version += 1;
        }
        Ok(())
    }

    /// The top-level block of the current buffer, a Markdown document,
    /// holding POS, as (START . END).
    pub(crate) fn markdown_block_at(&mut self, pos: Value) -> R<Value> {
        let pos = pos.integer_value().ok_or_else(|| Fault::Wrong("integer-or-marker-p", pos))?;
        let buffer = self.current_buffer()?;
        let offset = usize::try_from(pos - 1).unwrap_or(0);
        let blocks = self.markdown_synced(buffer, |index, _, _| (index.blocks(offset, offset), 0..0))?;
        let (a, b) = (at(1, blocks.start)?, at(1, blocks.end)?);
        Ok(self.cons(a, b))
    }

    /// The links of BEG..END of the current buffer, a Markdown document,
    /// references to labels it defines anywhere included: each (START END .
    /// DESTINATION), DESTINATION empty for a reference defined outside
    /// BEG..END.
    pub(crate) fn markdown_links(&mut self, beg: Value, end: Value) -> R<Value> {
        let (beg, end) = self.validate_region(beg, end)?;
        let buffer = self.current_buffer()?;
        let range = usize::try_from(beg - 1).unwrap_or(0)..usize::try_from(end - 1).unwrap_or(0);
        let (text, parsed, start) = self.markdown_synced(buffer, |index, _, read| {
            let start = range.start.max(index.body_start()).min(range.end);
            let text = read(start..range.end);
            let parsed = markdown::spans_with(&text, false, &|label| index.defines(label));
            ((text, parsed, start), 0..0)
        })?;
        let base = i64::try_from(start + 1).map_err(|_| Fault::Error("position out of range".into()))?;
        let positions = Positions::new(&text, parsed.links.iter().flat_map(|(r, _)| [r.start, r.end]).collect(), base);
        let mut list = Value::NIL;
        for (range, dest) in parsed.links.iter().rev() {
            let dest = self.make_string(dest.clone().into_bytes(), true);
            let tail = self.cons(positions.at(range.end)?, dest);
            let entry = self.cons(positions.at(range.start)?, tail);
            list = self.cons(entry, list);
        }
        Ok(list)
    }

    /// SOURCE, a pipe table, with its columns aligned, characters as wide
    /// as `string-width` counts them; nil when SOURCE holds no table.
    pub(crate) fn markdown_table_align(&mut self, source: Value) -> R<Value> {
        let view = self.string_view(source).map_err(|_| Fault::Wrong("stringp", source))?;
        let text: String = view.chars().filter_map(char::from_u32).collect();
        let rule = self.vm.width_rule().map_err(Fault::Error)?;
        Ok(match markdown::align(&text, &|c| rule.width(u32::from(c))) {
            Some(aligned) => self.make_string(aligned.into_bytes(), true),
            None => Value::NIL,
        })
    }

    /// The current buffer, once faces may be written to it silently: its
    /// modification hooks inhibited and its undo off, else an error.
    pub(super) fn markdown_silent_buffer(&mut self) -> R<Value> {
        let buffer = self.current_buffer()?;
        let inhibit = self.intern("inhibit-modification-hooks");
        if self.variable_value(inhibit)?.is_none_or(|v| v == Value::NIL) || self.vm.keeps_undo(buffer)? {
            return Err(Fault::Error("romacs-markdown writes faces silently: call it inside `with-silent-modifications'".into()));
        }
        Ok(buffer)
    }

    /// Write PARSED's faces, TEXT beginning at position BASE, over WRITE's
    /// bytes, where the `face` there differs, but in the part of a fence's
    /// body that is as it was (`markdown_grown`).
    fn markdown_write_runs(&mut self, slice: &TextSlice, parsed: &markdown::Parsed, write: Write, faces: Value, buffer: Value) -> R<Written> {
        let Write { range: write, kept, mark_links } = write;
        let text = slice.text.as_str();
        let runs = markdown::runs_in(&parsed.spans, write.clone());
        // A code block's text as far as it is written (narrowing may cut it).
        let codes: Vec<markdown::Code> = parsed
            .codes
            .iter()
            .filter(|c| c.body.end > write.start && c.body.start < write.end)
            .map(|c| markdown::Code { body: c.body.start.max(write.start)..c.body.end.min(write.end), ..c.clone() })
            .collect();
        let link_hide = if mark_links { clipped_ranges(&parsed.link_hide, &write) } else { Vec::new() };
        // The line the text changed from, and whether within it.
        let line = kept.map(|from| {
            let line = text[..from].rfind('\n').map_or(0, |newline| newline + 1);
            (line, from > line)
        });
        let positions = if slice.map.is_ascii {
            Positions::ascii(slice.map.base)
        } else {
            let mut offsets: Vec<usize> = Vec::with_capacity(2 + codes.len() * 2);
            offsets.push(write.start);
            offsets.extend(codes.iter().flat_map(|c| [c.body.start, c.body.end]));
            offsets.extend(line.map(|(line, _)| line));
            Positions::new(text, offsets, slice.map.base)
        };
        let table = self.markdown_face_table(faces);
        let start = positions.at(write.start)?;
        let code_block = table[Kind::CodeBlock.index()];
        let mut grown = Vec::with_capacity(codes.len());
        for code in &codes {
            grown.push(match line {
                Some(line) => self.markdown_grown(code, line, &runs, &positions, code_block, buffer)?,
                None => None,
            });
        }
        // What stays as it is, ascending and disjoint, as code bodies are.
        let held: Vec<Range<usize>> = codes.iter().zip(&grown)
            .filter_map(|(code, grown)| grown.map(|at| code.body.start..at)).collect();
        let face_changed = self.markdown_put_runs(&runs, write.clone(), &held, &table, slice.map, buffer)?;
        let link_changed = if mark_links {
            self.markdown_put_link_invisibility(&link_hide, write, slice.map, buffer)?
        } else {
            None
        };
        let changed = min_opt(face_changed, link_changed).map_or(Ok(Value::NIL), Value::integer).map_err(Fault::Error)?;
        Ok(Written { start, changed, codes: self.markdown_code_list(&codes, &grown, &positions)? })
    }

    /// Give WRITE but for HELD RUNS' faces, from TABLE, and none between
    /// them, writing only what has another. Returns the first position that
    /// had, code under its language's colours not counted.
    fn markdown_put_runs(
        &mut self,
        runs: &RunSet,
        write: Range<usize>,
        held: &[Range<usize>],
        table: &[Value; Kind::ALL.len()],
        map: SliceMap,
        buffer: Value,
    ) -> R<Option<i64>> {
        let code_block = table[Kind::CodeBlock.index()];
        let face_sym = self.intern("face");
        let mut remove_face: Option<PropertyEdit> = None;
        let mut single = *table;
        let mut multi: HashMap<Vec<Kind>, Value> = HashMap::new();
        let mut first = None;
        let mut cursor = PartCursor::new(runs, held);
        let mut at = write.start;
        while at < write.end {
            let (next, kinds) = cursor.next(at, write.end);
            if let Some(kinds) = kinds {
                let mut wanted = self.markdown_cached_face(table, &single, &mut multi, kinds);
                let orig = wanted;
                let bytes = (map.base_byte + at)..(map.base_byte + next);
                if let Some(Unlike { span, counted }) = self.markdown_unlike(&mut wanted, bytes, code_block, map, buffer)? {
                    first = first.or(counted);
                    self.markdown_write_face(wanted, span, face_sym, &mut remove_face, buffer)?;
                }
                if wanted != orig {
                    update_cached_face(&mut single, &mut multi, kinds, wanted);
                }
            }
            at = next;
        }
        Ok(first)
    }

    /// Cached `face` value for KINDS: direct for 0 or 1 kind, `HashMap` for 2+.
    fn markdown_cached_face(
        &mut self,
        table: &[Value; Kind::ALL.len()],
        single: &[Value; Kind::ALL.len()],
        multi: &mut HashMap<Vec<Kind>, Value>,
        kinds: &[Kind],
    ) -> Value {
        match kinds {
            [] => Value::NIL,
            [kind] => single[kind.index()],
            _ => match multi.get(kinds) {
                Some(&value) => value,
                None => {
                    let value = self.markdown_face_value(table, kinds);
                    multi.insert(kinds.to_vec(), value);
                    value
                }
            },
        }
    }

    /// What of BYTES in BUFFER has a `face` other than WANTED (nil: none),
    /// if any has. WANTED becomes the last value there that is it, so that
    /// what is put beside it is one run.
    fn markdown_unlike(&self, wanted: &mut Value, bytes: Range<usize>, code_block: Value, map: SliceMap, buffer: Value) -> R<Option<Unlike>> {
        let Some(data::Object::Buffer(body)) = self.vm.object_if(buffer) else {
            return Err(Fault::Error("romacs-markdown: not a multibyte buffer".into()));
        };
        let sk = store_key(Key::FACE);
        if !body.store().props().has_prop_key(sk) {
            if *wanted == Value::NIL {
                return Ok(None);
            }
            let from = map.char_at(self.vm, buffer, bytes.start)?;
            let to = map.char_at(self.vm, buffer, bytes.end)?;
            return Ok(Some(Unlike { span: from..to, counted: Some(from) }));
        }
        let (mut unlike, mut counted) = (None, None);
        for_each_prop_run(body, bytes, sk, |seg, val| {
            let had = val.map(|v| self.vm.store_pool.resolve(v));
            let same = match had {
                Some(value) => *wanted != Value::NIL && self.markdown_same_face(value, *wanted),
                None => *wanted == Value::NIL,
            };
            if same {
                *wanted = had.unwrap_or(Value::NIL);
                return Ok(());
            }
            if counted.is_none() && !(*wanted == code_block && had.is_some_and(|had| self.markdown_coloured(had, code_block))) {
                counted = Some(seg.start);
            }
            let from = unlike.map_or(seg.start, |(from, _)| from);
            unlike = Some((from, seg.end));
            Ok(())
        })?;
        let Some((from, to)) = unlike else { return Ok(None) };
        let position = |at| map.char_at(self.vm, buffer, at);
        Ok(Some(Unlike { span: position(from)?..position(to)?, counted: counted.map(position).transpose()? }))
    }

    /// Whether `face` values A and B are the same faces in the same order.
    fn markdown_same_face(&self, mut a: Value, mut b: Value) -> bool {
        while a != b {
            match (self.pair(a), self.pair(b)) {
                (Some((x, rest_a)), Some((y, rest_b))) if x == y => (a, b) = (rest_a, rest_b),
                _ => return false,
            }
        }
        true
    }

    /// Whether FACE is colours in front of CODE-BLOCK.
    fn markdown_coloured(&self, mut face: Value, code_block: Value) -> bool {
        while let Some((head, rest)) = self.pair(face) {
            face = if rest == Value::NIL { head } else { rest };
        }
        face == code_block
    }

    /// Make the `face` of SPAN VALUE (nil: none).
    fn markdown_write_face(&mut self, value: Value, span: Range<i64>, face: Value, remove_face: &mut Option<PropertyEdit>, buffer: Value) -> R<()> {
        let (start, end) = (Value::integer(span.start).map_err(Fault::Error)?, Value::integer(span.end).map_err(Fault::Error)?);
        if value == Value::NIL {
            let edit = remove_face.get_or_insert_with(|| PropertyEdit::Remove(vec![face]));
            self.markdown_write(edit, start, end, buffer)
        } else {
            self.markdown_write(&PropertyEdit::Put(face, value), start, end, buffer)
        }
    }

    /// CODES as a Lisp list, each (LANGUAGE BODY-START BODY-END GROWN-FROM).
    fn markdown_code_list(&mut self, codes: &[markdown::Code], grown: &[Option<usize>], positions: &Positions) -> R<Value> {
        let mut list = Value::NIL;
        for (code, grown) in codes.iter().zip(grown).rev() {
            let language = match &code.language {
                Some(name) => self.make_string(name.clone().into_bytes(), true),
                None => Value::NIL,
            };
            let grown = match grown {
                Some(at) => positions.at(*at)?,
                None => Value::NIL,
            };
            let entry = [language, positions.at(code.body.start)?, positions.at(code.body.end)?, grown];
            let entry = entry.iter().rev().fold(Value::NIL, |l, &v| self.cons(v, l));
            list = self.cons(entry, list);
        }
        Ok(list)
    }

    /// Where CODE's body has changed from, when its text before LINE (a
    /// line's start, and whether text before its end changed) has not since
    /// it was last written: LINE, or its end when it ended before. None when all of it is to be written: a block
    /// no fence opens, one that began at LINE or after, one with any face
    /// but CODE-BLOCK's own (a container's marks), or a part not faced so
    /// yet, with whatever its language's colours put in front.
    fn markdown_grown(&mut self, code: &markdown::Code, (line, changed): (usize, bool), runs: &RunSet, positions: &Positions, code_block: Value, buffer: Value) -> R<Option<usize>> {
        let grown = line.min(code.body.end);
        // A closer that began on the line that grew took the end of what was
        // the body: its colours are not those of the body left.
        let shrank = changed && code.body.end == line;
        if !code.fenced || shrank || grown <= code.body.start || code_block == Value::NIL {
            return Ok(None);
        }
        let mut covered = code.body.start;
        for (start, end, kinds) in runs.iter().filter(|r| r.1 > code.body.start && r.0 < grown) {
            if start > covered || kinds != [Kind::CodeBlock] {
                return Ok(None);
            }
            covered = end;
        }
        if covered < grown {
            return Ok(None);
        }
        let face = self.intern("face");
        let first = positions.at(code.body.start)?.integer_value().unwrap_or(0);
        let last = positions.at(grown)?.integer_value().unwrap_or(0) - 1;
        for position in [first, last] {
            let value = self.text_property_at(buffer, position, face)?;
            if !self.markdown_coloured(value, code_block) {
                return Ok(None);
            }
        }
        Ok(Some(grown))
    }

    /// One property write that must run no Lisp: the caller inhibited it.
    pub(super) fn markdown_write(&mut self, edit: &PropertyEdit, start: Value, end: Value, buffer: Value) -> R<()> {
        match self.property_begin(edit, start, end, buffer)? {
            super::text_properties::PropertyBegin::Done(_) => Ok(()),
            super::text_properties::PropertyBegin::Hooks { .. } => {
                Err(Fault::Error("romacs-markdown--fontify: a face write would run hooks".into()))
            }
        }
    }

    /// Each kind's face, by [`Kind::index`], from FACES, an alist.
    fn markdown_face_table(&mut self, faces: Value) -> [Value; Kind::ALL.len()] {
        let names = Kind::ALL.map(|k| self.intern(k.name()));
        let mut table = [Value::NIL; Kind::ALL.len()];
        let mut tail = faces;
        while let Some((entry, rest)) = self.pair(tail) {
            if let Some((key, face)) = self.pair(entry)
                && let Some(i) = names.iter().position(|&n| n == key)
                && table[i] == Value::NIL
            {
                table[i] = face;
            }
            tail = rest;
        }
        table
    }

    /// The `face` value for KINDS: their faces innermost first, one face
    /// alone, nil for none.
    fn markdown_face_value(&mut self, table: &[Value], kinds: &[Kind]) -> Value {
        let faces: Vec<Value> = kinds.iter().map(|k| table[k.index()]).filter(|&f| f != Value::NIL).collect();
        match faces.as_slice() {
            [] => Value::NIL,
            [face] => *face,
            _ => faces.iter().rev().fold(Value::NIL, |list, &face| self.cons(face, list)),
        }
    }

    /// SOURCE, a pipe table, as a grid at most WIDTH columns wide, its
    /// kinds' faces from FACES as `markdown_fontify` takes them, and
    /// characters as wide as `string-width` counts them; nil when SOURCE
    /// holds no table. When LITERAL is nil, labelled links render as their
    /// label alone. LABELS is a list of normalized reference labels defined
    /// outside SOURCE. Return the grid with its natural width.
    pub(crate) fn markdown_table_grid(&mut self, source: Value, width: Value, faces: Value, literal: Value, labels: Value) -> R<Value> {
        let view = self.string_view(source).map_err(|_| Fault::Wrong("stringp", source))?;
        let text: String = view.chars().filter_map(char::from_u32).collect();
        let width = width.integer_value().ok_or_else(|| Fault::Wrong("fixnump", width))?;
        let label_set = self.markdown_label_set(labels)?;
        let rule = self.vm.width_rule().map_err(Fault::Error)?;
        let columns = |c: char| rule.width(u32::from(c));
        let descriptive_links = literal == Value::NIL;
        let known = |label: &str| label_set.contains(label);
        let Some(grid) = markdown::grid(&text, usize::try_from(width).unwrap_or(0), descriptive_links, &known, &columns) else {
            return Ok(Value::NIL);
        };
        let offsets: Vec<usize> = grid.runs.iter().flat_map(|r| [r.start, r.end]).collect();
        let chars = char_offsets(&grid.text, &offsets);
        let string = self.make_string(grid.text.into_bytes(), true);
        let table = self.markdown_face_table(faces);
        let face = self.intern("face");
        let mut values: HashMap<Vec<Kind>, Value> = HashMap::new();
        for (i, run) in grid.runs.iter().enumerate() {
            let value = if let Some(&value) = values.get(&run.kinds) {
                value
            } else {
                let value = self.markdown_face_value(&table, &run.kinds);
                values.insert(run.kinds.clone(), value);
                value
            };
            if value != Value::NIL {
                let (start, end) = (at(0, chars[2 * i])?, at(0, chars[2 * i + 1])?);
                self.vm.property_edit_now(&PropertyEdit::Put(face, value), start, end, string)?;
            }
        }
        Ok(self.cons(string, at(0, grid.natural_width)?))
    }

    /// The blocks of BEG..END of the current buffer, one Markdown document:
    /// each (KIND START END . PLIST), in document order. KIND is
    /// `heading`, `code`, `table`, `item`, `quote`, `rule` or `html`; PLIST
    /// has `:depth` (nesting in lists and quotes), and `:level` for a
    /// heading, `:language`, `:body` (START . END) and `:lines` (list of
    /// (START . END) per line of code content) for code, `:ordered` for an
    /// item.
    pub(crate) fn markdown_blocks(&mut self, beg: Value, end: Value) -> R<Value> {
        let (beg, end) = self.validate_region(beg, end)?;
        let text = self.markdown_text(beg, end)?;
        let blocks = markdown::blocks(&text);
        let mut offsets = Vec::with_capacity(blocks.len() * 4);
        for b in &blocks {
            offsets.extend([b.range.start, b.range.end]);
            if let BlockKind::Code { body, lines, .. } = &b.kind {
                offsets.extend([body.start, body.end]);
                offsets.extend(lines.iter().flat_map(|r| [r.start, r.end]));
            }
        }
        let positions = Positions::new(&text, offsets, beg);
        let mut out = Vec::with_capacity(blocks.len());
        for block in &blocks {
            let (kind, plist) = self.markdown_block_entry(block, &positions)?;
            let tail = plist.iter().rev().fold(Value::NIL, |list, &v| self.cons(v, list));
            let tail = self.cons(positions.at(block.range.end)?, tail);
            let tail = self.cons(positions.at(block.range.start)?, tail);
            let kind = self.intern(kind);
            out.push(self.cons(kind, tail));
        }
        Ok(out.iter().rev().fold(Value::NIL, |list, &v| self.cons(v, list)))
    }

    /// The kind name and plist entries of BLOCK, using POSITIONS for offsets.
    fn markdown_block_entry(&mut self, block: &markdown::Block, positions: &Positions) -> R<(&'static str, Vec<Value>)> {
        let depth = Value::integer(i64::from(block.depth)).map_err(Fault::Error)?;
        let mut plist = vec![self.intern(":depth"), depth];
        let kind = match &block.kind {
            BlockKind::Heading(level) => {
                plist.extend([self.intern(":level"), Value::integer(i64::from(*level)).map_err(Fault::Error)?]);
                "heading"
            }
            BlockKind::Code { language, body, lines } => {
                let language = match language {
                    Some(name) => self.make_string(name.clone().into_bytes(), true),
                    None => Value::NIL,
                };
                let body = self.cons(positions.at(body.start)?, positions.at(body.end)?);
                let mut line_list = Value::NIL;
                for line in lines.iter().rev() {
                    let pair = self.cons(positions.at(line.start)?, positions.at(line.end)?);
                    line_list = self.cons(pair, line_list);
                }
                plist.extend([
                    self.intern(":language"), language,
                    self.intern(":body"), body,
                    self.intern(":lines"), line_list,
                ]);
                "code"
            }
            BlockKind::Table => "table",
            BlockKind::Item { ordered } => {
                plist.extend([self.intern(":ordered"), if *ordered { Value::TRUE } else { Value::NIL }]);
                "item"
            }
            BlockKind::Quote => "quote",
            BlockKind::Rule => "rule",
            BlockKind::Html => "html",
        };
        Ok((kind, plist))
    }
}

/// The bytes of a text `markdown_write_runs` writes, and up to where the
/// text is as it was when last written, if it says.
struct Write {
    range: std::ops::Range<usize>,
    kept: Option<usize>,
    mark_links: bool,
}

/// What `markdown_write_runs` wrote: the position it starts at, the first
/// whose face it changed, or nil, and the code blocks whose text ends
/// there, as Lisp lists (LANGUAGE BODY-START BODY-END GROWN-FROM).
struct Written {
    start: Value,
    changed: Value,
    codes: Value,
}

/// Whether Lisp colours a code body of PARSED written in WRITE from before
/// byte BEFORE: it recolours every body written whole, and may change faces
/// there that `markdown_put_runs` does not see.
fn recoloured_before(parsed: &markdown::Parsed, write: &Write, before: usize) -> bool {
    parsed.codes.iter().any(|c| c.body.start < before && c.body.end > write.range.start && c.body.start < write.range.end)
}

/// Where the faces of blocks written from START may have changed, for a
/// region asked from BEG: BEG unless a face before it changed (CHANGED, the
/// first changed, or nil) or Lisp recolours code there (RECOLOURED).
fn bounds_start(beg: i64, start: Value, changed: Value, recoloured: bool) -> R<Value> {
    let earlier = recoloured || changed.integer_value().is_some_and(|at| at < beg);
    if earlier || start.integer_value().is_none_or(|at| at >= beg) { return Ok(start); }
    Value::integer(beg).map_err(Fault::Error)
}

/// Positions from the first to the last whose face is not the one wanted,
/// and the first of them that is a change: not a fence's own face under its
/// language's colours.
struct Unlike {
    span: std::ops::Range<i64>,
    counted: Option<i64>,
}

/// Zero-allocation cursor walking RUNS, their gaps, and HELD stretches.
struct PartCursor<'a> {
    runs: &'a RunSet,
    held: &'a [Range<usize>],
    run_idx: usize,
    held_idx: usize,
}

impl<'a> PartCursor<'a> {
    fn new(runs: &'a RunSet, held: &'a [Range<usize>]) -> Self {
        Self { runs, held, run_idx: 0, held_idx: 0 }
    }

    /// Next stretch from POS up to LIMIT: `(end, Some(kinds))` to write, or
    /// `(end, None)` for a held code body left untouched.
    fn next(&mut self, pos: usize, limit: usize) -> (usize, Option<&'a [Kind]>) {
        while self.held.get(self.held_idx).is_some_and(|h| h.end <= pos) {
            self.held_idx += 1;
        }
        while self.runs.get(self.run_idx).is_some_and(|r| r.1 <= pos) {
            self.run_idx += 1;
        }
        if let Some(h) = self.held.get(self.held_idx)
            && h.start <= pos
        {
            return (h.end.min(limit), None);
        }
        let stop = self.held.get(self.held_idx).map_or(limit, |h| h.start.min(limit));
        match self.runs.get(self.run_idx) {
            Some((r_start, r_end, kinds)) if r_start <= pos => (r_end.min(stop), Some(kinds)),
            Some((r_start, _, _)) => (r_start.min(stop), Some(&[])),
            None => (stop, Some(&[])),
        }
    }
}

fn update_cached_face(single: &mut [Value; Kind::ALL.len()], multi: &mut HashMap<Vec<Kind>, Value>, kinds: &[Kind], wanted: Value) {
    match kinds {
        [] => {}
        [kind] => single[kind.index()] = wanted,
        _ => {
            if let Some(slot) = multi.get_mut(kinds) {
                *slot = wanted;
            }
        }
    }
}

/// Byte offsets of a text, each as the position it is at: the text begins
/// at BASE.
pub(super) struct Positions {
    offsets: Vec<usize>,
    chars: Vec<usize>,
    base: i64,
    ascii: bool,
}

impl Positions {
    pub(super) fn ascii(base: i64) -> Positions {
        Positions { offsets: Vec::new(), chars: Vec::new(), base, ascii: true }
    }

    pub(super) fn new(text: &str, mut offsets: Vec<usize>, base: i64) -> Positions {
        if text.is_ascii() {
            return Self::ascii(base);
        }
        offsets.sort_unstable();
        offsets.dedup();
        let chars = char_offsets(text, &offsets);
        Positions { offsets, chars, base, ascii: false }
    }

    fn at(&self, offset: usize) -> R<Value> {
        if self.ascii {
            return at(self.base, offset);
        }
        let i = self.offsets.binary_search(&offset).map_err(|_| Fault::Error("romacs-markdown: lost offset".into()))?;
        at(self.base, self.chars[i])
    }
}

/// The position CHARS characters after BEG.
fn at(beg: i64, chars: usize) -> R<Value> {
    let chars = i64::try_from(chars).map_err(|_| Fault::Error("position out of range".into()))?;
    Value::integer(beg + chars).map_err(Fault::Error)
}

/// The byte offset of character CHARS in TEXT, O(1) when TEXT is ASCII.
fn byte_of_char_fast(text: &str, chars: usize, is_ascii: bool) -> usize {
    if is_ascii {
        return chars.min(text.len());
    }
    text.char_indices().nth(chars).map_or(text.len(), |(i, _)| i)
}

/// The character offset of each of OFFSETS (bytes, ascending) in TEXT.
fn char_offsets(text: &str, offsets: &[usize]) -> Vec<usize> {
    if text.is_ascii() {
        return offsets.to_vec();
    }
    let (mut byte, mut chars) = (0, 0);
    offsets.iter().map(|&offset| {
        chars += text[byte..offset].chars().count();
        byte = offset;
        chars
    }).collect()
}
