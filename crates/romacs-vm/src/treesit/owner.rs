//! A buffer's parsers when its text changes under them with no edit their
//! trees could follow: `set-buffer-multibyte` takes the text away from them
//! (romacs#389), and `buffer-swap-text` gives their buffer another text
//! (romacs#393).

use super::{BOB_LINECOL, Core, Linecol, Object, Parser, linecol_of_pos};
use crate::coordinates::CharOffset;
use crate::data::Conses;
use crate::table::Table;
use crate::text::Text;
use crate::{Value, data};
use std::cell::RefCell;
use std::rc::Rc;

/// What reading a unibyte buffer's text signals: Romacs parses multibyte
/// buffers only (VM2-TREESIT-RUNTIME).
pub(crate) fn needs_multibyte() -> crate::prim::Fault {
    crate::prim::Fault::Error("Tree-sitter needs a multibyte buffer".into())
}

/// The parsers of a text, as its registry holds them.
// CELL(Plain): Tree-sitter's native state; the Lisp Values sit beside it, outside the cell.
pub(crate) type Parsers = Vec<(Value, Rc<RefCell<Core>>)>;

fn held_parsers(object: &mut data::Object) -> Option<&mut Parsers> {
    let data::Object::ByteBuffer(buffer) = object else { return None };
    Some(&mut buffer.held.as_mut()?.treesit.parsers)
}

impl Table<data::Object> {
    /// Converting BUFFER or inserting literal bytes retires the parsers
    /// of the multibyte text it replaces.
    pub(crate) fn treesit_replace_buffer(&mut self, index: usize, buffer: Value, replacement: data::Object) {
        if let data::Object::Buffer(mut text) = std::mem::replace(self.entry_mut(index), replacement) {
            self.treesit_retire(buffer, std::mem::take(&mut text.treesit.parsers));
        }
    }

    /// Delete BUFFER's own parsers as `treesit-parser-delete` does.
    /// A killed indirect buffer's parser reads its own text, and keeps it.
    fn treesit_retire(&mut self, buffer: Value, parsers: Parsers) {
        for (parser, _) in parsers {
            if let Some(p) = self.treesit_parser_mut(parser).filter(|p| p.buffer == buffer) {
                *p = Parser { timestamp: p.timestamp + 1, ..p.dead() };
            }
        }
    }

    /// After `buffer-swap-text` traded the texts of the buffers at A and B
    /// (an index and its buffer): each buffer's parsers go back with it, as
    /// its name does, each text's early parse staying with the text. GNU
    /// swaps `ts_parser_list` with the text (buffer.c:2661), where each
    /// parser then takes the other text's edits while it reads its own.
    pub(crate) fn treesit_swapped(&mut self, a: (usize, Value), b: (usize, Value), conses: Conses<'_>) {
        let (of_b, of_a) = (self.treesit_take_parsers(a.0), self.treesit_take_parsers(b.0));
        self.treesit_rejoin(a, of_a, conses);
        self.treesit_rejoin(b, of_b, conses);
    }

    fn treesit_take_parsers(&mut self, index: usize) -> Parsers {
        match self.entry_mut(index) {
            data::Object::Buffer(text) => std::mem::take(&mut text.treesit.parsers),
            _ => Parsers::new(),
        }
    }

    /// While `insert-file-contents` decides the coding, the parsers wait
    /// with the held multibyte text. On return they see a new text.
    pub(crate) fn treesit_toggle_held(&mut self, index: usize, buffer: Value, replacement: data::Object, conses: Conses<'_>) {
        let slot = self.entry_mut(index);
        let parsers = match std::mem::replace(slot, replacement) {
            data::Object::Buffer(mut text) => std::mem::take(&mut text.treesit.parsers),
            mut old => held_parsers(&mut old).map(std::mem::take).unwrap_or_default(),
        };
        if let Some(held) = held_parsers(slot) {
            *held = parsers;
        } else {
            self.treesit_rejoin((index, buffer), parsers, conses);
        }
    }

