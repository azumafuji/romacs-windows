//! A buffer's parsers when its text changes under them with no edit their
//! trees could follow: `set-buffer-multibyte` takes the text away from them
//! (romacs#389), and `buffer-swap-text` gives their buffer another text
//! (romacs#393).

use super::{BOB_LINECOL, Core, Linecol, Object, Parser, linecol_of_pos};
use crate::coordinates::CharOffset;
use crate::text::Text;
use crate::{Value, Vm, data};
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

impl Vm {
    /// Make O, BUFFER's other kind of text (`set-buffer-multibyte`, a literal
    /// file insertion), the object at INDEX: a multibyte text it replaces
    /// takes BUFFER's parsers with it (`treesit_retire`).
    pub(crate) fn treesit_replace_buffer(&mut self, index: usize, buffer: Value, o: data::Object) {
        if let data::Object::Buffer(mut text) = std::mem::replace(self.objects.entry_mut(index), o) {
            self.treesit_retire(buffer, std::mem::take(&mut text.treesit.parsers));
        }
    }
    /// The PARSERS of BUFFER's text, which BUFFER no longer has as multibyte
    /// text: BUFFER's own each deleted, as `treesit-parser-delete` leaves
    /// one, with its tree and any parse on a thread dropped and its nodes
    /// out of date. Romacs parses multibyte buffers only (VM2-TREESIT-RUNTIME).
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
    pub(crate) fn treesit_swapped(&mut self, a: (usize, Value), b: (usize, Value)) {
        let (of_b, of_a) = (self.treesit_take_parsers(a.0), self.treesit_take_parsers(b.0));
        self.treesit_rejoin(a, of_a);
        self.treesit_rejoin(b, of_b);
    }
    fn treesit_take_parsers(&mut self, index: usize) -> Parsers {
        match self.objects.entry_mut(index) {
            data::Object::Buffer(text) => std::mem::take(&mut text.treesit.parsers),
            _ => Parsers::new(),
        }
    }
    /// Make O the object at INDEX, `insert-file-contents` toggling empty
    /// BUFFER's representation while it decides the coding: BUFFER's
    /// parsers wait with the multibyte text it holds aside, and rejoin the
    /// text the toggle back leaves, which they never saw.
    pub(crate) fn treesit_toggle_held(&mut self, index: usize, buffer: Value, o: data::Object) {
        let parsers = match std::mem::replace(self.objects.entry_mut(index), o) {
            data::Object::Buffer(mut text) => std::mem::take(&mut text.treesit.parsers),
            data::Object::ByteBuffer(mut b) => b.held.as_mut().map(|held| std::mem::take(&mut held.treesit.parsers)).unwrap_or_default(),
            _ => Parsers::new(),
        };
        if let data::Object::ByteBuffer(b) = self.objects.entry_mut(index) && let Some(held) = b.held.as_mut() {
            held.treesit.parsers = parsers;
        } else {
            self.treesit_rejoin((index, buffer), parsers);
        }
    }
    /// The parsers waiting in the multibyte text the unibyte BUFFER at INDEX
    /// holds aside (`treesit_toggle_held`), the buffer now unibyte for good:
    /// deleted, as `treesit_retire` deletes them.
    pub(crate) fn treesit_retire_held(&mut self, index: usize, buffer: Value) {
        let parsers = match self.objects.entry_mut(index) {
            data::Object::ByteBuffer(b) => b.held.as_mut().map(|held| std::mem::take(&mut held.treesit.parsers)).unwrap_or_default(),
            _ => Parsers::new(),
        };
        self.treesit_retire(buffer, parsers);
    }
    /// PARSERS back with the buffer at INDEX, BUFFER, whose text they never
    /// saw (`treesit_restart`). A unibyte buffer's are deleted instead.
    fn treesit_rejoin(&mut self, (index, buffer): (usize, Value), parsers: Parsers) {
        let data::Object::Buffer(text) = self.objects.entry_mut(index) else {
            return self.treesit_retire(buffer, parsers);
        };
        text.treesit.parsers.clone_from(&parsers);
        for (parser, core) in parsers {
            self.treesit_restart(index, parser, &core);
        }
    }
    /// PARSER, with CORE, on the text its own buffer now shows, narrowing
    /// included (else the buffer's at INDEX): it drops its tree, any parse
    /// on a thread and any wait for one, to parse that text whole when next
    /// asked, reads the ranges its Lisp set in that text, and its nodes go
    /// out of date.
    fn treesit_restart(&mut self, index: usize, parser: Value, core: &Rc<RefCell<Core>>) {
        let Some(owner) = self.treesit_parser_mut(parser).map(|p| { p.timestamp += 1; p.buffer }) else { return };
        let own = owner.object_index_if().filter(|&i| matches!(self.objects.get(i), Some(data::Object::Buffer(_))));
        let at = own.unwrap_or(index);
        let data::Object::Buffer(text) = self.objects.entry_mut(at) else { return };
        let (visible, linecols) = view(text, core.borrow().linecols.is_some());
        *core.borrow_mut() = Core::new(visible, linecols);
        self.treesit_reread_ranges(at, parser, visible.0);
    }
    /// PARSER's native included ranges anew from the character ranges its
    /// Lisp set (`treesit_make_ts_ranges`), in the text of the buffer at
    /// INDEX from where the parser's view begins: the bytes they were are
    /// another text's.
    fn treesit_reread_ranges(&self, index: usize, parser: Value, visible_beg: i64) {
        let Some(data::Object::Buffer(text)) = self.objects.get(index) else { return };
        let Some(data::Object::Treesit(object)) = parser.object_index_if().and_then(|i| self.objects.get(i)) else { return };
        let Object::Parser(p) = &**object else { return };
        if p.last_set_ranges == Value::NIL {
            return;
        }
        let byte = |pos: Value| {
            let pos = usize::try_from(pos.integer_value().unwrap_or(1) - 1).unwrap_or(0).min(text.len_chars());
            let at = text.byte_of_char(CharOffset(pos)).map_or(0, |b| b.0);
            u32::try_from(i64::try_from(at).unwrap_or(i64::MAX).saturating_add(1) - visible_beg).unwrap_or(0)
        };
        let (mut ranges, mut bytes) = (p.last_set_ranges, Vec::new());
        while let Some((range, rest)) = self.cons_pair_if(ranges) {
            if let Some((b, e)) = self.cons_pair_if(range) {
                bytes.push((byte(b), byte(e)));
            }
            ranges = rest;
        }
        p.native.borrow_mut().set_included_ranges(&bytes);
    }
    fn treesit_parser_mut(&mut self, parser: Value) -> Option<&mut Parser> {
        match self.objects.entry_mut(parser.object_index_if()?) {
            data::Object::Treesit(object) => match &mut **object {
                Object::Parser(p) => Some(p),
                _ => None,
            },
            _ => None,
        }
    }
}

/// TEXT's accessible region as a parser's view (1-based bytes), and with
/// TRACKS its line and column there, TEXT tracking them from then on as
/// `treesit-parser-create` starts a tracking parser.
fn view(text: &mut Text, tracks: bool) -> ((i64, i64), Option<(Linecol, Linecol)>) {
    if tracks && text.ts_linecols[0].bytepos == 0 {
        text.ts_linecols = [BOB_LINECOL; 3];
    }
    let byte = |offset: usize| i64::try_from(offset).unwrap_or(i64::MAX).saturating_add(1);
    let region = text.accessible();
    let visible = (byte(region.start.0), byte(region.end.0));
    let linecols = tracks.then(|| {
        let beg = linecol_of_pos(text, visible.0, BOB_LINECOL);
        (beg, linecol_of_pos(text, visible.1, beg))
    });
    (visible, linecols)
}