    /// The coding decision left BUFFER unibyte for good.
    pub(crate) fn treesit_retire_held(&mut self, index: usize, buffer: Value) {
        let Some(held) = held_parsers(self.entry_mut(index)) else { return };
        let parsers = std::mem::take(held);
        self.treesit_retire(buffer, parsers);
    }

    /// PARSERS back with the buffer at INDEX, BUFFER, whose text they never
    /// saw (`treesit_restart`). A unibyte buffer's are deleted instead.
    fn treesit_rejoin(&mut self, (index, buffer): (usize, Value), parsers: Parsers, conses: Conses<'_>) {
        let data::Object::Buffer(text) = self.entry_mut(index) else {
            return self.treesit_retire(buffer, parsers);
        };
        text.treesit.parsers.clone_from(&parsers);
        for (parser, core) in parsers {
            self.treesit_restart(index, parser, &core, conses);
        }
    }

    /// Drop the old tree and any pending parse. Each indirect parser
    /// reads the restored narrowing of its own buffer.
    fn treesit_restart(&mut self, index: usize, parser: Value, core: &RefCell<Core>, conses: Conses<'_>) {
        let Some(p) = self.treesit_parser_mut(parser) else { return };
        p.timestamp += 1;
        let owner = p.buffer.object_index_if();
        let ranges = p.last_set_ranges;
        let native = (ranges != Value::NIL).then(|| Rc::clone(&p.native));
        let at = owner.filter(|&i| matches!(self.get(i), Some(data::Object::Buffer(_)))).unwrap_or(index);
        let data::Object::Buffer(text) = self.entry_mut(at) else { return };
        let (visible, linecols) = view(text, core.borrow().linecols.is_some());
        *core.borrow_mut() = Core::new(visible, linecols);
        if let Some(native) = native {
            let bytes = byte_ranges(text, visible.0, conses, ranges);
            native.borrow_mut().set_included_ranges(&bytes);
        }
    }

    fn treesit_parser_mut(&mut self, parser: Value) -> Option<&mut Parser> {
        let data::Object::Treesit(object) = self.entry_mut(parser.object_index_if()?) else { return None };
        let Object::Parser(p) = &mut **object else { return None };
        Some(p)
    }
}

/// Lisp keeps character ranges. Their byte offsets belong to the new
/// text and start at the beginning of the parser's view.
fn byte_ranges(text: &Text, visible_beg: i64, conses: Conses<'_>, mut ranges: Value) -> Vec<(u32, u32)> {
    let byte = |pos: Value| {
        let pos = super::zero_based(pos.integer_value().unwrap_or(1)).min(text.len_chars());
        let at = text.byte_of_char(CharOffset(pos)).map_or(1, super::byte_position);
        u32::try_from(at - visible_beg).unwrap_or(0)
    };
    let mut bytes = Vec::new();
    while let Some((range, rest)) = conses.pair_if(ranges) {
        if let Some((b, e)) = conses.pair_if(range) {
            bytes.push((byte(b), byte(e)));
        }
        ranges = rest;
    }
    bytes
}

/// TEXT's accessible region as a parser's view (1-based bytes), and with
/// TRACKS its line and column there, TEXT tracking them from then on as
/// `treesit-parser-create` starts a tracking parser.
fn view(text: &mut Text, tracks: bool) -> ((i64, i64), Option<(Linecol, Linecol)>) {
    if tracks && text.ts_linecols[0].bytepos == 0 {
        text.ts_linecols = [BOB_LINECOL; 3];
    }
    let visible = super::visible_bytes(text);
    let linecols = tracks.then(|| {
        let beg = linecol_of_pos(text, visible.0, BOB_LINECOL);
        (beg, linecol_of_pos(text, visible.1, beg))
    });
    (visible, linecols)
}
